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
use std::path::{Path, PathBuf};
use std::sync::Arc;

use feilian_approval::{Decision, Policy};

mod reviewer;
use feilian_core::{Agent, ApprovalDecision, ApprovalRequest, Approver, TurnEvent};
use feilian_protocol::{
    PROTOCOL_VERSION, Request, Response, ServerEvent, SessionInfo, TurnSummary,
};
use feilian_provider::ChatCompletionsClient;
use feilian_store::{NewSession, Store, StoreError};
use feilian_tools::ToolRegistry;
pub use reviewer::{Judge, LlmJudge, Verdict};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, mpsc};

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

/// Where turns get their model. Read from the environment so the daemon can be
/// started by an init system without passing secrets on the command line.
#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl ModelConfig {
    pub fn from_env() -> Result<Self> {
        let provider = std::env::var("FEILIAN_PROVIDER").unwrap_or_else(|_| "deepseek".to_owned());
        let (base_url, key_var, default_model) = match provider.as_str() {
            "openrouter" => (
                "https://openrouter.ai/api/v1",
                "OPENROUTER_API_KEY",
                "nvidia/nemotron-3-ultra-550b-a55b:free",
            ),
            // `/v1` is the API version, not the model version. Names come from
            // GET /models: deepseek-flash (V4.1-Flash, 1M ctx) is the current
            // general-purpose model. deepseek-v4-pro answers plain chat with an
            // empty body, so it is not a safe default.
            "deepseek" => (
                "https://api.deepseek.com/v1",
                "DEEPSEEK_API_KEY",
                "deepseek-flash",
            ),
            other => {
                return Err(GatewayError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("unknown FEILIAN_PROVIDER: {other}"),
                )));
            }
        };

        let api_key = std::env::var(key_var).map_err(|_| {
            GatewayError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{key_var} is not set for provider {provider}"),
            ))
        })?;
        let model = std::env::var("FEILIAN_MODEL").unwrap_or_else(|_| default_model.to_owned());

        Ok(Self {
            base_url: base_url.to_owned(),
            api_key,
            model,
        })
    }
}

/// Pending approval requests, keyed by id.
///
/// Lives outside [`Gateway`] so the approver handed to the turn loop can reach
/// it without holding a reference to the whole daemon.
#[derive(Default)]
pub struct ApprovalRegistry {
    pending: std::sync::Mutex<HashMap<u64, tokio::sync::oneshot::Sender<bool>>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl ApprovalRegistry {
    fn register(&self) -> (u64, tokio::sync::oneshot::Receiver<bool>) {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(id, sender);
        }
        (id, receiver)
    }

    fn resolve(&self, id: u64, approved: bool) -> bool {
        let sender = self
            .pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(&id));
        match sender {
            Some(sender) => sender.send(approved).is_ok(),
            None => false,
        }
    }
}

/// Who decides when the policy says "needs review".
///
/// Modelled on Claude Code's permission modes: the important one is `auto`,
/// which replaces the human with a classifier rather than allowing everything.
/// `dont_ask` exists for headless callers that must never block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalMode {
    /// Ask a human; a timeout denies.
    Default,
    /// Classifier decides; an inconclusive verdict denies rather than waits.
    Auto,
    /// Never ask: anything the policy does not allow is refused.
    DontAsk,
    /// Allow everything the policy does not explicitly deny.
    Bypass,
}

impl ApprovalMode {
    /// `FEILIAN_APPROVAL_MODE=default|auto|dont_ask|bypass`, or `None` to let the
    /// session's own capability decide.
    pub fn from_env() -> Option<Self> {
        match std::env::var("FEILIAN_APPROVAL_MODE").as_deref() {
            Ok("auto") => Some(Self::Auto),
            Ok("dont_ask") | Ok("dont-ask") => Some(Self::DontAsk),
            Ok("bypass") => Some(Self::Bypass),
            Ok("default") => Some(Self::Default),
            _ => None,
        }
    }

