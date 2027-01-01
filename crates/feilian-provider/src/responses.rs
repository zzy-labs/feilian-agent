//! OpenAI Responses wire (`POST /responses`).
//!
//! Structure mirrors the upstream Responses wire adapter: system text maps to
//! `instructions`, tool outputs map to `function_call_output`, and assistant tool
//! calls expand into `function_call` items.

use serde_json::{Value, json};

use crate::Result;
use crate::media::{InlineMedia, MediaBudget, fallback_note, load_inline_media};
use crate::types::{LlmRequest, MediaAttachment, MediaKind, Message, ProviderEvent};

/// Serialize a request for OpenAI's Responses API.
pub fn request_body(request: &LlmRequest) -> Value {
    let mut instructions: Vec<String> = request
        .system_blocks
        .iter()
        .map(|block| block.text.clone())
        .collect();
    let mut input = Vec::new();
    let mut budget = MediaBudget::default();

    for message in &request.messages {
        match message {
            Message::System { content } => {
                if !content.is_empty() && !instructions.iter().any(|existing| existing == content) {
                    instructions.push(content.clone());
                }
            }
            Message::User {
                content,
                attachments,
            } if attachments.is_empty() => {
                input.push(json!({ "role": "user", "content": content }));
            }
            Message::User {
                content,
                attachments,
            } => {
                input.push(json!({
                    "role": "user",
                    "content": user_content_items(content, attachments, &mut budget),
                }));
            }
            Message::Assistant {
                content,
                tool_calls,
            } => {
                if let Some(text) = content
                    && !text.is_empty()
                {
                    input.push(json!({ "role": "assistant", "content": text }));
                }
                for call in tool_calls {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        "arguments": call.arguments,
                    }));
                }
            }
            Message::Tool {
                tool_call_id,
                content,
            } => {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": tool_call_id,
                    "output": content,
                }));
            }
        }
    }

    let mut body = json!({
        "model": request.model,
        "stream": true,
        "store": false,
        "input": input,
        "parallel_tool_calls": true,
    });

    if !instructions.is_empty() {
        body["instructions"] = json!(instructions.join("\n\n"));
    }
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                })
            })
            .collect();
        body["tools"] = json!(tools);
    }
    if let Some(key) = &request.prompt_cache_key {
        body["prompt_cache_key"] = json!(key);
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    if let Some(max_tokens) = request.max_tokens {
        body["max_output_tokens"] = json!(max_tokens);
    }

    body
}

fn user_content_items(
    content: &str,
    attachments: &[MediaAttachment],
    budget: &mut MediaBudget,
) -> Vec<Value> {
    let mut items = Vec::new();
    if !content.is_empty() {
        items.push(json!({ "type": "input_text", "text": content }));
    }
    for attachment in attachments {
        if attachment.kind == MediaKind::Image {
            match load_inline_media(attachment, budget) {
                InlineMedia::Bytes {
                    mime_type,
                    data_b64,
                } => items.push(json!({
                    "type": "input_image",
                    "image_url": format!("data:{mime_type};base64,{data_b64}"),
                })),
                InlineMedia::Unavailable { reason } => items.push(json!({
                    "type": "input_text",
                    "text": fallback_note(attachment, Some(&reason)),
                })),
            }
        } else {
            items.push(json!({
                "type": "input_text",
                "text": fallback_note(attachment, None),
            }));
        }
    }
    if items.is_empty() {
        items.push(json!({ "type": "input_text", "text": "" }));
    }
    items
}

/// Incremental SSE decoder for OpenAI Responses streams.
#[derive(Debug, Default)]
pub struct ResponsesStreamDecoder {
    buffer: String,
    finished: bool,
    tool_slots: std::collections::HashMap<u32, u32>,
    next_tool_slot: u32,
}

impl ResponsesStreamDecoder {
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
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();

