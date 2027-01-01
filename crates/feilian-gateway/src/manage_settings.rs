//! Extended Settings view assembly and section patching for `manage_rpc`.

use std::path::Path;

use feilian_config::secrets::{may_use_keychain, store_secret};
use feilian_config::web::EditableConfigSnapshot;
use feilian_config::{FileConfig, WireKind};
use feilian_protocol::{WebSettingsUpdate, WebSettingsView};

use crate::ModelConfig;

pub(crate) fn view_from_snapshot(
    snap: EditableConfigSnapshot,
    live: &ModelConfig,
    persona: Option<String>,
) -> WebSettingsView {
    let (present, last4) = if snap.api_key_present {
        (true, snap.api_key_last4)
    } else {
        mask_live_key(&live.api_key)
    };
    WebSettingsView {
        profile_name: snap.profile_name,
        provider: snap.provider,
        wire: wire_name(snap.wire).to_owned(),
        base_url: snap.base_url,
        model: snap.model,
        api_key_env: snap.api_key_env,
        api_key_present: present,
        api_key_last4: last4,
        approval_mode: snap.approval_mode,
        review_enabled: snap.review_enabled,
        review_model: snap.review_model,
        compact_trigger_messages: snap.compact_trigger_messages,
        compact_trigger_percent: snap.compact_trigger_percent,
        max_steps: snap.max_steps,
        persona,
        context_window: Some(snap.context_window),
        search_endpoint: snap.search_endpoint,
        search_api_key_env: Some(snap.search_api_key_env),
        search_api_key_present: Some(snap.search_api_key_present),
        search_api_key_last4: snap.search_api_key_last4,
        approval_timeout_secs: Some(snap.approval_timeout_secs),
        allow_rules: Some(snap.allow_rules),
        deny_rules: Some(snap.deny_rules),
        sandbox_network: Some(snap.sandbox_network),
        egress_allow: Some(snap.egress_allow),
        egress_deny: Some(snap.egress_deny),
        keep_recent_tool_results: Some(snap.keep_recent_tool_results),
        memory_chars: Some(snap.memory_chars),
        user_chars: Some(snap.user_chars),
        memory_max_lines: Some(snap.memory_max_lines),
        feishu_enabled: Some(snap.feishu_enabled),
        feishu_app_id: Some(snap.feishu_app_id),
        feishu_app_secret_env: Some(snap.feishu_app_secret_env),
        feishu_app_secret_present: Some(snap.feishu_app_secret_present),
        feishu_app_secret_last4: snap.feishu_app_secret_last4,
        feishu_domain: Some(snap.feishu_domain),
        feishu_mention_only: Some(snap.feishu_mention_only),
        feishu_streaming: Some(snap.feishu_streaming),
        feishu_typing_reaction: Some(snap.feishu_typing_reaction),
        telegram_enabled: Some(snap.telegram_enabled),
        telegram_bot_token_env: Some(snap.telegram_bot_token_env),
        telegram_bot_token_present: Some(snap.telegram_bot_token_present),
        telegram_bot_token_last4: snap.telegram_bot_token_last4,
        telegram_api_base: Some(snap.telegram_api_base),
        telegram_mention_only: Some(snap.telegram_mention_only),
        telegram_streaming: Some(snap.telegram_streaming),
        telegram_reaction_on_receive: Some(snap.telegram_reaction_on_receive),
        telegram_processing_reaction: Some(snap.telegram_processing_reaction),
    }
}

