//! Vendor-neutral request and event types.

use serde::{Deserialize, Serialize};

/// A block of the system prompt, preserving whether it is static across turns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemBlock {
    pub text: String,
    pub cacheable: bool,
}

/// Category of a staged multimodal attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Audio,
    File,
    Video,
}

/// Metadata-only attachment record stored with `Message::User`.
///
/// Raw bytes remain on disk and are base64-encoded on demand during wire
/// serialization so SQLite never accumulates binary blobs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAttachment {
    pub kind: MediaKind,
    pub path: String,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// A message in the conversation.
///
/// The shape mirrors what every supported wire needs, not any single vendor's
/// JSON: adapters translate this, nothing else in the tree deals with wire
/// details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum Message {
    System {
        content: String,
    },
    User {
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<MediaAttachment>,
    },
    Assistant {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        tool_call_id: String,
        content: String,
    },
}

/// A fully assembled tool call. Fragments never escape the provider layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON string as produced by the model. Parsed by the tool layer, not here.
    pub arguments: String,
    /// Verbatim Gemini `thoughtSignature` echoed back on subsequent turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

/// Tool exposure sent to the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments object.
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<Message>,
    /// Optional structured system prompt sections; when non-empty, wires that
    /// support prefix breakpoints (Anthropic) place `cache_control` on
    /// cacheable blocks instead of sending a flat string.
    pub system_blocks: Vec<SystemBlock>,
    pub tools: Vec<ToolDefinition>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// Session-stable key for providers that route prefix caches by key.
    pub prompt_cache_key: Option<String>,
}

/// What a provider emits while streaming.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderEvent {
    TextDelta(String),
    /// Some providers stream a separate reasoning channel; harmless to ignore.
    ReasoningDelta(String),
    ToolCallDelta {
        index: u32,
        id: Option<String>,
        name: Option<String>,
        arguments: Option<String>,
        thought_signature: Option<String>,
    },
    Usage {
        input_tokens: u32,
        output_tokens: u32,
        cache_read_tokens: u32,
        cache_creation_tokens: u32,
    },
    Done {
        finish_reason: Option<String>,
    },
}
