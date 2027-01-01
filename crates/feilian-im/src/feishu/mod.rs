//! Feishu / Lark outbound WebSocket long-connection adapter and event parser.

pub mod card_budget;
pub mod card_builder;
pub mod client;
pub mod emoticons;
mod inbound;
pub mod media;
pub mod proto;
pub mod stream;

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use feilian_config::ResolvedFeishuConfig;
use feilian_protocol::SessionInfo;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::adapter::{
    AdapterCapabilities, ImAdapter, InboundEvent, PendingApprovalCard, PlatformId, ReplyAnchor,
    ReplyStream, SyncCardAnswer,
};
use crate::chunking::chunk_markdown;
use crate::error::Result;
use crate::feishu::card_builder::{
    ApprovalCardParams, build_approval_card, build_mode_picker_card, build_sessions_card,
    build_settled_approval_card,
};
use crate::feishu::client::{BotIdentity, FeishuClient};
use crate::feishu::inbound::str_at;
use crate::feishu::proto::{FragmentAssembler, FrameMethod, WsFrame};
use crate::feishu::stream::{
    FeishuReplyStream, FeishuStreamConfig, ReactionCache, finish_typing_reaction,
    mark_typing_reaction,
};

const SYNC_CALLBACK_DEADLINE_MS: u64 = 2200;

/// Feishu / Lark IM adapter driving outbound WebSocket + CardKit v1 streaming.
pub struct FeishuAdapter {
    cfg: ResolvedFeishuConfig,
    client: FeishuClient,
    identity: Arc<Mutex<BotIdentity>>,
    pending_reactions: ReactionCache,
}

