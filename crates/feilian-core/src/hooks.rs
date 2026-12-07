//! Lightweight sandboxed lifecycle hooks (`SessionStart`, `PreToolUse`,
//! `PostToolUse`, `Stop`).
//!
//! Hooks execute via `feilian-exec::run_sandboxed_with_stdin` inside the
//! platform sandbox so unverified shell hooks never bypass sandbox boundaries.
//! Matching hooks receive JSON metadata on stdin and can block calls (exit 2
//! or `{"decision": "deny"|"block"}`) or return `additional_context`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use feilian_config::{HookSpec, HooksSection};
use feilian_exec::{ExecError, ExecOutput, ExecRequest, run_sandboxed_with_stdin};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Result, TurnError};

const DEFAULT_TIMEOUT_SECS: u64 = 10;
const MAX_TIMEOUT_SECS: u64 = 60;

/// Result of running matching `PreToolUse` hooks for one tool invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreToolDecision {
    Allow(Option<String>),
    Block(String),
}

#[derive(Debug, Deserialize)]
struct HookOutputJson {
    #[serde(default)]
    decision: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    additional_context: Option<String>,
}

/// Executes configured shell hooks for one session workspace.
#[derive(Debug, Clone)]
pub(crate) struct HookRunner {
    hooks: HooksSection,
    workspace: PathBuf,
}

impl HookRunner {
    pub(crate) fn new(hooks: HooksSection, workspace: PathBuf) -> Self {
        Self { hooks, workspace }
    }

    pub(crate) async fn session_start(&self, session_id: &str) -> Result<Option<String>> {
        if self.hooks.session_start.is_empty() {
            return Ok(None);
        }
        let payload = json!({
            "event": "SessionStart",
            "session_id": session_id,
            "cwd": self.workspace.display().to_string(),
            "source": "startup",
        });
        let mut contexts = Vec::new();
        for spec in &self.hooks.session_start {
            if !matches_target(spec.matcher.as_deref(), "startup") {
                continue;
            }
            if let Some(output) = self.invoke(spec, &payload).await?
                && output.status == 0
                && let Some(ctx) = extract_context(&output)
            {
                contexts.push(ctx);
            }
        }
        Ok(join_non_empty(contexts))
    }

    pub(crate) async fn pre_tool_use(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_input: &Value,
    ) -> Result<PreToolDecision> {
        if self.hooks.pre_tool_use.is_empty() {
            return Ok(PreToolDecision::Allow(None));
        }
        let payload = json!({
            "event": "PreToolUse",
            "session_id": session_id,
            "tool_name": tool_name,
            "tool_input": tool_input,
        });
        let mut contexts = Vec::new();
        for spec in &self.hooks.pre_tool_use {
            if !matches_target(spec.matcher.as_deref(), tool_name) {
                continue;
            }
            let Some(output) = self.invoke(spec, &payload).await? else {
                continue;
            };
            if output.status == 2 {
                let stderr = trimmed_lossy(&output.stderr);
                return Ok(PreToolDecision::Block(if stderr.is_empty() {
                    format!("blocked by PreToolUse hook `{}`", spec.command)
                } else {
                    stderr
                }));
            }
            if output.status != 0 {
                continue;
            }
            if let Some(parsed) = parse_json_output(&output.stdout) {
                if is_deny_decision(parsed.decision.as_deref()) {
                    let reason = parsed
                        .reason
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("denied by PreToolUse hook `{}`", spec.command));
                    return Ok(PreToolDecision::Block(reason));
                }
                if let Some(ctx) = parsed.additional_context.filter(|s| !s.trim().is_empty()) {
                    contexts.push(ctx);
                }
            } else if let Some(ctx) = non_empty_lossy(&output.stdout) {
                contexts.push(ctx);
            }
        }
        Ok(PreToolDecision::Allow(join_non_empty(contexts)))
    }

    pub(crate) async fn post_tool_use(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_input: &Value,
        tool_response: &str,
        is_error: bool,
    ) -> Result<Option<String>> {
        if self.hooks.post_tool_use.is_empty() {
            return Ok(None);
        }
        let payload = json!({
            "event": "PostToolUse",
            "session_id": session_id,
            "tool_name": tool_name,
            "tool_input": tool_input,
            "tool_response": tool_response,
            "is_error": is_error,
        });
        let mut contexts = Vec::new();
        for spec in &self.hooks.post_tool_use {
            if !matches_target(spec.matcher.as_deref(), tool_name) {
                continue;
            }
            let Some(output) = self.invoke(spec, &payload).await? else {
                continue;
            };
            if output.status == 2 {
                if let Some(msg) = non_empty_lossy(&output.stderr) {
                    contexts.push(msg);
                }
            } else if output.status == 0
                && let Some(ctx) = extract_context(&output)
            {
                contexts.push(ctx);
            }
        }
        Ok(join_non_empty(contexts))
    }

    pub(crate) async fn stop(&self, session_id: &str, final_text: &str) -> Result<Option<String>> {
        if self.hooks.stop.is_empty() {
            return Ok(None);
        }
        let payload = json!({
            "event": "Stop",
            "session_id": session_id,
            "final_text": final_text,
        });
        for spec in &self.hooks.stop {
            if !matches_target(spec.matcher.as_deref(), "stop") {
                continue;
            }
            let Some(output) = self.invoke(spec, &payload).await? else {
                continue;
            };
            if output.status == 2 {
                let stderr = trimmed_lossy(&output.stderr);
                return Ok(Some(if stderr.is_empty() {
                    "Stop hook requested continuation before finishing".to_owned()
                } else {
                    stderr
                }));
            }
            if output.status == 0
                && let Some(parsed) = parse_json_output(&output.stdout)
                && is_deny_decision(parsed.decision.as_deref())
            {
                let reason = parsed
                    .reason
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Stop hook requested follow-up verification".to_owned());
                return Ok(Some(reason));
            }
        }
        Ok(None)
    }

    async fn invoke(&self, spec: &HookSpec, payload: &Value) -> Result<Option<ExecOutput>> {
        let stdin_bytes = serde_json::to_vec(payload).unwrap_or_default();
        let timeout_secs = spec
            .timeout_secs
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS);
        let request = ExecRequest {
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), spec.command.clone()],
            cwd: self.workspace.clone(),
            env: HashMap::new(),
            timeout: Duration::from_secs(timeout_secs),
            // A lifecycle hook is local bookkeeping; it has no business on the network.
            network: false,
            proxy_port: None,
        };
        match run_sandboxed_with_stdin(request, &stdin_bytes).await {
            Ok(out) => Ok(Some(out)),
            Err(ExecError::NoSandbox) => Err(TurnError::Hook(
                "no sandbox backend available to run lifecycle hook".to_owned(),
            )),
            // A hook that cannot run is not worth failing the turn over, but a
            // broken sandbox is: the hook would otherwise run unsandboxed.
            Err(ExecError::Io(_) | ExecError::Timeout(_)) => Ok(None),
            Err(ExecError::SandboxSetup(reason)) => Err(TurnError::Hook(format!(
                "sandbox setup failed while running a lifecycle hook: {reason}"
            ))),
        }
    }
}

