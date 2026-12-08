//! Loopback HTTP/WebSocket host for Feilian's embedded Vite SPA (`docs/web.md`).
//!
//! Security boundary:
//! - Binds strictly to loopback (`127.0.0.1` / `::1`) behind Pingclair.
//! - Verifies Cloudflare Access JWT (`Cf-Access-Jwt-Assertion`) locally via JWKS
//!   unless `FEILIAN_WEB_INSECURE=1` is active for loopback-only development.
//! - Protects `/api/ws` and non-GET mutations with Same-Origin + CSRF tokens.

pub mod assets;
pub mod auth;
pub mod csrf;
pub mod ws;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use feilian_config::ResolvedWebConfig;
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};

use crate::assets::{serve_spa_uri, verify_embedded_assets};
use crate::auth::AccessVerifier;
use crate::csrf::{CsrfStore, verify_same_origin};

#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("web configuration invalid: {0}")]
    Config(String),
    #[error("failed to bind loopback web listener on {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("web server error: {0}")]
    Serve(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, WebError>;

/// Runtime configuration for the embedded Web host.
#[derive(Debug, Clone)]
pub struct WebServerConfig {
    pub listen_addr: SocketAddr,
    pub socket_path: PathBuf,
    pub access_team_domain: Option<String>,
    pub access_aud: Option<String>,
    pub public_origin: Option<String>,
    pub insecure: bool,
    pub jwks_url_override: Option<String>,
}

impl WebServerConfig {
    pub fn from_resolved(
        cfg: &ResolvedWebConfig,
        socket_path: PathBuf,
    ) -> std::result::Result<Self, WebError> {
        cfg.validate_auth_ready()
            .map_err(|e| WebError::Config(e.to_string()))?;
        Ok(Self {
            listen_addr: cfg.listen_addr,
            socket_path,
            access_team_domain: cfg.access_team_domain.clone(),
            access_aud: cfg.access_aud.clone(),
            public_origin: cfg.public_origin.clone(),
            insecure: cfg.insecure,
            jwks_url_override: None,
        })
    }
}

pub(crate) struct WebState {
    pub socket_path: PathBuf,
    pub verifier: Arc<AccessVerifier>,
    pub csrf: Arc<CsrfStore>,
    pub public_origin: Option<String>,
    pub insecure: bool,
}

#[derive(Serialize)]
struct BootstrapPayload {
    email: String,
    insecure: bool,
    protocol_version: u32,
    csrf_token: String,
}

/// Start the loopback Web UI host until `shutdown` signals `true`.
pub async fn serve(config: WebServerConfig, shutdown: watch::Receiver<bool>) -> Result<()> {
    serve_with_ready(config, None, shutdown).await
}

/// Like [`serve`], notifying `ready` with the bound local address once listening.
pub async fn serve_with_ready(
    config: WebServerConfig,
    ready: Option<oneshot::Sender<SocketAddr>>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    verify_embedded_assets().map_err(|e| WebError::Config(e.to_owned()))?;
    if !config.listen_addr.ip().is_loopback() {
        return Err(WebError::Config(format!(
            "`{}` is not a loopback address; refusing non-loopback bind",
            config.listen_addr
        )));
    }
    if !config.insecure && (config.access_team_domain.is_none() || config.access_aud.is_none()) {
        return Err(WebError::Config(
            "Cloudflare Access team domain and aud are required unless FEILIAN_WEB_INSECURE=1"
                .to_owned(),
        ));
    }

    let state = Arc::new(WebState {
        socket_path: config.socket_path,
        verifier: Arc::new(AccessVerifier::new(
            config.insecure,
            config.access_team_domain,
            config.access_aud,
            config.jwks_url_override,
        )),
        csrf: Arc::new(CsrfStore::default()),
        public_origin: config.public_origin,
        insecure: config.insecure,
    });

    let listener = TcpListener::bind(config.listen_addr)
        .await
        .map_err(|source| WebError::Bind {
            addr: config.listen_addr,
            source,
        })?;
    let bound = listener.local_addr()?;
    tracing::info!(addr = %bound, insecure = config.insecure, "feilian web UI listening");
    if let Some(tx) = ready {
        let _ = tx.send(bound);
    }

    let app = build_router(state);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        loop {
            if *shutdown.borrow() {
                break;
            }
            if shutdown.changed().await.is_err() {
                break;
            }
        }
    })
    .await?;
    Ok(())
}

fn build_router(state: Arc<WebState>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { (StatusCode::OK, "ok") }))
        .route("/api/bootstrap", get(handle_bootstrap))
        .route("/api/ws", get(ws::handle_ws_upgrade))
        .fallback(handle_spa_or_api_404)
        .with_state(state)
}

async fn handle_bootstrap(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<WebState>>,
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
    let csrf_token = state.csrf.issue(&user.email);
    let mut resp = Json(BootstrapPayload {
        email: user.email,
        insecure: user.insecure,
        protocol_version: feilian_protocol::PROTOCOL_VERSION,
        csrf_token,
    })
    .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn handle_spa_or_api_404(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<WebState>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if uri.path().starts_with("/api/") {
        return (StatusCode::NOT_FOUND, "unknown api endpoint").into_response();
    }
    if let Err(err) = state.verifier.authenticate(&headers, peer.ip()).await {
        return (StatusCode::UNAUTHORIZED, err.to_string()).into_response();
    }
    serve_spa_uri(&uri)
}
