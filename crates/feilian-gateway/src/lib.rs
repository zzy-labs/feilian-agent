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
use feilian_protocol::{Request, Response, ServerEvent};
use feilian_store::{Store, StoreError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

mod approver;
mod im_rpc;
mod reviewer;
mod session_rpc;
mod subagent;
mod turn;

#[cfg(test)]
mod tests;

pub use approver::{ApprovalMode, ApprovalRegistry};
pub use reviewer::{Judge, LlmJudge, Verdict};

#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("egress filtering is not enforceable here: {0}")]
    EgressUnsupported(String),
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
    pub approval_timeout_secs: u64,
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
            approval_timeout_secs: cfg.approval_timeout_secs,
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
    /// The egress proxy's port, when `[sandbox] egress.allow` is configured.
    ///
    /// `Some` means the sandbox may reach only this port and the proxy decides what is
    /// reachable from there; `None` means the ordinary network posture applies.
    pub(crate) egress_port: Option<u16>,
    /// Per-session read-before-write file state shared across turns.
    pub(crate) session_reads: std::sync::Mutex<HashMap<String, feilian_tools::ReadFileCache>>,
    /// Last reported input token count per session for budget-driven compaction.
    pub(crate) session_tokens: std::sync::Mutex<HashMap<String, u32>>,
}

impl Gateway {
    /// Start the egress proxy if the configuration asks for one.
    ///
    /// Returns the bound port. A policy with no allow list is a configuration mistake
    /// and is reported rather than silently treated as "no egress control".
    pub async fn start_egress(allow: Vec<String>, deny: Vec<String>) -> Result<Option<u16>> {
        if allow.is_empty() && deny.is_empty() {
            return Ok(None);
        }
        if !cfg!(target_os = "macos") {
            return Err(crate::GatewayError::EgressUnsupported(
                "the egress allowlist needs a sandbox that can restrict outbound to the \
                 proxy's port; on Linux a network namespace either has no route (so the \
                 proxy is unreachable) or has a raw one (so nothing is filtered). Use \
                 [sandbox] network = true for raw access until a user-space TCP stack \
                 lands."
                    .to_owned(),
            ));
        }
        let policy = feilian_network::EgressPolicy::new(allow, deny);
        let (address, _handle) = feilian_network::Proxy::new(policy)
            .serve()
            .await
            .map_err(|error| crate::GatewayError::EgressUnsupported(error.to_string()))?;
        tracing::info!(port = address.port(), "egress proxy listening on loopback");
        Ok(Some(address.port()))
    }

    /// Record the egress proxy's port so turns can route through it.
    pub fn with_egress_port(mut self, port: Option<u16>) -> Self {
        self.egress_port = port;
        self
    }

    pub fn new(store: Arc<Store>, model: ModelConfig, workspace: impl Into<PathBuf>) -> Self {
        let judge = approver::auto_review_judge(&model);
        Self {
            egress_port: None,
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
        let (_tx, rx) = tokio::sync::watch::channel(false);
        self.serve_with_shutdown(socket, rx).await
    }

    /// Bind the socket and serve until `shutdown` signals `true`.
    pub async fn serve_with_shutdown(
        self: Arc<Self>,
        socket: &Path,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        self.serve_with_ready(socket, None, shutdown).await
    }

    /// Bind the socket, signal readiness, and serve until `shutdown` signals `true`.
    pub async fn serve_with_ready(
        self: Arc<Self>,
        socket: &Path,
        ready: Option<tokio::sync::oneshot::Sender<()>>,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        let (listener, expected_uid) = Self::bind(socket).await?;
        tracing::info!(socket = %socket.display(), "gateway listening");
        if let Some(tx) = ready {
            let _ = tx.send(());
        }

        loop {
            if *shutdown.borrow() {
                return Ok(());
            }
            let accept_res = tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return Ok(());
                    }
                    continue;
                }
                res = listener.accept() => res,
            };
            let (stream, _peer) = accept_res.map_err(GatewayError::Accept)?;
            match stream.peer_cred() {
                Ok(cred) if cred.uid() == expected_uid => {}
                Ok(_) => {
                    tracing::warn!("rejected UDS connection from unexpected uid");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(error = %error, "rejected UDS connection without peer credentials");
                    continue;
                }
            }
            let gateway = Arc::clone(&self);
            tokio::spawn(async move {
                if let Err(error) = gateway.handle(stream).await {
                    tracing::debug!(error = %error, "client connection ended");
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
            Request::ImBindingGet { .. }
            | Request::ImBindingSet { .. }
            | Request::ImEventClaim { .. }
            | Request::ImCursorGet { .. }
            | Request::ImCursorSet { .. } => self.dispatch_im_rpc(request, writer),
            Request::SessionCompact { session_id } => {
                self.compact_session(conn_id, &session_id, writer).await
            }
            other => {
                self.dispatch_turn_control(conn_id, other, writer);
                Ok(())
            }
        }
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
            tracing::warn!(session_id = %session_id, error = %error, "failed to persist event");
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
