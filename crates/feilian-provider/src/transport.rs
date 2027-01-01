//! HTTP transport for `chat_completions`, `responses`, and `anthropic_messages`.
//!
//! Format details stay inside the wire modules; this module handles retries,
//! header auth per wire, and forwarding decoded SSE events into the channel.

use std::time::Duration;

use feilian_config::WireKind;
use tokio::sync::mpsc;

use crate::anthropic::{self, AnthropicStreamDecoder};
use crate::chat_completions::{self, ChatStreamDecoder};
use crate::gemini::{self, GeminiOptions, GeminiStreamDecoder};
use crate::responses::{self, ResponsesStreamDecoder};
use crate::retry::{is_retryable_status, parse_retry_after, retry_delay};
use crate::types::{LlmRequest, ProviderEvent};
use crate::{Provider, ProviderError, Result};

const DEFAULT_MAX_RETRIES: u32 = 3;
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Unified HTTP client speaking any supported [`WireKind`].
#[derive(Clone)]
pub struct ModelClient {
    client: reqwest::Client,
    wire: WireKind,
    base_url: String,
    api_key: String,
    max_retries: u32,
    gemini_options: GeminiOptions,
}

impl ModelClient {
    pub fn new(wire: WireKind, base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let base = base_url.into();
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            client,
            wire,
            base_url: base.trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            max_retries: DEFAULT_MAX_RETRIES,
            gemini_options: GeminiOptions::default(),
        }
    }

    pub fn with_gemini_options(mut self, options: GeminiOptions) -> Self {
        self.gemini_options = options;
        self
    }

    fn endpoint_for(&self, model: &str) -> Result<String> {
        let trimmed = self.base_url.as_str();
        match self.wire {
            WireKind::ChatCompletions => Ok(format!("{trimmed}/chat/completions")),
            WireKind::Responses => Ok(format!("{trimmed}/responses")),
            WireKind::AnthropicMessages => {
                if trimmed.ends_with("/v1") {
                    Ok(format!("{trimmed}/messages"))
                } else {
                    Ok(format!("{trimmed}/v1/messages"))
                }
            }
            WireKind::Gemini => gemini::stream_endpoint(trimmed, model),
        }
    }

    pub fn with_max_retries(mut self, retries: u32) -> Self {
        self.max_retries = retries;
        self
    }

    async fn send_with_retry(
        &self,
        endpoint: &str,
        body: &serde_json::Value,
    ) -> Result<reqwest::Response> {
        let mut attempt = 0;
        loop {
            let mut req = self.client.post(endpoint).json(body);
            req = match self.wire {
                WireKind::AnthropicMessages => req
                    .header("x-api-key", &self.api_key)
                    .header("anthropic-version", ANTHROPIC_VERSION),
                WireKind::Gemini => req.header("x-goog-api-key", &self.api_key),
                WireKind::ChatCompletions | WireKind::Responses => req.bearer_auth(&self.api_key),
            };

            let response = match req.send().await {
                Ok(resp) => resp,
                Err(error)
                    if attempt < self.max_retries && (error.is_connect() || error.is_timeout()) =>
                {
                    let delay = retry_delay(attempt, None);
                    tracing::warn!(
                        attempt,
                        delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        "LLM request transport error; retrying"
                    );
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                    continue;
                }
                Err(error) => return Err(ProviderError::Transport(error)),
            };

            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }

            let status_code = status.as_u16();
            if attempt < self.max_retries && is_retryable_status(status_code) {
                let retry_after = parse_retry_after(
                    response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()),
                );
                let delay = retry_delay(attempt, retry_after);
                tracing::warn!(
                    attempt,
                    status = status_code,
                    delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                    "LLM HTTP status retryable; backing off"
                );
                tokio::time::sleep(delay).await;
                attempt += 1;
                continue;
            }

            // The body carries the reason ("Insufficient Balance", "invalid api key").
            // Dropping it left users with "model call failed" and no way to know their
            // credit ran out; keeping it whole would put an HTML page in a chat bubble.
            let body = response.text().await.unwrap_or_default();
            return Err(ProviderError::Http {
                status: status_code,
                body: crate::truncate_body(&body),
            });
        }
    }
}

impl Provider for ModelClient {
    async fn stream(
        &self,
        request: LlmRequest,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> Result<()> {
        let endpoint = self.endpoint_for(&request.model)?;
        let body = match self.wire {
            WireKind::ChatCompletions => chat_completions::request_body(&request),
            WireKind::Responses => responses::request_body(&request),
            WireKind::AnthropicMessages => anthropic::request_body(&request),
            WireKind::Gemini => gemini::request_body_with_options(&request, &self.gemini_options),
        };

        let mut response = self.send_with_retry(&endpoint, &body).await?;
        let mut decoder = WireDecoder::new(self.wire);

        while let Some(chunk) = response.chunk().await? {
            let mut finished = false;
            for event in decoder.push(&chunk)? {
                // `[DONE]` or a finish_reason means the answer is complete. Stop
                // here instead of waiting for the server to close the body.
                if matches!(event, ProviderEvent::Done { .. }) {
                    finished = true;
                }
                events
                    .send(event)
                    .map_err(|_| ProviderError::ReceiverDropped)?;
            }
            if finished {
                return Ok(());
            }
        }

        Ok(())
    }
}

enum WireDecoder {
    Chat(ChatStreamDecoder),
    Responses(ResponsesStreamDecoder),
    Anthropic(AnthropicStreamDecoder),
    Gemini(GeminiStreamDecoder),
}

impl WireDecoder {
    fn new(wire: WireKind) -> Self {
        match wire {
            WireKind::ChatCompletions => Self::Chat(ChatStreamDecoder::new()),
            WireKind::Responses => Self::Responses(ResponsesStreamDecoder::new()),
            WireKind::AnthropicMessages => Self::Anthropic(AnthropicStreamDecoder::new()),
            WireKind::Gemini => Self::Gemini(GeminiStreamDecoder::new()),
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<Vec<ProviderEvent>> {
        match self {
            Self::Chat(decoder) => decoder.push(chunk),
            Self::Responses(decoder) => decoder.push(chunk),
            Self::Anthropic(decoder) => decoder.push(chunk),
            Self::Gemini(decoder) => decoder.push(chunk),
        }
    }
}

/// Backward-compatible wrapper for `chat_completions`.
pub struct ChatCompletionsClient(ModelClient);

impl ChatCompletionsClient {
    /// `base_url` is the API root, for example `https://api.deepseek.com/v1`.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self(ModelClient::new(
            WireKind::ChatCompletions,
            base_url,
            api_key,
        ))
    }
}

impl Provider for ChatCompletionsClient {
    async fn stream(
        &self,
        request: LlmRequest,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> Result<()> {
        self.0.stream(request, events).await
    }
}
