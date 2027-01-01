//! Inbound Telegram `getUpdates` parser: mentions, topics, media staging, and callbacks.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use feilian_config::ResolvedTelegramConfig;
use feilian_protocol::{Attachment, AttachmentKind};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::adapter::{
    CardActionKind, ChatKind, ConversationRef, InboundEvent, PlatformId, ReplyAnchor,
    SyncCardAnswer,
};
use crate::telegram::client::{BotIdentity, TelegramClient};

const MAX_CALLBACK_TOKENS: usize = 512;

/// Compact `< 64 byte` callback token map for Telegram `InlineKeyboardButton.callback_data`.
#[derive(Default)]
pub struct CallbackTokenStore {
    inner: Mutex<CallbackTokenState>,
}

#[derive(Default)]
struct CallbackTokenState {
    next_id: u64,
    sessions: HashMap<String, String>,
    order: VecDeque<String>,
}

impl CallbackTokenStore {
    pub fn encode_session_action(
        &self,
        prefix: &str,
        extra: Option<&str>,
        session_id: &str,
    ) -> String {
        let direct = match extra {
            Some(ex) => format!("{prefix}:{ex}:{session_id}"),
            None => format!("{prefix}:{session_id}"),
        };
        if direct.len() <= 64 {
            return direct;
        }
        let Ok(mut st) = self.inner.lock() else {
            return direct.chars().take(64).collect();
        };
        st.next_id = st.next_id.saturating_add(1);
        let tok = format!("t{}", st.next_id);
        st.sessions.insert(tok.clone(), session_id.to_owned());
        st.order.push_back(tok.clone());
        while st.order.len() > MAX_CALLBACK_TOKENS {
            if let Some(old) = st.order.pop_front() {
                st.sessions.remove(&old);
            }
        }
        match extra {
            Some(ex) => format!("{prefix}:{ex}:{tok}"),
            None => format!("{prefix}:{tok}"),
        }
    }

    pub fn resolve_session(&self, token_or_id: &str) -> String {
        if let Ok(st) = self.inner.lock()
            && let Some(full) = st.sessions.get(token_or_id)
        {
            return full.clone();
        }
        token_or_id.to_owned()
    }
}

fn parse_sender_identity(from: &Value) -> Option<(String, Vec<String>, String)> {
    let sender_id = from.get("id")?.as_i64()?.to_string();
    let username = from
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let aliases = collect_sender_aliases(&sender_id, username);
    let display_name = first_non_empty(&[
        from.get("first_name")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        username,
        &sender_id,
    ]);
    Some((sender_id, aliases, display_name))
}

fn is_topic_allowed(
    chat_kind: ChatKind,
    thread_id_num: Option<i64>,
    allowed_topics: &[String],
) -> bool {
    if chat_kind == ChatKind::Dm || allowed_topics.is_empty() {
        return true;
    }
    let key = thread_id_num
        .map(|id| id.to_string())
        .unwrap_or_else(|| "1".to_owned());
    allowed_topics.iter().any(|allowed| allowed == &key)
}

