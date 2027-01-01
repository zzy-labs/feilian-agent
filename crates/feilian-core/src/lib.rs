//! The agent turn loop.
//!
//! One turn: user input → model → tool calls (concurrent read-only batches,
//! serial mutations) → results → model → … until the model stops asking for
//! tools. Everything that happened is persisted before the next step runs, so
//! a crash mid-turn loses at most the in-flight step.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use feilian_provider::{
    LlmRequest, MediaAttachment, Message, Provider, ProviderError, ProviderEvent, SystemBlock,
    ToolCall, ToolCallAssembler,
};
use feilian_store::{Store, StoreError};
use feilian_tools::{ReadFileCache, SubagentRunner, ToolError, ToolRegistry};
use tokio::sync::mpsc;

mod compaction;
mod control;
mod hooks;
pub mod injection;
mod orchestration;
mod render;

#[cfg(test)]
mod tests;

pub use compaction::{CompactionOutcome, MICROCOMPACT_CLEARED_STUB, microcompact_history};
pub use control::TurnControl;
use hooks::HookRunner;
use orchestration::{BatchConfig, execute_batches};
pub use render::system_reminder;

#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    #[error("persistence failed")]
    Store(#[from] StoreError),
    #[error("model call failed: {0}")]
    Provider(#[from] ProviderError),
    #[error("stored message is not a valid conversation entry")]
    CorruptHistory(#[source] serde_json::Error),
    #[error("turn exceeded {0} steps without finishing")]
    TooManySteps(usize),
    #[error("tool dispatch failed")]
    Tool(#[from] ToolError),
    #[error("failed to build a prompt")]
    Prompt(String),
    #[error("lifecycle hook failed: {0}")]
    Hook(String),
    #[error("turn was interrupted")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, TurnError>;

/// A tool call awaiting permission.
pub struct ApprovalRequest<'a> {
    pub tool: &'a str,
    pub arguments: &'a serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Allow,
    Deny(String),
}

/// Decides whether a tool call may run.
///
/// Implementations must fail closed: an error, a timeout, or a missing user all
/// mean `Deny`. The daemon's implementation layers policy, optional review, and
/// a human prompt behind this interface.
pub trait Approver: Send + Sync {
    fn review<'a>(
        &'a self,
        request: ApprovalRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = ApprovalDecision> + Send + 'a>>;
}

/// Approved everything. Used by tests and by callers that run without a session.
pub struct AllowAll;

impl Approver for AllowAll {
    fn review<'a>(
        &'a self,
        _request: ApprovalRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = ApprovalDecision> + Send + 'a>> {
        Box::pin(async { ApprovalDecision::Allow })
    }
}

/// Something that happened during a turn, reported as it happens.
///
/// The daemon turns these into wire events; the CLI prints them; tests ignore
/// them. Nothing here is persisted directly - the daemon persists the wire form.
pub enum TurnEvent<'a> {
    TextDelta(&'a str),
    ToolStarted {
        call_id: &'a str,
        name: &'a str,
        arguments: &'a str,
    },
    ToolFinished {
        call_id: &'a str,
        name: &'a str,
        is_error: bool,
        output: &'a str,
    },
    /// Untrusted content contained instruction-like text. Reported, not blocked.
    SuspectedInjection {
        tool: &'a str,
        patterns: usize,
    },
    Steered(&'a str),
    Redirected(&'a str),
    SubagentSpawned {
        child_session_id: &'a str,
        agent_type: &'a str,
        description: &'a str,
    },
    SubagentFinished {
        child_session_id: &'a str,
        summary: &'a str,
        is_error: bool,
    },
}

/// What a completed turn produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutcome {
    /// Final assistant text.
    pub text: String,
    /// Model calls made during the turn (1 + number of tool rounds).
    pub steps: usize,
    /// Tool calls executed.
    pub tools_run: usize,
    /// Input tokens reported on the final model call (approximates active context).
    pub input_tokens: u32,
    /// Cumulative output tokens generated across the turn.
    pub output_tokens: u32,
    /// Cumulative prompt-cache read tokens across the turn.
    pub cache_read_tokens: u32,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct UsageTotals {
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cache_read_tokens: u32,
}

pub struct Agent<P: Provider> {
    provider: P,
    tools: Arc<ToolRegistry>,
    store: Arc<Store>,
    workspace: PathBuf,
    model: String,
    max_steps: usize,
    approver: Arc<dyn Approver>,
    system_prompt: Option<String>,
    system_blocks: Vec<SystemBlock>,
    prompt_cache_key: Option<String>,
    compact_threshold: usize,
    context_window: u32,
    compact_trigger_percent: u8,
    microcompact_keep_recent: usize,
    read_files: ReadFileCache,
    http_client: reqwest::Client,
    search_endpoint: Option<String>,
    search_api_key: Option<String>,
    memory_dir: Option<PathBuf>,
    skills_dir: Option<PathBuf>,
    memory_budgets: feilian_memory::MemoryBudgets,
    hooks: feilian_config::HooksSection,
    control: Arc<TurnControl>,
    subagent_depth: u8,
    subagent_runner: Option<Arc<dyn SubagentRunner>>,
    /// Whether sandboxed commands may reach the network.
    network: bool,
    /// Enforcing proxy; when set, the sandbox may reach only it.
    egress: Option<feilian_exec::EgressProxy>,
}

impl<P: Provider> Agent<P> {
    pub fn new(
        provider: P,
        tools: ToolRegistry,
        store: Arc<Store>,
        workspace: impl Into<PathBuf>,
        model: impl Into<String>,
    ) -> Self {
        let http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("feilian/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            provider,
            tools: Arc::new(tools),
            store,
            workspace: workspace.into(),
            model: model.into(),
            max_steps: 100,
            approver: Arc::new(AllowAll),
            system_prompt: None,
            system_blocks: Vec::new(),
            prompt_cache_key: None,
            compact_threshold: 40,
            context_window: 128_000,
            compact_trigger_percent: 50,
            microcompact_keep_recent: 6,
            read_files: ReadFileCache::default(),
            http_client,
            search_endpoint: None,
            search_api_key: None,
            memory_dir: None,
            skills_dir: None,
            memory_budgets: feilian_memory::MemoryBudgets::default(),
            hooks: feilian_config::HooksSection::default(),
            control: Arc::new(TurnControl::new()),
            subagent_depth: 0,
            subagent_runner: None,
            network: false,
            egress: None,
        }
    }

    pub fn with_compact_threshold(mut self, messages: usize) -> Self {
        self.compact_threshold = messages;
        self
    }

    pub fn with_compaction_budget(
        mut self,
        context_window: u32,
        trigger_percent: u8,
        keep_recent_tool_results: usize,
    ) -> Self {
        self.context_window = context_window;
        self.compact_trigger_percent = trigger_percent.clamp(10, 95);
        self.microcompact_keep_recent = keep_recent_tool_results;
        self
    }

    pub fn with_system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(prompt.into());
        self
    }

    pub fn with_system_blocks(mut self, blocks: Vec<SystemBlock>) -> Self {
        self.system_blocks = blocks;
        self
    }

    pub fn with_prompt_cache_key(mut self, key: impl Into<String>) -> Self {
        self.prompt_cache_key = Some(key.into());
        self
    }

    pub fn with_read_files(mut self, read_files: ReadFileCache) -> Self {
        self.read_files = read_files;
        self
    }

    pub fn with_web_search(mut self, endpoint: Option<String>, api_key: Option<String>) -> Self {
        self.search_endpoint = endpoint;
        self.search_api_key = api_key;
        self
    }

    pub fn with_homes(mut self, memory_dir: PathBuf, skills_dir: PathBuf) -> Self {
        self.memory_dir = Some(memory_dir);
        self.skills_dir = Some(skills_dir);
        self
    }

    pub fn with_memory_budgets(mut self, budgets: feilian_memory::MemoryBudgets) -> Self {
        self.memory_budgets = budgets;
        self
    }

    pub fn with_hooks(mut self, hooks: feilian_config::HooksSection) -> Self {
        self.hooks = hooks;
        self
    }

    pub fn with_turn_control(mut self, control: Arc<TurnControl>) -> Self {
        self.control = control;
        self
    }

    /// Route sandboxed commands through the enforcing egress proxy.
    ///
    /// Configuration decides this; nothing a model emits can turn it on.
    pub fn with_egress(mut self, egress: Option<feilian_exec::EgressProxy>) -> Self {
        self.egress = egress;
        self
    }

    pub fn with_network(mut self, network: bool) -> Self {
        self.network = network;
        self
    }

    pub fn with_subagent(mut self, depth: u8, runner: Option<Arc<dyn SubagentRunner>>) -> Self {
        self.subagent_depth = depth;
        self.subagent_runner = runner;
        self
    }

    pub fn with_approver(mut self, approver: Arc<dyn Approver>) -> Self {
        self.approver = approver;
        self
    }

    pub fn with_max_steps(mut self, max_steps: usize) -> Self {
        self.max_steps = max_steps;
        self
    }

    pub async fn run_turn(&self, session_id: &str, input: &str) -> Result<TurnOutcome> {
        self.run_turn_with_events(session_id, input, |_| {}).await
    }

    /// Like [`Self::run_turn`], but reports progress to `on_event` as it happens.
    pub async fn run_turn_with_events<F>(
        &self,
        session_id: &str,
        input: &str,
        on_event: F,
    ) -> Result<TurnOutcome>
    where
        F: FnMut(TurnEvent<'_>),
    {
        self.run_turn_with_attachments(session_id, input, &[], on_event)
            .await
    }

    /// Run a turn with staged multimodal attachment metadata persisted on the user message.
    pub async fn run_turn_with_attachments<F>(
        &self,
        session_id: &str,
        input: &str,
        attachments: &[MediaAttachment],
        mut on_event: F,
    ) -> Result<TurnOutcome>
    where
        F: FnMut(TurnEvent<'_>),
    {
        let hook_runner = HookRunner::new(self.hooks.clone(), self.workspace.clone());
        let prior = self.history(session_id)?;
        let initial_content = if prior.is_empty()
            && let Some(reminder) = hook_runner.session_start(session_id).await?
        {
            format!("{}\n\n{input}", system_reminder(&reminder))
        } else {
            input.to_owned()
        };
        let user_msg = Message::User {
            content: initial_content,
            attachments: attachments.to_vec(),
        };
        self.persist(session_id, &user_msg)?;

        let mut history = prior;
        history.push(user_msg);
        let soft_limit = u32::try_from(
            u64::from(self.context_window) * u64::from(self.compact_trigger_percent) / 100,
        )
        .unwrap_or(u32::MAX);
        microcompact_history(&mut history, self.microcompact_keep_recent, soft_limit);

        if self.system_blocks.is_empty()
            && let Some(system) = &self.system_prompt
        {
            history.insert(
                0,
                Message::System {
                    content: system.clone(),
                },
            );
        }
        let mut steps = 0;
        let mut tools_run = 0;
        let mut last_input_tokens = 0_u32;
        let mut total_output_tokens = 0_u32;
        let mut total_cache_read = 0_u32;
        let mut stop_hook_ran = false;

        loop {
            if self.control.is_interrupted() {
                return Err(TurnError::Cancelled);
            }
            if steps >= self.max_steps {
                return Err(TurnError::TooManySteps(self.max_steps));
            }
            steps += 1;

            let request = LlmRequest {
                model: self.model.clone(),
                messages: history.clone(),
                system_blocks: self.system_blocks.clone(),
                tools: self.tools.definitions(),
                temperature: None,
                max_tokens: None,
                prompt_cache_key: self.prompt_cache_key.clone(),
            };

            let (text, calls, usage) = match self.collect_step(request, &mut on_event).await? {
                StepOutcome::Redirected {
                    partial_text,
                    prompt,
                } => {
                    let partial = if partial_text.trim().is_empty() {
                        "[redirected by user]".to_owned()
                    } else {
                        partial_text
                    };
                    let assistant = Message::Assistant {
                        content: Some(partial),
                        tool_calls: Vec::new(),
                    };
                    self.persist(session_id, &assistant)?;
                    history.push(assistant);
                    let next_user = Message::User {
                        content: prompt.clone(),
                        attachments: Vec::new(),
                    };
                    self.persist(session_id, &next_user)?;
                    history.push(next_user);
                    on_event(TurnEvent::Redirected(&prompt));
                    stop_hook_ran = false;
                    continue;
                }
                StepOutcome::Completed { text, calls, usage } => (text, calls, usage),
            };
            if usage.input_tokens > 0 {
                last_input_tokens = usage.input_tokens;
            }
            total_output_tokens = total_output_tokens.saturating_add(usage.output_tokens);
            total_cache_read = total_cache_read.saturating_add(usage.cache_read_tokens);

            let assistant = Message::Assistant {
                content: (!text.is_empty()).then(|| text.clone()),
                tool_calls: calls.clone(),
            };
            let assistant_msg_id = self.persist(session_id, &assistant)?;
            history.push(assistant);

            if calls.is_empty() {
                if self.drain_interjections(session_id, &mut history, &mut on_event)? {
                    stop_hook_ran = false;
                    continue;
                }
                if !stop_hook_ran && let Some(reason) = hook_runner.stop(session_id, &text).await? {
                    stop_hook_ran = true;
                    let reminder = Message::User {
                        content: system_reminder(&reason),
                        attachments: Vec::new(),
                    };
                    self.persist(session_id, &reminder)?;
                    history.push(reminder);
                    continue;
                }
                return Ok(TurnOutcome {
                    text,
                    steps,
                    tools_run,
                    input_tokens: last_input_tokens,
                    output_tokens: total_output_tokens,
                    cache_read_tokens: total_cache_read,
                });
            }

            let batch_cfg = BatchConfig {
                network: self.network,
                egress: self.egress.clone(),
                workspace: self.workspace.clone(),
                session_id: session_id.to_owned(),
                store: Arc::clone(&self.store),
                tools: Arc::clone(&self.tools),
                approver: Arc::clone(&self.approver),
                read_files: Arc::clone(&self.read_files),
                http_client: self.http_client.clone(),
                search_endpoint: self.search_endpoint.clone(),
                search_api_key: self.search_api_key.clone(),
                memory_dir: self.memory_dir.clone(),
                skills_dir: self.skills_dir.clone(),
                memory_budgets: self.memory_budgets,
                hooks: hook_runner.clone(),
                subagent_depth: self.subagent_depth,
                subagent_runner: self.subagent_runner.clone(),
            };
            let tool_messages =
                execute_batches(&batch_cfg, &assistant_msg_id, &calls, &mut on_event).await?;
            tools_run += tool_messages.len();
            history.extend(tool_messages);
            if self.drain_interjections(session_id, &mut history, &mut on_event)? {
                stop_hook_ran = false;
            }
        }
    }

    fn drain_interjections<F>(
        &self,
        session_id: &str,
        history: &mut Vec<Message>,
        on_event: &mut F,
    ) -> Result<bool>
    where
        F: FnMut(TurnEvent<'_>),
    {
        let mut added = false;
        while let Some(prompt) = self.control.pop_redirect() {
            let msg = Message::User {
                content: prompt.clone(),
                attachments: Vec::new(),
            };
            self.persist(session_id, &msg)?;
            history.push(msg);
            on_event(TurnEvent::Redirected(&prompt));
            added = true;
        }
        for prompt in self.control.drain_steers() {
            let msg = Message::User {
                content: prompt.clone(),
                attachments: Vec::new(),
            };
            self.persist(session_id, &msg)?;
            history.push(msg);
            on_event(TurnEvent::Steered(&prompt));
            added = true;
        }
        Ok(added)
    }

    /// Drive one model call without interruption support (used by compaction).
    pub(crate) async fn collect<F>(
        &self,
        request: LlmRequest,
        on_event: &mut F,
    ) -> Result<(String, Vec<ToolCall>, UsageTotals)>
    where
        F: FnMut(TurnEvent<'_>),
    {
        match self.collect_step(request, on_event).await? {
            StepOutcome::Completed { text, calls, usage } => Ok((text, calls, usage)),
            StepOutcome::Redirected { .. } => Err(TurnError::Cancelled),
        }
    }

    async fn collect_step<F>(&self, request: LlmRequest, on_event: &mut F) -> Result<StepOutcome>
    where
        F: FnMut(TurnEvent<'_>),
    {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let stream_fut = self.provider.stream(request, tx);
        tokio::pin!(stream_fut);
        let mut stream_result: Option<std::result::Result<(), ProviderError>> = None;

        let mut text = String::new();
        let mut assembler = ToolCallAssembler::default();
        let mut usage = UsageTotals::default();

        loop {
            tokio::select! {
                _ = self.control.interrupted() => return Err(TurnError::Cancelled),
                _ = self.control.redirected() => {
                    if self.control.is_interrupted() {
                        return Err(TurnError::Cancelled);
                    }
                    if let Some(prompt) = self.control.pop_redirect() {
                        return Ok(StepOutcome::Redirected {
                            partial_text: text,
                            prompt,
                        });
                    }
                }
                res = &mut stream_fut, if stream_result.is_none() => {
                    stream_result = Some(res);
                }
                maybe_event = rx.recv() => {
                    let Some(event) = maybe_event else { break };
                    apply_provider_event(event, &mut text, &mut assembler, &mut usage, on_event);
                }
            }
        }

        if let Some(Err(err)) = stream_result {
            return Err(err.into());
        }

        Ok(StepOutcome::Completed {
            text,
            calls: assembler.finish(),
            usage,
        })
    }

    fn persist(&self, session_id: &str, message: &Message) -> Result<String> {
        let content = serde_json::to_string(message).map_err(TurnError::CorruptHistory)?;
        let role = role_of(message);
        let (_, msg_id) = self
            .store
            .append_message_with_id(session_id, role, &content)?;
        Ok(msg_id)
    }

    pub(crate) fn history(&self, session_id: &str) -> Result<Vec<Message>> {
        let rows = self.store.messages(session_id)?;
        let compaction = self.store.latest_compaction(session_id)?;

        let mut history = Vec::new();
        let mut skip_through = 0;
        if let Some((to_seq, summary)) = compaction {
            skip_through = to_seq;
            history.push(Message::System {
                content: format!("Summary of the earlier conversation:\n\n{summary}"),
            });
            // Re-inject the active session plan after compaction so in-flight
            // multi-step tasks survive summarization.
            if let Some(plan_json) = self.store.plan(session_id)? {
                history.push(Message::System {
                    content: format!("Active session plan:\n{plan_json}"),
                });
            }
        }

        for row in rows.iter().filter(|row| row.seq > skip_through) {
            history.push(serde_json::from_str(&row.content).map_err(TurnError::CorruptHistory)?);
        }
        Ok(history)
    }
}

pub(crate) fn role_of(message: &Message) -> &'static str {
    match message {
        Message::System { .. } => "system",
        Message::User { .. } => "user",
        Message::Assistant { .. } => "assistant",
        Message::Tool { .. } => "tool",
    }
}

enum StepOutcome {
    Completed {
        text: String,
        calls: Vec<ToolCall>,
        usage: UsageTotals,
    },
    Redirected {
        partial_text: String,
        prompt: String,
    },
}

fn apply_provider_event<F>(
    event: ProviderEvent,
    text: &mut String,
    assembler: &mut ToolCallAssembler,
    usage: &mut UsageTotals,
    on_event: &mut F,
) where
    F: FnMut(TurnEvent<'_>),
{
    match event {
        ProviderEvent::TextDelta(delta) => {
            on_event(TurnEvent::TextDelta(&delta));
            text.push_str(&delta);
        }
        ProviderEvent::ToolCallDelta {
            index,
            id,
            name,
            arguments,
            thought_signature,
        } => assembler.push_with_signature(
            index,
            id.as_deref(),
            name.as_deref(),
            arguments.as_deref(),
            thought_signature.as_deref(),
        ),
        ProviderEvent::Usage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_creation_tokens,
        } => {
            usage.input_tokens = input_tokens
                .saturating_add(cache_read_tokens)
                .saturating_add(cache_creation_tokens);
            usage.output_tokens = usage.output_tokens.saturating_add(output_tokens);
            usage.cache_read_tokens = usage.cache_read_tokens.saturating_add(cache_read_tokens);
        }
        ProviderEvent::ReasoningDelta(_) | ProviderEvent::Done { .. } => {}
    }
}
