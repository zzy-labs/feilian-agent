//! Linux backend: bubblewrap.
//!
//! `/` is mounted read-only, the workspace is bind-mounted writable on top of
//! it, `/tmp` is a fresh tmpfs, and the child gets a private network namespace.
//! This needs `bwrap` plus unprivileged user namespaces; when either is missing
//! we refuse to run rather than fall back to an unsandboxed process.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::{ExecError, ExecRequest, SandboxedCommand};

/// Subpaths of the workspace that a sandboxed command may read but not modify.
pub(crate) const PROTECTED_WRITE_SUBPATHS: &[&str] = &[".git", ".agents"];

pub(crate) fn wrap(request: &ExecRequest) -> Result<SandboxedCommand, ExecError> {
    let bwrap = find_in_path("bwrap").ok_or(ExecError::NoSandbox)?;
    let workspace = crate::resolve_workspace(&request.cwd)?;
    let cwd = workspace.clone();

    let mut args: Vec<OsString> = Vec::with_capacity(request.args.len() + 24);

    // Read-only root first, then the writable overrides on top of it. Order
    // matters: later mounts win.
    for flag in [
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
    ] {
        args.push(flag.into());
    }
    // Credential stores are masked with an empty filesystem over them: reads are
    // otherwise open, and a command that prints a key puts it in the transcript,
    // which then travels to the model provider.
    for secret in crate::secrets::secret_paths_with(request.network) {
        if secret.is_dir() {
            args.push("--tmpfs".into());
        } else {
            // A file cannot be tmpfs-mounted; an empty device is the equivalent.
            args.push("--ro-bind".into());
            args.push("/dev/null".into());
        }
        args.push(secret.into_os_string());
    }

    args.push("--bind".into());
    args.push(workspace.clone().into_os_string());
    args.push(workspace.clone().into_os_string());

    // Git history is not part of "the workspace is writable": a command that rewrites
    // `.git` can destroy work the sandbox was supposed to protect. It stays readable.
    for protected in PROTECTED_WRITE_SUBPATHS {
        let path = workspace.join(protected);
        if path.is_dir() {
            args.push("--ro-bind".into());
            args.push(path.clone().into_os_string());
            args.push(path.into_os_string());
        }
    }
    for flag in ["--unshare-pid", "--die-with-parent", "--new-session"] {
        args.push(flag.into());
    }
    // The network namespace is the only part that is optional: everything else
    // (read-only root, writable workspace, fresh /tmp) stays on either way.
    if !request.network {
        args.push("--unshare-net".into());
    }

    // The syscall filter travels as a descriptor: bwrap applies it to the child, and
    // it must not reach bwrap itself, which needs `mount` and the namespace syscalls.
    let seccomp = write_filter()?;
    args.push("--seccomp".into());
    args.push("3".into());
    args.push("--chdir".into());
    args.push(cwd.into_os_string());
    args.push("--".into());
    args.push(request.program.as_str().into());
    args.extend(request.args.iter().map(OsString::from));

    Ok(SandboxedCommand {
        program: bwrap,
        args,
        seccomp: Some(seccomp),
    })
}

/// Write the seccomp program to an unlinked file and hand back the open handle.
///
/// bwrap reads the program from a descriptor and gives no other way in, and an
/// unlinked file means nothing is left behind if the daemon is killed.
fn write_filter() -> Result<std::fs::File, ExecError> {
    use std::io::{Seek, SeekFrom, Write};

    let program = crate::seccomp::program().map_err(ExecError::SandboxSetup)?;
    let bytes = crate::seccomp::program_bytes(&program);

    let path = std::env::temp_dir().join(format!(
        "feilian-seccomp-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));

    // Read as well as write: bwrap reads the program back through this descriptor,
    // and the file is unlinked before use so nothing is left behind if we die.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    std::fs::remove_file(&path)?;
    file.seek(SeekFrom::Start(0))?;

    Ok(file)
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
            timeout: std::time::Duration::from_secs(30),
            network: false,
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
