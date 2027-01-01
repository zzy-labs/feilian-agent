//! Layered configuration for Feilian.
//!
//! Precedence: CLI overrides > environment variables > `<FEILIAN_HOME>/config.toml`
//! > built-in defaults. Secrets come from env -> OS keychain -> `secrets.env`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub mod audio;
pub mod diagnostics;
pub mod im;
pub mod secrets;
pub mod web;

pub use audio::{
    AudioSection, AudioSttMode, DEFAULT_GEMINI_BASE_URL, DEFAULT_STT_API_KEY_ENV,
    DEFAULT_STT_MAX_BYTES, DEFAULT_STT_MODEL, DEFAULT_STT_PROMPT, ResolvedAudioConfig,
    resolve_audio_stt, resolve_audio_stt_from_section,
};

pub use im::{
    FeishuConfig, ImSection, ResolvedFeishuConfig, ResolvedTelegramConfig, TelegramConfig,
    resolve_feishu, resolve_telegram,
};
pub use web::{ResolvedWebConfig, resolve_web};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("failed to read or write config")]
    Io(#[from] std::io::Error),
    #[error("invalid TOML in config.toml: {0}")]
    TomlRead(#[from] toml::de::Error),
    #[error("failed to serialize config.toml: {0}")]
    TomlWrite(String),
    #[error("unknown provider or profile: {0}")]
    UnknownProfile(String),
    #[error("missing model for provider {0}; set FEILIAN_MODEL or profile.model")]
    MissingModel(String),
    #[error("missing API key ({env_var}) for provider {provider}")]
    MissingApiKey { provider: String, env_var: String },
    #[error("missing {field} for IM platform {platform}: {hint}")]
    MissingImSetting {
        platform: String,
        field: &'static str,
        hint: String,
    },
    #[error("invalid web setting `{field}`: {reason}")]
    InvalidWebSetting { field: &'static str, reason: String },
    #[error("invalid persona: {0}")]
    InvalidPersona(String),
    #[error("keychain error: {0}")]
    Keychain(String),
}

pub type Result<T> = std::result::Result<T, ConfigError>;

/// Wire protocol spoken with an LLM endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireKind {
    ChatCompletions,
    Responses,
    AnthropicMessages,
    Gemini,
}

/// Who decides when approval policy says a call needs review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    Default,
    #[default]
    Auto,
    DontAsk,
    Bypass,
}

impl ApprovalMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" => Some(Self::Default),
            "auto" => Some(Self::Auto),
            "dont_ask" | "dont-ask" => Some(Self::DontAsk),
            "bypass" => Some(Self::Bypass),
            _ => None,
        }
    }
}

/// One named provider/model profile in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileConfig {
    pub provider: String,
    #[serde(default)]
    pub wire: Option<WireKind>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
}

/// Built-in provider defaults (Hermes `ProviderProfile` equivalent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDefaults {
    pub provider: &'static str,
    pub wire: WireKind,
    pub base_url: &'static str,
    pub key_env: &'static str,
    pub default_model: &'static str,
    pub context_window: u32,
}

pub fn builtin_provider(name: &str) -> Option<ProviderDefaults> {
    match name {
        "deepseek" => Some(ProviderDefaults {
            provider: "deepseek",
            wire: WireKind::ChatCompletions,
            base_url: "https://api.deepseek.com/v1",
            key_env: "DEEPSEEK_API_KEY",
            default_model: "deepseek-flash",
            context_window: 128_000,
        }),
        "openrouter" => Some(ProviderDefaults {
            provider: "openrouter",
            wire: WireKind::ChatCompletions,
            base_url: "https://openrouter.ai/api/v1",
            key_env: "OPENROUTER_API_KEY",
            default_model: "nvidia/nemotron-3-ultra-550b-a55b:free",
            context_window: 128_000,
        }),
        "openai" => Some(ProviderDefaults {
            provider: "openai",
            wire: WireKind::Responses,
            base_url: "https://api.openai.com/v1",
            key_env: "OPENAI_API_KEY",
            default_model: "gpt-5",
            context_window: 256_000,
        }),
        "anthropic" => Some(ProviderDefaults {
            provider: "anthropic",
            wire: WireKind::AnthropicMessages,
            base_url: "https://api.anthropic.com",
            key_env: "ANTHROPIC_API_KEY",
            default_model: "",
            context_window: 200_000,
        }),
        "gemini" => Some(ProviderDefaults {
            provider: "gemini",
            wire: WireKind::Gemini,
            base_url: DEFAULT_GEMINI_BASE_URL,
            key_env: DEFAULT_STT_API_KEY_ENV,
            default_model: DEFAULT_STT_MODEL,
            context_window: 1_048_576,
        }),
        _ => None,
    }
}

