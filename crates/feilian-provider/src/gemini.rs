//! Native Google AI Studio (Gemini API) wire adapter.
//!
//! Uses `POST {base}/models/{model}:streamGenerateContent?alt=sse` with the
//! `x-goog-api-key` header (never query-string credentials), preserves Gemini
//! `thoughtSignature` tokens verbatim across tool calls, coalesces consecutive
//! tool results into a single `user` `functionResponse` turn, enables built-in
//! `googleSearch` and `urlContext` grounding by default without `codeExecution`,
//! and exposes [`transcribe_audio`] over non-streaming `:generateContent`.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Map, Value, json};

use crate::media::{InlineMedia, MediaBudget, fallback_note, load_inline_media};
use crate::retry::{is_retryable_status, parse_retry_after, retry_delay};
use crate::types::{LlmRequest, MediaAttachment, MediaKind, Message, ProviderEvent};
use crate::{ProviderError, Result};

const DEFAULT_MAX_RETRIES: u32 = 3;
const SYNTHETIC_CALL_PREFIX: &str = "gemini_call_";
pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 65_536;

/// Built-in tool grounding and generation options for [`feilian_config::WireKind::Gemini`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiOptions {
    pub google_search: bool,
    pub url_context: bool,
    pub thinking_level: Option<String>,
    pub max_output_tokens: Option<u32>,
}

impl Default for GeminiOptions {
    fn default() -> Self {
        Self {
            google_search: true,
            url_context: true,
            thinking_level: Some("MEDIUM".to_owned()),
            max_output_tokens: Some(DEFAULT_MAX_OUTPUT_TOKENS),
        }
    }
}

impl GeminiOptions {
    /// Minimal options for internal non-agent calls (approval review, session titling).
    pub fn minimal_text() -> Self {
        Self {
            google_search: false,
            url_context: false,
            thinking_level: Some("MINIMAL".to_owned()),
            max_output_tokens: None,
        }
    }
}

/// Build the streaming SSE endpoint URL for a Gemini model.
pub fn stream_endpoint(base_url: &str, model: &str) -> Result<String> {
    build_model_endpoint(base_url, model, "streamGenerateContent?alt=sse")
}

/// Build the non-streaming `generateContent` endpoint URL for a Gemini model.
pub fn generate_endpoint(base_url: &str, model: &str) -> Result<String> {
    build_model_endpoint(base_url, model, "generateContent")
}

fn build_model_endpoint(base_url: &str, model: &str, action: &str) -> Result<String> {
    let trimmed_model = model.trim().trim_start_matches("models/");
    if trimmed_model.is_empty() {
        return Err(ProviderError::Api(
            "gemini model name cannot be empty".to_owned(),
        ));
    }
    let trimmed_base = base_url.trim().trim_end_matches('/');
    let versioned = if trimmed_base.ends_with("/v1beta") || trimmed_base.ends_with("/v1") {
        trimmed_base.to_owned()
    } else {
        format!("{trimmed_base}/v1beta")
    };
    Ok(format!("{versioned}/models/{trimmed_model}:{action}"))
}

/// Serialize a vendor-neutral request with default [`GeminiOptions`].
pub fn request_body(request: &LlmRequest) -> Value {
    request_body_with_options(request, &GeminiOptions::default())
}