        match kind {
            "response.output_text.delta" => {
                if let Some(delta) = value.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    events.push(ProviderEvent::TextDelta(delta.to_owned()));
                }
            }
            "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => {
                if let Some(delta) = value.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    events.push(ProviderEvent::ReasoningDelta(delta.to_owned()));
                }
            }
            "response.output_item.added" => {
                if value.pointer("/item/type").and_then(Value::as_str) == Some("function_call") {
                    let output_index = value
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .unwrap_or_default() as u32;
                    let slot = self.next_tool_slot;
                    self.next_tool_slot += 1;
                    self.tool_slots.insert(output_index, slot);

                    let id = value
                        .pointer("/item/call_id")
                        .or_else(|| value.pointer("/item/id"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let name = value
                        .pointer("/item/name")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);

                    events.push(ProviderEvent::ToolCallDelta {
                        index: slot,
                        id,
                        name,
                        arguments: None,
                        thought_signature: None,
                    });
                }
            }
            "response.function_call_arguments.delta" => {
                let output_index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or_default() as u32;
                let slot = *self.tool_slots.get(&output_index).unwrap_or(&output_index);
                if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                    events.push(ProviderEvent::ToolCallDelta {
                        index: slot,
                        id: None,
                        name: None,
                        arguments: Some(delta.to_owned()),
                        thought_signature: None,
                    });
                }
            }
            "response.completed" | "response.incomplete" => {
                if let Some(usage) = value.pointer("/response/usage") {
                    let input_tokens = usage
                        .get("input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or_default() as u32;
                    let output_tokens = usage
                        .get("output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or_default() as u32;
                    let cache_read_tokens = usage
                        .pointer("/input_tokens_details/cached_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or_default() as u32;
                    events.push(ProviderEvent::Usage {
                        input_tokens,
                        output_tokens,
                        cache_read_tokens,
                        cache_creation_tokens: 0,
                    });
                }
                if !self.finished {
                    self.finished = true;
                    let reason = if kind == "response.incomplete" {
                        "length"
                    } else {
                        "stop"
                    };
                    events.push(ProviderEvent::Done {
                        finish_reason: Some(reason.to_owned()),
                    });
                }
            }
            "response.error" => {
                let msg = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("responses API error");
                return Err(crate::ProviderError::Api(msg.to_owned()));
            }
            "response.failed" => {
                let msg = value
                    .pointer("/response/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("responses API failed");
                return Err(crate::ProviderError::Api(msg.to_owned()));
            }
            _ => {}
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCallAssembler;
    use crate::types::{SystemBlock, ToolDefinition};

    #[test]
    fn serializes_instructions_input_and_prompt_cache_key() {
        let req = LlmRequest {
            model: "gpt-5".to_owned(),
            system_blocks: vec![SystemBlock {
                text: "base instructions".to_owned(),
                cacheable: true,
            }],
            messages: vec![Message::User {
                content: "hi".to_owned(),
                attachments: Vec::new(),
            }],
            tools: vec![ToolDefinition {
                name: "read_file".to_owned(),
                description: "read".to_owned(),
                parameters: json!({"type": "object"}),
            }],
            prompt_cache_key: Some("sess-1".to_owned()),
            ..LlmRequest::default()
        };

        let body = request_body(&req);
        assert_eq!(body["instructions"], "base instructions");
        assert_eq!(body["store"], false);
        assert_eq!(body["prompt_cache_key"], "sess-1");
        assert_eq!(body["tools"][0]["name"], "read_file");
    }

    #[test]
    fn decodes_responses_text_function_calls_and_usage() {
        let mut decoder = ResponsesStreamDecoder::new();
        let stream = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi \"}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_abc\",\"name\":\"read_file\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":1,\"delta\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":500,\"output_tokens\":40,\"input_tokens_details\":{\"cached_tokens\":300}}}}\n\n",
        );

        let events = decoder.push(stream.as_bytes()).expect("decode");
        let mut assembler = ToolCallAssembler::default();
        let mut text = String::new();
        let mut saw_usage = false;

        for event in events {
            match event {
                ProviderEvent::TextDelta(t) => text.push_str(&t),
                ProviderEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                    ..
                } => assembler.push(index, id.as_deref(), name.as_deref(), arguments.as_deref()),
                ProviderEvent::Usage {
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    ..
                } => {
                    assert_eq!(input_tokens, 500);
                    assert_eq!(output_tokens, 40);
                    assert_eq!(cache_read_tokens, 300);
                    saw_usage = true;
                }
                _ => {}
            }
        }

        assert_eq!(text, "Hi ");
        assert!(saw_usage);
        let calls = assembler.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_abc");
        assert_eq!(calls[0].arguments, r#"{"path":"a.rs"}"#);
    }

    #[test]
    fn encodes_image_items_and_keeps_plain_string_when_empty() {
        let dir = std::env::temp_dir().join(format!("feilian-resp-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let img = dir.join("shot.png");
        std::fs::write(&img, b"imgbytes").expect("write");

        let plain = request_body(&LlmRequest {
            model: "gpt-5".to_owned(),
            messages: vec![Message::User {
                content: "plain".to_owned(),
                attachments: Vec::new(),
            }],
            ..LlmRequest::default()
        });
        assert_eq!(plain["input"][0]["content"], "plain");

        let rich = request_body(&LlmRequest {
            model: "gpt-5".to_owned(),
            messages: vec![Message::User {
                content: "check".to_owned(),
                attachments: vec![MediaAttachment {
                    kind: MediaKind::Image,
                    path: img.display().to_string(),
                    mime_type: "image/png".to_owned(),
                    file_name: Some("shot.png".to_owned()),
                    size_bytes: Some(8),
                    transcript: None,
                    duration_ms: None,
                }],
            }],
            ..LlmRequest::default()
        });
        let items = rich["input"][0]["content"].as_array().expect("items");
        assert_eq!(items[0]["type"], "input_text");
        assert_eq!(items[1]["type"], "input_image");
        assert!(
            items[1]["image_url"]
                .as_str()
                .expect("url")
                .starts_with("data:image/png;base64,")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
