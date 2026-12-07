//! Progressive Telegram draft streaming, typing keepalive, and UTF-16 chunk delivery.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::watch;

use crate::adapter::{ReplyAnchor, ReplyStream, ToolTimelineStatus};
use crate::error::Result;
use crate::telegram::client::TelegramClient;
use crate::telegram::inbound::CallbackTokenStore;
use crate::telegram::markdown::{
    TELEGRAM_MAX_UTF16_LEN, chunk_telegram_markdown, markdown_to_telegram_html,
    strip_markdown_plain, truncate_utf16_preview,
};

const MAX_ACTIVE_REACTIONS: usize = 256;
const TYPING_KEEPALIVE_SECS: u64 = 4;

pub(crate) type TelegramReactionCache = Arc<Mutex<VecDeque<(i64, i64)>>>;

pub(crate) async fn mark_telegram_processing(
    client: &TelegramClient,
    cache: &TelegramReactionCache,
    chat_id: i64,
    msg_id: Option<i64>,
    thread_id: Option<i64>,
    reaction_emoji: Option<&str>,
    typing_enabled: bool,
) {
    if let (Some(emoji), Some(mid)) = (reaction_emoji, msg_id) {
        let already = cache
            .lock()
            .map(|guard| guard.iter().any(|&(c, m)| c == chat_id && m == mid))
            .unwrap_or(false);
        if !already
            && client.set_message_reaction(chat_id, mid, Some(emoji)).await
            && let Ok(mut guard) = cache.lock()
            && !guard.iter().any(|&(c, m)| c == chat_id && m == mid)
        {
            if guard.len() >= MAX_ACTIVE_REACTIONS {
                guard.pop_front();
            }
            guard.push_back((chat_id, mid));
        }
    }
    if typing_enabled {
        let _ = client.send_chat_action(chat_id, thread_id, "typing").await;
    }
}

pub(crate) async fn finish_telegram_processing(
    client: &TelegramClient,
    cache: &TelegramReactionCache,
    chat_id: i64,
    msg_id: Option<i64>,
    reaction_enabled: bool,
    is_error: bool,
) {
    if !reaction_enabled {
        return;
    }
    let Some(mid) = msg_id else {
        return;
    };
    let was_active = cache
        .lock()
        .map(|mut guard| {
            let had = guard.iter().any(|&(c, m)| c == chat_id && m == mid);
            guard.retain(|&(c, m)| !(c == chat_id && m == mid));
            had
        })
        .unwrap_or(false);

    if is_error {
        let _ = client.set_message_reaction(chat_id, mid, Some("😱")).await;
    } else if was_active {
        let _ = client.set_message_reaction(chat_id, mid, None).await;
    }
}

#[derive(Debug, Clone)]
pub struct TelegramStreamConfig {
    pub streaming: bool,
    pub throttle: Duration,
    pub typing_indicator: bool,
    pub reaction_on_receive: bool,
    pub processing_reaction: String,
    pub lang: String,
    pub session_id: String,
    pub thread_id: Option<i64>,
}

pub struct TelegramReplyStream {
    client: TelegramClient,
    anchor: ReplyAnchor,
    chat_id: i64,
    reply_to_msg_id: Option<i64>,
    cfg: TelegramStreamConfig,
    tokens: Arc<CallbackTokenStore>,
    reactions: TelegramReactionCache,
    draft_message_id: Option<i64>,
    buffer: String,
    tools: Vec<(String, ToolTimelineStatus)>,
    last_flush: Instant,
    closed: bool,
    typing_stop_tx: Option<watch::Sender<bool>>,
}

impl Drop for TelegramReplyStream {
    fn drop(&mut self) {
        if let Some(tx) = self.typing_stop_tx.take() {
            let _ = tx.send(true);
        }
    }
}

impl TelegramReplyStream {
    pub(crate) fn new(
        client: TelegramClient,
        anchor: ReplyAnchor,
        chat_id: i64,
        reply_to_msg_id: Option<i64>,
        cfg: TelegramStreamConfig,
        tokens: Arc<CallbackTokenStore>,
        reactions: TelegramReactionCache,
    ) -> Self {
        let typing_stop_tx = if cfg.typing_indicator {
            let (tx, mut rx) = watch::channel(false);
            let client_bg = client.clone();
            let thread_id = cfg.thread_id;
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(TYPING_KEEPALIVE_SECS));
                ticker.tick().await;
                loop {
                    if *rx.borrow() {
                        break;
                    }
                    tokio::select! {
                        changed = rx.changed() => {
                            if changed.is_err() || *rx.borrow() {
                                break;
                            }
                        }
                        _ = ticker.tick() => {
                            let _ = client_bg.send_chat_action(chat_id, thread_id, "typing").await;
                        }
                    }
                }
            });
            Some(tx)
        } else {
            None
        };

        let last_flush = Instant::now()
            .checked_sub(cfg.throttle)
            .unwrap_or_else(Instant::now);

        Self {
            client,
            anchor,
            chat_id,
            reply_to_msg_id,
            cfg,
            tokens,
            reactions,
            draft_message_id: None,
            buffer: String::new(),
            tools: Vec::new(),
            last_flush,
            closed: false,
            typing_stop_tx,
        }
    }

    fn stop_markup(&self) -> Value {
        let label = if self.cfg.lang == "zh" {
            "⏹️ 停止"
        } else {
            "⏹️ Stop"
        };
        let cb = self
            .tokens
            .encode_session_action("st", None, &self.cfg.session_id);
        json!({
            "inline_keyboard": [[{ "text": label, "callback_data": cb }]]
        })
    }

    fn format_draft_markdown(&self) -> String {
        let mut out = String::new();
        if !self.tools.is_empty() {
            for (name, status) in &self.tools {
                let icon = match status {
                    ToolTimelineStatus::Running => "⏳",
                    ToolTimelineStatus::Done => "✅",
                    ToolTimelineStatus::Failed => "❌",
                };
                out.push_str(&format!("{icon} `{name}`\n"));
            }
            if !self.buffer.trim().is_empty() {
                out.push('\n');
            }
        }
        if self.buffer.trim().is_empty() {
            let status = if self.cfg.lang == "zh" {
                "🤔 正在思考..."
            } else {
                "🤔 Thinking..."
            };
            out.push_str(status);
        } else {
            out.push_str(&self.buffer);
        }
        truncate_utf16_preview(&out, 3600)
    }

    async fn flush_draft(&mut self) {
        if self.closed || !self.cfg.streaming {
            return;
        }
        mark_telegram_processing(
            &self.client,
            &self.reactions,
            self.chat_id,
            self.reply_to_msg_id,
            self.cfg.thread_id,
            self.cfg
                .reaction_on_receive
                .then_some(self.cfg.processing_reaction.as_str()),
            false,
        )
        .await;

        let raw = self.format_draft_markdown();
        let html = markdown_to_telegram_html(&raw);
        let plain = strip_markdown_plain(&raw);
        let markup = self.stop_markup();

        if let Some(mid) = self.draft_message_id {
            let _ = self
                .client
                .edit_message_text(self.chat_id, mid, &html, &plain, Some(&markup))
                .await;
            self.last_flush = Instant::now();
        } else if let Ok(mid) = self
            .client
            .send_message(
                self.chat_id,
                self.cfg.thread_id,
                self.reply_to_msg_id,
                &html,
                &plain,
                Some(&markup),
            )
            .await
        {
            self.draft_message_id = Some(mid);
            self.last_flush = Instant::now();
        }
        let _ = &self.anchor;
    }
}

