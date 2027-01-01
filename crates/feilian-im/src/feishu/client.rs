//! Persistent HTTP OpenAPI client for Feishu / Lark (`im/v1`, `cardkit/v1`, `bot/v3`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::adapter::ReplyAnchor;
use crate::error::{ImError, Result};

#[derive(Debug, Clone)]
struct TokenCache {
    token: String,
    refresh_at: Instant,
}

#[derive(Debug, Clone, Default)]
pub struct BotIdentity {
    pub open_id: String,
    pub app_name: String,
}

#[derive(Debug, Clone)]
pub struct WsEndpointInfo {
    pub url: String,
    pub service_id: i32,
    pub ping_interval_secs: u64,
}

#[derive(Debug, Clone)]
pub struct ApiReply {
    pub ok: bool,
    pub code: i64,
    pub msg: String,
    pub data: Value,
    pub raw_bot: Value,
}

/// Async REST client backed by a shared connection pool and single-flight tenant token cache.
#[derive(Clone)]
pub struct FeishuClient {
    http: reqwest::Client,
    base_url: String,
    app_id: String,
    app_secret: String,
    token_cache: Arc<Mutex<Option<TokenCache>>>,
    token_sem: Arc<Semaphore>,
    chat_modes: Arc<Mutex<HashMap<String, String>>>,
}

