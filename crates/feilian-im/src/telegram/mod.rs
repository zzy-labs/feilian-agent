//! Telegram Bot API long-polling adapter, inline keyboards, and immediate reactions.

pub mod client;
pub mod inbound;
pub mod markdown;
pub mod stream;

use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use feilian_client::Client;
use feilian_config::ResolvedTelegramConfig;
use feilian_protocol::SessionInfo;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::adapter::{
    AdapterCapabilities, ImAdapter, InboundEvent, PendingApprovalCard, PlatformId, ReplyAnchor,
    ReplyStream,
};
use crate::error::Result;
use crate::telegram::client::{BotIdentity, TelegramClient};
use crate::telegram::inbound::{
    CallbackTokenStore, account_id_str, parse_callback_query, parse_message_update,
};
use crate::telegram::markdown::{
    TELEGRAM_MAX_UTF16_LEN, chunk_telegram_markdown, escape_html, markdown_to_telegram_html,
    strip_markdown_plain,
};
use crate::telegram::stream::{
    TelegramReactionCache, TelegramReplyStream, TelegramStreamConfig, finish_telegram_processing,
    mark_telegram_processing,
};

const CALLBACK_ACK_DEADLINE_MS: u64 = 2500;
const GET_UPDATES_TIMEOUT_SECS: u64 = 30;

/// Telegram IM adapter operating via outbound Bot API `getUpdates` long polling.
pub struct TelegramAdapter {
    cfg: ResolvedTelegramConfig,
    client: TelegramClient,
    socket: PathBuf,
    identity: Arc<Mutex<BotIdentity>>,
    callback_tokens: Arc<CallbackTokenStore>,
    reactions: TelegramReactionCache,
}

