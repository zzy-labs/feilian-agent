//! `update_plan`: manage a structured task list for the current session.

use std::future::Future;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Tool, ToolContext, ToolOutput};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    pub content: String,
    pub status: PlanStatus,
    #[serde(rename = "activeForm", default)]
    pub active_form: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

pub struct UpdatePlan;

impl Tool for UpdatePlan {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "update_plan".to_owned(),
            description: "Use this tool to create and manage a structured task list for your current session.\n\n\
                          When to use:\n\
                          - Complex multi-step tasks requiring 3 or more distinct steps\n\
                          - When the user provides multiple tasks or asks for a plan\n\
                          - Mark a task as in_progress BEFORE beginning work; keep only ONE task in_progress at a time\n\
                          - Mark tasks completed IMMEDIATELY after finishing — never mark completed if tests fail or work is partial\n\
                          - Skip for single, trivial, or purely conversational questions\n\n\
                          Provide both `content` (imperative, e.g. \"Run tests\") and `activeForm` (present continuous, e.g. \"Running tests\")."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "description": "The updated todo list",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                                "activeForm": { "type": "string" }
                            },
                            "required": ["content", "status", "activeForm"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        }
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let Some(raw_todos) = arguments.get("todos") else {
                return ToolOutput::error("update_plan requires a 'todos' array");
            };
            let items: Vec<PlanItem> = match serde_json::from_value(raw_todos.clone()) {
                Ok(items) => items,
                Err(error) => return ToolOutput::error(format!("invalid todos payload: {error}")),
            };

            let in_progress = items
                .iter()
                .filter(|item| item.status == PlanStatus::InProgress)
                .count();
            if in_progress > 1 {
                return ToolOutput::error("at most one task may be 'in_progress' at a time");
            }

            let serialized = match serde_json::to_string(&items) {
                Ok(text) => text,
                Err(error) => {
                    return ToolOutput::error(format!("failed to serialize plan: {error}"));
                }
            };
            if let Err(error) = ctx.store.set_plan(&ctx.session_id, &serialized) {
                return ToolOutput::error(format!("failed to persist plan: {error}"));
            }

            let done = items
                .iter()
                .filter(|item| item.status == PlanStatus::Completed)
                .count();
            ToolOutput::success(format!(
                "plan updated ({} total, {} completed, {} in_progress)",
                items.len(),
                done,
                in_progress
            ))
        })
    }
}
