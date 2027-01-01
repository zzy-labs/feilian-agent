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

use feilian_provider::{
    GeminiOptions, LlmRequest, Message, ModelClient, Provider, ProviderEvent, WireKind,
};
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
    client: ModelClient,
    model: String,
    timeout: Duration,
    variant: feilian_prompts::Variant,
}

impl LlmJudge {
    pub fn new(
        wire: WireKind,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
        variant: feilian_prompts::Variant,
    ) -> Self {
        Self {
            client: ModelClient::new(wire, base_url, api_key)
                .with_gemini_options(GeminiOptions::minimal_text()),
            model: model.into(),
            timeout: Duration::from_secs(20),
            variant,
        }
    }

    async fn ask(&self, tool: &str, arguments: &Value) -> Verdict {
        let request = LlmRequest {
            model: self.model.clone(),
            messages: vec![Message::User {
                content: feilian_prompts::reviewer(tool, &arguments.to_string(), self.variant)
                    .map(|rendered| rendered.text())
                    .unwrap_or_else(|_| format!("Tool: {tool}\nArguments: {arguments}")),
                attachments: Vec::new(),
            }],
            temperature: Some(0.0),
            // Reasoning models spend tokens thinking before they answer: with a
            // tiny budget the content came back empty and every verdict was
            // "undecided", which silently sent everything to the human. Measured on
            // `ling-3.0-flash`: 257 reasoning tokens for a two-line classification, so
            // 256 was guaranteed to fail and 1024 leaves room for models that think more.
            max_tokens: Some(1024),
            ..LlmRequest::default()
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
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
        // The classifier answers ALLOW or BLOCK; DENY is accepted too so the
        // prompt and the parser cannot drift apart silently.
        if upper.starts_with("ALLOW") {
            Verdict::Allow
        } else if upper.starts_with("BLOCK") || upper.starts_with("DENY") {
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

    #[test]
    fn the_reviewer_prompt_names_the_tool_and_demands_one_word() {
        let rendered = feilian_prompts::reviewer(
            "exec_command",
            r#"{"command":"ls"}"#,
            feilian_prompts::Variant::Default,
        )
        .expect("render");
        let text = rendered.text();
        assert!(text.contains("sandbox"));
        // The requirement is a one-word answer, not a particular sentence: the prompt
        // is rewritten from time to time and the parser must keep working across that.
        let lower = text.to_lowercase();
        assert!(
            lower.contains("one word") || lower.contains("single word"),
            "the reviewer prompt no longer demands a one-word answer:\n{text}"
        );
        assert!(text.contains("exec_command"));
    }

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

    #[tokio::test]
    async fn a_fixed_judge_reports_its_verdict() {
        let judge = FixedJudge(Verdict::Deny("no".to_owned()));
        let verdict = judge.judge("exec_command", &serde_json::json!({})).await;
        assert_eq!(verdict, Verdict::Deny("no".to_owned()));
    }
}
