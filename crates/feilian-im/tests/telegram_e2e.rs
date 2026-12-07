//! End-to-end integration tests for the Telegram IM gateway (`feilian-im`).

// `clippy.toml`'s allow-expect-in-tests only covers `#[cfg(test)]` modules.
#![allow(clippy::expect_used)]

mod telegram_common;

use feilian_im::pairing::PairingStore;
use feilian_store::Store;
use serde_json::{Value, json};
use telegram_common::{
    MockLlmReply, MockTgHarness, TempDir, boot_tg_stack, callback_update, dm_update,
    sse_text_reply, sse_tool_call_reply,
};
use tokio::sync::watch;

#[tokio::test]
async fn telegram_e2e_immediate_eye_reaction_typing_streaming_and_cursor_restart() {
    let dir = TempDir::new("tg-e2e-1");
    std::fs::write(dir.path().join("notes.txt"), "M5 Telegram Live").expect("write");
    let (release_tx, release_rx) = watch::channel(false);
    let mock = MockTgHarness::start(vec![
        MockLlmReply::DelayedUntilNotified {
            release: release_rx,
            sse: sse_tool_call_reply("read_file", &json!({ "file_path": "notes.txt" })),
        },
        MockLlmReply::ImmediateSse(sse_text_reply("Summary: M5 Telegram Live")),
        MockLlmReply::ImmediateSse(sse_text_reply("Turn two after reboot")),
    ])
    .await;

    let (shutdown, gw_task, im_task) = boot_tg_stack(dir.path(), &mock, vec!["10001"]).await;
    mock.push_update(dm_update(500, 10, 10001, "Read notes.txt"));

    // Verify `👀` reaction AND `typing` chat action arrive IMMEDIATELY before LLM replies.
    mock.wait_for(|st| !st.reactions.is_empty() && !st.chat_actions.is_empty())
        .await;
    {
        let st = mock.state.lock().expect("state");
        assert_eq!(st.reactions[0].0, 10);
        assert_eq!(st.reactions[0].1[0]["emoji"], "👀");
        assert_eq!(st.chat_actions[0], (10001, "typing".to_owned()));
        assert!(st.sent_messages.is_empty(), "LLM has not replied yet");
    }

    let _ = release_tx.send(true);
    mock.wait_for(|st| {
        st.edited_messages.iter().any(|m| {
            m["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Summary: M5 Telegram Live")
        }) && st
            .reactions
            .iter()
            .any(|(mid, val)| *mid == 10 && val == &json!([]))
    })
    .await;

    let _ = shutdown.send(true);
    let _ = im_task.await;
    let _ = gw_task.await;

    let store_before = Store::open(dir.path().join("state.db")).expect("store");
    let cursor = store_before
        .get_im_cursor("telegram", "998877")
        .expect("cursor");
    assert_eq!(cursor.as_deref(), Some("501"));
    let binding_before = store_before
        .get_im_binding("telegram", "998877", "10001", "")
        .expect("binding")
        .expect("present");
    drop(store_before);

    // Reboot against same SQLite file: getUpdates must resume from offset=501 and same session.
    let offsets_before = mock.state.lock().expect("state").get_updates_offsets.len();
    let (shutdown2, gw2, im2) = boot_tg_stack(dir.path(), &mock, vec!["10001"]).await;
    mock.wait_for(|st| st.get_updates_offsets[offsets_before..].contains(&Some(501)))
        .await;
    mock.push_update(dm_update(501, 11, 10001, "Follow up"));
    mock.wait_for(|st| {
        st.edited_messages.iter().any(|m| {
            m["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Turn two after reboot")
        })
    })
    .await;

    let _ = shutdown2.send(true);
    let _ = im2.await;
    let _ = gw2.await;

    let binding_after = Store::open(dir.path().join("state.db"))
        .expect("store")
        .get_im_binding("telegram", "998877", "10001", "")
        .expect("binding")
        .expect("present");
    assert_eq!(binding_before.session_id, binding_after.session_id);
}

