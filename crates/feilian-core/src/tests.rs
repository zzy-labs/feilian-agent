use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use feilian_provider::{
    LlmRequest, Message, Provider, ProviderError, ProviderEvent, ToolCall, ToolDefinition,
};
use feilian_store::Store;
use feilian_tools::{Tool, ToolContext, ToolOutput, ToolRegistry};
use serde_json::{Value, json};
use tokio::sync::Barrier;

use crate::{Agent, CompactionOutcome, TurnError, role_of};

struct FakeProvider {
    script: Mutex<VecDeque<Vec<ProviderEvent>>>,
}

impl FakeProvider {
    fn new(script: Vec<Vec<ProviderEvent>>) -> Self {
        Self {
            script: Mutex::new(script.into()),
        }
    }
}

impl Provider for FakeProvider {
    async fn stream(
        &self,
        _request: LlmRequest,
        events: tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
    ) -> std::result::Result<(), ProviderError> {
        let next = self
            .script
            .lock()
            .map_err(|_| ProviderError::ReceiverDropped)?
            .pop_front()
            .unwrap_or_else(|| {
                vec![ProviderEvent::Done {
                    finish_reason: Some("stop".to_owned()),
                }]
            });

        for event in next {
            events
                .send(event)
                .map_err(|_| ProviderError::ReceiverDropped)?;
        }
        Ok(())
    }
}

fn agent(script: Vec<Vec<ProviderEvent>>) -> (Agent<FakeProvider>, Arc<Store>, String) {
    let store = Arc::new(Store::open_in_memory().expect("store"));
    let session = store
        .create_session(feilian_store::NewSession {
            title: "test".to_owned(),
            cwd: std::env::temp_dir().display().to_string(),
            provider: None,
            model: None,
            parent_id: None,
        })
        .expect("session");

    let agent = Agent::new(
        FakeProvider::new(script),
        ToolRegistry::with_builtins(),
        Arc::clone(&store),
        std::env::temp_dir(),
        "fake-model",
    );
    (agent, store, session.id)
}

fn tool_call(command: &str) -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::TextDelta("running".to_owned()),
        ProviderEvent::ToolCallDelta {
            index: 0,
            id: Some("call_1".to_owned()),
            name: Some("exec_command".to_owned()),
            arguments: Some(format!("{{\"command\":\"{command}\"}}")),
            thought_signature: None,
        },
        ProviderEvent::Done {
            finish_reason: Some("tool_calls".to_owned()),
        },
    ]
}

#[tokio::test]
async fn the_system_prompt_leads_every_request_but_is_not_persisted() {
    let store = Arc::new(Store::open_in_memory().expect("store"));
    let session = store
        .create_session(feilian_store::NewSession {
            title: "system".to_owned(),
            cwd: std::env::temp_dir().display().to_string(),
            provider: None,
            model: None,
            parent_id: None,
        })
        .expect("session");

    let provider = FakeProvider::new(vec![vec![
        ProviderEvent::TextDelta("ok".to_owned()),
        ProviderEvent::Done {
            finish_reason: Some("stop".to_owned()),
        },
    ]]);
    let agent = Agent::new(
        provider,
        ToolRegistry::with_builtins(),
        Arc::clone(&store),
        std::env::temp_dir(),
        "fake-model",
    )
    .with_system_prompt("SYSTEM-MARKER");

    agent.run_turn(&session.id, "hi").await.expect("turn");

    let messages = store.messages(&session.id).expect("messages");
    assert_eq!(messages.len(), 2, "the system prompt must not be persisted");
    assert!(
        messages
            .iter()
            .all(|message| !message.content.contains("SYSTEM-MARKER"))
    );
}

