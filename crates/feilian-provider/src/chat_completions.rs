//! OpenAI-compatible `chat_completions` wire.
//!
//! Covers DeepSeek, OpenRouter, Qwen, Kimi and GLM: same JSON, different
//! `base_url` and model name. The decoder is incremental because HTTP chunks
//! split SSE frames at arbitrary byte boundaries.

use serde_json::json;

use crate::Result;
use crate::media::{
    InlineMedia, MediaBudget, audio_input_format, fallback_note, load_inline_media,
};
use crate::types::{LlmRequest, MediaAttachment, MediaKind, Message, ProviderEvent};

/// Serialize a request into the wire body.
pub fn request_body(request: &LlmRequest) -> serde_json::Value {
    let mut messages = Vec::new();
    let mut budget = MediaBudget::default();
    if !request.system_blocks.is_empty() {
        let joined = request
            .system_blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !joined.is_empty() {
            messages.push(json!({ "role": "system", "content": joined }));
        }
    }
    messages.extend(
        request
            .messages
            .iter()
            .map(|msg| message_to_wire(msg, &mut budget)),
    );

    let tools = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect::<Vec<_>>();

    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "stream": true,
        // Without this, usage is not reported on streamed responses.
        "stream_options": { "include_usage": true },
    });

    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    if let Some(max_tokens) = request.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }

    body
}

fn message_to_wire(message: &Message, budget: &mut MediaBudget) -> serde_json::Value {
    match message {
        Message::System { content } => json!({ "role": "system", "content": content }),
        Message::User {
            content,
            attachments,
        } if attachments.is_empty() => json!({ "role": "user", "content": content }),
        Message::User {
            content,
            attachments,
        } => json!({
            "role": "user",
            "content": user_content_parts(content, attachments, budget),
        }),
        Message::Assistant {
            content,
            tool_calls,
        } => {
            let mut value = json!({ "role": "assistant", "content": content });
            if !tool_calls.is_empty() {
                value["tool_calls"] = json!(
                    tool_calls
                        .iter()
                        .map(|call| json!({
                            "id": call.id,
                            "type": "function",
                            "function": { "name": call.name, "arguments": call.arguments },
                        }))
                        .collect::<Vec<_>>()
                );
            }
            value
        }
        Message::Tool {
            tool_call_id,
            content,
        } => json!({ "role": "tool", "tool_call_id": tool_call_id, "content": content }),
    }
}

fn user_content_parts(
    content: &str,
    attachments: &[MediaAttachment],
    budget: &mut MediaBudget,
) -> Vec<serde_json::Value> {
    let mut parts = Vec::new();
    if !content.is_empty() {
        parts.push(json!({ "type": "text", "text": content }));
    }
    for attachment in attachments {
        match attachment.kind {
            MediaKind::Image => {
                match load_inline_media(attachment, budget) {
                    InlineMedia::Bytes {
                        mime_type,
                        data_b64,
                    } => parts.push(json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:{mime_type};base64,{data_b64}") },
                    })),
                    InlineMedia::Unavailable { reason } => {
                        parts.push(json!({ "type": "text", "text": fallback_note(attachment, Some(&reason)) }));
                    }
                }
            }
            MediaKind::Audio => push_audio_part(&mut parts, attachment, budget),
            MediaKind::File | MediaKind::Video => {
                parts.push(json!({ "type": "text", "text": fallback_note(attachment, None) }));
            }
        }
    }
    if parts.is_empty() {
        parts.push(json!({ "type": "text", "text": "" }));
    }
    parts
}

fn push_audio_part(
    parts: &mut Vec<serde_json::Value>,
    attachment: &MediaAttachment,
    budget: &mut MediaBudget,
) {
    if attachment
        .transcript
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty())
    {
        parts.push(json!({ "type": "text", "text": fallback_note(attachment, None) }));
        return;
    }
    let Some(format) = audio_input_format(&attachment.mime_type, &attachment.path) else {
        parts.push(json!({ "type": "text", "text": fallback_note(attachment, None) }));
        return;
    };
    match load_inline_media(attachment, budget) {
        InlineMedia::Bytes { data_b64, .. } => parts.push(json!({
            "type": "input_audio",
            "input_audio": { "data": data_b64, "format": format },
        })),
        InlineMedia::Unavailable { reason } => {
            parts.push(json!({ "type": "text", "text": fallback_note(attachment, Some(&reason)) }));
        }
    }
}

