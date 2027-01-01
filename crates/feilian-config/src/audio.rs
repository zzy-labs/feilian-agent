//! Audio speech-to-text (STT) configuration and resolution.
//!
//! Defaults to Google AI Studio Gemini `generateContent` so voice messages from
//! IM channels become searchable text in SQLite FTS5 and remain usable across
//! every model provider.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{load_file_config, secrets};

pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const DEFAULT_STT_MODEL: &str = "gemini-helium";
pub const DEFAULT_STT_API_KEY_ENV: &str = "GEMINI_API_KEY";
pub const DEFAULT_STT_MAX_BYTES: usize = 20 * 1024 * 1024;
pub const MIN_STT_MAX_BYTES: usize = 1024;
pub const DEFAULT_STT_PROMPT: &str = "Transcribe this audio verbatim. Preserve the original language, punctuation, and technical terms. Output only the transcript.";

/// Controls how inbound audio attachments are transcribed before model turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioSttMode {
    /// Call Gemini STT when a Gemini API key is available; otherwise pass raw
    /// audio to Gemini models natively or fall back to path metadata.
    #[default]
    Auto,
    /// Always request Gemini STT when a key is available (warn on failure).
    Gemini,
    /// Skip separate STT; send raw audio inline to native multimodal wires.
    Native,
    /// Disable audio transcription completely.
    Off,
}

/// `[audio]` section in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AudioSection {
    #[serde(default)]
    pub stt_mode: AudioSttMode,
    #[serde(default)]
    pub stt_model: Option<String>,
    #[serde(default)]
    pub stt_base_url: Option<String>,
    #[serde(default)]
    pub stt_api_key_env: Option<String>,
    #[serde(default)]
    pub stt_max_bytes: Option<usize>,
    #[serde(default)]
    pub stt_prompt: Option<String>,
}

/// Effective runtime STT configuration resolved from `config.toml`, env, and secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAudioConfig {
    pub stt_mode: AudioSttMode,
    pub stt_model: String,
    pub stt_base_url: String,
    pub stt_api_key_env: String,
    pub stt_api_key: Option<String>,
    pub stt_max_bytes: usize,
    pub stt_prompt: String,
}

/// Resolve `[audio]` settings using `home`'s `config.toml`, secret stores, and
/// an optional active Gemini provider credential fallback.
pub fn resolve_audio_stt(
    home: &Path,
    active_gemini_key: Option<&str>,
    active_gemini_base_url: Option<&str>,
) -> ResolvedAudioConfig {
    let section = load_file_config(home)
        .map(|cfg| cfg.audio)
        .unwrap_or_default();
    resolve_audio_stt_from_section(home, &section, active_gemini_key, active_gemini_base_url)
}

/// Resolve `[audio]` settings from an already-loaded [`AudioSection`].
pub fn resolve_audio_stt_from_section(
    home: &Path,
    section: &AudioSection,
    active_gemini_key: Option<&str>,
    active_gemini_base_url: Option<&str>,
) -> ResolvedAudioConfig {
    let stt_model = non_empty(section.stt_model.as_deref())
        .unwrap_or(DEFAULT_STT_MODEL)
        .to_owned();
    let stt_api_key_env = non_empty(section.stt_api_key_env.as_deref())
        .unwrap_or(DEFAULT_STT_API_KEY_ENV)
        .to_owned();
    let configured_key =
        secrets::resolve_secret(home, &stt_api_key_env, secrets::may_use_keychain(home));
    let used_active_key = configured_key.is_none();
    let stt_api_key =
        configured_key.or_else(|| non_empty(active_gemini_key).map(ToOwned::to_owned));
    let stt_base_url = non_empty(section.stt_base_url.as_deref())
        .or_else(|| {
            if used_active_key {
                non_empty(active_gemini_base_url)
            } else {
                None
            }
        })
        .unwrap_or(DEFAULT_GEMINI_BASE_URL)
        .trim_end_matches('/')
        .to_owned();
    let stt_max_bytes = section
        .stt_max_bytes
        .unwrap_or(DEFAULT_STT_MAX_BYTES)
        .clamp(MIN_STT_MAX_BYTES, DEFAULT_STT_MAX_BYTES);
    let stt_prompt = non_empty(section.stt_prompt.as_deref())
        .unwrap_or(DEFAULT_STT_PROMPT)
        .to_owned();

    ResolvedAudioConfig {
        stt_mode: section.stt_mode,
        stt_model,
        stt_base_url,
        stt_api_key_env,
        stt_api_key,
        stt_max_bytes,
        stt_prompt,
    }
}

fn non_empty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileConfig;

    #[test]
    fn defaults_and_clamping_for_audio_section() {
        let cfg: FileConfig = toml::from_str("").expect("empty config");
        assert_eq!(cfg.audio.stt_mode, AudioSttMode::Auto);

        let home = std::env::temp_dir().join(format!("feilian-cfg-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).expect("mkdir");
        std::fs::write(
            home.join("config.toml"),
            r#"
[audio]
stt_mode = "gemini"
stt_model = "gemini-helium"
stt_max_bytes = 999999999
"#,
        )
        .expect("write");
        secrets::store_secret(&home, "GEMINI_API_KEY", "g-test-secret", false).expect("secret");

        let resolved = resolve_audio_stt(&home, None, None);
        assert_eq!(resolved.stt_mode, AudioSttMode::Gemini);
        assert_eq!(resolved.stt_model, "gemini-helium");
        assert_eq!(resolved.stt_base_url, DEFAULT_GEMINI_BASE_URL);
        assert_eq!(resolved.stt_api_key.as_deref(), Some("g-test-secret"));
        assert_eq!(resolved.stt_max_bytes, DEFAULT_STT_MAX_BYTES);
        assert_eq!(resolved.stt_prompt, DEFAULT_STT_PROMPT);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn falls_back_to_active_gemini_credentials_when_secret_unset() {
        let home =
            std::env::temp_dir().join(format!("feilian-cfg-audio-fb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).expect("mkdir");
        let section = AudioSection {
            stt_api_key_env: Some("FEILIAN_UNSET_AUDIO_KEY_TEST".to_owned()),
            stt_max_bytes: Some(12),
            ..AudioSection::default()
        };

        let resolved = resolve_audio_stt_from_section(
            &home,
            &section,
            Some("active-key"),
            Some("http://127.0.0.1:9999/v1beta/"),
        );
        assert_eq!(resolved.stt_api_key.as_deref(), Some("active-key"));
        assert_eq!(resolved.stt_base_url, "http://127.0.0.1:9999/v1beta");
        assert_eq!(resolved.stt_max_bytes, MIN_STT_MAX_BYTES);

        let _ = std::fs::remove_dir_all(&home);
    }
}
