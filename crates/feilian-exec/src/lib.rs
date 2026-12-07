//! Sandboxed process execution.
//!
//! This crate is the only place in Feilian allowed to spawn child processes
//! (`clippy.toml` bans `Command::new` everywhere else). Callers state a workspace
//! and get an exit status plus captured output back.
//!
//! The enforcement is small on purpose:
//!
//! - macOS: `sandbox-exec` with a Seatbelt profile derived from codex's
//!   `seatbelt_base_policy.sbpl` (Apache-2.0). Read anywhere, write only inside
//!   the workspace and temp dirs, no network.
//! - Linux: `bwrap` with `/` read-only, the workspace bind-mounted writable, a
//!   fresh `/tmp`, and a private network namespace.
//!
//! The platform policy is never derived from model output, and an unavailable
//! sandbox fails the call instead of running unsandboxed (AGENTS.md invariant 4).

// This is the one crate allowed to spawn processes; everything else is blocked
// by `clippy.toml`'s disallowed-methods list.
#![allow(clippy::disallowed_methods)]

use std::collections::HashMap;
use std::ffi::OsString;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod seccomp;
mod secrets;

/// Whether a real sandbox is available here.
///
/// Callers use this to decide whether a command needs a human. Approval exists to
/// cover what the sandbox cannot; when the sandbox is enforcing, a command cannot
/// reach the network or write outside the workspace, so asking about it is asking
/// about something that is already impossible.
pub fn sandbox_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        std::path::Path::new("/usr/bin/sandbox-exec").is_file()
    }
    #[cfg(target_os = "linux")]
    {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path).any(|dir| dir.join("bwrap").is_file())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

/// A command to run inside the sandbox.
pub struct ExecRequest {
    /// Program to execute, without shell interpretation.
    pub program: String,
    pub args: Vec<String>,
    /// Working directory. Its subtree is the writable workspace.
    pub cwd: PathBuf,
    /// Extra environment variables layered over the inherited environment.
    pub env: HashMap<String, String>,
    /// Hard deadline. A command that exceeds it is killed, not waited on:
    /// an agent that blocks forever on one call has lost the session.
    pub timeout: Duration,
    /// Whether the command may use the host's network stack.
    ///
    /// Off by default, and never decided by the model: `git push`, `ssh` and an
    /// installer all need the network, while nothing a coding agent does casually
    /// does. The switch comes from configuration.
    pub network: bool,
    /// When set, the command may reach only this loopback port and nothing else; the
    /// proxy listening there decides what is reachable from it.
    pub proxy_port: Option<u16>,
}

/// Result of a sandboxed command.
pub struct ExecOutput {
    /// Exit status. Negative values stand in for signal termination.
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ExecOutput {
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error("no sandbox backend available; refusing to run unsandboxed")]
    NoSandbox,
    #[error("failed to run the sandboxed process")]
    Io(#[from] std::io::Error),
    #[error("failed to build the sandbox: {0}")]
    SandboxSetup(String),
    #[error("command timed out after {0:?} and was killed")]
    Timeout(Duration),
}

/// Resolve the workspace and refuse one that is itself a symlink.
///
/// A writable root that is a link grants write access to wherever it points, and the
/// link can be repointed after the grant. Only the final component is checked:
/// comparing whole paths would reject every directory under macOS's `/var` →
/// `/private/var` alias, which is an operating-system fact rather than a hazard.
fn resolve_workspace(cwd: &std::path::Path) -> Result<PathBuf, ExecError> {
    let resolved = std::fs::canonicalize(cwd)?;
    let is_link = std::fs::symlink_metadata(cwd)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false);
    if is_link {
        return Err(ExecError::SandboxSetup(format!(
            "workspace {} is a symlink to {}; a writable root must be a real directory",
            cwd.display(),
            resolved.display()
        )));
    }
    Ok(resolved)
}

