//! Tool registry and built-in tools.
//!
//! The core keeps a deliberately short tool list (AGENTS.md invariant 2). Every
//! tool ships in every request, so a tool is a permanent token cost, not a
//! one-time feature.
//!
//! Tools expose `is_read_only`, `is_concurrency_safe`, and `available`
//! metadata so the core loop can batch read-only calls concurrently while
//! keeping side-effecting calls serial.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use feilian_provider::ToolDefinition;
use serde_json::Value;

mod delegate_task;
mod edit_file;
mod exec_command;
mod fs_common;
mod memory;
mod read_file;
mod search_files;
mod session_search;
mod skill_manage;
mod skill_view;
mod skills_list;
mod update_plan;
mod web;
mod write_file;

#[cfg(test)]
mod tests;

pub use delegate_task::{
    DelegateRequest, DelegateResponse, DelegateTask, MAX_SUBAGENT_DEPTH, SubagentRunner,
};
pub use edit_file::EditFile;
pub use exec_command::ExecCommand;
pub use memory::Memory;
pub use read_file::ReadFile;
pub use search_files::SearchFiles;
pub use session_search::SessionSearch;
pub use skill_manage::SkillManage;
pub use skill_view::SkillView;
pub use skills_list::SkillsList;
pub use update_plan::{PlanItem, PlanStatus, UpdatePlan};
pub use web::{FetchUrl, WebSearch};
pub use write_file::WriteFile;

/// Per-session cache of read file paths and their last observed modified timestamp.
pub type ReadFileCache = Arc<Mutex<HashMap<PathBuf, Option<SystemTime>>>>;

/// Everything a tool may need about the session it runs in.
pub struct ToolContext {
    /// The writable workspace; also the sandbox root for command execution.
    pub workspace: PathBuf,
    /// Active session identifier for per-session state (plans, lineage).
    pub session_id: String,
    /// Persistence for tools that read or write memory, skills, history, or plans.
    pub store: Arc<feilian_store::Store>,
    /// Tracks files read in this session and their last observed mtime.
    pub read_files: ReadFileCache,
    /// Shared HTTP client for web tools (redirect policy disabled for SSRF checks).
    pub http_client: reqwest::Client,
    /// Optional custom JSON search endpoint for `web_search`.
    pub search_endpoint: Option<String>,
    /// Optional API key for `search_endpoint`.
    pub search_api_key: Option<String>,
    /// Optional home directory for `MEMORY.md` / `USER.md` mirror sync.
    pub memory_dir: Option<PathBuf>,
    /// Directory for user-managed skills (`<FEILIAN_HOME>/skills`).
    pub skills_dir: Option<PathBuf>,
    /// Character and line limits enforced on persistent memory writes.
    pub memory_budgets: feilian_memory::MemoryBudgets,
    /// Whether sandboxed commands may reach the network. Comes from configuration,
    /// never from tool arguments.
    pub network: bool,
    /// Loopback port of the egress proxy, when one is running. The sandbox may reach
    /// only this port in egress mode.
    pub proxy_port: Option<u16>,
    /// Current nesting depth (`0` for root sessions).
    pub subagent_depth: u8,
    /// Optional runner used by `delegate_task`.
    pub subagent_runner: Option<Arc<dyn SubagentRunner>>,
}

impl ToolContext {
    pub fn new(
        workspace: impl Into<PathBuf>,
        session_id: impl Into<String>,
        store: Arc<feilian_store::Store>,
    ) -> Self {
        let http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("feilian/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            workspace: workspace.into(),
            session_id: session_id.into(),
            store,
            read_files: Arc::new(Mutex::new(HashMap::new())),
            http_client,
            search_endpoint: None,
            search_api_key: None,
            memory_dir: None,
            skills_dir: None,
            memory_budgets: feilian_memory::MemoryBudgets::default(),
            network: false,
            proxy_port: None,
            subagent_depth: 0,
            subagent_runner: None,
        }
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

    pub fn with_subagent(mut self, depth: u8, runner: Option<Arc<dyn SubagentRunner>>) -> Self {
        self.subagent_depth = depth;
        self.subagent_runner = runner;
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub content: String,
    /// Reported to the model as a failed tool call rather than aborting the turn.
    pub is_error: bool,
    /// Notes from the harness rather than the tool: "output was truncated",
    /// "the command was denied". Rendered outside the untrusted block so the
    /// model can tell our words from the tool's data.
    pub notices: Vec<String>,
}

impl ToolOutput {
    pub fn success(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            notices: Vec::new(),
        }
    }

    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            notices: Vec::new(),
        }
    }

    pub fn with_notice(mut self, notice: impl Into<String>) -> Self {
        self.notices.push(notice.into());
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("invalid arguments for tool {tool}: {source}")]
    InvalidArguments {
        tool: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("unknown tool: {0}")]
    UnknownTool(String),
}

