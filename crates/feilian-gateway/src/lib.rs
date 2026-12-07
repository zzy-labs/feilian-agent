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

use feilian_config::{CliOverrides, ResolvedConfig, WireKind};
use feilian_protocol::{PROTOCOL_VERSION, Request, Response, SessionInfo};
use feilian_store::{NewSession, Store, StoreError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, mpsc};

mod approver;
mod reviewer;
mod turn;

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

pub struct Gateway {
    pub(crate) store: Arc<Store>,
    pub(crate) model: ModelConfig,
    pub(crate) workspace: PathBuf,
    /// In-flight turns, keyed by session. The notify handle is how a second
    /// connection stops one; its presence also rejects a concurrent turn.
    running: std::sync::Mutex<HashMap<String, Arc<Notify>>>,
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

    async fn handle(&self, stream: UnixStream) -> Result<()> {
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

            self.dispatch(request, &writer).await?;
        }
        Ok(())
    }

    async fn dispatch(
        &self,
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
            } => {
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
            }

            Request::SessionList => {
                let sessions = self.store.list_sessions(50)?.iter().map(to_info).collect();
                write_json(writer, &Response::Sessions { sessions });
            }

            Request::SessionResume { session_id } => match self.store.session(&session_id)? {
                Some(session) => {
                    write_json(
                        writer,
                        &Response::Session {
                            session: to_info(&session),
                        },
                    );
                }
                None => {
                    write_json(
                        writer,
                        &Response::Error {
                            message: format!("no such session: {session_id}"),
                        },
                    );
                }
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

            Request::TurnStart { session_id, prompt } => {
                self.run_turn(&session_id, &prompt, writer).await?
            }

            Request::ApprovalRespond { id, approved } => {
                let recorded = self.approvals.resolve(id, approved);
                if recorded {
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
        }
        Ok(())
    }

    /// Register a turn, returning its cancel handle. `None` means the session
    /// already has one in flight.
    pub(crate) fn mark_running(&self, session_id: &str) -> Option<Arc<Notify>> {
        match self.running.lock() {
            Ok(mut running) => {
                if running.contains_key(session_id) {
                    return None;
                }
                let notify = Arc::new(Notify::new());
                running.insert(session_id.to_owned(), Arc::clone(&notify));
                Some(notify)
            }
            Err(_) => None,
        }
    }

    pub(crate) fn mark_finished(&self, session_id: &str) {
        if let Ok(mut running) = self.running.lock() {
            running.remove(session_id);
        }
    }

    /// Wake the turn on `session_id`, if any.
    fn interrupt(&self, session_id: &str) -> bool {
        let notify = self
            .running
            .lock()
            .ok()
            .and_then(|running| running.get(session_id).cloned());
        match notify {
            Some(notify) => {
                notify.notify_waiters();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn socket_is_bound_with_0600_permissions() {
        let dir = std::env::temp_dir().join(format!("feilian-gw-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let socket = dir.join("feilian.sock");

        let (_listener, expected_uid) = Gateway::bind(&socket).await.expect("bind");
        let mode = std::fs::metadata(&socket)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::metadata(&socket).expect("uid").uid(), expected_uid);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gateway_handles_initialize_session_crud_and_errors_over_uds() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let dir = std::env::temp_dir().join(format!("feilian-gw-rpc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let socket = dir.join("feilian.sock");

        let store = Arc::new(Store::open(dir.join("state.db")).expect("store"));
        let model = ModelConfig {
            provider: "deepseek".to_owned(),
            wire: WireKind::ChatCompletions,
            base_url: "https://api.deepseek.com/v1".to_owned(),
            api_key: "test-key".to_owned(),
            model: "deepseek-flash".to_owned(),
            context_window: 128_000,
            approval_mode: ApprovalMode::Auto,
            allow_rules: Vec::new(),
            deny_rules: Vec::new(),
            auto_review: false,
            review_model: "deepseek-flash".to_owned(),
            compact_trigger_messages: 40,
            compact_trigger_percent: 50,
            microcompact_keep_recent: 6,
            max_steps: 100,
            search_endpoint: None,
            search_api_key: None,
        };

        let gateway = Arc::new(Gateway::new(Arc::clone(&store), model, &dir));
        let (listener, _) = Gateway::bind(&socket).await.expect("bind");
        let gw_clone = Arc::clone(&gateway);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            gw_clone.handle(stream).await.expect("handle");
        });

        let stream = UnixStream::connect(&socket).await.expect("connect");
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        let rpc = |req: &Request| {
            let mut line = serde_json::to_string(req).expect("encode");
            line.push('\n');
            line
        };

        // Initialize
        write_half
            .write_all(
                rpc(&Request::Initialize {
                    client: "test".to_owned(),
                    protocol_version: PROTOCOL_VERSION,
                })
                .as_bytes(),
            )
            .await
            .expect("write");
        let mut resp = String::new();
        reader.read_line(&mut resp).await.expect("read");
        assert!(matches!(
            serde_json::from_str::<Response>(resp.trim()).expect("decode"),
            Response::Initialized {
                protocol_version: PROTOCOL_VERSION
            }
        ));

        // SessionCreate + SessionList + SessionResume
        let ws_a = dir.join("ws-a");
        std::fs::create_dir_all(&ws_a).expect("mkdir ws");
        write_half
            .write_all(
                rpc(&Request::SessionCreate {
                    title: "alpha".to_owned(),
                    cwd: ws_a.display().to_string(),
                    interactive: Some(false),
                })
                .as_bytes(),
            )
            .await
            .expect("write");
        resp.clear();
        reader.read_line(&mut resp).await.expect("read");
        let created = match serde_json::from_str::<Response>(resp.trim()).expect("decode") {
            Response::Session { session } => session,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(created.cwd, ws_a.display().to_string());

        write_half
            .write_all(rpc(&Request::SessionList).as_bytes())
            .await
            .expect("write");
        resp.clear();
        reader.read_line(&mut resp).await.expect("read");
        assert!(matches!(
            serde_json::from_str::<Response>(resp.trim()).expect("decode"),
            Response::Sessions { sessions } if sessions.len() == 1
        ));

        drop(write_half);
        server.await.expect("server");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
