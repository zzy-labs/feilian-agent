//! Unified error type for `feilian-im`.

use feilian_client::ClientError;
use feilian_config::ConfigError;

#[derive(Debug, thiserror::Error)]
pub enum ImError {
    #[error("configuration error: {0}")]
    Config(#[from] ConfigError),
    #[error("daemon RPC error: {0}")]
    Client(#[from] ClientError),
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("WebSocket transport error: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("JSON codec error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("platform API rejected request ({platform} code {code}): {message}")]
    PlatformApi {
        platform: &'static str,
        code: i64,
        message: String,
    },
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("pairing rejected: {0}")]
    Pairing(String),
}

pub type Result<T> = std::result::Result<T, ImError>;
