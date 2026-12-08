//! Origin validation and per-session CSRF tokens for mutations & WebSocket upgrades.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;

const CSRF_TTL: Duration = Duration::from_secs(24 * 3600);
const MAX_TOKENS: usize = 512;

/// In-memory per-user CSRF tokens checked in constant time on WS upgrades / mutations.
#[derive(Default)]
pub struct CsrfStore {
    tokens: Mutex<HashMap<String, (String, Instant)>>,
}

impl CsrfStore {
    /// Issue a fresh token bound to `email`.
    pub fn issue(&self, email: &str) -> String {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let now = Instant::now();
        if let Ok(mut map) = self.tokens.lock() {
            map.retain(|_, (_, exp)| *exp > now);
            if map.len() >= MAX_TOKENS
                && let Some(oldest) = map
                    .iter()
                    .min_by_key(|(_, (_, exp))| *exp)
                    .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
            map.insert(token.clone(), (email.to_owned(), now + CSRF_TTL));
        }
        token
    }

    /// Consume or verify a CSRF token against the authenticated `email`.
    pub fn verify(&self, candidate: Option<&str>, expected_email: &str) -> bool {
        let Some(candidate) = candidate.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let now = Instant::now();
        let Ok(mut map) = self.tokens.lock() else {
            return false;
        };
        map.retain(|_, (_, exp)| *exp > now);
        for (stored, (owner, _)) in map.iter() {
            if owner == expected_email && constant_time_eq(stored.as_bytes(), candidate.as_bytes())
            {
                return true;
            }
        }
        false
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Enforce same-origin checks (`Origin` + `Sec-Fetch-Site`) on WebSocket upgrades and
/// state-changing endpoints (`docs/web.md` §Auth item 3).
pub fn verify_same_origin(
    headers: &HeaderMap,
    public_origin: Option<&str>,
    insecure_loopback: bool,
) -> Result<(), &'static str> {
    if let Some(fetch_site) = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && fetch_site.eq_ignore_ascii_case("cross-site")
    {
        return Err("cross-site request blocked by Sec-Fetch-Site");
    }

    let Some(origin_raw) = headers
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let origin = origin_raw.trim_end_matches('/');

    if let Some(configured) = public_origin
        && origin.eq_ignore_ascii_case(configured.trim_end_matches('/'))
    {
        return Ok(());
    }

    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get("host"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or_default();
    if !host.is_empty() && origin_matches_host(origin, host) {
        return Ok(());
    }

    if insecure_loopback && is_loopback_origin(origin) {
        return Ok(());
    }

    Err("origin mismatch")
}

fn origin_matches_host(origin: &str, host: &str) -> bool {
    let bare = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .unwrap_or(origin);
    bare.eq_ignore_ascii_case(host)
}

fn is_loopback_origin(origin: &str) -> bool {
    let host_port = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .unwrap_or(origin);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn csrf_token_matches_owner_and_rejects_wrong_user_or_bad_token() {
        let store = CsrfStore::default();
        let tok = store.issue("alice@example.com");
        assert!(store.verify(Some(&tok), "alice@example.com"));
        assert!(!store.verify(Some(&tok), "mallory@example.com"));
        assert!(!store.verify(Some("bad-token"), "alice@example.com"));
        assert!(!store.verify(None, "alice@example.com"));
    }

    #[test]
    fn blocks_cross_site_origin_and_allows_matching_host() {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("chat.example.com"));
        h.insert(
            "origin",
            HeaderValue::from_static("https://evil.example.net"),
        );
        assert!(verify_same_origin(&h, Some("https://chat.example.com"), false).is_err());

        h.insert(
            "origin",
            HeaderValue::from_static("https://chat.example.com"),
        );
        assert!(verify_same_origin(&h, Some("https://chat.example.com"), false).is_ok());

        let mut dev = HeaderMap::new();
        dev.insert("host", HeaderValue::from_static("127.0.0.1:8080"));
        dev.insert("origin", HeaderValue::from_static("http://localhost:5173"));
        assert!(verify_same_origin(&dev, None, false).is_err());
        assert!(verify_same_origin(&dev, None, true).is_ok());
    }
}