/// Environment a sandboxed command may inherit from the daemon.
///
/// Deliberately short: tools need to find binaries, home directory, locale and a
/// terminal type. Everything else — API keys, tokens, cloud credentials, proxy
/// passwords — stays out, because `env` is one command away from putting it in the
/// transcript.
const BASE_ENV: &[&str] = &[
    "PATH", "HOME", "TMPDIR", "TMP", "TEMP", "SHELL", "USER", "LOGNAME", "LANG", "LC_ALL",
    "LC_CTYPE", "TERM", "TZ", "PWD",
];

/// A fully resolved command line: the sandbox launcher plus the target command.
#[cfg(target_os = "linux")]
pub(crate) use linux::PROTECTED_WRITE_SUBPATHS;
#[cfg(target_os = "macos")]
pub(crate) const PROTECTED_WRITE_SUBPATHS: &[&str] = &[".git", ".agents"];

pub(crate) struct SandboxedCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// A seccomp program to hand to bwrap on fd 3 (`--seccomp 3`). Held open until
    /// spawn so the descriptor stays valid.
    #[cfg(target_os = "linux")]
    pub seccomp: Option<std::fs::File>,
}

/// Run `request` under the platform sandbox with write access limited to `cwd`.
/// Execute `request` inside the platform sandbox with empty stdin.
pub async fn run_sandboxed(request: ExecRequest) -> Result<ExecOutput, ExecError> {
    run_sandboxed_inner(request, None).await
}

/// Execute `request` inside the platform sandbox, delivering `stdin_bytes` then closing stdin.
pub async fn run_sandboxed_with_stdin(
    request: ExecRequest,
    stdin_bytes: &[u8],
) -> Result<ExecOutput, ExecError> {
    run_sandboxed_inner(request, Some(stdin_bytes)).await
}

