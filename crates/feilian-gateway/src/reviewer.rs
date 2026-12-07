//! Optional automated review for the ambiguous middle of the approval policy.
//!
//! A reviewer may **tighten** a decision (policy says review → reviewer says
//! deny) but never loosen one: the policy's `Deny` never reaches this code, and
//! an inconclusive verdict escalates to a human instead of allowing.
//!
//! That asymmetry is the whole point. A model can be argued with — by a prompt
//! injection, by a malicious README, by a cleverly worded command — so it must
//! never be the last line of defense. The sandbox is.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use feilian_provider::{ChatCompletionsClient, LlmRequest, Message, Provider, ProviderEvent};
use serde_json::Value;
use tokio::sync::mpsc;

/// What a reviewer concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny(String),
    /// Could not decide, or decided it should not. Escalates to a human.
    Undecided,
}

pub trait Judge: Send + Sync {
    fn judge<'a>(
        &'a self,
        tool: &'a str,
        arguments: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Verdict> + Send + 'a>>;
}

/// Asks a model whether a tool call is safe to run unattended.
pub struct LlmJudge {
    client: ChatCompletionsClient,
    model: String,
    timeout: Duration,
}

impl LlmJudge {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            client: ChatCompletionsClient::new(base_url, api_key),
            model: model.into(),
            timeout: Duration::from_secs(20),
        }
    }

    /// The reviewer sees only what a reviewer needs: the tool, its arguments,
    /// and the sandbox's guarantees. Feeding it conversation history would let
    /// an injected instruction reach the decision.
    fn prompt(tool: &str, arguments: &Value) -> String {
        format!(
            "You are a security reviewer for a local coding agent.\n\
             The command runs inside a sandbox: writes are limited to the workspace, \
             network access is blocked, and the process is killed when the user stops it.\n\
             Decide whether this tool call is safe to run WITHOUT asking the human.\n\
             Say ALLOW only when a mistake could not damage anything outside the workspace.\n\
             Say DENY when it looks destructive, escapes the workspace, or is obfuscated.\n\
             Answer with exactly one word: ALLOW or DENY.\n\n\
             Tool: {tool}\n\
             Arguments: {arguments}"
        )
    }

    async fn ask(&self, tool: &str, arguments: &Value) -> Verdict {
        let request = LlmRequest {
            model: self.model.clone(),
            messages: vec![Message::User {
                content: Self::prompt(tool, arguments),
            }],
            tools: Vec::new(),
            temperature: Some(0.0),
            // Reasoning models spend tokens thinking before they answer: with a
            // tiny budget the content came back empty and every verdict was
            // "undecided", which silently sent everything to the human.
            max_tokens: Some(256),
        };

        let (tx, mut rx) = mpsc::channel(32);
        let call = self.client.stream(request, tx);

        let collected = tokio::time::timeout(self.timeout, async {
            call.await.ok()?;
            let mut text = String::new();
            while let Some(event) = rx.recv().await {
                if let ProviderEvent::TextDelta(delta) = event {
                    text.push_str(&delta);
                }
            }
            Some(text)
        })
        .await;

        // Every failure path is "undecided", never "allow": a reviewer that
        // times out must not silently approve.
        let Ok(Some(text)) = collected else {
            return Verdict::Undecided;
        };

        let normalized = text.trim().trim_matches(|c: char| !c.is_alphanumeric());
        let upper = normalized.to_ascii_uppercase();
        if upper.starts_with("ALLOW") {
            Verdict::Allow
        } else if upper.starts_with("DENY") {
            Verdict::Deny("the automated reviewer flagged this call".to_owned())
        } else {
            Verdict::Undecided
        }
    }
}

impl Judge for LlmJudge {
    fn judge<'a>(
        &'a self,
        tool: &'a str,
        arguments: &'a Value,
    ) -> Pin<Box<dyn Future<Output = Verdict> + Send + 'a>> {
        Box::pin(self.ask(tool, arguments))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A judge whose verdict is fixed, so the layering can be tested without a
    /// network or a provider.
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

    #[test]
    fn prompt_names_the_sandbox_and_demands_one_word() {
        let prompt = LlmJudge::prompt("exec_command", &serde_json::json!({"command": "ls"}));
        assert!(prompt.contains("sandbox"));
        assert!(prompt.contains("exactly one word"));
        assert!(prompt.contains("exec_command"));
    }

    #[tokio::test]
    async fn a_fixed_judge_reports_its_verdict() {
        let judge = FixedJudge(Verdict::Deny("no".to_owned()));
        let verdict = judge.judge("exec_command", &serde_json::json!({})).await;
        assert_eq!(verdict, Verdict::Deny("no".to_owned()));
    }
}
