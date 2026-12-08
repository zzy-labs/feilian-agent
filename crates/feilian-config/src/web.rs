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
    pub api_key_env: String,
    pub api_key_present: bool,
    pub api_key_last4: Option<String>,
    pub approval_mode: String,
    pub review_enabled: bool,
    pub review_model: String,
    pub compact_trigger_messages: usize,
    pub compact_trigger_percent: u8,
    pub max_steps: usize,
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
    let review_enabled = file.review.enabled.unwrap_or(true);
    let review_model = file.review.model.unwrap_or_else(|| model.clone());
    let compact_trigger_messages = file.compaction.trigger_messages.unwrap_or(40);
    let compact_trigger_percent = file.compaction.trigger_percent.unwrap_or(50).clamp(10, 95);
    let max_steps = file.turn.max_steps.unwrap_or(100);

    Ok(EditableConfigSnapshot {
        profile_name,
        provider,
        wire,
        base_url,
        model,
        api_key_env,
        api_key_present,
        api_key_last4,
        approval_mode,
        review_enabled,
        review_model,
        compact_trigger_messages,
        compact_trigger_percent,
        max_steps,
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
