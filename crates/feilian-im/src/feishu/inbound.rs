//! Inbound Feishu message, media, mixed-post, and card action parsing helpers.

use std::collections::HashMap;

use feilian_protocol::Attachment;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::adapter::{
    CardActionKind, ChatKind, ConversationRef, InboundEvent, PlatformId, ReplyAnchor,
    SyncCardAnswer,
};
use crate::feishu::FeishuAdapter;
use crate::feishu::media::{
    FeishuMediaItem, MAX_FEISHU_MEDIA_BYTES, sniff_mime_and_ext, stage_media_bytes,
};

struct ExtractedContent {
    text: String,
    media: Vec<FeishuMediaItem>,
    post_bot_mentioned: bool,
}

impl FeishuAdapter {
    pub(super) async fn dispatch_message_envelope(
        &self,
        raw: &Value,
        ingress: &mpsc::Sender<InboundEvent>,
    ) {
        let sender_type = raw
            .pointer("/event/sender/sender_type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if sender_type == "app" {
            return;
        }

        let Some(message) = raw.get("event").and_then(|e| e.get("message")) else {
            return;
        };
        let chat_id = str_at(message, "/chat_id");
        if chat_id.is_empty() {
            return;
        }
        let raw_chat_type = str_at(message, "/chat_type");
        let thread_id = str_at(message, "/thread_id");
        let root_id = str_at(message, "/root_id");
        let message_id = str_at(message, "/message_id");
        let chat_mode = if raw_chat_type != "p2p" && (!thread_id.is_empty() || !root_id.is_empty())
        {
            Some("topic".to_owned())
        } else if raw_chat_type != "p2p" {
            self.client.chat_mode(&chat_id).await
        } else {
            None
        };
        let chat_kind =
            classify_chat_kind(&raw_chat_type, chat_mode.as_deref(), &thread_id, &root_id);

        let sender_open = str_at(raw, "/event/sender/sender_id/open_id");
        let sender_user = str_at(raw, "/event/sender/sender_id/user_id");
        let sender_union = str_at(raw, "/event/sender/sender_id/union_id");
        let primary_sender = first_non_empty(&[&sender_open, &sender_user, &sender_union]);
        if primary_sender.is_empty() {
            return;
        }
        let bot_open_id = self
            .identity
            .lock()
            .map(|id| id.open_id.clone())
            .unwrap_or_default();
        let mentions = parse_mentions(message.get("mentions"), &bot_open_id);
        let msg_type = str_at(message, "/message_type");
        let raw_content = str_at(message, "/content");
        let extracted = extract_message_content(&msg_type, &raw_content, &bot_open_id);
        let cleaned_text = clean_mentions(&extracted.text, &mentions);
        let bot_mentioned = mentions.iter().any(|m| m.is_bot) || extracted.post_bot_mentioned;

        if chat_kind != ChatKind::Dm && self.cfg.mention_only_in_groups && !bot_mentioned {
            return;
        }

        let (text_body, new_topic_requested) = strip_new_topic_trigger(&cleaned_text);
        let (attachments, media_notes) = self
            .download_and_stage_media(&chat_id, &message_id, &extracted.media)
            .await;
        let final_text = append_media_notes(&text_body, &media_notes);
        if final_text.is_empty() && attachments.is_empty() {
            return;
        }

        let scope_thread = compute_session_thread_scope(
            chat_kind,
            &thread_id,
            &root_id,
            &primary_sender,
            self.cfg.group_sessions_per_user,
        );
        let event_id = first_non_empty(&[&str_at(raw, "/header/event_id"), &message_id]);
        let sender_aliases = collect_non_empty(&[&sender_open, &sender_user, &sender_union]);

        let event = InboundEvent::Message {
            event_id,
            target: ConversationRef {
                platform: PlatformId::Feishu,
                account_id: self.cfg.app_id.clone(),
                chat_id: chat_id.clone(),
                thread_id: scope_thread.clone(),
            },
            anchor: ReplyAnchor {
                chat_id,
                reply_to_message_id: (!message_id.is_empty()).then_some(message_id),
                reply_in_thread: chat_kind == ChatKind::Topic,
                scope_thread_id: scope_thread,
            },
            chat_kind,
            sender_id: primary_sender.clone(),
            sender_aliases,
            sender_name: primary_sender,
            text: final_text,
            attachments,
            bot_mentioned,
            new_topic_requested,
        };
        let _ = ingress.send(event).await;
    }