pub(super) async fn parse_message_update(
    update: &Value,
    update_id: i64,
    cfg: &ResolvedTelegramConfig,
    bot: &BotIdentity,
    client: &TelegramClient,
) -> Option<InboundEvent> {
    let msg = update.get("message")?;
    let from = msg.get("from")?;
    if from.get("is_bot").and_then(Value::as_bool) == Some(true) {
        return None;
    }

    let chat = msg.get("chat")?;
    let chat_id_num = chat.get("id")?.as_i64()?;
    let chat_type = chat
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("private");
    if chat_type == "channel" {
        return None;
    }

    let msg_id_num = msg.get("message_id")?.as_i64()?;
    let thread_id_num = msg.get("message_thread_id").and_then(Value::as_i64);
    let is_topic_flag = msg.get("is_topic_message").and_then(Value::as_bool) == Some(true);
    let chat_kind = classify_chat_kind(chat_type, is_topic_flag, thread_id_num);
    if !is_topic_allowed(chat_kind, thread_id_num, &cfg.allowed_topics) {
        return None;
    }

    let (sender_id, sender_aliases, sender_name) = parse_sender_identity(from)?;
    let (raw_text, entity_key) = extract_text_and_entity_key(msg);
    let entities = msg.get(entity_key).and_then(Value::as_array);
    let reply_to_bot = msg
        .pointer("/reply_to_message/from/id")
        .and_then(Value::as_i64)
        .is_some_and(|id| bot.id != 0 && id == bot.id);
    let analysis = analyze_mentions(raw_text, entities, &bot.username);

    if chat_kind != ChatKind::Dm && analysis.targets_other_bot {
        return None;
    }
    let bot_addressed = analysis.mentions_self || reply_to_bot;
    if chat_kind != ChatKind::Dm && cfg.mention_only_in_groups && !bot_addressed {
        return None;
    }

    let chat_id_str = chat_id_num.to_string();
    let (media_note, attachments) =
        stage_message_media(msg, &chat_id_str, msg_id_num, client).await;
    let combined = combine_text_and_media(&analysis.cleaned_text, media_note.as_deref());
    if combined.is_empty() && attachments.is_empty() {
        return None;
    }

    let scope_thread = compute_scope_thread(
        chat_kind,
        thread_id_num,
        &sender_id,
        cfg.group_sessions_per_user,
    );

    Some(InboundEvent::Message {
        event_id: format!("tg:{update_id}:{chat_id_num}:{msg_id_num}"),
        target: ConversationRef {
            platform: PlatformId::Telegram,
            account_id: account_id_str(bot),
            chat_id: chat_id_str.clone(),
            thread_id: scope_thread.clone(),
        },
        anchor: ReplyAnchor {
            chat_id: chat_id_str,
            reply_to_message_id: Some(msg_id_num.to_string()),
            reply_in_thread: chat_kind == ChatKind::Topic,
            scope_thread_id: scope_thread,
        },
        chat_kind,
        sender_id,
        sender_aliases,
        sender_name,
        text: combined,
        attachments,
        bot_mentioned: bot_addressed,
        new_topic_requested: false,
    })
}

pub(super) fn parse_callback_query(
    update: &Value,
    update_id: i64,
    cfg: &ResolvedTelegramConfig,
    bot: &BotIdentity,
    tokens: &Arc<CallbackTokenStore>,
) -> Option<(InboundEvent, String, oneshot::Receiver<SyncCardAnswer>)> {
    let cq = update.get("callback_query")?;
    let query_id = cq.get("id")?.as_str()?.to_owned();
    let from = cq.get("from")?;
    let (operator_id, operator_aliases, operator_name) = parse_sender_identity(from)?;

    let msg = cq.get("message")?;
    let chat = msg.get("chat")?;
    let chat_id_num = chat.get("id")?.as_i64()?;
    let chat_type = chat
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("private");
    let thread_id_num = msg.get("message_thread_id").and_then(Value::as_i64);
    let is_topic_flag = msg.get("is_topic_message").and_then(Value::as_bool) == Some(true);
    let chat_kind = classify_chat_kind(chat_type, is_topic_flag, thread_id_num);
    let message_id = msg
        .get("message_id")
        .and_then(Value::as_i64)
        .map(|id| id.to_string())
        .unwrap_or_default();

    let data = cq.get("data").and_then(Value::as_str)?;
    let action = parse_callback_data(data, tokens)?;
    let thread_scope = compute_scope_thread(
        chat_kind,
        thread_id_num,
        &operator_id,
        cfg.group_sessions_per_user,
    );
    let (tx, rx) = oneshot::channel();
    let event = InboundEvent::CardAction {
        event_id: format!("tgcq:{update_id}:{query_id}"),
        target: ConversationRef {
            platform: PlatformId::Telegram,
            account_id: account_id_str(bot),
            chat_id: chat_id_num.to_string(),
            thread_id: thread_scope,
        },
        chat_kind,
        message_id,
        operator_id,
        operator_aliases,
        operator_name,
        action,
        sync_reply: Some(tx),
    };
    Some((event, query_id, rx))
}

fn parse_callback_data(data: &str, tokens: &CallbackTokenStore) -> Option<CardActionKind> {
    let mut parts = data.splitn(3, ':');
    let kind = parts.next()?;
    match kind {
        "ea" => {
            let request_id = parts.next()?.parse::<u64>().ok()?;
            let flag = parts.next()?;
            Some(CardActionKind::ApprovalDecision {
                request_id,
                approved: flag == "1",
                preview: String::new(),
            })
        }
        "st" => {
            let rest = data.strip_prefix("st:")?;
            Some(CardActionKind::StopTurn {
                session_id: tokens.resolve_session(rest),
            })
        }
        "ss" => {
            let rest = data.strip_prefix("ss:")?;
            Some(CardActionKind::SelectSession {
                session_id: tokens.resolve_session(rest),
            })
        }
        "sm" => {
            let mode = parts.next()?.to_owned();
            let sess_tok = parts.next()?;
            Some(CardActionKind::SetMode {
                session_id: tokens.resolve_session(sess_tok),
                mode,
            })
        }
        _ => None,
    }
}

