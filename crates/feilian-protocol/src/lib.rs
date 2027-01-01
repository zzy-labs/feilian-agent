//! Wire contract shared by the daemon and its clients.
//!
//! Framing is newline-delimited JSON over a Unix socket: one object per line,
//! responses and pushed events share the same stream. That is enough for a
//! local single-user daemon and keeps the protocol inspectable with `nc`.
//!
//! Nothing behavioral lives here. Every type is additive-only within
//! `PROTOCOL_VERSION` (AGENTS.md).

use serde::{Deserialize, Serialize};

/// Protocol version negotiated during `initialize`.
///
/// Bumped on any breaking change to request or event shapes. Clients refuse to
/// talk to a daemon speaking a different version instead of guessing.
pub const PROTOCOL_VERSION: u32 = 1;

/// A client request. Answered by exactly one [`Response`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Request {
    Initialize {
        client: String,
        protocol_version: u32,
    },
    SessionCreate {
        title: String,
        cwd: String,
        /// Whether this client can answer approval prompts. `None` means "assume
        /// yes", so an older client keeps its previous behaviour.
        #[serde(default)]
        interactive: Option<bool>,
    },
    SessionList {
        /// Archived sessions are hidden by default; the archive view asks for them.
        #[serde(default)]
        include_archived: bool,
    },
    /// Permanently delete a session and its associated transcript/events.
    SessionDelete { session_id: String },
    /// Rename a session. A named session is never renamed automatically again.
    SessionRename { session_id: String, title: String },
    /// Pin a session so it sorts first, or unpin it.
    SessionPin { session_id: String, pinned: bool },
    /// Hide a session from the default list without deleting it.
    SessionArchive { session_id: String, archived: bool },
    SessionResume {
        session_id: String,
        /// Optional override on resume so daemon restarts preserve interactive status.
        #[serde(default)]
        interactive: Option<bool>,
    },
    /// Run one turn. Events stream back on the same connection while it runs.
    TurnStart {
        session_id: String,
        prompt: String,
        /// Optional staged multimodal attachments (metadata only; no inline base64).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attachments: Option<Vec<Attachment>>,
    },
    /// Messages of a session, oldest first. Used to rebuild a transcript after
    /// a restart; the event log only carries deltas.
    SessionMessages { session_id: String },
    /// Replay persisted events from `from_seq` (inclusive).
    SessionEvents { session_id: String, from_seq: i64 },
    /// Answer a pending approval request. Sent on the control connection, since
    /// the turn connection is blocked waiting for this answer.
    ApprovalRespond { id: u64, approved: bool },
    /// Stop the turn currently running on this session.
    ///
    /// Sent on a second connection: the connection that started the turn is
    /// busy streaming it and cannot also carry this request.
    TurnInterrupt { session_id: String },
    /// Subscribe to live events for `session_id`, optionally replaying from `from_seq`.
    SessionSubscribe {
        session_id: String,
        #[serde(default)]
        from_seq: Option<i64>,
    },
    /// Queue user guidance onto an active turn so it injects after the current tool batch.
    TurnSteer { session_id: String, prompt: String },
    /// Redirect an active turn immediately by cancelling the in-flight model call.
    TurnRedirect { session_id: String, prompt: String },
    /// Manually compact conversation history for a session.
    SessionCompact { session_id: String },
    /// Switch approval mode for a session (`default`, `auto`, `dont_ask`, `bypass`).
    SessionModeSet { session_id: String, mode: String },
    /// Look up the active session bound to an IM conversation/thread scope.
    ImBindingGet {
        platform: String,
        account_id: String,
        chat_id: String,
        thread_id: String,
    },
    /// Bind or rebind an IM conversation/thread scope to an existing session.
    ImBindingSet {
        platform: String,
        account_id: String,
        chat_id: String,
        thread_id: String,
        session_id: String,
    },
    /// Atomically claim an inbound IM event id within a TTL window.
    ImEventClaim {
        platform: String,
        event_id: String,
        ttl_secs: i64,
    },
    /// Read a persisted polling cursor for an IM account.
    ImCursorGet {
        platform: String,
        account_id: String,
    },
    /// Persist a polling cursor for an IM account.
    ImCursorSet {
        platform: String,
        account_id: String,
        cursor: String,
    },
    /// Read effective non-secret settings (API keys are masked to last 4 chars).
    SettingsGet,
    /// Update persisted settings (and optional write-only API key) via the daemon.
    SettingsUpdate { update: Box<WebSettingsUpdate> },
    /// List indexed skills (enabled and disabled).
    SkillsList,
    /// Fetch full body and supporting files of one skill.
    SkillGet { name: String },
    /// Enable or disable an indexed skill.
    SkillSetEnabled { name: String, enabled: bool },
    /// List bounded persistent memory entries across `user` and `memory` scopes.
    MemoryList,
    /// Write or update one memory entry (subject to threat scan and budgets).
    MemorySet {
        scope: String,
        key: String,
        content: String,
    },
    /// Remove one memory entry and resync exported mirrors.
    MemoryRemove { scope: String, key: String },
}

