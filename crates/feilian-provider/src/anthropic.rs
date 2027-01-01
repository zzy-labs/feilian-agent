//! Anthropic Messages wire (`POST /v1/messages`).
//!
//! Preserves prompt caching breakpoints (`cache_control: {"type": "ephemeral"}`)
//! on cacheable system blocks and the trailing tool definition, and merges
//! consecutive tool results into a single `user` turn so strict role
//! alternation is respected.

use serde_json::{Value, json};

use crate::Result;
use crate::media::{InlineMedia, MediaBudget, fallback_note, load_inline_media};
use crate::types::{LlmRequest, MediaAttachment, MediaKind, Message, ProviderEvent, SystemBlock};

const DEFAULT_MAX_TOKENS: u32 = 8192;

/// Serialize a vendor-neutral request into an Anthropic Messages body.
pub fn request_body(request: &LlmRequest) -> Value {
    let mut system_blocks: Vec<SystemBlock> = request.system_blocks.clone();
    let mut messages = Vec::with_capacity(request.messages.len());
    let mut pending_tool_results: Vec<Value> = Vec::new();
    let mut budget = MediaBudget::default();

    for message in &request.messages {
        match message {
            Message::System { content } => {
                if request.system_blocks.is_empty() && !content.is_empty() {
                    system_blocks.push(SystemBlock {
                        text: content.clone(),
                        cacheable: false,
                    });
                } else if !request.system_blocks.is_empty() && !content.is_empty() {
                    // Compaction summaries arrive as Message::System in history;
                    // append after cached blocks as non-cacheable context.
                    let already_present = system_blocks.iter().any(|b| b.text == *content);
                    if !already_present {
                        system_blocks.push(SystemBlock {
                            text: content.clone(),
                            cacheable: false,
                        });
                    }
                }
            }
            Message::Tool {
                tool_call_id,
                content,
            } => {
                pending_tool_results.push(json!({
                    "type": "tool_result",
                    "tool_use_id": tool_call_id,
                    "content": content,
                }));
            }
            Message::User {
                content,
                attachments,
            } if attachments.is_empty() => {
                flush_tool_results(&mut pending_tool_results, &mut messages);
                messages.push(json!({ "role": "user", "content": content }));
            }
            Message::User {
                content,
                attachments,
            } => {
                flush_tool_results(&mut pending_tool_results, &mut messages);
                messages.push(json!({
                    "role": "user",
                    "content": user_content_blocks(content, attachments, &mut budget),
                }));
            }
            Message::Assistant {
                content,
                tool_calls,
            } => {
                flush_tool_results(&mut pending_tool_results, &mut messages);
                let mut blocks = Vec::new();
                if let Some(text) = content
                    && !text.is_empty()
                {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                for call in tool_calls {
                    let input: Value = serde_json::from_str(&call.arguments)
                        .unwrap_or_else(|_| Value::Object(serde_json::Map::new()));
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": input,
                    }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                messages.push(json!({ "role": "assistant", "content": blocks }));
            }
        }
    }
    flush_tool_results(&mut pending_tool_results, &mut messages);

    let mut body = json!({
        "model": request.model,
        "max_tokens": request.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        "stream": true,
        "messages": messages,
    });

    if !system_blocks.is_empty() {
        let rendered_system: Vec<Value> = system_blocks
            .iter()
            .map(|block| {
                let mut obj = json!({ "type": "text", "text": block.text });
                if block.cacheable {
                    obj["cache_control"] = json!({ "type": "ephemeral" });
                }
                obj
            })
            .collect();
        body["system"] = json!(rendered_system);
    }

    if !request.tools.is_empty() {
        let last_idx = request.tools.len() - 1;
        let tools: Vec<Value> = request
            .tools
            .iter()
            .enumerate()
            .map(|(idx, tool)| {
                let mut obj = json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.parameters,
                });
                if idx == last_idx {
                    obj["cache_control"] = json!({ "type": "ephemeral" });
                }
                obj
            })
            .collect();
        body["tools"] = json!(tools);
    }

    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }

    body
}

