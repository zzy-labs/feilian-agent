//! `skills_list`: browse indexed skills without loading their bodies.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use feilian_skills::manage::list_supporting_files;
use serde_json::{Value, json};

use crate::{Tool, ToolContext, ToolOutput};

pub struct SkillsList;

impl Tool for SkillsList {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "skills_list".to_owned(),
            description: "List available skills with their names, descriptions, status, and any \
                          bundled supporting files under references/ or scripts/. Use this when the \
                          prompt index was condensed or you want to search for a specific skill."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Optional case-insensitive filter matched against name or description"
                    },
                    "include_disabled": {
                        "type": "boolean",
                        "description": "Include disabled skills (default false)"
                    }
                }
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
            let include_disabled = arguments
                .get("include_disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let query = arguments
                .get("query")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());

            let skills = match ctx.store.list_skills(!include_disabled) {
                Ok(list) => list,
                Err(error) => return ToolOutput::error(format!("failed to list skills: {error}")),
            };

            let lines: Vec<String> = skills
                .into_iter()
                .filter(|s| {
                    query.as_ref().is_none_or(|q| {
                        s.name.to_ascii_lowercase().contains(q)
                            || s.description.to_ascii_lowercase().contains(q)
                    })
                })
                .map(|s| {
                    let status = if s.enabled { "enabled" } else { "disabled" };
                    let files = list_supporting_files(Path::new(&s.path)).unwrap_or_default();
                    let suffix = if files.is_empty() {
                        String::new()
                    } else {
                        format!(" [files: {}]", files.join(", "))
                    };
                    format!("- {} ({status}): {}{suffix}", s.name, s.description)
                })
                .collect();

            if lines.is_empty() {
                ToolOutput::success("no matching skills found")
            } else {
                ToolOutput::success(lines.join("\n"))
            }
        })
    }
}