/// `[sandbox]` — how much the sandbox grants. Nothing here comes from the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SandboxSection {
    /// Let sandboxed commands use the host network. Off by default: a coding agent
    /// rarely needs it, and `ssh`, `curl` and package installers are exactly the
    /// paths that turn a prompt injection into an exfiltration.
    #[serde(default)]
    pub network: bool,
    /// Domain allowlist. When set, the sandbox may reach only the egress proxy, and
    /// the proxy may reach only these hosts.
    ///
    /// Enforced on both platforms, differently: macOS allows outbound only to the
    /// proxy's loopback port, while Linux runs the command in a network namespace
    /// whose only route is a relay that dials the proxy (see
    /// `docs/security-alignment.md`). A host outside the list is refused even when the
    /// command ignores proxy environment variables.
    #[serde(default)]
    pub egress: EgressSection,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressSection {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

/// `[agent]` — where the agent works when a client does not say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSection {
    /// Default workspace for sessions that do not name one.
    ///
    /// `~` is expanded. `.`, `auto` and an empty string are placeholders meaning "no
    /// preference" and resolve to this value; the daemon's own working directory is
    /// never used, because where a server happened to be started is not a choice the
    /// user made.
    #[serde(default = "default_workspace_setting")]
    pub workspace: String,
}

fn default_workspace_setting() -> String {
    "~/feilian-working".to_owned()
}

impl Default for AgentSection {
    fn default() -> Self {
        Self {
            workspace: default_workspace_setting(),
        }
    }
}

/// `[sessions]` — behaviour of the conversation list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionsSection {
    /// Name a session from its first exchange. On by default: a sidebar of "New chat"
    /// rows is unusable. Tests turn it off so a background model call cannot interfere
    /// with the turn they are asserting on.
    #[serde(default = "default_true")]
    pub auto_title: bool,
}

fn default_true() -> bool {
    true
}

impl Default for SessionsSection {
    fn default() -> Self {
        Self { auto_title: true }
    }
}

/// Reasoning effort sent to Gemini `generationConfig.thinkingConfig.thinkingLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GeminiThinkingLevel {
    Minimal,
    Low,
    #[default]
    Medium,
    High,
    Xhigh,
}

impl GeminiThinkingLevel {
    pub fn as_generate_content_str(self) -> &'static str {
        match self {
            Self::Minimal => "MINIMAL",
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
            Self::Xhigh => "XHIGH",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::Xhigh),
            _ => None,
        }
    }
}

/// `[gemini]` — built-in tool grounding and generation defaults for `WireKind::Gemini`.
///
/// `code_execution` is intentionally omitted so local sandboxed `exec_command`
/// remains the single execution path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeminiSection {
    #[serde(default = "default_true")]
    pub google_search: bool,
    #[serde(default = "default_true")]
    pub url_context: bool,
    #[serde(default)]
    pub thinking_level: GeminiThinkingLevel,
    #[serde(default = "default_gemini_max_output_tokens")]
    pub max_output_tokens: Option<u32>,
}

fn default_gemini_max_output_tokens() -> Option<u32> {
    Some(65_536)
}

impl Default for GeminiSection {
    fn default() -> Self {
        Self {
            google_search: true,
            url_context: true,
            thinking_level: GeminiThinkingLevel::Medium,
            max_output_tokens: default_gemini_max_output_tokens(),
        }
    }
}

