//! End-to-end tests for Feishu multimodal media staging, mixed `post`, Gemini wire, and STT.

#![allow(clippy::expect_used)]

#[allow(dead_code)]
mod common;

use common::{MockHarness, MockLlmReply, TempDir, boot_stack_with_wire, data_frame};
use feilian_config::WireKind;
use feilian_store::Store;
use serde_json::{Value, json};

fn gemini_sse_text(text: &str) -> String {
    let chunk = json!({
        "candidates": [{
            "content": { "parts": [{ "text": text }] },
            "finishReason": "STOP"
        }],
        "usageMetadata": { "promptTokenCount": 20, "candidatesTokenCount": 5 }
    });
    format!("data: {chunk}\n\n")
}

fn feishu_msg_envelope(
    event_id: &str,
    msg_id: &str,
    chat_type: &str,
    chat_id: &str,
    msg_type: &str,
    content: Value,
) -> Vec<u8> {
    json!({
        "schema": "2.0",
        "header": {
            "event_id": event_id,
            "event_type": "im.message.receive_v1",
            "app_id": "cli_test_app"
        },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_alice" }, "sender_type": "user" },
            "message": {
                "message_id": msg_id,
                "chat_id": chat_id,
                "chat_type": chat_type,
                "message_type": msg_type,
                "content": content.to_string()
            }
        }
    })
    .to_string()
    .into_bytes()
}

async fn send_event(mock: &MockHarness, seq: u64, msg_id: &str, payload: Vec<u8>) {
    mock.ws_out_tx
        .send(data_frame(
            seq,
            &[
                ("type", "event"),
                ("message_id", msg_id),
                ("sum", "1"),
                ("seq", "0"),
            ],
            payload,
        ))
        .expect("send");
    let _ = mock.recv_data_ack().await;
}

