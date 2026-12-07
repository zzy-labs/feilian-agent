//! Which destinations the proxy may connect to.

use serde::{Deserialize, Serialize};

/// The result of asking the policy about one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny(String),
}

/// An allow/deny list over hostnames.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EgressPolicy {
    /// Patterns that may be reached. Empty means nothing is reachable.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Patterns that may never be reached, even if an allow matches.
    #[serde(default)]
    pub deny: Vec<String>,
}

impl EgressPolicy {
    pub fn new(allow: Vec<String>, deny: Vec<String>) -> Self {
        Self { allow, deny }
    }

    /// Whether `host` may be reached.
    ///
    /// Deny wins, then allow. An empty allow list denies everything: a proxy that
    /// defaults to open would be worse than no proxy, because it would look like a
    /// control that is not one.
    pub fn check(&self, host: &str) -> Verdict {
        let host = normalize(host);
        if self
            .deny
            .iter()
            .any(|pattern| matches_pattern(pattern, &host))
        {
            return Verdict::Deny(format!("{host} is on the deny list"));
        }
        if self
            .allow
            .iter()
            .any(|pattern| matches_pattern(pattern, &host))
        {
            return Verdict::Allow;
        }
        if self.allow.is_empty() {
            return Verdict::Deny(format!("{host} is not allowed (the allow list is empty)"));
        }
        Verdict::Deny(format!("{host} is not on the allow list"))
    }

    pub fn is_empty(&self) -> bool {
        self.allow.is_empty()
    }
}

fn normalize(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// `*` matches anything; `*.example.com` matches subdomains and the bare domain;
/// anything else is an exact match.
///
/// The bare-domain case is deliberate: users write `*.github.com` to mean "GitHub",
/// and a policy that then rejects `github.com` is a support ticket rather than a
/// security boundary.
fn matches_pattern(pattern: &str, host: &str) -> bool {
    let pattern = normalize(pattern);
    if pattern == "*" {
        return true;
    }
    if let Some(suffix) = pattern.strip_prefix("*.") {
        if host == suffix {
            return true;
        }
        return host
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.'));
    }
    pattern == host
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> EgressPolicy {
        EgressPolicy::new(
            vec![
                "github.com".to_owned(),
                "*.githubusercontent.com".to_owned(),
                "registry.npmjs.org".to_owned(),
            ],
            vec!["evil.githubusercontent.com".to_owned()],
        )
    }

    #[test]
    fn an_exact_host_is_allowed_and_others_are_not() {
        assert_eq!(policy().check("github.com"), Verdict::Allow);
        assert!(matches!(policy().check("example.com"), Verdict::Deny(_)));
    }

    #[test]
    fn a_wildcard_covers_subdomains_and_the_bare_domain() {
        assert_eq!(policy().check("api.githubusercontent.com"), Verdict::Allow);
        assert_eq!(policy().check("githubusercontent.com"), Verdict::Allow);
        assert!(matches!(
            policy().check("notgithubusercontent.com"),
            Verdict::Deny(_)
        ));
    }

    #[test]
    fn deny_wins_over_allow() {
        // The deny entry is a subdomain of an allowed wildcard.
        assert!(matches!(
            policy().check("evil.githubusercontent.com"),
            Verdict::Deny(_)
        ));
    }

    #[test]
    fn an_empty_allow_list_denies_everything() {
        let policy = EgressPolicy::default();
        assert!(matches!(policy.check("github.com"), Verdict::Deny(_)));
    }

    #[test]
    fn matching_ignores_case_and_a_trailing_dot() {
        assert_eq!(policy().check("GitHub.COM."), Verdict::Allow);
    }

    #[test]
    fn a_star_pattern_allows_everything() {
        let policy = EgressPolicy::new(vec!["*".to_owned()], vec![]);
        assert_eq!(policy.check("anything.example"), Verdict::Allow);
    }
}
