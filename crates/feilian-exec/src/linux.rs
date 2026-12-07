//! Linux backend: bubblewrap, plus the transparent relay that is the only route out.
//!
//! `/` is mounted read-only, the workspace is bind-mounted writable on top of it,
//! `/tmp` is a fresh tmpfs, and the child gets a private PID namespace. This needs
//! `bwrap` plus unprivileged user namespaces; when either is missing we refuse to run
//! rather than fall back to an unsandboxed process.
//!
//! Network posture, explicitly one of three:
//!
//! - no network: `--unshare-net`, an empty namespace;
//! - raw network: no network namespace at all, the host's stack;
//! - egress proxy: the command inherits a namespace built by the relay helper, whose
//!   only route is a TUN served by a user-space stack that dials the enforcing SOCKS5
//!   proxy. This file wraps bubblewrap in that helper instead of running it directly.
//!
//! The egress arm is adapted from `codex-rs/linux-sandbox/src/bwrap.rs`,
//! `linux_run_main.rs` and `tcp_net_setup.rs` (Apache-2.0,
//! https://github.com/openai/codex): the namespace handoff, the resolver mount and
//! the "no network flags once the namespace exists" rule are theirs.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{EgressProxy, ExecError, ExecRequest, SandboxedCommand};

/// Subpaths of the workspace that a sandboxed command may read but not modify.
const PROTECTED_WRITE_SUBPATHS: &[&str] = &[".git", ".agents"];

/// Resolver address and port inside the command's network namespace.
const RESOLVER: &str = "nameserver 127.0.0.53\n";

/// Where systemd-resolved exposes its varlink socket, which `nss_resolve` uses
/// instead of DNS and which must not stay reachable inside the sandbox.
const SYSTEMD_RESOLVE_DIR: &str = "/run/systemd/resolve";

/// Fragmented system ssh configuration. Its files are root-owned, which the sandbox's
/// user namespace renders as the overflow uid (see `mount_args`).
const SSH_CONFIG_FRAGMENTS: &str = "/etc/ssh/ssh_config.d";

pub(crate) fn wrap(request: &ExecRequest) -> Result<SandboxedCommand, ExecError> {
    let bwrap = find_in_path("bwrap").ok_or(ExecError::NoSandbox)?;
    let workspace = crate::resolve_workspace(&request.cwd)?;

    let relay = match &request.egress {
        Some(EgressProxy::Transparent(relay)) => Some(relay),
        Some(EgressProxy::HttpPort(_)) => {
            return Err(ExecError::SandboxSetup(
                "a loopback HTTP proxy is the macOS egress mode; on Linux configure the \
                 transparent relay"
                    .to_owned(),
            ));
        }
        None => None,
    };

    let mut args = mount_args(request, &workspace);
    // The network namespace is the only part that is optional, and it is chosen
    // explicitly: a namespace with no route would make the relay unreachable, and one
    // with a raw route would make policy advisory.
    if relay.is_none() && !request.network {
        args.push("--unshare-net".into());
    }
    if let Some(relay) = relay {
        // The command resolves names through the command-local responder; there is no
        // route to any other resolver, so forwarding would fail anyway.
        //
        // systemd hosts have a second resolver path: glibc's `nss_resolve` module asks
        // systemd-resolved over a Unix socket in /run/systemd/resolve. The socket is
        // on the filesystem, so a read-only root would keep it reachable from inside
        // the sandbox and a name would resolve to a real address without the relay
        // ever seeing it. Masking the directory removes that path, and glibc falls
        // through to `dns` — which is the responder below.
        if Path::new(SYSTEMD_RESOLVE_DIR).is_dir() {
            args.push("--tmpfs".into());
            args.push(SYSTEMD_RESOLVE_DIR.into());
        }
        let resolv = write_resolver()?;
        args.push("--ro-bind-data".into());
        args.push("4".into());
        args.push(resolver_target()?.into_os_string());
        finish_args(&mut args, request, &workspace);
        return Ok(SandboxedCommand {
            program: relay.helper.clone(),
            args: helper_args(relay, bwrap, args),
            seccomp: Some(write_filter()?),
            resolv: Some(resolv),
        });
    }

    finish_args(&mut args, request, &workspace);
    Ok(SandboxedCommand {
        program: bwrap,
        args,
        seccomp: Some(write_filter()?),
        resolv: None,
    })
}

/// The mounts that confine the filesystem: read-only root first, then writable
/// overrides on top of it. Order matters: later mounts win.
fn mount_args(request: &ExecRequest, workspace: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::with_capacity(request.args.len() + 32);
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
    args.push(workspace.as_os_str().to_os_string());
    args.push(workspace.as_os_str().to_os_string());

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
    // The sandbox's user namespace maps the caller's uid but not the host's root, so
    // every root-owned file appears as the overflow uid (`nobody`). `ssh` reads the
    // files in `/etc/ssh/ssh_config.d` with a strict owner check and refuses the
    // whole command with "Bad owner or permissions" instead of ignoring the file.
    // Masking the fragment directory keeps `ssh` (and `git` over ssh) usable; the
    // main config is read without that check, and `~/.ssh` is owned by the caller.
    if Path::new(SSH_CONFIG_FRAGMENTS).is_dir() {
        args.push("--tmpfs".into());
        args.push(SSH_CONFIG_FRAGMENTS.into());
    }
    args
}

