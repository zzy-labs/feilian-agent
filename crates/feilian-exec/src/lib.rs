//! Sandboxed process execution.
//!
//! This crate is the only place in Feilian allowed to spawn child processes
//! (`clippy.toml` bans `std::process::Command::new` everywhere else). It wraps
//! codex's sandboxing foundation so callers state a workspace and a policy, and
//! get an exit status plus captured output back.
//!
//! Policy selection is deliberately not configurable from the model: callers pass
//! a workspace root, and this layer always runs under the platform sandbox. If the
//! platform sandbox is unavailable we fail the call rather than run unsandboxed
//! (AGENTS.md invariant 4).

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use codex_protocol::config_types::WindowsSandboxLevel;
use codex_protocol::models::PermissionProfile;
use codex_sandboxing::{
    SandboxCommand, SandboxExecutables, SandboxManager, SandboxNetwork, SandboxSelection,
    SandboxTransformRequest, SandboxType, SandboxablePreference, SpawnOptions,
    get_platform_sandbox,
};
use codex_utils_path_uri::PathUri;
use codex_utils_pty::ChildFds;

/// A command to run inside the sandbox.
pub struct ExecRequest {
    /// Program to execute, without shell interpretation.
    pub program: String,
    pub args: Vec<String>,
    /// Working directory. Its subtree is the writable workspace.
    pub cwd: PathBuf,
    /// Extra environment variables layered over the inherited environment.
    pub env: HashMap<String, String>,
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
    #[error("no platform sandbox available; refusing to run unsandboxed")]
    NoSandbox,
    #[error("invalid workspace path {path}: {source}")]
    InvalidPath {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to prepare the sandbox")]
    Prepare(#[source] codex_sandboxing::SandboxTransformError),
    #[error("failed to spawn the sandboxed process")]
    Spawn(#[source] anyhow::Error),
}

/// Run `request` under the platform sandbox with write access limited to `cwd`.
pub async fn run_sandboxed(request: ExecRequest) -> Result<ExecOutput, ExecError> {
    if get_platform_sandbox(false).is_none() {
        return Err(ExecError::NoSandbox);
    }

    let cwd_uri = path_uri(&request.cwd)?;
    let workspace_roots = [cwd_uri.clone()];
    let permissions = PermissionProfile::workspace_write();

    let command = SandboxCommand {
        program: OsString::from(&request.program),
        args: request.args.clone(),
        cwd: cwd_uri.clone(),
        env: request.env,
        managed_network: None,
        additional_permissions: None,
    };

    let transform = SandboxTransformRequest {
        command,
        permissions: &permissions,
        workspace_roots: Some(&workspace_roots),
        selection: SandboxSelection::Platform {
            preference: SandboxablePreference::Require,
            windows_sandbox: SandboxType::None,
        },
        // Network is denied: the sandbox proxy is only wired up when a caller
        // explicitly needs it, and v1 has no such caller.
        network: SandboxNetwork::new(false, None, None),
        sandbox_policy_cwd: &cwd_uri,
        executables: SandboxExecutables::Launcher(None),
        use_legacy_landlock: false,
        windows_sandbox_level: WindowsSandboxLevel::Disabled,
    };

    let wrapped = SandboxManager::new()
        .transform(transform)
        .map_err(ExecError::Prepare)?;

    // Fail closed. On a platform where the backend resolved to `None` the
    // process would run unsandboxed, which is exactly the silent downgrade
    // AGENTS.md invariant 4 forbids.
    if matches!(wrapped.backend(), SandboxType::None) {
        return Err(ExecError::NoSandbox);
    }

    let spawned = wrapped
        .spawn(SpawnOptions {
            tty: false,
            stdin_open: false,
            inherited_fds: ChildFds::Inherited(&[]),
        })
        .await
        .map_err(ExecError::Spawn)?;

    let codex_utils_pty::SpawnedProcess {
        session: _session,
        stdout_rx,
        stderr_rx,
        exit_rx,
    } = spawned;

    let (stdout, stderr, status) = tokio::join!(drain(stdout_rx), drain(stderr_rx), async {
        exit_rx.await.unwrap_or(-1)
    },);

    Ok(ExecOutput {
        status,
        stdout,
        stderr,
    })
}

async fn drain(mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
    let mut buffer = Vec::new();
    while let Some(chunk) = rx.recv().await {
        buffer.extend_from_slice(&chunk);
    }
    buffer
}

fn path_uri(path: &Path) -> Result<PathUri, ExecError> {
    PathUri::from_host_native_path(path).map_err(|source| ExecError::InvalidPath {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> tempdir::TempDir {
        tempdir::TempDir::new("feilian-exec")
    }

    // Linux coverage arrives with the arg0 helper dispatch (architecture §7.3);
    // until then the Linux backend cannot run these positive paths at all.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn runs_a_command_inside_the_workspace() {
        let workspace = workspace();
        let output = run_sandboxed(ExecRequest {
            program: "/bin/echo".to_owned(),
            args: vec!["sandboxed".to_owned()],
            cwd: workspace.path().to_path_buf(),
            env: HashMap::new(),
        })
        .await
        .expect("echo should run");

        assert_eq!(output.status, 0);
        assert_eq!(output.stdout_lossy().trim(), "sandboxed");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn writes_inside_the_workspace_are_allowed() {
        let workspace = workspace();
        let output = run_sandboxed(ExecRequest {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "echo allowed > inside.txt".to_owned()],
            cwd: workspace.path().to_path_buf(),
            env: HashMap::new(),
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

    fn probe_path() -> PathBuf {
        let base = std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp"));
        base.join(format!("feilian-exec-sandbox-probe-{}", std::process::id()))
    }
}

/// Minimal temp-directory helper so the crate has no dev-dependency on `tempfile`.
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
