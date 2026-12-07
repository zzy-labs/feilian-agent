//! `session_search`: full-text search across past conversation history.

use std::future::Future;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde_json::{Value, json};

use crate::{Tool, ToolContext, ToolOutput, required_str};

pub struct SessionSearch;

impl Tool for SessionSearch {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "session_search".to_owned(),
            description: "Search past conversations and decisions using full-text search.\n\n\
                          Use this when the user references earlier work, previous sessions, or \
                          prior context that is not in the current conversation."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search keywords or phrase"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum results to return (default 10, max 50)",
                        "minimum": 1,
                        "maximum": 50
                    }
                },
                "required": ["query"]
            }),
        }
    }

    fn is_read_only(&self, _arguments: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _arguments: &Value) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let query = match required_str("session_search", &arguments, "query") {
                Ok(q) => q.trim(),
                Err(error) => return ToolOutput::error(error.to_string()),
            };
            if query.is_empty() {
                return ToolOutput::error("query must not be empty");
            }
            let limit = arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| u32::try_from(n).unwrap_or(10).clamp(1, 50))
                .unwrap_or(10);

            let hits = match ctx.store.search(query, limit) {
                Ok(hits) => hits,
                Err(_) => {
                    // Retry with quoted phrase when FTS5 punctuation trips syntax parsing.
                    let escaped = format!("\"{}\"", query.replace('"', "\"\""));
                    match ctx.store.search(&escaped, limit) {
                        Ok(hits) => hits,
                        Err(error) => {
                            return ToolOutput::error(format!("session search failed: {error}"));
                        }
                    }
                }
            };

            if hits.is_empty() {
                return ToolOutput::success("no matching history found");
            }

            let mut lines = Vec::with_capacity(hits.len());
            for hit in hits {
                let title = ctx
                    .store
                    .session(&hit.session_id)
                    .ok()
                    .flatten()
                    .map(|s| s.title)
                    .unwrap_or_else(|| "session".to_owned());
                lines.push(format!(
                    "[{} · {}] {}",
                    &hit.session_id[..hit.session_id.len().min(8)],
                    title,
                    hit.snippet
                ));
            }
            ToolOutput::success(lines.join("\n"))
        })
    }
}
