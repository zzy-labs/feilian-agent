//! macOS Seatbelt backend.
//!
//! The profile shape is derived from codex's `seatbelt_base_policy.sbpl`
//! (Apache-2.0, https://github.com/openai/codex). Attribution matters here: the
//! set of allowances a real shell needs is empirical knowledge we did not earn.
//! We keep it smaller than codex's because we do not support managed networking
//! or proxy injection.
//!
//! Enforcement model: deny by default, read anywhere, write only inside the
//! workspace and temporary directories, and no network allowances at all.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{EgressProxy, ExecError, ExecRequest, SandboxedCommand, sbpl_escape};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

pub(crate) fn wrap(request: &ExecRequest) -> Result<SandboxedCommand, ExecError> {
    if !Path::new(SANDBOX_EXEC).is_file() {
        return Err(ExecError::NoSandbox);
    }

    // Resolve symlinks so `/tmp` and `/private/tmp` cannot disagree between the
    // profile and the process's own view of the filesystem.
    let workspace = crate::resolve_workspace(&request.cwd)?;
    let proxy_port = match &request.egress {
        Some(EgressProxy::HttpPort(port)) => Some(*port),
        Some(EgressProxy::Transparent(_)) => {
            return Err(ExecError::SandboxSetup(
                "transparent egress needs a network namespace and is Linux-only".to_owned(),
            ));
        }
        None => None,
    };
    let profile = build_profile(&workspace, request.network, proxy_port);

    let mut args = Vec::with_capacity(request.args.len() + 3);
    args.push(OsString::from("-p"));
    args.push(OsString::from(profile));
    args.push(OsString::from(&request.program));
    args.extend(request.args.iter().map(OsString::from));

    Ok(SandboxedCommand {
        program: PathBuf::from(SANDBOX_EXEC),
        args,
    })
}

fn build_profile(workspace: &Path, network: bool, proxy_port: Option<u16>) -> String {
    let mut writable = vec![
        workspace.to_path_buf(),
        PathBuf::from("/private/tmp"),
        PathBuf::from("/tmp"),
        PathBuf::from("/private/var/tmp"),
    ];
    if let Some(tmpdir) = std::env::var_os("TMPDIR") {
        // Seatbelt matches the resolved vnode, and on macOS `$TMPDIR` lives under
        // `/var`, which is a symlink to `/private/var`. Adding the unresolved path
        // grants nothing: every compiler then fails with "unable to make temporary
        // file: Operation not permitted".
        let raw = PathBuf::from(&tmpdir);
        writable.push(raw.clone());
        if let Ok(resolved) = std::fs::canonicalize(&raw)
            && resolved != raw
        {
            writable.push(resolved);
        }
    }

    let writable_rules = writable
        .iter()
        .map(|path| format!("(subpath \"{}\")", sbpl_escape(path)))
        .collect::<Vec<_>>()
        .join("\n    ");

    // Credential stores stay unreadable even though reads are otherwise open.
    // Seatbelt is last-match-wins, so these denies must come after the allow.
    let secret_rules = crate::secrets::secret_paths_with(network)
        .iter()
        .map(|path| format!("(subpath \"{}\")", sbpl_escape(path)))
        .collect::<Vec<_>>()
        .join("\n    ");
    let secret_block = if secret_rules.is_empty() {
        String::new()
    } else {
        format!(
            "\n; Secrets are masked: a command that prints a key puts it in the transcript,\n; which travels to the model provider.\n(deny file-read*\n    {secret_rules})\n"
        )
    };

    // Same subpaths as the Linux backend: readable, not writable. Last-match-wins, so
    // these denies sit after the write allowance.
    let protected_rules = crate::PROTECTED_WRITE_SUBPATHS
        .iter()
        .map(|name| workspace.join(name))
        .filter(|path| path.is_dir())
        .map(|path| format!("(subpath \"{}\")", sbpl_escape(&path)))
        .collect::<Vec<_>>()
        .join("\n    ");
    let protected_block = if protected_rules.is_empty() {
        String::new()
    } else {
        format!("\n(deny file-write*\n    {protected_rules})\n")
    };

    // The base policy is a straight copy of the reference implementation's, so a
    // future re-sync stays mechanical. Our additions go after it: a shell needs to
    // read broadly and write only inside the workspace, and the credential stores
    // must stay masked even though reads are open.
    format!(
        r#"{base}
; Read broadly: a coding agent works across the tree it was pointed at.
(allow file-read*)

; Write only inside the workspace and the temporary directories.
(allow file-write*
    {writable_rules}
    (literal "/dev/null")
    (literal "/dev/stdout")
    (literal "/dev/stderr")
    (subpath "/dev/fd"))
{secret_block}{protected_block}{network_block}"#,
        base = include_str!("seatbelt_base.sbpl"),
        network_block = if let Some(port) = proxy_port {
            // Egress mode: the sandbox may reach the proxy and nothing else. This is
            // the rule that makes the allowlist a boundary instead of a suggestion —
            // a command that ignores the proxy variables still has nowhere to connect.
            format!(
                "\n; Egress mode: only the local proxy is reachable.\n(allow network-outbound (remote ip \"localhost:{port}\"))\n{}",
                include_str!("seatbelt_network.sbpl")
            )
        } else if network {
            // Opt-in only: `ssh`, `git push` and package installers need sockets.
            // The socket allowance is ours: the reference injects its own upstream
            // rules, and its network file carries only the mach services and sysctls
            // that TLS and DNS need.
            format!(
                "\n(allow network-outbound)\n(allow network-inbound)\n{}",
                include_str!("seatbelt_network.sbpl")
            )
        } else {
            String::new()
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_allows_writes_only_under_granted_roots() {
        let profile = build_profile(Path::new("/Users/example/project"), false, None);
        assert!(profile.contains("(deny default)"));
        assert!(profile.contains("(subpath \"/Users/example/project\")"));
        assert!(!profile.contains("network-outbound"));
    }

    #[test]
    fn secret_paths_are_denied_after_the_read_allowance() {
        let profile = build_profile(Path::new("/Users/example/project"), false, None);
        let allow = profile.find("(allow file-read*)").expect("read allowance");
        let deny = profile
            .find("(deny file-read*")
            .expect("secret deny must exist on a machine with credentials");
        assert!(
            deny > allow,
            "Seatbelt is last-match-wins: a deny before the allow is meaningless"
        );
    }

    #[test]
    fn paths_with_quotes_are_escaped() {
        assert_eq!(sbpl_escape(Path::new("/tmp/a\"b")), "/tmp/a\\\"b");
    }
}
