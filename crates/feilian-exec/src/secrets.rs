//! Paths that must stay unreadable inside the sandbox.
//!
//! The seatbelt profile and the bwrap arguments both allow reading broadly —
//! a coding agent needs to read the tree it is working in, and enumerating
//! readable roots is a losing game across platforms. But "read anything" also
//! means "read credentials", and a command that cats a private key puts it in
//! the transcript, which then travels to the model provider. Network isolation
//! does not help: the exfiltration path is the model itself.
//!
//! So instead of narrowing reads, this masks the small set of paths that exist
//! only to hold secrets. The list is deliberately short and boring; it changes
//! when a new credential store becomes common, not per incident.
//!
//! Note for the security-minded reader: the reference implementation's seatbelt
//! policy does not mask these paths, so this is the one place we are stricter
//! than the design we borrowed.

use std::path::PathBuf;

/// Relative to `$HOME`.
const UNDER_HOME: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".netrc",
    ".kube",
    ".password-store",
    ".config/gh",
    ".config/gcloud",
    ".docker/config.json",
    ".local/share/keyrings",
    // Our own credential fallback, which holds provider API keys.
    ".feilian/secrets.env",
];

/// Absolute paths that hold credentials on macOS.
const ABSOLUTE: &[&str] = &["/Library/Keychains"];

/// Existing secret paths, resolved through symlinks so a mask cannot be sidestepped
/// by pointing at the real location instead of the link.
///
/// Paths that do not exist are dropped: masking a missing path is noise, and on
/// macOS a deny rule for a path that appears later would silently start blocking
/// something unrelated.
/// Secret paths to mask, given whether the sandbox has network access.
///
/// `~/.ssh` is the exception: with the network enabled the whole point is `ssh`,
/// `git push` and `git clone`, and an unusable key makes the opt-in useless. The
/// keys stay masked while the sandbox has no network, where nothing could reach out
/// with them anyway.
pub fn secret_paths_with(network: bool) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    let mut consider = |candidate: PathBuf| {
        let resolved = std::fs::canonicalize(&candidate).unwrap_or(candidate);
        if resolved.exists() {
            paths.push(resolved);
        }
    };

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for relative in UNDER_HOME {
            if network && *relative == ".ssh" {
                continue;
            }
            consider(home.join(relative));
        }
    }
    for absolute in ABSOLUTE {
        consider(PathBuf::from(absolute));
    }

    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_existing_paths_are_returned() {
        // The set depends on the machine, so the assertion is the invariant rather
        // than a count: everything returned exists and nothing is a duplicate.
        let paths = secret_paths_with(false);
        assert!(paths.iter().all(|path| path.exists()));
        let mut unique = paths.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), paths.len());
    }

    #[test]
    fn the_credential_fallback_is_covered() {
        // If our own secrets file were missing from the list, a sandboxed command
        // could print the provider keys into the transcript.
        assert!(UNDER_HOME.contains(&".feilian/secrets.env"));
    }
}