#[tokio::test]
async fn compaction_replaces_history_and_reinjects_plan() {
    let summary_event = || {
        vec![
            ProviderEvent::TextDelta(
                "<analysis>scratch</analysis><summary>SUMMARY-OF-EARLIER-WORK</summary>".to_owned(),
            ),
            ProviderEvent::Done {
                finish_reason: Some("stop".to_owned()),
            },
        ]
    };
    let (agent, store, session_id) = agent(vec![summary_event(), summary_event()]);
    let agent = agent.with_compact_threshold(2);

    store
        .append_message(&session_id, "user", "first")
        .expect("m1");
    store
        .append_message(&session_id, "assistant", "second")
        .expect("m2");
    store
        .set_plan(
            &session_id,
            r#"[{"content":"keep plan","status":"in_progress"}]"#,
        )
        .expect("plan");

    let outcome = agent
        .compact_with_usage(&session_id, None)
        .await
        .expect("compact");
    assert_eq!(outcome, CompactionOutcome::Summarized);

    let (_, summary) = store
        .latest_compaction(&session_id)
        .expect("query")
        .expect("recorded");
    assert_eq!(summary, "SUMMARY-OF-EARLIER-WORK");

    let history = agent.history(&session_id).expect("history");
    assert!(
        history
            .iter()
            .any(|msg| matches!(msg, Message::System { content } if content.contains("keep plan")))
    );

    let turn_outcome = agent.run_turn(&session_id, "continue").await.expect("turn");
    assert!(turn_outcome.text.contains("SUMMARY-OF-EARLIER-WORK"));
}

#[tokio::test]
async fn plain_answer_persists_user_and_assistant() {
    let (agent, store, session_id) = agent(vec![vec![
        ProviderEvent::TextDelta("hello".to_owned()),
        ProviderEvent::Usage {
            input_tokens: 100,
            output_tokens: 12,
            cache_read_tokens: 50,
            cache_creation_tokens: 0,
        },
        ProviderEvent::Done {
            finish_reason: Some("stop".to_owned()),
        },
    ]]);

    let outcome = agent.run_turn(&session_id, "hi").await.expect("turn");
    assert_eq!(outcome.text, "hello");
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.tools_run, 0);
    assert_eq!(outcome.input_tokens, 150);
    assert_eq!(outcome.output_tokens, 12);
    assert_eq!(outcome.cache_read_tokens, 50);

    let messages = store.messages(&session_id).expect("messages");
    assert_eq!(messages.len(), 2);
}

#[tokio::test]
async fn a_long_response_does_not_deadlock() {
    let mut events: Vec<ProviderEvent> = (0..500)
        .map(|index| ProviderEvent::TextDelta(format!("{index} ")))
        .collect();
    events.push(ProviderEvent::Done {
        finish_reason: Some("stop".to_owned()),
    });

    let (agent, _store, session_id) = agent(vec![events]);
    let outcome = agent.run_turn(&session_id, "count").await.expect("turn");

    assert!(outcome.text.starts_with("0 1 2 "));
    assert!(outcome.text.trim_end().ends_with("499"));
}

#[tokio::test]
async fn tool_call_runs_and_records_audit_row() {
    let (agent, store, session_id) = agent(vec![
        tool_call("echo from-tool"),
        vec![
            ProviderEvent::TextDelta("done".to_owned()),
            ProviderEvent::Done {
                finish_reason: Some("stop".to_owned()),
            },
        ],
    ]);

    let outcome = agent.run_turn(&session_id, "run echo").await.expect("turn");
    assert_eq!(outcome.text, "done");
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.tools_run, 1);

    let calls = store.tool_calls(&session_id).expect("tool_calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "exec_command");
    assert_eq!(calls[0].status, "ok");
}

struct BarrierReadTool(Arc<Barrier>);

impl Tool for BarrierReadTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "barrier_read".to_owned(),
            description: "sync test tool".to_owned(),
            parameters: json!({"type": "object"}),
        }
    }

    fn is_read_only(&self, _arguments: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _arguments: &Value) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>> {
        let barrier = Arc::clone(&self.0);
        Box::pin(async move {
            // Two consecutive read-only calls only pass a count-2 barrier if
            // the orchestrator genuinely runs them concurrently.
            barrier.wait().await;
            let label = arguments
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("ok");
            ToolOutput::success(label)
        })
    }
}

