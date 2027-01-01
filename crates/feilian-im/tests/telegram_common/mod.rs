//! Shared mock Telegram Bot API + ChatCompletions SSE harness for E2E tests.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};

use feilian_config::{ApprovalMode, HooksSection, ResolvedTelegramConfig, WireKind};
use feilian_gateway::{Gateway, ModelConfig};
use feilian_im::adapter::{AdapterMap, PlatformId};
use feilian_im::router::ImRouter;
use feilian_im::telegram::TelegramAdapter;
use feilian_store::Store;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot, watch};

static NEXT_TMP_ID: AtomicU32 = AtomicU32::new(1);

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(_tag: &str) -> Self {
        let id = NEXT_TMP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = PathBuf::from(format!("/tmp/fltg-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
pub enum MockLlmReply {
    ImmediateSse(String),
    DelayedUntilNotified {
        release: watch::Receiver<bool>,
        sse: String,
    },
    Error400,
}

#[derive(Default)]
pub struct MockTgState {
    pub call_count: usize,
    pub update_queue: VecDeque<Value>,
    pub get_updates_offsets: Vec<Option<i64>>,
    pub llm_queue: VecDeque<MockLlmReply>,
    pub llm_prompts: Vec<String>,
    pub reactions: Vec<(i64, Value)>,
    pub chat_actions: Vec<(i64, String)>,
    pub sent_messages: Vec<Value>,
    pub edited_messages: Vec<Value>,
    pub callback_answers: Vec<Value>,
    pub staged_file_bytes: Vec<u8>,
}

pub struct MockTgHarness {
    pub base_url: String,
    pub state: Arc<Mutex<MockTgState>>,
    state_notify: Arc<Notify>,
    update_notify: Arc<Notify>,
    _shutdown: watch::Sender<bool>,
}

impl MockTgHarness {
    pub async fn start(llm_replies: Vec<MockLlmReply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let base_url = format!("http://{addr}");

        let state = Arc::new(Mutex::new(MockTgState {
            llm_queue: llm_replies.into(),
            staged_file_bytes: b"PNGMOCKDATA".to_vec(),
            ..MockTgState::default()
        }));
        let state_notify = Arc::new(Notify::new());
        let update_notify = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        spawn_http_loop(
            listener,
            Arc::clone(&state),
            Arc::clone(&state_notify),
            Arc::clone(&update_notify),
            shutdown_rx,
        );

        Self {
            base_url,
            state,
            state_notify,
            update_notify,
            _shutdown: shutdown_tx,
        }
    }

    pub fn push_update(&self, update: Value) {
        self.state
            .lock()
            .expect("state")
            .update_queue
            .push_back(update);
        self.update_notify.notify_waiters();
    }

    pub async fn wait_for<F>(&self, pred: F)
    where
        F: Fn(&MockTgState) -> bool,
    {
        loop {
            let notified = self.state_notify.notified();
            {
                let guard = self.state.lock().expect("state");
                if pred(&guard) {
                    return;
                }
            }
            notified.await;
        }
    }
}

fn spawn_http_loop(
    listener: TcpListener,
    state: Arc<Mutex<MockTgState>>,
    state_notify: Arc<Notify>,
    update_notify: Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        loop {
            if *shutdown.borrow() {
                break;
            }
            let accepted = tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                    continue;
                }
                res = listener.accept() => res,
            };
            let Ok((stream, _)) = accepted else {
                break;
            };
            let st = Arc::clone(&state);
            let sn = Arc::clone(&state_notify);
            let un = Arc::clone(&update_notify);
            let mut rx = shutdown.clone();
            tokio::spawn(async move {
                let _ = handle_conn(stream, st, sn, un, &mut rx).await;
            });
        }
    });
}

async fn handle_conn(
    stream: TcpStream,
    state: Arc<Mutex<MockTgState>>,
    state_notify: Arc<Notify>,
    update_notify: Arc<Notify>,
    shutdown: &mut watch::Receiver<bool>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).await? == 0 {
        return Ok(());
    }
    let path = req_line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
        .to_owned();

    let mut content_len = 0_usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_len = v.trim().parse::<usize>().unwrap_or(0);
        }
    }

    let mut body_bytes = vec![0_u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body_bytes).await?;
    }
    let body_val: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    let mut stream = reader.into_inner();

    if path == "/llm/chat/completions" {
        return respond_llm(&mut stream, &state, &body_val).await;
    }

    if path.starts_with("/file/bot") {
        let raw = state.lock().expect("state").staged_file_bytes.clone();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            raw.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&raw).await?;
        return stream.flush().await;
    }

    let method = path.rsplit('/').next().unwrap_or_default().to_owned();
    if method == "getUpdates" {
        return respond_get_updates(
            &mut stream,
            &state,
            &state_notify,
            &update_notify,
            &body_val,
            shutdown,
        )
        .await;
    }

    let reply = handle_bot_api(&state, &method, &body_val);
    state_notify.notify_waiters();
    write_json_resp(&mut stream, &reply).await
}