impl TelegramAdapter {
    pub fn new(cfg: ResolvedTelegramConfig, socket: PathBuf) -> Self {
        let client = TelegramClient::new(
            cfg.api_base.clone(),
            cfg.bot_token.clone(),
            cfg.media_staging_dir.clone(),
        );
        Self {
            cfg,
            client,
            socket,
            identity: Arc::new(Mutex::new(BotIdentity::default())),
            callback_tokens: Arc::new(CallbackTokenStore::default()),
            reactions: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    pub fn client(&self) -> &TelegramClient {
        &self.client
    }

    fn current_identity(&self) -> BotIdentity {
        self.identity
            .lock()
            .map(|id| id.clone())
            .unwrap_or_default()
    }

    async fn refresh_bot_identity(&self) -> BotIdentity {
        if let Ok(bot) = self.client.get_me().await {
            if let Ok(mut guard) = self.identity.lock() {
                *guard = bot.clone();
            }
            return bot;
        }
        self.current_identity()
    }

    async fn load_cursor(&self, account_id: &str) -> Option<i64> {
        let mut client = Client::connect(&self.socket).await.ok()?;
        let raw = client.im_cursor_get("telegram", account_id).await.ok()??;
        raw.trim().parse::<i64>().ok()
    }

    async fn save_cursor(&self, account_id: &str, offset: i64) {
        if let Ok(mut client) = Client::connect(&self.socket).await {
            let _ = client
                .im_cursor_set("telegram", account_id, &offset.to_string())
                .await;
        }
    }

    async fn run_polling_loop(
        &self,
        ingress: &mpsc::Sender<InboundEvent>,
        shutdown: &mut watch::Receiver<bool>,
    ) {
        let bot = self.refresh_bot_identity().await;
        let account_id = account_id_str(&bot);
        let mut offset = self.load_cursor(&account_id).await;
        let mut backoff_secs = 1_u64;

        loop {
            if *shutdown.borrow() {
                return;
            }
            let poll_res = tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                    continue;
                }
                res = self.client.get_updates(offset, GET_UPDATES_TIMEOUT_SECS) => res,
            };
            match poll_res {
                Ok(updates) => {
                    backoff_secs = 1;
                    for update in updates {
                        let Some(update_id) = update.get("update_id").and_then(Value::as_i64)
                        else {
                            continue;
                        };
                        self.dispatch_update(&update, update_id, &bot, ingress)
                            .await;
                        let next_offset = update_id.saturating_add(1);
                        if offset.is_none_or(|cur| next_offset > cur) {
                            offset = Some(next_offset);
                            self.save_cursor(&account_id, next_offset).await;
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(backoff_secs, error = %err, "telegram getUpdates reconnecting");
                    tokio::select! {
                        changed = shutdown.changed() => {
                            if changed.is_err() || *shutdown.borrow() {
                                return;
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                }
            }
        }
    }

    async fn dispatch_update(
        &self,
        update: &Value,
        update_id: i64,
        bot: &BotIdentity,
        ingress: &mpsc::Sender<InboundEvent>,
    ) {
        if let Some((inbound, query_id, rx)) =
            parse_callback_query(update, update_id, &self.cfg, bot, &self.callback_tokens)
        {
            if ingress.try_send(inbound).is_err() {
                let _ = self
                    .client
                    .answer_callback_query(&query_id, None, false)
                    .await;
                return;
            }
            let client = self.client.clone();
            tokio::spawn(async move {
                let answer =
                    tokio::time::timeout(Duration::from_millis(CALLBACK_ACK_DEADLINE_MS), rx).await;
                match answer {
                    Ok(Ok(sync)) => {
                        let is_err = sync.toast_type == "error";
                        let _ = client
                            .answer_callback_query(&query_id, sync.toast_text.as_deref(), is_err)
                            .await;
                    }
                    _ => {
                        let _ = client
                            .answer_callback_query(&query_id, Some("⏳ Processing..."), false)
                            .await;
                    }
                }
            });
            return;
        }

        if let Some(inbound) =
            parse_message_update(update, update_id, &self.cfg, bot, &self.client).await
        {
            let _ = ingress.send(inbound).await;
        }
    }
}

fn anchor_ids(anchor: &ReplyAnchor) -> Option<(i64, Option<i64>, Option<i64>)> {
    let chat_id = anchor.chat_id.trim().parse::<i64>().ok()?;
    let msg_id = anchor
        .reply_to_message_id
        .as_deref()
        .and_then(|s| s.trim().parse::<i64>().ok());
    let thread_id = if anchor.reply_in_thread {
        anchor.scope_thread_id.trim().parse::<i64>().ok()
    } else {
        None
    };
    Some((chat_id, msg_id, thread_id))
}

impl ImAdapter for TelegramAdapter {
    fn platform(&self) -> PlatformId {
        PlatformId::Telegram
    }

    fn account_id(&self) -> &str {
        "telegram"
    }

    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            max_message_chars: TELEGRAM_MAX_UTF16_LEN,
            supports_edit: true,
            min_edit_interval_ms: self.cfg.throttle_ms,
            supports_cards: self.cfg.interactive_keyboards,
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
            let allowed = self.cfg.allowed_users.iter().any(|u| {
                u == "*"
                    || aliases.iter().any(|alias| {
                        alias
                            .trim_start_matches('@')
                            .eq_ignore_ascii_case(u.trim_start_matches('@'))
                    })
            });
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
            self.run_polling_loop(&ingress, &mut shutdown).await;
            Ok(())
        })
    }

    fn send_text<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let Some((chat_id, reply_to, thread_id)) = anchor_ids(anchor) else {
                return Ok(());
            };
            let chunks = chunk_telegram_markdown(text, TELEGRAM_MAX_UTF16_LEN);
            for (idx, chunk) in chunks.into_iter().enumerate() {
                let html = markdown_to_telegram_html(&chunk);
                let plain = strip_markdown_plain(&chunk);
                self.client
                    .send_message(
                        chat_id,
                        thread_id,
                        if idx == 0 { reply_to } else { None },
                        &html,
                        &plain,
                        None,
                    )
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
            let Some((chat_id, msg_id, thread_id)) = anchor_ids(anchor) else {
                return;
            };
            mark_telegram_processing(
                &self.client,
                &self.reactions,
                chat_id,
                msg_id,
                thread_id,
                self.cfg
                    .reaction_on_receive
                    .then_some(self.cfg.processing_reaction.as_str()),
                self.cfg.typing_indicator,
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
            let Some((chat_id, msg_id, _)) = anchor_ids(anchor) else {
                return;
            };
            finish_telegram_processing(
                &self.client,
                &self.reactions,
                chat_id,
                msg_id,
                self.cfg.reaction_on_receive,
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
            let (chat_id, reply_to_msg_id, thread_id) =
                anchor_ids(anchor).unwrap_or((0, None, None));
            let stream = TelegramReplyStream::new(
                self.client.clone(),
                anchor.clone(),
                chat_id,
                reply_to_msg_id,
                TelegramStreamConfig {
                    streaming: self.cfg.streaming,
                    throttle: Duration::from_millis(self.cfg.throttle_ms),
                    typing_indicator: self.cfg.typing_indicator,
                    reaction_on_receive: self.cfg.reaction_on_receive,
                    processing_reaction: self.cfg.processing_reaction.clone(),
                    lang: self.cfg.language.clone(),
                    session_id: session_id.to_owned(),
                    thread_id,
                },
                Arc::clone(&self.callback_tokens),
                Arc::clone(&self.reactions),
            );
            Box::new(stream) as Box<dyn ReplyStream>
        })
    }

    fn send_approval_prompt<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        request_id: u64,
        _session_id: &'a str,
        tool: &'a str,
        preview: &'a str,
        timeout_secs: u64,
    ) -> Pin<Box<dyn Future<Output = Result<Option<PendingApprovalCard>>> + Send + 'a>> {
        Box::pin(async move {
            let Some((chat_id, reply_to, thread_id)) = anchor_ids(anchor) else {
                return Ok(None);
            };
            let (title, allow_lbl, deny_lbl, deadline) = if self.cfg.language == "zh" {
                (
                    "🔐 需要人工审批确认",
                    "✅ 允许执行",
                    "❌ 拒绝",
                    format!("⌛ 超过 {timeout_secs} 秒未响应将自动拒绝。"),
                )
            } else {
                (
                    "🔐 Approval Required",
                    "✅ Allow",
                    "❌ Deny",
                    format!("⌛ Auto-denies if unanswered within {timeout_secs}s."),
                )
            };
            let preview_esc = escape_html(preview);
            let tool_esc = escape_html(tool);
            let html = format!(
                "<b>{title}</b>\n<b>Tool:</b> <code>{tool_esc}</code>\n<pre>{preview_esc}</pre>\n<i>{deadline}</i>"
            );
            let plain = format!("{title}\nTool: {tool}\n{preview}\n{deadline}");
            let markup = json!({
                "inline_keyboard": [[
                    { "text": allow_lbl, "callback_data": format!("ea:{request_id}:1") },
                    { "text": deny_lbl, "callback_data": format!("ea:{request_id}:0") }
                ]]
            });
            let msg_id = self
                .client
                .send_message(chat_id, thread_id, reply_to, &html, &plain, Some(&markup))
                .await?;
            Ok(Some(PendingApprovalCard {
                message_id: msg_id.to_string(),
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
        _template: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let Ok(chat_id) = card.chat_id.trim().parse::<i64>() else {
                return;
            };
            let Ok(msg_id) = card.message_id.trim().parse::<i64>() else {
                return;
            };
            let html = format!(
                "<b>{}</b>\n<b>Tool:</b> <code>{}</code>\n<pre>{}</pre>",
                escape_html(label),
                escape_html(&card.tool),
                escape_html(&card.preview),
            );
            let plain = format!("{label}\nTool: {}\n{}", card.tool, card.preview);
            let empty_markup = json!({ "inline_keyboard": [] });
            let _ = self
                .client
                .edit_message_text(chat_id, msg_id, &html, &plain, Some(&empty_markup))
                .await;
        })
    }

    fn settled_approval_card_json(
        &self,
        _tool: &str,
        _preview: &str,
        _operator_name: &str,
        _approved: bool,
    ) -> Option<Value> {
        None
    }

    fn send_sessions_card<'a>(
        &'a self,
        anchor: &'a ReplyAnchor,
        active_session_id: Option<&'a str>,
        sessions: &'a [SessionInfo],
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let Some((chat_id, reply_to, thread_id)) = anchor_ids(anchor) else {
                return Ok(());
            };
            let title = if self.cfg.language == "zh" {
                "💬 最近会话"
            } else {
                "💬 Recent Sessions"
            };
            let mut rows = Vec::new();
            for s in sessions.iter().take(6) {
                let active = active_session_id == Some(s.id.as_str());
                let marker = if active { "✓ " } else { "" };
                let text = format!("{marker}{}", s.title.chars().take(36).collect::<String>());
                let cb = self
                    .callback_tokens
                    .encode_session_action("ss", None, &s.id);
                rows.push(vec![json!({ "text": text, "callback_data": cb })]);
            }
            let markup = (!rows.is_empty()).then(|| json!({ "inline_keyboard": rows }));
            let html = if rows.is_empty() {
                format!("<b>{title}</b>\nNo sessions recorded yet.")
            } else {
                format!("<b>{title}</b>")
            };
            self.client
                .send_message(chat_id, thread_id, reply_to, &html, title, markup.as_ref())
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
            let Some((chat_id, reply_to, thread_id)) = anchor_ids(anchor) else {
                return Ok(());
            };
            let title = if self.cfg.language == "zh" {
                "⚙️ 切换审批模式"
            } else {
                "⚙️ Approval Mode"
            };
            let make_btn = |mode: &str| {
                let active = current_mode == Some(mode);
                let label = if active {
                    format!("✓ {mode}")
                } else {
                    mode.to_owned()
                };
                let cb = self
                    .callback_tokens
                    .encode_session_action("sm", Some(mode), session_id);
                json!({ "text": label, "callback_data": cb })
            };
            let markup = json!({
                "inline_keyboard": [
                    [make_btn("default"), make_btn("auto")],
                    [make_btn("dont_ask"), make_btn("bypass")]
                ]
            });
            let html = format!("<b>{title}</b>");
            self.client
                .send_message(chat_id, thread_id, reply_to, &html, title, Some(&markup))
                .await?;
            Ok(())
        })
    }
}
