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

use crate::{ExecError, ExecRequest, SandboxedCommand, sbpl_escape};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

pub(crate) fn wrap(request: &ExecRequest) -> Result<SandboxedCommand, ExecError> {
    if !Path::new(SANDBOX_EXEC).is_file() {
        return Err(ExecError::NoSandbox);
    }

    // Resolve symlinks so `/tmp` and `/private/tmp` cannot disagree between the
    // profile and the process's own view of the filesystem.
    let workspace = std::fs::canonicalize(&request.cwd)?;
    let profile = build_profile(&workspace);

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

fn build_profile(workspace: &Path) -> String {
    let mut writable = vec![
        workspace.to_path_buf(),
        PathBuf::from("/private/tmp"),
        PathBuf::from("/tmp"),
        PathBuf::from("/private/var/tmp"),
    ];
    if let Some(tmpdir) = std::env::var_os("TMPDIR") {
        writable.push(PathBuf::from(tmpdir));
    }

    let writable_rules = writable
        .iter()
        .map(|path| format!("(subpath \"{}\")", sbpl_escape(path)))
        .collect::<Vec<_>>()
        .join("\n    ");

    // Credential stores stay unreadable even though reads are otherwise open.
    // Seatbelt is last-match-wins, so these denies must come after the allow.
    let secret_rules = crate::secrets::secret_paths()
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

    // Deliberately absent: any `network-*` allowance. With `(deny default)` the
    // child gets no sockets at all.
    format!(
        r#"(version 1)
(deny default)

; Child processes inherit the policy of their parent.
(allow process-exec)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))

; sysconf()/uname() calls used by shells and runtimes at startup.
(allow sysctl-read)

; User and directory lookup.
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo"))

; Python multiprocessing and similar runtimes.
(allow ipc-posix-sem)

; Interactive shells need a pty to not degrade into dumb mode.
(allow pseudo-tty)
(allow file-ioctl (regex #"^/dev/ttys[0-9]+"))

; Read anything; write only inside the workspace and temp directories.
(allow file-read*)
(allow file-write*
    {writable_rules}
    (literal "/dev/null")
    (literal "/dev/stdout")
    (literal "/dev/stderr")
    (subpath "/dev/fd"))

(allow file-write-data
  (require-all
    (path "/dev/null")
    (vnode-type CHARACTER-DEVICE)))
{secret_block}"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_allows_writes_only_under_granted_roots() {
        let profile = build_profile(Path::new("/Users/example/project"));
        assert!(profile.contains("(deny default)"));
        assert!(profile.contains("(subpath \"/Users/example/project\")"));
        assert!(!profile.contains("network-outbound"));
    }

    #[test]
    fn secret_paths_are_denied_after_the_read_allowance() {
        let profile = build_profile(Path::new("/Users/example/project"));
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
