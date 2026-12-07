//! Secret resolution and storage.
//!
//! Precedence: process environment -> OS keychain (when enabled) ->
//! `<FEILIAN_HOME>/secrets.env`. Tests disable the OS keychain so they never
//! touch or prompt the developer's desktop keyring.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::LazyLock;

use crate::{ConfigError, Result};

const KEYCHAIN_SERVICE: &str = "feilian-agent";
pub const NO_KEYCHAIN_ENV: &str = "FEILIAN_NO_KEYCHAIN";

/// Whether OS keychain lookups are enabled for this process.
pub fn keychain_enabled() -> bool {
    if std::env::var_os(NO_KEYCHAIN_ENV).is_some() {
        return false;
    }
    // When running under an isolated FEILIAN_HOME (e.g. integration tests),
    // skip the host keychain so tests stay isolated from real credentials.
    std::env::var_os("FEILIAN_HOME").is_none()
}

/// Whether resolving from `home` may consult the host keychain.
///
/// Only the live install may. A different home means a test, a profile, or a
/// throwaway deployment, and reading the developer's real keychain from one of those
/// makes results depend on secrets that happen to be on the machine — which is how a
/// test passed on CI and failed on a laptop that had a bot token stored.
pub fn may_use_keychain(home: &Path) -> bool {
    home == crate::feilian_home()
}

/// Resolve a secret by variable name: env -> OS keychain -> `secrets.env`.
pub fn resolve_secret(home: &Path, key: &str, use_keychain: bool) -> Option<String> {
    if let Ok(value) = std::env::var(key)
        && !value.is_empty()
    {
        return Some(value);
    }

    if use_keychain
        && keychain_enabled()
        && let Some(value) = read_keychain(key)
    {
        return Some(value);
    }

    read_secrets_env(home).remove(key)
}

/// Persist a secret into the OS keychain when enabled, otherwise `secrets.env`
/// (with `0600` permissions).
pub fn store_secret(
    home: &Path,
    key: &str,
    value: &str,
    use_keychain: bool,
) -> Result<SecretTarget> {
    if use_keychain && keychain_enabled() && write_keychain(key, value).is_ok() {
        return Ok(SecretTarget::Keychain);
    }

    write_secret_env(home, key, value)?;
    Ok(SecretTarget::SecretsFile)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretTarget {
    Keychain,
    SecretsFile,
}

/// Parse `<FEILIAN_HOME>/secrets.env` into a map without mutating process env.
pub fn read_secrets_env(home: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(content) = std::fs::read_to_string(home.join("secrets.env")) else {
        return map;
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = unquote(value.trim());
        if !key.is_empty() && !value.is_empty() {
            map.insert(key.to_owned(), value);
        }
    }
    map
}

fn unquote(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1].to_owned()
    } else {
        raw.to_owned()
    }
}

fn write_secret_env(home: &Path, key: &str, value: &str) -> Result<()> {
    std::fs::create_dir_all(home)?;
    let path = home.join("secrets.env");
    let mut entries = read_secrets_env(home);
    entries.insert(key.to_owned(), value.to_owned());

    let mut keys: Vec<_> = entries.keys().cloned().collect();
    keys.sort();
    let mut body =
        String::from("# Feilian local secrets (fallback when OS keychain is unavailable)\n");
    for k in keys {
        if let Some(v) = entries.get(&k) {
            body.push_str(&format!("{k}={v}\n"));
        }
    }
    std::fs::write(&path, body)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

static KEYCHAIN_INIT: LazyLock<std::result::Result<(), String>> = LazyLock::new(|| {
    // One expression per platform: the earlier `return` inside a cfg block was
    // needless on the platform that compiled it, which clippy rejects.
    #[cfg(target_os = "macos")]
    let result = apple_native_keyring_store::keychain::Store::new()
        .map(|store| keyring_core::set_default_store(store))
        .map_err(|error| error.to_string());

    #[cfg(target_os = "linux")]
    let result = linux_keyutils_keyring_store::Store::new()
        .map(|store| keyring_core::set_default_store(store))
        .map_err(|error| error.to_string());

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let result: std::result::Result<(), String> =
        Err("keychain is only configured for macOS and Linux".to_owned());

    result
});

fn read_keychain(key: &str) -> Option<String> {
    if KEYCHAIN_INIT.is_err() {
        return None;
    }
    let entry = keyring_core::Entry::new(KEYCHAIN_SERVICE, key).ok()?;
    entry.get_password().ok().filter(|v| !v.is_empty())
}

fn write_keychain(key: &str, value: &str) -> std::result::Result<(), ConfigError> {
    if let Err(err) = LazyLock::force(&KEYCHAIN_INIT) {
        return Err(ConfigError::Keychain(err.clone()));
    }
    let entry = keyring_core::Entry::new(KEYCHAIN_SERVICE, key)
        .map_err(|error| ConfigError::Keychain(error.to_string()))?;
    entry
        .set_password(value)
        .map_err(|error| ConfigError::Keychain(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_env_round_trips_with_0600_permissions() {
        let dir = std::env::temp_dir().join(format!("feilian-secrets-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let target = store_secret(&dir, "TEST_SECRET_KEY", "sk-12345", false).expect("store");
        assert_eq!(target, SecretTarget::SecretsFile);

        let mode = std::fs::metadata(dir.join("secrets.env"))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let loaded = resolve_secret(&dir, "TEST_SECRET_KEY", false);
        assert_eq!(loaded.as_deref(), Some("sk-12345"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