    async fn download_and_stage_media(
        &self,
        chat_id: &str,
        message_id: &str,
        items: &[FeishuMediaItem],
    ) -> (Vec<Attachment>, Vec<String>) {
        let mut attachments = Vec::new();
        let mut notes = Vec::new();
        if items.is_empty() {
            return (attachments, notes);
        }
        let staging_root = self.cfg.home.join("im-staging");
        for (idx, item) in items.iter().enumerate() {
            if message_id.is_empty() {
                notes.push(format!("[Attached {}: missing message id]", item.label()));
                continue;
            }
            let fetched = self
                .client
                .download_message_resource(
                    message_id,
                    item.file_key(),
                    item.resource_type(),
                    MAX_FEISHU_MEDIA_BYTES,
                )
                .await;
            let (bytes, content_type) = match fetched {
                Ok(pair) => pair,
                Err(err) => {
                    tracing::warn!(
                        message_id = %message_id,
                        label = item.label(),
                        error = %err,
                        "feishu media download failed"
                    );
                    notes.push(format!("[Attached {}: download failed]", item.label()));
                    continue;
                }
            };
            let kind = item.attachment_kind();
            let (mime_type, ext) =
                sniff_mime_and_ext(content_type.as_deref(), &bytes, item.file_name(), kind);
            let staged = stage_media_bytes(
                &staging_root,
                chat_id,
                message_id,
                idx,
                item.file_name(),
                &ext,
                &bytes,
            )
            .await;
            match staged {
                Ok(path) => {
                    attachments.push(Attachment {
                        kind,
                        path: path.display().to_string(),
                        mime_type,
                        file_name: item
                            .file_name()
                            .map(ToOwned::to_owned)
                            .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned())),
                        size_bytes: Some(bytes.len() as u64),
                        transcript: None,
                        duration_ms: item.duration_ms(),
                    });
                }
                Err(err) => {
                    tracing::warn!(error = %err, "feishu media staging write failed");
                    notes.push(format!("[Attached {}: staging failed]", item.label()));
                }
            }
        }
        (attachments, notes)
    }

    pub(super) fn parse_card_action(
        &self,
        raw: &Value,
    ) -> Option<(InboundEvent, oneshot::Receiver<SyncCardAnswer>)> {
        let event = raw.get("event")?;
        let operator = event.get("operator")?;
        let op_open = str_at(operator, "/open_id");
        let op_user = str_at(operator, "/user_id");
        let op_union = str_at(operator, "/union_id");
        let operator_id = first_non_empty(&[&op_open, &op_user, &op_union]);
        if operator_id.is_empty() {
            return None;
        }

        let context = event.get("context")?;
        let chat_id = str_at(context, "/open_chat_id");
        let message_id = str_at(context, "/open_message_id");
        if chat_id.is_empty() {
            return None;
        }
        let val = parse_action_value(event.pointer("/action/value"))?;
        let kind_str = val.get("feilian_action")?.as_str()?;
        let val_chat = val
            .get("chat_id")
            .and_then(Value::as_str)
            .unwrap_or(&chat_id);
        if val_chat != chat_id {
            return None;
        }
        let thread_id = val
            .get("thread_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        let action = match kind_str {
            "approval" => CardActionKind::ApprovalDecision {
                request_id: val.get("request_id")?.as_u64()?,
                approved: val.get("approved")?.as_bool()?,
                preview: val
                    .get("preview")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            "stop_turn" => CardActionKind::StopTurn {
                session_id: val.get("session_id")?.as_str()?.to_owned(),
            },
            "select_session" => CardActionKind::SelectSession {
                session_id: val.get("session_id")?.as_str()?.to_owned(),
            },
            "set_mode" => CardActionKind::SetMode {
                session_id: val.get("session_id")?.as_str()?.to_owned(),
                mode: val.get("mode")?.as_str()?.to_owned(),
            },
            _ => return None,
        };

        let event_id = first_non_empty(&[
            &str_at(raw, "/header/event_id"),
            &format!("card:{message_id}:{}", str_at(event, "/token")),
        ]);
        let (tx, rx) = oneshot::channel();
        let inbound = InboundEvent::CardAction {
            event_id,
            target: ConversationRef {
                platform: PlatformId::Feishu,
                account_id: self.cfg.app_id.clone(),
                chat_id,
                thread_id,
            },
            chat_kind: ChatKind::Group,
            message_id,
            operator_id: operator_id.clone(),
            operator_aliases: collect_non_empty(&[&op_open, &op_user, &op_union]),
            operator_name: operator_id,
            action,
            sync_reply: Some(tx),
        };
        Some((inbound, rx))
    }
}

