//! Shared HTTP/WebSocket mock server and stack boot harness for Feishu IM tests.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use feilian_config::{ApprovalMode, HooksSection, ResolvedFeishuConfig, WireKind};
use feilian_gateway::{Gateway, ModelConfig};
use feilian_im::adapter::{AdapterMap, PlatformId};
use feilian_im::feishu::FeishuAdapter;
use feilian_im::feishu::proto::{FrameHeader, FrameMethod, WsFrame};
use feilian_im::router::ImRouter;
use feilian_store::Store;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

static NEXT_TMP_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(_tag: &str) -> Self {
        let id = NEXT_TMP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Keep path short enough for macOS UDS `SUN_LEN` (104 bytes).
        let dir = PathBuf::from(format!("/tmp/fl-{}-{id}", std::process::id()));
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
    BlockingSse {
        initial_chunk: String,
        wait_notify: Arc<Notify>,
    },
}

#[derive(Debug, Clone)]
pub struct CapturedRequest {
    pub method: String,
    pub path: String,
    pub body: Value,
}

#[derive(Default)]
pub struct MockState {
    pub requests: Vec<CapturedRequest>,
    pub llm_bodies: Vec<Value>,
    pub resources: std::collections::HashMap<String, (Vec<u8>, String)>,
    pub stt_reply: Option<String>,
    pub llm_queue: VecDeque<MockLlmReply>,
    pub cardkit_create_count: usize,
    pub reactions_added: Vec<String>,
    pub reactions_deleted: Vec<String>,
    pub text_messages: Vec<String>,
    pub approval_card_sent: Option<String>,
}

pub struct MockHarness {
    pub http_base: String,
    pub state: Arc<Mutex<MockState>>,
    state_notify: Arc<Notify>,
    ws_conn_count: Arc<AtomicUsize>,
    ws_conn_notify: Arc<Notify>,
    pub ws_out_tx: mpsc::UnboundedSender<WsFrame>,
    ws_in_queue: Arc<Mutex<VecDeque<WsFrame>>>,
    ws_in_notify: Arc<Notify>,
    _shutdown: watch::Sender<bool>,
}

impl MockHarness {
    pub async fn start(llm_replies: Vec<MockLlmReply>) -> Self {
        let http_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind http");
        let http_addr = http_listener.local_addr().expect("http addr");
        let http_base = format!("http://{http_addr}");

        let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ws");
        let ws_addr = ws_listener.local_addr().expect("ws addr");
        let ws_url = format!("ws://{ws_addr}/ws?service_id=7");

        let state = Arc::new(Mutex::new(MockState {
            llm_queue: llm_replies.into(),
            ..MockState::default()
        }));
        let state_notify = Arc::new(Notify::new());
        let ws_conn_count = Arc::new(AtomicUsize::new(0));
        let ws_conn_notify = Arc::new(Notify::new());
        let (ws_out_tx, ws_out_rx) = mpsc::unbounded_channel::<WsFrame>();
        let ws_in_queue = Arc::new(Mutex::new(VecDeque::new()));
        let ws_in_notify = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        spawn_http_server(
            http_listener,
            Arc::clone(&state),
            Arc::clone(&state_notify),
            ws_url,
            shutdown_rx.clone(),
        );
        spawn_ws_server(
            ws_listener,
            Arc::clone(&ws_conn_count),
            Arc::clone(&ws_conn_notify),
            ws_out_rx,
            Arc::clone(&ws_in_queue),
            Arc::clone(&ws_in_notify),
            shutdown_rx,
        );

        Self {
            http_base,
            state,
            state_notify,
            ws_conn_count,
            ws_conn_notify,
            ws_out_tx,
            ws_in_queue,
            ws_in_notify,
            _shutdown: shutdown_tx,
        }
    }

    pub async fn wait_for<F>(&self, pred: F)
    where
        F: Fn(&MockState) -> bool,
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

