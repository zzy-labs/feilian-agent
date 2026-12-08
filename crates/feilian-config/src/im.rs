//! IM platform gateway configuration and credential resolution.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{ApprovalMode, ConfigError, Result, load_file_config, secrets};

/// Configured IM platform gateways under `[im]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ImSection {
    #[serde(default)]
    pub default_cwd: Option<String>,
    #[serde(default)]
    pub mention_only_in_groups: Option<bool>,
    #[serde(default)]
    pub group_sessions_per_user: Option<bool>,
    #[serde(default)]
    pub feishu: FeishuConfig,
    #[serde(default)]
    pub telegram: TelegramConfig,
}

/// Feishu / Lark bot configuration under `[im.feishu]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FeishuConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub app_secret_env: Option<String>,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub default_cwd: Option<String>,
    #[serde(default)]
    pub mention_only_in_groups: Option<bool>,
    #[serde(default)]
    pub group_sessions_per_user: Option<bool>,
    #[serde(default)]
    pub interactive_cards: Option<bool>,
    #[serde(default)]
    pub approval_mode: Option<ApprovalMode>,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
    #[serde(default)]
    pub allowed_users: Vec<String>,
    #[serde(default)]
    pub allowed_chats: Vec<String>,
    #[serde(default)]
    pub allow_all_users: bool,
    #[serde(default)]
    pub streaming: Option<bool>,
    #[serde(default)]
    pub show_thinking: Option<bool>,
    #[serde(default)]
    pub show_tool_timeline: Option<bool>,
    #[serde(default)]
    pub throttle_ms: Option<u64>,
    #[serde(default)]
    pub typing_reaction: Option<bool>,
    #[serde(default)]
    pub language: Option<String>,
}

/// Resolved Feishu runtime settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFeishuConfig {
    pub home: PathBuf,
    pub app_id: String,
    pub app_secret: String,
    pub base_url: String,
    pub default_cwd: Option<PathBuf>,
    pub mention_only_in_groups: bool,
    pub group_sessions_per_user: bool,
    pub interactive_cards: bool,
    pub approval_mode: ApprovalMode,
    pub approval_timeout_secs: u64,
    pub allowed_users: Vec<String>,
    pub allowed_chats: Vec<String>,
    pub allow_all_users: bool,
    pub streaming: bool,
    pub show_thinking: bool,
    pub show_tool_timeline: bool,
    pub throttle_ms: u64,
    pub typing_reaction: bool,
    pub language: String,
}

/// Telegram bot configuration under `[im.telegram]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TelegramConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub bot_token_env: Option<String>,
    #[serde(default)]
    pub api_base: Option<String>,
    #[serde(default)]
    pub default_cwd: Option<String>,
    #[serde(default)]
    pub mention_only_in_groups: Option<bool>,
    #[serde(default)]
    pub group_sessions_per_user: Option<bool>,
    #[serde(default)]
    pub interactive_keyboards: Option<bool>,
    #[serde(default)]
    pub approval_mode: Option<ApprovalMode>,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
    #[serde(default)]
    pub allowed_users: Vec<String>,
    #[serde(default)]
    pub allowed_chats: Vec<String>,
    #[serde(default)]
    pub allowed_topics: Vec<String>,
    #[serde(default)]
    pub allow_all_users: bool,
    #[serde(default)]
    pub streaming: Option<bool>,
    #[serde(default)]
    pub throttle_ms: Option<u64>,
    #[serde(default)]
    pub typing_indicator: Option<bool>,
    #[serde(default)]
    pub reaction_on_receive: Option<bool>,
    #[serde(default)]
    pub processing_reaction: Option<String>,
    #[serde(default)]
    pub media_staging_dir: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

/// Resolved Telegram runtime settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTelegramConfig {
    pub home: PathBuf,
    pub bot_token: String,
    pub api_base: String,
    pub media_staging_dir: PathBuf,
    pub default_cwd: Option<PathBuf>,
    pub mention_only_in_groups: bool,
    pub group_sessions_per_user: bool,
    pub interactive_keyboards: bool,
    pub approval_mode: ApprovalMode,
    pub approval_timeout_secs: u64,
    pub allowed_users: Vec<String>,
    pub allowed_chats: Vec<String>,
    pub allowed_topics: Vec<String>,
    pub allow_all_users: bool,
    pub streaming: bool,
    pub throttle_ms: u64,
    pub typing_indicator: bool,
    pub reaction_on_receive: bool,
    pub processing_reaction: String,
    pub language: String,
}