#[tokio::test]
async fn feishu_image_audio_stt_mixed_post_and_group_at_via_gemini() {
    let dir = TempDir::new("feishu-media-gemini");
    let mock = MockHarness::start(vec![
        MockLlmReply::ImmediateSse(gemini_sse_text("Image analyzed")),
        MockLlmReply::ImmediateSse(gemini_sse_text("Voice answered")),
        MockLlmReply::ImmediateSse(gemini_sse_text("Mixed post analyzed")),
        MockLlmReply::ImmediateSse(gemini_sse_text("Image-only post handled")),
        MockLlmReply::ImmediateSse(gemini_sse_text("Fallback note handled")),
        MockLlmReply::ImmediateSse(gemini_sse_text("Group post replied")),
    ])
    .await;

    {
        let mut st = mock.state.lock().expect("state");
        st.stt_reply = Some("check kubernetes pod logs".to_owned());
        st.resources.insert(
            "img_1".to_owned(),
            (b"\x89PNG\r\n\x1a\npng1".to_vec(), "image/png".to_owned()),
        );
        st.resources.insert(
            "img_2".to_owned(),
            (b"\xff\xd8\xff\xe0jpeg2".to_vec(), "image/jpeg".to_owned()),
        );
        st.resources.insert(
            "aud_1".to_owned(),
            (
                b"OggS\x00\x02opusvoice".to_vec(),
                "application/octet-stream".to_owned(),
            ),
        );
        st.resources.insert(
            "vid_1".to_owned(),
            (b"\x00\x00\x00\x18ftypmp42".to_vec(), "video/mp4".to_owned()),
        );
    }

    let (shutdown, gw_task, im_task) =
        boot_stack_with_wire(dir.path(), &mock, vec!["ou_alice"], WireKind::Gemini).await;

    // 1. Standalone image -> type=image -> staged 0600 -> inlineData sent to Gemini.
    send_event(
        &mock,
        1,
        "fm1",
        feishu_msg_envelope(
            "evt_img",
            "om_img_1",
            "p2p",
            "oc_dm_1",
            "image",
            json!({ "image_key": "img_1" }),
        ),
    )
    .await;
    mock.wait_for(|st| {
        st.requests
            .iter()
            .any(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
    })
    .await;

    // 2. Standalone audio -> type=file -> STT via Gemini -> FTS5 searchable.
    send_event(
        &mock,
        2,
        "fm2",
        feishu_msg_envelope(
            "evt_aud",
            "om_aud_1",
            "p2p",
            "oc_dm_1",
            "audio",
            json!({ "file_key": "aud_1", "duration": 3100 }),
        ),
    )
    .await;
    mock.wait_for(|st| {
        st.requests
            .iter()
            .filter(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
            .count()
            >= 2
    })
    .await;

    // 3. Mixed post (title + text + 2 images + media).
    send_event(
        &mock,
        3,
        "fm3",
        feishu_msg_envelope(
            "evt_post",
            "om_post_1",
            "p2p",
            "oc_dm_1",
            "post",
            json!({
                "zh_cn": {
                    "title": "UI Bug",
                    "content": [
                        [{ "tag": "text", "text": "compare shots" }],
                        [
                            { "tag": "img", "image_key": "img_1" },
                            { "tag": "img", "image_key": "img_2" },
                            { "tag": "media", "file_key": "vid_1", "file_name": "repro.mp4" }
                        ]
                    ]
                }
            }),
        ),
    )
    .await;
    mock.wait_for(|st| {
        st.requests
            .iter()
            .filter(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
            .count()
            >= 3
    })
    .await;

    // 4. Image-only post is not dropped.
    send_event(
        &mock,
        4,
        "fm4",
        feishu_msg_envelope(
            "evt_post_img",
            "om_post_img",
            "p2p",
            "oc_dm_1",
            "post",
            json!({
                "en_us": {
                    "content": [[{ "tag": "img", "image_key": "img_2" }]]
                }
            }),
        ),
    )
    .await;
    mock.wait_for(|st| {
        st.requests
            .iter()
            .filter(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
            .count()
            >= 4
    })
    .await;

    // 5. Missing media fails gracefully while text still completes turn.
    send_event(
        &mock,
        5,
        "fm5",
        feishu_msg_envelope(
            "evt_fail_media",
            "om_fail_1",
            "p2p",
            "oc_dm_1",
            "post",
            json!({
                "en_us": {
                    "content": [
                        [{ "tag": "text", "text": "still answer me" }],
                        [{ "tag": "img", "image_key": "missing_key" }]
                    ]
                }
            }),
        ),
    )
    .await;
    mock.wait_for(|st| {
        st.requests
            .iter()
            .filter(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
            .count()
            >= 5
    })
    .await;

    // 6. Group post mentioning bot via `at` node passes mention_only_in_groups.
    send_event(
        &mock,
        6,
        "fm6",
        feishu_msg_envelope(
            "evt_grp_post",
            "om_grp_post",
            "group",
            "oc_grp_media",
            "post",
            json!({
                "en_us": {
                    "content": [[
                        { "tag": "at", "user_id": "ou_bot", "user_name": "FeilianTest" },
                        { "tag": "text", "text": " check group post" }
                    ]]
                }
            }),
        ),
    )
    .await;
    mock.wait_for(|st| {
        st.requests
            .iter()
            .filter(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
            .count()
            >= 6
    })
    .await;

    let _ = shutdown.send(true);
    let _ = im_task.await;
    let _ = gw_task.await;

    // Verify API resource types, Gemini inlineData, x-goog-api-key header, and 0600 permissions.
    let st = mock.state.lock().expect("state");
    assert!(
        st.requests
            .iter()
            .any(|r| r.path.contains("/resources/img_1?type=image"))
    );
    assert!(
        st.requests
            .iter()
            .any(|r| r.path.contains("/resources/aud_1?type=file"))
    );
    assert!(
        st.requests
            .iter()
            .any(|r| r.path.contains("/resources/vid_1?type=file"))
    );
    assert!(
        st.requests
            .iter()
            .filter(|r| r.path.contains("GenerateContent"))
            .all(|r| r.body["x_goog_api_key"] == "test-key")
    );
    assert!(
        st.llm_bodies[0]["contents"][0]["parts"]
            .as_array()
            .expect("parts")
            .iter()
            .any(|p| p["inlineData"]["mimeType"] == "image/png")
    );
    let mixed_parts = st.llm_bodies[2]["contents"]
        .as_array()
        .expect("contents")
        .iter()
        .filter(|c| c["role"] == "user")
        .nth(2)
        .expect("third user turn")["parts"]
        .as_array()
        .expect("mixed parts");
    let mixed_text = mixed_parts[0]["text"].as_str().unwrap_or_default();
    assert!(mixed_text.contains("UI Bug") && mixed_text.contains("compare shots"));
    assert_eq!(
        mixed_parts
            .iter()
            .filter(|p| p.get("inlineData").is_some())
            .count(),
        2
    );
    assert!(
        mixed_parts
            .iter()
            .any(|p| p["text"].as_str().unwrap_or_default().contains("repro.mp4"))
    );

    let fail_turn_text = st.llm_bodies[4]["contents"]
        .as_array()
        .expect("contents")
        .iter()
        .filter(|c| c["role"] == "user")
        .nth(4)
        .expect("fifth user turn")["parts"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(fail_turn_text.contains("still answer me"));
    assert!(fail_turn_text.contains("download failed"));
    drop(st);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let staged = dir.path().join("im-staging/oc_dm_1/om_img_1_0_item.png");
        assert!(staged.is_file());
        let mode = std::fs::metadata(&staged)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let store = Store::open(dir.path().join("state.db")).expect("store");
    let hits = store.search("kubernetes", 10).expect("fts search");
    assert!(!hits.is_empty(), "STT transcript must be indexed in FTS5");
    let messages_raw: String = store
        .messages(
            &store
                .get_im_binding("feishu", "cli_test_app", "oc_dm_1", "")
                .expect("binding")
                .expect("present")
                .session_id,
        )
        .expect("msgs")
        .into_iter()
        .map(|m| m.content)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !messages_raw.contains("iVBOR"),
        "SQLite must never persist raw base64 PNG payloads"
    );
}