async fn stage_message_media(
    msg: &Value,
    chat_scope: &str,
    msg_id: i64,
    client: &TelegramClient,
) -> (Option<String>, Vec<Attachment>) {
    if let Some(photos) = msg.get("photo").and_then(Value::as_array)
        && let Some(best) = photos.iter().max_by_key(|p| {
            p.get("file_size")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| {
                    p.get("width").and_then(Value::as_u64).unwrap_or(0)
                        * p.get("height").and_then(Value::as_u64).unwrap_or(0)
                })
        })
        && let Some(file_id) = best.get("file_id").and_then(Value::as_str)
    {
        let size = best.get("file_size").and_then(Value::as_u64);
        let (note, att) = stage_attachment_note(
            client,
            "photo",
            AttachmentKind::Image,
            file_id,
            &format!("{msg_id}_photo.jpg"),
            chat_scope,
            size,
            Some("image/jpeg"),
            None,
        )
        .await;
        return (note, att.into_iter().collect());
    }

    for (key, default_ext, kind, default_mime) in [
        (
            "document",
            "bin",
            AttachmentKind::File,
            "application/octet-stream",
        ),
        ("voice", "ogg", AttachmentKind::Audio, "audio/ogg"),
        ("audio", "mp3", AttachmentKind::Audio, "audio/mpeg"),
        ("video", "mp4", AttachmentKind::Video, "video/mp4"),
    ] {
        if let Some(obj) = msg.get(key)
            && let Some(file_id) = obj.get("file_id").and_then(Value::as_str)
        {
            let fname = obj
                .get("file_name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!("{msg_id}_{s}"))
                .unwrap_or_else(|| format!("{msg_id}_{key}.{default_ext}"));
            let size = obj.get("file_size").and_then(Value::as_u64);
            let mime = obj
                .get("mime_type")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| crate::feishu::media::infer_mime_from_name(&fname))
                .or(Some(default_mime));
            let duration_ms = obj
                .get("duration")
                .and_then(Value::as_u64)
                .map(|secs| secs.saturating_mul(1000));
            let (note, att) = stage_attachment_note(
                client,
                key,
                kind,
                file_id,
                &fname,
                chat_scope,
                size,
                mime,
                duration_ms,
            )
            .await;
            return (note, att.into_iter().collect());
        }
    }

    if let Some(sticker) = msg.get("sticker") {
        let emoji = sticker.get("emoji").and_then(Value::as_str).unwrap_or("🙂");
        return (Some(format!("[Sticker: {emoji}]")), Vec::new());
    }
    (None, Vec::new())
}

#[allow(clippy::too_many_arguments)]
async fn stage_attachment_note(
    client: &TelegramClient,
    kind_label: &str,
    kind: AttachmentKind,
    file_id: &str,
    name: &str,
    chat_scope: &str,
    size: Option<u64>,
    mime_hint: Option<&str>,
    duration_ms: Option<u64>,
) -> (Option<String>, Option<Attachment>) {
    match client.stage_file(file_id, name, chat_scope, size).await {
        Ok(Some(path)) => {
            let mime_type = mime_hint
                .or_else(|| crate::feishu::media::infer_mime_from_name(name))
                .unwrap_or("application/octet-stream")
                .to_owned();
            let att = Attachment {
                kind,
                path: path.display().to_string(),
                mime_type,
                file_name: Some(name.to_owned()),
                size_bytes: size.or_else(|| std::fs::metadata(&path).ok().map(|m| m.len())),
                transcript: None,
                duration_ms,
            };
            (
                Some(format!("[Attached {kind_label}: {}]", path.display())),
                Some(att),
            )
        }
        Ok(None) => (
            Some(format!(
                "[Attached {kind_label}: skipped (>20 MB or unavailable)]"
            )),
            None,
        ),
        Err(_) => (
            Some(format!("[Attached {kind_label}: download failed]")),
            None,
        ),
    }
}

struct MentionAnalysis {
    cleaned_text: String,
    mentions_self: bool,
    targets_other_bot: bool,
}

