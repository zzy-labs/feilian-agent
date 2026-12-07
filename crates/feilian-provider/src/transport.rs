//! HTTP transport for the `chat_completions` wire.
//!
//! Kept intentionally thin: build the body, POST it, feed chunks to the
//! decoder, forward events. All format knowledge lives in [`super::chat_completions`].
//!
//! This is the one part of the provider that no test covers yet, because it
//! needs a live endpoint. It stays small so that stays cheap.

use tokio::sync::mpsc;

use crate::chat_completions::{ChatStreamDecoder, request_body};
use crate::types::{LlmRequest, ProviderEvent};
use crate::{Provider, ProviderError, Result};

pub struct ChatCompletionsClient {
    client: reqwest::Client,
    endpoint: String,
    api_key: String,
}

impl ChatCompletionsClient {
    /// `base_url` is the API root, for example `https://api.deepseek.com/v1`.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            endpoint: format!("{}/chat/completions", base_url.into().trim_end_matches('/')),
            api_key: api_key.into(),
        }
    }
}

impl Provider for ChatCompletionsClient {
    async fn stream(
        &self,
        request: LlmRequest,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> Result<()> {
        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .json(&request_body(&request))
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ProviderError::Http {
                status: status.as_u16(),
                body,
            });
        }

        let mut response = response;
        let mut decoder = ChatStreamDecoder::new();

        while let Some(chunk) = response.chunk().await? {
            let mut finished = false;
            for event in decoder.push(&chunk)? {
                // `[DONE]` or a finish_reason means the answer is complete. Stop
                // here instead of waiting for the server to close the body:
                // providers may keep the connection open after the last frame,
                // and a turn that never returns looks exactly like a hang.
                if matches!(event, ProviderEvent::Done { .. }) {
                    finished = true;
                }
                // A closed channel means the session was cancelled; stop reading
                // rather than finishing a response nobody will consume.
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