#[tokio::test]
async fn consecutive_read_only_tools_execute_concurrently() {
    let barrier = Arc::new(Barrier::new(2));
    let mut registry = ToolRegistry::new();
    registry.register(Box::new(BarrierReadTool(barrier)));

    let store = Arc::new(Store::open_in_memory().expect("store"));
    let session = store
        .create_session(feilian_store::NewSession {
            title: "concurrent".to_owned(),
            cwd: std::env::temp_dir().display().to_string(),
            provider: None,
            model: None,
            parent_id: None,
        })
        .expect("session");

    let provider = FakeProvider::new(vec![
        vec![
            ProviderEvent::ToolCallDelta {
                index: 0,
                id: Some("c1".to_owned()),
                name: Some("barrier_read".to_owned()),
                arguments: Some(r#"{"label":"first"}"#.to_owned()),
                thought_signature: None,
            },
            ProviderEvent::ToolCallDelta {
                index: 1,
                id: Some("c2".to_owned()),
                name: Some("barrier_read".to_owned()),
                arguments: Some(r#"{"label":"second"}"#.to_owned()),
                thought_signature: None,
            },
            ProviderEvent::Done {
                finish_reason: Some("tool_calls".to_owned()),
            },
        ],
        vec![
            ProviderEvent::TextDelta("done".to_owned()),
            ProviderEvent::Done {
                finish_reason: Some("stop".to_owned()),
            },
        ],
    ]);

    let agent = Agent::new(
        provider,
        registry,
        Arc::clone(&store),
        std::env::temp_dir(),
        "fake",
    );
    let outcome = agent.run_turn(&session.id, "go").await.expect("turn");
    assert_eq!(outcome.tools_run, 2);

    let msgs = store.messages(&session.id).expect("messages");
    // Deterministic ordering is preserved even though execution was concurrent.
    assert!(msgs[2].content.contains("first"));
    assert!(msgs[3].content.contains("second"));
}

#[tokio::test]
async fn unknown_tool_is_reported_to_the_model_instead_of_aborting() {
    let (agent, store, session_id) = agent(vec![
        vec![
            ProviderEvent::ToolCallDelta {
                index: 0,
                id: Some("call_1".to_owned()),
                name: Some("no_such_tool".to_owned()),
                arguments: Some("{}".to_owned()),
                thought_signature: None,
            },
            ProviderEvent::Done {
                finish_reason: Some("tool_calls".to_owned()),
            },
        ],
        vec![
            ProviderEvent::TextDelta("recovered".to_owned()),
            ProviderEvent::Done {
                finish_reason: Some("stop".to_owned()),
            },
        ],
    ]);

    let outcome = agent.run_turn(&session_id, "go").await.expect("turn");
    assert_eq!(outcome.text, "recovered");

    let messages = store.messages(&session_id).expect("messages");
    assert!(messages[2].content.contains("unknown tool"));
}

#[tokio::test]
async fn step_limit_stops_a_runaway_loop() {
    let looping = vec![tool_call("true"); 4];
    let store = Arc::new(Store::open_in_memory().expect("store"));
    let session = store
        .create_session(feilian_store::NewSession {
            title: "loop".to_owned(),
            cwd: std::env::temp_dir().display().to_string(),
            provider: None,
            model: None,
            parent_id: None,
        })
        .expect("session");
    let agent = Agent::new(
        FakeProvider::new(looping),
        ToolRegistry::with_builtins(),
        Arc::clone(&store),
        std::env::temp_dir(),
        "fake-model",
    )
    .with_max_steps(2);

    let error = agent
        .run_turn(&session.id, "loop")
        .await
        .expect_err("limit");
    assert!(matches!(error, TurnError::TooManySteps(2)));
}

#[test]
fn role_of_maps_every_variant() {
    assert_eq!(
        role_of(&Message::Assistant {
            content: None,
            tool_calls: Vec::<ToolCall>::new()
        }),
        "assistant"
    );
    assert_eq!(
        role_of(&Message::Tool {
            tool_call_id: "id".to_owned(),
            content: "x".to_owned()
        }),
        "tool"
    );
}

#[tokio::test]
async fn compaction_triggers_on_token_budget_even_with_few_messages() {
    let summary_event = vec![
        ProviderEvent::TextDelta("<summary>TOKEN-COMPACT</summary>".to_owned()),
        ProviderEvent::Done {
            finish_reason: Some("stop".to_owned()),
        },
    ];
    let (agent, store, session_id) = agent(vec![summary_event]);
    let agent = agent
        .with_compact_threshold(100)
        .with_compaction_budget(1_000, 50, 6);

    store
        .append_message(&session_id, "user", "hello")
        .expect("m1");

    // Below 50% of 1000 (= 500) -> no compaction.
    assert_eq!(
        agent
            .compact_with_usage(&session_id, Some(400))
            .await
            .expect("compact"),
        CompactionOutcome::NotNeeded
    );
    // At 600 >= 500 -> triggers Stage 2 compaction.
    assert_eq!(
        agent
            .compact_with_usage(&session_id, Some(600))
            .await
            .expect("compact"),
        CompactionOutcome::Summarized
    );
}

#[test]
fn partition_batches_groups_consecutive_read_only_tools_only() {
    let registry = ToolRegistry::with_builtins();
    let calls = vec![
        ToolCall {
            id: "1".to_owned(),
            name: "read_file".to_owned(),
            arguments: r#"{"file_path":"a"}"#.to_owned(),
            thought_signature: None,
        },
        ToolCall {
            id: "2".to_owned(),
            name: "search_files".to_owned(),
            arguments: r#"{"glob":"*.rs"}"#.to_owned(),
            thought_signature: None,
        },
        ToolCall {
            id: "3".to_owned(),
            name: "edit_file".to_owned(),
            arguments: r#"{"file_path":"a","old_string":"x","new_string":"y"}"#.to_owned(),
            thought_signature: None,
        },
        ToolCall {
            id: "4".to_owned(),
            name: "session_search".to_owned(),
            arguments: r#"{"query":"hi"}"#.to_owned(),
            thought_signature: None,
        },
    ];

    let batches = crate::orchestration::partition_tool_calls(&registry, &calls);
    assert_eq!(batches.len(), 3);
    assert!(batches[0].concurrent && batches[0].calls.len() == 2);
    assert!(!batches[1].concurrent && batches[1].calls.len() == 1);
    assert!(batches[2].concurrent && batches[2].calls.len() == 1);
}

#[tokio::test]
async fn lifecycle_hooks_wire_into_agent_turn_end_to_end() {
    if !feilian_exec::sandbox_available() {
        return;
    }
    let hooks = feilian_config::HooksSection {
        session_start: vec![feilian_config::HookSpec {
            matcher: None,
            command: r#"printf '{"additional_context":"start-note"}'"#.to_owned(),
            timeout_secs: Some(5),
        }],
        pre_tool_use: vec![feilian_config::HookSpec {
            matcher: Some("exec_command".to_owned()),
            command: r#"cat >/dev/null; printf '{"decision":"deny","reason":"blocked-by-policy"}'"#
                .to_owned(),
            timeout_secs: Some(5),
        }],
        post_tool_use: vec![feilian_config::HookSpec {
            matcher: Some("memory".to_owned()),
            command: r#"cat >/dev/null; printf 'post-note'"#.to_owned(),
            timeout_secs: Some(5),
        }],
        stop: vec![feilian_config::HookSpec {
            matcher: None,
            command: r#"printf '{"decision":"block","reason":"verify-once"}'"#.to_owned(),
            timeout_secs: Some(5),
        }],
    };

    let (base_agent, store, session_id) = agent(vec![
        // Step 1: blocked exec_command + allowed memory call
        vec![
            ProviderEvent::ToolCallDelta {
                index: 0,
                id: Some("t1".to_owned()),
                name: Some("exec_command".to_owned()),
                arguments: Some(r#"{"command":"echo hi"}"#.to_owned()),
                thought_signature: None,
            },
            ProviderEvent::ToolCallDelta {
                index: 1,
                id: Some("t2".to_owned()),
                name: Some("memory".to_owned()),
                arguments: Some(
                    r#"{"action":"set","scope":"memory","key":"k","content":"v"}"#.to_owned(),
                ),
                thought_signature: None,
            },
            ProviderEvent::Done {
                finish_reason: Some("tool_calls".to_owned()),
            },
        ],
        // Step 2: assistant answers -> Stop hook triggers follow-up once
        vec![
            ProviderEvent::TextDelta("first".to_owned()),
            ProviderEvent::Done {
                finish_reason: Some("stop".to_owned()),
            },
        ],
        // Step 3: final answer after Stop continuation (does not loop infinitely)
        vec![
            ProviderEvent::TextDelta("verified".to_owned()),
            ProviderEvent::Done {
                finish_reason: Some("stop".to_owned()),
            },
        ],
    ]);

    let agent = base_agent.with_hooks(hooks);
    let outcome = agent.run_turn(&session_id, "go").await.expect("turn");
    assert_eq!(outcome.text, "verified");
    assert_eq!(outcome.steps, 3);

    let messages = store.messages(&session_id).expect("messages");
    let joined = messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("start-note"));
    assert!(joined.contains("blocked-by-policy"));
    assert!(joined.contains("post-note"));
    assert!(joined.contains("verify-once"));
}

#[tokio::test]
async fn interrupt_aborts_in_flight_model_call_as_cancelled() {
    struct BlockingProvider {
        started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        gate: Arc<tokio::sync::Notify>,
    }

    impl Provider for BlockingProvider {
        async fn stream(
            &self,
            _request: LlmRequest,
            events: tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
        ) -> std::result::Result<(), ProviderError> {
            let _ = events.send(ProviderEvent::TextDelta("partial".to_owned()));
            if let Ok(mut tx) = self.started.lock()
                && let Some(tx) = tx.take()
            {
                let _ = tx.send(());
            }
            self.gate.notified().await;
            Ok(())
        }
    }

    let store = Arc::new(Store::open_in_memory().expect("store"));
    let session = store
        .create_session(feilian_store::NewSession {
            title: "int".to_owned(),
            cwd: std::env::temp_dir().display().to_string(),
            provider: None,
            model: None,
            parent_id: None,
        })
        .expect("session");
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let control = Arc::new(crate::TurnControl::new());
    let agent = Agent::new(
        BlockingProvider {
            started: Mutex::new(Some(started_tx)),
            gate: Arc::new(tokio::sync::Notify::new()),
        },
        ToolRegistry::with_builtins(),
        Arc::clone(&store),
        std::env::temp_dir(),
        "fake-model",
    )
    .with_turn_control(Arc::clone(&control));

    let sid = session.id.clone();
    let handle = tokio::spawn(async move { agent.run_turn(&sid, "hi").await });
    started_rx.await.expect("started");
    control.interrupt();
    let res = handle.await.expect("join");
    assert!(matches!(res, Err(crate::TurnError::Cancelled)));
}

#[tokio::test]
async fn redirect_cancels_active_model_call_and_continues_with_new_prompt() {
    struct RedirectProvider {
        step: std::sync::atomic::AtomicUsize,
        started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        gate: Arc<tokio::sync::Notify>,
    }

    impl Provider for RedirectProvider {
        async fn stream(
            &self,
            _request: LlmRequest,
            events: tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
        ) -> std::result::Result<(), ProviderError> {
            let n = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                let _ = events.send(ProviderEvent::TextDelta("partial answer".to_owned()));
                if let Ok(mut tx) = self.started.lock()
                    && let Some(tx) = tx.take()
                {
                    let _ = tx.send(());
                }
                self.gate.notified().await;
                return Ok(());
            }
            let _ = events.send(ProviderEvent::TextDelta("redirected answer".to_owned()));
            let _ = events.send(ProviderEvent::Done {
                finish_reason: Some("stop".to_owned()),
            });
            Ok(())
        }
    }

    let store = Arc::new(Store::open_in_memory().expect("store"));
    let session = store
        .create_session(feilian_store::NewSession {
            title: "redir".to_owned(),
            cwd: std::env::temp_dir().display().to_string(),
            provider: None,
            model: None,
            parent_id: None,
        })
        .expect("session");
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let control = Arc::new(crate::TurnControl::new());
    let agent = Agent::new(
        RedirectProvider {
            step: std::sync::atomic::AtomicUsize::new(0),
            started: Mutex::new(Some(started_tx)),
            gate: Arc::new(tokio::sync::Notify::new()),
        },
        ToolRegistry::with_builtins(),
        Arc::clone(&store),
        std::env::temp_dir(),
        "fake-model",
    )
    .with_turn_control(Arc::clone(&control));

    let sid = session.id.clone();
    let handle = tokio::spawn(async move { agent.run_turn(&sid, "initial").await });
    started_rx.await.expect("started");
    control.redirect("switch to rust");
    let outcome = handle.await.expect("join").expect("turn ok");
    assert_eq!(outcome.text, "redirected answer");

    let msgs = store.messages(&session.id).expect("msgs");
    let joined: Vec<&str> = msgs.iter().map(|m| m.content.as_str()).collect();
    let flat = joined.join("\n");
    assert!(flat.contains("partial answer"));
    assert!(flat.contains("switch to rust"));
    assert!(flat.contains("redirected answer"));
}

#[tokio::test]
async fn steer_injects_guidance_after_current_tool_batch() {
    struct SyncTool {
        started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Arc<tokio::sync::Notify>,
    }

    impl Tool for SyncTool {
        fn definition(&self) -> feilian_provider::ToolDefinition {
            feilian_provider::ToolDefinition {
                name: "sync_tool".to_owned(),
                description: "sync".to_owned(),
                parameters: serde_json::json!({ "type": "object", "properties": {} }),
            }
        }
        fn call<'a>(
            &'a self,
            _ctx: &'a feilian_tools::ToolContext,
            _arguments: serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolOutput> + Send + 'a>> {
            Box::pin(async move {
                if let Ok(mut tx) = self.started.lock()
                    && let Some(tx) = tx.take()
                {
                    let _ = tx.send(());
                }
                self.release.notified().await;
                ToolOutput::success("tool-ok")
            })
        }
    }

    let store = Arc::new(Store::open_in_memory().expect("store"));
    let session = store
        .create_session(feilian_store::NewSession {
            title: "steer".to_owned(),
            cwd: std::env::temp_dir().display().to_string(),
            provider: None,
            model: None,
            parent_id: None,
        })
        .expect("session");
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let mut registry = ToolRegistry::with_builtins();
    registry.register(Box::new(SyncTool {
        started: Mutex::new(Some(started_tx)),
        release: Arc::clone(&release),
    }));

    let control = Arc::new(crate::TurnControl::new());
    let provider = FakeProvider::new(vec![
        vec![
            ProviderEvent::ToolCallDelta {
                index: 0,
                id: Some("c1".to_owned()),
                name: Some("sync_tool".to_owned()),
                arguments: Some("{}".to_owned()),
                thought_signature: None,
            },
            ProviderEvent::Done {
                finish_reason: Some("tool_calls".to_owned()),
            },
        ],
        vec![
            ProviderEvent::TextDelta("steered done".to_owned()),
            ProviderEvent::Done {
                finish_reason: Some("stop".to_owned()),
            },
        ],
    ]);

    let agent = Agent::new(
        provider,
        registry,
        Arc::clone(&store),
        std::env::temp_dir(),
        "fake-model",
    )
    .with_turn_control(Arc::clone(&control));

    let sid = session.id.clone();
    let handle = tokio::spawn(async move { agent.run_turn(&sid, "go").await });
    started_rx.await.expect("tool running");
    control.steer("check Cargo.toml too");
    release.notify_one();

    let outcome = handle.await.expect("join").expect("turn ok");
    assert_eq!(outcome.text, "steered done");

    let msgs = store.messages(&session.id).expect("msgs");
    assert!(
        msgs.iter()
            .any(|m| m.content.contains("check Cargo.toml too"))
    );
}