#[tokio::test]
async fn telegram_e2e_destructive_approval_inline_keyboard_and_error_reaction() {
    if !feilian_exec::sandbox_available() {
        return;
    }
    let dir = TempDir::new("tg-e2e-approval");
    let scratch = dir.path().join("scratch_dir");
    std::fs::create_dir_all(&scratch).expect("scratch");
    std::fs::write(scratch.join("f.txt"), "bye").expect("write");

    let mock = MockTgHarness::start(vec![
        MockLlmReply::ImmediateSse(sse_tool_call_reply(
            "exec_command",
            &json!({ "command": "rm -rf scratch_dir" }),
        )),
        MockLlmReply::ImmediateSse(sse_text_reply("Cleaned safely")),
        MockLlmReply::Error400,
    ])
    .await;

    let (shutdown, gw_task, im_task) = boot_tg_stack(dir.path(), &mock, vec!["10001"]).await;
    mock.push_update(dm_update(1, 20, 10001, "Delete scratch_dir"));

    mock.wait_for(|st| find_approval_msg(&st.sent_messages).is_some())
        .await;
    let (apr_msg_id, allow_cb) = {
        let st = mock.state.lock().expect("state");
        find_approval_msg(&st.sent_messages).expect("approval msg")
    };
    assert!(allow_cb.starts_with("ea:"));
    assert!(allow_cb.len() <= 64);

    // Stranger click must be denied without touching scratch_dir.
    mock.push_update(callback_update(
        2,
        "cq_unauth",
        20002,
        "Mallory",
        10001,
        apr_msg_id,
        &allow_cb,
    ));
    mock.wait_for(|st| {
        st.callback_answers
            .iter()
            .any(|a| a["callback_query_id"] == "cq_unauth")
    })
    .await;
    assert_eq!(
        mock.state.lock().expect("state").callback_answers[0]["show_alert"],
        true
    );
    assert!(scratch.exists());

    // Authorized operator click executes command and removes buttons.
    mock.push_update(callback_update(
        3, "cq_auth", 10001, "Alice", 10001, apr_msg_id, &allow_cb,
    ));
    mock.wait_for(|st| {
        st.edited_messages.iter().any(|m| {
            m["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Cleaned safely")
        })
    })
    .await;
    assert!(!scratch.exists());
    assert!(
        mock.state
            .lock()
            .expect("state")
            .edited_messages
            .iter()
            .any(|m| {
                m["message_id"] == apr_msg_id
                    && m["reply_markup"]["inline_keyboard"] == json!([])
                    && m["text"].as_str().unwrap_or_default().contains("已允许")
            })
    );

    // Error turn swaps `👀` reaction to `😱`.
    mock.push_update(dm_update(4, 21, 10001, "Trigger error"));
    mock.wait_for(|st| {
        st.reactions
            .iter()
            .any(|(mid, val)| *mid == 21 && val[0]["emoji"] == "😱")
    })
    .await;

    let _ = shutdown.send(true);
    let _ = im_task.await;
    let _ = gw_task.await;
}

