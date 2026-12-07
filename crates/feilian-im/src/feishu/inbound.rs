//! Inbound Feishu message & card action parsing helpers.

use std::collections::HashMap;

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::adapter::{
    CardActionKind, ChatKind, ConversationRef, InboundEvent, PlatformId, ReplyAnchor,
    SyncCardAnswer,
};
use crate::feishu::FeishuAdapter;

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
        let raw_text = extract_message_text(&msg_type, &raw_content);
        let cleaned_text = clean_mentions(&raw_text, &mentions);
        let bot_mentioned = mentions.iter().any(|m| m.is_bot);

        if chat_kind != ChatKind::Dm && self.cfg.mention_only_in_groups && !bot_mentioned {
            return;
        }

        let (final_text, new_topic_requested) = strip_new_topic_trigger(&cleaned_text);
        if final_text.is_empty() {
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
            bot_mentioned,
            new_topic_requested,
        };
        let _ = ingress.send(event).await;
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

fn extract_message_text(msg_type: &str, raw_content: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<Value>(raw_content) else {
        return raw_content.to_owned();
    };
    match msg_type {
        "text" => parsed
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "post" => flatten_post_payload(&parsed),
        _ => String::new(),
    }
}

fn flatten_post_payload(parsed: &Value) -> String {
    let locale = parsed
        .get("zh_cn")
        .or_else(|| parsed.get("en_us"))
        .or_else(|| parsed.as_object().and_then(|m| m.values().next()))
        .unwrap_or(parsed);
    let mut lines = Vec::new();
    if let Some(title) = locale.get("title").and_then(Value::as_str)
        && !title.trim().is_empty()
    {
        lines.push(title.trim().to_owned());
    }
    if let Some(rows) = locale.get("content").and_then(Value::as_array) {
        for row in rows {
            if let Some(elems) = row.as_array() {
                let row_text: String = elems
                    .iter()
                    .filter_map(|el| match el.get("tag").and_then(Value::as_str) {
                        Some("text" | "md") => el
                            .get("text")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        Some("a") => el
                            .get("text")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        Some("at") => el
                            .get("user_id")
                            .or_else(|| el.get("user_name"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        _ => None,
                    })
                    .collect();
                if !row_text.trim().is_empty() {
                    lines.push(row_text);
                }
            }
        }
    }
    lines.join("\n")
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
        let text = extract_message_text("text", r#"{"text":"@_user_1 ask @_user_2 to check"}"#);
        let clean = clean_mentions(&text, &mentions);
        assert_eq!(clean, "ask @Alice to check");
    }
}