fn matches_target(matcher: Option<&str>, target: &str) -> bool {
    let Some(raw) = matcher
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "*")
    else {
        return true;
    };
    if let Ok(re) = Regex::new(&format!("^(?:{raw})$")) {
        re.is_match(target)
    } else {
        raw == target
    }
}

fn parse_json_output(stdout: &[u8]) -> Option<HookOutputJson> {
    let text = std::str::from_utf8(stdout).ok()?.trim();
    if !text.starts_with('{') {
        return None;
    }
    serde_json::from_str::<HookOutputJson>(text).ok()
}

fn extract_context(output: &ExecOutput) -> Option<String> {
    if let Some(parsed) = parse_json_output(&output.stdout) {
        return parsed.additional_context.filter(|s| !s.trim().is_empty());
    }
    non_empty_lossy(&output.stdout)
}

fn is_deny_decision(decision: Option<&str>) -> bool {
    matches!(
        decision.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("deny" | "block")
    )
}

fn trimmed_lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

fn non_empty_lossy(bytes: &[u8]) -> Option<String> {
    let text = trimmed_lossy(bytes);
    (!text.is_empty()).then_some(text)
}

fn join_non_empty(parts: Vec<String>) -> Option<String> {
    let filtered: Vec<String> = parts
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    (!filtered.is_empty()).then(|| filtered.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matcher_handles_wildcards_regex_and_literals() {
        assert!(matches_target(None, "exec_command"));
        assert!(matches_target(Some("*"), "read_file"));
        assert!(matches_target(Some("write_file|edit_file"), "edit_file"));
        assert!(!matches_target(Some("write_file|edit_file"), "read_file"));
    }

    #[tokio::test]
    async fn sandboxed_hooks_allow_block_and_inject_context() {
        if !feilian_exec::sandbox_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("feilian-hook-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");

        let runner = HookRunner::new(
            HooksSection {
                session_start: vec![HookSpec {
                    matcher: None,
                    command: r#"printf '{"additional_context":"repo uses just ci"}'"#.to_owned(),
                    timeout_secs: Some(5),
                }],
                pre_tool_use: vec![HookSpec {
                    matcher: Some("exec_command".to_owned()),
                    command: r#"cat >/dev/null; printf '{"decision":"deny","reason":"use read_file instead"}'"#.to_owned(),
                    timeout_secs: Some(5),
                }],
                post_tool_use: vec![HookSpec {
                    matcher: Some("write_file".to_owned()),
                    command: r#"cat >/dev/null; printf 'formatted file'"#.to_owned(),
                    timeout_secs: Some(5),
                }],
                stop: vec![HookSpec {
                    matcher: None,
                    command: r#"printf '{"decision":"block","reason":"run cargo test before finishing"}'"#.to_owned(),
                    timeout_secs: Some(5),
                }],
            },
            dir.clone(),
        );

        let start = runner.session_start("s1").await.expect("start");
        assert_eq!(start.as_deref(), Some("repo uses just ci"));

        let blocked = runner
            .pre_tool_use("s1", "exec_command", &json!({"command": "cat a"}))
            .await
            .expect("pre");
        assert_eq!(
            blocked,
            PreToolDecision::Block("use read_file instead".to_owned())
        );

        let allowed = runner
            .pre_tool_use("s1", "read_file", &json!({"file_path": "a"}))
            .await
            .expect("pre non-matching");
        assert_eq!(allowed, PreToolDecision::Allow(None));

        let post = runner
            .post_tool_use("s1", "write_file", &json!({}), "ok", false)
            .await
            .expect("post");
        assert_eq!(post.as_deref(), Some("formatted file"));

        let stop = runner.stop("s1", "done").await.expect("stop");
        assert_eq!(stop.as_deref(), Some("run cargo test before finishing"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