/// The answer to a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Initialized {
        protocol_version: u32,
    },
    Session {
        session: SessionInfo,
    },
    Sessions {
        sessions: Vec<SessionInfo>,
    },
    SessionDeleted {
        session_id: String,
    },
    TurnCompleted {
        outcome: TurnSummary,
    },
    Events {
        events: Vec<StoredEvent>,
    },
    /// The interrupt was delivered to a running turn.
    Interrupted,
    /// The approval answer was recorded.
    ApprovalRecorded,
    Messages {
        messages: Vec<StoredMessage>,
    },
    Subscribed {
        session_id: String,
        last_seq: i64,
    },
    Steered,
    Redirected,
    Compacted {
        before_messages: usize,
        after_messages: usize,
    },
    ModeUpdated {
        mode: String,
    },
    ImBinding {
        binding: Option<ImBindingInfo>,
    },
    ImEventClaimed {
        claimed: bool,
    },
    ImCursor {
        cursor: Option<String>,
    },
    Settings {
        settings: Box<WebSettingsView>,
    },
    Skills {
        skills: Vec<SkillSummary>,
    },
    Skill {
        skill: SkillDetail,
    },
    SkillUpdated {
        name: String,
        enabled: bool,
    },
    Memory {
        snapshot: MemorySnapshot,
    },
    Error {
        message: String,
    },
}

/// Non-secret runtime settings view returned to Web / CLI management clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSettingsView {
    pub profile_name: String,
    pub provider: String,
    pub wire: String,
    pub base_url: String,
    pub model: String,
    pub api_key_env: String,
    pub api_key_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_last4: Option<String>,
    pub approval_mode: String,
    pub review_enabled: bool,
    pub review_model: String,
    pub compact_trigger_messages: usize,
    pub compact_trigger_percent: u8,
    pub max_steps: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_api_key_present: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_api_key_last4: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_rules: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny_rules: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_network: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_allow: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_deny: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_recent_tool_results: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_max_lines: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_app_secret_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_app_secret_present: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_app_secret_last4: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_mention_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_streaming: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_typing_reaction: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_bot_token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_bot_token_present: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_bot_token_last4: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_api_base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_mention_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_streaming: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_reaction_on_receive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_processing_reaction: Option<String>,
}