impl FeishuAdapter {
    pub fn new(cfg: ResolvedFeishuConfig) -> Self {
        let client = FeishuClient::new(
            cfg.base_url.clone(),
            cfg.app_id.clone(),
            cfg.app_secret.clone(),
        );
        Self {
            cfg,
            client,
            identity: Arc::new(Mutex::new(BotIdentity::default())),
            pending_reactions: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    pub fn client(&self) -> &FeishuClient {
        &self.client
    }

    async fn run_single_connection(
        &self,
        ingress: &mpsc::Sender<InboundEvent>,
        shutdown: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        if let Some(bot) = self.client.probe_bot_identity().await
            && let Ok(mut guard) = self.identity.lock()
        {
            *guard = bot;
        }
        let endpoint = self.client.fetch_ws_endpoint().await?;
        let (ws_stream, _) = connect_async(&endpoint.url).await?;
        let (mut sink, mut stream) = ws_stream.split();
        let (ack_tx, mut ack_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let mut fragments = FragmentAssembler::default();
        let mut ping_secs = endpoint.ping_interval_secs;
        let mut ping_tick = tokio::time::interval(Duration::from_secs(ping_secs));
        ping_tick.tick().await;
        let mut ping_seq = 1_u64;

        loop {
            if *shutdown.borrow() {
                let _ = sink.send(WsMessage::Close(None)).await;
                return Ok(());
            }
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        let _ = sink.send(WsMessage::Close(None)).await;
                        return Ok(());
                    }
                }
                _ = ping_tick.tick() => {
                    let mut ping = WsFrame {
                        seq_id: ping_seq,
                        log_id: 0,
                        service: endpoint.service_id,
                        method: FrameMethod::Control as i32,
                        ..WsFrame::default()
                    };
                    ping_seq = ping_seq.saturating_add(1);
                    ping.set_header("type", "ping");
                    sink.send(WsMessage::Binary(ping.encode().into())).await?;
                }
                Some(bytes) = ack_rx.recv() => {
                    sink.send(WsMessage::Binary(bytes.into())).await?;
                }
                msg = stream.next() => {
                    let Some(msg) = msg else {
                        return Ok(());
                    };
                    match msg? {
                        WsMessage::Binary(bytes) => {
                            let frame = WsFrame::decode(&bytes)?;
                            self.handle_ws_frame(
                                frame,
                                &mut fragments,
                                &mut ping_secs,
                                &mut ping_tick,
                                ingress,
                                &ack_tx,
                            ).await;
                        }
                        WsMessage::Close(_) => return Ok(()),
                        WsMessage::Ping(p) => {
                            let _ = sink.send(WsMessage::Pong(p)).await;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    async fn handle_ws_frame(
        &self,
        frame: WsFrame,
        fragments: &mut FragmentAssembler,
        ping_secs: &mut u64,
        ping_tick: &mut tokio::time::Interval,
        ingress: &mpsc::Sender<InboundEvent>,
        ack_tx: &mpsc::UnboundedSender<Vec<u8>>,
    ) {
        let Ok(method) = FrameMethod::from_i32(frame.method) else {
            return;
        };
        if method == FrameMethod::Control {
            if frame.header("type") == Some("ping") {
                let mut pong = WsFrame {
                    seq_id: 0,
                    log_id: 0,
                    service: frame.service,
                    method: FrameMethod::Control as i32,
                    ..WsFrame::default()
                };
                pong.set_header("type", "pong");
                let _ = ack_tx.send(pong.encode());
                return;
            }
            if frame.header("type") == Some("pong")
                && let Some(payload) = &frame.payload
                && let Ok(cfg) = serde_json::from_slice::<Value>(payload)
                && let Some(new_ping) = cfg.get("PingInterval").and_then(Value::as_u64)
                && new_ping >= 10
                && new_ping != *ping_secs
            {
                *ping_secs = new_ping;
                *ping_tick = tokio::time::interval(Duration::from_secs(new_ping));
            }
            return;
        }

        let Some(full_bytes) = fragments.push(&frame) else {
            return;
        };
        let frame_type = frame.header("type").unwrap_or("event").to_owned();
        let raw: Value = match serde_json::from_slice(&full_bytes) {
            Ok(v) => v,
            Err(_) => {
                send_frame_ack(ack_tx, &frame, json!({ "code": 200 }));
                return;
            }
        };

        let header_app_id = str_at(&raw, "/header/app_id");
        if !header_app_id.is_empty() && header_app_id != self.cfg.app_id {
            send_frame_ack(ack_tx, &frame, json!({ "code": 200 }));
            return;
        }

        let event_type = raw
            .pointer("/header/event_type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        if frame_type == "card" || event_type == "card.action.trigger" {
            self.handle_card_frame(frame, raw, ingress, ack_tx.clone());
            return;
        }

        // Ordinary IM events must acknowledge within 3s so Feishu does not redeliver.
        send_frame_ack(ack_tx, &frame, json!({ "code": 200 }));
        if event_type == "im.message.receive_v1" {
            self.dispatch_message_envelope(&raw, ingress).await;
        }
    }

    fn handle_card_frame(
        &self,
        frame: WsFrame,
        raw: Value,
        ingress: &mpsc::Sender<InboundEvent>,
        ack_tx: mpsc::UnboundedSender<Vec<u8>>,
    ) {
        let parsed = self.parse_card_action(&raw);
        let Some((inbound, rx)) = parsed else {
            send_frame_ack(&ack_tx, &frame, json!({ "code": 200 }));
            return;
        };
        if ingress.try_send(inbound).is_err() {
            send_frame_ack(&ack_tx, &frame, json!({ "code": 200 }));
            return;
        }
        tokio::spawn(async move {
            let answer =
                tokio::time::timeout(Duration::from_millis(SYNC_CALLBACK_DEADLINE_MS), rx).await;
            let body = match answer {
                Ok(Ok(sync)) => encode_card_callback_body(&sync),
                _ => encode_card_callback_body(&SyncCardAnswer::toast("info", "⏳ Processing...")),
            };
            let encoded = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
            let mut reply = frame;
            reply.payload = Some(encoded);
            reply.set_header("biz_rt", "0");
            let _ = ack_tx.send(reply.encode());
        });
    }
}

impl ImAdapter for FeishuAdapter {
    fn platform(&self) -> PlatformId {
        PlatformId::Feishu
    }

    fn account_id(&self) -> &str {
        &self.cfg.app_id
    }

    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            max_message_chars: 28 * 1024,
            supports_edit: true,
            min_edit_interval_ms: self.cfg.throttle_ms,
            supports_cards: true,
        }
    }

    fn language(&self) -> &str {
        &self.cfg.language
    }

    fn approval_mode(&self) -> feilian_config::ApprovalMode {
        self.cfg.approval_mode
    }

    fn allows_static(&self, aliases: &[String], chat_id: &str) -> Option<bool> {
        if !self.cfg.allowed_chats.is_empty()
            && !self.cfg.allowed_chats.iter().any(|c| c == chat_id)
        {
            return Some(false);
        }
        if self.cfg.allow_all_users {
            return Some(true);
        }
        if !self.cfg.allowed_users.is_empty() {
            let allowed = self
                .cfg
                .allowed_users
                .iter()
                .any(|u| u == "*" || aliases.iter().any(|alias| alias == u));
            return Some(allowed);
        }
        None
    }

    fn run(
        &self,
        ingress: mpsc::Sender<InboundEvent>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        Box::pin(async move {
            let mut backoff_secs = 1_u64;
            loop {
                if *shutdown.borrow() {
                    return Ok(());
                }
                match self.run_single_connection(&ingress, &mut shutdown).await {
                    Ok(()) if *shutdown.borrow() => return Ok(()),
                    Ok(()) => backoff_secs = 1,
                    Err(err) => {
                        tracing::warn!(backoff_secs, error = %err, "feishu websocket reconnecting");
                        tokio::select! {
                            changed = shutdown.changed() => {
                                if changed.is_err() || *shutdown.borrow() {
                                    return Ok(());
                                }
                            }
                            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        }
                        backoff_secs = (backoff_secs * 2).min(30);
                    }
                }
            }
        })
    }

    fn send_text<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            for chunk in chunk_markdown(text, 16_000) {
                let body = json!({ "text": chunk }).to_string();
                self.client
                    .send_message_or_reply(anchor, "text", &body)
                    .await?;
            }
            Ok(())
        })
    }

    fn on_processing_start<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            mark_typing_reaction(
                &self.client,
                &self.pending_reactions,
                anchor,
                self.cfg.typing_reaction,
            )
            .await;
        })
    }

    fn on_processing_complete<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        is_error: bool,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            finish_typing_reaction(
                &self.client,
                &self.pending_reactions,
                anchor,
                self.cfg.typing_reaction,
                is_error,
            )
            .await;
        })
    }

    fn begin_reply_stream<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Box<dyn ReplyStream>> + Send + 'a>> {
        Box::pin(async move {
            let stream = FeishuReplyStream::new(
                self.client.clone(),
                anchor.clone(),
                FeishuStreamConfig {
                    streaming: self.cfg.streaming,
                    show_thinking: self.cfg.show_thinking,
                    show_tool_timeline: self.cfg.show_tool_timeline,
                    throttle: Duration::from_millis(self.cfg.throttle_ms),
                    typing_reaction: self.cfg.typing_reaction,
                    lang: self.cfg.language.clone(),
                    session_id: session_id.to_owned(),
                    thread_id: anchor.scope_thread_id.clone(),
                },
                Arc::clone(&self.pending_reactions),
            );
            Box::new(stream) as Box<dyn ReplyStream>
        })
    }

    fn send_approval_prompt<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        request_id: u64,
        session_id: &'a str,
        tool: &'a str,
        preview: &'a str,
        timeout_secs: u64,
    ) -> Pin<Box<dyn Future<Output = Result<Option<PendingApprovalCard>>> + Send + 'a>> {
        Box::pin(async move {
            let card = build_approval_card(ApprovalCardParams {
                request_id,
                session_id,
                chat_id: &anchor.chat_id,
                thread_id: &anchor.scope_thread_id,
                tool,
                preview,
                timeout_secs,
                lang: &self.cfg.language,
            });
            let message_id = self
                .client
                .send_message_or_reply(anchor, "interactive", &card.to_string())
                .await?;
            Ok(Some(PendingApprovalCard {
                message_id,
                chat_id: anchor.chat_id.clone(),
                tool: tool.to_owned(),
                preview: preview.to_owned(),
            }))
        })
    }

    fn settle_approval_prompt<'a>(
        &'a self,
        card: &'a PendingApprovalCard,
        label: &'a str,
        template: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let settled = build_settled_approval_card(&card.tool, &card.preview, label, template);
            let _ = self
                .client
                .patch_message_card(&card.message_id, &settled.to_string())
                .await;
        })
    }

    fn settled_approval_card_json(
        &self,
        tool: &str,
        preview: &str,
        operator_name: &str,
        approved: bool,
    ) -> Option<Value> {
        let label = match (self.cfg.language.as_str(), approved) {
            ("zh", true) => format!("✅ 已允许 ({operator_name})"),
            ("zh", false) => format!("❌ 已拒绝 ({operator_name})"),
            (_, true) => format!("✅ Allowed by {operator_name}"),
            (_, false) => format!("❌ Denied by {operator_name}"),
        };
        let template = if approved { "green" } else { "red" };
        Some(build_settled_approval_card(tool, preview, &label, template))
    }

    fn send_sessions_card<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        active_session_id: Option<&'a str>,
        sessions: &'a [SessionInfo],
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let card = build_sessions_card(
                &anchor.chat_id,
                &anchor.scope_thread_id,
                active_session_id,
                sessions,
                &self.cfg.language,
            );
            self.client
                .send_message_or_reply(anchor, "interactive", &card.to_string())
                .await?;
            Ok(())
        })
    }

    fn send_mode_picker_card<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        session_id: &'a str,
        current_mode: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let card = build_mode_picker_card(
                session_id,
                &anchor.chat_id,
                &anchor.scope_thread_id,
                current_mode,
                &self.cfg.language,
            );
            self.client
                .send_message_or_reply(anchor, "interactive", &card.to_string())
                .await?;
            Ok(())
        })
    }
}