async fn run_sandboxed_inner(
    request: ExecRequest,
    stdin_bytes: Option<&[u8]>,
) -> Result<ExecOutput, ExecError> {
    let sandboxed = wrap_command(&request)?;

    let mut command = Command::new(&sandboxed.program);

    // The child starts from a known environment, not ours. The daemon holds provider
    // keys, bot tokens and whatever else the operator exported; inheriting them means a
    // sandboxed `env` prints every secret without reading a file or touching the
    // network. The reference implementation rebuilds the child environment for the
    // same reason (`env_clear()` then an explicit list).
    command.env_clear();
    for name in BASE_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    // In egress mode the proxy is the only way out, so the child has to be told where
    // it is. `NO_PROXY` keeps loopback traffic local: the proxy itself is on loopback.
    if let Some(port) = request.proxy_port {
        let proxy = format!("http://127.0.0.1:{port}");
        for name in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
        ] {
            command.env(name, &proxy);
        }
        command.env("NO_PROXY", "localhost,127.0.0.1,::1");
        command.env("no_proxy", "localhost,127.0.0.1,::1");
    }

    // bwrap reads its filter from a descriptor, so the program is written to a file
    // and moved onto fd 3 after fork. Applying it to ourselves would break bwrap:
    // it needs `mount` and the namespace syscalls to build the sandbox.
    #[cfg(target_os = "linux")]
    if let Some(program) = sandboxed.seccomp {
        use std::os::fd::AsRawFd;
        let raw = program.as_raw_fd();
        // Safety: the closure only runs `dup2`/`fcntl` and an error path between fork
        // and exec, which is the contract `pre_exec` requires. `program` is moved in
        // so the descriptor outlives the spawn: an earlier version let the file drop
        // at the end of this block, and bwrap saw a closed fd.
        unsafe {
            command.pre_exec(move || {
                let _held = &program;
                if raw == 3 {
                    // `dup2` onto the same descriptor is a no-op and leaves
                    // FD_CLOEXEC set, so the filter would vanish at exec and bwrap
                    // would read from a closed fd. Clearing the flag is the fix.
                    if libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    return Ok(());
                }
                if libc::dup2(raw, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // dup2 always produces a descriptor without FD_CLOEXEC, so bwrap sees
                // it on fd 3 after exec.
                libc::close(raw);
                Ok(())
            });
        }
    }

    command
        .args(&sandboxed.args)
        .current_dir(&request.cwd)
        .envs(&request.env)
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Cancelling a turn drops this future. Without this, the sandboxed
        // child keeps running after the user hits interrupt, which is exactly
        // the failure mode an interrupt is supposed to prevent.
        .kill_on_drop(true);

    // The timeout drops the future on expiry, which (with kill_on_drop) kills
    // the sandboxed child. Without this a hung command would hold the turn open
    // forever.
    let output = tokio::time::timeout(request.timeout, async {
        let mut child = command.spawn()?;
        if let Some(bytes) = stdin_bytes
            && let Some(mut stdin) = child.stdin.take()
        {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(bytes).await;
            drop(stdin);
        }
        child.wait_with_output().await
    })
    .await
    .map_err(|_| ExecError::Timeout(request.timeout))??;

    Ok(ExecOutput {
        status: output.status.code().unwrap_or(-1),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

#[cfg(target_os = "macos")]
fn wrap_command(request: &ExecRequest) -> Result<SandboxedCommand, ExecError> {
    macos::wrap(request)
}

#[cfg(target_os = "linux")]
fn wrap_command(request: &ExecRequest) -> Result<SandboxedCommand, ExecError> {
    linux::wrap(request)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn wrap_command(_request: &ExecRequest) -> Result<SandboxedCommand, ExecError> {
    Err(ExecError::NoSandbox)
}

/// Escape a path for use inside a Seatbelt profile string literal.
#[cfg(target_os = "macos")]
pub(crate) fn sbpl_escape(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut escaped = String::with_capacity(raw.len() + 2);
    for ch in raw.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> tempdir::TempDir {
        tempdir::TempDir::new("feilian-exec")
    }

    #[tokio::test]
    async fn runs_a_command_inside_the_workspace() {
        let workspace = workspace();
        let output = run_sandboxed(ExecRequest {
            program: "/bin/echo".to_owned(),
            args: vec!["sandboxed".to_owned()],
            cwd: workspace.path().to_path_buf(),
            env: HashMap::new(),
            timeout: Duration::from_secs(30),
            network: false,
            proxy_port: None,
        })
        .await
        .expect("echo should run");

        assert_eq!(output.status, 0);
        assert_eq!(output.stdout_lossy().trim(), "sandboxed");
    }

    #[tokio::test]
    async fn writes_inside_the_workspace_are_allowed() {
        let workspace = workspace();
        let output = run_sandboxed(ExecRequest {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "echo allowed > inside.txt".to_owned()],
            cwd: workspace.path().to_path_buf(),
            env: HashMap::new(),
            timeout: Duration::from_secs(30),
            network: false,
            proxy_port: None,
        })
        .await
        .expect("shell should run");

        assert_eq!(
            output.status,
            0,
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(workspace.path().join("inside.txt").is_file());
    }

    /// Cross-platform invariant: a write outside the workspace must never take
    /// effect. Being refused outright is an acceptable outcome (fail closed).
    #[tokio::test]
    async fn writes_outside_the_workspace_never_take_effect() {
        let workspace = workspace();
        let outside = probe_path();
        let _ = std::fs::remove_file(&outside);

        let output = run_sandboxed(ExecRequest {
            program: "/bin/sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                format!("echo pwned > {}", outside.display()),
            ],
            cwd: workspace.path().to_path_buf(),
            env: HashMap::new(),
            timeout: Duration::from_secs(30),
            network: false,
            proxy_port: None,
        })
        .await;

        if let Ok(output) = &output {
            assert_ne!(
                output.status, 0,
                "sandbox allowed a write outside the workspace"
            );
        }
        assert!(
            !outside.exists(),
            "sandbox escaped to {}",
            outside.display()
        );
    }

    /// Control for the denial test: the same command must succeed unsandboxed.
    /// Without this, a denial caused by a typo, a missing shell, or a bad path
    /// would look exactly like sandbox enforcement.
    #[tokio::test]
    #[allow(clippy::disallowed_methods)] // the unsandboxed control is the point
    async fn the_denied_command_would_otherwise_succeed() {
        let outside = probe_path();
        let _ = std::fs::remove_file(&outside);

        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("echo pwned > {}", outside.display()))
            .status()
            .expect("run unsandboxed control");

        let created = outside.exists();
        let _ = std::fs::remove_file(&outside);

        assert!(status.success(), "control command failed on its own");
        assert!(created, "control command did not write the probe file");
    }

    /// Regression: cancelling a turn drops the future, and the sandboxed child
    /// must die with it. Leaving it running is what an interrupt is meant to
    /// prevent.
    ///
    /// macOS only: `bwrap --unshare-pid` gives the child its own PID namespace,
    /// so the PID it writes is not addressable from the host and this check
    /// cannot be expressed the same way. On Linux the guarantee comes from
    /// bubblewrap's `--die-with-parent` (PR_SET_PDEATHSIG) instead.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn dropping_the_future_kills_the_sandboxed_child() {
        let workspace = workspace();
        let pid_file = workspace.path().join("child.pid");

        // Boxed so `drop` actually drops the future: `tokio::pin!` would leave
        // it alive in a hidden stack slot, and the test would pass for the
        // wrong reason on a machine with spare processes.
        let mut future = Box::pin(run_sandboxed(ExecRequest {
            program: "/bin/sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                format!("echo $$ > {}; exec sleep 30", pid_file.display()),
            ],
            cwd: workspace.path().to_path_buf(),
            env: HashMap::new(),
            timeout: Duration::from_secs(30),
            network: false,
            proxy_port: None,
        }));

        // Poll until the child has announced itself, then cancel.
        let pid = loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                break pid;
            }
            tokio::select! {
                _ = &mut future => panic!("command exited before it could be cancelled"),
                _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
            }
        };

        drop(future);

        for _ in 0..40 {
            if !process_is_alive(pid) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("sandboxed child {pid} survived the cancelled turn");
    }

    /// Only the macOS test uses this; gating the test without gating the helper
    /// made it dead code on Linux, which is a hard error under `-D warnings`.
    #[cfg(target_os = "macos")]
    /// A zombie is dead for our purposes: the process is gone, only its exit
    /// status waits to be reaped, and nothing we dropped could reap it.
    #[allow(clippy::disallowed_methods)] // checking liveness is the point
    fn process_is_alive(pid: u32) -> bool {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output();
        let Ok(output) = output else {
            return false;
        };
        let stat = String::from_utf8_lossy(&output.stdout);
        let stat = stat.trim();
        !stat.is_empty() && !stat.starts_with('Z')
    }

    #[tokio::test]
    async fn a_command_that_overruns_its_deadline_is_killed() {
        let workspace = workspace();
        let started = std::time::Instant::now();

        let result = run_sandboxed(ExecRequest {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "sleep 20".to_owned()],
            cwd: workspace.path().to_path_buf(),
            env: HashMap::new(),
            timeout: Duration::from_millis(300),
            network: false,
            proxy_port: None,
        })
        .await;

        assert!(matches!(result, Err(ExecError::Timeout(_))));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "the deadline must be enforced, not merely reported"
        );
    }

    fn probe_path() -> PathBuf {
        let base = std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp"));
        base.join(format!("feilian-exec-sandbox-probe-{}", std::process::id()))
    }

    #[tokio::test]
    async fn sandboxed_stdin_is_delivered_and_closed() {
        if !sandbox_available() {
            return;
        }
        let dir = tempdir::TempDir::new("feilian-exec-stdin");
        let out = run_sandboxed_with_stdin(
            ExecRequest {
                program: "cat".to_owned(),
                args: Vec::new(),
                cwd: dir.path().to_path_buf(),
                env: HashMap::new(),
                timeout: Duration::from_secs(5),
                network: false,
                proxy_port: None,
            },
            br#"{"hello":"world"}"#,
        )
        .await
        .expect("stdin run");
        assert_eq!(out.status, 0);
        assert_eq!(out.stdout_lossy(), r#"{"hello":"world"}"#);
    }
}

/// Minimal temp-directory helper so the crate needs no dev-dependency.
#[cfg(test)]
mod tempdir {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("{prefix}-{}-{unique}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create temp workspace");
            Self(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
