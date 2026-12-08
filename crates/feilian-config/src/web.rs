//! Web UI hosting and Cloudflare Access verification settings.
//!
//! Security boundary (`docs/web.md` and `docs/architecture.md §15`):
//! the daemon HTTP server only binds loopback (`127.0.0.1` / `::1`) behind
//! Pingclair, verifies `Cf-Access-Jwt-Assertion` unless explicit loopback-only
//! dev mode (`FEILIAN_WEB_INSECURE=1`) is active, and shows only masked secret tails.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use crate::{
    ConfigError, FileConfig, Result, WireKind, builtin_provider, load_file_config, secrets,
};

pub const DEFAULT_WEB_LISTEN: &str = "127.0.0.1:8080";

/// Resolved configuration for the loopback Web UI host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWebConfig {
    pub home: PathBuf,
    pub enabled: bool,
    pub listen_addr: SocketAddr,
    pub access_team_domain: Option<String>,
    pub access_aud: Option<String>,
    pub public_origin: Option<String>,
    pub insecure: bool,
}

impl ResolvedWebConfig {
    /// Fail closed unless either Cloudflare Access parameters are set or
    /// loopback-only insecure development mode is explicitly enabled.
    pub fn validate_auth_ready(&self) -> Result<()> {
        if !self.listen_addr.ip().is_loopback() {
            return Err(ConfigError::InvalidWebSetting {
                field: "listen_addr",
                reason: format!(
                    "`{}` is not a loopback address; bind 127.0.0.1 or ::1 behind Pingclair",
                    self.listen_addr
                ),
            });
        }
        if self.insecure {
            return Ok(());
        }
        if self.access_team_domain.is_none() {
            return Err(ConfigError::InvalidWebSetting {
                field: "access_team_domain",
                reason: "set [web].access_team_domain (or FEILIAN_CF_TEAM_DOMAIN), or FEILIAN_WEB_INSECURE=1 for local dev".to_owned(),
            });
        }
        if self.access_aud.is_none() {
            return Err(ConfigError::InvalidWebSetting {
                field: "access_aud",
                reason: "set [web].access_aud (or FEILIAN_CF_ACCESS_AUD), or FEILIAN_WEB_INSECURE=1 for local dev".to_owned(),
            });
        }
        Ok(())
    }
}

/// Resolve Web UI host and Cloudflare Access settings from `config.toml` + env.
pub fn resolve_web(home: &Path) -> Result<ResolvedWebConfig> {
    let file = load_file_config(home)?;
    resolve_web_from_file(home, &file)
}

pub fn resolve_web_from_file(home: &Path, file: &FileConfig) -> Result<ResolvedWebConfig> {
    let enabled = env_bool("FEILIAN_WEB_ENABLED")
        .or(file.web.enabled)
        .unwrap_or(false);

    let raw_listen = env_non_empty("FEILIAN_WEB_LISTEN")
        .or_else(|| file.web.listen_addr.clone())
        .unwrap_or_else(|| DEFAULT_WEB_LISTEN.to_owned());
    let listen_addr: SocketAddr =
        raw_listen
            .trim()
            .parse()
            .map_err(|err| ConfigError::InvalidWebSetting {
                field: "listen_addr",
                reason: format!("invalid socket address `{raw_listen}`: {err}"),
            })?;
    if !listen_addr.ip().is_loopback() {
        return Err(ConfigError::InvalidWebSetting {
            field: "listen_addr",
            reason: format!(
                "`{listen_addr}` is not loopback; the web server must listen only on 127.0.0.1 or ::1"
            ),
        });
    }

    let access_team_domain = env_non_empty("FEILIAN_CF_TEAM_DOMAIN")
        .or_else(|| file.web.access_team_domain.clone())
        .map(|s| normalize_team_domain(&s));
    let access_aud = env_non_empty("FEILIAN_CF_ACCESS_AUD")
        .or_else(|| file.web.access_aud.clone())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let public_origin = env_non_empty("FEILIAN_WEB_ORIGIN")
        .or_else(|| file.web.public_origin.clone())
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty());
    let insecure = env_bool("FEILIAN_WEB_INSECURE").unwrap_or(false);

    Ok(ResolvedWebConfig {
        home: home.to_path_buf(),
        enabled,
        listen_addr,
        access_team_domain,
        access_aud,
        public_origin,
        insecure,
    })
}

/// Mask an API key down to its trailing 4 characters (or bullets when short).
pub fn secret_last4(home: &Path, env_var: &str) -> (bool, Option<String>) {
    let Some(val) = secrets::resolve_secret(home, env_var, secrets::may_use_keychain(home)) else {
        return (false, None);
    };
    let count = val.chars().count();
    let tail = if count >= 6 {
        let skip = count.saturating_sub(4);
        val.chars().skip(skip).collect()
    } else {
        "••••".to_owned()
    };
    (true, Some(tail))
}

