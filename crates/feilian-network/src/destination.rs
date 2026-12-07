//! Decide whether a proxy may dial the destination a client asked for.
//!
//! Two checks, in this order, and both must pass:
//!
//! 1. The policy, over the *name* the client asked for. This is what the operator
//!    configured; a denied name never reaches DNS.
//! 2. The resolved *addresses*. A host on the allow list can still resolve to a
//!    private address — DNS belongs to whoever owns that domain, so `github.com`
//!    could answer `127.0.0.1` or a cloud metadata endpoint. The allow list decides
//!    names; this decides destinations, and the two must agree.
//!
//! The dialer uses the address that passed check 2 rather than re-resolving, so a
//! second DNS answer cannot swap the destination after approval (the same shape as
//! the reference's `TargetCheckedTcpConnector`).
//!
//! Ported from `codex-rs/network-proxy/src/connect_policy.rs` and `policy.rs`
//! (Apache-2.0, https://github.com/openai/codex).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::policy::{EgressPolicy, Verdict};

/// A refusal, split by whether the name or its addresses were the problem, so a
/// proxy can answer with the matching protocol-level error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The policy does not allow this name.
    Denied(String),
    /// The name was allowed but could not be resolved to a public address.
    Unresolved(String),
}

impl Refusal {
    pub(crate) fn reason(&self) -> &str {
        match self {
            Self::Denied(reason) | Self::Unresolved(reason) => reason,
        }
    }
}

/// Apply both checks to `host:port` and return the address to dial.
///
/// `host` is a name or an IP literal. An IP literal must match the allow list like
/// any other host: a bare address carries no name the operator can have approved,
/// so "public" alone is not authorization.
pub(crate) async fn approve(
    policy: &EgressPolicy,
    host: &str,
    port: u16,
) -> Result<SocketAddr, Refusal> {
    match policy.check(host) {
        Verdict::Allow => {}
        Verdict::Deny(reason) => return Err(Refusal::Denied(reason)),
    }
    resolve_public(host, port).await
}

/// Resolve `host:port`, refusing any address that is not publicly routable.
///
/// Every candidate must be public: returning the first public address while a
/// private one sits in the DNS answer would make the answer's order a policy knob.
async fn resolve_public(host: &str, port: u16) -> Result<SocketAddr, Refusal> {
    let resolved = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| Refusal::Unresolved(format!("cannot resolve {host}: {error}")))?
        .collect::<Vec<_>>();

    if resolved.is_empty() {
        return Err(Refusal::Unresolved(format!(
            "{host} resolved to no addresses"
        )));
    }
    for candidate in &resolved {
        if !is_public(candidate.ip()) {
            return Err(Refusal::Unresolved(format!(
                "{host} resolves to {}, which is not a public address",
                candidate.ip()
            )));
        }
    }
    resolved
        .into_iter()
        .next()
        .ok_or_else(|| Refusal::Unresolved(format!("{host} resolved to no addresses")))
}

/// Whether `ip` is a publicly routable unicast address.
///
/// Loopback, private, link-local, carrier-grade NAT and the cloud metadata
/// endpoints are the destinations an SSRF wants; a DNS answer is not authorization
/// to reach them.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                // 100.64.0.0/10 carrier-grade NAT, 169.254.0.0/16 metadata.
                || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
                || (v4.octets()[0] == 169 && v4.octets()[1] == 254)
                // 192.0.0.0/24 IETF protocol assignments, 192.0.2.0/24 documentation.
                || (v4.octets()[0] == 192 && v4.octets()[1] == 0)
                // 198.18.0.0/15 benchmarking: the relay's own synthetic range, plus
                // the reserved readiness probe address, must never be dialable.
                || (v4.octets()[0] == 198 && matches!(v4.octets()[1], 18 | 19))
                || v4.octets()[0] >= 240
                || v4 == Ipv4Addr::BROADCAST)
        }
        IpAddr::V6(v6) => {
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Unique local (fc00::/7) and link-local (fe80::/10); the latter also
                // carries the cloud metadata endpoint on some providers.
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                // IPv4-mapped addresses are judged as IPv4: ::ffff:127.0.0.1 is
                // loopback however it is spelled.
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| !is_public(IpAddr::V4(v4)))
                || v6 == Ipv6Addr::LOCALHOST)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_metadata_addresses_are_not_public() {
        for text in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
            "172.16.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "198.18.0.1",
            "198.18.0.9",
            "240.0.0.1",
            "::1",
            "fe80::1",
            "fc00::1",
            "::ffff:127.0.0.1",
        ] {
            let ip: IpAddr = text
                .parse()
                .unwrap_or_else(|error| panic!("{text}: {error}"));
            assert!(
                !is_public(ip),
                "{text} must not be reachable through the proxy"
            );
        }
        for text in [
            "1.1.1.1",
            "140.82.121.4",
            "93.184.216.34",
            "2606:4700:4700::1111",
        ] {
            let ip: IpAddr = text
                .parse()
                .unwrap_or_else(|error| panic!("{text}: {error}"));
            assert!(is_public(ip), "{text} is a public address");
        }
    }

    /// The policy check runs before DNS: a denied name must not even be looked up.
    #[tokio::test]
    async fn a_denied_name_is_refused_without_resolving() {
        let policy = EgressPolicy::new(vec!["allowed.example".to_owned()], Vec::new());
        let refusal = approve(&policy, "denied.invalid", 443)
            .await
            .expect_err("denied host");
        assert!(matches!(refusal, Refusal::Denied(_)));
    }

    /// The destination check runs after the policy: an allow-listed name that
    /// answers with a loopback address is still refused.
    #[tokio::test]
    async fn an_allowed_name_that_resolves_to_loopback_is_refused() {
        let policy = EgressPolicy::new(vec!["localhost".to_owned()], Vec::new());
        let refusal = approve(&policy, "localhost", 443)
            .await
            .expect_err("loopback destination");
        assert!(matches!(refusal, Refusal::Unresolved(_)));
    }

    /// An IP literal is not authorization by itself: `1.1.1.1` is public, but with
    /// an empty allow list (which denies everything) it must still be refused.
    #[tokio::test]
    async fn a_public_ip_literal_still_needs_the_policy() {
        let policy = EgressPolicy::default();
        let refusal = approve(&policy, "1.1.1.1", 443)
            .await
            .expect_err("empty allow list");
        assert!(matches!(refusal, Refusal::Denied(_)));

        let allowed = EgressPolicy::new(vec!["1.1.1.1".to_owned()], Vec::new());
        assert_eq!(
            approve(&allowed, "1.1.1.1", 443).await.ok(),
            Some(SocketAddr::from(([1, 1, 1, 1], 443)))
        );
    }
}
