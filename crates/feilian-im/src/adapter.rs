//! Platform-neutral IM adapter trait, inbound events, and streaming handle contracts.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use crate::error::Result;

/// Supported messaging platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformId {
    Feishu,
    Telegram,
}

impl PlatformId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Feishu => "feishu",
            Self::Telegram => "telegram",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "feishu" | "lark" => Some(Self::Feishu),
            "telegram" | "tg" => Some(Self::Telegram),
            _ => None,
        }
    }
}

/// Conversation taxonomy across IM platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    Dm,
    Group,
    Topic,
}

/// Capabilities declared by a concrete IM adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterCapabilities {
    pub max_message_chars: usize,
    pub supports_edit: bool,
    pub min_edit_interval_ms: u64,
    pub supports_cards: bool,
}

/// Logical conversation key used to isolate and persist daemon sessions.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConversationRef {
    pub platform: PlatformId,
    pub account_id: String,
    pub chat_id: String,
    /// Persistence binding scope (`""` for DM, `thread_id`/`root_id` for threads,
    /// or `u:<sender_id>` for isolated group sessions).
    pub thread_id: String,
}

/// Platform reply anchor used to post responses back into the right chat/thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyAnchor {
    pub chat_id: String,
    pub reply_to_message_id: Option<String>,
    pub reply_in_thread: bool,
    pub scope_thread_id: String,
}

/// User-facing status/approval decision triggered from an interactive IM card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardActionKind {
    StopTurn {
        session_id: String,
    },
    ApprovalDecision {
        request_id: u64,
        approved: bool,
        preview: String,
    },
    SelectSession {
        session_id: String,
    },
    SetMode {
        session_id: String,
        mode: String,
    },
}

/// Immediate (< 3s) callback reply sent back over the IM platform frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCardAnswer {
    pub toast_type: &'static str,
    pub toast_text: Option<String>,
    pub updated_card_json: Option<serde_json::Value>,
}

impl SyncCardAnswer {
    pub fn toast(toast_type: &'static str, text: impl Into<String>) -> Self {
        Self {
            toast_type,
            toast_text: Some(text.into()),
            updated_card_json: None,
        }
    }

    pub fn with_card(mut self, card: serde_json::Value) -> Self {
        self.updated_card_json = Some(card);
        self
    }
}

/// Normalized inbound work delivered from an `ImAdapter` to the daemon router.
#[derive(Debug)]
pub enum InboundEvent {
    Message {
        event_id: String,
        target: ConversationRef,
        anchor: ReplyAnchor,
        chat_kind: ChatKind,
        sender_id: String,
        sender_aliases: Vec<String>,
        sender_name: String,
        text: String,
        attachments: Vec<feilian_protocol::Attachment>,
        bot_mentioned: bool,
        new_topic_requested: bool,
    },
    CardAction {
        event_id: String,
        target: ConversationRef,
        chat_kind: ChatKind,
        message_id: String,
        operator_id: String,
        operator_aliases: Vec<String>,
        operator_name: String,
        action: CardActionKind,
        sync_reply: Option<oneshot::Sender<SyncCardAnswer>>,
    },
}

/// Status update recorded while one turn runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolTimelineStatus {
    Running,
    Done,
    Failed,
}

/// A live progressive reply stream pushed by the router into a platform adapter.
pub trait ReplyStream: Send {
    fn on_text_delta<'a>(
        &'a mut self,
        delta: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

    fn on_tool_event<'a>(
        &'a mut self,
        name: &'a str,
        status: ToolTimelineStatus,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

    fn finish<'a>(
        &'a mut self,
        final_text: &'a str,
        is_error: bool,
        cancelled: bool,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;
}

/// Metadata returned when rendering an interactive approval card for one tool call.
#[derive(Debug, Clone)]
pub struct PendingApprovalCard {
    pub message_id: String,
    pub chat_id: String,
    pub tool: String,
    pub preview: String,
}

/// Platform adapter contract bridging external IM transports and the daemon router.
pub trait ImAdapter: Send + Sync {
    fn platform(&self) -> PlatformId;
    fn account_id(&self) -> &str;
    fn capabilities(&self) -> AdapterCapabilities;
    fn language(&self) -> &str;
    fn approval_mode(&self) -> feilian_config::ApprovalMode;

    /// Check whether a sender/chat combination passes static platform policy.
    fn allows_static(&self, aliases: &[String], chat_id: &str) -> Option<bool>;

    /// Start receiving events into `ingress` until `shutdown` signals `true`.
    fn run(
        &self,
        ingress: mpsc::Sender<InboundEvent>,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>>;

    /// Send a plain/markdown message (chunked safely for platform caps).
    fn send_text<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

    /// React immediately when an inbound message enters processing (e.g. Typing badge).
    fn on_processing_start<'a>(
        &'a self,
        _anchor: &'a ReplyAnchor,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }

    /// Clear processing reaction upon completion, optionally marking failure.
    fn on_processing_complete<'a>(
        &'a self,
        _anchor: &'a ReplyAnchor,
        _is_error: bool,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }

    /// Open a streaming reply bubble/card for one turn.
    fn begin_reply_stream<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Box<dyn ReplyStream>> + Send + 'a>>;

    /// Send an interactive approval prompt for an `AlwaysAsk` tool call.
    fn send_approval_prompt<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        request_id: u64,
        session_id: &'a str,
        tool: &'a str,
        preview: &'a str,
        timeout_secs: u64,
    ) -> Pin<Box<dyn Future<Output = Result<Option<PendingApprovalCard>>> + Send + 'a>>;

    /// Mark an interactive approval card as settled (approved, denied, or timed out).
    fn settle_approval_prompt<'a>(
        &'a self,
        card: &'a PendingApprovalCard,
        label: &'a str,
        template: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

    /// Build a settled approval card JSON payload for synchronous `< 3s` card callback replies.
    fn settled_approval_card_json(
        &self,
        tool: &str,
        preview: &str,
        operator_name: &str,
        approved: bool,
    ) -> Option<serde_json::Value>;

    /// Send a session-picker interactive card when `/sessions` is invoked.
    fn send_sessions_card<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        active_session_id: Option<&'a str>,
        sessions: &'a [feilian_protocol::SessionInfo],
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

    /// Send an approval-mode selector card when `/mode` is invoked without arguments.
    fn send_mode_picker_card<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        session_id: &'a str,
        current_mode: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;
}

/// Shared registry of active IM adapters keyed by platform id.
pub type AdapterMap = HashMap<PlatformId, Arc<dyn ImAdapter>>;