pub(crate) fn fallback_view(
    live: &ModelConfig,
    approval_mode: String,
    persona: Option<String>,
) -> WebSettingsView {
    let (present, last4) = mask_live_key(&live.api_key);
    WebSettingsView {
        profile_name: "default".to_owned(),
        provider: live.provider.clone(),
        wire: wire_name(live.wire).to_owned(),
        base_url: live.base_url.clone(),
        model: live.model.clone(),
        api_key_env: "FEILIAN_API_KEY".to_owned(),
        api_key_present: present,
        api_key_last4: last4,
        approval_mode,
        review_enabled: live.auto_review,
        review_model: live.review_model.clone(),
        compact_trigger_messages: live.compact_trigger_messages,
        compact_trigger_percent: live.compact_trigger_percent,
        max_steps: live.max_steps,
        persona,
        context_window: Some(live.context_window),
        search_endpoint: live.search_endpoint.clone(),
        search_api_key_env: Some("FEILIAN_SEARCH_API_KEY".to_owned()),
        search_api_key_present: Some(live.search_api_key.is_some()),
        search_api_key_last4: live
            .search_api_key
            .as_deref()
            .and_then(|s| mask_live_key(s).1),
        approval_timeout_secs: Some(live.approval_timeout_secs),
        allow_rules: Some(live.allow_rules.clone()),
        deny_rules: Some(live.deny_rules.clone()),
        sandbox_network: Some(false),
        egress_allow: Some(Vec::new()),
        egress_deny: Some(Vec::new()),
        keep_recent_tool_results: Some(live.microcompact_keep_recent),
        memory_chars: Some(live.memory_budgets.memory_chars),
        user_chars: Some(live.memory_budgets.user_chars),
        memory_max_lines: Some(live.memory_budgets.max_lines),
        feishu_enabled: None,
        feishu_app_id: None,
        feishu_app_secret_env: None,
        feishu_app_secret_present: None,
        feishu_app_secret_last4: None,
        feishu_domain: None,
        feishu_mention_only: None,
        feishu_streaming: None,
        feishu_typing_reaction: None,
        telegram_enabled: None,
        telegram_bot_token_env: None,
        telegram_bot_token_present: None,
        telegram_bot_token_last4: None,
        telegram_api_base: None,
        telegram_mention_only: None,
        telegram_streaming: None,
        telegram_reaction_on_receive: None,
        telegram_processing_reaction: None,
    }
}

pub(crate) fn apply_extended_patches(
    home: &Path,
    cfg: &mut FileConfig,
    profile_key: &str,
    update: &WebSettingsUpdate,
    live: &mut ModelConfig,
) -> std::result::Result<(), String> {
    patch_model_extras(cfg, profile_key, update, live)?;
    patch_safety_and_memory(cfg, update, live);
    patch_search_section(home, cfg, update, live)?;
    patch_im_sections(home, cfg, update)?;
    Ok(())
}

fn patch_model_extras(
    cfg: &mut FileConfig,
    profile_key: &str,
    update: &WebSettingsUpdate,
    live: &mut ModelConfig,
) -> std::result::Result<(), String> {
    let Some(profile) = cfg.profiles.get_mut(profile_key) else {
        return Ok(());
    };
    if let Some(raw_wire) = update.wire.as_deref() {
        let parsed = parse_wire(raw_wire)?;
        profile.wire = Some(parsed);
        live.wire = parsed;
    }
    if let Some(ctx) = update.context_window {
        let clamped = ctx.clamp(4_096, 2_000_000);
        profile.context_window = Some(clamped);
        live.context_window = clamped;
    }
    if let Some(env_name) = update.api_key_env.as_deref().map(str::trim)
        && !env_name.is_empty()
    {
        profile.api_key_env = Some(env_name.to_owned());
    }
    Ok(())
}

fn patch_safety_and_memory(
    cfg: &mut FileConfig,
    update: &WebSettingsUpdate,
    live: &mut ModelConfig,
) {
    if let Some(secs) = update.approval_timeout_secs {
        let clamped = secs.clamp(10, 1800);
        cfg.approval.timeout_secs = Some(clamped);
        live.approval_timeout_secs = clamped;
    }
    if let Some(allow) = update.allow_rules.as_deref() {
        let cleaned = clean_string_list(allow);
        cfg.approval.allow = cleaned.clone();
        live.allow_rules = cleaned;
    }
    if let Some(deny) = update.deny_rules.as_deref() {
        let cleaned = clean_string_list(deny);
        cfg.approval.deny = cleaned.clone();
        live.deny_rules = cleaned;
    }
    if let Some(keep) = update.keep_recent_tool_results {
        let clamped = keep.clamp(1, 50);
        cfg.compaction.keep_recent_tool_results = Some(clamped);
        live.microcompact_keep_recent = clamped;
    }
    if let Some(net) = update.sandbox_network {
        cfg.sandbox.network = net;
    }
    if let Some(allow) = update.egress_allow.as_deref() {
        cfg.sandbox.egress.allow = clean_string_list(allow);
    }
    if let Some(deny) = update.egress_deny.as_deref() {
        cfg.sandbox.egress.deny = clean_string_list(deny);
    }
    if let Some(v) = update.memory_chars {
        let clamped = v.clamp(200, 50_000);
        cfg.memory.memory_chars = Some(clamped);
        live.memory_budgets.memory_chars = clamped;
    }
    if let Some(v) = update.user_chars {
        let clamped = v.clamp(200, 50_000);
        cfg.memory.user_chars = Some(clamped);
        live.memory_budgets.user_chars = clamped;
    }
    if let Some(v) = update.memory_max_lines {
        let clamped = v.clamp(20, 2000);
        cfg.memory.max_lines = Some(clamped);
        live.memory_budgets.max_lines = clamped;
    }
}

