//! Client for the Feilian daemon.
//!
//! Shared by the CLI and the TUI so there is exactly one implementation of the
//! wire protocol on the client side. Everything is async; UIs decide how to
//! consume it.

use std::path::{Path, PathBuf};

use feilian_protocol::{
    Attachment, MemorySnapshot, PROTOCOL_VERSION, Request, Response, ServerEvent, SessionInfo,
    SkillDetail, SkillSummary, WebSettingsUpdate, WebSettingsView,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot reach the daemon at {path}: {source}\nstart it with `feilian serve`")]
    Connect {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("i/o error talking to the daemon")]
    Io(#[from] std::io::Error),
    #[error("the daemon closed the connection")]
    Closed,
    #[error("malformed message from the daemon")]
    Decode(#[from] serde_json::Error),
    #[error("daemon error: {0}")]
    Daemon(String),
    #[error("daemon speaks protocol v{daemon}, client speaks v{client}")]
    ProtocolMismatch { client: u32, daemon: u32 },
    #[error("turn cancelled")]
    Interrupted,
}

pub type Result<T> = std::result::Result<T, ClientError>;

/// One connection to the daemon.
pub struct Client {
    stream: BufReader<UnixStream>,
}

impl Client {
    /// Connect using the default socket under `FEILIAN_HOME`.
    pub async fn connect_default() -> Result<Self> {
        let path = default_socket();
        Self::connect(&path).await
    }

    pub async fn connect(socket: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket)
            .await
            .map_err(|source| ClientError::Connect {
                path: socket.to_path_buf(),
                source,
            })?;
        let mut client = Self {
            stream: BufReader::new(stream),
        };
        client.handshake().await?;
        Ok(client)
    }

    async fn handshake(&mut self) -> Result<()> {
        let response = self
            .call(Request::Initialize {
                client: format!("feilian-client/{}", env!("CARGO_PKG_VERSION")),
                protocol_version: PROTOCOL_VERSION,
            })
            .await?;

        match response {
            Response::Initialized { protocol_version } if protocol_version == PROTOCOL_VERSION => {
                Ok(())
            }
            Response::Initialized { protocol_version } => Err(ClientError::ProtocolMismatch {
                client: PROTOCOL_VERSION,
                daemon: protocol_version,
            }),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected handshake response: {other:?}"
            ))),
        }
    }

    /// `interactive` tells the daemon whether this client can answer approval
    /// prompts; a headless caller should pass `false`.
    pub async fn create_session(
        &mut self,
        title: String,
        cwd: String,
        interactive: bool,
    ) -> Result<SessionInfo> {
        match self
            .call(Request::SessionCreate {
                title,
                cwd,
                interactive: Some(interactive),
            })
            .await?
        {
            Response::Session { session } => Ok(session),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn list_sessions(&mut self) -> Result<Vec<SessionInfo>> {
        match self
            .call(Request::SessionList {
                include_archived: false,
            })
            .await?
        {
            Response::Sessions { sessions } => Ok(sessions),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn resume_session(
        &mut self,
        session_id: &str,
        interactive: Option<bool>,
    ) -> Result<SessionInfo> {
        match self
            .call(Request::SessionResume {
                session_id: session_id.to_owned(),
                interactive,
            })
            .await?
        {
            Response::Session { session } => Ok(session),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn im_binding_get(
        &mut self,
        platform: &str,
        account_id: &str,
        chat_id: &str,
        thread_id: &str,
    ) -> Result<Option<feilian_protocol::ImBindingInfo>> {
        match self
            .call(Request::ImBindingGet {
                platform: platform.to_owned(),
                account_id: account_id.to_owned(),
                chat_id: chat_id.to_owned(),
                thread_id: thread_id.to_owned(),
            })
            .await?
        {
            Response::ImBinding { binding } => Ok(binding),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn im_binding_set(
        &mut self,
        platform: &str,
        account_id: &str,
        chat_id: &str,
        thread_id: &str,
        session_id: &str,
    ) -> Result<feilian_protocol::ImBindingInfo> {
        match self
            .call(Request::ImBindingSet {
                platform: platform.to_owned(),
                account_id: account_id.to_owned(),
                chat_id: chat_id.to_owned(),
                thread_id: thread_id.to_owned(),
                session_id: session_id.to_owned(),
            })
            .await?
        {
            Response::ImBinding {
                binding: Some(binding),
            } => Ok(binding),
            Response::ImBinding { binding: None } => Err(ClientError::Daemon(
                "daemon returned empty IM binding after upsert".to_owned(),
            )),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn im_event_claim(
        &mut self,
        platform: &str,
        event_id: &str,
        ttl_secs: i64,
    ) -> Result<bool> {
        match self
            .call(Request::ImEventClaim {
                platform: platform.to_owned(),
                event_id: event_id.to_owned(),
                ttl_secs,
            })
            .await?
        {
            Response::ImEventClaimed { claimed } => Ok(claimed),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn im_cursor_get(
        &mut self,
        platform: &str,
        account_id: &str,
    ) -> Result<Option<String>> {
        match self
            .call(Request::ImCursorGet {
                platform: platform.to_owned(),
                account_id: account_id.to_owned(),
            })
            .await?
        {
            Response::ImCursor { cursor } => Ok(cursor),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn im_cursor_set(
        &mut self,
        platform: &str,
        account_id: &str,
        cursor: &str,
    ) -> Result<()> {
        match self
            .call(Request::ImCursorSet {
                platform: platform.to_owned(),
                account_id: account_id.to_owned(),
                cursor: cursor.to_owned(),
            })
            .await?
        {
            Response::ImCursor { .. } => Ok(()),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Full message history of a session, oldest first.
    pub async fn messages(
        &mut self,
        session_id: &str,
    ) -> Result<Vec<feilian_protocol::StoredMessage>> {
        match self
            .call(Request::SessionMessages {
                session_id: session_id.to_owned(),
            })
            .await?
        {
            Response::Messages { messages } => Ok(messages),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Permanently delete a session and its stored transcript.
    pub async fn delete_session(&mut self, session_id: &str) -> Result<String> {
        match self
            .call(Request::SessionDelete {
                session_id: session_id.to_owned(),
            })
            .await?
        {
            Response::SessionDeleted { session_id } => Ok(session_id),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Replay persisted events from `from_seq` (inclusive).
    pub async fn events_since(
        &mut self,
        session_id: &str,
        from_seq: i64,
    ) -> Result<Vec<feilian_protocol::StoredEvent>> {
        match self
            .call(Request::SessionEvents {
                session_id: session_id.to_owned(),
                from_seq,
            })
            .await?
        {
            Response::Events { events } => Ok(events),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Start a turn and push events into `events` until the turn finishes.
    ///
    /// Returns the final summary. Events arrive in order; the channel closes
    /// when the turn ends.
    pub async fn run_turn(
        &mut self,
        session_id: &str,
        prompt: &str,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<feilian_protocol::TurnSummary> {
        self.run_turn_with_attachments(session_id, prompt, Vec::new(), events)
            .await
    }

    /// Start a turn carrying staged multimodal attachments.
    pub async fn run_turn_with_attachments(
        &mut self,
        session_id: &str,
        prompt: &str,
        attachments: Vec<Attachment>,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<feilian_protocol::TurnSummary> {
        self.send(Request::TurnStart {
            session_id: session_id.to_owned(),
            prompt: prompt.to_owned(),
            attachments: (!attachments.is_empty()).then_some(attachments),
        })
        .await?;

        loop {
            let line = self.read_line().await?;
            let value: serde_json::Value = serde_json::from_str(line.trim())?;

            if value.get("event").is_some() {
                let event: ServerEvent = serde_json::from_value(value)?;
                // A dropped receiver means the UI went away; stop cleanly.
                let _ = events.send(event);
                continue;
            }

            match serde_json::from_value::<Response>(value)? {
                Response::TurnCompleted { outcome } => return Ok(outcome),
                Response::Interrupted => return Err(ClientError::Interrupted),
                Response::Error { message } => return Err(ClientError::Daemon(message)),
                other => {
                    return Err(ClientError::Daemon(format!(
                        "unexpected response: {other:?}"
                    )));
                }
            }
        }
    }

    /// Answer a pending approval request.
    ///
    /// Like `interrupt`, this travels on the control connection: the turn
    /// connection is blocked waiting for exactly this answer.
    pub async fn respond_approval(&mut self, id: u64, approved: bool) -> Result<()> {
        match self.call(Request::ApprovalRespond { id, approved }).await? {
            Response::ApprovalRecorded => Ok(()),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Stop the turn running on `session_id`.
    ///
    /// Must be sent on its own connection: the connection carrying the turn is
    /// busy reading that turn's event stream.
    pub async fn interrupt(&mut self, session_id: &str) -> Result<()> {
        match self
            .call(Request::TurnInterrupt {
                session_id: session_id.to_owned(),
            })
            .await?
        {
            Response::Interrupted => Ok(()),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Queue steering guidance into the running turn for `session_id`.
    pub async fn steer(&mut self, session_id: &str, prompt: &str) -> Result<()> {
        match self
            .call(Request::TurnSteer {
                session_id: session_id.to_owned(),
                prompt: prompt.to_owned(),
            })
            .await?
        {
            Response::Steered => Ok(()),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Redirect the active turn for `session_id` immediately.
    pub async fn redirect(&mut self, session_id: &str, prompt: &str) -> Result<()> {
        match self
            .call(Request::TurnRedirect {
                session_id: session_id.to_owned(),
                prompt: prompt.to_owned(),
            })
            .await?
        {
            Response::Redirected => Ok(()),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Manually compact history for `session_id`.
    pub async fn compact(&mut self, session_id: &str) -> Result<(usize, usize)> {
        match self
            .call(Request::SessionCompact {
                session_id: session_id.to_owned(),
            })
            .await?
        {
            Response::Compacted {
                before_messages,
                after_messages,
            } => Ok((before_messages, after_messages)),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Switch the session approval mode (`default`, `auto`, `dont_ask`, `bypass`).
    pub async fn set_mode(&mut self, session_id: &str, mode: &str) -> Result<String> {
        match self
            .call(Request::SessionModeSet {
                session_id: session_id.to_owned(),
                mode: mode.to_owned(),
            })
            .await?
        {
            Response::ModeUpdated { mode } => Ok(mode),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn settings_get(&mut self) -> Result<WebSettingsView> {
        match self.call(Request::SettingsGet).await? {
            Response::Settings { settings } => Ok(*settings),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn settings_update(&mut self, update: WebSettingsUpdate) -> Result<WebSettingsView> {
        match self
            .call(Request::SettingsUpdate {
                update: Box::new(update),
            })
            .await?
        {
            Response::Settings { settings } => Ok(*settings),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn skills_list(&mut self) -> Result<Vec<SkillSummary>> {
        match self.call(Request::SkillsList).await? {
            Response::Skills { skills } => Ok(skills),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn skill_get(&mut self, name: &str) -> Result<SkillDetail> {
        match self
            .call(Request::SkillGet {
                name: name.to_owned(),
            })
            .await?
        {
            Response::Skill { skill } => Ok(skill),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn skill_set_enabled(&mut self, name: &str, enabled: bool) -> Result<bool> {
        match self
            .call(Request::SkillSetEnabled {
                name: name.to_owned(),
                enabled,
            })
            .await?
        {
            Response::SkillUpdated { enabled, .. } => Ok(enabled),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn memory_list(&mut self) -> Result<MemorySnapshot> {
        match self.call(Request::MemoryList).await? {
            Response::Memory { snapshot } => Ok(snapshot),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn memory_set(
        &mut self,
        scope: &str,
        key: &str,
        content: &str,
    ) -> Result<MemorySnapshot> {
        match self
            .call(Request::MemorySet {
                scope: scope.to_owned(),
                key: key.to_owned(),
                content: content.to_owned(),
            })
            .await?
        {
            Response::Memory { snapshot } => Ok(snapshot),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    pub async fn memory_remove(&mut self, scope: &str, key: &str) -> Result<MemorySnapshot> {
        match self
            .call(Request::MemoryRemove {
                scope: scope.to_owned(),
                key: key.to_owned(),
            })
            .await?
        {
            Response::Memory { snapshot } => Ok(snapshot),
            Response::Error { message } => Err(ClientError::Daemon(message)),
            other => Err(ClientError::Daemon(format!(
                "unexpected response: {other:?}"
            ))),
        }
    }

    /// Subscribe to live events on `session_id`, optionally replaying from `from_seq`.
    pub async fn subscribe(
        &mut self,
        session_id: &str,
        from_seq: Option<i64>,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<()> {
        match self
            .call(Request::SessionSubscribe {
                session_id: session_id.to_owned(),
                from_seq,
            })
            .await?
        {
            Response::Subscribed { .. } => {}
            Response::Error { message } => return Err(ClientError::Daemon(message)),
            other => {
                return Err(ClientError::Daemon(format!(
                    "unexpected response: {other:?}"
                )));
            }
        }

        loop {
            let line = match self.read_line().await {
                Ok(line) => line,
                Err(ClientError::Closed) => return Ok(()),
                Err(err) => return Err(err),
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let event: ServerEvent = serde_json::from_str(trimmed)?;
            if events.send(event).is_err() {
                return Ok(());
            }
        }
    }

    async fn call(&mut self, request: Request) -> Result<Response> {
        self.send(request).await?;
        let line = self.read_line().await?;
        Ok(serde_json::from_str(line.trim())?)
    }

    async fn send(&mut self, request: Request) -> Result<()> {
        let mut line = serde_json::to_string(&request)?;
        line.push('\n');
        self.stream.get_mut().write_all(line.as_bytes()).await?;
        self.stream.get_mut().flush().await?;
        Ok(())
    }

    async fn read_line(&mut self) -> Result<String> {
        let mut line = String::new();
        if self.stream.read_line(&mut line).await? == 0 {
            return Err(ClientError::Closed);
        }
        Ok(line)
    }
}

/// Socket path used when the caller does not name one.
pub fn default_socket() -> PathBuf {
    feilian_config::feilian_home().join("feilian.sock")
}
