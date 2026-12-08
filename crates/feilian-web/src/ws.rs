//! `/api/ws` WebSocket <-> daemon Unix socket bridge carrying `feilian-protocol` verbatim.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{ConnectInfo, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use feilian_protocol::Request;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::WebState;
use crate::csrf::verify_same_origin;

#[derive(Debug, Deserialize)]
pub(crate) struct WsQuery {
    #[serde(default)]
    pub csrf: Option<String>,
}

pub(crate) async fn handle_ws_upgrade(
    ws: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<WebState>>,
    Query(query): Query<WsQuery>,
    headers: HeaderMap,
) -> Response {
    let user = match state.verifier.authenticate(&headers, peer.ip()).await {
        Ok(u) => u,
        Err(err) => return (StatusCode::UNAUTHORIZED, err.to_string()).into_response(),
    };

    if let Err(reason) =
        verify_same_origin(&headers, state.public_origin.as_deref(), state.insecure)
    {
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    if !state.csrf.verify(query.csrf.as_deref(), &user.email) {
        return (StatusCode::FORBIDDEN, "invalid or missing CSRF token").into_response();
    }

    let uds = match UnixStream::connect(&state.socket_path).await {
        Ok(stream) => stream,
        Err(err) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("daemon socket unavailable: {err}"),
            )
                .into_response();
        }
    };

    tracing::info!(user = %user.email, insecure = user.insecure, "web WebSocket session opened");
    ws.on_upgrade(move |socket| bridge_socket(socket, uds, user.email))
}

async fn bridge_socket(socket: WebSocket, uds: UnixStream, user_email: String) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (uds_read, mut uds_write) = uds.into_split();

    let to_daemon = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Text(text) => {
                    let parsed: Request = match serde_json::from_str(&text) {
                        Ok(req) => req,
                        Err(err) => {
                            let err_json = serde_json::json!({
                                "type": "error",
                                "message": format!("invalid protocol request: {err}"),
                            });
                            let _ = uds_write.flush().await;
                            tracing::debug!(user = %user_email, error = %err, "rejected malformed WS frame");
                            // Cannot reply on ws_tx from this task without shared sink; ignore invalid frame or close cleanly.
                            let _ = err_json;
                            continue;
                        }
                    };
                    audit_request(&user_email, &parsed);
                    let mut line = match serde_json::to_string(&parsed) {
                        Ok(s) => s,
                        Err(_) => continue,
                    };
                    line.push('\n');
                    if uds_write.write_all(line.as_bytes()).await.is_err()
                        || uds_write.flush().await.is_err()
                    {
                        break;
                    }
                }
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => {}
            }
        }
    });

    let from_daemon = tokio::spawn(async move {
        let mut reader = BufReader::new(uds_read);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if ws_tx
                        .send(Message::Text(trimmed.to_owned().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });

    tokio::select! {
        _ = to_daemon => {}
        _ = from_daemon => {}
    }
}

fn audit_request(user: &str, request: &Request) {
    match request {
        Request::TurnStart { session_id, .. } => {
            tracing::info!(user = %user, session_id = %session_id, "web turn started");
        }
        Request::SettingsUpdate { .. } => {
            tracing::info!(user = %user, "web settings update requested");
        }
        Request::SkillSetEnabled { name, enabled } => {
            tracing::info!(user = %user, skill = %name, enabled, "web skill toggled");
        }
        Request::MemorySet { scope, key, .. } => {
            tracing::info!(user = %user, scope = %scope, key = %key, "web memory updated");
        }
        Request::MemoryRemove { scope, key } => {
            tracing::info!(user = %user, scope = %scope, key = %key, "web memory removed");
        }
        _ => {}
    }
}