/// Settings patch submitted from the Web Settings page (write-only secrets).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSettingsUpdate {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub wire: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub approval_mode: Option<String>,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
    #[serde(default)]
    pub allow_rules: Option<Vec<String>>,
    #[serde(default)]
    pub deny_rules: Option<Vec<String>>,
    #[serde(default)]
    pub review_enabled: Option<bool>,
    #[serde(default)]
    pub review_model: Option<String>,
    #[serde(default)]
    pub compact_trigger_messages: Option<usize>,
    #[serde(default)]
    pub compact_trigger_percent: Option<u8>,
    #[serde(default)]
    pub keep_recent_tool_results: Option<usize>,
    #[serde(default)]
    pub max_steps: Option<usize>,
    #[serde(default)]
    pub persona: Option<String>,
    #[serde(default)]
    pub search_endpoint: Option<String>,
    #[serde(default)]
    pub search_api_key_env: Option<String>,
    #[serde(default)]
    pub search_api_key: Option<String>,
    #[serde(default)]
    pub sandbox_network: Option<bool>,
    #[serde(default)]
    pub egress_allow: Option<Vec<String>>,
    #[serde(default)]
    pub egress_deny: Option<Vec<String>>,
    #[serde(default)]
    pub memory_chars: Option<usize>,
    #[serde(default)]
    pub user_chars: Option<usize>,
    #[serde(default)]
    pub memory_max_lines: Option<usize>,
    #[serde(default)]
    pub feishu_enabled: Option<bool>,
    #[serde(default)]
    pub feishu_app_id: Option<String>,
    #[serde(default)]
    pub feishu_app_secret_env: Option<String>,
    #[serde(default)]
    pub feishu_app_secret: Option<String>,
    #[serde(default)]
    pub feishu_domain: Option<String>,
    #[serde(default)]
    pub feishu_mention_only: Option<bool>,
    #[serde(default)]
    pub feishu_streaming: Option<bool>,
    #[serde(default)]
    pub feishu_typing_reaction: Option<bool>,
    #[serde(default)]
    pub telegram_enabled: Option<bool>,
    #[serde(default)]
    pub telegram_bot_token_env: Option<String>,
    #[serde(default)]
    pub telegram_bot_token: Option<String>,
    #[serde(default)]
    pub telegram_api_base: Option<String>,
    #[serde(default)]
    pub telegram_mention_only: Option<bool>,
    #[serde(default)]
    pub telegram_streaming: Option<bool>,
    #[serde(default)]
    pub telegram_reaction_on_receive: Option<bool>,
    #[serde(default)]
    pub telegram_processing_reaction: Option<String>,
}

/// Indexed skill row returned by `SkillsList`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub updated_at: i64,
}

/// Full skill definition returned by `SkillGet`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDetail {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub frontmatter: String,
    pub body: String,
    #[serde(default)]
    pub supporting_files: Vec<String>,
    pub updated_at: i64,
}

/// Persistent memory row (`user` or `memory` scope).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntryInfo {
    pub scope: String,
    pub key: String,
    pub content: String,
}

/// Bounded memory state and usage budgets returned by `MemoryList`/`MemorySet`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySnapshot {
    pub entries: Vec<MemoryEntryInfo>,
    pub memory_used_chars: usize,
    pub memory_limit_chars: usize,
    pub user_used_chars: usize,
    pub user_limit_chars: usize,
    #[serde(default)]
    pub curation_supported: bool,
    #[serde(default)]
    pub curation_note: String,
}

/// Active binding between an IM conversation/thread and a daemon session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImBindingInfo {
    pub platform: String,
    pub account_id: String,
    pub chat_id: String,
    pub thread_id: String,
    pub session_id: String,
    pub updated_at: i64,
}

/// Category of a staged multimodal attachment carried on `TurnStart`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    Audio,
    File,
    Video,
}

/// Metadata for a staged attachment; binary payloads stay on disk, never on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub kind: AttachmentKind,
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

/// A session as a client sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub updated_at: i64,
    /// Pinned sessions sort before everything else.
    #[serde(default)]
    pub pinned: bool,
    /// Where this session is archived; hidden from the default list.
    #[serde(default)]
    pub archived: bool,
    /// Whether a turn is running right now.
    ///
    /// The client needs this to offer "stop": a turn started from another surface (IM,
    /// the TUI, or this browser before a reload) sends no `turn_started` event to a
    /// socket that was not there to receive it, so a client that only learned turn
    /// state from events could never show the button.
    #[serde(default)]
    pub running: bool,
}

