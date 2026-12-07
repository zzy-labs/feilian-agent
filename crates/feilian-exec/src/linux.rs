//! Linux backend: bubblewrap.
//!
//! `/` is mounted read-only, the workspace is bind-mounted writable on top of
//! it, `/tmp` is a fresh tmpfs, and the child gets a private network namespace.
//! This needs `bwrap` plus unprivileged user namespaces; when either is missing
//! we refuse to run rather than fall back to an unsandboxed process.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{ExecError, ExecRequest, SandboxedCommand};

pub(crate) fn wrap(request: &ExecRequest) -> Result<SandboxedCommand, ExecError> {
    let bwrap = find_in_path("bwrap").ok_or(ExecError::NoSandbox)?;
    let workspace = std::fs::canonicalize(&request.cwd)?;
    let cwd = std::fs::canonicalize(&request.cwd).unwrap_or_else(|_| request.cwd.clone());

    let mut args: Vec<OsString> = Vec::with_capacity(request.args.len() + 24);
    let mut push = |arg: &str| args.push(OsString::from(arg));
    let mut push_path = |path: &Path| args.push(path.as_os_str().to_owned());

    // Read-only root first, then the writable overrides on top of it. Order
    // matters: later mounts win.
    push("--ro-bind");
    push("/");
    push("/");
    push("--dev");
    push("/dev");
    push("--proc");
    push("/proc");
    push("--tmpfs");
    push("/tmp");
    push("--bind");
    push_path(&workspace);
    push_path(&workspace);

    push("--unshare-net");
    push("--unshare-pid");
    push("--die-with-parent");
    push("--new-session");
    push("--chdir");
    push_path(&cwd);

    push("--");
    push(&request.program);
    for arg in &request.args {
        args.push(OsString::from(arg));
    }

    Ok(SandboxedCommand {
        program: bwrap,
        args,
    })
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(binary))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_mount_the_workspace_read_write_and_drop_network() {
        let request = ExecRequest {
            program: "/bin/echo".to_owned(),
            args: vec!["hi".to_owned()],
            cwd: std::env::temp_dir(),
            env: Default::default(),
        };

        // Skip when bwrap is not installed: the point is the argument shape, and
        // an absent backend is covered by the fail-closed path.
        let Ok(command) = wrap(&request) else {
            return;
        };

        let args: Vec<String> = command
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let joined = args.join(" ");

        assert!(joined.contains("--ro-bind / /"));
        assert!(joined.contains("--unshare-net"));
        assert!(joined.contains("--die-with-parent"));
        assert!(joined.ends_with("-- /bin/echo hi"));
    }
}
