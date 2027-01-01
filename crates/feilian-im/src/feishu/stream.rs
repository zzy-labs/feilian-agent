//! Progressive CardKit v1 streaming and static Card 2.0 / text fallback driver.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::adapter::{ReplyAnchor, ReplyStream, ToolTimelineStatus};
use crate::chunking::chunk_markdown;
use crate::error::Result;
use crate::feishu::card_budget::{MAX_CARD_BYTES, prepare_card_markdown, split_markdown_for_cards};
use crate::feishu::card_builder::{
    EL_ACTION_BAR, EL_MD_BODY, EL_STATUS_PLACEHOLDER, EL_TOOLS_MD, build_close_streaming_settings,
    build_static_card, build_streaming_card, build_tool_panel, format_tool_timeline,
};
use crate::feishu::client::FeishuClient;

const CARDKIT_PERMISSION_DENIED: i64 = 200810;
const CARDKIT_BODY_TOO_LARGE: i64 = 200860;
const MAX_PENDING_REACTIONS: usize = 256;

pub(crate) type ReactionCache = Arc<Mutex<VecDeque<(String, String)>>>;

pub(crate) async fn mark_typing_reaction(
    client: &FeishuClient,
    cache: &ReactionCache,
    anchor: &ReplyAnchor,
    enabled: bool,
) {
    if !enabled {
        return;
    }
    let Some(msg_id) = anchor.reply_to_message_id.as_deref() else {
        return;
    };
    if !msg_id.starts_with("om_") {
        return;
    }
    let already_pending = cache
        .lock()
        .map(|guard| guard.iter().any(|(m, _)| m == msg_id))
        .unwrap_or(false);
    if already_pending {
        return;
    }
    if let Some(reaction_id) = client.add_reaction(msg_id, "Typing").await
        && let Ok(mut guard) = cache.lock()
        && !guard.iter().any(|(m, _)| m == msg_id)
    {
        if guard.len() >= MAX_PENDING_REACTIONS {
            guard.pop_front();
        }
        guard.push_back((msg_id.to_owned(), reaction_id));
    }
}