async fn respond_llm(
    stream: &mut TcpStream,
    state: &Arc<Mutex<MockTgState>>,
    body_val: &Value,
) -> std::io::Result<()> {
    let next = {
        let mut st = state.lock().expect("state");
        st.llm_prompts.push(body_val.to_string());
        st.llm_queue
            .pop_front()
            .unwrap_or_else(|| MockLlmReply::ImmediateSse(sse_text_reply("ok")))
    };
    match next {
        MockLlmReply::ImmediateSse(sse) => write_sse(stream, &sse).await,
        MockLlmReply::DelayedUntilNotified { mut release, sse } => {
            loop {
                if *release.borrow_and_update() {
                    break;
                }
                if release.changed().await.is_err() {
                    break;
                }
            }
            write_sse(stream, &sse).await
        }
        MockLlmReply::Error400 => {
            let msg = r#"{"error":{"message":"upstream failed"}}"#;
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
                msg.len()
            );
            stream.write_all(resp.as_bytes()).await?;
            stream.flush().await
        }
    }
}

async fn write_sse(stream: &mut TcpStream, sse: &str) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
        sse.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

async fn respond_get_updates(
    stream: &mut TcpStream,
    state: &Arc<Mutex<MockTgState>>,
    state_notify: &Arc<Notify>,
    update_notify: &Arc<Notify>,
    body_val: &Value,
    shutdown: &mut watch::Receiver<bool>,
) -> std::io::Result<()> {
    {
        let mut st = state.lock().expect("state");
        let off = body_val.get("offset").and_then(Value::as_i64);
        st.get_updates_offsets.push(off);
    }
    state_notify.notify_waiters();

    loop {
        if *shutdown.borrow() {
            return write_json_resp(stream, &json!({ "ok": true, "result": [] })).await;
        }
        let mut eof_buf = [0_u8; 1];
        if matches!(stream.try_read(&mut eof_buf), Ok(0)) {
            return Ok(());
        }
        let notified = update_notify.notified();
        let maybe_batch: Option<Vec<Value>> = {
            let mut st = state.lock().expect("state");
            if !st.update_queue.is_empty() {
                Some(st.update_queue.drain(..).collect())
            } else {
                None
            }
        };
        if let Some(batch) = maybe_batch {
            return write_json_resp(stream, &json!({ "ok": true, "result": batch })).await;
        }
        tokio::select! {
            biased;
            res = stream.read(&mut eof_buf) => {
                if matches!(res, Ok(0) | Err(_)) {
                    return Ok(());
                }
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return write_json_resp(stream, &json!({ "ok": true, "result": [] })).await;
                }
            }
            _ = notified => {}
        }
    }
}

fn handle_bot_api(state: &Arc<Mutex<MockTgState>>, method: &str, body: &Value) -> Value {
    let mut st = state.lock().expect("state");
    st.call_count += 1;
    match method {
        "getMe" => json!({
            "ok": true,
            "result": { "id": 998877, "is_bot": true, "first_name": "FeilianBot", "username": "TestBot" }
        }),
        "setMessageReaction" => {
            let mid = body
                .get("message_id")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            let reaction = body.get("reaction").cloned().unwrap_or(Value::Null);
            st.reactions.push((mid, reaction));
            json!({ "ok": true, "result": true })
        }
        "sendChatAction" => {
            let cid = body
                .get("chat_id")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            let act = body
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            st.chat_actions.push((cid, act));
            json!({ "ok": true, "result": true })
        }
        "sendMessage" => {
            let mid = 1000 + i64::try_from(st.call_count).unwrap_or(0);
            let mut stored = body.clone();
            stored["assigned_message_id"] = json!(mid);
            st.sent_messages.push(stored);
            json!({ "ok": true, "result": { "message_id": mid, "chat": { "id": body["chat_id"] } } })
        }
        "editMessageText" => {
            st.edited_messages.push(body.clone());
            json!({ "ok": true, "result": true })
        }
        "answerCallbackQuery" => {
            st.callback_answers.push(body.clone());
            json!({ "ok": true, "result": true })
        }
        "getFile" => json!({
            "ok": true,
            "result": { "file_id": body["file_id"], "file_size": 11, "file_path": "photos/file_1.jpg" }
        }),
        _ => json!({ "ok": true, "result": {} }),
    }
}