fn analyze_mentions(
    raw: &str,
    entities: Option<&Vec<Value>>,
    bot_username: &str,
) -> MentionAnalysis {
    let mut mentions_self = false;
    let mut targets_other_bot = false;
    let mut out = raw.to_owned();

    if let Some(list) = entities {
        for ent in list {
            let etype = ent.get("type").and_then(Value::as_str).unwrap_or_default();
            let offset = ent.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let length = ent.get("length").and_then(Value::as_u64).unwrap_or(0) as usize;
            let Some(slice) = utf16_slice(raw, offset, length) else {
                continue;
            };
            if etype == "mention" {
                let handle = slice.trim_start_matches('@');
                if !bot_username.is_empty() && handle.eq_ignore_ascii_case(bot_username) {
                    mentions_self = true;
                    out = out.replace(&slice, "");
                } else if handle.to_ascii_lowercase().ends_with("bot") {
                    targets_other_bot = true;
                }
            } else if etype == "bot_command"
                && let Some((cmd, target)) = slice.split_once('@')
            {
                if !bot_username.is_empty() && target.eq_ignore_ascii_case(bot_username) {
                    mentions_self = true;
                    out = out.replacen(&slice, cmd, 1);
                } else {
                    targets_other_bot = true;
                }
            }
        }
    } else if !bot_username.is_empty() {
        let tag = format!("@{bot_username}");
        if raw.to_ascii_lowercase().contains(&tag.to_ascii_lowercase()) {
            mentions_self = true;
        }
    }

    let cleaned = out.split_whitespace().collect::<Vec<_>>().join(" ");
    MentionAnalysis {
        cleaned_text: cleaned,
        mentions_self,
        targets_other_bot,
    }
}

fn utf16_slice(text: &str, utf16_offset: usize, utf16_len: usize) -> Option<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = utf16_offset.checked_add(utf16_len)?;
    if end > units.len() {
        return None;
    }
    String::from_utf16(&units[utf16_offset..end]).ok()
}

pub(super) fn account_id_str(bot: &BotIdentity) -> String {
    if bot.id > 0 {
        bot.id.to_string()
    } else if !bot.username.is_empty() {
        bot.username.clone()
    } else {
        "telegram".to_owned()
    }
}

fn classify_chat_kind(chat_type: &str, is_topic: bool, thread_id: Option<i64>) -> ChatKind {
    if chat_type == "private" {
        if is_topic || thread_id.is_some() {
            ChatKind::Topic
        } else {
            ChatKind::Dm
        }
    } else if is_topic || thread_id.is_some() {
        ChatKind::Topic
    } else {
        ChatKind::Group
    }
}

fn compute_scope_thread(
    chat_kind: ChatKind,
    thread_id: Option<i64>,
    sender_id: &str,
    group_sessions_per_user: bool,
) -> String {
    match chat_kind {
        ChatKind::Dm => String::new(),
        ChatKind::Topic => thread_id.map(|id| id.to_string()).unwrap_or_default(),
        ChatKind::Group => {
            if group_sessions_per_user {
                format!("u:{sender_id}")
            } else {
                String::new()
            }
        }
    }
}

fn extract_text_and_entity_key(msg: &Value) -> (&str, &'static str) {
    if let Some(text) = msg.get("text").and_then(Value::as_str) {
        (text, "entities")
    } else if let Some(cap) = msg.get("caption").and_then(Value::as_str) {
        (cap, "caption_entities")
    } else {
        ("", "entities")
    }
}

fn combine_text_and_media(text: &str, media_note: Option<&str>) -> String {
    match (text.trim(), media_note) {
        ("", Some(m)) => m.to_owned(),
        (t, Some(m)) => format!("{t}\n\n{m}"),
        (t, None) => t.to_owned(),
    }
}

fn collect_sender_aliases(id: &str, username: &str) -> Vec<String> {
    let mut aliases = vec![id.to_owned()];
    if !username.is_empty() {
        let bare = username.trim_start_matches('@');
        aliases.push(bare.to_owned());
        aliases.push(format!("@{bare}"));
    }
    aliases
}

fn first_non_empty(candidates: &[&str]) -> String {
    candidates
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rewrites_self_bot_command_and_rejects_other_bot() {
        let self_cmd = "/compact@MyBot";
        let self_entities = vec![json!({
            "type": "bot_command",
            "offset": 0,
            "length": self_cmd.encode_utf16().count()
        })];
        let a = analyze_mentions(self_cmd, Some(&self_entities), "MyBot");
        assert!(a.mentions_self);
        assert!(!a.targets_other_bot);
        assert_eq!(a.cleaned_text, "/compact");

        let other_cmd = "/compact@OtherBot";
        let other_entities = vec![json!({
            "type": "bot_command",
            "offset": 0,
            "length": other_cmd.encode_utf16().count()
        })];
        let b = analyze_mentions(other_cmd, Some(&other_entities), "MyBot");
        assert!(b.targets_other_bot);
    }
}