/// Serialize a vendor-neutral request into a Gemini `generateContent` body.
pub fn request_body_with_options(request: &LlmRequest, options: &GeminiOptions) -> Value {
    let mut system_parts: Vec<Value> = request
        .system_blocks
        .iter()
        .filter(|b| !b.text.is_empty())
        .map(|b| json!({ "text": b.text }))
        .collect();
    let mut contents = Vec::with_capacity(request.messages.len());
    let mut pending_tool_parts = Vec::new();
    let mut call_names: HashMap<String, String> = HashMap::new();
    let mut budget = MediaBudget::default();

    for message in &request.messages {
        match message {
            Message::System { content } => {
                if !content.is_empty() {
                    let exists = system_parts
                        .iter()
                        .any(|p| p.get("text").and_then(Value::as_str) == Some(content.as_str()));
                    if !exists {
                        system_parts.push(json!({ "text": content }));
                    }
                }
            }
            Message::User {
                content,
                attachments,
            } => {
                flush_tool_responses(&mut pending_tool_parts, &mut contents);
                let parts = build_user_parts(content, attachments, &mut budget);
                contents.push(json!({ "role": "user", "parts": parts }));
            }
            Message::Assistant {
                content,
                tool_calls,
            } => {
                flush_tool_responses(&mut pending_tool_parts, &mut contents);
                let mut parts = Vec::new();
                if let Some(text) = content
                    && !text.is_empty()
                {
                    parts.push(json!({ "text": text }));
                }
                for call in tool_calls {
                    call_names.insert(call.id.clone(), call.name.clone());
                    let args: Value = serde_json::from_str(&call.arguments)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| Value::Object(Map::new()));
                    let mut fc = json!({ "name": call.name, "args": args });
                    if !call.id.is_empty() && !call.id.starts_with(SYNTHETIC_CALL_PREFIX) {
                        fc["id"] = json!(call.id);
                    }
                    let mut part = json!({ "functionCall": fc });
                    if let Some(sig) = &call.thought_signature
                        && !sig.is_empty()
                    {
                        part["thoughtSignature"] = json!(sig);
                    }
                    parts.push(part);
                }
                if parts.is_empty() {
                    parts.push(json!({ "text": "" }));
                }
                contents.push(json!({ "role": "model", "parts": parts }));
            }
            Message::Tool {
                tool_call_id,
                content,
            } => {
                let name = call_names
                    .get(tool_call_id)
                    .map(String::as_str)
                    .unwrap_or("tool");
                let mut fr = json!({
                    "name": name,
                    "response": { "output": content },
                });
                if !tool_call_id.is_empty() && !tool_call_id.starts_with(SYNTHETIC_CALL_PREFIX) {
                    fr["id"] = json!(tool_call_id);
                }
                pending_tool_parts.push(json!({ "functionResponse": fr }));
            }
        }
    }
    flush_tool_responses(&mut pending_tool_parts, &mut contents);

    let mut body = json!({ "contents": contents });
    if !system_parts.is_empty() {
        body["systemInstruction"] = json!({ "parts": system_parts });
    }
    apply_tools_and_config(&mut body, request, options);

    let mut gen_cfg = Map::new();
    if let Some(temp) = request.temperature {
        gen_cfg.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(max_tokens) = request.max_tokens.or(options.max_output_tokens) {
        gen_cfg.insert("maxOutputTokens".to_owned(), json!(max_tokens));
    }
    if let Some(level) = options
        .thinking_level
        .as_deref()
        .and_then(normalize_thinking_level)
    {
        gen_cfg.insert(
            "thinkingConfig".to_owned(),
            json!({ "thinkingLevel": level }),
        );
    }
    if !gen_cfg.is_empty() {
        body["generationConfig"] = Value::Object(gen_cfg);
    }

    body
}

fn apply_tools_and_config(body: &mut Value, request: &LlmRequest, options: &GeminiOptions) {
    let mut tools = Vec::new();
    // Never emit `codeExecution`: Feilian executes commands inside its local sandbox.
    if options.google_search {
        tools.push(json!({ "googleSearch": {} }));
    }
    if options.url_context {
        tools.push(json!({ "urlContext": {} }));
    }
    let has_builtin = !tools.is_empty();
    let has_custom = !request.tools.is_empty();
    if has_custom {
        let declarations: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parametersJsonSchema": tool.parameters,
                })
            })
            .collect();
        tools.push(json!({ "functionDeclarations": declarations }));
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    // Combining built-in grounding tools with custom declarations requires this flag.
    if has_builtin && has_custom {
        body["toolConfig"] = json!({
            "includeServerSideToolInvocations": true
        });
    }
}

fn normalize_thinking_level(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "MINIMAL" => Some("MINIMAL"),
        "LOW" => Some("LOW"),
        "MEDIUM" => Some("MEDIUM"),
        "HIGH" => Some("HIGH"),
        "XHIGH" => Some("XHIGH"),
        _ => None,
    }
}