    /// An explicit environment setting wins; otherwise a client that can answer
    /// prompts gets asked, and one that cannot gets the classifier.
    ///
    /// Inferring this from the client beats making every headless caller pass a
    /// flag: forgetting the flag would otherwise mean a turn that silently waits
    /// for a human who is not there.
    pub fn for_session() -> Self {
        // Auto by default: the classifier handles most calls, and a session with a
        // human attached falls back to asking instead of denying. `default`
        // remains available explicitly for "always ask".
        Self::from_env().unwrap_or(Self::Auto)
    }
}

/// Turns a tool call into an allow/deny by layering policy, a human, and
/// (later) an optional reviewer. Everything ambiguous fails closed.
struct ClientApprover {
    policy: Policy,
    approvals: Arc<ApprovalRegistry>,
    writer: mpsc::UnboundedSender<String>,
    /// Optional automated reviewer for the ambiguous middle. It may tighten a
    /// decision but never loosens one: `Deny` never reaches it, and an
    /// undecided verdict falls through to the human.
    judge: Option<Arc<dyn Judge>>,
    mode: ApprovalMode,
    /// Whether a human is reachable for a fallback question.
    interactive: bool,
    /// True when the platform sandbox is enforcing. Mirrors the reference
    /// implementation's `canSandboxAutoAllow`: with the sandbox running, a
    /// command cannot reach the network or write outside the workspace, so there
    /// is nothing left to ask about.
    sandboxed: bool,
}

impl Approver for ClientApprover {
    fn review<'a>(
        &'a self,
        request: ApprovalRequest<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ApprovalDecision> + Send + 'a>> {
        Box::pin(async move {
            match self.policy.evaluate(request.tool, request.arguments) {
                // A deny is final in every mode and with or without a sandbox:
                // these are the commands where a mistake is unrecoverable.
                Decision::Deny(reason) => return ApprovalDecision::Deny(reason),
                Decision::Allow => return ApprovalDecision::Allow,
                // The sandbox is the boundary. When it is enforcing, an ambiguous
                // command is bounded by it, and asking a human about it would be
                // asking about something that cannot happen.
                // The sandbox bounds an ambiguous command, but it cannot undo a
                // delete inside the workspace, so that still asks.
                Decision::Review if self.sandboxed => return ApprovalDecision::Allow,
                Decision::Review | Decision::AlwaysAsk => {}
            }

            match self.mode {
                ApprovalMode::Bypass => ApprovalDecision::Allow,
                ApprovalMode::DontAsk => ApprovalDecision::Deny(
                    "the approval policy requires review and this session never asks".to_owned(),
                ),
                // `auto` runs the classifier first; an inconclusive verdict asks
                // a human when one is attached, and denies when none is.
                ApprovalMode::Auto => {
                    let verdict = match &self.judge {
                        Some(judge) => judge.judge(request.tool, request.arguments).await,
                        None => Verdict::Undecided,
                    };
                    match verdict {
                        Verdict::Allow => ApprovalDecision::Allow,
                        Verdict::Deny(reason) => ApprovalDecision::Deny(reason),
                        Verdict::Undecided if self.interactive => self.ask_human(&request).await,
                        Verdict::Undecided => ApprovalDecision::Deny(
                            "the reviewer was inconclusive and this session does not ask"
                                .to_owned(),
                        ),
                    }
                }
                ApprovalMode::Default => self.ask_human(&request).await,
            }
        })
    }
}

impl ClientApprover {
    /// Put the question to the human and wait. No answer is not consent.
    async fn ask_human(&self, request: &ApprovalRequest<'_>) -> ApprovalDecision {
        let (id, receiver) = self.approvals.register();
        write_json(
            &self.writer,
            &ServerEvent::ApprovalRequested {
                id,
                tool: request.tool.to_owned(),
                preview: preview_of(request.tool, request.arguments),
            },
        );

        match tokio::time::timeout(std::time::Duration::from_secs(120), receiver).await {
            Ok(Ok(true)) => ApprovalDecision::Allow,
            Ok(Ok(false)) => ApprovalDecision::Deny("the user declined".to_owned()),
            Ok(Err(_)) => ApprovalDecision::Deny("the client disconnected".to_owned()),
            Err(_) => ApprovalDecision::Deny("approval timed out; denied by default".to_owned()),
        }
    }
}

