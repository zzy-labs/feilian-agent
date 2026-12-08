//! Layered approval gate: policy rules, sandbox boundary, LLM reviewer, human prompt.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use feilian_approval::{Decision, Policy};
pub use feilian_config::ApprovalMode;
use feilian_core::{ApprovalDecision, ApprovalRequest, Approver};
use feilian_protocol::ServerEvent;
use tokio::sync::mpsc;

use crate::reviewer::{Judge, LlmJudge, Verdict};
use crate::{ModelConfig, write_json};

/// Pending approval requests, keyed by id.
///
/// Lives outside [`crate::Gateway`] so the approver handed to the turn loop can
/// reach it without holding a reference to the whole daemon.
#[derive(Default)]
pub struct ApprovalRegistry {
    pending: std::sync::Mutex<HashMap<u64, tokio::sync::oneshot::Sender<bool>>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl ApprovalRegistry {
    pub(crate) fn register(&self) -> (u64, tokio::sync::oneshot::Receiver<bool>) {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(id, sender);
        }
        (id, receiver)
    }

    pub(crate) fn resolve(&self, id: u64, approved: bool) -> bool {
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

/// Automated review is on by default because it turns most prompts into a fast
/// decision; `FEILIAN_AUTO_REVIEW=off` restores prompt-for-everything.
pub(crate) fn auto_review_judge(model: &ModelConfig) -> Option<Arc<dyn Judge>> {
    if !model.auto_review {
        return None;
    }
    Some(Arc::new(LlmJudge::new(
        model.wire,
        model.base_url.clone(),
        model.api_key.clone(),
        model.review_model.clone(),
        feilian_prompts::Variant::for_provider(&model.provider),
    )))
}

/// Turns a tool call into an allow/deny by layering policy, sandbox enforcement,
/// an optional automated reviewer, and a human prompt.
pub(crate) struct ClientApprover {
    pub(crate) policy: Policy,
    pub(crate) approvals: Arc<ApprovalRegistry>,
    pub(crate) writer: mpsc::UnboundedSender<String>,
    pub(crate) judge: Option<Arc<dyn Judge>>,
    pub(crate) mode: ApprovalMode,
    /// Whether a human is reachable for a fallback question.
    pub(crate) interactive: bool,
    /// True when the platform sandbox is enforcing. With the sandbox running, a
    /// command cannot reach the network or write outside the workspace.
    pub(crate) sandboxed: bool,
    pub(crate) timeout: std::time::Duration,
}

impl Approver for ClientApprover {
    fn review<'a>(
        &'a self,
        request: ApprovalRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = ApprovalDecision> + Send + 'a>> {
        Box::pin(async move {
            let always_ask = match self.policy.evaluate(request.tool, request.arguments) {
                Decision::Deny(reason) => return ApprovalDecision::Deny(reason),
                Decision::Allow => return ApprovalDecision::Allow,
                // The sandbox bounds an ambiguous command, so it can be auto-approved.
                Decision::Review if self.sandboxed => return ApprovalDecision::Allow,
                Decision::Review => false,
                // `AlwaysAsk` means the sandbox cannot undo it, so a human decides.
                // It must not be swallowed by the classifier below: a reviewer that
                // denies destructive commands on its own turns "ask me first" into
                // "you were never asked".
                Decision::AlwaysAsk => true,
            };

            // Unattended sessions must never wait for interactive approval
            // (AGENTS.md invariant 3).
            if !self.interactive && !matches!(self.mode, ApprovalMode::Bypass) {
                return match self.mode {
                    ApprovalMode::Auto => self.run_judge(&request).await,
                    ApprovalMode::DontAsk | ApprovalMode::Default => ApprovalDecision::Deny(
                        "unattended session cannot wait for human approval".to_owned(),
                    ),
                    ApprovalMode::Bypass => ApprovalDecision::Allow,
                };
            }

            match self.mode {
                ApprovalMode::Bypass => ApprovalDecision::Allow,
                ApprovalMode::DontAsk => ApprovalDecision::Deny(
                    "the approval policy requires review and this session never asks".to_owned(),
                ),
                // An explicit "a human must decide" short-circuits the classifier.
                ApprovalMode::Auto if always_ask => self.ask_human(&request).await,
                ApprovalMode::Auto => self.run_judge(&request).await,
                ApprovalMode::Default => self.ask_human(&request).await,
            }
        })
    }
}

impl ClientApprover {
    async fn run_judge(&self, request: &ApprovalRequest<'_>) -> ApprovalDecision {
        let verdict = match &self.judge {
            Some(judge) => judge.judge(request.tool, request.arguments).await,
            None => Verdict::Undecided,
        };
        match verdict {
            Verdict::Allow => ApprovalDecision::Allow,
            Verdict::Deny(reason) => ApprovalDecision::Deny(reason),
            Verdict::Undecided if self.interactive => self.ask_human(request).await,
            Verdict::Undecided => ApprovalDecision::Deny(
                "the reviewer was inconclusive and this session does not ask".to_owned(),
            ),
        }
    }

