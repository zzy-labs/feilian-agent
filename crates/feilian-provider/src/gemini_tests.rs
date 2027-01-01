//! Unit and mock HTTP/SSE tests for the native Gemini provider adapter.

use super::*;
use crate::types::{SystemBlock, ToolCall, ToolDefinition};
use crate::{ModelClient, Provider, ToolCallAssembler};
use feilian_config::WireKind;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

#[test]
fn builds_endpoints_without_duplicate_version_or_key_in_url() {
    assert_eq!(
        stream_endpoint(
            "https://generativelanguage.googleapis.com/v1beta/",
            "gemini-helium"
        )
        .expect("url"),
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-helium:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        generate_endpoint(
            "https://generativelanguage.googleapis.com",
            "models/gemini-helium"
        )
        .expect("url"),
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-helium:generateContent"
    );
    assert_eq!(
        stream_endpoint("http://127.0.0.1:8080/v1", "gemini-helium").expect("url"),
        "http://127.0.0.1:8080/v1/models/gemini-helium:streamGenerateContent?alt=sse"
    );
    assert!(stream_endpoint("http://127.0.0.1:8080", "   ").is_err());
}

#[test]
fn serializes_system_tools_media_thought_signature_and_coalesced_responses() {
    let dir = std::env::temp_dir().join(format!("feilian-gemini-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let img = dir.join("pic.png");
    let wav = dir.join("voice.ogg");
    std::fs::write(&img, b"\x89PNG\r\n\x1a\nimg").expect("img");
    std::fs::write(&wav, b"OggSaudio").expect("wav");

    let req = LlmRequest {
        model: "gemini-helium".to_owned(),
        system_blocks: vec![SystemBlock {
            text: "Be concise.".to_owned(),
            cacheable: true,
        }],
        messages: vec![
            Message::User {
                content: "Analyze these".to_owned(),
                attachments: vec![
                    MediaAttachment {
                        kind: MediaKind::Image,
                        path: img.display().to_string(),
                        mime_type: "image/png".to_owned(),
                        file_name: Some("pic.png".to_owned()),
                        size_bytes: Some(11),
                        transcript: None,
                        duration_ms: None,
                    },
                    MediaAttachment {
                        kind: MediaKind::Audio,
                        path: wav.display().to_string(),
                        mime_type: "audio/ogg".to_owned(),
                        file_name: Some("voice.ogg".to_owned()),
                        size_bytes: Some(9),
                        transcript: None,
                        duration_ms: Some(1500),
                    },
                ],
            },
            Message::Assistant {
                content: None,
                tool_calls: vec![
                    ToolCall {
                        id: "fc_1".to_owned(),
                        name: "read_file".to_owned(),
                        arguments: r#"{"file_path":"a"}"#.to_owned(),
                        thought_signature: Some("SIG_OPAQUE_123".to_owned()),
                    },
                    ToolCall {
                        id: "gemini_call_2".to_owned(),
                        name: "search_files".to_owned(),
                        arguments: r#"{"glob":"*.rs"}"#.to_owned(),
                        thought_signature: None,
                    },
                ],
            },
            Message::Tool {
                tool_call_id: "fc_1".to_owned(),
                content: "A".to_owned(),
            },
            Message::Tool {
                tool_call_id: "gemini_call_2".to_owned(),
                content: "B".to_owned(),
            },
        ],
        tools: vec![ToolDefinition {
            name: "read_file".to_owned(),
            description: "Read a file".to_owned(),
            parameters: json!({ "type": "object" }),
        }],
        temperature: Some(0.2),
        max_tokens: None,
        prompt_cache_key: None,
    };

    let body = request_body(&req);
    assert_eq!(body["systemInstruction"]["parts"][0]["text"], "Be concise.");
    let tools = body["tools"].as_array().expect("tools");
    assert_eq!(tools[0], json!({ "googleSearch": {} }));
    assert_eq!(tools[1], json!({ "urlContext": {} }));
    assert_eq!(
        tools[2]["functionDeclarations"][0]["parametersJsonSchema"],
        json!({ "type": "object" })
    );
    assert!(
        !body["tools"].to_string().contains("codeExecution"),
        "must never emit codeExecution"
    );
    assert_eq!(
        body["toolConfig"]["includeServerSideToolInvocations"],
        json!(true)
    );
    assert_eq!(body["generationConfig"]["maxOutputTokens"], 65_536);
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "MEDIUM"
    );

    let user_parts = body["contents"][0]["parts"].as_array().expect("parts");
    assert_eq!(user_parts[1]["inlineData"]["mimeType"], "image/png");
    assert_eq!(user_parts[2]["inlineData"]["mimeType"], "audio/ogg");

    let model_parts = body["contents"][1]["parts"].as_array().expect("model");
    assert_eq!(model_parts[0]["thoughtSignature"], "SIG_OPAQUE_123");
    assert_eq!(model_parts[0]["functionCall"]["id"], "fc_1");
    assert!(model_parts[1]["functionCall"].get("id").is_none());

    let tool_turn = &body["contents"][2];
    assert_eq!(tool_turn["role"], "user");
    let tool_parts = tool_turn["parts"].as_array().expect("tool parts");
    assert_eq!(tool_parts.len(), 2);
    assert_eq!(tool_parts[0]["functionResponse"]["name"], "read_file");
    assert_eq!(tool_parts[0]["functionResponse"]["id"], "fc_1");
    assert_eq!(tool_parts[1]["functionResponse"]["name"], "search_files");
    assert!(tool_parts[1]["functionResponse"].get("id").is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_config_and_builtin_tools_follow_gemini_options() {
    let custom_tool = ToolDefinition {
        name: "read_file".to_owned(),
        description: "Read".to_owned(),
        parameters: json!({ "type": "object" }),
    };
    let req_with_tool = LlmRequest {
        model: "gemini-helium".to_owned(),
        messages: vec![Message::User {
            content: "hi".to_owned(),
            attachments: Vec::new(),
        }],
        tools: vec![custom_tool],
        ..LlmRequest::default()
    };

    // Disabling both built-in tools omits toolConfig.
    let no_builtin = GeminiOptions {
        google_search: false,
        url_context: false,
        thinking_level: Some("low".to_owned()),
        max_output_tokens: Some(4096),
    };
    let body = request_body_with_options(&req_with_tool, &no_builtin);
    assert!(body.get("toolConfig").is_none());
    assert_eq!(body["tools"].as_array().expect("tools").len(), 1);
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "LOW"
    );
    assert_eq!(body["generationConfig"]["maxOutputTokens"], 4096);

    // Built-in tools without custom declarations also omit toolConfig.
    let req_no_custom = LlmRequest {
        model: "gemini-helium".to_owned(),
        messages: vec![Message::User {
            content: "search".to_owned(),
            attachments: Vec::new(),
        }],
        ..LlmRequest::default()
    };
    let body_builtin_only = request_body_with_options(&req_no_custom, &GeminiOptions::default());
    assert!(body_builtin_only.get("toolConfig").is_none());
    assert_eq!(
        body_builtin_only["tools"].as_array().expect("tools").len(),
        2
    );

    // minimal_text omits built-in tools and sets thinkingLevel to MINIMAL.
    let body_min = request_body_with_options(&req_no_custom, &GeminiOptions::minimal_text());
    assert!(body_min.get("tools").is_none());
    assert!(body_min.get("toolConfig").is_none());
    assert_eq!(
        body_min["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "MINIMAL"
    );
    assert!(
        body_min["generationConfig"]
            .get("maxOutputTokens")
            .is_none()
    );
}

#[test]
fn ignores_server_side_tool_parts_and_grounding_metadata() {
    let mut decoder = GeminiStreamDecoder::new();
    let stream = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"toolCall\":{\"toolType\":\"GOOGLE_SEARCH\",\"args\":{\"query\":\"rust\"}}},{\"toolResponse\":{\"toolType\":\"GOOGLE_SEARCH\",\"response\":{}}},{\"text\":\"Grounded answer.\"}]},\"groundingMetadata\":{\"webSearchQueries\":[\"rust\"]},\"finishReason\":\"STOP\"}]}\n\n";
    let events = decoder.push(stream.as_bytes()).expect("decode");
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Grounded answer.".to_owned()),
            ProviderEvent::Done {
                finish_reason: Some("STOP".to_owned())
            },
        ]
    );
}

#[test]
fn decodes_thought_text_tool_signature_usage_finish_and_error() {
    let mut decoder = GeminiStreamDecoder::new();
    let stream = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"thinking\",\"thought\":true},{\"text\":\"Answer: \"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"id\":\"c9\",\"name\":\"read_file\",\"args\":{\"file_path\":\"README.md\"}},\"thoughtSignature\":\"TS_ABC\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":120,\"candidatesTokenCount\":15,\"cachedContentTokenCount\":80}}\n\n",
    );

    let events = decoder.push(stream.as_bytes()).expect("decode");
    let mut reasoning = String::new();
    let mut text = String::new();
    let mut assembler = ToolCallAssembler::default();
    let mut saw_usage = false;
    let mut saw_done = false;
    for ev in events {
        match ev {
            ProviderEvent::ReasoningDelta(r) => reasoning.push_str(&r),
            ProviderEvent::TextDelta(t) => text.push_str(&t),
            ProviderEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments,
                thought_signature,
            } => assembler.push_with_signature(
                index,
                id.as_deref(),
                name.as_deref(),
                arguments.as_deref(),
                thought_signature.as_deref(),
            ),
            ProviderEvent::Usage {
                input_tokens,
                output_tokens,
                cache_read_tokens,
                ..
            } => {
                assert_eq!(input_tokens, 40);
                assert_eq!(output_tokens, 15);
                assert_eq!(cache_read_tokens, 80);
                saw_usage = true;
            }
            ProviderEvent::Done { finish_reason } => {
                assert_eq!(finish_reason.as_deref(), Some("STOP"));
                saw_done = true;
            }
        }
    }
    assert_eq!(reasoning, "thinking");
    assert_eq!(text, "Answer: ");
    assert!(saw_usage && saw_done);
    let calls = assembler.finish();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].thought_signature.as_deref(), Some("TS_ABC"));

    let err = decoder
        .push(b"data: {\"error\":{\"message\":\"quota exceeded\"}}\n\n")
        .expect_err("error frame");
    assert!(err.to_string().contains("quota exceeded"));
}