fn patch_search_section(
    home: &Path,
    cfg: &mut FileConfig,
    update: &WebSettingsUpdate,
    live: &mut ModelConfig,
) -> std::result::Result<(), String> {
    if let Some(endpoint) = update.search_endpoint.as_deref().map(str::trim) {
        cfg.web.search_endpoint = if endpoint.is_empty() {
            None
        } else {
            Some(endpoint.to_owned())
        };
        live.search_endpoint = cfg.web.search_endpoint.clone();
    }
    if let Some(env_name) = update.search_api_key_env.as_deref().map(str::trim)
        && !env_name.is_empty()
    {
        cfg.web.search_api_key_env = Some(env_name.to_owned());
    }
    if let Some(secret) = update.search_api_key.as_deref() {
        let env_var = cfg
            .web
            .search_api_key_env
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "FEILIAN_SEARCH_API_KEY".to_owned());
        if let Some(saved) = save_optional_secret(home, &env_var, secret)? {
            cfg.web.search_api_key_env = Some(env_var);
            live.search_api_key = Some(saved);
        }
    }
    Ok(())
}

fn patch_im_sections(
    home: &Path,
    cfg: &mut FileConfig,
    update: &WebSettingsUpdate,
) -> std::result::Result<(), String> {
    if let Some(v) = update.feishu_enabled {
        cfg.im.feishu.enabled = v;
    }
    if let Some(id) = update.feishu_app_id.as_deref().map(str::trim) {
        cfg.im.feishu.app_id = (!id.is_empty()).then(|| id.to_owned());
    }
    if let Some(env_name) = update.feishu_app_secret_env.as_deref().map(str::trim)
        && !env_name.is_empty()
    {
        cfg.im.feishu.app_secret_env = Some(env_name.to_owned());
    }
    if let Some(secret) = update.feishu_app_secret.as_deref() {
        let env_var = cfg
            .im
            .feishu
            .app_secret_env
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "FEILIAN_FEISHU_APP_SECRET".to_owned());
        save_optional_secret(home, &env_var, secret)?;
    }
    if let Some(domain) = update.feishu_domain.as_deref().map(str::trim)
        && !domain.is_empty()
    {
        cfg.im.feishu.domain = Some(domain.to_owned());
    }
    if let Some(v) = update.feishu_mention_only {
        cfg.im.feishu.mention_only_in_groups = Some(v);
    }
    if let Some(v) = update.feishu_streaming {
        cfg.im.feishu.streaming = Some(v);
    }
    if let Some(v) = update.feishu_typing_reaction {
        cfg.im.feishu.typing_reaction = Some(v);
    }

    if let Some(v) = update.telegram_enabled {
        cfg.im.telegram.enabled = v;
    }
    if let Some(env_name) = update.telegram_bot_token_env.as_deref().map(str::trim)
        && !env_name.is_empty()
    {
        cfg.im.telegram.bot_token_env = Some(env_name.to_owned());
    }
    if let Some(token) = update.telegram_bot_token.as_deref() {
        let env_var = cfg
            .im
            .telegram
            .bot_token_env
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "FEILIAN_TG_BOT_TOKEN".to_owned());
        save_optional_secret(home, &env_var, token)?;
    }
    if let Some(base) = update.telegram_api_base.as_deref().map(str::trim) {
        cfg.im.telegram.api_base = (!base.is_empty()).then(|| base.to_owned());
    }
    if let Some(v) = update.telegram_mention_only {
        cfg.im.telegram.mention_only_in_groups = Some(v);
    }
    if let Some(v) = update.telegram_streaming {
        cfg.im.telegram.streaming = Some(v);
    }
    if let Some(v) = update.telegram_reaction_on_receive {
        cfg.im.telegram.reaction_on_receive = Some(v);
    }
    if let Some(emoji) = update
        .telegram_processing_reaction
        .as_deref()
        .map(str::trim)
    {
        cfg.im.telegram.processing_reaction = (!emoji.is_empty()).then(|| emoji.to_owned());
    }
    Ok(())
}

fn save_optional_secret(
    home: &Path,
    env_var: &str,
    raw: &str,
) -> std::result::Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    store_secret(home, env_var, trimmed, may_use_keychain(home)).map_err(|e| e.to_string())?;
    Ok(Some(trimmed.to_owned()))
}