/// Automated review is on by default because it turns most prompts into a fast
/// decision; `FEILIAN_AUTO_REVIEW=off` restores prompt-for-everything.
fn auto_review_judge(model: &ModelConfig) -> Option<Arc<dyn Judge>> {
    let enabled = std::env::var("FEILIAN_AUTO_REVIEW")
        .map(|value| value != "off" && value != "0")
        .unwrap_or(true);
    if !enabled {
        return None;
    }
    // A cheap, non-reasoning model is the right reviewer; allow it to differ
    // from the model doing the actual work.
    let review_model =
        std::env::var("FEILIAN_REVIEW_MODEL").unwrap_or_else(|_| model.model.clone());
    let provider = std::env::var("FEILIAN_PROVIDER").unwrap_or_else(|_| "deepseek".to_owned());
    Some(Arc::new(LlmJudge::new(
        model.base_url.clone(),
        model.api_key.clone(),
        review_model,
        feilian_prompts::Variant::for_provider(&provider),
    )))
}

fn preview_of(tool: &str, arguments: &serde_json::Value) -> String {
    arguments
        .get("command")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{tool} {arguments}"))
}

pub struct Gateway {
    store: Arc<Store>,
    model: ModelConfig,
    workspace: PathBuf,
    /// In-flight turns, keyed by session. The notify handle is how a second
    /// connection stops one; its presence also rejects a concurrent turn.
    running: std::sync::Mutex<HashMap<String, Arc<Notify>>>,
    approvals: Arc<ApprovalRegistry>,
    /// `None` disables automated review and sends every ambiguous call to a human.
    judge: Option<Arc<dyn Judge>>,
    /// Approval mode per session, decided when the session is created.
    session_modes: std::sync::Mutex<HashMap<String, ApprovalMode>>,
    /// Sessions whose client can answer an approval prompt.
    interactive_sessions: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Working directory per session, which is also its sandbox root. Using the
    /// daemon's own cwd made every session unable to write anywhere the user
    /// actually cared about.
    session_workspaces: std::sync::Mutex<HashMap<String, PathBuf>>,
}