fn flush_tool_responses(pending: &mut Vec<Value>, contents: &mut Vec<Value>) {
    if !pending.is_empty() {
        contents.push(json!({
            "role": "user",
            "parts": std::mem::take(pending),
        }));
    }
}

fn build_user_parts(
    content: &str,
    attachments: &[MediaAttachment],
    budget: &mut MediaBudget,
) -> Vec<Value> {
    let mut parts = Vec::new();
    if !content.is_empty() {
        parts.push(json!({ "text": content }));
    }
    for attachment in attachments {
        match attachment.kind {
            MediaKind::Image => push_inline_or_note(&mut parts, attachment, budget),
            MediaKind::Audio => {
                if attachment
                    .transcript
                    .as_deref()
                    .is_some_and(|t| !t.trim().is_empty())
                {
                    parts.push(json!({ "text": fallback_note(attachment, None) }));
                } else {
                    push_inline_or_note(&mut parts, attachment, budget);
                }
            }
            MediaKind::File | MediaKind::Video => {
                parts.push(json!({ "text": fallback_note(attachment, None) }));
            }
        }
    }
    if parts.is_empty() {
        parts.push(json!({ "text": "" }));
    }
    parts
}

fn push_inline_or_note(
    parts: &mut Vec<Value>,
    attachment: &MediaAttachment,
    budget: &mut MediaBudget,
) {
    match load_inline_media(attachment, budget) {
        InlineMedia::Bytes {
            mime_type,
            data_b64,
        } => {
            parts.push(json!({
                "inlineData": {
                    "mimeType": mime_type,
                    "data": data_b64,
                }
            }));
        }
        InlineMedia::Unavailable { reason } => {
            parts.push(json!({ "text": fallback_note(attachment, Some(&reason)) }));
        }
    }
}

/// Incremental SSE decoder for Gemini `streamGenerateContent?alt=sse`.
#[derive(Debug, Default)]
pub struct GeminiStreamDecoder {
    buffer: String,
    finished: bool,
    next_tool_slot: u32,
    next_call_seq: u32,
}

impl GeminiStreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<ProviderEvent>> {
        self.buffer.push_str(&String::from_utf8_lossy(chunk));

        let mut events = Vec::new();
        while let Some(newline) = self.buffer.find('\n') {
            let line = self.buffer[..newline].trim_end_matches('\r').to_owned();
            self.buffer.drain(..=newline);
            self.handle_line(&line, &mut events)?;
        }
        Ok(events)
    }

    fn handle_line(&mut self, line: &str, events: &mut Vec<ProviderEvent>) -> Result<()> {
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(());
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }

        let value: Value = serde_json::from_str(data)?;
        if let Some(err) = value.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("gemini stream error");
            return Err(ProviderError::Api(msg.to_owned()));
        }

        if let Some(candidate) = value.get("candidates").and_then(|c| c.get(0)) {
            if let Some(parts) = candidate
                .pointer("/content/parts")
                .and_then(Value::as_array)
            {
                for part in parts {
                    self.decode_part(part, events);
                }
            }
            if let Some(usage) = value.get("usageMetadata") {
                push_usage(usage, events);
            }
            if let Some(reason) = candidate
                .get("finishReason")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty())
                && !self.finished
            {
                self.finished = true;
                events.push(ProviderEvent::Done {
                    finish_reason: Some(reason.to_owned()),
                });
            }
            return Ok(());
        }

        if let Some(usage) = value.get("usageMetadata") {
            push_usage(usage, events);
        }
        Ok(())
    }

    fn decode_part(&mut self, part: &Value, events: &mut Vec<ProviderEvent>) {
        // Built-in server-side tool invocations (`googleSearch` / `urlContext`) emit
        // `toolCall` / `toolResponse` parts that must never be dispatched as client tools.
        if part.get("toolCall").is_some() || part.get("toolResponse").is_some() {
            return;
        }
        let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
        if let Some(text) = part.get("text").and_then(Value::as_str)
            && !text.is_empty()
        {
            if is_thought {
                events.push(ProviderEvent::ReasoningDelta(text.to_owned()));
            } else {
                events.push(ProviderEvent::TextDelta(text.to_owned()));
            }
        }
        if let Some(fc) = part.get("functionCall") {
            let slot = self.next_tool_slot;
            self.next_tool_slot = self.next_tool_slot.saturating_add(1);
            let id = fc
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    self.next_call_seq = self.next_call_seq.saturating_add(1);
                    format!("{SYNTHETIC_CALL_PREFIX}{}", self.next_call_seq)
                });
            let name = fc
                .get("name")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let args = fc
                .get("args")
                .map(Value::to_string)
                .unwrap_or_else(|| "{}".to_owned());
            let thought_signature = part
                .get("thoughtSignature")
                .or_else(|| part.get("thought_signature"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            events.push(ProviderEvent::ToolCallDelta {
                index: slot,
                id: Some(id),
                name,
                arguments: Some(args),
                thought_signature,
            });
        }
    }
}

