//! End-to-end integration tests for `feilian-web`:
//! Cloudflare Access ES256 JWT + JWKS refetch, Same-Origin/CSRF checks,
//! loopback enforcement, and browser WS joining a TUI-started session.

#![allow(clippy::expect_used)]

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use feilian_client::Client;
use feilian_config::{ApprovalMode, HooksSection, WireKind};
use feilian_gateway::{Gateway, ModelConfig};
use feilian_protocol::{Request, Response, ServerEvent, WebSettingsUpdate};
use feilian_store::Store;
use feilian_web::{WebServerConfig, serve_with_ready};
use futures_util::{SinkExt, StreamExt};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

fn test_model(llm_base_url: &str, home: &Path) -> ModelConfig {
    ModelConfig {
        provider: "deepseek".to_owned(),
        wire: WireKind::ChatCompletions,
        base_url: llm_base_url.to_owned(),
        api_key: "test-key".to_owned(),
        model: "deepseek-flash".to_owned(),
        context_window: 128_000,
        approval_mode: ApprovalMode::Auto,
        allow_rules: Vec::new(),
        deny_rules: Vec::new(),
        approval_timeout_secs: 60,
        auto_review: false,
        review_model: "deepseek-flash".to_owned(),
        compact_trigger_messages: 40,
        compact_trigger_percent: 50,
        microcompact_keep_recent: 6,
        max_steps: 20,
        search_endpoint: None,
        search_api_key: None,
        home: Some(home.to_path_buf()),
        memory_budgets: feilian_memory::MemoryBudgets::default(),
        hooks: HooksSection::default(),
        gemini: feilian_config::GeminiSection::default(),
    }
}

async fn start_mock_jwks_and_llm() -> (
    String,
    String,
    Arc<EcdsaKeyPair>,
    tokio::task::JoinHandle<()>,
) {
    let rng = SystemRandom::new();
    let pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).expect("keygen");
    let keypair = Arc::new(
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .expect("load kp"),
    );
    let pub_bytes = keypair.public_key().as_ref();
    assert_eq!(pub_bytes.len(), 65);
    let x = URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]);
    let y = URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]);
    let jwks = json!({
        "keys": [{
            "kid": "kid-1",
            "kty": "EC",
            "crv": "P-256",
            "alg": "ES256",
            "use": "sig",
            "x": x,
            "y": y
        }]
    })
    .to_string();

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let jwks_body = jwks.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(&mut stream);
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                    return;
                }
                let path = req_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                let mut len = 0_usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim();
                    if t.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = t.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                if len > 0 {
                    let mut body = vec![0_u8; len];
                    let _ = reader.read_exact(&mut body).await;
                }
                let inner = reader.into_inner();
                let (ctype, body) = if path.contains("/cdn-cgi/access/certs") {
                    ("application/json", jwks_body)
                } else {
                    (
                        "text/event-stream",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Browser joined ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                            .to_owned(),
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = inner.write_all(resp.as_bytes()).await;
                let _ = inner.flush().await;
            });
        }
    });
    (
        format!("http://{addr}/cdn-cgi/access/certs"),
        format!("http://{addr}/llm"),
        keypair,
        task,
    )
}

fn sign_es256_jwt(kp: &EcdsaKeyPair, kid: &str, iss: &str, aud: Value, exp: i64) -> String {
    let hdr = URL_SAFE_NO_PAD.encode(json!({ "alg": "ES256", "kid": kid }).to_string());
    let payload = URL_SAFE_NO_PAD.encode(
        json!({
            "iss": iss,
            "aud": aud,
            "exp": exp,
            "email": "alice@example.com",
            "sub": "user-alice"
        })
        .to_string(),
    );
    let signing_input = format!("{hdr}.{payload}");
    let rng = SystemRandom::new();
    let sig = kp.sign(&rng, signing_input.as_bytes()).expect("sign");
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
    format!("{signing_input}.{sig_b64}")
}

#[tokio::test]
async fn rejects_non_loopback_bind() {
    let (_tx, rx) = watch::channel(false);
    let cfg = WebServerConfig {
        listen_addr: "0.0.0.0:0".parse().expect("addr"),
        socket_path: "/tmp/unused.sock".into(),
        access_team_domain: None,
        access_aud: None,
        public_origin: None,
        insecure: true,
        jwks_url_override: None,
    };
    let err = serve_with_ready(cfg, None, rx)
        .await
        .expect_err("must reject 0.0.0.0");
    assert!(err.to_string().contains("loopback"), "{err}");
}