#[derive(Debug, Clone)]
struct MentionRef {
    key: String,
    name: String,
    is_bot: bool,
}

fn parse_mentions(mentions_val: Option<&Value>, bot_open_id: &str) -> Vec<MentionRef> {
    let Some(arr) = mentions_val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let key = item.get("key")?.as_str()?.to_owned();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let open_id = item
                .pointer("/id/open_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(MentionRef {
                key,
                name,
                is_bot: !bot_open_id.is_empty() && open_id == bot_open_id,
            })
        })
        .collect()
}

fn clean_mentions(text: &str, mentions: &[MentionRef]) -> String {
    let mut out = text.to_owned();
    for m in mentions {
        if m.is_bot {
            out = out.replace(&m.key, "");
        } else if !m.name.is_empty() {
            out = out.replace(&m.key, &format!("@{}", m.name));
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_message_content(
    msg_type: &str,
    raw_content: &str,
    bot_open_id: &str,
) -> ExtractedContent {
    let Ok(parsed) = serde_json::from_str::<Value>(raw_content) else {
        return ExtractedContent {
            text: raw_content.to_owned(),
            media: Vec::new(),
            post_bot_mentioned: false,
        };
    };
    match msg_type {
        "text" => ExtractedContent {
            text: opt_non_empty(&parsed, "text").unwrap_or_default(),
            media: Vec::new(),
            post_bot_mentioned: false,
        },
        "image" => ExtractedContent {
            text: String::new(),
            media: opt_non_empty(&parsed, "image_key")
                .into_iter()
                .map(|image_key| FeishuMediaItem::Image { image_key })
                .collect(),
            post_bot_mentioned: false,
        },
        "audio" => ExtractedContent {
            text: String::new(),
            media: opt_non_empty(&parsed, "file_key")
                .into_iter()
                .map(|file_key| FeishuMediaItem::Audio {
                    file_key,
                    duration_ms: parsed.get("duration").and_then(Value::as_u64),
                })
                .collect(),
            post_bot_mentioned: false,
        },
        "file" => ExtractedContent {
            text: String::new(),
            media: opt_non_empty(&parsed, "file_key")
                .into_iter()
                .map(|file_key| FeishuMediaItem::File {
                    file_key,
                    file_name: opt_non_empty(&parsed, "file_name"),
                })
                .collect(),
            post_bot_mentioned: false,
        },
        "media" => ExtractedContent {
            text: String::new(),
            media: opt_non_empty(&parsed, "file_key")
                .into_iter()
                .map(|file_key| FeishuMediaItem::Media {
                    file_key,
                    file_name: opt_non_empty(&parsed, "file_name"),
                    duration_ms: parsed.get("duration").and_then(Value::as_u64),
                })
                .collect(),
            post_bot_mentioned: false,
        },
        "sticker" => ExtractedContent {
            text: "[Sticker]".to_owned(),
            media: Vec::new(),
            post_bot_mentioned: false,
        },
        "post" => parse_post_payload(&parsed, bot_open_id),
        _ => ExtractedContent {
            text: String::new(),
            media: Vec::new(),
            post_bot_mentioned: false,
        },
    }
}

fn parse_post_payload(parsed: &Value, bot_open_id: &str) -> ExtractedContent {
    let locale = parsed
        .get("zh_cn")
        .or_else(|| parsed.get("en_us"))
        .or_else(|| parsed.as_object().and_then(|m| m.values().next()))
        .unwrap_or(parsed);
    let mut lines = Vec::new();
    let mut media = Vec::new();
    let mut post_bot_mentioned = false;

    if let Some(title) = locale.get("title").and_then(Value::as_str)
        && !title.trim().is_empty()
    {
        lines.push(title.trim().to_owned());
    }
    if let Some(rows) = locale.get("content").and_then(Value::as_array) {
        for row in rows {
            let Some(elems) = row.as_array() else {
                continue;
            };
            let mut row_text = String::new();
            for el in elems {
                append_post_element(
                    el,
                    bot_open_id,
                    &mut row_text,
                    &mut media,
                    &mut post_bot_mentioned,
                );
            }
            if !row_text.trim().is_empty() {
                lines.push(row_text);
            }
        }
    }
    ExtractedContent {
        text: lines.join("\n"),
        media,
        post_bot_mentioned,
    }
}

fn append_post_element(
    el: &Value,
    bot_open_id: &str,
    row_text: &mut String,
    media: &mut Vec<FeishuMediaItem>,
    post_bot_mentioned: &mut bool,
) {
    match el.get("tag").and_then(Value::as_str) {
        Some("text" | "md" | "a") => {
            if let Some(text) = el.get("text").and_then(Value::as_str) {
                row_text.push_str(text);
            }
        }
        Some("at") => {
            let user_id = el
                .get("user_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !bot_open_id.is_empty() && user_id == bot_open_id {
                *post_bot_mentioned = true;
            } else if let Some(label) = el
                .get("user_name")
                .or_else(|| el.get("user_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                row_text.push('@');
                row_text.push_str(label);
            }
        }
        Some("emotion") => {
            if let Some(emoji) = el.get("emoji_type").and_then(Value::as_str) {
                row_text.push(':');
                row_text.push_str(emoji);
                row_text.push(':');
            }
        }
        Some("img") => {
            if let Some(image_key) = opt_non_empty(el, "image_key") {
                media.push(FeishuMediaItem::Image { image_key });
            }
        }
        Some("media") => {
            if let Some(file_key) = opt_non_empty(el, "file_key") {
                media.push(FeishuMediaItem::Media {
                    file_key,
                    file_name: opt_non_empty(el, "file_name"),
                    duration_ms: el.get("duration").and_then(Value::as_u64),
                });
            }
        }
        _ => {}
    }
}

fn append_media_notes(text: &str, notes: &[String]) -> String {
    if notes.is_empty() {
        return text.to_owned();
    }
    let joined = notes.join("\n");
    if text.trim().is_empty() {
        joined
    } else {
        format!("{}\n\n{joined}", text.trim())
    }
}

fn opt_non_empty(val: &Value, key: &str) -> Option<String> {
    val.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn classify_chat_kind(
    raw_chat_type: &str,
    chat_mode: Option<&str>,
    thread_id: &str,
    root_id: &str,
) -> ChatKind {
    if raw_chat_type == "p2p" {
        return ChatKind::Dm;
    }
    if !thread_id.is_empty()
        || !root_id.is_empty()
        || chat_mode.is_some_and(|m| m.contains("topic") || m.contains("thread"))
    {
        ChatKind::Topic
    } else {
        ChatKind::Group
    }
}

fn compute_session_thread_scope(
    chat_kind: ChatKind,
    thread_id: &str,
    root_id: &str,
    sender_id: &str,
    group_sessions_per_user: bool,
) -> String {
    match chat_kind {
        ChatKind::Dm => String::new(),
        ChatKind::Topic => {
            if !thread_id.is_empty() {
                thread_id.to_owned()
            } else if !root_id.is_empty() {
                root_id.to_owned()
            } else if group_sessions_per_user {
                format!("u:{sender_id}")
            } else {
                String::new()
            }
        }
        ChatKind::Group => {
            if group_sessions_per_user {
                format!("u:{sender_id}")
            } else {
                String::new()
            }
        }
    }
}

fn strip_new_topic_trigger(text: &str) -> (String, bool) {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("#new")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return (rest.trim().to_owned(), true);
    }
    if let Some(rest) = trimmed.strip_prefix("开启一个新话题") {
        let rest = rest.trim_start_matches([':', '：', ',', '，', ' ']).trim();
        return (rest.to_owned(), true);
    }
    (trimmed.to_owned(), false)
}

fn parse_action_value(raw: Option<&Value>) -> Option<HashMap<String, Value>> {
    let val = raw?;
    if let Some(obj) = val.as_object() {
        return Some(obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
    }
    let s = val.as_str()?;
    serde_json::from_str::<HashMap<String, Value>>(s).ok()
}

pub(super) fn str_at(root: &Value, pointer: &str) -> String {
    root.pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn first_non_empty(candidates: &[&str]) -> String {
    candidates
        .iter()
        .find(|s| !s.is_empty())
        .map(|s| (*s).to_owned())
        .unwrap_or_default()
}

fn collect_non_empty(candidates: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for &c in candidates {
        if !c.is_empty() && !out.iter().any(|existing| existing == c) {
            out.push(c.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_text_and_strips_bot_mention_keeping_peer_mentions() {
        let mentions = parse_mentions(
            Some(&json!([
                { "key": "@_user_1", "name": "FeilianBot", "id": { "open_id": "ou_bot" } },
                { "key": "@_user_2", "name": "Alice", "id": { "open_id": "ou_alice" } }
            ])),
            "ou_bot",
        );
        let extracted = extract_message_content(
            "text",
            r#"{"text":"@_user_1 ask @_user_2 to check"}"#,
            "ou_bot",
        );
        let clean = clean_mentions(&extracted.text, &mentions);
        assert_eq!(clean, "ask @Alice to check");
    }

    #[test]
    fn extracts_mixed_post_text_media_and_bot_at_mention() {
        let post = json!({
            "zh_cn": {
                "title": "Bug Report",
                "content": [
                    [
                        { "tag": "at", "user_id": "ou_bot", "user_name": "Feilian" },
                        { "tag": "text", "text": " inspect " },
                        { "tag": "emotion", "emoji_type": "SMILE" }
                    ],
                    [
                        { "tag": "img", "image_key": "img_1" },
                        { "tag": "img", "image_key": "img_2" },
                        { "tag": "media", "file_key": "vid_1", "file_name": "repro.mp4", "duration": 2500 }
                    ]
                ]
            }
        });
        let extracted = extract_message_content("post", &post.to_string(), "ou_bot");
        assert!(extracted.post_bot_mentioned);
        assert!(extracted.text.contains("Bug Report"));
        assert!(extracted.text.contains(":SMILE:"));
        assert_eq!(extracted.media.len(), 3);
        assert_eq!(extracted.media[0].file_key(), "img_1");
        assert_eq!(extracted.media[1].file_key(), "img_2");
        assert_eq!(extracted.media[2].file_key(), "vid_1");
        assert_eq!(extracted.media[2].duration_ms(), Some(2500));
    }

    #[test]
    fn extracts_standalone_image_audio_file_media_and_sticker() {
        let img = extract_message_content("image", r#"{"image_key":"img_k"}"#, "");
        assert_eq!(img.media.len(), 1);
        assert_eq!(img.media[0].resource_type(), "image");

        let audio = extract_message_content("audio", r#"{"file_key":"aud_k","duration":4200}"#, "");
        assert_eq!(audio.media.len(), 1);
        assert_eq!(audio.media[0].duration_ms(), Some(4200));

        let file =
            extract_message_content("file", r#"{"file_key":"f_k","file_name":"spec.pdf"}"#, "");
        assert_eq!(file.media[0].file_name(), Some("spec.pdf"));

        let media =
            extract_message_content("media", r#"{"file_key":"m_k","file_name":"demo.mp4"}"#, "");
        assert_eq!(media.media[0].resource_type(), "file");

        let sticker = extract_message_content("sticker", r#"{"file_key":"s_k"}"#, "");
        assert_eq!(sticker.text, "[Sticker]");
        assert!(sticker.media.is_empty());
    }
}
