//! LLM providers.
//!
//! One vendor-neutral request/event model in, one wire format per provider out.
//! The first wire is `chat_completions` because it covers DeepSeek, OpenRouter,
//! Qwen, Kimi and GLM with a single adapter; `responses` and Anthropic follow.
//!
//! Streaming is expressed as events pushed into a channel rather than a
//! `Stream`. That keeps the crate free of a futures dependency, and the daemon
//! forwards these events to clients anyway.

pub mod anthropic;
pub mod chat_completions;
pub mod gemini;
pub mod media;
pub mod responses;
mod retry;
mod types;

mod transport;

pub use feilian_config::WireKind;
pub use gemini::GeminiOptions;
pub use transport::{ChatCompletionsClient, ModelClient};
pub use types::{
    LlmRequest, MediaAttachment, MediaKind, Message, ProviderEvent, SystemBlock, ToolCall,
    ToolDefinition,
};

use tokio::sync::mpsc;

/// How much of a failing response body to keep. The start carries the reason
// ("insufficient balance", "invalid api key"); the rest is noise, and an unbounded
// body can hold a whole HTML error page.
const ERROR_BODY_LIMIT: usize = 300;

pub(crate) fn truncate_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() <= ERROR_BODY_LIMIT {
        return trimmed.to_owned();
    }
    let kept: String = trimmed.chars().take(ERROR_BODY_LIMIT).collect();
    format!("{kept}…")
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("provider returned HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("provider stream error: {0}")]
    Api(String),
    #[error("transport error")]
    Transport(#[from] reqwest::Error),
    #[error("failed to decode the response stream")]
    Decode(#[source] std::io::Error),
    #[error("provider sent malformed JSON")]
    Json(#[from] serde_json::Error),
    #[error("the caller dropped the event receiver")]
    ReceiverDropped,
}

pub type Result<T> = std::result::Result<T, ProviderError>;

/// Anything that can turn a request into a stream of events.
///
/// Implementations push every event into `events` and return when the stream is
/// finished. Dropping the receiver is a normal cancellation path, not an error
/// worth surfacing to the user.
#[allow(async_fn_in_trait)] // single-process crate tree; no dyn dispatch needed
pub trait Provider {
    /// Push every event into `events` and return when the stream is finished.
    ///
    /// The sink is unbounded on purpose. A bounded channel deadlocks the common
    /// shape where the caller awaits this future *and then* drains the receiver:
    /// once the buffer fills, the sender blocks while nobody is reading. Turns
    /// are short enough that unbounded is safe here.
    async fn stream(
        &self,
        request: LlmRequest,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> Result<()>;
}

/// Assemble the tool-call fragments a model streams into complete calls.
///
/// OpenAI-compatible APIs send `tool_calls` as a list keyed by `index`, with the
/// id, name, and arguments spread across deltas. Getting this wrong produces
/// calls that look correct in logs and fail at execution time, so it lives in
/// its own type with tests.
#[derive(Debug, Default)]
pub struct ToolCallAssembler {
    slots: Vec<PartialToolCall>,
}

#[derive(Debug, Default, Clone)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
    thought_signature: Option<String>,
}

impl ToolCallAssembler {
    pub fn push(
        &mut self,
        index: u32,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
    ) {
        self.push_with_signature(index, id, name, arguments, None);
    }

    pub fn push_with_signature(
        &mut self,
        index: u32,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
        thought_signature: Option<&str>,
    ) {
        let slot = index as usize;
        if self.slots.len() <= slot {
            self.slots.resize(slot + 1, PartialToolCall::default());
        }
        let partial = &mut self.slots[slot];
        if let Some(id) = id {
            partial.id.push_str(id);
        }
        if let Some(name) = name {
            partial.name.push_str(name);
        }
        if let Some(arguments) = arguments {
            partial.arguments.push_str(arguments);
        }
        if let Some(sig) = thought_signature
            && !sig.is_empty()
        {
            partial.thought_signature = Some(sig.to_owned());
        }
    }

    pub fn finish(&self) -> Vec<ToolCall> {
        self.slots
            .iter()
            .filter(|slot| !slot.name.is_empty())
            .map(|slot| ToolCall {
                id: slot.id.clone(),
                name: slot.name.clone(),
                arguments: slot.arguments.clone(),
                thought_signature: slot.thought_signature.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembles_fragmented_tool_calls() {
        let mut assembler = ToolCallAssembler::default();
        assembler.push(0, Some("call_1"), Some("exec_command"), None);
        assembler.push(0, None, None, Some("{\"command\":"));
        assembler.push(0, None, None, Some("\"ls\"}"));
        assembler.push(
            1,
            Some("call_2"),
            Some("read_file"),
            Some("{\"path\":\"a\"}"),
        );

        let calls = assembler.finish();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "exec_command");
        assert_eq!(calls[0].arguments, "{\"command\":\"ls\"}");
        assert_eq!(calls[1].arguments, "{\"path\":\"a\"}");
    }

    #[test]
    fn ignores_slots_without_a_name() {
        let mut assembler = ToolCallAssembler::default();
        assembler.push(0, Some("call_1"), None, Some("{}"));
        assert!(assembler.finish().is_empty());
    }
}

#[cfg(test)]
mod error_tests {
    use super::*;

    #[test]
    fn error_bodies_are_trimmed_but_keep_the_reason() {
        // The reason sits at the start, so truncation must never lose it.
        let body = format!("Insufficient Balance: {}", "x".repeat(1000));
        let kept = truncate_body(&body);
        assert!(kept.starts_with("Insufficient Balance"));
        assert!(kept.chars().count() <= ERROR_BODY_LIMIT + 1);
    }

    #[test]
    fn the_turn_error_shows_why_the_call_failed() {
        let error = ProviderError::Http {
            status: 402,
            body: "Insufficient Balance".to_owned(),
        };
        let shown = error.to_string();
        assert!(shown.contains("402"));
        assert!(shown.contains("Insufficient Balance"));
    }
}
