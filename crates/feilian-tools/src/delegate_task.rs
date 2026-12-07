//! `delegate_task`: hand a self-contained piece of work to a child agent.
//!
//! The child runs as its own session with its own context, tools and permission
//! mode, and returns only a summary. That is the point: the parent pays for the
//! result, not for the child's transcript.
//!
//! Nesting is bounded by [`MAX_SUBAGENT_DEPTH`]; the depth itself is derived from
//! the session lineage in the store, not from a field the model can set.

use std::future::Future;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde_json::{Value, json};

use crate::{Tool, ToolContext, ToolOutput};

/// How deep delegation may nest. Two levels cover "explore then implement"
/// without letting a model spawn an unbounded tree.
pub const MAX_SUBAGENT_DEPTH: u8 = 2;

/// What the parent asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegateRequest {
    /// `Explore`, `Plan`, or `general-purpose`; the runner maps this to a tool set.
    pub agent_type: String,
    /// One line for the transcript of the parent session.
    pub description: String,
    /// The actual instruction the child receives.
    pub prompt: String,
}

/// What the parent gets back: a summary and the child's session id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegateResponse {
    pub child_session_id: String,
    pub summary: String,
}

/// Runs a delegation request. Implemented by the daemon, which owns sessions.
pub trait SubagentRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        request: DelegateRequest,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<DelegateResponse, String>> + Send + 'a>>;
}

pub struct DelegateTask;

impl Tool for DelegateTask {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "delegate_task".to_owned(),
            description: "Launch a specialized subagent to handle a complex, multi-step task \
                          autonomously and return a concise summary.\n\n\
                          Available agent types:\n\
                          - general-purpose: Multi-step research, code search, and implementation \
                          tasks across many files. Has read/search/file/exec tools.\n\
                          - Explore: Fast read-only codebase search specialist for finding files by \
                          glob, searching code by regex, and answering architecture questions.\n\
                          - Plan: Software architect agent for designing step-by-step implementation \
                          plans and identifying critical files (read-only).\n\n\
                          When NOT to use:\n\
                          - If you want to read a specific file path, use `read_file` directly.\n\
                          - If you are searching for a specific symbol or pattern in 1-2 hops, use \
                          `search_files` directly.\n\n\
                          Usage notes:\n\
                          - Always provide a short 3-5 word `description` summarizing the task.\n\
                          - Launch multiple independent subagents concurrently by emitting multiple \
                          `delegate_task` calls in a single assistant turn.\n\
                          - Each invocation starts with no prior conversation context: write a \
                          complete, self-contained task prompt and state whether you want code edits \
                          or read-only research.\n\
                          - The subagent's output is returned only to you, not to the user — relay \
                          the essentials concisely to the user."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent_type": {
                        "type": "string",
                        "enum": ["Explore", "Plan", "general-purpose"],
                        "description": "Explore and Plan are read-only; general-purpose may write"
                    },
                    "description": {
                        "type": "string",
                        "description": "Short 3-5 word summary of what the child will do"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Complete instructions for the child; it has no context"
                    }
                },
                "required": ["agent_type", "description", "prompt"]
            }),
        }
    }

    fn is_concurrency_safe(&self, _arguments: &Value) -> bool {
        true
    }

    fn available(&self, ctx: &ToolContext) -> bool {
        ctx.subagent_runner.is_some() && ctx.subagent_depth < MAX_SUBAGENT_DEPTH
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            if ctx.subagent_depth >= MAX_SUBAGENT_DEPTH {
                return ToolOutput::error(format!(
                    "subagent nesting limit ({MAX_SUBAGENT_DEPTH}) reached"
                ));
            }
            let Some(runner) = &ctx.subagent_runner else {
                return ToolOutput::error("delegation is not available in this session");
            };

            let agent_type = arguments
                .get("agent_type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let description = arguments
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let prompt = arguments
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or_default();

            if prompt.trim().is_empty() || description.trim().is_empty() {
                return ToolOutput::error("delegate_task needs a description and a prompt");
            }
            if !matches!(agent_type, "Explore" | "Plan" | "general-purpose") {
                return ToolOutput::error(format!("unknown agent_type: {agent_type}"));
            }

            let request = DelegateRequest {
                agent_type: agent_type.to_owned(),
                description: description.to_owned(),
                prompt: prompt.to_owned(),
            };

            match runner.run(request).await {
                Ok(response) => ToolOutput::success(format!(
                    "child session {} finished:\n{}",
                    response.child_session_id, response.summary
                )),
                // A failed child is reported to the parent as a tool error, so the
                // model can decide instead of the whole turn failing.
                Err(error) => ToolOutput::error(format!("delegation failed: {error}")),
            }
        })
    }
}
