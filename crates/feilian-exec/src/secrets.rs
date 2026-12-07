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
/// `~/.ssh` is deliberately absent: `ssh`, `git commit -S` and `git push` need it,
/// and the filesystem layer cannot tell `ssh` reading a key from `cat` reading it —
/// both are the same `open` + `read`. The reference implementation keeps reads open
/// on macOS and Linux for exactly this reason; the defence that works is the network
/// gate plus command-level review, not a mask that breaks the tool.
pub fn secret_paths_with(_network: bool) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    let mut consider = |candidate: PathBuf| {
        let resolved = std::fs::canonicalize(&candidate).unwrap_or(candidate);
        if resolved.exists() {
            paths.push(resolved);
        }
    };

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for relative in UNDER_HOME {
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