    pub async fn wait_for_ws_connection(&self, after_count: usize) {
        loop {
            let notified = self.ws_conn_notify.notified();
            if self.ws_conn_count.load(Ordering::SeqCst) > after_count {
                return;
            }
            notified.await;
        }
    }

    pub async fn recv_data_ack(&self) -> WsFrame {
        loop {
            let notified = self.ws_in_notify.notified();
            loop {
                let maybe = self.ws_in_queue.lock().expect("in_queue").pop_front();
                match maybe {
                    Some(frame) if frame.method == FrameMethod::Data as i32 => return frame,
                    Some(_) => continue,
                    None => break,
                }
            }
            notified.await;
        }
    }
}

fn spawn_http_server(
    http_listener: TcpListener,
    state: Arc<Mutex<MockState>>,
    state_notify: Arc<Notify>,
    ws_url: String,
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
                res = http_listener.accept() => res,
            };
            let Ok((stream, _)) = accepted else {
                break;
            };
            let state = Arc::clone(&state);
            let notify = Arc::clone(&state_notify);
            let ws_url = ws_url.clone();
            tokio::spawn(async move {
                let _ = handle_http_conn(stream, state, notify, ws_url).await;
            });
        }
    });
}

fn spawn_ws_server(
    ws_listener: TcpListener,
    ws_conn_count: Arc<AtomicUsize>,
    ws_conn_notify: Arc<Notify>,
    mut ws_out_rx: mpsc::UnboundedReceiver<WsFrame>,
    ws_in_queue: Arc<Mutex<VecDeque<WsFrame>>>,
    ws_in_notify: Arc<Notify>,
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
                res = ws_listener.accept() => res,
            };
            let Ok((stream, _)) = accepted else {
                break;
            };
            let Ok(ws) = accept_async(stream).await else {
                continue;
            };
            ws_conn_count.fetch_add(1, Ordering::SeqCst);
            ws_conn_notify.notify_waiters();
            ws_out_rx =
                pump_ws_conn(ws, ws_out_rx, &ws_in_queue, &ws_in_notify, shutdown.clone()).await;
        }
    });
}

