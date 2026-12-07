//! DM pairing codes and persistent sender allowlist (`im_allowlist.toml`).
//!
//! Security model matches `hermes` DM pairing:
//! - 8-char codes drawn from an unambiguous 32-char alphabet via CSPRNG.
//! - 1 hour expiry, 10-minute per-user issuance cooldown, max 3 pending per platform.
//! - 5 failed approval guesses trigger a 1-hour lockout.
//! - Approved grants store `0600` on disk and support multi-form sender aliases.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ImError, Result};

const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 8;
const CODE_TTL_SECS: i64 = 3600;
const RATE_LIMIT_SECS: i64 = 600;
const LOCKOUT_SECS: i64 = 3600;
const MAX_PENDING_PER_PLATFORM: usize = 3;
const MAX_FAILED_ATTEMPTS: u32 = 5;
const DECLINE_DEDUPE_SECS: i64 = 24 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingPairing {
    pub code: String,
    pub user_id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub user_name: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovedSender {
    pub user_id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub user_name: String,
    pub approved_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlatformPairingState {
    #[serde(default)]
    pub approved: Vec<ApprovedSender>,
    #[serde(default)]
    pub pending: Vec<PendingPairing>,
    #[serde(default)]
    pub rate_limits: HashMap<String, i64>,
    #[serde(default)]
    pub decline_notices: HashMap<String, i64>,
    #[serde(default)]
    pub failed_attempts: u32,
    #[serde(default)]
    pub lockout_until: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AllowlistStore {
    #[serde(default)]
    pub platforms: BTreeMap<String, PlatformPairingState>,
}

/// Manages pairing and sender authorization for `<FEILIAN_HOME>/im_allowlist.toml`.
#[derive(Debug, Clone)]
pub struct PairingStore {
    path: PathBuf,
}

/// Outcome of requesting/reusing a pairing code for an unauthorized DM sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingIssue {
    Issued(String),
    RateLimited,
    PendingCapReached,
    AlreadyNotifiedRecently,
}

impl PairingStore {
    pub fn for_home(home: &Path) -> Self {
        Self {
            path: home.join("im_allowlist.toml"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<AllowlistStore> {
        if !self.path.is_file() {
            return Ok(AllowlistStore::default());
        }
        let raw = std::fs::read_to_string(&self.path)?;
        toml::from_str(&raw).map_err(|err| ImError::Pairing(format!("corrupt allowlist: {err}")))
    }

    pub fn is_approved(&self, platform: &str, aliases: &[String]) -> Result<bool> {
        if aliases.is_empty() {
            return Ok(false);
        }
        let store = self.load()?;
        let Some(state) = store.platforms.get(platform) else {
            return Ok(false);
        };
        Ok(state
            .approved
            .iter()
            .any(|entry| matches_any_alias(entry, aliases)))
    }

    /// Issue a pairing code (or reuse a valid non-expired one if rate-limited).
    pub fn request_pairing(
        &self,
        platform: &str,
        user_id: &str,
        aliases: &[String],
        user_name: &str,
    ) -> Result<PairingIssue> {
        self.request_pairing_at(platform, user_id, aliases, user_name, now_secs())
    }

    pub(crate) fn request_pairing_at(
        &self,
        platform: &str,
        user_id: &str,
        aliases: &[String],
        user_name: &str,
        now: i64,
    ) -> Result<PairingIssue> {
        let mut store = self.load()?;
        let state = store.platforms.entry(platform.to_owned()).or_default();
        prune_expired(state, now);

        if state
            .approved
            .iter()
            .any(|entry| entry.user_id == user_id || matches_any_alias(entry, aliases))
        {
            return Ok(PairingIssue::AlreadyNotifiedRecently);
        }

        if let Some(last) = state.rate_limits.get(user_id).copied()
            && now - last < RATE_LIMIT_SECS
        {
            return Ok(if should_skip_decline_notice(state, user_id, now) {
                PairingIssue::AlreadyNotifiedRecently
            } else {
                state.decline_notices.insert(user_id.to_owned(), now);
                self.save(&store)?;
                PairingIssue::RateLimited
            });
        }

        if state.pending.len() >= MAX_PENDING_PER_PLATFORM {
            return Ok(if should_skip_decline_notice(state, user_id, now) {
                PairingIssue::AlreadyNotifiedRecently
            } else {
                state.decline_notices.insert(user_id.to_owned(), now);
                self.save(&store)?;
                PairingIssue::PendingCapReached
            });
        }

        let code = generate_unique_code(&state.pending);
        state.pending.push(PendingPairing {
            code: code.clone(),
            user_id: user_id.to_owned(),
            aliases: dedup_aliases(user_id, aliases),
            user_name: user_name.to_owned(),
            created_at: now,
            expires_at: now + CODE_TTL_SECS,
        });
        state.rate_limits.insert(user_id.to_owned(), now);
        state.decline_notices.insert(user_id.to_owned(), now);
        self.save(&store)?;
        Ok(PairingIssue::Issued(code))
    }

    /// Approve a pending pairing code on behalf of the host operator.
    pub fn approve_code(&self, platform: &str, raw_code: &str) -> Result<ApprovedSender> {
        self.approve_code_at(platform, raw_code, now_secs())
    }

    pub(crate) fn approve_code_at(
        &self,
        platform: &str,
        raw_code: &str,
        now: i64,
    ) -> Result<ApprovedSender> {
        let mut store = self.load()?;
        let state = store.platforms.entry(platform.to_owned()).or_default();
        prune_expired(state, now);

        if state.lockout_until > now {
            let remaining = state.lockout_until - now;
            return Err(ImError::Pairing(format!(
                "pairing locked for {remaining}s after too many failed attempts"
            )));
        }

        let normalized = raw_code.trim().to_ascii_uppercase();
        let Some(pos) = state
            .pending
            .iter()
            .position(|item| constant_time_eq(&item.code, &normalized))
        else {
            state.failed_attempts = state.failed_attempts.saturating_add(1);
            if state.failed_attempts >= MAX_FAILED_ATTEMPTS {
                state.lockout_until = now + LOCKOUT_SECS;
                state.failed_attempts = 0;
            }
            self.save(&store)?;
            return Err(ImError::Pairing(format!(
                "no valid pending pairing code `{normalized}` for {platform}"
            )));
        };

        let matched = state.pending.remove(pos);
        state.failed_attempts = 0;
        state.lockout_until = 0;

        let sender = ApprovedSender {
            user_id: matched.user_id.clone(),
            aliases: dedup_aliases(&matched.user_id, &matched.aliases),
            user_name: matched.user_name,
            approved_at: now,
        };
        if let Some(existing) = state
            .approved
            .iter_mut()
            .find(|entry| entry.user_id == sender.user_id)
        {
            *existing = sender.clone();
        } else {
            state.approved.push(sender.clone());
        }
        self.save(&store)?;
        Ok(sender)
    }

    /// Directly approve a sender id or alias list without a code.
    pub fn approve_user(
        &self,
        platform: &str,
        user_id: &str,
        aliases: &[String],
        user_name: &str,
    ) -> Result<ApprovedSender> {
        let mut store = self.load()?;
        let state = store.platforms.entry(platform.to_owned()).or_default();
        let sender = ApprovedSender {
            user_id: user_id.to_owned(),
            aliases: dedup_aliases(user_id, aliases),
            user_name: user_name.to_owned(),
            approved_at: now_secs(),
        };
        if let Some(existing) = state
            .approved
            .iter_mut()
            .find(|entry| entry.user_id == sender.user_id)
        {
            *existing = sender.clone();
        } else {
            state.approved.push(sender.clone());
        }
        self.save(&store)?;
        Ok(sender)
    }

    pub fn platform_state(&self, platform: &str) -> Result<PlatformPairingState> {
        let store = self.load()?;
        let mut state = store.platforms.get(platform).cloned().unwrap_or_default();
        prune_expired(&mut state, now_secs());
        Ok(state)
    }

    fn save(&self, store: &AllowlistStore) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(store)
            .map_err(|err| ImError::Pairing(format!("failed to serialize allowlist: {err}")))?;
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, encoded.as_bytes())?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

fn should_skip_decline_notice(state: &PlatformPairingState, user_id: &str, now: i64) -> bool {
    state
        .decline_notices
        .get(user_id)
        .copied()
        .is_some_and(|last| now - last < DECLINE_DEDUPE_SECS)
}

fn prune_expired(state: &mut PlatformPairingState, now: i64) {
    state.pending.retain(|item| item.expires_at > now);
    state
        .decline_notices
        .retain(|_, ts| now - *ts < DECLINE_DEDUPE_SECS);
}

fn matches_any_alias(entry: &ApprovedSender, aliases: &[String]) -> bool {
    aliases.iter().any(|candidate| {
        let c = candidate.trim();
        !c.is_empty() && (entry.user_id == c || entry.aliases.iter().any(|alias| alias == c))
    })
}

fn dedup_aliases(primary: &str, aliases: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in std::iter::once(primary).chain(aliases.iter().map(String::as_str)) {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn generate_unique_code(existing: &[PendingPairing]) -> String {
    loop {
        let bytes = Uuid::new_v4().into_bytes();
        let mut code = String::with_capacity(CODE_LEN);
        for byte in bytes.iter().take(CODE_LEN) {
            code.push(ALPHABET[usize::from(*byte) % ALPHABET.len()] as char);
        }
        if !existing.iter().any(|item| item.code == code) {
            return code;
        }
    }
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (a, b) in left.bytes().zip(right.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("{tag}-{}-{}", std::process::id(), Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn pairing_issues_approves_aliases_and_locks_out_brute_force() {
        let home = temp_home("feilian-pairing");
        let store = PairingStore::for_home(&home);

        let issued = store
            .request_pairing_at(
                "feishu",
                "ou_alice",
                &["ou_alice".to_owned(), "on_alice_union".to_owned()],
                "Alice",
                1000,
            )
            .expect("issue");
        let code = match issued {
            PairingIssue::Issued(code) => code,
            other => panic!("expected code, got {other:?}"),
        };
        assert_eq!(code.len(), 8);
        assert!(
            code.chars().all(|ch| ALPHABET.contains(&(ch as u8))),
            "code should only use unambiguous alphabet"
        );

        assert_eq!(
            store
                .request_pairing_at(
                    "feishu",
                    "ou_alice",
                    &["ou_alice".to_owned()],
                    "Alice",
                    1010
                )
                .expect("rate limit"),
            PairingIssue::AlreadyNotifiedRecently
        );

        for _ in 0..4 {
            assert!(store.approve_code_at("feishu", "WRONGCODE", 1020).is_err());
        }
        assert!(store.approve_code_at("feishu", "WRONGCODE", 1020).is_err());
        let locked = store
            .approve_code_at("feishu", &code, 1025)
            .expect_err("locked out");
        assert!(locked.to_string().contains("locked"));

        let unlocked_now = 1020 + LOCKOUT_SECS + 1;
        // Original code expired alongside the 1h lockout; issue a fresh one after unlock.
        let fresh_code = match store
            .request_pairing_at(
                "feishu",
                "ou_alice",
                &["ou_alice".to_owned(), "on_alice_union".to_owned()],
                "Alice",
                unlocked_now,
            )
            .expect("reissue")
        {
            PairingIssue::Issued(c) => c,
            other => panic!("expected fresh code after unlock, got {other:?}"),
        };
        let approved = store
            .approve_code_at("feishu", &fresh_code, unlocked_now + 1)
            .expect("unlock & approve");
        assert_eq!(approved.user_id, "ou_alice");
        assert!(
            store
                .is_approved("feishu", &["on_alice_union".to_owned()])
                .expect("alias check")
        );

        let mode = std::fs::metadata(store.path())
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let _ = std::fs::remove_dir_all(&home);
    }
}