/// On-disk `config.toml` representation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FileConfig {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub profiles: HashMap<String, ProfileConfig>,
    #[serde(default)]
    pub approval: ApprovalSection,
    #[serde(default)]
    pub review: ReviewSection,
    #[serde(default)]
    pub compaction: CompactionSection,
    #[serde(default)]
    pub turn: TurnSection,
    #[serde(default)]
    pub web: WebSection,
    #[serde(default)]
    pub memory: MemorySection,
    #[serde(default)]
    pub hooks: HooksSection,
    #[serde(default)]
    pub im: ImSection,
    #[serde(default)]
    pub audio: AudioSection,
    #[serde(default)]
    pub gemini: GeminiSection,
    #[serde(default)]
    pub sandbox: SandboxSection,
    #[serde(default)]
    pub sessions: SessionsSection,
    #[serde(default)]
    pub agent: AgentSection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApprovalSection {
    #[serde(default)]
    pub mode: Option<ApprovalMode>,
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReviewSection {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CompactionSection {
    #[serde(default)]
    pub trigger_messages: Option<usize>,
    #[serde(default)]
    pub trigger_percent: Option<u8>,
    #[serde(default)]
    pub keep_recent_tool_results: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TurnSection {
    #[serde(default)]
    pub max_steps: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WebSection {
    #[serde(default)]
    pub search_endpoint: Option<String>,
    #[serde(default)]
    pub search_api_key_env: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub listen_addr: Option<String>,
    #[serde(default)]
    pub access_team_domain: Option<String>,
    #[serde(default)]
    pub access_aud: Option<String>,
    #[serde(default)]
    pub public_origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MemorySection {
    #[serde(default)]
    pub memory_chars: Option<usize>,
    #[serde(default)]
    pub user_chars: Option<usize>,
    #[serde(default)]
    pub max_lines: Option<usize>,
}

/// One shell lifecycle hook configured under `[hooks]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HookSpec {
    #[serde(default)]
    pub matcher: Option<String>,
    pub command: String,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HooksSection {
    #[serde(default)]
    pub session_start: Vec<HookSpec>,
    #[serde(default)]
    pub pre_tool_use: Vec<HookSpec>,
    #[serde(default)]
    pub post_tool_use: Vec<HookSpec>,
    #[serde(default)]
    pub stop: Vec<HookSpec>,
}

/// Explicit CLI-level overrides passed on top of env and `config.toml`.
#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub profile: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub approval_mode: Option<ApprovalMode>,
    pub max_steps: Option<usize>,
}

/// Fully resolved runtime configuration.
#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub home: PathBuf,
    pub profile_name: String,
    pub provider: String,
    pub wire: WireKind,
    pub base_url: String,
    pub model: String,
    pub api_key_env: String,
    pub api_key: String,
    pub context_window: u32,
    pub approval_mode: ApprovalMode,
    pub allow_rules: Vec<String>,
    pub deny_rules: Vec<String>,
    pub approval_timeout_secs: u64,
    pub auto_review: bool,
    pub review_model: String,
    pub compact_trigger_messages: usize,
    pub compact_trigger_percent: u8,
    pub microcompact_keep_recent: usize,
    pub max_steps: usize,
    pub search_endpoint: Option<String>,
    pub search_api_key: Option<String>,
    pub memory_chars: Option<usize>,
    pub user_chars: Option<usize>,
    pub memory_max_lines: Option<usize>,
    pub hooks: HooksSection,
    pub gemini: GeminiSection,
}

/// Default `FEILIAN_HOME`: `$FEILIAN_HOME` or `$HOME/.feilian`.
/// Where the user's persona lives. A file rather than a config key: it is prose, it is
/// long, and users expect to open it in an editor.
pub fn persona_path() -> PathBuf {
    feilian_home().join("persona.md")
}

/// The persona text, or `None` when the file is absent, unreadable or blank.
///
/// A missing file must stay the quiet default: an agent with no persona is the
/// normal case, not an error worth failing a turn over.
/// Whether sandboxed commands may reach the network, from `[sandbox] network`.
pub fn sandbox_network(home: &std::path::Path) -> bool {
    load_file_config(home)
        .map(|cfg| cfg.sandbox.network)
        .unwrap_or(false)
}

/// Paths a client sends when it has no preference. Never resolved as paths: `.` means
/// "wherever the server was started" if taken literally, which is not a user decision.
pub const CWD_PLACEHOLDERS: &[&str] = &[".", "auto", "cwd", ""];

/// Expand a leading `~` and return an absolute path.
pub fn expand_home(path: &str) -> std::path::PathBuf {
    let trimmed = path.trim();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if let (Some(rest), Some(home)) = (trimmed.strip_prefix("~/"), home.as_ref()) {
        return home.join(rest);
    }
    if trimmed == "~" {
        return home.unwrap_or_else(|| std::path::PathBuf::from("~"));
    }
    std::path::PathBuf::from(trimmed)
}

/// The workspace a session uses when it does not name one: `[agent] workspace`, with
/// `~` expanded. The directory is created if missing, because a first turn in a
/// directory that does not exist fails in a way that reads like a sandbox bug.
pub fn default_workspace(home: &std::path::Path) -> std::path::PathBuf {
    let configured = load_file_config(home)
        .map(|config| config.agent.workspace)
        .unwrap_or_else(|_| default_workspace_setting());
    let path = expand_home(&configured);
    // A missing workspace makes the first turn fail inside the sandbox, which reads like
    // a sandbox bug. Creating it here is silent and idempotent.
    if !path.exists() {
        let _ = std::fs::create_dir_all(&path);
    }
    path
}

/// Whether the daemon may name sessions automatically.
pub fn auto_title(home: &std::path::Path) -> bool {
    load_file_config(home)
        .map(|config| config.sessions.auto_title)
        .unwrap_or(true)
}

/// The configured egress allowlist, if any.
pub fn sandbox_egress(home: &std::path::Path) -> (Vec<String>, Vec<String>) {
    load_file_config(home)
        .map(|cfg| (cfg.sandbox.egress.allow, cfg.sandbox.egress.deny))
        .unwrap_or_default()
}

pub fn read_persona() -> Option<String> {
    let text = std::fs::read_to_string(persona_path()).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    Some(text)
}

/// How a persona write combines with what is already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonaMode {
    /// Replace the whole document.
    Replace,
    /// Add a paragraph to the end.
    Append,
}

/// Ceiling for the persona document.
///
/// The persona lands in the system prompt of every request, so an unbounded file is a
/// permanent cost on every turn. 4000 characters is roughly a page: enough for a voice
/// and a few rules, small enough that nobody pays for a novel.
pub const PERSONA_MAX_CHARS: usize = 4000;

/// Write the persona, keeping the previous version.
///
/// The backup is not decoration: the agent can edit its own persona through the
/// conversation, and an edit made in response to a bad instruction must be
/// recoverable. Files are timestamped rather than versioned so a shell listing shows
/// the order without parsing.
pub fn write_persona(content: &str, mode: PersonaMode) -> Result<PathBuf> {
    write_persona_in(&feilian_home(), content, mode)
}

/// `write_persona` against an explicit home, so a test does not have to mutate the
/// process environment.
pub fn write_persona_in(
    home: &std::path::Path,
    content: &str,
    mode: PersonaMode,
) -> Result<PathBuf> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::InvalidPersona(
            "the persona text is empty".to_owned(),
        ));
    }

    let path = home.join("persona.md");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();

    let combined = match mode {
        PersonaMode::Replace => trimmed.to_owned(),
        PersonaMode::Append if existing.trim().is_empty() => trimmed.to_owned(),
        PersonaMode::Append => format!("{}\n\n{trimmed}", existing.trim_end()),
    };

    let length = combined.chars().count();
    if length > PERSONA_MAX_CHARS {
        return Err(ConfigError::InvalidPersona(format!(
            "the persona would be {length} characters, over the {PERSONA_MAX_CHARS} limit; \
             shorten it or replace it instead of appending"
        )));
    }

    if !existing.trim().is_empty() {
        save_persona_backup(home, &existing)?;
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, format!("{combined}\n"))?;
    Ok(path)
}