async fn write_json_resp(stream: &mut TcpStream, body: &Value) -> std::io::Result<()> {
    let s = body.to_string();
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{s}",
        s.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

pub fn sse_text_reply(text: &str) -> String {
    let chunk = json!({
        "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 6 }
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

pub fn sse_tool_call_reply(name: &str, args: &Value) -> String {
    let chunk = json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": name, "arguments": args.to_string() }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 8 }
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn test_model(base_url: &str, home: &Path) -> ModelConfig {
    ModelConfig {
        provider: "deepseek".to_owned(),
        wire: WireKind::ChatCompletions,
        base_url: format!("{base_url}/llm"),
        api_key: "test-key".to_owned(),
        model: "deepseek-flash".to_owned(),
        context_window: 128_000,
        approval_mode: ApprovalMode::Default,
        allow_rules: Vec::new(),
        deny_rules: Vec::new(),
        approval_timeout_secs: 60,
        auto_review: false,
        review_model: "deepseek-flash".to_owned(),
        compact_trigger_messages: 40,
        compact_trigger_percent: 50,
        microcompact_keep_recent: 6,
        max_steps: 10,
        search_endpoint: None,
        search_api_key: None,
        home: Some(home.to_path_buf()),
        memory_budgets: feilian_memory::MemoryBudgets::default(),
        hooks: HooksSection::default(),
        gemini: feilian_config::GeminiSection::default(),
    }
}

fn test_tg_cfg(home: &Path, base_url: &str, allowed_users: Vec<&str>) -> ResolvedTelegramConfig {
    ResolvedTelegramConfig {
        home: home.to_path_buf(),
        bot_token: "12345:MOCK_SECRET".to_owned(),
        api_base: base_url.to_owned(),
        media_staging_dir: home.join("im-staging"),
        default_cwd: None,
        mention_only_in_groups: true,
        group_sessions_per_user: true,
        interactive_keyboards: true,
        approval_mode: ApprovalMode::Default,
        approval_timeout_secs: 60,
        allowed_users: allowed_users.into_iter().map(ToOwned::to_owned).collect(),
        allowed_chats: Vec::new(),
        allowed_topics: Vec::new(),
        allow_all_users: false,
        streaming: true,
        throttle_ms: 0,
        typing_indicator: true,
        reaction_on_receive: true,
        processing_reaction: "👀".to_owned(),
        language: "zh".to_owned(),
    }
}

pub async fn boot_tg_stack(
    dir: &Path,
    mock: &MockTgHarness,
    allowed_users: Vec<&str>,
) -> (
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let db_path = dir.join("state.db");
    let sock_path = dir.join("feilian.sock");
    let store = Arc::new(Store::open(&db_path).expect("open store"));
    let gateway = Arc::new(Gateway::new(store, test_model(&mock.base_url, dir), dir));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = oneshot::channel();

    let gw_task = tokio::spawn({
        let gw = Arc::clone(&gateway);
        let sock = sock_path.clone();
        let rx = shutdown_rx.clone();
        async move {
            gw.serve_with_ready(&sock, Some(ready_tx), rx)
                .await
                .expect("serve");
        }
    });
    ready_rx.await.expect("gw ready");

    let cfg = test_tg_cfg(dir, &mock.base_url, allowed_users);
    let mut adapters = AdapterMap::new();
    adapters.insert(
        PlatformId::Telegram,
        Arc::new(TelegramAdapter::new(cfg, sock_path.clone())),
    );
    let router = ImRouter::new(dir.to_path_buf(), sock_path, dir.to_path_buf(), adapters);
    let im_task = tokio::spawn({
        let rx = shutdown_rx;
        async move {
            router.run(rx).await.expect("im run");
        }
    });
    mock.wait_for(|st| !st.get_updates_offsets.is_empty()).await;
    (shutdown_tx, gw_task, im_task)
}

pub fn dm_update(update_id: i64, msg_id: i64, user_id: i64, text: &str) -> Value {
    json!({
        "update_id": update_id,
        "message": {
            "message_id": msg_id,
            "from": { "id": user_id, "is_bot": false, "first_name": "Alice", "username": "alice" },
            "chat": { "id": user_id, "type": "private" },
            "date": 1700000000,
            "text": text
        }
    })
}

pub fn callback_update(
    update_id: i64,
    query_id: &str,
    user_id: i64,
    first_name: &str,
    chat_id: i64,
    msg_id: i64,
    data: &str,
) -> Value {
    json!({
        "update_id": update_id,
        "callback_query": {
            "id": query_id,
            "from": { "id": user_id, "is_bot": false, "first_name": first_name },
            "message": {
                "message_id": msg_id,
                "chat": { "id": chat_id, "type": "private" }
            },
            "data": data
        }
    })
}