fn send_frame_ack(ack_tx: &mpsc::UnboundedSender<Vec<u8>>, req: &WsFrame, body: Value) {
    let payload = serde_json::to_vec(
        &json!({ "code": body.get("code").and_then(Value::as_i64).unwrap_or(200) }),
    )
    .unwrap_or_else(|_| b"{\"code\":200}".to_vec());
    let mut reply = req.clone();
    reply.payload = Some(payload);
    reply.set_header("biz_rt", "0");
    let _ = ack_tx.send(reply.encode());
}

fn encode_card_callback_body(answer: &SyncCardAnswer) -> Value {
    let mut inner = json!({});
    if let Some(text) = &answer.toast_text {
        inner["toast"] = json!({
            "type": answer.toast_type,
            "content": text,
        });
    }
    if let Some(card) = &answer.updated_card_json {
        inner["card"] = json!({
            "type": "raw",
            "data": card,
        });
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(inner.to_string().as_bytes());
    json!({
        "code": 200,
        "data": b64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_card_callback_response_as_base64_json_in_data() {
        let sync =
            SyncCardAnswer::toast("success", "✅ Approved").with_card(json!({ "schema": "2.0" }));
        let body = encode_card_callback_body(&sync);
        assert_eq!(body["code"], 200);
        let raw_bytes = base64::engine::general_purpose::STANDARD
            .decode(body["data"].as_str().expect("base64 data"))
            .expect("decode base64");
        let decoded: Value = serde_json::from_slice(&raw_bytes).expect("json");
        assert_eq!(decoded["toast"]["type"], "success");
        assert_eq!(decoded["card"]["type"], "raw");
        assert_eq!(decoded["card"]["data"]["schema"], "2.0");
    }
}
