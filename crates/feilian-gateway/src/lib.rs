//! The Feilian daemon.
//!
//! The daemon is the single session authority: it owns the database, runs turns,
//! and streams events to whichever client asked. Clients never touch SQLite
//! (AGENTS.md invariant 5).
//!
//! Transport is newline-delimited JSON over a Unix socket. One connection is
//! handled sequentially: a client that starts a turn receives that turn's events
//! on the same stream, then a final response.

use std::collections::HashMap;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use feilian_config::{CliOverrides, HooksSection, ResolvedConfig, WireKind};
use feilian_core::TurnControl;
use feilian_protocol::{PROTOCOL_VERSION, Request, Response, ServerEvent, SessionInfo};
use feilian_store::{NewSession, Store, StoreError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

mod approver;
mod reviewer;
mod subagent;
mod turn;

#[cfg(test)]
mod tests;

pub use approver::{ApprovalMode, ApprovalRegistry};
pub use reviewer::{Judge, LlmJudge, Verdict};

#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("failed to bind the socket")]
    Bind(#[source] std::io::Error),
    #[error("failed to accept a connection")]
    Accept(#[source] std::io::Error),
    #[error("i/o error on the client connection")]
    Io(#[from] std::io::Error),
    #[error("persistence failed")]
    Store(#[from] StoreError),
}

pub type Result<T> = std::result::Result<T, GatewayError>;

/// Resolved runtime settings used by the daemon.
#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub provider: String,
    pub wire: WireKind,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub context_window: u32,
    pub approval_mode: ApprovalMode,
    pub allow_rules: Vec<String>,
    pub deny_rules: Vec<String>,
    pub auto_review: bool,
    pub review_model: String,
    pub compact_trigger_messages: usize,
    pub compact_trigger_percent: u8,
    pub microcompact_keep_recent: usize,
    pub max_steps: usize,
    pub search_endpoint: Option<String>,
    pub search_api_key: Option<String>,
    pub home: Option<PathBuf>,
    pub memory_budgets: feilian_memory::MemoryBudgets,
    pub hooks: HooksSection,
}

impl From<ResolvedConfig> for ModelConfig {
    fn from(cfg: ResolvedConfig) -> Self {
        Self {
            provider: cfg.provider,
            wire: cfg.wire,
            base_url: cfg.base_url,
            api_key: cfg.api_key,
            model: cfg.model,
            context_window: cfg.context_window,
            approval_mode: cfg.approval_mode,
            allow_rules: cfg.allow_rules,
            deny_rules: cfg.deny_rules,
            auto_review: cfg.auto_review,
            review_model: cfg.review_model,
            compact_trigger_messages: cfg.compact_trigger_messages,
            compact_trigger_percent: cfg.compact_trigger_percent,
            microcompact_keep_recent: cfg.microcompact_keep_recent,
            max_steps: cfg.max_steps,
            search_endpoint: cfg.search_endpoint,
            search_api_key: cfg.search_api_key,
            home: Some(cfg.home),
            memory_budgets: feilian_memory::MemoryBudgets {
                memory_chars: cfg
                    .memory_chars
                    .unwrap_or(feilian_memory::DEFAULT_MEMORY_CHAR_LIMIT),
                user_chars: cfg
                    .user_chars
                    .unwrap_or(feilian_memory::DEFAULT_USER_CHAR_LIMIT),
                max_lines: cfg
                    .memory_max_lines
                    .unwrap_or(feilian_memory::MAX_ENTRYPOINT_LINES),
            },
            hooks: cfg.hooks,
        }
    }
}

impl ModelConfig {
    pub fn load(home: &Path) -> Result<Self> {
        let resolved = feilian_config::resolve(home, &CliOverrides::default()).map_err(|err| {
            GatewayError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                err.to_string(),
            ))
        })?;
        Ok(resolved.into())
    }

    pub fn from_env() -> Result<Self> {
        Self::load(&feilian_config::feilian_home())
    }
}

#[derive(Default)]
struct BroadcastHub {
    watchers: HashMap<String, Vec<(u64, mpsc::UnboundedSender<String>)>>,
}

pub struct Gateway {
    pub(crate) store: Arc<Store>,
    pub(crate) model: ModelConfig,
    pub(crate) workspace: PathBuf,
    next_conn_id: AtomicU64,
    hub: std::sync::Mutex<BroadcastHub>,
    /// In-flight turns, keyed by session. Controls interrupt, steer, and redirect.
    running: std::sync::Mutex<HashMap<String, Arc<TurnControl>>>,
    pub(crate) approvals: Arc<ApprovalRegistry>,
    /// `None` disables automated review and sends every ambiguous call to a human.
    pub(crate) judge: Option<Arc<dyn Judge>>,
    /// Approval mode per session, decided when the session is created.
    pub(crate) session_modes: std::sync::Mutex<HashMap<String, ApprovalMode>>,
    /// Sessions whose client can answer an approval prompt.
    pub(crate) interactive_sessions: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Per-session read-before-write file state shared across turns.
    pub(crate) session_reads: std::sync::Mutex<HashMap<String, feilian_tools::ReadFileCache>>,
    /// Last reported input token count per session for budget-driven compaction.
    pub(crate) session_tokens: std::sync::Mutex<HashMap<String, u32>>,
}

impl Gateway {
    pub fn new(store: Arc<Store>, model: ModelConfig, workspace: impl Into<PathBuf>) -> Self {
        let judge = approver::auto_review_judge(&model);
        Self {
            store,
            model,
            workspace: workspace.into(),
            next_conn_id: AtomicU64::new(1),
            hub: std::sync::Mutex::new(BroadcastHub::default()),
            running: std::sync::Mutex::new(HashMap::new()),
            approvals: Arc::new(ApprovalRegistry::default()),
            judge,
            session_modes: std::sync::Mutex::new(HashMap::new()),
            interactive_sessions: std::sync::Mutex::new(std::collections::HashSet::new()),
            session_reads: std::sync::Mutex::new(HashMap::new()),
            session_tokens: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Bind the UDS listener, lock permissions to `0600`, and verify peer UIDs.
    pub async fn bind(socket: &Path) -> Result<(UnixListener, u32)> {
        if socket.exists() {
            // A stale socket from a crash would otherwise make bind fail forever.
            std::fs::remove_file(socket)?;
        }
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let listener = UnixListener::bind(socket).map_err(GatewayError::Bind)?;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
        let expected_uid = std::fs::metadata(socket)?.uid();
        Ok((listener, expected_uid))
    }

    /// Bind the socket and serve forever.
    pub async fn serve(self: Arc<Self>, socket: &Path) -> Result<()> {
        let (listener, expected_uid) = Self::bind(socket).await?;

        loop {
            let (stream, _peer) = listener.accept().await.map_err(GatewayError::Accept)?;
            match stream.peer_cred() {
                Ok(cred) if cred.uid() == expected_uid => {}
                Ok(_) => {
                    eprintln!("rejected connection from unexpected uid");
                    continue;
                }
                Err(error) => {
                    eprintln!("rejected connection without peer credentials: {error}");
                    continue;
                }
            }
            let gateway = Arc::clone(&self);
            tokio::spawn(async move {
                if let Err(error) = gateway.handle(stream).await {
                    eprintln!("client connection ended: {error}");
                }
            });
        }
    }

    async fn handle(self: &Arc<Self>, stream: UnixStream) -> Result<()> {
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let (read_half, write_half) = stream.into_split();
        let mut lines = BufReader::new(read_half).lines();

        // One task owns the write half; everyone else sends lines. This keeps
        // the socket serialized without a lock held across an await, and it
        // means a slow client cannot stall the turn loop.
        let (writer, mut outbox) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let mut out = BufWriter::new(write_half);
            while let Some(line) = outbox.recv().await {
                if out.write_all(line.as_bytes()).await.is_err()
                    || out.write_all(b"\n").await.is_err()
                    || out.flush().await.is_err()
                {
                    break;
                }
            }
        });

        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            let request: Request = match serde_json::from_str(&line) {
                Ok(request) => request,
                Err(error) => {
                    write_json(
                        &writer,
                        &Response::Error {
                            message: error.to_string(),
                        },
                    );
                    continue;
                }
            };

            self.dispatch(conn_id, request, &writer).await?;
        }
        self.unsubscribe_conn(conn_id);
        Ok(())
    }

    async fn dispatch(
        self: &Arc<Self>,
        conn_id: u64,
        request: Request,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        match request {
            Request::Initialize { .. }
            | Request::SessionCreate { .. }
            | Request::SessionList
            | Request::SessionResume { .. }
            | Request::SessionMessages { .. }
            | Request::SessionEvents { .. }
            | Request::SessionSubscribe { .. }
            | Request::SessionModeSet { .. } => self.dispatch_session(conn_id, request, writer),
            Request::SessionCompact { session_id } => {
                self.compact_session(conn_id, &session_id, writer).await
            }
            other => {
                self.dispatch_turn_control(conn_id, other, writer);
                Ok(())
            }
        }
    }

    fn dispatch_session(
        &self,
        conn_id: u64,
        request: Request,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        match request {
            Request::Initialize {
                client: _,
                protocol_version,
            } => {
                if protocol_version != PROTOCOL_VERSION {
                    write_json(
                        writer,
                        &Response::Error {
                            message: format!(
                                "protocol mismatch: client speaks v{protocol_version}, daemon speaks v{PROTOCOL_VERSION}"
                            ),
                        },
                    );
                    return Ok(());
                }
                write_json(
                    writer,
                    &Response::Initialized {
                        protocol_version: PROTOCOL_VERSION,
                    },
                );
            }
            Request::SessionCreate {
                title,
                cwd,
                interactive,
            } => self.create_session_rpc(title, cwd, interactive, writer)?,
            Request::SessionList => {
                let sessions = self.store.list_sessions(50)?.iter().map(to_info).collect();
                write_json(writer, &Response::Sessions { sessions });
            }
            Request::SessionResume { session_id } => match self.store.session(&session_id)? {
                Some(session) => write_json(
                    writer,
                    &Response::Session {
                        session: to_info(&session),
                    },
                ),
                None => write_json(
                    writer,
                    &Response::Error {
                        message: format!("no such session: {session_id}"),
                    },
                ),
            },
            Request::SessionMessages { session_id } => {
                let messages = self
                    .store
                    .messages(&session_id)?
                    .into_iter()
                    .map(|message| feilian_protocol::StoredMessage {
                        seq: message.seq,
                        role: message.role,
                        content: message.content,
                    })
                    .collect();
                write_json(writer, &Response::Messages { messages });
            }
            Request::SessionEvents {
                session_id,
                from_seq,
            } => {
                let events = self
                    .store
                    .events_since(&session_id, from_seq)?
                    .into_iter()
                    .filter_map(|(seq, payload)| {
                        serde_json::from_str(&payload)
                            .ok()
                            .map(|payload| feilian_protocol::StoredEvent { seq, payload })
                    })
                    .collect();
                write_json(writer, &Response::Events { events });
            }
            Request::SessionSubscribe {
                session_id,
                from_seq,
            } => {
                self.subscribe_conn(conn_id, &session_id, from_seq, writer)?;
            }
            Request::SessionModeSet { session_id, mode } => {
                self.set_session_mode(&session_id, &mode, writer)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn create_session_rpc(
        &self,
        title: String,
        cwd: String,
        interactive: Option<bool>,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let mode = self.model.approval_mode;
        let session = self.store.create_session(NewSession {
            title,
            cwd,
            provider: Some(self.model.base_url.clone()),
            model: Some(self.model.model.clone()),
            parent_id: None,
        })?;
        if let Ok(mut modes) = self.session_modes.lock() {
            modes.insert(session.id.clone(), mode);
        }
        if let Ok(mut sessions) = self.interactive_sessions.lock() {
            if interactive.unwrap_or(true) {
                sessions.insert(session.id.clone());
            } else {
                sessions.remove(&session.id);
            }
        }
        write_json(
            writer,
            &Response::Session {
                session: to_info(&session),
            },
        );
        Ok(())
    }

    fn dispatch_turn_control(
        self: &Arc<Self>,
        conn_id: u64,
        request: Request,
        writer: &mpsc::UnboundedSender<String>,
    ) {
        match request {
            Request::TurnStart { session_id, prompt } => {
                let gw = Arc::clone(self);
                let w = writer.clone();
                tokio::spawn(async move {
                    if let Err(error) = gw.run_turn(Some(conn_id), &session_id, &prompt, &w).await {
                        write_json(
                            &w,
                            &Response::Error {
                                message: error.to_string(),
                            },
                        );
                    }
                });
            }
            Request::ApprovalRespond { id, approved } => {
                if self.approvals.resolve(id, approved) {
                    write_json(writer, &Response::ApprovalRecorded);
                } else {
                    write_json(
                        writer,
                        &Response::Error {
                            message: format!("no pending approval with id {id}"),
                        },
                    );
                }
            }
            Request::TurnInterrupt { session_id } => {
                if self.interrupt(&session_id) {
                    write_json(writer, &Response::Interrupted);
                } else {
                    write_json(
                        writer,
                        &Response::Error {
                            message: format!("no turn in flight for session {session_id}"),
                        },
                    );
                }
            }
            Request::TurnSteer { session_id, prompt } => {
                if prompt.trim().is_empty() {
                    write_json(
                        writer,
                        &Response::Error {
                            message: "steer prompt cannot be empty".to_owned(),
                        },
                    );
                } else if self.steer(&session_id, &prompt) {
                    write_json(writer, &Response::Steered);
                } else {
                    write_json(
                        writer,
                        &Response::Error {
                            message: format!("no turn in flight for session {session_id}"),
                        },
                    );
                }
            }
            Request::TurnRedirect { session_id, prompt } => {
                if prompt.trim().is_empty() {
                    write_json(
                        writer,
                        &Response::Error {
                            message: "redirect prompt cannot be empty".to_owned(),
                        },
                    );
                } else if self.redirect(&session_id, &prompt) {
                    write_json(writer, &Response::Redirected);
                } else {
                    write_json(
                        writer,
                        &Response::Error {
                            message: format!("no turn in flight for session {session_id}"),
                        },
                    );
                }
            }
            _ => {}
        }
    }

    /// Persist then push to the originating client and all session subscribers.
    pub(crate) fn publish(
        &self,
        session_id: &str,
        event: &ServerEvent,
        origin: Option<(u64, &mpsc::UnboundedSender<String>)>,
    ) {
        let payload = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
        let Ok(mut hub) = self.hub.lock() else {
            return;
        };
        if let Err(error) = self.store.append_event(session_id, &payload) {
            eprintln!("failed to persist event for {session_id}: {error}");
        }
        if let Some((_, tx)) = origin {
            let _ = tx.send(payload.clone());
        }
        if let Some(list) = hub.watchers.get_mut(session_id) {
            let origin_id = origin.map(|(id, _)| id);
            list.retain(|(wid, wtx)| {
                if Some(*wid) == origin_id {
                    return !wtx.is_closed();
                }
                wtx.send(payload.clone()).is_ok()
            });
        }
    }

    fn subscribe_conn(
        &self,
        conn_id: u64,
        session_id: &str,
        from_seq: Option<i64>,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        if self.store.session(session_id)?.is_none() {
            write_json(
                writer,
                &Response::Error {
                    message: format!("no such session: {session_id}"),
                },
            );
            return Ok(());
        }
        let Ok(mut hub) = self.hub.lock() else {
            return Ok(());
        };
        for list in hub.watchers.values_mut() {
            list.retain(|(wid, _)| *wid != conn_id);
        }
        let events = self.store.events_since(session_id, from_seq.unwrap_or(1))?;
        let last_seq = events.last().map(|(seq, _)| *seq).unwrap_or(0);
        write_json(
            writer,
            &Response::Subscribed {
                session_id: session_id.to_owned(),
                last_seq,
            },
        );
        for (_, payload) in events {
            let _ = writer.send(payload);
        }
        hub.watchers
            .entry(session_id.to_owned())
            .or_default()
            .push((conn_id, writer.clone()));
        Ok(())
    }

    fn unsubscribe_conn(&self, conn_id: u64) {
        if let Ok(mut hub) = self.hub.lock() {
            for list in hub.watchers.values_mut() {
                list.retain(|(wid, wtx)| *wid != conn_id && !wtx.is_closed());
            }
        }
    }

    async fn compact_session(
        self: &Arc<Self>,
        conn_id: u64,
        session_id: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let busy = self
            .running
            .lock()
            .map(|r| r.contains_key(session_id))
            .unwrap_or(false);
        if busy {
            write_json(
                writer,
                &Response::Error {
                    message: "cannot compact while a turn is running on this session".to_owned(),
                },
            );
            return Ok(());
        }
        let workspace = self.session_workspace(session_id)?;
        let control = Arc::new(TurnControl::new());
        let agent = self.build_session_agent(
            session_id,
            &workspace,
            writer,
            control,
            Some((conn_id, writer.clone())),
        );
        match agent.force_compact(session_id).await {
            Ok((_, before_messages, after_messages)) => {
                if let Ok(mut tokens) = self.session_tokens.lock() {
                    tokens.remove(session_id);
                }
                let evt = ServerEvent::SessionCompacted {
                    session_id: session_id.to_owned(),
                    before_messages,
                    after_messages,
                };
                self.publish(session_id, &evt, Some((conn_id, writer)));
                write_json(
                    writer,
                    &Response::Compacted {
                        before_messages,
                        after_messages,
                    },
                );
            }
            Err(error) => {
                write_json(
                    writer,
                    &Response::Error {
                        message: format!("compaction failed: {error}"),
                    },
                );
            }
        }
        Ok(())
    }

    fn set_session_mode(
        &self,
        session_id: &str,
        mode: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let Some(parsed) = ApprovalMode::parse(mode) else {
            write_json(
                writer,
                &Response::Error {
                    message: format!(
                        "unknown approval mode `{mode}`; expected default, auto, dont_ask, or bypass"
                    ),
                },
            );
            return Ok(());
        };
        if self.store.session(session_id)?.is_none() {
            write_json(
                writer,
                &Response::Error {
                    message: format!("no such session: {session_id}"),
                },
            );
            return Ok(());
        }
        if let Ok(mut modes) = self.session_modes.lock() {
            modes.insert(session_id.to_owned(), parsed);
        }
        let normalized = match parsed {
            ApprovalMode::Default => "default",
            ApprovalMode::Auto => "auto",
            ApprovalMode::DontAsk => "dont_ask",
            ApprovalMode::Bypass => "bypass",
        };
        write_json(
            writer,
            &Response::ModeUpdated {
                mode: normalized.to_owned(),
            },
        );
        Ok(())
    }

    /// Register a turn, returning its control handle. `None` means the session
    /// already has one in flight.
    pub(crate) fn mark_running(&self, session_id: &str) -> Option<Arc<TurnControl>> {
        match self.running.lock() {
            Ok(mut running) => {
                if running.contains_key(session_id) {
                    return None;
                }
                let control = Arc::new(TurnControl::new());
                running.insert(session_id.to_owned(), Arc::clone(&control));
                Some(control)
            }
            Err(_) => None,
        }
    }

    pub(crate) fn mark_finished(&self, session_id: &str) {
        if let Ok(mut running) = self.running.lock() {
            running.remove(session_id);
        }
    }

    /// Stop the active turn on `session_id`, if any.
    fn interrupt(&self, session_id: &str) -> bool {
        let control = self
            .running
            .lock()
            .ok()
            .and_then(|running| running.get(session_id).cloned());
        match control {
            Some(control) => {
                control.interrupt();
                true
            }
            None => false,
        }
    }

    fn steer(&self, session_id: &str, prompt: &str) -> bool {
        let control = self
            .running
            .lock()
            .ok()
            .and_then(|running| running.get(session_id).cloned());
        match control {
            Some(control) => {
                control.steer(prompt);
                true
            }
            None => false,
        }
    }

    fn redirect(&self, session_id: &str, prompt: &str) -> bool {
        let control = self
            .running
            .lock()
            .ok()
            .and_then(|running| running.get(session_id).cloned());
        match control {
            Some(control) => {
                control.redirect(prompt);
                true
            }
            None => false,
        }
    }
}

/// Hand a JSON value to the connection's writer task.
///
/// A closed channel means the client is gone; that is not an error worth
/// propagating into the turn.
pub(crate) fn write_json<T: serde::Serialize>(writer: &mpsc::UnboundedSender<String>, value: &T) {
    if let Ok(line) = serde_json::to_string(value) {
        let _ = writer.send(line);
    }
}

fn to_info(session: &feilian_store::Session) -> SessionInfo {
    SessionInfo {
        id: session.id.clone(),
        title: session.title.clone(),
        cwd: session.cwd.clone(),
        updated_at: session.updated_at,
    }
}
