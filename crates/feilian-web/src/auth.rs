//! Cloudflare Access JWT & JWKS verification (`Cf-Access-Jwt-Assertion`).
//!
//! Never trusts proxy headers blindly (`docs/web.md` §Auth): every request is
//! verified locally against Cloudflare's published RS256/ES256 JWKS (`aud`, `iss`,
//! `exp`, signature), refetching keys once when an unseen `kid` appears.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::http::HeaderMap;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey,
};
use serde::Deserialize;
use tokio::sync::RwLock;

const CLOCK_SKEW_SECS: i64 = 60;
const JWKS_FETCH_TIMEOUT_SECS: u64 = 10;

/// Verified identity attached to an authenticated Web HTTP/WS session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedUser {
    pub email: String,
    pub subject: String,
    pub insecure: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error(
        "missing Cloudflare Access assertion (`Cf-Access-Jwt-Assertion` or `CF_Authorization`)"
    )]
    MissingToken,
    #[error("malformed JWT: {0}")]
    MalformedJwt(&'static str),
    #[error("unsupported JWT algorithm `{0}`")]
    UnsupportedAlg(String),
    #[error("unknown signing key `{0}`")]
    UnknownKey(String),
    #[error("invalid JWT signature")]
    InvalidSignature,
    #[error("JWT claim `{0}` rejected: {1}")]
    InvalidClaim(&'static str, String),
    #[error("JWKS unavailable: {0}")]
    JwksFetch(String),
    #[error("insecure mode is permitted only for loopback peers")]
    NonLoopbackInsecureDenied,
}

#[derive(Debug, Clone)]
pub(crate) enum CachedJwk {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    EcP256 { uncompressed: Vec<u8> },
}

#[derive(Debug, Deserialize)]
struct JwksDocument {
    keys: Vec<JwkEntry>,
}

#[derive(Debug, Deserialize)]
struct JwkEntry {
    #[serde(default)]
    kid: Option<String>,
    kty: String,
    #[serde(default)]
    crv: Option<String>,
    #[serde(default)]
    n: Option<String>,
    #[serde(default)]
    e: Option<String>,
    #[serde(default)]
    x: Option<String>,
    #[serde(default)]
    y: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AudClaim {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Deserialize)]
struct JwtClaims {
    #[serde(default)]
    iss: Option<String>,
    #[serde(default)]
    aud: Option<AudClaim>,
    #[serde(default)]
    exp: Option<i64>,
    #[serde(default)]
    nbf: Option<i64>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    sub: Option<String>,
}

/// Validates Cloudflare Access JWTs with cached JWKS keys.
pub struct AccessVerifier {
    insecure: bool,
    issuer: Option<String>,
    audience: Option<String>,
    jwks_url: Option<String>,
    http: reqwest::Client,
    keys: RwLock<HashMap<String, CachedJwk>>,
}

impl AccessVerifier {
    pub fn new(
        insecure: bool,
        team_domain: Option<String>,
        audience: Option<String>,
        jwks_url_override: Option<String>,
    ) -> Self {
        let issuer = team_domain.map(|d| d.trim().trim_end_matches('/').to_owned());
        let jwks_url = jwks_url_override.or_else(|| {
            issuer
                .as_deref()
                .map(|iss| format!("{iss}/cdn-cgi/access/certs"))
        });
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(JWKS_FETCH_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            insecure,
            issuer,
            audience,
            jwks_url,
            http,
            keys: RwLock::new(HashMap::new()),
        }
    }

    pub async fn authenticate(
        &self,
        headers: &HeaderMap,
        peer_ip: IpAddr,
    ) -> Result<AuthenticatedUser, AuthError> {
        if self.insecure {
            if !peer_ip.is_loopback() {
                return Err(AuthError::NonLoopbackInsecureDenied);
            }
            return Ok(AuthenticatedUser {
                email: "local-dev@localhost".to_owned(),
                subject: "local-dev".to_owned(),
                insecure: true,
            });
        }

        let token = extract_access_jwt(headers).ok_or(AuthError::MissingToken)?;
        self.verify_token(&token).await
    }

    pub async fn verify_token(&self, token: &str) -> Result<AuthenticatedUser, AuthError> {
        let mut parts = token.split('.');
        let (Some(hdr_b64), Some(claims_b64), Some(sig_b64), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(AuthError::MalformedJwt("expected header.payload.signature"));
        };

        let hdr_bytes = URL_SAFE_NO_PAD
            .decode(hdr_b64)
            .map_err(|_| AuthError::MalformedJwt("invalid header base64url"))?;
        let header: JwtHeader = serde_json::from_slice(&hdr_bytes)
            .map_err(|_| AuthError::MalformedJwt("invalid header JSON"))?;
        if !matches!(header.alg.as_str(), "RS256" | "ES256") {
            return Err(AuthError::UnsupportedAlg(header.alg));
        }

        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| AuthError::MalformedJwt("invalid signature base64url"))?;
        let signing_input = format!("{hdr_b64}.{claims_b64}");

        let key = self.resolve_key(header.kid.as_deref()).await?;
        verify_sig(&key, &header.alg, signing_input.as_bytes(), &sig_bytes)?;

        let claims_bytes = URL_SAFE_NO_PAD
            .decode(claims_b64)
            .map_err(|_| AuthError::MalformedJwt("invalid payload base64url"))?;
        let claims: JwtClaims = serde_json::from_slice(&claims_bytes)
            .map_err(|_| AuthError::MalformedJwt("invalid payload JSON"))?;
        self.validate_claims(&claims)?;

        let subject = claims.sub.unwrap_or_else(|| "unknown".to_owned());
        let email = claims.email.unwrap_or_else(|| subject.clone());
        Ok(AuthenticatedUser {
            email,
            subject,
            insecure: false,
        })
    }

    async fn resolve_key(&self, kid: Option<&str>) -> Result<CachedJwk, AuthError> {
        let lookup = kid.unwrap_or("__default__");
        if let Some(found) = self.keys.read().await.get(lookup).cloned() {
            return Ok(found);
        }

        // Unknown `kid`: refresh JWKS cache before failing (`docs/web.md`).
        self.refresh_jwks().await?;

        let cache = self.keys.read().await;
        if let Some(found) = cache.get(lookup).cloned() {
            return Ok(found);
        }
        if kid.is_none()
            && cache.len() == 1
            && let Some(only) = cache.values().next().cloned()
        {
            return Ok(only);
        }
        Err(AuthError::UnknownKey(lookup.to_owned()))
    }

    async fn refresh_jwks(&self) -> Result<(), AuthError> {
        let url = self
            .jwks_url
            .as_deref()
            .ok_or_else(|| AuthError::JwksFetch("JWKS URL is not configured".to_owned()))?;
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| AuthError::JwksFetch(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(AuthError::JwksFetch(format!("HTTP {}", resp.status())));
        }
        let doc: JwksDocument = resp
            .json()
            .await
            .map_err(|e| AuthError::JwksFetch(e.to_string()))?;

        let mut next = HashMap::new();
        for entry in doc.keys {
            let Some(parsed) = parse_jwk(&entry) else {
                continue;
            };
            let id = entry.kid.unwrap_or_else(|| "__default__".to_owned());
            next.insert(id, parsed);
        }
        if next.is_empty() {
            return Err(AuthError::JwksFetch(
                "JWKS endpoint returned zero supported signing keys".to_owned(),
            ));
        }

        let mut guard = self.keys.write().await;
        *guard = next;
        Ok(())
    }

    fn validate_claims(&self, claims: &JwtClaims) -> Result<(), AuthError> {
        let now = now_secs();
        let exp = claims
            .exp
            .ok_or_else(|| AuthError::InvalidClaim("exp", "missing expiration".to_owned()))?;
        if exp <= now - CLOCK_SKEW_SECS {
            return Err(AuthError::InvalidClaim("exp", "token expired".to_owned()));
        }
        if let Some(nbf) = claims.nbf
            && nbf > now + CLOCK_SKEW_SECS
        {
            return Err(AuthError::InvalidClaim(
                "nbf",
                "token is not active yet".to_owned(),
            ));
        }

        if let Some(expected_iss) = &self.issuer {
            let got = claims
                .iss
                .as_deref()
                .map(|s| s.trim().trim_end_matches('/'))
                .unwrap_or_default();
            if got != expected_iss {
                return Err(AuthError::InvalidClaim(
                    "iss",
                    format!("expected `{expected_iss}`, got `{got}`"),
                ));
            }
        }

        if let Some(expected_aud) = &self.audience {
            let matches = match &claims.aud {
                Some(AudClaim::One(single)) => single == expected_aud,
                Some(AudClaim::Many(list)) => list.iter().any(|item| item == expected_aud),
                None => false,
            };
            if !matches {
                return Err(AuthError::InvalidClaim(
                    "aud",
                    "token audience mismatch".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

fn parse_jwk(entry: &JwkEntry) -> Option<CachedJwk> {
    match entry.kty.as_str() {
        "RSA" => {
            let n = URL_SAFE_NO_PAD.decode(entry.n.as_deref()?).ok()?;
            let e = URL_SAFE_NO_PAD.decode(entry.e.as_deref()?).ok()?;
            Some(CachedJwk::Rsa { n, e })
        }
        "EC" if entry.crv.as_deref() == Some("P-256") => {
            let x = URL_SAFE_NO_PAD.decode(entry.x.as_deref()?).ok()?;
            let y = URL_SAFE_NO_PAD.decode(entry.y.as_deref()?).ok()?;
            if x.len() != 32 || y.len() != 32 {
                return None;
            }
            let mut uncompressed = Vec::with_capacity(65);
            uncompressed.push(0x04);
            uncompressed.extend_from_slice(&x);
            uncompressed.extend_from_slice(&y);
            Some(CachedJwk::EcP256 { uncompressed })
        }
        _ => None,
    }
}

fn verify_sig(
    key: &CachedJwk,
    alg: &str,
    message: &[u8],
    signature: &[u8],
) -> Result<(), AuthError> {
    match (key, alg) {
        (CachedJwk::Rsa { n, e }, "RS256") => RsaPublicKeyComponents { n, e }
            .verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
            .map_err(|_| AuthError::InvalidSignature),
        (CachedJwk::EcP256 { uncompressed }, "ES256") => {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, uncompressed.as_slice())
                .verify(message, signature)
                .map_err(|_| AuthError::InvalidSignature)
        }
        _ => Err(AuthError::InvalidSignature),
    }
}

/// Read `Cf-Access-Jwt-Assertion` header first, falling back to `CF_Authorization` cookie.
pub fn extract_access_jwt(headers: &HeaderMap) -> Option<String> {
    if let Some(raw) = headers
        .get("cf-access-jwt-assertion")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(raw.to_owned());
    }

    let cookie_hdr = headers.get("cookie")?.to_str().ok()?;
    for pair in cookie_hdr.split(';') {
        if let Some((name, val)) = pair.trim().split_once('=')
            && name.trim() == "CF_Authorization"
        {
            let token = val.trim();
            if !token.is_empty() {
                return Some(token.to_owned());
            }
        }
    }
    None
}

fn now_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    )
    .unwrap_or(i64::MAX)
}
