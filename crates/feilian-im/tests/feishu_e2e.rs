//! End-to-end integration tests for the Feishu IM gateway (`feilian-im`).
//!
//! Spins up a real local SQLite `Store`, real `Gateway` UDS daemon, real `ImRouter` +
//! `FeishuAdapter`, plus local mock Feishu HTTP/WebSocket and ChatCompletions SSE servers.

// `clippy.toml`'s allow-expect-in-tests only covers `#[cfg(test)]` modules.
// Integration tests are separate crates, so the exemption must be declared here.
#![allow(clippy::expect_used)]

mod common;

use std::sync::Arc;

use common::{
    MockHarness, MockLlmReply, TempDir, boot_stack, card_click_envelope, data_frame,
    decode_card_ack, dm_message_envelope, group_message_envelope, sse_text_reply,
    sse_tool_call_reply,
};
use feilian_im::pairing::PairingStore;
use feilian_store::Store;
use serde_json::{Value, json};
use tokio::sync::Notify;

#[tokio::test]
async fn feishu_e2e_fragmented_event_runs_tool_and_streams_cardkit_across_restart() {
    let dir = TempDir::new("feilian-feishu-e2e-1");
    std::fs::write(dir.path().join("hello.txt"), "Feilian M4 live test").expect("write");
    let mock = MockHarness::start(vec![
        MockLlmReply::ImmediateSse(sse_tool_call_reply(
            "read_file",
            &json!({ "file_path": "hello.txt" }),
        )),
        MockLlmReply::ImmediateSse(sse_text_reply("Summary: Feilian M4 live test")),
        MockLlmReply::ImmediateSse(sse_text_reply("Second turn in same session")),
    ])
    .await;

    let (shutdown, gw_task, im_task) = boot_stack(dir.path(), &mock, vec!["ou_alice"]).await;

    // Split a single message event into 2 out-of-order protobuf fragments.
    let payload = dm_message_envelope("evt_frag_1", "om_user_1", "ou_alice", "Read hello.txt");
    let mid = payload.len() / 2;
    for (seq_id, seq, slice) in [(1, "1", &payload[mid..]), (2, "0", &payload[..mid])] {
        mock.ws_out_tx
            .send(data_frame(
                seq_id,
                &[
                    ("type", "event"),
                    ("message_id", "fm1"),
                    ("sum", "2"),
                    ("seq", seq),
                ],
                slice.to_vec(),
            ))
            .expect("send part");
    }

    let ack = mock.recv_data_ack().await;
    let ack_json: Value =
        serde_json::from_slice(ack.payload.as_deref().unwrap_or(&[])).expect("ack");
    assert_eq!(ack_json["code"], 200);
    mock.wait_for(|st| {
        st.requests
            .iter()
            .any(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
    })
    .await;

    assert_cardkit_turn_trace(&mock);

    let _ = shutdown.send(true);
    let _ = im_task.await;
    let _ = gw_task.await;

    let binding_before = Store::open(dir.path().join("state.db"))
        .expect("store")
        .get_im_binding("feishu", "cli_test_app", "oc_dm_1", "")
        .expect("binding")
        .expect("present");

    let (shutdown2, gw2, im2) = boot_stack(dir.path(), &mock, vec!["ou_alice"]).await;
    mock.ws_out_tx
        .send(data_frame(
            3,
            &[
                ("type", "event"),
                ("message_id", "fm2"),
                ("sum", "1"),
                ("seq", "0"),
            ],
            dm_message_envelope("evt_after_restart", "om_user_2", "ou_alice", "Follow up"),
        ))
        .expect("send 2");
    let _ = mock.recv_data_ack().await;
    mock.wait_for(|st| {
        st.requests
            .iter()
            .filter(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
            .count()
            >= 2
    })
    .await;

    let _ = shutdown2.send(true);
    let _ = im2.await;
    let _ = gw2.await;

    let binding_after = Store::open(dir.path().join("state.db"))
        .expect("store")
        .get_im_binding("feishu", "cli_test_app", "oc_dm_1", "")
        .expect("binding")
        .expect("present");
    assert_eq!(binding_before.session_id, binding_after.session_id);
}

fn assert_cardkit_turn_trace(mock: &MockHarness) {
    let st = mock.state.lock().expect("state");
    assert!(st.reactions_added.iter().any(|r| r == "Typing"));
    assert!(!st.reactions_deleted.is_empty());
    assert!(
        st.requests
            .iter()
            .any(|r| r.path == "/open-apis/cardkit/v1/cards"
                && r.body["data"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("🤔 正在思考...")),
        "initial card should use emoji thinking status"
    );
    assert!(
        st.requests
            .iter()
            .any(|r| r.path.ends_with("/elements") && r.body["type"] == "insert_before"),
        "collapsible tool timeline must be inserted on demand"
    );
    assert!(
        st.requests
            .iter()
            .any(|r| r.path.ends_with("/elements/tools_md/content")
                && r.body["content"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(":DONE: `read_file`")),
        "tool timeline must mark read_file with Feishu :DONE: emoticon"
    );
    assert!(st.requests.iter().any(|r| {
        r.path.ends_with("/elements/md_body/content")
            && r.body["content"]
                .as_str()
                .unwrap_or_default()
                .contains("Summary: Feilian M4 live test")
    }));
}

async fn send_single_frame(
    mock: &MockHarness,
    seq_id: u64,
    frame_type: &str,
    msg_id: &str,
    payload: Vec<u8>,
) {
    mock.ws_out_tx
        .send(data_frame(
            seq_id,
            &[
                ("type", frame_type),
                ("message_id", msg_id),
                ("sum", "1"),
                ("seq", "0"),
            ],
            payload,
        ))
        .expect("send frame");
}

#[tokio::test]
async fn feishu_e2e_destructive_command_requires_authorized_card_tap() {
    if !feilian_exec::sandbox_available() {
        return;
    }
    let dir = TempDir::new("feilian-feishu-e2e-approval");
    let scratch = dir.path().join("scratch_dir");
    std::fs::create_dir_all(&scratch).expect("scratch");
    std::fs::write(scratch.join("file.txt"), "bye").expect("write");

    let mock = MockHarness::start(vec![
        MockLlmReply::ImmediateSse(sse_tool_call_reply(
            "exec_command",
            &json!({ "command": "rm -rf scratch_dir" }),
        )),
        MockLlmReply::ImmediateSse(sse_text_reply("Cleaned scratch_dir safely")),
    ])
    .await;

    let (shutdown, gw_task, im_task) = boot_stack(dir.path(), &mock, vec!["ou_alice"]).await;
    let payload = dm_message_envelope("evt_rm_1", "om_user_rm", "ou_alice", "Delete scratch_dir");
    send_single_frame(&mock, 10, "event", "fm10", payload).await;
    let _ = mock.recv_data_ack().await;

    mock.wait_for(|st| st.approval_card_sent.is_some()).await;
    let allow_value = extract_allow_button_value(&mock);
    assert_eq!(allow_value["feilian_action"], "approval");
    assert_eq!(allow_value["approved"], true);

    // Unauthorized stranger clicking Allow gets an error toast; scratch_dir remains intact.
    let unauth = card_click_envelope(
        "evt_unauth_click",
        "om_apr_1",
        "oc_dm_1",
        "ou_mallory",
        allow_value.clone(),
    );
    send_single_frame(&mock, 11, "card", "fc1", unauth).await;
    let decoded1 = decode_card_ack(&mock.recv_data_ack().await);
    assert_eq!(decoded1["toast"]["type"], "error");
    assert!(decoded1.get("card").is_none());
    assert!(scratch.exists(), "stranger must never approve command");

    // Authorized operator clicking Allow settles green card synchronously and executes tool.
    let auth = card_click_envelope(
        "evt_auth_click",
        "om_apr_1",
        "oc_dm_1",
        "ou_alice",
        allow_value,
    );
    send_single_frame(&mock, 12, "card", "fc2", auth).await;
    let decoded2 = decode_card_ack(&mock.recv_data_ack().await);
    assert_eq!(decoded2["toast"]["type"], "success");
    assert_eq!(decoded2["card"]["data"]["header"]["template"], "green");

    mock.wait_for(|st| {
        st.requests
            .iter()
            .any(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
    })
    .await;
    assert!(!scratch.exists(), "authorized card tap should execute rm");

    let _ = shutdown.send(true);
    let _ = im_task.await;
    let _ = gw_task.await;
}

#[tokio::test]
async fn feishu_e2e_pairing_group_mention_and_stop_button_interrupt() {
    let dir = TempDir::new("feilian-feishu-e2e-pairing");
    let release_llm = Arc::new(Notify::new());
    let first_sse_chunk = format!(
        "data: {}\n\n",
        json!({ "choices": [{ "delta": { "content": "working..." }, "finish_reason": null }] })
    );
    let mock = MockHarness::start(vec![MockLlmReply::BlockingSse {
        initial_chunk: first_sse_chunk,
        wait_notify: Arc::clone(&release_llm),
    }])
    .await;

    let (shutdown, gw_task, im_task) = boot_stack(dir.path(), &mock, vec![]).await;

    // 1. Unpaired DM triggers pairing prompt; operator approves code.
    send_single_frame(
        &mock,
        20,
        "event",
        "fp1",
        dm_message_envelope("evt_pair_dm", "om_p1", "ou_bob", "hello"),
    )
    .await;
    let _ = mock.recv_data_ack().await;
    mock.wait_for(|st| !st.text_messages.is_empty()).await;
    let code = extract_pairing_code(&mock);
    PairingStore::for_home(dir.path())
        .approve_code("feishu", &code)
        .expect("approve");

    // 2. Group message WITHOUT @bot mention is ignored; @bot message streams & supports [Stop].
    send_single_frame(
        &mock,
        21,
        "event",
        "fg1",
        group_message_envelope("evt_grp_nomention", "om_grp_1", "ou_bob", "chatter", false),
    )
    .await;
    let _ = mock.recv_data_ack().await;

    send_single_frame(
        &mock,
        22,
        "event",
        "fg2",
        group_message_envelope(
            "evt_grp_mention",
            "om_grp_2",
            "ou_bob",
            "@_user_1 start task",
            true,
        ),
    )
    .await;
    let _ = mock.recv_data_ack().await;

    mock.wait_for(|st| {
        st.requests
            .iter()
            .any(|r| r.path == "/open-apis/cardkit/v1/cards")
    })
    .await;
    let stop_value = extract_stop_button_value(&mock);
    assert_eq!(stop_value["feilian_action"], "stop_turn");

    let stop_click = card_click_envelope(
        "evt_stop_click",
        "om_out_card",
        "oc_grp_1",
        "ou_bob",
        stop_value,
    );
    send_single_frame(&mock, 23, "card", "fs1", stop_click).await;
    let decoded_stop = decode_card_ack(&mock.recv_data_ack().await);
    assert_eq!(decoded_stop["toast"]["type"], "info");
    {
        let st = mock.state.lock().expect("state");
        assert_eq!(
            st.reactions_added,
            vec!["Typing"],
            "Typing reaction must be attached before the turn completes"
        );
        assert!(st.reactions_deleted.is_empty());
    }

    release_llm.notify_waiters();
    mock.wait_for(|st| {
        st.requests
            .iter()
            .any(|r| r.method == "PATCH" && r.path.ends_with("/settings"))
    })
    .await;
    assert_eq!(mock.state.lock().expect("state").reactions_deleted.len(), 1);

    let _ = shutdown.send(true);
    let _ = im_task.await;
    let _ = gw_task.await;
}

fn extract_pairing_code(mock: &MockHarness) -> String {
    let pairing_reply = mock.state.lock().expect("state").text_messages[0].clone();
    pairing_reply
        .split("feilian im approve feishu ")
        .nth(1)
        .and_then(|s| s.split('`').next())
        .expect("code")
        .trim()
        .to_owned()
}

fn extract_allow_button_value(mock: &MockHarness) -> Value {
    let card_json_str = mock
        .state
        .lock()
        .expect("state")
        .approval_card_sent
        .clone()
        .expect("approval card");
    let card_val: Value = serde_json::from_str(&card_json_str).expect("card json");
    card_val
        .pointer("/body/elements/1/columns/0/elements/0/behaviors/0/value")
        .cloned()
        .expect("allow button value")
}

fn extract_stop_button_value(mock: &MockHarness) -> Value {
    let st = mock.state.lock().expect("state");
    let create_req = st
        .requests
        .iter()
        .find(|r| r.path == "/open-apis/cardkit/v1/cards")
        .expect("create");
    let card: Value =
        serde_json::from_str(create_req.body["data"].as_str().expect("data")).expect("card");
    card.pointer("/body/elements/2/columns/0/elements/0/behaviors/0/value")
        .cloned()
        .expect("stop value")
}