#[tokio::test]
async fn telegram_e2e_pairing_group_mention_topic_isolation_and_media_staging() {
    let dir = TempDir::new("tg-e2e-topics");
    let mock = MockTgHarness::start(vec![
        MockLlmReply::ImmediateSse(sse_text_reply("Topic 77 reply")),
        MockLlmReply::ImmediateSse(sse_text_reply("Topic 88 reply")),
    ])
    .await;

    let (shutdown, gw_task, im_task) = boot_tg_stack(dir.path(), &mock, vec![]).await;

    // 1. Unpaired DM triggers pairing prompt; operator approves code.
    mock.push_update(dm_update(10, 300, 30003, "hello"));
    mock.wait_for(|st| {
        st.sent_messages.iter().any(|m| {
            m["text"]
                .as_str()
                .unwrap_or_default()
                .contains("feilian im approve telegram")
        })
    })
    .await;
    let code = extract_tg_pairing_code(&mock);
    PairingStore::for_home(dir.path())
        .approve_code("telegram", &code)
        .expect("approve");

    // 2. Unmentioned chatter in group is dropped; Topic 77 + photo & Topic 88 stay isolated.
    mock.push_update(topic_msg_update(11, 301, 77, "random group chatter", false));
    mock.push_update(json!({
        "update_id": 12,
        "message": {
            "message_id": 302,
            "from": { "id": 30003, "is_bot": false, "first_name": "Bob" },
            "chat": { "id": -100999, "type": "supergroup", "is_forum": true },
            "message_thread_id": 77,
            "is_topic_message": true,
            "caption": "@TestBot inspect photo",
            "caption_entities": [{ "type": "mention", "offset": 0, "length": 8 }],
            "photo": [{ "file_id": "ph_1", "file_size": 11, "width": 100, "height": 100 }]
        }
    }));
    mock.wait_for(|st| {
        st.edited_messages.iter().any(|m| {
            m["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Topic 77 reply")
        })
    })
    .await;

    mock.push_update(topic_msg_update(13, 303, 88, "@TestBot topic 88", true));
    mock.wait_for(|st| {
        st.edited_messages.iter().any(|m| {
            m["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Topic 88 reply")
        })
    })
    .await;

    assert!(
        dir.path()
            .join("im-staging/-100999/302_photo.jpg")
            .is_file()
    );
    {
        let st = mock.state.lock().expect("state");
        assert!(!st.reactions.iter().any(|(mid, _)| *mid == 301));
        assert!(st.llm_prompts[0].contains("[Attached photo:"));
        assert!(
            st.sent_messages
                .iter()
                .any(|m| m["message_thread_id"] == 77)
        );
        assert!(
            st.sent_messages
                .iter()
                .any(|m| m["message_thread_id"] == 88)
        );
    }

    let _ = shutdown.send(true);
    let _ = im_task.await;
    let _ = gw_task.await;

    let store = Store::open(dir.path().join("state.db")).expect("store");
    let b77 = store
        .get_im_binding("telegram", "998877", "-100999", "77")
        .expect("b77")
        .expect("present");
    let b88 = store
        .get_im_binding("telegram", "998877", "-100999", "88")
        .expect("b88")
        .expect("present");
    assert_ne!(b77.session_id, b88.session_id);
}

fn topic_msg_update(
    update_id: i64,
    msg_id: i64,
    thread_id: i64,
    text: &str,
    mention_bot: bool,
) -> Value {
    let entities = if mention_bot {
        json!([{ "type": "mention", "offset": 0, "length": 8 }])
    } else {
        json!([])
    };
    json!({
        "update_id": update_id,
        "message": {
            "message_id": msg_id,
            "from": { "id": 30003, "is_bot": false, "first_name": "Bob" },
            "chat": { "id": -100999, "type": "supergroup", "is_forum": true },
            "message_thread_id": thread_id,
            "is_topic_message": true,
            "text": text,
            "entities": entities
        }
    })
}

fn find_approval_msg(msgs: &[Value]) -> Option<(i64, String)> {
    msgs.iter().find_map(|m| {
        let cb = m
            .pointer("/reply_markup/inline_keyboard/0/0/callback_data")?
            .as_str()?;
        if cb.starts_with("ea:") {
            let id = m["assigned_message_id"].as_i64()?;
            Some((id, cb.to_owned()))
        } else {
            None
        }
    })
}

fn extract_tg_pairing_code(mock: &MockTgHarness) -> String {
    let st = mock.state.lock().expect("state");
    let msg = st
        .sent_messages
        .iter()
        .find(|m| {
            m["text"]
                .as_str()
                .unwrap_or_default()
                .contains("feilian im approve telegram")
        })
        .expect("pairing msg");
    let text = msg["text"].as_str().expect("text");
    text.split("feilian im approve telegram ")
        .nth(1)
        .and_then(|s| s.split(['<', '`', '\n']).next())
        .expect("code")
        .trim()
        .to_owned()
}