/// Summary of a finished turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSummary {
    pub text: String,
    pub steps: usize,
    pub tools_run: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u32>,
}

/// A persisted message, as returned by `SessionMessages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredMessage {
    pub seq: i64,
    /// `user`, `assistant`, `tool`, or `system`.
    pub role: String,
    /// The stored message body: JSON produced from the provider message model.
    pub content: String,
}

/// A persisted event, as returned by replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEvent {
    pub seq: i64,
    /// One of [`ServerEvent`], serialized so older clients can ignore unknown
    /// variants instead of failing the connection.
    pub payload: ServerEvent,
}

/// Events the daemon pushes while a request is in flight.
///
/// `Unknown` exists for forward compatibility: a client built against an older
/// protocol must be able to skip an event it does not understand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ServerEvent {
    TurnStarted {
        session_id: String,
    },
    TextDelta {
        text: String,
        /// Which conversation this belongs to.
        ///
        /// Turn-scoped events outlive the view that started them: a client that
        /// switches conversations still receives the tail of the previous turn. Without
        /// a session id it has no way to tell that apart from its own output, so the
        /// text lands in the wrong transcript.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    ToolStarted {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arguments: Option<String>,
        /// Which conversation this belongs to.
        ///
        /// Turn-scoped events outlive the view that started them: a client that
        /// switches conversations still receives the tail of the previous turn. Without
        /// a session id it has no way to tell that apart from its own output, so the
        /// text lands in the wrong transcript.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    ToolFinished {
        name: String,
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        /// Which conversation this belongs to.
        ///
        /// Turn-scoped events outlive the view that started them: a client that
        /// switches conversations still receives the tail of the previous turn. Without
        /// a session id it has no way to tell that apart from its own output, so the
        /// text lands in the wrong transcript.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    TurnCompleted {
        text: String,
        steps: usize,
        tools_run: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_tokens: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_tokens: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_read_tokens: Option<u32>,
        /// Which conversation this belongs to.
        ///
        /// Turn-scoped events outlive the view that started them: a client that
        /// switches conversations still receives the tail of the previous turn. Without
        /// a session id it has no way to tell that apart from its own output, so the
        /// text lands in the wrong transcript.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    TurnFailed {
        message: String,
        /// Which conversation this belongs to.
        ///
        /// Turn-scoped events outlive the view that started them: a client that
        /// switches conversations still receives the tail of the previous turn. Without
        /// a session id it has no way to tell that apart from its own output, so the
        /// text lands in the wrong transcript.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    /// The session's title changed, either because a human renamed it or because it
    /// was generated from the conversation. Carries the final title so clients do not
    /// have to refetch the session list.
    SessionRenamed {
        session_id: String,
        title: String,
    },
    /// The session row changed in a way the sidebar shows: pinned, archived, renamed.
    /// Carrying the whole row lets a client patch it in place and keep scroll position.
    SessionUpdated {
        session: SessionInfo,
    },
    /// The user stopped the turn before it finished.
    TurnCancelled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    /// Untrusted content contained instruction-like text. Informational: the
    /// content still reached the model.
    SuspectedInjection {
        tool: String,
        patterns: usize,
        /// Which conversation this belongs to.
        ///
        /// Turn-scoped events outlive the view that started them: a client that
        /// switches conversations still receives the tail of the previous turn. Without
        /// a session id it has no way to tell that apart from its own output, so the
        /// text lands in the wrong transcript.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    /// A tool call needs a yes/no before it runs.
    ApprovalRequested {
        id: u64,
        tool: String,
        preview: String,
        /// Which conversation this belongs to.
        ///
        /// Turn-scoped events outlive the view that started them: a client that
        /// switches conversations still receives the tail of the previous turn. Without
        /// a session id it has no way to tell that apart from its own output, so the
        /// text lands in the wrong transcript.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    TurnSteered {
        session_id: String,
        prompt: String,
    },
    TurnRedirected {
        session_id: String,
        prompt: String,
    },
    SessionCompacted {
        session_id: String,
        before_messages: usize,
        after_messages: usize,
    },
    SubagentSpawned {
        session_id: String,
        child_session_id: String,
        agent_type: String,
        description: String,
    },
    SubagentFinished {
        session_id: String,
        child_session_id: String,
        summary: String,
        is_error: bool,
    },
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip_through_json() {
        let request = Request::TurnStart {
            session_id: "s1".to_owned(),
            prompt: "hi".to_owned(),
            attachments: None,
        };
        let encoded = serde_json::to_string(&request).expect("encode");
        assert!(encoded.contains("\"method\":\"turn_start\""));
        assert!(!encoded.contains("attachments"));
        let decoded: Request = serde_json::from_str(&encoded).expect("decode");
        assert_eq!(decoded, request);

        let legacy: Request =
            serde_json::from_str(r#"{"method":"turn_start","session_id":"s1","prompt":"hi"}"#)
                .expect("decode legacy turn_start");
        assert_eq!(legacy, request);

        let with_media = Request::TurnStart {
            session_id: "s1".to_owned(),
            prompt: "describe".to_owned(),
            attachments: Some(vec![Attachment {
                kind: AttachmentKind::Image,
                path: "/tmp/a.png".to_owned(),
                mime_type: "image/png".to_owned(),
                file_name: Some("a.png".to_owned()),
                size_bytes: Some(42),
                transcript: None,
                duration_ms: None,
            }]),
        };
        let enc_media = serde_json::to_string(&with_media).expect("encode media");
        let dec_media: Request = serde_json::from_str(&enc_media).expect("decode media");
        assert_eq!(dec_media, with_media);
    }

    #[test]
    fn unknown_events_decode_to_unknown_instead_of_failing() {
        let decoded: ServerEvent =
            serde_json::from_str(r#"{"event":"some_future_event","x":1}"#).expect("decode");
        assert_eq!(decoded, ServerEvent::Unknown);
    }

    #[test]
    fn events_round_trip() {
        let event = ServerEvent::ToolFinished {
            session_id: None,
            name: "exec_command".to_owned(),
            is_error: true,
            call_id: Some("call_1".to_owned()),
            output: Some("exit_code: 1".to_owned()),
        };
        let encoded = serde_json::to_string(&event).expect("encode");
        let decoded: ServerEvent = serde_json::from_str(&encoded).expect("decode");
        assert_eq!(decoded, event);

        // Legacy ToolStarted/ToolFinished without optional metadata must still decode.
        let legacy: ServerEvent =
            serde_json::from_str(r#"{"event":"tool_started","name":"read_file"}"#)
                .expect("decode legacy");
        assert_eq!(
            legacy,
            ServerEvent::ToolStarted {
                session_id: None,
                name: "read_file".to_owned(),
                call_id: None,
                arguments: None,
            }
        );

        let sub = ServerEvent::SubagentSpawned {
            session_id: "s1".to_owned(),
            child_session_id: "s2".to_owned(),
            agent_type: "Explore".to_owned(),
            description: "scan crate".to_owned(),
        };
        let enc_sub = serde_json::to_string(&sub).expect("encode");
        let dec_sub: ServerEvent = serde_json::from_str(&enc_sub).expect("decode");
        assert_eq!(dec_sub, sub);
    }

    #[test]
    fn management_requests_round_trip() {
        let req = Request::SettingsUpdate {
            update: Box::new(WebSettingsUpdate {
                model: Some("deepseek-reasoner".to_owned()),
                api_key: Some("sk-secret".to_owned()),
                ..WebSettingsUpdate::default()
            }),
        };
        let raw = serde_json::to_string(&req).expect("serialize");
        assert!(raw.contains("\"method\":\"settings_update\""));
        assert_eq!(serde_json::from_str::<Request>(&raw).expect("de"), req);
    }
}
