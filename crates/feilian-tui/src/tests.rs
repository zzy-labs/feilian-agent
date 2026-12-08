use super::*;

#[test]
fn stored_messages_rebuild_a_transcript() {
    let messages = vec![
        StoredMessage {
            seq: 1,
            role: "user".to_owned(),
            content: r#"{"role":"user","content":"hello"}"#.to_owned(),
        },
        StoredMessage {
            seq: 2,
            role: "assistant".to_owned(),
            content: r#"{"role":"assistant","content":"hi there"}"#.to_owned(),
        },
        StoredMessage {
            seq: 3,
            role: "tool".to_owned(),
            content: r#"{"role":"tool","tool_call_id":"x","content":"exit_code: 0"}"#.to_owned(),
        },
    ];

    let entries = entries_from_messages(&messages);
    assert_eq!(entries[0], Entry::User("hello".to_owned()));
    assert_eq!(entries[1], Entry::Assistant("hi there".to_owned()));
    assert!(matches!(entries[2], Entry::Status(ref text) if text.contains("exit_code")));
}

#[test]
fn assistant_messages_without_text_are_skipped() {
    let messages = vec![StoredMessage {
        seq: 1,
        role: "assistant".to_owned(),
        content:
            r#"{"role":"assistant","tool_calls":[{"id":"a","name":"exec_command","arguments":"{}"}]}"#
                .to_owned(),
    }];
    assert!(entries_from_messages(&messages).is_empty());
}

#[test]
fn streaming_text_moves_into_the_transcript_when_finished() {
    let mut state = AppState::default();
    state.push_user("hi");
    state.push_delta("wor");
    state.push_delta("ld");
    assert_eq!(state.streaming, "world");

    state.finish_streaming();
    assert!(state.streaming.is_empty());
    assert_eq!(state.entries[1], Entry::Assistant("world".to_owned()));
}

#[test]
fn blank_submission_is_ignored() {
    let mut state = AppState {
        input: "   ".to_owned(),
        ..AppState::default()
    };
    assert_eq!(state.take_submission(), None);
    assert_eq!(state.entries.len(), 0);
}

#[test]
fn submission_is_trimmed_and_clears_the_input() {
    let mut state = AppState {
        input: "  run ls  ".to_owned(),
        ..AppState::default()
    };
    assert_eq!(state.take_submission(), Some("run ls".to_owned()));
    assert!(state.input.is_empty());
}

#[test]
fn errors_finish_any_partially_streamed_text() {
    let mut state = AppState::default();
    state.push_delta("partial");
    state.push_error("boom");

    assert!(state.streaming.is_empty());
    assert_eq!(state.entries[0], Entry::Assistant("partial".to_owned()));
    assert_eq!(state.entries[1], Entry::Error("boom".to_owned()));
}

#[test]
fn phase_four_events_update_status_tokens_and_phase() {
    let mut state = AppState {
        session_id: "1234567890".to_owned(),
        ..AppState::default()
    };
    apply_event(
        &mut state,
        ServerEvent::TurnStarted {
            session_id: "1234567890".to_owned(),
        },
    );
    assert_eq!(state.phase, Phase::Running);

    apply_event(
        &mut state,
        ServerEvent::SubagentSpawned {
            session_id: "1234567890".to_owned(),
            child_session_id: "abcdef1234".to_owned(),
            agent_type: "Explore".to_owned(),
            description: "find callers".to_owned(),
        },
    );
    apply_event(
        &mut state,
        ServerEvent::TurnSteered {
            session_id: "1234567890".to_owned(),
            prompt: "check tests".to_owned(),
        },
    );
    apply_event(
        &mut state,
        ServerEvent::TurnCompleted {
            session_id: None,
            text: "done".to_owned(),
            steps: 1,
            tools_run: 1,
            input_tokens: Some(120),
            output_tokens: Some(30),
            cache_read_tokens: Some(80),
        },
    );

    assert_eq!(state.phase, Phase::Idle);
    assert_eq!(state.token_summary, Some((120, 30, 80)));
    assert!(
        state
            .entries
            .iter()
            .any(|e| matches!(e, Entry::Status(s) if s.contains("Explore")))
    );
    assert!(
        state
            .entries
            .iter()
            .any(|e| matches!(e, Entry::Status(s) if s.contains("steered:")))
    );
}
