//! Tool registry and built-in tools.
//!
//! The core keeps a deliberately short tool list (AGENTS.md invariant 2). Every
//! tool ships in every request, so a tool is a permanent token cost, not a
//! one-time feature.
//!
//! Tools are `dyn`-dispatched and return boxed futures rather than using
//! `async fn` in a trait, because the registry stores them heterogeneously.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use feilian_provider::ToolDefinition;
use serde_json::{Value, json};

mod exec_command;

pub use exec_command::ExecCommand;

/// Everything a tool may need about the session it runs in.
pub struct ToolContext {
    /// The writable workspace; also the sandbox root for command execution.
    pub workspace: PathBuf,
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

    /// The M0 tool set. Adding to this list is a deliberate cost decision.
    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        registry.register(Box::new(ExecCommand));
        registry
    }

    pub fn register(&mut self, tool: Box<dyn Tool>) {
        self.tools.push(tool);
    }

    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools.iter().map(|tool| tool.definition()).collect()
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

/// Convenience for building a JSON Schema object with string properties.
pub(crate) fn object_schema(properties: &[(&str, &str)], required: &[&str]) -> Value {
    let mut props = serde_json::Map::new();
    for (name, description) in properties {
        props.insert(
            (*name).to_owned(),
            json!({ "type": "string", "description": description }),
        );
    }
    json!({
        "type": "object",
        "properties": props,
        "required": required,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_registry_exposes_exec_command() {
        let registry = ToolRegistry::with_builtins();
        let definitions = registry.definitions();
        assert_eq!(definitions.len(), 1);
        assert_eq!(definitions[0].name, "exec_command");
        assert!(registry.get("exec_command").is_some());
        assert!(registry.get("missing").is_none());
    }

    #[tokio::test]
    async fn unknown_tool_is_an_error() {
        let registry = ToolRegistry::with_builtins();
        let ctx = ToolContext {
            workspace: std::env::temp_dir(),
        };
        assert!(matches!(
            registry.execute(&ctx, "nope", json!({})).await,
            Err(ToolError::UnknownTool(_))
        ));
    }
}