pub(crate) async fn finish_typing_reaction(
    client: &FeishuClient,
    cache: &ReactionCache,
    anchor: &ReplyAnchor,
    enabled: bool,
    is_error: bool,
) {
    if !enabled {
        return;
    }
    let Some(msg_id) = anchor.reply_to_message_id.as_deref() else {
        return;
    };
    if !msg_id.starts_with("om_") {
        return;
    }
    let pending_id = cache.lock().ok().and_then(|guard| {
        guard
            .iter()
            .find(|(m, _)| m == msg_id)
            .map(|(_, r)| r.clone())
    });
    if let Some(rid) = pending_id {
        if !client.delete_reaction(msg_id, &rid).await {
            // Avoid stacking CrossMark onto a stuck Typing badge if deletion failed.
            return;
        }
        if let Ok(mut guard) = cache.lock() {
            guard.retain(|(m, _)| m != msg_id);
        }
    }
    if is_error {
        let _ = client.add_reaction(msg_id, "CrossMark").await;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamMode {
    Idle,
    CardKit,
    StaticPatch,
    PlainText,
    Closed,
}

#[derive(Debug, Clone)]
pub struct FeishuStreamConfig {
    pub streaming: bool,
    pub show_thinking: bool,
    pub show_tool_timeline: bool,
    pub throttle: Duration,
    pub typing_reaction: bool,
    pub lang: String,
    pub session_id: String,
    pub thread_id: String,
}

pub struct FeishuReplyStream {
    client: FeishuClient,
    anchor: ReplyAnchor,
    cfg: FeishuStreamConfig,
    mode: StreamMode,
    card_id: Option<String>,
    message_id: Option<String>,
    sequence: u64,
    status_deleted: bool,
    panel_inserted: bool,
    buffer: String,
    tools: Vec<(String, ToolTimelineStatus)>,
    last_flush: Instant,
    pending_reactions: ReactionCache,
}

impl FeishuReplyStream {
    pub fn new(
        client: FeishuClient,
        anchor: ReplyAnchor,
        cfg: FeishuStreamConfig,
        pending_reactions: ReactionCache,
    ) -> Self {
        Self {
            client,
            anchor,
            cfg,
            mode: StreamMode::Idle,
            card_id: None,
            message_id: None,
            sequence: 0,
            status_deleted: false,
            panel_inserted: false,
            buffer: String::new(),
            tools: Vec::new(),
            last_flush: Instant::now(),
            pending_reactions,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    async fn ensure_typing_reaction(&mut self) {
        mark_typing_reaction(
            &self.client,
            &self.pending_reactions,
            &self.anchor,
            self.cfg.typing_reaction,
        )
        .await;
    }

    async fn clear_typing_reaction(&mut self, is_error: bool) {
        finish_typing_reaction(
            &self.client,
            &self.pending_reactions,
            &self.anchor,
            self.cfg.typing_reaction,
            is_error,
        )
        .await;
    }

    async fn ensure_started(&mut self) {
        if self.mode != StreamMode::Idle {
            return;
        }
        self.ensure_typing_reaction().await;
        if self.cfg.streaming && self.try_open_cardkit().await {
            return;
        }
        if self.try_open_static_card().await {
            return;
        }
        self.mode = StreamMode::PlainText;
    }

    async fn try_open_cardkit(&mut self) -> bool {
        let initial = build_streaming_card(
            &self.cfg.session_id,
            &self.anchor.chat_id,
            &self.cfg.thread_id,
            &self.cfg.lang,
            self.cfg.show_thinking,
        );
        let Ok(card_id) = self.client.cardkit_create(&initial).await else {
            return false;
        };
        let card_ref = json!({ "type": "card", "data": { "card_id": card_id } }).to_string();
        match self
            .client
            .send_message_or_reply(&self.anchor, "interactive", &card_ref)
            .await
        {
            Ok(msg_id) => {
                self.card_id = Some(card_id);
                self.message_id = Some(msg_id);
                self.mode = StreamMode::CardKit;
                self.last_flush = Instant::now();
                true
            }
            Err(_) => false,
        }
    }

    async fn try_open_static_card(&mut self) -> bool {
        let status = match (self.cfg.lang.as_str(), self.cfg.show_thinking) {
            ("zh", true) => "🤔 正在思考...",
            ("zh", false) => "⏳ 处理中...",
            (_, true) => "🤔 Thinking...",
            (_, false) => "⏳ Working...",
        };
        let card = build_static_card(
            status,
            None,
            "blue",
            None,
            Some((
                &self.cfg.session_id,
                &self.anchor.chat_id,
                &self.cfg.thread_id,
                &self.cfg.lang,
            )),
        );
        match self
            .client
            .send_message_or_reply(&self.anchor, "interactive", &card.to_string())
            .await
        {
            Ok(msg_id) => {
                self.message_id = Some(msg_id);
                self.mode = StreamMode::StaticPatch;
                self.last_flush = Instant::now();
                true
            }
            Err(_) => false,
        }
    }

    async fn flush_incremental(&mut self) {
        self.ensure_started().await;
        match self.mode {
            StreamMode::CardKit => self.flush_cardkit_incremental().await,
            StreamMode::StaticPatch => self.flush_static_patch(false, false, false).await,
            StreamMode::Idle | StreamMode::PlainText | StreamMode::Closed => {}
        }
    }

    async fn flush_cardkit_incremental(&mut self) {
        let Some(card_id) = self.card_id.clone() else {
            return;
        };
        if !self.status_deleted && !self.buffer.trim().is_empty() {
            let seq = self.next_seq();
            if self
                .client
                .cardkit_delete_element(&card_id, EL_STATUS_PLACEHOLDER, seq)
                .await
                .is_ok()
            {
                self.status_deleted = true;
            }
        }
        self.sync_tool_panel(&card_id).await;
        if self.buffer.trim().is_empty() {
            return;
        }
        let body = prepare_card_markdown(&self.buffer);
        if body.len() > MAX_CARD_BYTES {
            self.last_flush = Instant::now();
            return;
        }
        let seq = self.next_seq();
        match self
            .client
            .cardkit_put_content(&card_id, EL_MD_BODY, &body, seq)
            .await
        {
            Ok(()) => self.last_flush = Instant::now(),
            Err(crate::error::ImError::PlatformApi { code, .. })
                if code == CARDKIT_PERMISSION_DENIED || code == CARDKIT_BODY_TOO_LARGE =>
            {
                self.mode = StreamMode::StaticPatch;
                self.flush_static_patch(false, false, false).await;
            }
            Err(_) => {}
        }
    }

    async fn sync_tool_panel(&mut self, card_id: &str) {
        if !self.cfg.show_tool_timeline || self.tools.is_empty() {
            return;
        }
        let tools_md = format_tool_timeline(&self.tools);
        if !self.panel_inserted {
            let panel = build_tool_panel(&tools_md, false, &self.cfg.lang);
            let seq = self.next_seq();
            if self
                .client
                .cardkit_insert_before(card_id, EL_MD_BODY, &panel, seq)
                .await
                .is_ok()
            {
                self.panel_inserted = true;
            }
        } else {
            let seq = self.next_seq();
            let _ = self
                .client
                .cardkit_put_content(card_id, EL_TOOLS_MD, &tools_md, seq)
                .await;
        }
    }

    async fn flush_static_patch(&mut self, is_final: bool, is_error: bool, cancelled: bool) {
        let Some(msg_id) = self.message_id.clone() else {
            return;
        };
        let rendered = self.format_with_tools(&self.buffer, cancelled);
        let chunks = split_markdown_for_cards(&rendered, MAX_CARD_BYTES);
        let first = chunks.first().map(String::as_str).unwrap_or(" ");
        let template = if is_error {
            "red"
        } else if cancelled {
            "grey"
        } else {
            "blue"
        };
        let stop_bar = (!is_final).then_some((
            self.cfg.session_id.as_str(),
            self.anchor.chat_id.as_str(),
            self.cfg.thread_id.as_str(),
            self.cfg.lang.as_str(),
        ));
        let card = build_static_card(first, None, template, None, stop_bar);
        let _ = self
            .client
            .patch_message_card(&msg_id, &card.to_string())
            .await;
        self.last_flush = Instant::now();

        if is_final && chunks.len() > 1 {
            for (idx, chunk) in chunks.iter().enumerate().skip(1) {
                let title = format!("Reply (part {}/{})", idx + 1, chunks.len());
                let extra = build_static_card(chunk, Some(&title), template, None, None);
                let _ = self
                    .client
                    .send_message_or_reply(&self.anchor, "interactive", &extra.to_string())
                    .await;
            }
        }
    }

    fn format_with_tools(&self, text: &str, cancelled: bool) -> String {
        let mut out = String::new();
        if self.cfg.show_tool_timeline && !self.tools.is_empty() {
            out.push_str(&format_tool_timeline(&self.tools));
            if !text.trim().is_empty() {
                out.push_str("\n\n---\n\n");
            }
        }
        out.push_str(text);
        if cancelled {
            let notice = if self.cfg.lang == "zh" {
                "🛑 已由用户中止。"
            } else {
                "🛑 [Stopped by user]"
            };
            if !out.trim().is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(notice);
        }
        out
    }

    async fn finish_cardkit(&mut self, final_text: &str, cancelled: bool) -> Result<()> {
        let Some(card_id) = self.card_id.clone() else {
            return Ok(());
        };
        let full = if cancelled {
            let suffix = if self.cfg.lang == "zh" {
                "\n\n> 🛑 已由用户中止"
            } else {
                "\n\n> 🛑 Stopped by user"
            };
            format!("{final_text}{suffix}")
        } else {
            final_text.to_owned()
        };
        let parts = split_markdown_for_cards(&full, MAX_CARD_BYTES);
        let first = parts.first().map(String::as_str).unwrap_or(" ");

        if !self.status_deleted {
            let seq = self.next_seq();
            let _ = self
                .client
                .cardkit_delete_element(&card_id, EL_STATUS_PLACEHOLDER, seq)
                .await;
            self.status_deleted = true;
        }
        self.sync_tool_panel(&card_id).await;
        let seq = self.next_seq();
        let _ = self
            .client
            .cardkit_put_content(&card_id, EL_MD_BODY, first, seq)
            .await;
        let seq = self.next_seq();
        let _ = self
            .client
            .cardkit_delete_element(&card_id, EL_ACTION_BAR, seq)
            .await;

        let seq = self.next_seq();
        let settings = build_close_streaming_settings(first, &self.cfg.lang);
        let _ = self
            .client
            .cardkit_patch_settings(&card_id, &settings, seq)
            .await;

        if parts.len() > 1 {
            for (idx, part) in parts.iter().enumerate().skip(1) {
                let title = format!("Reply (part {}/{})", idx + 1, parts.len());
                let card = build_static_card(part, Some(&title), "blue", None, None);
                let _ = self
                    .client
                    .send_message_or_reply(&self.anchor, "interactive", &card.to_string())
                    .await;
            }
        }
        Ok(())
    }
}

impl ReplyStream for FeishuReplyStream {
    fn on_text_delta<'a>(
        &'a mut self,
        delta: &'a str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if self.mode == StreamMode::Closed {
                return;
            }
            self.buffer.push_str(delta);
            if self.mode == StreamMode::Idle && !self.buffer.trim().is_empty() {
                self.flush_incremental().await;
                return;
            }
            if self.last_flush.elapsed() >= self.cfg.throttle {
                self.flush_incremental().await;
            }
        })
    }

    fn on_tool_event<'a>(
        &'a mut self,
        name: &'a str,
        status: ToolTimelineStatus,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if self.mode == StreamMode::Closed {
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

            if self.mode == StreamMode::Idle || self.last_flush.elapsed() >= self.cfg.throttle {
                self.flush_incremental().await;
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
            if self.mode == StreamMode::Closed {
                return Ok(());
            }
            if !final_text.is_empty() {
                self.buffer = final_text.to_owned();
            }
            self.clear_typing_reaction(is_error).await;

            if self.mode == StreamMode::Idle && self.buffer.trim().is_empty() && !cancelled {
                self.mode = StreamMode::Closed;
                return Ok(());
            }

            if self.mode == StreamMode::Idle {
                let text = self.buffer.clone();
                if self.try_open_static_card().await {
                    self.flush_static_patch(true, is_error, cancelled).await;
                    self.mode = StreamMode::Closed;
                    return Ok(());
                }
                for chunk in chunk_markdown(&text, 16_000) {
                    let content = json!({ "text": chunk }).to_string();
                    self.client
                        .send_message_or_reply(&self.anchor, "text", &content)
                        .await?;
                }
                self.mode = StreamMode::Closed;
                return Ok(());
            }

            let text = self.buffer.clone();
            match self.mode {
                StreamMode::CardKit => self.finish_cardkit(&text, cancelled).await?,
                StreamMode::StaticPatch => self.flush_static_patch(true, is_error, cancelled).await,
                StreamMode::PlainText | StreamMode::Idle | StreamMode::Closed => {
                    let rendered = self.format_with_tools(&text, cancelled);
                    for chunk in chunk_markdown(&rendered, 16_000) {
                        let content = json!({ "text": chunk }).to_string();
                        self.client
                            .send_message_or_reply(&self.anchor, "text", &content)
                            .await?;
                    }
                }
            }
            self.mode = StreamMode::Closed;
            Ok(())
        })
    }
}
