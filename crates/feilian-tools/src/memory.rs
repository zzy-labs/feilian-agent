//! `memory`: let the model save what a future conversation will need.
//!
//! Rules come from Claude Code's memory guidance: check for an existing entry
//! before adding one, update rather than duplicate, organise by topic rather
//! than by date, and keep each entry to one line. They live in the tool
//! description because that is where the model reads them at the decision point.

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
            // Wording follows Claude Code's memory guidance ("How to save
            // memories"), adapted from files to key/value entries.
            description: "Save or remove a memory: a short note a future conversation will \
                          need for a complete picture of who the user is, how they like to \
                          collaborate with you, what behaviours to avoid or repeat, and the \
                          context behind their work.\n\n\
                          How to save memories:\n\
                          - Organize memory semantically by topic, not chronologically.\n\
                          - Update or remove memories that turn out to be wrong or outdated.\n\
                          - Do not write duplicate memories. First check if there is an \
                          existing memory you can update before writing a new one.\n\
                          - If the user asks you to remember something, save it immediately. \
                          If they ask you to forget something, find and remove the entry.\n\
                          - Do not save what is only useful in the current conversation: \
                          that belongs in the plan or the task list."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["set", "remove"] },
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
                    if content.is_empty() {
                        return ToolOutput::error("memory set needs content");
                    }
                    match ctx.store.set_memory(scope, key, content) {
                        Ok(()) => ToolOutput::success(format!("saved {scope}/{key}")),
                        Err(error) => ToolOutput::error(format!("failed to save memory: {error}")),
                    }
                }
                "remove" => match ctx.store.remove_memory(scope, key) {
                    Ok(()) => ToolOutput::success(format!("removed {scope}/{key}")),
                    Err(error) => ToolOutput::error(format!("failed to remove memory: {error}")),
                },
                other => ToolOutput::error(format!("unknown memory action: {other}")),
            }
        })
    }
}