async fn pump_ws_conn(
    ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    mut out_rx: mpsc::UnboundedReceiver<WsFrame>,
    in_queue: &Arc<Mutex<VecDeque<WsFrame>>>,
    in_notify: &Arc<Notify>,
    mut stop: watch::Receiver<bool>,
) -> mpsc::UnboundedReceiver<WsFrame> {
    let (mut sink, mut stream_rx) = ws.split();
    loop {
        if *stop.borrow() {
            return out_rx;
        }
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    return out_rx;
                }
            }
            maybe_frame = out_rx.recv() => {
                let Some(frame) = maybe_frame else { break; };
                if sink.send(WsMessage::Binary(frame.encode().into())).await.is_err() {
                    break;
                }
            }
            maybe_msg = stream_rx.next() => {
                match maybe_msg {
                    Some(Ok(WsMessage::Binary(bytes))) => {
                        if let Ok(decoded) = WsFrame::decode(&bytes) {
                            in_queue.lock().expect("in_queue").push_back(decoded);
                            in_notify.notify_waiters();
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
    out_rx
}

async fn handle_http_conn(
    stream: TcpStream,
    state: Arc<Mutex<MockState>>,
    notify: Arc<Notify>,
    ws_url: String,
) -> std::io::Result<()> {
    let Some((mut stream, method, full_path, path, body_val, key_hdr)) =
        read_http_request(stream).await?
    else {
        return Ok(());
    };
    if path == "/llm/chat/completions" {
        state.lock().expect("state").llm_bodies.push(body_val);
        return respond_llm_sse(&mut stream, &state).await;
    }
    if path.contains(":streamGenerateContent") {
        {
            let mut st = state.lock().expect("state");
            st.llm_bodies.push(body_val);
            st.requests.push(CapturedRequest {
                method,
                path: full_path,
                body: json!({ "x_goog_api_key": key_hdr }),
            });
        }
        return respond_llm_sse(&mut stream, &state).await;
    }
    if path.contains(":generateContent") {
        let transcript = {
            let mut st = state.lock().expect("state");
            st.requests.push(CapturedRequest {
                method,
                path: full_path,
                body: json!({ "x_goog_api_key": key_hdr, "payload": body_val }),
            });
            st.stt_reply
                .clone()
                .unwrap_or_else(|| "mock transcript".to_owned())
        };
        let encoded = json!({
            "candidates": [{ "content": { "parts": [{ "text": transcript }] } }]
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{encoded}",
            encoded.len()
        );
        stream.write_all(resp.as_bytes()).await?;
        return stream.flush().await;
    }
    if method == "GET" && path.contains("/resources/") {
        let key = path.rsplit('/').next().unwrap_or_default().to_owned();
        let maybe_res = {
            let mut st = state.lock().expect("state");
            st.requests.push(CapturedRequest {
                method,
                path: full_path,
                body: json!({}),
            });
            st.resources.get(&key).cloned()
        };
        notify.notify_waiters();
        let (status_line, ctype, bytes) = match maybe_res {
            Some((b, ct)) => ("200 OK", ct, b),
            None => (
                "404 Not Found",
                "application/json".to_owned(),
                json!({ "code": 234001, "msg": "not found" })
                    .to_string()
                    .into_bytes(),
            ),
        };
        let head = format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&bytes).await?;
        return stream.flush().await;
    }

    let response_json = record_feishu_api_call(&state, &method, &path, &body_val, &ws_url);
    notify.notify_waiters();

    let encoded = response_json.to_string();
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{encoded}",
        encoded.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

type ParsedHttp = (TcpStream, String, String, String, Value, Option<String>);

async fn read_http_request(stream: TcpStream) -> std::io::Result<Option<ParsedHttp>> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).await? == 0 {
        return Ok(None);
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let full_path = parts.next().unwrap_or_default().to_owned();
    let path = full_path
        .split('?')
        .next()
        .unwrap_or(full_path.as_str())
        .to_owned();

    let mut content_len = 0_usize;
    let mut key_hdr = None;
    loop {
        let mut hdr = String::new();
        reader.read_line(&mut hdr).await?;
        let trimmed = hdr.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse::<usize>().unwrap_or(0);
            } else if k.trim().eq_ignore_ascii_case("x-goog-api-key") {
                key_hdr = Some(v.trim().to_owned());
            }
        }
    }

    let mut body_bytes = vec![0_u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body_bytes).await?;
    }
    let body_val: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    Ok(Some((
        reader.into_inner(),
        method,
        full_path,
        path,
        body_val,
        key_hdr,
    )))
}

async fn respond_llm_sse(
    stream: &mut TcpStream,
    state: &Arc<Mutex<MockState>>,
) -> std::io::Result<()> {
    let next = state
        .lock()
        .expect("state")
        .llm_queue
        .pop_front()
        .unwrap_or_else(|| MockLlmReply::ImmediateSse(sse_text_reply("ok")));
    match next {
        MockLlmReply::ImmediateSse(sse) => {
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            stream.write_all(resp.as_bytes()).await?;
            stream.flush().await?;
        }
        MockLlmReply::BlockingSse {
            initial_chunk,
            wait_notify,
        } => {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{initial_chunk}"
            );
            stream.write_all(head.as_bytes()).await?;
            stream.flush().await?;
            wait_notify.notified().await;
        }
    }
    Ok(())
}