#[tokio::test]
async fn web_e2e_access_jwt_csrf_tui_session_join_and_mutations() {
    let dir = std::env::temp_dir().join(format!("feilian-web-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("skills/greet")).expect("mkdir skill");
    std::fs::write(
        dir.join("skills/greet/SKILL.md"),
        "---\nname: greet\ndescription: Friendly greeting\n---\nSay hello politely.\n",
    )
    .expect("skill");

    let (jwks_url, llm_url, keypair, mock_task) = start_mock_jwks_and_llm().await;
    let sock_path = dir.join("feilian.sock");
    let store = Arc::new(Store::open(dir.join("state.db")).expect("store"));
    let gw = Arc::new(Gateway::new(
        Arc::clone(&store),
        test_model(&llm_url, &dir),
        &dir,
    ));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (gw_ready_tx, gw_ready_rx) = oneshot::channel();
    let gw_task = tokio::spawn({
        let gw = Arc::clone(&gw);
        let sock = sock_path.clone();
        let rx = shutdown_rx.clone();
        async move { gw.serve_with_ready(&sock, Some(gw_ready_tx), rx).await }
    });
    gw_ready_rx.await.expect("gw ready");

    // Simulate TUI creating a session first over UDS.
    let mut tui_client = Client::connect(&sock_path).await.expect("tui connect");
    let tui_session = tui_client
        .create_session(
            "TUI Shared Session".to_owned(),
            dir.display().to_string(),
            true,
        )
        .await
        .expect("tui session");

    let (web_ready_tx, web_ready_rx) = oneshot::channel::<SocketAddr>();
    let team_domain = "https://team.cloudflareaccess.com";
    let aud = "aud_app_123";
    let web_task = tokio::spawn({
        let sock = sock_path.clone();
        let rx = shutdown_rx.clone();
        async move {
            serve_with_ready(
                WebServerConfig {
                    listen_addr: "127.0.0.1:0".parse().expect("addr"),
                    socket_path: sock,
                    access_team_domain: Some(team_domain.to_owned()),
                    access_aud: Some(aud.to_owned()),
                    public_origin: None,
                    insecure: false,
                    jwks_url_override: Some(jwks_url),
                },
                Some(web_ready_tx),
                rx,
            )
            .await
        }
    });
    let web_addr = web_ready_rx.await.expect("web ready");

    let http = reqwest::Client::new();
    let base = format!("http://{web_addr}");

    // 1. Missing JWT fails closed (401).
    let unauth = http
        .get(format!("{base}/api/bootstrap"))
        .send()
        .await
        .expect("req");
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 2. Wrong audience JWT fails closed (401).
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("now")
        .as_secs() as i64;
    let bad_jwt = sign_es256_jwt(
        &keypair,
        "kid-1",
        team_domain,
        json!("wrong_aud"),
        now + 300,
    );
    let bad_resp = http
        .get(format!("{base}/api/bootstrap"))
        .header("Cf-Access-Jwt-Assertion", bad_jwt)
        .send()
        .await
        .expect("req");
    assert_eq!(bad_resp.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 3. Valid ES256 JWT serves SPA routes and returns CSRF token; expired JWT fails closed.
    let expired_jwt = sign_es256_jwt(&keypair, "kid-1", team_domain, json!([aud]), now - 300);
    let exp_resp = http
        .get(format!("{base}/api/bootstrap"))
        .header("Cf-Access-Jwt-Assertion", expired_jwt)
        .send()
        .await
        .expect("exp");
    assert_eq!(exp_resp.status(), reqwest::StatusCode::UNAUTHORIZED);

    let valid_jwt = sign_es256_jwt(&keypair, "kid-1", team_domain, json!([aud]), now + 300);
    let spa_resp = http
        .get(format!("{base}/settings"))
        .header("Cf-Access-Jwt-Assertion", &valid_jwt)
        .send()
        .await
        .expect("spa");
    assert_eq!(spa_resp.status(), reqwest::StatusCode::OK);
    let spa_html = spa_resp.text().await.expect("html");
    assert!(spa_html.contains("Feilian"));

    let boot = http
        .get(format!("{base}/api/bootstrap"))
        .header("Cf-Access-Jwt-Assertion", &valid_jwt)
        .send()
        .await
        .expect("boot");
    assert_eq!(boot.status(), reqwest::StatusCode::OK);
    let boot_json: Value = boot.json().await.expect("boot json");
    assert_eq!(boot_json["email"], "alice@example.com");
    let csrf = boot_json["csrf_token"].as_str().expect("csrf").to_owned();

    // 4. Cross-site WS upgrade or missing CSRF is blocked (403).
    let mut bad_ws = format!("ws://{web_addr}/api/ws?csrf={csrf}")
        .into_client_request()
        .expect("ws req");
    bad_ws
        .headers_mut()
        .insert("Cf-Access-Jwt-Assertion", valid_jwt.parse().expect("hdr"));
    bad_ws.headers_mut().insert(
        "Origin",
        "https://evil.example.net".parse().expect("origin"),
    );
    bad_ws
        .headers_mut()
        .insert("Host", web_addr.to_string().parse().expect("host"));
    assert!(tokio_tungstenite::connect_async(bad_ws).await.is_err());

    // 5. Authenticated same-origin WS joins TUI session, runs turn, mutates settings/skills/memory.
    let mut ok_ws = format!("ws://{web_addr}/api/ws?csrf={csrf}")
        .into_client_request()
        .expect("ws req");
    ok_ws
        .headers_mut()
        .insert("Cf-Access-Jwt-Assertion", valid_jwt.parse().expect("hdr"));
    ok_ws.headers_mut().insert(
        "Origin",
        format!("http://{web_addr}").parse().expect("origin"),
    );
    ok_ws
        .headers_mut()
        .insert("Host", web_addr.to_string().parse().expect("host"));
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(ok_ws)
        .await
        .expect("ws connect");

    async fn send_req(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        req: Request,
    ) {
        let raw = serde_json::to_string(&req).expect("serialize");
        ws.send(WsMessage::Text(raw.into())).await.expect("send ws");
    }

    // Initialize + SessionList + TurnStart on TUI session.
    send_req(
        &mut ws_stream,
        Request::Initialize {
            client: "web-e2e".to_owned(),
            protocol_version: feilian_protocol::PROTOCOL_VERSION,
        },
    )
    .await;
    let init_frame = ws_stream.next().await.expect("init").expect("msg");
    assert!(matches!(
        serde_json::from_str::<Response>(init_frame.to_text().expect("txt")).expect("resp"),
        Response::Initialized { .. }
    ));

    send_req(
        &mut ws_stream,
        Request::SessionList {
            include_archived: false,
        },
    )
    .await;
    let list_frame = ws_stream.next().await.expect("list").expect("msg");
    let Response::Sessions { sessions } =
        serde_json::from_str::<Response>(list_frame.to_text().expect("txt")).expect("resp")
    else {
        panic!("expected Sessions");
    };
    assert!(sessions.iter().any(|s| s.id == tui_session.id));

    send_req(
        &mut ws_stream,
        Request::TurnStart {
            session_id: tui_session.id.clone(),
            prompt: "Hello from browser".to_owned(),
            attachments: None,
        },
    )
    .await;
    let mut saw_delta = false;
    loop {
        let frame = ws_stream.next().await.expect("frame").expect("msg");
        let txt = frame.to_text().expect("txt");
        let val: Value = serde_json::from_str(txt).expect("json");
        if val.get("event").is_some() {
            if let Ok(ServerEvent::TextDelta { text, .. }) = serde_json::from_value(val)
                && text.contains("Browser joined")
            {
                saw_delta = true;
            }
            continue;
        }
        if matches!(
            serde_json::from_value::<Response>(val).expect("resp"),
            Response::TurnCompleted { .. }
        ) {
            break;
        }
    }
    assert!(saw_delta);

    // Mutate Settings, Skill, and Memory over the exact same WebSocket.
    send_req(
        &mut ws_stream,
        Request::SettingsUpdate {
            update: Box::new(WebSettingsUpdate {
                approval_mode: Some("default".to_owned()),
                max_steps: Some(33),
                ..WebSettingsUpdate::default()
            }),
        },
    )
    .await;
    let set_frame = ws_stream.next().await.expect("set").expect("msg");
    let Response::Settings { settings } =
        serde_json::from_str::<Response>(set_frame.to_text().expect("txt")).expect("resp")
    else {
        panic!("expected Settings");
    };
    assert_eq!(settings.approval_mode, "default");
    assert_eq!(settings.max_steps, 33);

    send_req(&mut ws_stream, Request::SkillsList).await;
    let sk_list = ws_stream.next().await.expect("sk_list").expect("msg");
    assert!(matches!(
        serde_json::from_str::<Response>(sk_list.to_text().expect("txt")).expect("resp"),
        Response::Skills { .. }
    ));

    send_req(
        &mut ws_stream,
        Request::SkillSetEnabled {
            name: "greet".to_owned(),
            enabled: false,
        },
    )
    .await;
    let sk_frame = ws_stream.next().await.expect("sk").expect("msg");
    assert!(matches!(
        serde_json::from_str::<Response>(sk_frame.to_text().expect("txt")).expect("resp"),
        Response::SkillUpdated { enabled: false, .. }
    ));

    send_req(
        &mut ws_stream,
        Request::MemorySet {
            scope: "user".to_owned(),
            key: "editor".to_owned(),
            content: "neovim".to_owned(),
        },
    )
    .await;
    let mem_frame = ws_stream.next().await.expect("mem").expect("msg");
    let Response::Memory { snapshot } =
        serde_json::from_str::<Response>(mem_frame.to_text().expect("txt")).expect("resp")
    else {
        panic!("expected Memory");
    };
    assert_eq!(snapshot.entries.len(), 1);
    assert!(dir.join("USER.md").is_file());

    let _ = shutdown_tx.send(true);
    let _ = ws_stream.close(None).await;
    let _ = web_task.await;
    let _ = gw_task.await;
    mock_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