/// Resolve `[im.feishu]` when enabled, without requiring LLM provider secrets.
pub fn resolve_feishu(home: &Path) -> Result<Option<ResolvedFeishuConfig>> {
    let file = load_file_config(home)?;
    let env_enabled = std::env::var("FEILIAN_FEISHU_ENABLED")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"));
    let cfg = file.im.feishu;
    if !cfg.enabled && !env_enabled {
        return Ok(None);
    }

    let app_id = std::env::var("FEILIAN_FEISHU_APP_ID")
        .ok()
        .filter(|s| !s.is_empty())
        .or(cfg.app_id)
        .ok_or_else(|| ConfigError::MissingImSetting {
            platform: "feishu".to_owned(),
            field: "app_id",
            hint: "set [im.feishu].app_id in config.toml or FEILIAN_FEISHU_APP_ID".to_owned(),
        })?;

    let secret_env = cfg
        .app_secret_env
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "FEILIAN_FEISHU_APP_SECRET".to_owned());
    let app_secret = secrets::resolve_secret(home, &secret_env, secrets::may_use_keychain(home))
        .ok_or_else(|| ConfigError::MissingImSetting {
            platform: "feishu".to_owned(),
            field: "app_secret",
            hint: format!("run `feilian config set-secret {secret_env} <SECRET>`"),
        })?;

    let raw_domain = std::env::var("FEILIAN_FEISHU_DOMAIN")
        .ok()
        .filter(|s| !s.is_empty())
        .or(cfg.domain)
        .unwrap_or_else(|| "feishu".to_owned());
    let base_url = resolve_feishu_base_url(&raw_domain);

    let default_cwd = cfg
        .default_cwd
        .or(file.im.default_cwd)
        .filter(|s| !s.trim().is_empty())
        // `~` is a path the user typed, not a directory named "~".
        .map(|s| crate::expand_home(&s));
    let interactive_cards = cfg.interactive_cards.unwrap_or(true);
    let approval_mode = cfg.approval_mode.unwrap_or(if interactive_cards {
        ApprovalMode::Default
    } else {
        ApprovalMode::DontAsk
    });
    let approval_timeout_secs = cfg
        .approval_timeout_secs
        .or(file.approval.timeout_secs)
        .unwrap_or(120)
        .clamp(10, 1800);
    let language = normalize_im_language(cfg.language.as_deref());

    Ok(Some(ResolvedFeishuConfig {
        home: home.to_path_buf(),
        app_id,
        app_secret,
        base_url,
        default_cwd,
        mention_only_in_groups: cfg
            .mention_only_in_groups
            .or(file.im.mention_only_in_groups)
            .unwrap_or(true),
        group_sessions_per_user: cfg
            .group_sessions_per_user
            .or(file.im.group_sessions_per_user)
            .unwrap_or(true),
        interactive_cards,
        approval_mode,
        approval_timeout_secs,
        allowed_users: cfg.allowed_users,
        allowed_chats: cfg.allowed_chats,
        allow_all_users: cfg.allow_all_users,
        streaming: cfg.streaming.unwrap_or(true),
        show_thinking: cfg.show_thinking.unwrap_or(true),
        show_tool_timeline: cfg.show_tool_timeline.unwrap_or(true),
        throttle_ms: cfg.throttle_ms.unwrap_or(350).clamp(150, 2000),
        typing_reaction: cfg.typing_reaction.unwrap_or(true),
        language,
    }))
}

fn resolve_feishu_base_url(domain: &str) -> String {
    let trimmed = domain.trim();
    if trimmed.eq_ignore_ascii_case("lark") {
        "https://open.larksuite.com".to_owned()
    } else if trimmed.eq_ignore_ascii_case("feishu") || trimmed.is_empty() {
        "https://open.feishu.cn".to_owned()
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.trim_end_matches('/').to_owned()
    } else {
        "https://open.feishu.cn".to_owned()
    }
}