/// Incremental SSE decoder for a `chat_completions` stream.
///
/// Feed it raw bytes in whatever chunks they arrive; it returns the events those
/// bytes completed and buffers the remainder.
#[derive(Debug, Default)]
pub struct ChatStreamDecoder {
    buffer: String,
    finished: bool,
}

impl ChatStreamDecoder {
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
            return Ok(()); // comments, event names, blank separators
        };
        let data = data.trim();
        if data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            if !self.finished {
                self.finished = true;
                events.push(ProviderEvent::Done {
                    finish_reason: None,
                });
            }
            return Ok(());
        }

        let value: serde_json::Value = serde_json::from_str(data)?;

        if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
            events.push(ProviderEvent::Usage {
                input_tokens: usage
                    .get("prompt_tokens")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default() as u32,
                output_tokens: usage
                    .get("completion_tokens")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default() as u32,
                cache_read_tokens: usage
                    .pointer("/prompt_tokens_details/cached_tokens")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default() as u32,
                cache_creation_tokens: 0,
            });
        }

        let Some(choice) = value.get("choices").and_then(|choices| choices.get(0)) else {
            return Ok(());
        };
        let delta = choice.get("delta").cloned().unwrap_or_default();

        if let Some(reasoning) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(serde_json::Value::as_str)
            .filter(|reasoning| !reasoning.is_empty())
        {
            events.push(ProviderEvent::ReasoningDelta(reasoning.to_owned()));
        }

        if let Some(content) = delta
            .get("content")
            .and_then(serde_json::Value::as_str)
            .filter(|content| !content.is_empty())
        {
            events.push(ProviderEvent::TextDelta(content.to_owned()));
        }

        if let Some(calls) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            for call in calls {
                let index = call
                    .get("index")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default() as u32;
                let id = call.get("id").and_then(serde_json::Value::as_str);
                let function = call.get("function");
                let name = function
                    .and_then(|f| f.get("name"))
                    .and_then(serde_json::Value::as_str);
                let arguments = function
                    .and_then(|f| f.get("arguments"))
                    .and_then(serde_json::Value::as_str);

                events.push(ProviderEvent::ToolCallDelta {
                    index,
                    id: id.map(ToOwned::to_owned),
                    name: name.map(ToOwned::to_owned),
                    arguments: arguments.map(ToOwned::to_owned),
                    thought_signature: None,
                });
            }
        }

        let already_finished = self.finished;
        if let Some(reason) = choice
            .get("finish_reason")
            .and_then(serde_json::Value::as_str)
            .filter(|_| !already_finished)
        {
            self.finished = true;
            events.push(ProviderEvent::Done {
                finish_reason: Some(reason.to_owned()),
            });
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCallAssembler;
    use crate::types::{Message, ToolDefinition};

    fn request() -> LlmRequest {
        LlmRequest {
            model: "deepseek-chat".to_owned(),
            messages: vec![
                Message::System {
                    content: "be brief".to_owned(),
                },
                Message::User {
                    content: "list files".to_owned(),
                    attachments: Vec::new(),
                },
            ],
            tools: vec![ToolDefinition {
                name: "exec_command".to_owned(),
                description: "run a command".to_owned(),
                parameters: json!({ "type": "object" }),
            }],
            temperature: Some(0.0),
            max_tokens: Some(1024),
            ..LlmRequest::default()
        }
    }

    #[test]
    fn request_body_marks_the_stream_and_serializes_tools() {
        let body = request_body(&request());
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["tools"][0]["function"]["name"], "exec_command");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["max_tokens"], 1024);
    }

    #[test]
    fn decodes_text_deltas_and_finish_reason() {
        let mut decoder = ChatStreamDecoder::new();
        let chunk = b"data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}\n\
data: {\"choices\":[{\"delta\":{\"content\":\"llo\"}}]}\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\
data: [DONE]\n";

        let events = decoder.push(chunk).expect("decode");
        let text: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::TextDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();

        assert_eq!(text, vec!["he", "llo"]);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ProviderEvent::Done { finish_reason: Some(reason) } if reason == "stop"))
        );
    }

    /// Frames split across chunk boundaries are the normal case over HTTP, and
    /// the failure mode is silent data loss.
    #[test]
    fn reassembles_frames_split_across_chunks() {
        let mut decoder = ChatStreamDecoder::new();
        let first = b"data: {\"choices\":[{\"delta\":{\"content\":\"split\"}}]}\ndata: {\"choi";
        let second = b"ces\":[{\"delta\":{\"content\":\" frame\"}}]}\n";

        let mut events = decoder.push(first).expect("decode first");
        events.extend(decoder.push(second).expect("decode second"));

        let text: String = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::TextDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "split frame");
    }

    #[test]
    fn assembles_streamed_tool_call_arguments() {
        let mut decoder = ChatStreamDecoder::new();
        let chunk = b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"exec_command\",\"arguments\":\"{\\\"command\\\":\"}}]}}]}\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"ls\\\"}\"}}]}}]}\n";

        let events = decoder.push(chunk).expect("decode");

        let mut assembler = ToolCallAssembler::default();
        for event in events {
            if let ProviderEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments,
                ..
            } = event
            {
                assembler.push(index, id.as_deref(), name.as_deref(), arguments.as_deref());
            }
        }
        let calls = assembler.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "exec_command");
        assert_eq!(calls[0].arguments, "{\"command\":\"ls\"}");
    }

    #[test]
    fn reports_usage_when_present() {
        let mut decoder = ChatStreamDecoder::new();
        let chunk =
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":34}}\n";

        let events = decoder.push(chunk).expect("decode");
        assert!(events.iter().any(|event| matches!(
            event,
            ProviderEvent::Usage {
                input_tokens: 12,
                output_tokens: 34,
                ..
            }
        )));
    }

    #[test]
    fn malformed_json_is_an_error_not_a_silent_skip() {
        let mut decoder = ChatStreamDecoder::new();
        assert!(decoder.push(b"data: {not json}\n").is_err());
    }

    #[test]
    fn system_blocks_lead_even_when_history_starts_with_compaction_summary() {
        let req = LlmRequest {
            model: "deepseek-flash".to_owned(),
            system_blocks: vec![crate::types::SystemBlock {
                text: "STATIC-SYSTEM".to_owned(),
                cacheable: true,
            }],
            messages: vec![
                Message::System {
                    content: "COMPACTION-SUMMARY".to_owned(),
                },
                Message::User {
                    content: "next".to_owned(),
                    attachments: Vec::new(),
                },
            ],
            ..LlmRequest::default()
        };
        let body = request_body(&req);
        assert_eq!(body["messages"][0]["content"], "STATIC-SYSTEM");
        assert_eq!(body["messages"][1]["content"], "COMPACTION-SUMMARY");
        assert_eq!(body["messages"][2]["content"], "next");
    }

    #[test]
    fn encodes_image_attachments_and_degrades_missing_files() {
        let dir = std::env::temp_dir().join(format!("feilian-cc-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let img = dir.join("sample.png");
        std::fs::write(&img, b"pngdata").expect("write");

        let req = LlmRequest {
            model: "gpt-4o-mini".to_owned(),
            messages: vec![Message::User {
                content: "Look".to_owned(),
                attachments: vec![
                    MediaAttachment {
                        kind: MediaKind::Image,
                        path: img.display().to_string(),
                        mime_type: "image/png".to_owned(),
                        file_name: Some("sample.png".to_owned()),
                        size_bytes: Some(7),
                        transcript: None,
                        duration_ms: None,
                    },
                    MediaAttachment {
                        kind: MediaKind::Image,
                        path: dir.join("missing.png").display().to_string(),
                        mime_type: "image/png".to_owned(),
                        file_name: Some("missing.png".to_owned()),
                        size_bytes: None,
                        transcript: None,
                        duration_ms: None,
                    },
                ],
            }],
            ..LlmRequest::default()
        };
        let body = request_body(&req);
        let content = body["messages"][0]["content"].as_array().expect("parts");
        assert_eq!(content[0]["text"], "Look");
        assert!(
            content[1]["image_url"]["url"]
                .as_str()
                .expect("url")
                .starts_with("data:image/png;base64,")
        );
        assert!(
            content[2]["text"]
                .as_str()
                .expect("note")
                .contains("missing.png")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
