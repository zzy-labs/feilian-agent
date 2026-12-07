//! `memory`: let the model save what a future conversation will need.
//!
//! Check for an existing entry before adding one, update rather than
//! duplicate, organise by topic rather than by date, and keep each entry to one
//! line. Rules live in the tool description because that is where the model
//! reads them at the decision point.

use std::future::Future;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde_json::{Value, json};

use crate::{Tool, ToolContext, ToolOutput};

pub struct Memory;

impl Tool for Memory {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "memory".to_owned(),
            description: "Save or remove a persistent memory note for future conversations.\n\n\
                          Types of memory:\n\
                          - user (scope=user): role, goals, preferences, responsibilities, knowledge.\n\
                          - feedback / project / reference (scope=memory): collaboration guidance \
                          (rule + Why + How to apply), ongoing non-derivable work with absolute dates, \
                          or pointers to external systems.\n\n\
                          What NOT to save:\n\
                          - Code patterns, file paths, git history, debugging recipes, or anything \
                          already in repository docs.\n\
                          - Ephemeral task plans or current conversation progress (use `update_plan`).\n\n\
                          Rules:\n\
                          - Organize semantically by topic, check/update existing keys instead of \
                          duplicating, and remove stale entries when facts change.\n\
                          - Every write is scanned for unsafe instructions and leaked secrets."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["set", "remove", "set_persona"] },
                    "mode": {
                        "type": "string",
                        "enum": ["replace", "append"],
                        "description": "set_persona only: replace the document, or add to it"
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["user", "memory"],
                        "description": "user: who they are. memory: what you learned about the work"
                    },
                    "key": { "type": "string", "description": "Short stable identifier" },
                    "content": {
                        "type": "string",
                        "description": "One line. Required for set, ignored for remove"
                    }
                },
                "required": ["action", "scope", "key"]
            }),
        }
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let action = arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let scope = arguments
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let key = arguments
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or_default();

            if action == "set_persona" {
                return self.write_persona(arguments).await;
            }

            if key.is_empty() || !matches!(scope, "user" | "memory") {
                return ToolOutput::error("memory needs a non-empty key and a valid scope");
            }

            match action {
                "set" => {
                    let content = arguments
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    match feilian_memory::save_memory(
                        &ctx.store,
                        ctx.memory_dir.as_deref(),
                        scope,
                        key,
                        content,
                        &ctx.memory_budgets,
                    ) {
                        Ok(outcome) => ToolOutput::success(format!(
                            "saved {}/{} ({}/{} chars)",
                            outcome.scope, outcome.key, outcome.used_chars, outcome.limit_chars
                        )),
                        Err(error) => ToolOutput::error(error.to_string()),
                    }
                }
                "remove" => match feilian_memory::remove_memory(
                    &ctx.store,
                    ctx.memory_dir.as_deref(),
                    scope,
                    key,
                ) {
                    Ok(()) => ToolOutput::success(format!("removed {scope}/{key}")),
                    Err(error) => ToolOutput::error(error.to_string()),
                },
                other => ToolOutput::error(format!("unknown memory action: {other}")),
            }
        })
    }
}

impl Memory {
    /// The persona is prose that lands in the system prompt of every request, so this
    /// path is separate from notes: it is longer, it is a single document, and the
    /// approval policy makes a human confirm it.
    async fn write_persona(&self, arguments: Value) -> ToolOutput {
        let content = arguments
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if content.trim().is_empty() {
            return ToolOutput::error("set_persona needs the persona text in `content`");
        }

        // A persona is instructions to the agent, so it takes the same scan memory
        // writes take: a persona that arrived from somewhere untrusted is exactly the
        // injection this scanner exists for.
        if let Err(threat) = feilian_memory::scan_text(content) {
            return ToolOutput::error(format!("persona write blocked: {threat}"));
        }

        let mode = match arguments.get("mode").and_then(Value::as_str) {
            Some("replace") => feilian_config::PersonaMode::Replace,
            _ => feilian_config::PersonaMode::Append,
        };

        match feilian_config::write_persona(content, mode) {
            Ok(path) => ToolOutput::success(format!(
                "persona saved to {} ({} chars, {:?}); it applies from the next turn",
                path.display(),
                content.trim().chars().count(),
                mode
            )),
            Err(error) => ToolOutput::error(error.to_string()),
        }
    }
}