fn save_persona_backup(home: &std::path::Path, previous: &str) -> Result<()> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let dir = home.join("persona.history");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(format!("{stamp}.md")), previous)?;
    Ok(())
}

pub fn feilian_home() -> PathBuf {
    if let Ok(home) = std::env::var("FEILIAN_HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home);
    }
    let base = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    PathBuf::from(base).join(".feilian")
}

/// Load `config.toml` if present; missing file yields empty defaults.
pub fn load_file_config(home: &Path) -> Result<FileConfig> {
    let path = home.join("config.toml");
    if !path.is_file() {
        return Ok(FileConfig::default());
    }
    let raw = std::fs::read_to_string(path)?;
    Ok(toml::from_str(&raw)?)
}

/// Save `<FEILIAN_HOME>/config.toml` atomically with `0600` permissions on Unix.
pub fn save_file_config(home: &Path, cfg: &FileConfig) -> Result<()> {
    std::fs::create_dir_all(home)?;
    let encoded =
        toml::to_string_pretty(cfg).map_err(|error| ConfigError::TomlWrite(error.to_string()))?;
    let path = home.join("config.toml");
    std::fs::write(&path, encoded)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Persist a new allow or deny command prefix rule into `<FEILIAN_HOME>/config.toml`.
pub fn add_approval_rule(home: &Path, rule: &str, allow: bool) -> Result<()> {
    let mut cfg = load_file_config(home)?;
    let list = if allow {
        &mut cfg.approval.allow
    } else {
        &mut cfg.approval.deny
    };
    if !list.iter().any(|existing| existing == rule) {
        list.push(rule.to_owned());
    }
    save_file_config(home, &cfg)
}

/// Resolve layered configuration without mutating process env.
pub fn resolve(home: &Path, cli: &CliOverrides) -> Result<ResolvedConfig> {
    let file = load_file_config(home)?;

    let env_profile = std::env::var("FEILIAN_PROFILE")
        .ok()
        .filter(|s| !s.is_empty());
    let profile_name = cli
        .profile
        .clone()
        .or(env_profile)
        .or_else(|| file.profile.clone())
        .unwrap_or_else(|| "default".to_owned());

    let profile_cfg = file.profiles.get(&profile_name);
    let env_provider = std::env::var("FEILIAN_PROVIDER")
        .ok()
        .filter(|s| !s.is_empty());
    let provider = cli
        .provider
        .clone()
        .or(env_provider)
        .or_else(|| profile_cfg.map(|p| p.provider.clone()))
        .unwrap_or_else(|| "deepseek".to_owned());

    let defaults = builtin_provider(&provider);
    if defaults.is_none() && profile_cfg.and_then(|p| p.base_url.as_ref()).is_none() {
        return Err(ConfigError::UnknownProfile(provider));
    }

    let wire = profile_cfg
        .and_then(|p| p.wire)
        .or_else(|| defaults.as_ref().map(|d| d.wire))
        .unwrap_or(WireKind::ChatCompletions);

    let env_base_url = std::env::var("FEILIAN_BASE_URL")
        .ok()
        .filter(|s| !s.is_empty());
    let base_url = cli
        .base_url
        .clone()
        .or(env_base_url)
        .or_else(|| profile_cfg.and_then(|p| p.base_url.clone()))
        .or_else(|| defaults.as_ref().map(|d| d.base_url.to_owned()))
        .unwrap_or_default();

    let env_model = std::env::var("FEILIAN_MODEL")
        .ok()
        .filter(|s| !s.is_empty());
    let model = cli
        .model
        .clone()
        .or(env_model)
        .or_else(|| profile_cfg.and_then(|p| p.model.clone()))
        .or_else(|| {
            defaults
                .as_ref()
                .map(|d| d.default_model.to_owned())
                .filter(|m| !m.is_empty())
        })
        .ok_or_else(|| ConfigError::MissingModel(provider.clone()))?;

    let api_key_env = profile_cfg
        .and_then(|p| p.api_key_env.clone())
        .or_else(|| defaults.as_ref().map(|d| d.key_env.to_owned()))
        .unwrap_or_else(|| "FEILIAN_API_KEY".to_owned());

    let api_key = secrets::resolve_secret(home, &api_key_env, secrets::may_use_keychain(home))
        .ok_or_else(|| ConfigError::MissingApiKey {
            provider: provider.clone(),
            env_var: api_key_env.clone(),
        })?;

    let context_window = profile_cfg
        .and_then(|p| p.context_window)
        .or_else(|| defaults.as_ref().map(|d| d.context_window))
        .unwrap_or(128_000);

    let env_mode = std::env::var("FEILIAN_APPROVAL_MODE")
        .ok()
        .and_then(|raw| ApprovalMode::parse(&raw));
    let approval_mode = cli
        .approval_mode
        .or(env_mode)
        .or(file.approval.mode)
        .unwrap_or(ApprovalMode::Auto);

    let approval_timeout_secs = std::env::var("FEILIAN_APPROVAL_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .or(file.approval.timeout_secs)
        .unwrap_or(120)
        .clamp(10, 1800);

    let env_review = std::env::var("FEILIAN_AUTO_REVIEW")
        .ok()
        .map(|v| v != "off" && v != "0");
    let auto_review = env_review.or(file.review.enabled).unwrap_or(true);
    let review_model = std::env::var("FEILIAN_REVIEW_MODEL")
        .ok()
        .filter(|s| !s.is_empty())
        .or(file.review.model)
        .unwrap_or_else(|| model.clone());

    let compact_trigger_messages = std::env::var("FEILIAN_COMPACT_AFTER")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .or(file.compaction.trigger_messages)
        .unwrap_or(40);
    let compact_trigger_percent = file.compaction.trigger_percent.unwrap_or(50).clamp(10, 95);
    let microcompact_keep_recent = file.compaction.keep_recent_tool_results.unwrap_or(6);

    let max_steps = cli.max_steps.or(file.turn.max_steps).unwrap_or(100);

    let search_endpoint = std::env::var("FEILIAN_SEARCH_ENDPOINT")
        .ok()
        .filter(|s| !s.is_empty())
        .or(file.web.search_endpoint);
    let search_api_key = file
        .web
        .search_api_key_env
        .as_deref()
        .and_then(|var| secrets::resolve_secret(home, var, secrets::may_use_keychain(home)));

    Ok(ResolvedConfig {
        home: home.to_path_buf(),
        profile_name,
        provider,
        wire,
        base_url,
        model,
        api_key_env,
        api_key,
        context_window,
        approval_mode,
        allow_rules: file.approval.allow,
        deny_rules: file.approval.deny,
        approval_timeout_secs,
        auto_review,
        review_model,
        compact_trigger_messages,
        compact_trigger_percent,
        microcompact_keep_recent,
        max_steps,
        search_endpoint,
        search_api_key,
        memory_chars: file.memory.memory_chars,
        user_chars: file.memory.user_chars,
        memory_max_lines: file.memory.max_lines,
        hooks: file.hooks,
        gemini: file.gemini,
    })
}

/// Resolve non-secret defaults for diagnostics / `feilian prompt dump`.
pub fn resolve_display_settings(home: &Path) -> (String, String) {
    let file = load_file_config(home).unwrap_or_default();
    let profile_name = std::env::var("FEILIAN_PROFILE")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| file.profile.clone())
        .unwrap_or_else(|| "default".to_owned());
    let profile = file.profiles.get(&profile_name);
    let provider = std::env::var("FEILIAN_PROVIDER")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| profile.map(|p| p.provider.clone()))
        .unwrap_or_else(|| "deepseek".to_owned());
    let model = std::env::var("FEILIAN_MODEL")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| profile.and_then(|p| p.model.clone()))
        .or_else(|| builtin_provider(&provider).map(|d| d.default_model.to_owned()))
        .unwrap_or_else(|| "unknown".to_owned());
    (provider, model)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn resolves_toml_profile_and_cli_overrides() {
        let home = temp_home("feilian-cfg-profile");
        std::fs::write(
            home.join("config.toml"),
            r#"
profile = "work"

[profiles.work]
provider = "anthropic"
model = "anthropic-work-model"

[compaction]
trigger_messages = 25
trigger_percent = 60

[turn]
max_steps = 80

[memory]
memory_chars = 3000
user_chars = 1800

[[hooks.pre_tool_use]]
matcher = "exec_command"
command = "echo ok"
timeout_secs = 5
"#,
        )
        .expect("write toml");
        secrets::store_secret(&home, "ANTHROPIC_API_KEY", "sk-ant-test", false).expect("secret");

        // Isolate from developer env if set.
        let cli = CliOverrides {
            provider: Some("anthropic".to_owned()),
            model: Some("anthropic-cli-model".to_owned()),
            ..CliOverrides::default()
        };
        let resolved = resolve(&home, &cli).expect("resolve");
        assert_eq!(resolved.wire, WireKind::AnthropicMessages);
        assert_eq!(resolved.model, "anthropic-cli-model");
        assert_eq!(resolved.api_key, "sk-ant-test");
        assert_eq!(resolved.compact_trigger_messages, 25);
        assert_eq!(resolved.compact_trigger_percent, 60);
        assert_eq!(resolved.max_steps, 80);
        assert_eq!(resolved.memory_chars, Some(3000));
        assert_eq!(resolved.user_chars, Some(1800));
        assert_eq!(resolved.hooks.pre_tool_use.len(), 1);
        assert_eq!(
            resolved.hooks.pre_tool_use[0].matcher.as_deref(),
            Some("exec_command")
        );

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn builtin_gemini_provider_uses_native_wire_and_defaults() {
        let defaults = builtin_provider("gemini").expect("gemini defaults");
        assert_eq!(defaults.provider, "gemini");
        assert_eq!(defaults.wire, WireKind::Gemini);
        assert_eq!(
            defaults.base_url,
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(defaults.key_env, "GEMINI_API_KEY");
        assert_eq!(defaults.default_model, "gemini-helium");
        assert_eq!(defaults.context_window, 1_048_576);
    }

    #[test]
    fn parses_gemini_section_defaults_and_overrides() {
        let defaults: FileConfig = toml::from_str("").expect("empty config");
        assert!(defaults.gemini.google_search);
        assert!(defaults.gemini.url_context);
        assert_eq!(defaults.gemini.thinking_level, GeminiThinkingLevel::Medium);
        assert_eq!(defaults.gemini.max_output_tokens, Some(65_536));
        assert_eq!(
            defaults.gemini.thinking_level.as_generate_content_str(),
            "MEDIUM"
        );
        assert_eq!(
            GeminiThinkingLevel::parse("xhigh"),
            Some(GeminiThinkingLevel::Xhigh)
        );
        assert_eq!(GeminiThinkingLevel::parse("bogus"), None);

        let custom: FileConfig = toml::from_str(
            r#"
[gemini]
google_search = false
url_context = true
thinking_level = "high"
max_output_tokens = 16384
"#,
        )
        .expect("custom config");
        assert!(!custom.gemini.google_search);
        assert!(custom.gemini.url_context);
        assert_eq!(custom.gemini.thinking_level, GeminiThinkingLevel::High);
        assert_eq!(custom.gemini.max_output_tokens, Some(16_384));

        let invalid = toml::from_str::<FileConfig>(
            r#"
[gemini]
thinking_level = "ultra"
"#,
        );
        assert!(invalid.is_err());
    }

    #[test]
    fn persists_approval_rules_without_duplicating() {
        let home = temp_home("feilian-cfg-rules");
        add_approval_rule(&home, "cargo fmt", true).expect("add");
        add_approval_rule(&home, "cargo fmt", true).expect("dup");
        add_approval_rule(&home, "rm -rf", false).expect("deny");

        let file = load_file_config(&home).expect("load");
        assert_eq!(file.approval.allow, vec!["cargo fmt"]);
        assert_eq!(file.approval.deny, vec!["rm -rf"]);

        let _ = std::fs::remove_dir_all(&home);
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::{CWD_PLACEHOLDERS, expand_home};

    #[test]
    fn the_placeholders_are_the_ones_clients_send() {
        for placeholder in [".", "auto", "cwd", ""] {
            assert!(CWD_PLACEHOLDERS.contains(&placeholder));
        }
        assert!(!CWD_PLACEHOLDERS.contains(&"/tmp"));
    }

    #[test]
    fn home_prefixes_expand_and_absolute_paths_survive() {
        let home = std::env::var("HOME").expect("HOME");
        assert_eq!(
            expand_home("~/feilian-working"),
            std::path::PathBuf::from(&home).join("feilian-working")
        );
        assert_eq!(
            expand_home("/var/tmp/x"),
            std::path::PathBuf::from("/var/tmp/x")
        );
    }
}