/// Inspect effective runtime configuration without requiring a present API key,
/// so a user opening the Web Settings page for the first time can still save a key.
pub struct EditableConfigSnapshot {
    pub profile_name: String,
    pub provider: String,
    pub wire: WireKind,
    pub base_url: String,
    pub model: String,
    pub context_window: u32,
    pub api_key_env: String,
    pub api_key_present: bool,
    pub api_key_last4: Option<String>,
    pub approval_mode: String,
    pub approval_timeout_secs: u64,
    pub allow_rules: Vec<String>,
    pub deny_rules: Vec<String>,
    pub review_enabled: bool,
    pub review_model: String,
    pub compact_trigger_messages: usize,
    pub compact_trigger_percent: u8,
    pub keep_recent_tool_results: usize,
    pub max_steps: usize,
    pub search_endpoint: Option<String>,
    pub search_api_key_env: String,
    pub search_api_key_present: bool,
    pub search_api_key_last4: Option<String>,
    pub sandbox_network: bool,
    pub egress_allow: Vec<String>,
    pub egress_deny: Vec<String>,
    pub memory_chars: usize,
    pub user_chars: usize,
    pub memory_max_lines: usize,
    pub feishu_enabled: bool,
    pub feishu_app_id: String,
    pub feishu_app_secret_env: String,
    pub feishu_app_secret_present: bool,
    pub feishu_app_secret_last4: Option<String>,
    pub feishu_domain: String,
    pub feishu_mention_only: bool,
    pub feishu_streaming: bool,
    pub feishu_typing_reaction: bool,
    pub telegram_enabled: bool,
    pub telegram_bot_token_env: String,
    pub telegram_bot_token_present: bool,
    pub telegram_bot_token_last4: Option<String>,
    pub telegram_api_base: String,
    pub telegram_mention_only: bool,
    pub telegram_streaming: bool,
    pub telegram_reaction_on_receive: bool,
    pub telegram_processing_reaction: String,
}