fn user_content_blocks(
    content: &str,
    attachments: &[MediaAttachment],
    budget: &mut MediaBudget,
) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !content.is_empty() {
        blocks.push(json!({ "type": "text", "text": content }));
    }
    for attachment in attachments {
        if attachment.kind == MediaKind::Image {
            match load_inline_media(attachment, budget) {
                InlineMedia::Bytes {
                    mime_type,
                    data_b64,
                } => blocks.push(json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": mime_type,
                        "data": data_b64,
                    },
                })),
                InlineMedia::Unavailable { reason } => blocks.push(json!({
                    "type": "text",
                    "text": fallback_note(attachment, Some(&reason)),
                })),
            }
        } else {
            blocks.push(json!({
                "type": "text",
                "text": fallback_note(attachment, None),
            }));
        }
    }
    if blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": "" }));
    }
    blocks
}

fn flush_tool_results(pending: &mut Vec<Value>, messages: &mut Vec<Value>) {
    if !pending.is_empty() {
        messages.push(json!({
            "role": "user",
            "content": std::mem::take(pending),
        }));
    }
}

/// Incremental SSE decoder for Anthropic Messages streaming events.
#[derive(Debug, Default)]
pub struct AnthropicStreamDecoder {
    buffer: String,
    finished: bool,
    input_tokens: u32,
    cache_read_tokens: u32,
    cache_creation_tokens: u32,
    tool_slots: std::collections::HashMap<u32, u32>,
    next_tool_slot: u32,
}

impl AnthropicStreamDecoder {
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
        if data.is_empty() {
            return Ok(());
        }

        let value: Value = serde_json::from_str(data)?;
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();

        match kind {
            "message_start" => {
                if let Some(usage) = value.pointer("/message/usage") {
                    self.input_tokens = u32_field(usage, "input_tokens");
                    self.cache_read_tokens = u32_field(usage, "cache_read_input_tokens");
                    self.cache_creation_tokens = u32_field(usage, "cache_creation_input_tokens");
                }
            }
            "content_block_start" => {
                let block_index = u32_field(&value, "index");
                if value.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use")
                {
                    let slot = self.next_tool_slot;
                    self.next_tool_slot += 1;
                    self.tool_slots.insert(block_index, slot);
                    let id = value
                        .pointer("/content_block/id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let name = value
                        .pointer("/content_block/name")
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
            "content_block_delta" => {
                let block_index = u32_field(&value, "index");
                let delta = &value["delta"];
                match delta
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            events.push(ProviderEvent::TextDelta(text.to_owned()));
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta.get("thinking").and_then(Value::as_str)
                            && !thinking.is_empty()
                        {
                            events.push(ProviderEvent::ReasoningDelta(thinking.to_owned()));
                        }
                    }
                    "input_json_delta" => {
                        let slot = *self.tool_slots.get(&block_index).unwrap_or(&block_index);
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            events.push(ProviderEvent::ToolCallDelta {
                                index: slot,
                                id: None,
                                name: None,
                                arguments: Some(partial.to_owned()),
                                thought_signature: None,
                            });
                        }
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                let output_tokens = value
                    .pointer("/usage/output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or_default() as u32;
                events.push(ProviderEvent::Usage {
                    input_tokens: self.input_tokens,
                    output_tokens,
                    cache_read_tokens: self.cache_read_tokens,
                    cache_creation_tokens: self.cache_creation_tokens,
                });
                if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str)
                    && !self.finished
                {
                    self.finished = true;
                    events.push(ProviderEvent::Done {
                        finish_reason: Some(reason.to_owned()),
                    });
                }
            }
            "message_stop" if !self.finished => {
                self.finished = true;
                events.push(ProviderEvent::Done {
                    finish_reason: None,
                });
            }
            "error" => {
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("anthropic stream error");
                return Err(crate::ProviderError::Api(message.to_owned()));
            }
            _ => {}
        }

        Ok(())
    }
}

fn u32_field(value: &Value, key: &str) -> u32 {
    value.get(key).and_then(Value::as_u64).unwrap_or_default() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCallAssembler;
    use crate::types::ToolDefinition;

    #[test]
    fn serializes_cache_breakpoints_and_merges_tool_results() {
        let req = LlmRequest {
            model: "anthropic-test-model".to_owned(),
            system_blocks: vec![
                SystemBlock {
                    text: "static rules".to_owned(),
                    cacheable: true,
                },
                SystemBlock {
                    text: "dynamic env".to_owned(),
                    cacheable: false,
                },
            ],
            messages: vec![
                Message::User {
                    content: "read a and b".to_owned(),
                    attachments: Vec::new(),
                },
                Message::Assistant {
                    content: None,
                    tool_calls: vec![
                        crate::ToolCall {
                            id: "t1".to_owned(),
                            name: "read_file".to_owned(),
                            arguments: r#"{"path":"a"}"#.to_owned(),
                            thought_signature: None,
                        },
                        crate::ToolCall {
                            id: "t2".to_owned(),
                            name: "read_file".to_owned(),
                            arguments: r#"{"path":"b"}"#.to_owned(),
                            thought_signature: None,
                        },
                    ],
                },
                Message::Tool {
                    tool_call_id: "t1".to_owned(),
                    content: "A".to_owned(),
                },
                Message::Tool {
                    tool_call_id: "t2".to_owned(),
                    content: "B".to_owned(),
                },
            ],
            tools: vec![ToolDefinition {
                name: "read_file".to_owned(),
                description: "Read file".to_owned(),
                parameters: json!({"type": "object"}),
            }],
            temperature: None,
            max_tokens: None,
            prompt_cache_key: None,
        };

        let body = request_body(&req);
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert!(body["system"][1].get("cache_control").is_none());
        assert_eq!(body["tools"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["messages"].as_array().expect("msgs").len(), 3);
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(
            body["messages"][2]["content"]
                .as_array()
                .expect("blocks")
                .len(),
            2
        );
    }

    #[test]
    fn decodes_text_tool_use_and_cache_usage() {
        let mut decoder = AnthropicStreamDecoder::new();
        let stream = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":800,\"cache_creation_input_tokens\":50}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Checking.\"}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"README.md\\\"}\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":22}}\n\n",
        );