fn push_usage(usage: &Value, events: &mut Vec<ProviderEvent>) {
    let prompt_tokens = u32_field(usage, "promptTokenCount");
    let cached_tokens = u32_field(usage, "cachedContentTokenCount");
    let output_tokens = u32_field(usage, "candidatesTokenCount");
    // Gemini counts cached tokens inside `promptTokenCount`, while `feilian-core`
    // sums `input_tokens + cache_read_tokens`.
    events.push(ProviderEvent::Usage {
        input_tokens: prompt_tokens.saturating_sub(cached_tokens),
        output_tokens,
        cache_read_tokens: cached_tokens,
        cache_creation_tokens: 0,
    });
}

fn u32_field(value: &Value, key: &str) -> u32 {
    u32::try_from(value.get(key).and_then(Value::as_u64).unwrap_or_default()).unwrap_or(u32::MAX)
}

/// Transcribe raw audio bytes via Gemini non-streaming `generateContent`.
pub async fn transcribe_audio(
    base_url: &str,
    api_key: &str,
    model: &str,
    mime_type: &str,
    bytes: &[u8],
    prompt: &str,
) -> Result<String> {
    if bytes.is_empty() {
        return Err(ProviderError::Api("audio payload is empty".to_owned()));
    }
    let endpoint = generate_endpoint(base_url, model)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut gen_cfg = json!({ "temperature": 0.0 });
    let normalized_model = model.trim().trim_start_matches("models/");
    if normalized_model == "gemini-helium" {
        // Avoid spending thinking tokens/latency on verbatim audio transcription.
        gen_cfg["thinkingConfig"] = json!({ "thinkingLevel": "MINIMAL" });
    }
    let body = json!({
        "contents": [{
            "role": "user",
            "parts": [
                { "text": prompt },
                { "inlineData": { "mimeType": mime_type, "data": b64 } }
            ]
        }],
        "generationConfig": gen_cfg
    });
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(90))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut attempt = 0;
    let payload: Value = loop {
        let resp = match client
            .post(&endpoint)
            .header("x-goog-api-key", api_key)
            .json(&body)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) if attempt < DEFAULT_MAX_RETRIES && (err.is_connect() || err.is_timeout()) => {
                tokio::time::sleep(retry_delay(attempt, None)).await;
                attempt += 1;
                continue;
            }
            Err(err) => return Err(ProviderError::Transport(err)),
        };

        let status = resp.status();
        if status.is_success() {
            break resp.json().await?;
        }
        let code = status.as_u16();
        if attempt < DEFAULT_MAX_RETRIES && is_retryable_status(code) {
            let after = parse_retry_after(
                resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()),
            );
            tokio::time::sleep(retry_delay(attempt, after)).await;
            attempt += 1;
            continue;
        }
        let text = resp.text().await.unwrap_or_default();
        return Err(ProviderError::Http {
            status: code,
            body: crate::truncate_body(&text),
        });
    };

    if let Some(err) = payload.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("gemini transcription error");
        return Err(ProviderError::Api(msg.to_owned()));
    }

    let transcript = payload
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true))
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default()
        .trim()
        .to_owned();
    if transcript.is_empty() {
        return Err(ProviderError::Api(
            "gemini returned an empty transcript".to_owned(),
        ));
    }
    Ok(transcript)
}

#[cfg(test)]
#[path = "gemini_tests.rs"]
mod tests;
