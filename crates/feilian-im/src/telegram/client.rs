//! Async Telegram Bot API HTTP client with 429 retry, redaction, and media staging.

use std::path::PathBuf;
use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::error::{ImError, Result};
use crate::telegram::markdown::TELEGRAM_MAX_UTF16_LEN;

const MAX_RETRY_AFTER_SECS: u64 = 15;
const MAX_MEDIA_BYTES: usize = 20 * 1024 * 1024;
const TOAST_LIMIT: usize = 200;

/// Bot identity fetched from `getMe`.
#[derive(Debug, Clone, Default)]
pub struct BotIdentity {
    pub id: i64,
    pub username: String,
}

/// Shared Telegram Bot API client.
#[derive(Clone)]
pub struct TelegramClient {
    api_base: String,
    bot_token: String,
    media_staging_dir: PathBuf,
    http: reqwest::Client,
}

impl TelegramClient {
    pub fn new(api_base: String, bot_token: String, media_staging_dir: PathBuf) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            api_base: api_base.trim_end_matches('/').to_owned(),
            bot_token,
            media_staging_dir,
            http,
        }
    }

    fn endpoint(&self, method: &str) -> String {
        format!("{}/bot{}/{}", self.api_base, self.bot_token, method)
    }

    fn redact(&self, raw: &str) -> String {
        if self.bot_token.is_empty() {
            raw.to_owned()
        } else {
            raw.replace(&self.bot_token, "<BOT_TOKEN>")
        }
    }

    async fn post_json(&self, method: &str, body: &Value) -> Result<Value> {
        let url = self.endpoint(method);
        for attempt in 0..3_u8 {
            let resp = self
                .http
                .post(&url)
                .json(body)
                .send()
                .await
                .map_err(|err| ImError::Protocol(self.redact(&err.to_string())))?;
            let status = resp.status();
            let parsed: Value = resp
                .json()
                .await
                .map_err(|err| ImError::Protocol(self.redact(&err.to_string())))?;

            let ok = parsed.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if ok {
                return Ok(parsed.get("result").cloned().unwrap_or(Value::Null));
            }
            let code = parsed
                .get("error_code")
                .and_then(Value::as_i64)
                .unwrap_or(i64::from(status.as_u16()));
            let desc = parsed
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("telegram API error");
            if (status == StatusCode::TOO_MANY_REQUESTS || code == 429) && attempt < 2 {
                let retry_after = parsed
                    .pointer("/parameters/retry_after")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .min(MAX_RETRY_AFTER_SECS);
                tokio::time::sleep(Duration::from_secs(retry_after)).await;
                continue;
            }
            return Err(ImError::PlatformApi {
                platform: "telegram",
                code,
                message: self.redact(desc),
            });
        }
        Err(ImError::Protocol(
            "telegram rate limit retry exhausted".to_owned(),
        ))
    }

    pub async fn get_me(&self) -> Result<BotIdentity> {
        let res = self.post_json("getMe", &json!({})).await?;
        Ok(BotIdentity {
            id: res.get("id").and_then(Value::as_i64).unwrap_or_default(),
            username: res
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    }

    pub async fn get_updates(&self, offset: Option<i64>, timeout_secs: u64) -> Result<Vec<Value>> {
        let mut body = json!({
            "timeout": timeout_secs,
            "allowed_updates": ["message", "callback_query"]
        });
        if let Some(off) = offset {
            body["offset"] = json!(off);
        }
        let res = self.post_json("getUpdates", &body).await?;
        Ok(res.as_array().cloned().unwrap_or_default())
    }

    pub async fn send_message(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        reply_to: Option<i64>,
        html: &str,
        plain_fallback: &str,
        reply_markup: Option<&Value>,
    ) -> Result<i64> {
        let mut body = json!({
            "chat_id": chat_id,
            "text": html,
            "parse_mode": "HTML",
            "link_preview_options": { "is_disabled": true }
        });
        if let Some(tid) = thread_id {
            body["message_thread_id"] = json!(tid);
        }
        if let Some(rid) = reply_to {
            body["reply_parameters"] =
                json!({ "message_id": rid, "allow_sending_without_reply": true });
        }
        if let Some(markup) = reply_markup {
            body["reply_markup"] = markup.clone();
        }
        match self.post_json("sendMessage", &body).await {
            Ok(res) => Ok(res
                .get("message_id")
                .and_then(Value::as_i64)
                .unwrap_or_default()),
            Err(ImError::PlatformApi { message, .. }) if is_entity_parse_error(&message) => {
                body["text"] = json!(truncate_chars_len(plain_fallback, TELEGRAM_MAX_UTF16_LEN));
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("parse_mode");
                }
                let res = self.post_json("sendMessage", &body).await?;
                Ok(res
                    .get("message_id")
                    .and_then(Value::as_i64)
                    .unwrap_or_default())
            }
            Err(err) => Err(err),
        }
    }

    pub async fn edit_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        html: &str,
        plain_fallback: &str,
        reply_markup: Option<&Value>,
    ) -> Result<()> {
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": html,
            "parse_mode": "HTML",
            "link_preview_options": { "is_disabled": true }
        });
        if let Some(markup) = reply_markup {
            body["reply_markup"] = markup.clone();
        }
        match self.post_json("editMessageText", &body).await {
            Ok(_) => Ok(()),
            Err(ImError::PlatformApi { message, .. })
                if message
                    .to_ascii_lowercase()
                    .contains("message is not modified") =>
            {
                Ok(())
            }
            Err(ImError::PlatformApi { message, .. }) if is_entity_parse_error(&message) => {
                body["text"] = json!(truncate_chars_len(plain_fallback, TELEGRAM_MAX_UTF16_LEN));
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("parse_mode");
                }
                match self.post_json("editMessageText", &body).await {
                    Ok(_) => Ok(()),
                    Err(ImError::PlatformApi { message, .. })
                        if message
                            .to_ascii_lowercase()
                            .contains("message is not modified") =>
                    {
                        Ok(())
                    }
                    Err(err) => Err(err),
                }
            }
            Err(err) => Err(err),
        }
    }

    pub async fn edit_message_reply_markup(
        &self,
        chat_id: i64,
        message_id: i64,
        reply_markup: Option<&Value>,
    ) -> Result<()> {
        let body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "reply_markup": reply_markup.cloned().unwrap_or_else(|| json!({ "inline_keyboard": [] }))
        });
        let _ = self.post_json("editMessageReplyMarkup", &body).await?;
        Ok(())
    }

    pub async fn send_chat_action(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        action: &str,
    ) -> bool {
        let mut body = json!({ "chat_id": chat_id, "action": action });
        if let Some(tid) = thread_id {
            body["message_thread_id"] = json!(tid);
        }
        self.post_json("sendChatAction", &body).await.is_ok()
    }

    /// Set (`Some("👀")`) or clear (`None`) the bot's reaction on a message.
    pub async fn set_message_reaction(
        &self,
        chat_id: i64,
        message_id: i64,
        emoji: Option<&str>,
    ) -> bool {
        let reaction = match emoji {
            Some(e) if !e.trim().is_empty() => json!([{ "type": "emoji", "emoji": e.trim() }]),
            _ => json!([]),
        };
        let body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "reaction": reaction,
            "is_big": false
        });
        self.post_json("setMessageReaction", &body).await.is_ok()
    }

    pub async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
        show_alert: bool,
    ) -> bool {
        let mut body = json!({
            "callback_query_id": callback_query_id,
            "show_alert": show_alert
        });
        if let Some(msg) = text {
            body["text"] = json!(truncate_chars_len(msg, TOAST_LIMIT));
        }
        self.post_json("answerCallbackQuery", &body).await.is_ok()
    }

    /// Download a Bot API file (`<= 20 MB`) into `<media_staging_dir>/<scope>/`.
    pub async fn stage_file(
        &self,
        file_id: &str,
        suggested_name: &str,
        scope: &str,
        size_hint: Option<u64>,
    ) -> Result<Option<PathBuf>> {
        if size_hint.is_some_and(|s| s > MAX_MEDIA_BYTES as u64) {
            return Ok(None);
        }
        let info = self
            .post_json("getFile", &json!({ "file_id": file_id }))
            .await?;
        if let Some(sz) = info.get("file_size").and_then(Value::as_u64)
            && sz > MAX_MEDIA_BYTES as u64
        {
            return Ok(None);
        }
        let Some(file_path) = info.get("file_path").and_then(Value::as_str) else {
            return Ok(None);
        };
        let url = format!("{}/file/bot{}/{}", self.api_base, self.bot_token, file_path);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|err| ImError::Protocol(self.redact(&err.to_string())))?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|err| ImError::Protocol(self.redact(&err.to_string())))?;
        if bytes.len() > MAX_MEDIA_BYTES {
            return Ok(None);
        }

        let dir = self.media_staging_dir.join(sanitize_segment(scope));
        tokio::fs::create_dir_all(&dir).await?;
        let filename = sanitize_segment(suggested_name);
        let dest = dir.join(if filename.is_empty() {
            "attachment.bin".to_owned()
        } else {
            filename
        });
        tokio::fs::write(&dest, &bytes).await?;
        Ok(Some(dest))
    }
}

fn is_entity_parse_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("parse entities")
}

fn sanitize_segment(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    trimmed.chars().take(120).collect()
}

fn truncate_chars_len(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}