    /// Put the question to the human and wait. No answer is not consent.
    async fn ask_human(&self, request: &ApprovalRequest<'_>) -> ApprovalDecision {
        let (id, receiver) = self.approvals.register();
        write_json(
            &self.writer,
            &ServerEvent::ApprovalRequested {
                session_id: None,
                id,
                tool: request.tool.to_owned(),
                preview: preview_of(request.tool, request.arguments),
            },
        );

        match tokio::time::timeout(self.timeout, receiver).await {
            Ok(Ok(true)) => ApprovalDecision::Allow,
            Ok(Ok(false)) => ApprovalDecision::Deny("the user declined".to_owned()),
            Ok(Err(_)) => ApprovalDecision::Deny("the client disconnected".to_owned()),
            Err(_) => ApprovalDecision::Deny("approval timed out; denied by default".to_owned()),
        }
    }
}

fn preview_of(tool: &str, arguments: &serde_json::Value) -> String {
    arguments
        .get("command")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{tool} {arguments}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FixedJudge(Verdict);

    impl Judge for FixedJudge {
        fn judge<'a>(
            &'a self,
            _tool: &'a str,
            _arguments: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Verdict> + Send + 'a>> {
            let verdict = self.0.clone();
            Box::pin(async move { verdict })
        }
    }

    use serde_json::Value;

    fn approver(mode: ApprovalMode, interactive: bool, sandboxed: bool) -> ClientApprover {
        let (writer, _rx) = mpsc::unbounded_channel();
        ClientApprover {
            policy: Policy::new(),
            approvals: Arc::new(ApprovalRegistry::default()),
            writer,
            judge: Some(Arc::new(FixedJudge(Verdict::Undecided))),
            mode,
            interactive,
            sandboxed,
            timeout: std::time::Duration::from_secs(120),
        }
    }

    #[tokio::test]
    async fn timeout_fails_closed_with_deny() {
        let (writer, mut rx) = mpsc::unbounded_channel();
        let gate = ClientApprover {
            policy: Policy::new(),
            approvals: Arc::new(ApprovalRegistry::default()),
            writer,
            judge: None,
            mode: ApprovalMode::Default,
            interactive: true,
            sandboxed: true,
            timeout: std::time::Duration::from_millis(5),
        };
        let args = json!({ "command": "rm -rf build" });
        let decision = gate
            .review(ApprovalRequest {
                tool: "exec_command",
                arguments: &args,
            })
            .await;
        assert!(matches!(decision, ApprovalDecision::Deny(msg) if msg.contains("timed out")));
        assert!(rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn unattended_session_never_blocks_for_approval() {
        let gate = approver(ApprovalMode::Default, false, false);
        let args = json!({ "command": "make deploy" });
        let decision = gate
            .review(ApprovalRequest {
                tool: "exec_command",
                arguments: &args,
            })
            .await;
        assert!(matches!(decision, ApprovalDecision::Deny(_)));
    }

    #[tokio::test]
    async fn always_ask_is_not_bypassed_by_sandbox() {
        let gate = approver(ApprovalMode::DontAsk, true, true);
        let args = json!({ "command": "rm -rf build" });
        let decision = gate
            .review(ApprovalRequest {
                tool: "exec_command",
                arguments: &args,
            })
            .await;
        assert!(matches!(decision, ApprovalDecision::Deny(_)));
    }
}