/// Append the filter descriptor, the working directory and the command itself.
fn finish_args(args: &mut Vec<OsString>, request: &ExecRequest, workspace: &Path) {
    // The syscall filter travels as a descriptor: bwrap applies it to the child, and
    // it must not reach bwrap itself, which needs `mount` and the namespace syscalls.
    args.push("--seccomp".into());
    args.push("3".into());
    args.push("--chdir".into());
    args.push(workspace.as_os_str().to_os_string());
    args.push("--".into());
    args.push(request.program.as_str().into());
    args.extend(request.args.iter().map(OsString::from));
}

/// Wrap the bubblewrap invocation in the relay helper that builds the namespace.
fn helper_args(
    relay: &crate::EgressRelay,
    bwrap: PathBuf,
    bwrap_args: Vec<OsString>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::with_capacity(bwrap_args.len() + 5);
    args.push(crate::RELAY_HELPER_ARG.into());
    args.push("--socket".into());
    args.push(relay.proxy_socket.as_os_str().to_os_string());
    args.push("--".into());
    args.push(bwrap.into_os_string());
    args.extend(bwrap_args);
    args
}

/// The path `/etc/resolv.conf` really refers to, so binding over it works on hosts
/// where it is a systemd-resolved symlink.
fn resolver_target() -> Result<PathBuf, ExecError> {
    let path = Path::new("/etc/resolv.conf");
    let resolved = path.canonicalize().map_err(|error| {
        ExecError::SandboxSetup(format!(
            "egress mode needs a readable {} so the command can resolve names: {error}",
            path.display()
        ))
    })?;
    if !resolved.is_file() {
        return Err(ExecError::SandboxSetup(format!(
            "{} resolves to {}, which is not a file",
            path.display(),
            resolved.display()
        )));
    }
    Ok(resolved)
}

/// Write the resolver file to an unlinked temp file and hand back the handle.
fn write_resolver() -> Result<std::fs::File, ExecError> {
    write_temp_file("resolv", RESOLVER.as_bytes())
}

/// Write the seccomp program to an unlinked file and hand back the open handle.
///
/// bwrap reads the program from a descriptor and gives no other way in, and an
/// unlinked file means nothing is left behind if the daemon is killed.
fn write_filter() -> Result<std::fs::File, ExecError> {
    let program = crate::seccomp::program().map_err(ExecError::SandboxSetup)?;
    write_temp_file("seccomp", &crate::seccomp::program_bytes(&program))
}

fn write_temp_file(kind: &str, bytes: &[u8]) -> Result<std::fs::File, ExecError> {
    use std::io::{Seek, SeekFrom, Write};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("feilian-{kind}-{}-{unique}", std::process::id()));

    // Read as well as write: bwrap reads the contents back through this descriptor,
    // and the file is unlinked before use so nothing is left behind if we die.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(bytes)?;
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

    fn request(egress: Option<EgressProxy>) -> ExecRequest {
        ExecRequest {
            program: "/bin/echo".to_owned(),
            args: vec!["hi".to_owned()],
            cwd: std::env::temp_dir(),
            env: Default::default(),
            timeout: std::time::Duration::from_secs(30),
            network: false,
            egress,
        }
    }

    fn strings(args: &[OsString]) -> String {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn arguments_mount_the_workspace_read_write_and_drop_network() {
        // Skip when bwrap is not installed: the point is the argument shape, and
        // an absent backend is covered by the fail-closed path.
        let Ok(command) = wrap(&request(None)) else {
            return;
        };
        let joined = strings(&command.args);

        assert!(joined.contains("--ro-bind / /"));
        assert!(joined.contains("--unshare-net"));
        assert!(joined.contains("--die-with-parent"));
        assert!(joined.ends_with("-- /bin/echo hi"));
        if Path::new(SSH_CONFIG_FRAGMENTS).is_dir() {
            assert!(
                joined.contains(&format!("--tmpfs {SSH_CONFIG_FRAGMENTS}")),
                "fragmented ssh config must be masked: {joined}"
            );
        }
    }

    /// Egress mode routes through the helper and must not also unshare the network:
    /// the helper already built a namespace, and a second one would have no route.
    #[test]
    fn egress_mode_wraps_bwrap_in_the_relay_helper() {
        let relay = crate::EgressRelay {
            proxy_socket: PathBuf::from("/home/user/.feilian/egress.sock"),
            helper: PathBuf::from("/usr/local/bin/feilian"),
        };
        let Ok(command) = wrap(&request(Some(EgressProxy::Transparent(relay)))) else {
            return;
        };
        let joined = strings(&command.args);

        assert_eq!(command.program, PathBuf::from("/usr/local/bin/feilian"));
        assert!(joined.starts_with(&format!("{} --socket", crate::RELAY_HELPER_ARG)));
        assert!(joined.contains("--ro-bind-data 4"));
        assert!(!joined.contains("--unshare-net"));
        assert!(joined.contains("--seccomp 3"));
    }
}