        let events = decoder.push(stream.as_bytes()).expect("decode");
        let mut text = String::new();
        let mut assembler = ToolCallAssembler::default();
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
                    cache_creation_tokens,
                } => {
                    assert_eq!(input_tokens, 100);
                    assert_eq!(output_tokens, 22);
                    assert_eq!(cache_read_tokens, 800);
                    assert_eq!(cache_creation_tokens, 50);
                    saw_usage = true;
                }
                _ => {}
            }
        }

        assert_eq!(text, "Checking.");
        assert!(saw_usage);
        let calls = assembler.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "toolu_1");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, r#"{"path":"README.md"}"#);
    }

    #[test]
    fn encodes_image_blocks_and_keeps_plain_string_when_empty() {
        let dir = std::env::temp_dir().join(format!("feilian-ant-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let img = dir.join("pic.webp");
        std::fs::write(&img, b"RIFFwebp").expect("write");

        let plain = request_body(&LlmRequest {
            model: "anthropic-test-model".to_owned(),
            messages: vec![Message::User {
                content: "hi".to_owned(),
                attachments: Vec::new(),
            }],
            ..LlmRequest::default()
        });
        assert_eq!(plain["messages"][0]["content"], "hi");

        let rich = request_body(&LlmRequest {
            model: "anthropic-test-model".to_owned(),
            messages: vec![Message::User {
                content: "describe".to_owned(),
                attachments: vec![MediaAttachment {
                    kind: MediaKind::Image,
                    path: img.display().to_string(),
                    mime_type: "image/webp".to_owned(),
                    file_name: Some("pic.webp".to_owned()),
                    size_bytes: Some(8),
                    transcript: None,
                    duration_ms: None,
                }],
            }],
            ..LlmRequest::default()
        });
        let blocks = rich["messages"][0]["content"].as_array().expect("blocks");
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["source"]["type"], "base64");
        assert_eq!(blocks[1]["source"]["media_type"], "image/webp");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