#[tokio::test]
async fn model_client_and_stt_send_api_key_header_only() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let mut seen = Vec::new();
        for _ in 0..2 {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.expect("req line");
            let mut key_hdr = None;
            let mut content_len = 0_usize;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).await.expect("hdr");
                let t = h.trim();
                if t.is_empty() {
                    break;
                }
                if let Some((k, v)) = t.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("x-goog-api-key") {
                        key_hdr = Some(v.trim().to_owned());
                    } else if k.trim().eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body = vec![0_u8; content_len];
            reader.read_exact(&mut body).await.expect("body");
            let body_val: Value = serde_json::from_slice(&body).expect("json body");
            seen.push((line.clone(), key_hdr, body_val));
            let (ctype, payload) = if line.contains("streamGenerateContent") {
                (
                    "text/event-stream",
                    "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]},\"finishReason\":\"STOP\"}]}\n\n"
                        .to_owned(),
                )
            } else {
                (
                    "application/json",
                    json!({
                        "candidates": [{
                            "content": {
                                "parts": [
                                    { "thought": true, "text": "internal" },
                                    { "text": "hello world" }
                                ]
                            }
                        }]
                    })
                    .to_string(),
                )
            };
            let mut sock = reader.into_inner();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        }
        seen
    });

    let base = format!("http://{addr}/v1beta");
    let client = ModelClient::new(WireKind::Gemini, &base, "gem-secret");
    let (tx, mut rx) = mpsc::unbounded_channel();
    client
        .stream(
            LlmRequest {
                model: "gemini-helium".to_owned(),
                messages: vec![Message::User {
                    content: "ping".to_owned(),
                    attachments: Vec::new(),
                }],
                ..LlmRequest::default()
            },
            tx,
        )
        .await
        .expect("stream");
    let mut got = String::new();
    while let Some(ev) = rx.recv().await {
        if let ProviderEvent::TextDelta(t) = ev {
            got.push_str(&t);
        }
    }
    assert_eq!(got, "hi");

    let transcript = transcribe_audio(
        &base,
        "gem-secret",
        "gemini-helium",
        "audio/ogg",
        b"OggSfake",
        "Transcribe",
    )
    .await
    .expect("stt");
    assert_eq!(transcript, "hello world");

    let seen = server.await.expect("server");
    for (req_line, key_hdr, _body) in &seen {
        assert!(!req_line.contains("gem-secret"), "key leaked into URL");
        assert_eq!(key_hdr.as_deref(), Some("gem-secret"));
    }
    assert_eq!(
        seen[1].2["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "MINIMAL"
    );
}