pub type Result<T> = std::result::Result<T, ToolError>;

pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;

    /// True when the tool does not mutate workspace or persistent state.
    fn is_read_only(&self, _arguments: &Value) -> bool {
        false
    }

    /// True when consecutive invocations may safely run concurrently.
    fn is_concurrency_safe(&self, _arguments: &Value) -> bool {
        false
    }

    /// Gate exposure based on the active session context.
    fn available(&self, _ctx: &ToolContext) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>>;
}

/// Tools available to a session, looked up by name.
#[derive(Default)]
pub struct ToolRegistry {
    tools: Vec<Box<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Core v1 tool set (14 tools, within the 15-tool cap).
    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        registry.register(Box::new(ExecCommand));
        registry.register(Box::new(ReadFile));
        registry.register(Box::new(WriteFile));
        registry.register(Box::new(EditFile));
        registry.register(Box::new(SearchFiles));
        registry.register(Box::new(WebSearch));
        registry.register(Box::new(FetchUrl));
        registry.register(Box::new(UpdatePlan));
        registry.register(Box::new(SessionSearch));
        registry.register(Box::new(Memory));
        registry.register(Box::new(SkillsList));
        registry.register(Box::new(SkillView));
        registry.register(Box::new(SkillManage));
        registry.register(Box::new(DelegateTask));
        registry
    }

    /// Restricted tool pool for child subagents by `agent_type` and recursion allowance.
    pub fn for_subagent(agent_type: &str, allow_delegate: bool) -> Self {
        let mut registry = Self::new();
        registry.register(Box::new(ExecCommand));
        registry.register(Box::new(ReadFile));
        registry.register(Box::new(SearchFiles));
        registry.register(Box::new(WebSearch));
        registry.register(Box::new(FetchUrl));
        registry.register(Box::new(SessionSearch));
        registry.register(Box::new(SkillsList));
        registry.register(Box::new(SkillView));
        if !matches!(agent_type, "Explore" | "Plan") {
            registry.register(Box::new(WriteFile));
            registry.register(Box::new(EditFile));
            registry.register(Box::new(UpdatePlan));
            if allow_delegate {
                registry.register(Box::new(DelegateTask));
            }
        }
        registry
    }

    pub fn register(&mut self, tool: Box<dyn Tool>) {
        self.tools.push(tool);
    }

    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools.iter().map(|tool| tool.definition()).collect()
    }

    pub fn definitions_for(&self, ctx: &ToolContext) -> Vec<ToolDefinition> {
        self.tools
            .iter()
            .filter(|tool| tool.available(ctx))
            .map(|tool| tool.definition())
            .collect()
    }

    pub fn is_concurrency_safe(&self, name: &str, arguments: &Value) -> bool {
        self.get(name)
            .is_some_and(|tool| tool.is_concurrency_safe(arguments))
    }

    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools
            .iter()
            .find(|tool| tool.definition().name == name)
            .map(AsRef::as_ref)
    }

    /// Run a tool call. Unknown tools are an error; a failing tool is not — the
    /// model gets the failure back and decides what to do.
    pub async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: Value,
    ) -> Result<ToolOutput> {
        let tool = self
            .get(name)
            .ok_or_else(|| ToolError::UnknownTool(name.to_owned()))?;
        Ok(tool.call(ctx, arguments).await)
    }
}

/// Helper for tools whose arguments are a JSON object with required string fields.
pub(crate) fn required_str<'a>(tool: &str, arguments: &'a Value, field: &str) -> Result<&'a str> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments {
            tool: tool.to_owned(),
            source: serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("missing required string field '{field}'"),
            )),
        })
}