fn record_feishu_api_call(
    state: &Arc<Mutex<MockState>>,
    method: &str,
    path: &str,
    body_val: &Value,
    ws_url: &str,
) -> Value {
    let mut st = state.lock().expect("state");
    st.requests.push(CapturedRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        body: body_val.clone(),
    });

    if path == "/open-apis/auth/v3/tenant_access_token/internal" {
        json!({ "code": 0, "tenant_access_token": "t-mock-token", "expire": 7200 })
    } else if path == "/open-apis/bot/v3/info" {
        json!({ "code": 0, "bot": { "open_id": "ou_bot", "app_name": "FeilianTest" } })
    } else if path == "/callback/ws/endpoint" {
        json!({ "code": 0, "data": { "URL": ws_url, "ClientConfig": { "PingInterval": 90 } } })
    } else if path.starts_with("/open-apis/im/v1/chats/") {
        json!({ "code": 0, "data": { "chat_mode": "group", "name": "DevGroup" } })
    } else if path.ends_with("/reactions") && method == "POST" {
        if let Some(emoji) = body_val
            .pointer("/reaction_type/emoji_type")
            .and_then(Value::as_str)
        {
            st.reactions_added.push(emoji.to_owned());
        }
        json!({ "code": 0, "data": { "reaction_id": "react_1" } })
    } else if path.contains("/reactions/") && method == "DELETE" {
        st.reactions_deleted.push(path.to_owned());
        json!({ "code": 0, "data": {} })
    } else if path == "/open-apis/cardkit/v1/cards" && method == "POST" {
        st.cardkit_create_count += 1;
        json!({ "code": 0, "data": { "card_id": format!("card_{}", st.cardkit_create_count) } })
    } else if (path.ends_with("/reply") || path == "/open-apis/im/v1/messages") && method == "POST"
    {
        let msg_type = body_val
            .get("msg_type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let content = body_val
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if msg_type == "text" {
            st.text_messages.push(content.to_owned());
        } else if content.contains("apr_btn_allow") {
            st.approval_card_sent = Some(content.to_owned());
        }
        json!({ "code": 0, "data": { "message_id": format!("om_out_{}", st.requests.len()) } })
    } else {
        json!({ "code": 0, "data": {} })
    }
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

fn test_model(http_base: &str, home: &Path, wire: WireKind) -> ModelConfig {
    let (provider, base_url, model) = match wire {
        WireKind::Gemini => (
            "gemini".to_owned(),
            format!("{http_base}/v1beta"),
            "gemini-helium".to_owned(),
        ),
        _ => (
            "deepseek".to_owned(),
            format!("{http_base}/llm"),
            "deepseek-flash".to_owned(),
        ),
    };
    ModelConfig {
        provider,
        wire,
        base_url,
        api_key: "test-key".to_owned(),
        model,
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

fn test_feishu_cfg(home: &Path, http_base: &str, allowed_users: Vec<&str>) -> ResolvedFeishuConfig {
    ResolvedFeishuConfig {
        home: home.to_path_buf(),
        app_id: "cli_test_app".to_owned(),
        app_secret: "sec_test".to_owned(),
        base_url: http_base.to_owned(),
        default_cwd: None,
        mention_only_in_groups: true,
        group_sessions_per_user: true,
        interactive_cards: true,
        approval_mode: ApprovalMode::Default,
        approval_timeout_secs: 60,
        allowed_users: allowed_users.into_iter().map(ToOwned::to_owned).collect(),
        allowed_chats: Vec::new(),
        allow_all_users: false,
        streaming: true,
        show_thinking: true,
        show_tool_timeline: true,
        throttle_ms: 0,
        typing_reaction: true,
        language: "zh".to_owned(),
    }
}

pub fn dm_message_envelope(event_id: &str, msg_id: &str, open_id: &str, text: &str) -> Vec<u8> {
    json!({
        "schema": "2.0",
        "header": {
            "event_id": event_id,
            "event_type": "im.message.receive_v1",
            "app_id": "cli_test_app"
        },
        "event": {
            "sender": {
                "sender_id": { "open_id": open_id },
                "sender_type": "user"
            },
            "message": {
                "message_id": msg_id,
                "chat_id": "oc_dm_1",
                "chat_type": "p2p",
                "message_type": "text",
                "content": json!({ "text": text }).to_string()
            }
        }
    })
    .to_string()
    .into_bytes()
}

pub fn group_message_envelope(
    event_id: &str,
    msg_id: &str,
    open_id: &str,
    text: &str,
    mention_bot: bool,
) -> Vec<u8> {
    let mentions = if mention_bot {
        json!([{ "key": "@_user_1", "name": "FeilianTest", "id": { "open_id": "ou_bot" } }])
    } else {
        json!([])
    };
    json!({
        "schema": "2.0",
        "header": {
            "event_id": event_id,
            "event_type": "im.message.receive_v1",
            "app_id": "cli_test_app"
        },
        "event": {
            "sender": { "sender_id": { "open_id": open_id }, "sender_type": "user" },
            "message": {
                "message_id": msg_id,
                "chat_id": "oc_grp_1",
                "chat_type": "group",
                "message_type": "text",
                "content": json!({ "text": text }).to_string(),
                "mentions": mentions
            }
        }
    })
    .to_string()
    .into_bytes()
}

pub fn card_click_envelope(
    event_id: &str,
    msg_id: &str,
    chat_id: &str,
    operator_open_id: &str,
    value: Value,
) -> Vec<u8> {
    json!({
        "schema": "2.0",
        "header": {
            "event_id": event_id,
            "event_type": "card.action.trigger",
            "app_id": "cli_test_app"
        },
        "event": {
            "operator": { "open_id": operator_open_id },
            "token": "tok_1",
            "action": { "tag": "button", "value": value },
            "context": { "open_chat_id": chat_id, "open_message_id": msg_id }
        }
    })
    .to_string()
    .into_bytes()
}

pub fn decode_card_ack(frame: &WsFrame) -> Value {
    let body: Value =
        serde_json::from_slice(frame.payload.as_deref().unwrap_or(&[])).expect("json");
    serde_json::from_slice(
        &base64::engine::general_purpose::STANDARD
            .decode(body["data"].as_str().expect("b64"))
            .expect("dec"),
    )
    .expect("inner")
}

pub fn data_frame(seq_id: u64, headers: &[(&str, &str)], payload: Vec<u8>) -> WsFrame {
    WsFrame {
        seq_id,
        log_id: seq_id,
        service: 7,
        method: FrameMethod::Data as i32,
        headers: headers
            .iter()
            .map(|(k, v)| FrameHeader {
                key: (*k).to_owned(),
                value: (*v).to_owned(),
            })
            .collect(),
        payload_type: Some("json".to_owned()),
        payload: Some(payload),
        ..WsFrame::default()
    }
}

pub async fn boot_stack(
    dir: &Path,
    mock: &MockHarness,
    allowed_users: Vec<&str>,
) -> (
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    boot_stack_with_wire(dir, mock, allowed_users, WireKind::ChatCompletions).await
}

pub async fn boot_stack_with_wire(
    dir: &Path,
    mock: &MockHarness,
    allowed_users: Vec<&str>,
    wire: WireKind,
) -> (
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let db_path = dir.join("state.db");
    let sock_path = dir.join("feilian.sock");
    let store = Arc::new(Store::open(&db_path).expect("open store"));
    let model = test_model(&mock.http_base, dir, wire);
    let gateway = Arc::new(Gateway::new(store, model, dir));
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

    let cfg = test_feishu_cfg(dir, &mock.http_base, allowed_users);
    let mut adapters: AdapterMap = AdapterMap::new();
    adapters.insert(PlatformId::Feishu, Arc::new(FeishuAdapter::new(cfg)));
    let router = ImRouter::new(dir.to_path_buf(), sock_path, dir.to_path_buf(), adapters);
    let before_ws = mock.ws_conn_count.load(Ordering::SeqCst);
    let im_task = tokio::spawn({
        let rx = shutdown_rx;
        async move {
            router.run(rx).await.expect("im run");
        }
    });
    mock.wait_for_ws_connection(before_ws).await;
    (shutdown_tx, gw_task, im_task)
}
