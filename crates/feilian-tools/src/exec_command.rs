//! `exec_command`: run a shell command inside the sandbox.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use std::time::Duration;

use feilian_exec::{ExecError, ExecOutput, ExecRequest, run_sandboxed};
use feilian_provider::ToolDefinition;
use serde_json::Value;

use crate::{Tool, ToolContext, ToolOutput, required_str};

/// Output beyond this is truncated before it reaches the model. A runaway
/// command should cost a bounded number of tokens, not the whole context.
const MAX_CAPTURE_CHARS: usize = 20_000;

/// Long enough for a real build, short enough that a hung command cannot hold a
/// turn open indefinitely.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

pub struct ExecCommand;

impl Tool for ExecCommand {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "exec_command".to_owned(),
            description: "Executes a given shell command and returns its output. Commands run inside \
                          a sandbox: network access is disabled and writes are limited to the workspace.\n\n\
                          IMPORTANT: Avoid using this tool for file operations when a dedicated tool exists:\n\
                          - File/content search: Use search_files (NOT find, grep, or rg)\n\
                          - Read files: Use read_file (NOT cat, head, or tail)\n\
                          - Edit files: Use edit_file (NOT sed or awk)\n\
                          - Write files: Use write_file (NOT echo >/cat <<EOF)\n\n\
                          Git Safety Protocol:\n\
                          - Never run destructive git commands (push --force, reset --hard, checkout .) unless explicitly requested.\n\
                          - Never skip hooks (--no-verify) unless explicitly requested.\n\
                          - Prefer creating new commits over amending after a hook failure."
                .to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Shell command to execute"
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "description": "Optional deadline in milliseconds (default 120000, max 600000)",
                        "minimum": 100,
                        "maximum": 600000
                    }
                },
                "required": ["command"]
            }),
        }
    }

    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        Box::pin(async move {
            let command = match required_str("exec_command", &arguments, "command") {
                Ok(command) => command.to_owned(),
                Err(error) => return ToolOutput::error(error.to_string()),
            };

            let timeout = arguments
                .get("timeout_ms")
                .and_then(serde_json::Value::as_u64)
                .map(|ms| Duration::from_millis(ms.clamp(100, 600_000)))
                .unwrap_or(DEFAULT_TIMEOUT);

            let request = ExecRequest {
                program: "/bin/sh".to_owned(),
                args: vec!["-c".to_owned(), command],
                cwd: ctx.workspace.clone(),
                env: HashMap::new(),
                timeout,
                network: ctx.network,
                egress: ctx.egress.clone(),
            };

            match run_sandboxed(request).await {
                Ok(output) => format_output(&output),
                // A sandbox that cannot be built fails the tool call loudly
                // instead of running the command unsandboxed.
                Err(error @ ExecError::NoSandbox) => ToolOutput::error(error.to_string()),
                // A timeout is a result the model can act on: narrow the command
                // or raise the deadline. It must not look like a hang.
                Err(error @ ExecError::Timeout(_)) => ToolOutput::error(error.to_string())
                    .with_notice(
                        "the command was killed at its deadline; narrow it or raise timeout_ms",
                    ),
                Err(error) => ToolOutput::error(format!("failed to run command: {error}")),
            }
        })
    }
}

fn format_output(output: &ExecOutput) -> ToolOutput {
    let stdout = output.stdout_lossy();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    // Plain text rather than JSON: the model reads this directly, and the
    // structure it needs (status, streams) is obvious without parsing.
    let mut content = format!("exit_code: {}\nstdout:\n", output.status);
    content.push_str(&truncate(&stdout));
    content.push_str("\nstderr:\n");
    content.push_str(&truncate(&stderr));

    let mut result = ToolOutput {
        content,
        is_error: output.status != 0,
        notices: Vec::new(),
    };
    if stdout.chars().count() > MAX_CAPTURE_CHARS || stderr.chars().count() > MAX_CAPTURE_CHARS {
        // Cutting output silently makes a model believe it saw everything.
        result.notices.push(
            "output was truncated; re-run with a narrower command if you need the rest".to_owned(),
        );
    }
    result
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= MAX_CAPTURE_CHARS {
        return text.to_owned();
    }
    let kept: String = text.chars().take(MAX_CAPTURE_CHARS).collect();
    format!("{kept}\n[truncated at {MAX_CAPTURE_CHARS} characters]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolContext, ToolRegistry};
    use serde_json::json;

    fn ctx() -> ToolContext {
        ToolContext::new(
            std::env::temp_dir(),
            "test-session",
            std::sync::Arc::new(feilian_store::Store::open_in_memory().expect("store")),
        )
    }

    #[tokio::test]
    async fn runs_a_command_and_reports_stdout() {
        let output = ExecCommand
            .call(&ctx(), json!({ "command": "echo hello-from-tool" }))
            .await;

        assert!(!output.is_error, "content: {}", output.content);
        assert!(output.content.contains("hello-from-tool"));
        assert!(output.content.contains("exit_code: 0"));
    }

    #[tokio::test]
    async fn non_zero_exit_is_reported_as_an_error_result() {
        let output = ExecCommand
            .call(&ctx(), json!({ "command": "exit 3" }))
            .await;

        assert!(output.is_error);
        assert!(output.content.contains("exit_code: 3"));
    }

    #[tokio::test]
    async fn missing_command_is_an_argument_error() {
        let output = ExecCommand.call(&ctx(), json!({})).await;
        assert!(output.is_error);
        assert!(output.content.contains("command"));
    }

    #[tokio::test]
    async fn output_is_truncated() {
        let output = ExecCommand
            .call(&ctx(), json!({ "command": "yes x | head -c 50000" }))
            .await;

        assert!(output.content.contains("[truncated at"));
    }

    #[tokio::test]
    async fn registry_runs_a_tool_by_name() {
        let registry = ToolRegistry::with_builtins();
        let output = registry
            .execute(
                &ctx(),
                "exec_command",
                json!({ "command": "echo via-registry" }),
            )
            .await
            .expect("execute");

        assert!(output.content.contains("via-registry"));
    }
}