/// Resolve `[im.telegram]` when enabled, without requiring LLM provider secrets.
pub fn resolve_telegram(home: &Path) -> Result<Option<ResolvedTelegramConfig>> {
    let file = load_file_config(home)?;
    let env_enabled = std::env::var("FEILIAN_TG_ENABLED")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"));
    let cfg = file.im.telegram;
    if !cfg.enabled && !env_enabled {
        return Ok(None);
    }

    let token_env = cfg
        .bot_token_env
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "FEILIAN_TG_BOT_TOKEN".to_owned());
    let bot_token = secrets::resolve_secret(home, &token_env, secrets::may_use_keychain(home))
        .ok_or_else(|| ConfigError::MissingImSetting {
            platform: "telegram".to_owned(),
            field: "bot_token",
            hint: format!("run `feilian config set-secret {token_env} <BOT_TOKEN>`"),
        })?;

    let api_base = std::env::var("FEILIAN_TG_API_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or(cfg.api_base)
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .unwrap_or_else(|| "https://api.telegram.org".to_owned());

    let media_staging_dir = cfg
        .media_staging_dir
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("im-staging"));
    let default_cwd = cfg
        .default_cwd
        .or(file.im.default_cwd)
        .filter(|s| !s.trim().is_empty())
        // `~` is a path the user typed, not a directory named "~".
        .map(|s| crate::expand_home(&s));
    let interactive_keyboards = cfg.interactive_keyboards.unwrap_or(true);
    let approval_mode = cfg.approval_mode.unwrap_or(if interactive_keyboards {
        ApprovalMode::Default
    } else {
        ApprovalMode::DontAsk
    });
    let approval_timeout_secs = cfg
        .approval_timeout_secs
        .or(file.approval.timeout_secs)
        .unwrap_or(120)
        .clamp(10, 1800);
    let processing_reaction = cfg
        .processing_reaction
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "👀".to_owned());

    Ok(Some(ResolvedTelegramConfig {
        home: home.to_path_buf(),
        bot_token,
        api_base,
        media_staging_dir,
        default_cwd,
        mention_only_in_groups: cfg
            .mention_only_in_groups
            .or(file.im.mention_only_in_groups)
            .unwrap_or(true),
        group_sessions_per_user: cfg
            .group_sessions_per_user
            .or(file.im.group_sessions_per_user)
            .unwrap_or(true),
        interactive_keyboards,
        approval_mode,
        approval_timeout_secs,
        allowed_users: cfg.allowed_users,
        allowed_chats: cfg.allowed_chats,
        allowed_topics: cfg.allowed_topics,
        allow_all_users: cfg.allow_all_users,
        streaming: cfg.streaming.unwrap_or(true),
        throttle_ms: cfg.throttle_ms.unwrap_or(800).clamp(400, 3000),
        typing_indicator: cfg.typing_indicator.unwrap_or(true),
        reaction_on_receive: cfg.reaction_on_receive.unwrap_or(true),
        processing_reaction,
        language: normalize_im_language(cfg.language.as_deref()),
    }))
}

fn normalize_im_language(raw: Option<&str>) -> String {
    let normalized = raw.unwrap_or("en").trim().to_ascii_lowercase();
    if normalized.starts_with("zh") {
        "zh".to_owned()
    } else {
        "en".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_feishu_im_config_without_llm_secret() {
        let home = std::env::temp_dir().join(format!("feilian-cfg-feishu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).expect("mkdir");
        std::fs::write(
            home.join("config.toml"),
            r#"
[im]
default_cwd = "/tmp/ws"

[im.feishu]
enabled = true
app_id = "cli_test_123"
domain = "lark"
allowed_users = ["ou_alice"]
language = "zh-CN"
throttle_ms = 400
"#,
        )
        .expect("write toml");
        secrets::store_secret(&home, "FEILIAN_FEISHU_APP_SECRET", "sec_123", false)
            .expect("secret");

        let feishu = resolve_feishu(&home)
            .expect("resolve feishu")
            .expect("enabled");
        assert_eq!(feishu.app_id, "cli_test_123");
        assert_eq!(feishu.app_secret, "sec_123");
        assert_eq!(feishu.base_url, "https://open.larksuite.com");
        assert_eq!(feishu.default_cwd, Some(PathBuf::from("/tmp/ws")));
        assert_eq!(feishu.language, "zh");
        assert_eq!(feishu.throttle_ms, 400);
        assert!(feishu.interactive_cards);
        assert_eq!(feishu.approval_mode, ApprovalMode::Default);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn resolves_telegram_im_config_without_llm_secret() {
        let home = std::env::temp_dir().join(format!("feilian-cfg-tg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).expect("mkdir");
        std::fs::write(
            home.join("config.toml"),
            r#"
[im.telegram]
enabled = true
allowed_users = ["10001"]
allowed_topics = ["1", "42"]
throttle_ms = 600
language = "zh-CN"
"#,
        )
        .expect("write toml");
        secrets::store_secret(&home, "FEILIAN_TG_BOT_TOKEN", "123:abc_token", false)
            .expect("secret");

        let tg = resolve_telegram(&home)
            .expect("resolve telegram")
            .expect("enabled");
        assert_eq!(tg.bot_token, "123:abc_token");
        assert_eq!(tg.api_base, "https://api.telegram.org");
        assert_eq!(tg.processing_reaction, "👀");
        assert!(tg.reaction_on_receive);
        assert!(tg.typing_indicator);
        assert_eq!(tg.allowed_topics, vec!["1", "42"]);
        assert_eq!(tg.language, "zh");
        assert_eq!(tg.throttle_ms, 600);
        assert_eq!(tg.media_staging_dir, home.join("im-staging"));

        let _ = std::fs::remove_dir_all(&home);
    }
}