impl ReplyStream for TelegramReplyStream {
    fn on_text_delta<'a>(
        &'a mut self,
        delta: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if self.closed {
                return;
            }
            self.buffer.push_str(delta);
            if !self.cfg.streaming {
                return;
            }
            if (self.draft_message_id.is_none() && !self.buffer.trim().is_empty())
                || self.last_flush.elapsed() >= self.cfg.throttle
            {
                self.flush_draft().await;
            }
        })
    }

    fn on_tool_event<'a>(
        &'a mut self,
        name: &'a str,
        status: ToolTimelineStatus,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if self.closed {
                return;
            }
            if status == ToolTimelineStatus::Running {
                self.tools.push((name.to_owned(), status));
            } else if let Some(entry) = self
                .tools
                .iter_mut()
                .rev()
                .find(|(n, st)| n == name && *st == ToolTimelineStatus::Running)
            {
                entry.1 = status;
            } else {
                self.tools.push((name.to_owned(), status));
            }
            if self.cfg.streaming
                && (self.draft_message_id.is_none()
                    || self.last_flush.elapsed() >= self.cfg.throttle)
            {
                self.flush_draft().await;
            }
        })
    }

    fn finish<'a>(
        &'a mut self,
        final_text: &'a str,
        is_error: bool,
        cancelled: bool,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            if self.closed {
                return Ok(());
            }
            self.closed = true;
            if let Some(tx) = self.typing_stop_tx.take() {
                let _ = tx.send(true);
            }
            finish_telegram_processing(
                &self.client,
                &self.reactions,
                self.chat_id,
                self.reply_to_msg_id,
                self.cfg.reaction_on_receive,
                is_error,
            )
            .await;

            if !final_text.is_empty() {
                self.buffer = final_text.to_owned();
            }
            if self.draft_message_id.is_none() && self.buffer.trim().is_empty() && !cancelled {
                return Ok(());
            }

            let mut full = String::new();
            if !self.tools.is_empty() && (self.draft_message_id.is_some() || is_error) {
                for (name, status) in &self.tools {
                    let icon = match status {
                        ToolTimelineStatus::Running => "⏳",
                        ToolTimelineStatus::Done => "✅",
                        ToolTimelineStatus::Failed => "❌",
                    };
                    full.push_str(&format!("{icon} `{name}`\n"));
                }
                if !self.buffer.trim().is_empty() {
                    full.push('\n');
                }
            }
            full.push_str(&self.buffer);
            if cancelled {
                let suffix = if self.cfg.lang == "zh" {
                    "\n\n> 🛑 已由用户中止"
                } else {
                    "\n\n> 🛑 Stopped by user"
                };
                full.push_str(suffix);
            }

            let chunks = chunk_telegram_markdown(&full, TELEGRAM_MAX_UTF16_LEN);
            let clear_markup = json!({ "inline_keyboard": [] });

            let mut iter = chunks.into_iter();
            if let (Some(mid), Some(first)) = (self.draft_message_id, iter.next()) {
                let html = markdown_to_telegram_html(&first);
                let plain = strip_markdown_plain(&first);
                self.client
                    .edit_message_text(self.chat_id, mid, &html, &plain, Some(&clear_markup))
                    .await?;
            } else if let Some(first) = iter.next() {
                let html = markdown_to_telegram_html(&first);
                let plain = strip_markdown_plain(&first);
                self.client
                    .send_message(
                        self.chat_id,
                        self.cfg.thread_id,
                        self.reply_to_msg_id,
                        &html,
                        &plain,
                        None,
                    )
                    .await?;
            }

            for chunk in iter {
                let html = markdown_to_telegram_html(&chunk);
                let plain = strip_markdown_plain(&chunk);
                self.client
                    .send_message(self.chat_id, self.cfg.thread_id, None, &html, &plain, None)
                    .await?;
            }
            Ok(())
        })
    }
}