impl FeishuClient {
    pub fn new(base_url: String, app_id: String, app_secret: String) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(8)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            app_id,
            app_secret,
            token_cache: Arc::new(Mutex::new(None)),
            token_sem: Arc::new(Semaphore::new(1)),
            chat_modes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Obtain a valid `tenant_access_token`, refreshing 5 minutes prior to expiry.
    pub async fn tenant_token(&self, force_refresh: bool) -> Result<String> {
        if !force_refresh && let Some(token) = self.cached_token() {
            return Ok(token);
        }
        let _permit = self
            .token_sem
            .acquire()
            .await
            .map_err(|_| ImError::Protocol("token semaphore closed".to_owned()))?;
        if !force_refresh && let Some(token) = self.cached_token() {
            return Ok(token);
        }

        let url = format!(
            "{}/open-apis/auth/v3/tenant_access_token/internal",
            self.base_url
        );
        let resp = self
            .http
            .post(&url)
            .json(&json!({
                "app_id": self.app_id,
                "app_secret": self.app_secret,
            }))
            .send()
            .await?;
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        let code = body.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let token = body
            .get("tenant_access_token")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !status.is_success() || code != 0 || token.is_empty() {
            let msg = body
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("tenant_access_token request failed");
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code,
                message: msg.to_owned(),
            });
        }
        let expire_secs = body.get("expire").and_then(Value::as_u64).unwrap_or(7200);
        let refresh_after = expire_secs.saturating_sub(300).max(60);
        if let Ok(mut guard) = self.token_cache.lock() {
            *guard = Some(TokenCache {
                token: token.to_owned(),
                refresh_at: Instant::now() + Duration::from_secs(refresh_after),
            });
        }
        Ok(token.to_owned())
    }

    fn cached_token(&self) -> Option<String> {
        let guard = self.token_cache.lock().ok()?;
        let cached = guard.as_ref()?;
        (Instant::now() < cached.refresh_at).then(|| cached.token.clone())
    }

    /// Execute an authenticated Feishu OpenAPI request, automatically refreshing stale tokens once.
    pub async fn request_json(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<ApiReply> {
        let url = format!("{}{path}", self.base_url);
        for attempt in 0..2 {
            let token = self.tenant_token(attempt > 0).await?;
            let mut req = self.http.request(method.clone(), &url).bearer_auth(token);
            if let Some(payload) = &body {
                req = req.json(payload);
            }
            let resp = req.send().await?;
            let status = resp.status();
            let raw: Value = resp.json().await.unwrap_or_else(|_| json!({}));
            let code = raw
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or(if status.is_success() {
                    0
                } else {
                    i64::from(status.as_u16())
                });
            if attempt == 0 && matches!(code, 99991661 | 99991663 | 99991664 | 99991668) {
                continue;
            }
            let msg = raw
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let data = raw.get("data").cloned().unwrap_or_else(|| json!({}));
            let raw_bot = raw.get("bot").cloned().unwrap_or(Value::Null);
            return Ok(ApiReply {
                ok: status.is_success() && code == 0,
                code,
                msg,
                data,
                raw_bot,
            });
        }
        Err(ImError::Protocol("exhausted token retry loop".to_owned()))
    }

    /// Fetch the WebSocket endpoint URL and ping configuration.
    pub async fn fetch_ws_endpoint(&self) -> Result<WsEndpointInfo> {
        let url = format!("{}/callback/ws/endpoint", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(&json!({
                "AppID": self.app_id,
                "AppSecret": self.app_secret,
            }))
            .send()
            .await?;
        let raw: Value = resp.json().await?;
        let code = raw.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            let msg = raw
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("ws endpoint request failed");
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code,
                message: msg.to_owned(),
            });
        }
        let data = &raw["data"];
        let ws_url = data
            .get("URL")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ImError::Protocol("missing data.URL in ws endpoint response".to_owned())
            })?
            .to_owned();
        let parsed = reqwest::Url::parse(&ws_url)
            .map_err(|err| ImError::Protocol(format!("invalid ws endpoint url: {err}")))?;
        let service_id = parsed
            .query_pairs()
            .find(|(k, _)| k == "service_id")
            .and_then(|(_, v)| v.parse::<i32>().ok())
            .unwrap_or(0);
        let ping_interval_secs = data
            .pointer("/ClientConfig/PingInterval")
            .and_then(Value::as_u64)
            .unwrap_or(90)
            .max(10);
        Ok(WsEndpointInfo {
            url: ws_url,
            service_id,
            ping_interval_secs,
        })
    }

    pub async fn probe_bot_identity(&self) -> Option<BotIdentity> {
        let reply = self
            .request_json(Method::GET, "/open-apis/bot/v3/info", None)
            .await
            .ok()?;
        if !reply.ok {
            return None;
        }
        let bot = if reply.raw_bot.is_object() {
            &reply.raw_bot
        } else {
            reply.data.get("bot")?
        };
        let open_id = bot.get("open_id")?.as_str()?.to_owned();
        let app_name = bot
            .get("app_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Some(BotIdentity { open_id, app_name })
    }

    pub async fn chat_mode(&self, chat_id: &str) -> Option<String> {
        if let Ok(guard) = self.chat_modes.lock()
            && let Some(mode) = guard.get(chat_id)
        {
            return Some(mode.clone());
        }
        let reply = self
            .request_json(
                Method::GET,
                &format!("/open-apis/im/v1/chats/{chat_id}"),
                None,
            )
            .await
            .ok()?;
        if !reply.ok {
            return None;
        }
        let mode = reply
            .data
            .get("chat_mode")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)?;
        if let Ok(mut guard) = self.chat_modes.lock() {
            guard.insert(chat_id.to_owned(), mode.clone());
        }
        Some(mode)
    }

    pub async fn send_message_or_reply(
        &self,
        anchor: &ReplyAnchor,
        msg_type: &str,
        content: &str,
    ) -> Result<String> {
        let reply = if let Some(parent_id) = anchor
            .reply_to_message_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            let mut body = json!({
                "msg_type": msg_type,
                "content": content,
                "uuid": Uuid::new_v4().to_string(),
            });
            if anchor.reply_in_thread {
                body["reply_in_thread"] = json!(true);
            }
            self.request_json(
                Method::POST,
                &format!("/open-apis/im/v1/messages/{parent_id}/reply"),
                Some(body),
            )
            .await?
        } else {
            let receive_id_type = if anchor.chat_id.starts_with("ou_") {
                "open_id"
            } else {
                "chat_id"
            };
            self.request_json(
                Method::POST,
                &format!("/open-apis/im/v1/messages?receive_id_type={receive_id_type}"),
                Some(json!({
                    "receive_id": anchor.chat_id,
                    "msg_type": msg_type,
                    "content": content,
                    "uuid": Uuid::new_v4().to_string(),
                })),
            )
            .await?
        };
        if !reply.ok {
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code: reply.code,
                message: reply.msg,
            });
        }
        Ok(reply
            .data
            .get("message_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    pub async fn patch_message_card(&self, message_id: &str, card_json: &str) -> Result<()> {
        let reply = self
            .request_json(
                Method::PATCH,
                &format!("/open-apis/im/v1/messages/{message_id}"),
                Some(json!({ "content": card_json })),
            )
            .await?;
        if !reply.ok {
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code: reply.code,
                message: reply.msg,
            });
        }
        Ok(())
    }

    pub async fn add_reaction(&self, message_id: &str, emoji_type: &str) -> Option<String> {
        let reply = self
            .request_json(
                Method::POST,
                &format!("/open-apis/im/v1/messages/{message_id}/reactions"),
                Some(json!({ "reaction_type": { "emoji_type": emoji_type } })),
            )
            .await
            .ok()?;
        reply
            .ok
            .then(|| {
                reply
                    .data
                    .get("reaction_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .flatten()
    }

    pub async fn delete_reaction(&self, message_id: &str, reaction_id: &str) -> bool {
        matches!(
            self.request_json(
                Method::DELETE,
                &format!("/open-apis/im/v1/messages/{message_id}/reactions/{reaction_id}"),
                None,
            )
            .await,
            Ok(reply) if reply.ok
        )
    }

    pub async fn cardkit_create(&self, card: &Value) -> Result<String> {
        let reply = self
            .request_json(
                Method::POST,
                "/open-apis/cardkit/v1/cards",
                Some(json!({
                    "type": "card_json",
                    "data": card.to_string(),
                })),
            )
            .await?;
        if !reply.ok {
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code: reply.code,
                message: reply.msg,
            });
        }
        reply
            .data
            .get("card_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| ImError::Protocol("missing card_id from cardkit create".to_owned()))
    }

    pub async fn cardkit_put_content(
        &self,
        card_id: &str,
        element_id: &str,
        content: &str,
        sequence: u64,
    ) -> Result<()> {
        let reply = self
            .request_json(
                Method::PUT,
                &format!("/open-apis/cardkit/v1/cards/{card_id}/elements/{element_id}/content"),
                Some(json!({
                    "content": content,
                    "sequence": sequence,
                    "uuid": Uuid::new_v4().to_string(),
                })),
            )
            .await?;
        if !reply.ok {
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code: reply.code,
                message: reply.msg,
            });
        }
        Ok(())
    }

    pub async fn cardkit_insert_before(
        &self,
        card_id: &str,
        target_element_id: &str,
        element: &Value,
        sequence: u64,
    ) -> Result<()> {
        let elements_str = Value::Array(vec![element.clone()]).to_string();
        let reply = self
            .request_json(
                Method::POST,
                &format!("/open-apis/cardkit/v1/cards/{card_id}/elements"),
                Some(json!({
                    "type": "insert_before",
                    "target_element_id": target_element_id,
                    "elements": elements_str,
                    "sequence": sequence,
                    "uuid": Uuid::new_v4().to_string(),
                })),
            )
            .await?;
        if !reply.ok {
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code: reply.code,
                message: reply.msg,
            });
        }
        Ok(())
    }

    pub async fn cardkit_delete_element(
        &self,
        card_id: &str,
        element_id: &str,
        sequence: u64,
    ) -> Result<()> {
        // Feishu CardKit v1 requires `sequence` in the JSON body for DELETE.
        let reply = self
            .request_json(
                Method::DELETE,
                &format!("/open-apis/cardkit/v1/cards/{card_id}/elements/{element_id}"),
                Some(json!({ "sequence": sequence })),
            )
            .await?;
        if !reply.ok {
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code: reply.code,
                message: reply.msg,
            });
        }
        Ok(())
    }

    pub async fn cardkit_patch_settings(
        &self,
        card_id: &str,
        settings_json: &str,
        sequence: u64,
    ) -> Result<()> {
        let reply = self
            .request_json(
                Method::PATCH,
                &format!("/open-apis/cardkit/v1/cards/{card_id}/settings"),
                Some(json!({
                    "settings": settings_json,
                    "sequence": sequence,
                    "uuid": Uuid::new_v4().to_string(),
                })),
            )
            .await?;
        if !reply.ok {
            return Err(ImError::PlatformApi {
                platform: "feishu",
                code: reply.code,
                message: reply.msg,
            });
        }
        Ok(())
    }

    /// Stream an inbound message resource (`type=image` or `type=file`) up to `max_bytes`.
    pub async fn download_message_resource(
        &self,
        message_id: &str,
        file_key: &str,
        resource_type: &str,
        max_bytes: usize,
    ) -> Result<(Vec<u8>, Option<String>)> {
        if resource_type != "image" && resource_type != "file" {
            return Err(ImError::Protocol(format!(
                "invalid Feishu resource type `{resource_type}`; expected image or file"
            )));
        }
        crate::feishu::media::validate_resource_id(message_id)?;
        crate::feishu::media::validate_resource_id(file_key)?;

        let url = format!(
            "{}/open-apis/im/v1/messages/{message_id}/resources/{file_key}?type={resource_type}",
            self.base_url
        );
        for attempt in 0..2 {
            let token = self.tenant_token(attempt > 0).await?;
            let mut resp = self.http.get(&url).bearer_auth(token).send().await?;
            let status = resp.status();
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            let is_json = content_type
                .as_deref()
                .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));
            if !status.is_success() || is_json {
                let raw: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                let code = raw
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::from(status.as_u16()));
                if attempt == 0 && matches!(code, 99991661 | 99991663 | 99991664 | 99991668) {
                    continue;
                }
                let msg = raw
                    .get("msg")
                    .and_then(Value::as_str)
                    .unwrap_or("resource download failed");
                return Err(ImError::PlatformApi {
                    platform: "feishu",
                    code,
                    message: msg.to_owned(),
                });
            }

            if let Some(len) = resp.content_length()
                && len > max_bytes as u64
            {
                return Err(ImError::Protocol(format!(
                    "media resource exceeds {max_bytes} byte limit"
                )));
            }
            let mut buf = Vec::new();
            while let Some(chunk) = resp.chunk().await? {
                if buf.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(ImError::Protocol(format!(
                        "media resource exceeds {max_bytes} byte limit"
                    )));
                }
                buf.extend_from_slice(&chunk);
            }
            return Ok((buf, content_type));
        }
        Err(ImError::Protocol("exhausted token retry loop".to_owned()))
    }
}