impl Gateway {
    pub fn new(store: Arc<Store>, model: ModelConfig, workspace: impl Into<PathBuf>) -> Self {
        let judge = auto_review_judge(&model);
        Self {
            store,
            model,
            workspace: workspace.into(),
            running: std::sync::Mutex::new(HashMap::new()),
            approvals: Arc::new(ApprovalRegistry::default()),
            judge,
            session_modes: std::sync::Mutex::new(HashMap::new()),
            interactive_sessions: std::sync::Mutex::new(std::collections::HashSet::new()),
            session_workspaces: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Bind the socket and serve forever.
    pub async fn serve(self: Arc<Self>, socket: &Path) -> Result<()> {
        if socket.exists() {
            // A stale socket from a crash would otherwise make bind fail forever.
            std::fs::remove_file(socket)?;
        }
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let listener = UnixListener::bind(socket).map_err(GatewayError::Bind)?;

        loop {
            let (stream, _peer) = listener.accept().await.map_err(GatewayError::Accept)?;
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
                let mode = ApprovalMode::for_session();
                let session = self.store.create_session(NewSession {
                    title,
                    cwd,
                    provider: Some(self.model.base_url.clone()),
                    model: Some(self.model.model.clone()),
                    parent_id: None,
                })?;
                if let Ok(mut workspaces) = self.session_workspaces.lock() {
                    workspaces.insert(session.id.clone(), PathBuf::from(&session.cwd));
                }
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

    async fn run_turn(
        &self,
        session_id: &str,
        prompt: &str,
        writer: &mpsc::UnboundedSender<String>,
    ) -> Result<()> {
        let Some(cancel) = self.mark_running(session_id) else {
            write_json(
                writer,
                &Response::Error {
                    message: format!("session {session_id} already has a turn in flight"),
                },
            );
            return Ok(());
        };

        let result = self
            .run_turn_inner(session_id, prompt, writer, cancel)
            .await;

        self.mark_finished(session_id);
        result
    }

    async fn run_turn_inner(
        &self,
        session_id: &str,
        prompt: &str,
        writer: &mpsc::UnboundedSender<String>,
        cancel: Arc<Notify>,
    ) -> Result<()> {
        // The session decides where it works; the daemon's own cwd is only a
        // fallback for sessions that never set one.
        let workspace = self
            .session_workspaces
            .lock()
            .ok()
            .and_then(|workspaces| workspaces.get(session_id).cloned())
            .unwrap_or_else(|| self.workspace.clone());
        let provider = std::env::var("FEILIAN_PROVIDER").unwrap_or_else(|_| "deepseek".to_owned());
        let variant = feilian_prompts::Variant::for_provider(&provider);
        let prompt_context = feilian_prompts::PromptContext {
            os: std::env::consts::OS.to_owned(),
            shell: std::env::var("SHELL")
                .ok()
                .and_then(|shell| {
                    std::path::Path::new(&shell)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "sh".to_owned()),
            workspace: workspace.display().to_string(),
            model: self.model.model.clone(),
        };
        // Session-specific sections are appended after the static ones: the
        // cacheable prefix must not move.
        let system_prompt = match feilian_prompts::system(&prompt_context, variant) {
            Ok(mut rendered) => {
                self.append_skills(&mut rendered, variant);
                self.append_memory(&mut rendered, variant);
                rendered.text()
            }
            Err(error) => {
                eprintln!("failed to build the system prompt: {error}");
                String::new()
            }
        };

        let compact_after = std::env::var("FEILIAN_COMPACT_AFTER")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(40);

        let agent = Agent::new(
            ChatCompletionsClient::new(&self.model.base_url, &self.model.api_key),
            ToolRegistry::with_builtins(),
            Arc::clone(&self.store),
            workspace.clone(),
            self.model.model.clone(),
        )
        .with_compact_threshold(compact_after)
        .with_system_prompt(system_prompt)
        .with_approver(Arc::new(ClientApprover {
            policy: Policy::new(),
            approvals: Arc::clone(&self.approvals),
            writer: writer.clone(),
            judge: self.judge.clone(),
            mode: self
                .session_modes
                .lock()
                .ok()
                .and_then(|modes| modes.get(session_id).copied())
                .unwrap_or(ApprovalMode::Auto),
            sandboxed: feilian_exec::sandbox_available(),
            interactive: self
                .interactive_sessions
                .lock()
                .map(|sessions| sessions.contains(session_id))
                .unwrap_or(false),
        }));

        // Compaction runs between turns, before the new input is appended: it is
        // the only operation allowed to break the prompt-cache prefix.
        if let Err(error) = agent.compact(session_id).await {
            eprintln!("compaction failed for {session_id}: {error}");
        }

        let (tx, mut rx) = mpsc::unbounded_channel::<ServerEvent>();
        let sink = move |event: TurnEvent<'_>| {
            let wire = match event {
                TurnEvent::TextDelta(text) => ServerEvent::TextDelta {
                    text: text.to_owned(),
                },
                TurnEvent::ToolStarted(name) => ServerEvent::ToolStarted {
                    name: name.to_owned(),
                },
                TurnEvent::ToolFinished { name, is_error } => ServerEvent::ToolFinished {
                    name: name.to_owned(),
                    is_error,
                },
                TurnEvent::SuspectedInjection { tool, patterns } => {
                    ServerEvent::SuspectedInjection {
                        tool: tool.to_owned(),
                        patterns,
                    }
                }
            };
            // Unbounded: the model can emit faster than the socket drains, and
            // dropping deltas would corrupt what the user sees.
            let _ = tx.send(wire);
        };

        let turn = agent.run_turn_with_events(session_id, prompt, sink);
        tokio::pin!(turn);

        // Cancelling drops the turn future, which aborts the in-flight model
        // request and any running tool.
        let cancelled = cancel.notified();
        tokio::pin!(cancelled);

        let outcome = loop {
            tokio::select! {
                maybe_event = rx.recv() => {
                    if let Some(event) = maybe_event {
                        self.publish(session_id, &event, writer);
                    }
                }
                result = &mut turn => break Some(result),
                _ = &mut cancelled => break None,
            }
        };

        // Drain anything the sink produced after the loop's last poll.
        while let Ok(event) = rx.try_recv() {
            self.publish(session_id, &event, writer);
        }

        let Some(outcome) = outcome else {
            let stopped = ServerEvent::TurnCancelled;
            self.publish(session_id, &stopped, writer);
            write_json(writer, &Response::Interrupted);
            return Ok(());
        };

        match outcome {
            Ok(outcome) => {
                let completed = ServerEvent::TurnCompleted {
                    text: outcome.text.clone(),
                    steps: outcome.steps,
                    tools_run: outcome.tools_run,
                };
                self.publish(session_id, &completed, writer);
                write_json(
                    writer,
                    &Response::TurnCompleted {
                        outcome: TurnSummary {
                            text: outcome.text,
                            steps: outcome.steps,
                            tools_run: outcome.tools_run,
                        },
                    },
                );
            }
            Err(error) => {
                let failed = ServerEvent::TurnFailed {
                    message: error.to_string(),
                };
                self.publish(session_id, &failed, writer);
                write_json(
                    writer,
                    &Response::Error {
                        message: error.to_string(),
                    },
                );
            }
        }
        Ok(())
    }

    /// Persist then push, in that order: a client that reconnects must be able
    /// to replay anything it already saw live.
    fn publish(
        &self,
        session_id: &str,
        event: &ServerEvent,
        writer: &mpsc::UnboundedSender<String>,
    ) {
        let payload = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
        if let Err(error) = self.store.append_event(session_id, &payload) {
            // Losing the replay row must not kill the live stream, but it does
            // mean a reconnecting client will see a gap.
            eprintln!("failed to persist event for {session_id}: {error}");
        }

        write_json(writer, event);
    }

    fn append_skills(
        &self,
        rendered: &mut feilian_prompts::Rendered,
        variant: feilian_prompts::Variant,
    ) {
        let Ok(skills) = self.store.list_skills(true) else {
            return;
        };
        if skills.is_empty() {
            return;
        }
        let index: Vec<(String, String)> = skills
            .iter()
            .map(|skill| (skill.name.clone(), skill.description.clone()))
            .collect();
        if let Ok(section) = feilian_prompts::skills(&index, variant) {
            rendered.push_section("skills", section.text(), false);
        }
    }

    fn append_memory(
        &self,
        rendered: &mut feilian_prompts::Rendered,
        variant: feilian_prompts::Variant,
    ) {
        // `user` is who they are; `memory` is what was learned about the work.
        let mut entries = self.store.memories("user").unwrap_or_default();
        entries.extend(self.store.memories("memory").unwrap_or_default());
        if entries.is_empty() {
            return;
        }
        if let Ok(section) = feilian_prompts::memory(&entries, variant) {
            rendered.push_section("memory", section.text(), false);
        }
    }

    /// Register a turn, returning its cancel handle. `None` means the session
    /// already has one in flight.
    fn mark_running(&self, session_id: &str) -> Option<Arc<Notify>> {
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

    fn mark_finished(&self, session_id: &str) {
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
fn write_json<T: serde::Serialize>(writer: &mpsc::UnboundedSender<String>, value: &T) {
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