fn clean_string_list(items: &[String]) -> Vec<String> {
    items
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_wire(raw: &str) -> std::result::Result<WireKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "chat_completions" | "chat-completions" => Ok(WireKind::ChatCompletions),
        "responses" => Ok(WireKind::Responses),
        "anthropic_messages" | "anthropic-messages" | "anthropic" => {
            Ok(WireKind::AnthropicMessages)
        }
        "gemini" | "google_ai_studio" | "gemini_generate_content" => Ok(WireKind::Gemini),
        other => Err(format!(
            "unknown wire `{other}`; expected chat_completions, responses, anthropic_messages, or gemini"
        )),
    }
}

pub(crate) fn mask_live_key(val: &str) -> (bool, Option<String>) {
    if val.is_empty() {
        return (false, None);
    }
    let count = val.chars().count();
    let tail = if count >= 6 {
        val.chars().skip(count.saturating_sub(4)).collect()
    } else {
        "••••".to_owned()
    };
    (true, Some(tail))
}

pub(crate) fn wire_name(wire: WireKind) -> &'static str {
    match wire {
        WireKind::ChatCompletions => "chat_completions",
        WireKind::Responses => "responses",
        WireKind::AnthropicMessages => "anthropic_messages",
        WireKind::Gemini => "gemini",
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use feilian_config::{ApprovalMode, HooksSection, WireKind};
    use feilian_protocol::{Request, Response, WebSettingsUpdate};
    use feilian_store::Store;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;
    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

    use crate::{Gateway, ModelConfig};

    async fn send_rpc(
        writer: &mut OwnedWriteHalf,
        reader: &mut BufReader<OwnedReadHalf>,
        req: Request,
    ) -> Response {
        let encoded = serde_json::to_string(&req).expect("encode");
        writer
            .write_all(format!("{encoded}\n").as_bytes())
            .await
            .expect("write");
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read");
        serde_json::from_str::<Response>(line.trim()).expect("decode")
    }

    #[tokio::test]
    async fn session_delete_and_extended_settings_update_round_trip() {
        let dir = std::env::temp_dir().join(format!("feilian-gw-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let socket = dir.join("feilian.sock");
        let store = Arc::new(Store::open(dir.join("feilian.db")).expect("db"));
        let model = ModelConfig {
            provider: "deepseek".to_owned(),
            wire: WireKind::ChatCompletions,
            base_url: "http://127.0.0.1:0".to_owned(),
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
            home: Some(dir.clone()),
            memory_budgets: feilian_memory::MemoryBudgets::default(),
            hooks: HooksSection::default(),
            gemini: feilian_config::GeminiSection::default(),
        };
        let gateway = Arc::new(Gateway::new(Arc::clone(&store), model, &dir));
        let (listener, _) = Gateway::bind(&socket).await.expect("bind");
        let gw_clone = Arc::clone(&gateway);
        let server = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ = gw_clone.handle(stream).await;
            }
        });

        let stream = UnixStream::connect(&socket).await.expect("conn");
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        let Response::Session { session } = send_rpc(
            &mut write_half,
            &mut reader,
            Request::SessionCreate {
                title: "temp".to_owned(),
                cwd: dir.display().to_string(),
                interactive: Some(true),
            },
        )
        .await
        else {
            panic!("expected session");
        };

        assert!(matches!(
            send_rpc(
                &mut write_half,
                &mut reader,
                Request::SessionDelete {
                    session_id: session.id.clone(),
                },
            )
            .await,
            Response::SessionDeleted { .. }
        ));
        assert!(store.session(&session.id).expect("check").is_none());

        let Response::Settings { settings } = send_rpc(
            &mut write_half,
            &mut reader,
            Request::SettingsUpdate {
                update: Box::new(WebSettingsUpdate {
                    sandbox_network: Some(true),
                    search_endpoint: Some("https://search.example.com".to_owned()),
                    search_api_key: Some("srch_secret_9999".to_owned()),
                    telegram_enabled: Some(true),
                    telegram_processing_reaction: Some("👀".to_owned()),
                    memory_chars: Some(3000),
                    ..WebSettingsUpdate::default()
                }),
            },
        )
        .await
        else {
            panic!("expected settings");
        };
        assert_eq!(settings.sandbox_network, Some(true));
        assert_eq!(
            settings.search_endpoint.as_deref(),
            Some("https://search.example.com")
        );
        assert_eq!(settings.search_api_key_present, Some(true));
        assert_eq!(settings.search_api_key_last4.as_deref(), Some("9999"));
        assert_eq!(settings.telegram_enabled, Some(true));
        assert_eq!(settings.telegram_processing_reaction.as_deref(), Some("👀"));
        assert_eq!(settings.memory_chars, Some(3000));

        drop(write_half);
        let _ = server.await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