pub fn inspect_editable_settings(home: &Path) -> Result<EditableConfigSnapshot> {
    let file = load_file_config(home)?;
    let profile_name = env_non_empty("FEILIAN_PROFILE")
        .or_else(|| file.profile.clone())
        .unwrap_or_else(|| "default".to_owned());
    let profile_cfg = file.profiles.get(&profile_name);
    let provider = env_non_empty("FEILIAN_PROVIDER")
        .or_else(|| profile_cfg.map(|p| p.provider.clone()))
        .unwrap_or_else(|| "deepseek".to_owned());
    let defaults = builtin_provider(&provider);
    let wire = profile_cfg
        .and_then(|p| p.wire)
        .or_else(|| defaults.as_ref().map(|d| d.wire))
        .unwrap_or(WireKind::ChatCompletions);
    let base_url = env_non_empty("FEILIAN_BASE_URL")
        .or_else(|| profile_cfg.and_then(|p| p.base_url.clone()))
        .or_else(|| defaults.as_ref().map(|d| d.base_url.to_owned()))
        .unwrap_or_default();
    let model = env_non_empty("FEILIAN_MODEL")
        .or_else(|| profile_cfg.and_then(|p| p.model.clone()))
        .or_else(|| {
            defaults
                .as_ref()
                .map(|d| d.default_model.to_owned())
                .filter(|m| !m.is_empty())
        })
        .unwrap_or_default();
    let context_window = profile_cfg
        .and_then(|p| p.context_window)
        .or_else(|| defaults.as_ref().map(|d| d.context_window))
        .unwrap_or(128_000);
    let api_key_env = profile_cfg
        .and_then(|p| p.api_key_env.clone())
        .or_else(|| defaults.as_ref().map(|d| d.key_env.to_owned()))
        .unwrap_or_else(|| "FEILIAN_API_KEY".to_owned());
    let (api_key_present, api_key_last4) = secret_last4(home, &api_key_env);

    let mode = file.approval.mode.unwrap_or_default();
    let approval_mode = match mode {
        crate::ApprovalMode::Default => "default",
        crate::ApprovalMode::Auto => "auto",
        crate::ApprovalMode::DontAsk => "dont_ask",
        crate::ApprovalMode::Bypass => "bypass",
    }
    .to_owned();
    let approval_timeout_secs = file.approval.timeout_secs.unwrap_or(120).clamp(10, 1800);
    let review_enabled = file.review.enabled.unwrap_or(true);
    let review_model = file.review.model.unwrap_or_else(|| model.clone());
    let compact_trigger_messages = file.compaction.trigger_messages.unwrap_or(40);
    let compact_trigger_percent = file.compaction.trigger_percent.unwrap_or(50).clamp(10, 95);
    let keep_recent_tool_results = file.compaction.keep_recent_tool_results.unwrap_or(6);
    let max_steps = file.turn.max_steps.unwrap_or(100);

    let search_endpoint = env_non_empty("FEILIAN_SEARCH_ENDPOINT").or(file.web.search_endpoint);
    let search_api_key_env = file
        .web
        .search_api_key_env
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "FEILIAN_SEARCH_API_KEY".to_owned());
    let (search_api_key_present, search_api_key_last4) = secret_last4(home, &search_api_key_env);

    let feishu = file.im.feishu;
    let feishu_app_secret_env = feishu
        .app_secret_env
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "FEILIAN_FEISHU_APP_SECRET".to_owned());
    let (feishu_app_secret_present, feishu_app_secret_last4) =
        secret_last4(home, &feishu_app_secret_env);
    let feishu_domain = match feishu.domain.as_deref().map(str::trim) {
        Some("lark") => "https://open.larksuite.com".to_owned(),
        Some(url) if url.starts_with("https://") => url.to_owned(),
        _ => "https://open.feishu.cn".to_owned(),
    };

    let telegram = file.im.telegram;
    let telegram_bot_token_env = telegram
        .bot_token_env
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "FEILIAN_TG_BOT_TOKEN".to_owned());
    let (telegram_bot_token_present, telegram_bot_token_last4) =
        secret_last4(home, &telegram_bot_token_env);

    Ok(EditableConfigSnapshot {
        profile_name,
        provider,
        wire,
        base_url,
        model,
        context_window,
        api_key_env,
        api_key_present,
        api_key_last4,
        approval_mode,
        approval_timeout_secs,
        allow_rules: file.approval.allow,
        deny_rules: file.approval.deny,
        review_enabled,
        review_model,
        compact_trigger_messages,
        compact_trigger_percent,
        keep_recent_tool_results,
        max_steps,
        search_endpoint,
        search_api_key_env,
        search_api_key_present,
        search_api_key_last4,
        sandbox_network: file.sandbox.network,
        egress_allow: file.sandbox.egress.allow,
        egress_deny: file.sandbox.egress.deny,
        memory_chars: file.memory.memory_chars.unwrap_or(2200),
        user_chars: file.memory.user_chars.unwrap_or(1375),
        memory_max_lines: file.memory.max_lines.unwrap_or(200),
        feishu_enabled: feishu.enabled,
        feishu_app_id: feishu.app_id.unwrap_or_default(),
        feishu_app_secret_env,
        feishu_app_secret_present,
        feishu_app_secret_last4,
        feishu_domain,
        feishu_mention_only: feishu
            .mention_only_in_groups
            .or(file.im.mention_only_in_groups)
            .unwrap_or(true),
        feishu_streaming: feishu.streaming.unwrap_or(true),
        feishu_typing_reaction: feishu.typing_reaction.unwrap_or(true),
        telegram_enabled: telegram.enabled,
        telegram_bot_token_env,
        telegram_bot_token_present,
        telegram_bot_token_last4,
        telegram_api_base: telegram
            .api_base
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://api.telegram.org".to_owned()),
        telegram_mention_only: telegram
            .mention_only_in_groups
            .or(file.im.mention_only_in_groups)
            .unwrap_or(true),
        telegram_streaming: telegram.streaming.unwrap_or(true),
        telegram_reaction_on_receive: telegram.reaction_on_receive.unwrap_or(true),
        telegram_processing_reaction: telegram
            .processing_reaction
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "👀".to_owned()),
    })
}

fn normalize_team_domain(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    }
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|s| !s.trim().is_empty())
}

fn env_bool(key: &str) -> Option<bool> {
    let raw = std::env::var(key).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_loopback_web_listen_address() {
        let mut file = FileConfig::default();
        file.web.enabled = Some(true);
        file.web.listen_addr = Some("0.0.0.0:8080".to_owned());
        let err = resolve_web_from_file(Path::new("/tmp/none"), &file).expect_err("must reject");
        assert!(err.to_string().contains("loopback"), "{err}");
    }

    #[test]
    fn accepts_loopback_with_normalized_team_domain() {
        let mut file = FileConfig::default();
        file.web.enabled = Some(true);
        file.web.listen_addr = Some("127.0.0.1:9090".to_owned());
        file.web.access_team_domain = Some("zzy.cloudflareaccess.com/".to_owned());
        file.web.access_aud = Some("aud_123".to_owned());
        let cfg = resolve_web_from_file(Path::new("/tmp/none"), &file).expect("resolve");
        assert!(cfg.enabled);
        assert_eq!(cfg.listen_addr.port(), 9090);
        assert_eq!(
            cfg.access_team_domain.as_deref(),
            Some("https://zzy.cloudflareaccess.com")
        );
        cfg.validate_auth_ready().expect("auth ready");
    }
}
