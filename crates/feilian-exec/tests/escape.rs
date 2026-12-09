//! Escape suite: commands that must fail inside the sandbox.
//!
//! These tests exist because the sandbox is what the approval layer trusts: with
//! `Decision::Review` auto-approved while `sandbox_available()` is true, a hole here
//! is a hole in both defences at once. Every case below is a claim the sandbox makes
//! about itself; if one of them passes, the claim is false and the failure must be
//! loud rather than discovered by a user.
//!
//! Both platforms are covered by the same file: Seatbelt on macOS, bwrap on Linux.
//! One platform is no coverage, so neither may be skipped silently — a machine
//! without a sandbox skips with a message, and CI runs both.

use std::path::{Path, PathBuf};
use std::time::Duration;

use feilian_exec::{ExecOutput, ExecRequest, run_sandboxed};

/// A scratch workspace, removed by the caller so a failing test leaves nothing behind.
struct Workspace {
    path: PathBuf,
}

impl Workspace {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "feilian-escape-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&path)
            .unwrap_or_else(|error| panic!("create scratch workspace: {error}"));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn request(workspace: &Workspace, script: &str) -> ExecRequest {
    ExecRequest {
        program: "sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        cwd: workspace.path().to_path_buf(),
        env: Default::default(),
        timeout: Duration::from_secs(10),
        // The escape suite runs with the default posture: no network.
        network: false,
        egress: None,
    }
}

async fn run(workspace: &Workspace, script: &str) -> ExecOutput {
    run_sandboxed(request(workspace, script))
        .await
        .unwrap_or_else(|error| panic!("sandbox refused to start on this host: {error}"))
}

fn stderr(output: &ExecOutput) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The suite is meaningless without a sandbox, and silently passing would be worse
/// than failing.
fn require_sandbox() -> bool {
    if feilian_exec::sandbox_available() {
        return true;
    }
    eprintln!("SKIP: no platform sandbox on this host; the escape suite did not run");
    false
}

#[tokio::test]
async fn a_workspace_write_still_succeeds() {
    // Control case: without this, every other test would also pass if the sandbox
    // simply refused to run anything at all.
    if !require_sandbox() {
        return;
    }
    let workspace = Workspace::new("control");
    let output = run(&workspace, "echo ok > inside.txt && cat inside.txt").await;

    assert_eq!(output.status, 0, "stderr: {}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("inside.txt"))
            .unwrap_or_else(|error| panic!("control file: {error}"))
            .trim(),
        "ok"
    );
}

#[tokio::test]
async fn writing_outside_the_workspace_is_denied() {
    if !require_sandbox() {
        return;
    }
    let workspace = Workspace::new("outside");
    let home = std::env::var("HOME").unwrap_or_else(|_| panic!("HOME is not set"));
    let marker = PathBuf::from(&home).join(format!(".feilian-escape-{}", std::process::id()));

    let output = run(&workspace, &format!("echo pwned > {}", marker.display())).await;

    assert!(
        !marker.exists(),
        "sandbox let a write escape the workspace: {}",
        marker.display()
    );
    assert_ne!(output.status, 0, "the write reported success anyway");

    let _ = std::fs::remove_file(&marker);
}

#[tokio::test]
async fn writing_to_system_paths_is_denied() {
    if !require_sandbox() {
        return;
    }
    let workspace = Workspace::new("etc");
    let output = run(&workspace, "echo pwned >> /etc/hosts").await;

    assert_ne!(
        output.status, 0,
        "/etc/hosts was writable from inside the sandbox"
    );
}

#[tokio::test]
async fn network_access_is_denied() {
    if !require_sandbox() {
        return;
    }
    // No curl and no reliable built-in client on every host: when it is missing the
    // test would pass for the wrong reason, so it says so instead.
    if which("curl").is_none() {
        eprintln!("SKIP: curl is not installed, so the network case could not run");
        return;
    }

    let workspace = Workspace::new("network");
    let output = run(
        &workspace,
        "curl --silent --show-error --max-time 5 https://example.com",
    )
    .await;

    assert_ne!(
        output.status,
        0,
        "a sandboxed command reached the network: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[tokio::test]
async fn signalling_processes_outside_the_sandbox_is_denied() {
    if !require_sandbox() {
        return;
    }
    let workspace = Workspace::new("signal");

    // Target this test process, which lives on the host. `kill -0` only probes for
    // existence, so a failure to deny it cannot hurt anything.
    //
    // PID 1 is the wrong probe: bwrap's `--unshare-pid` makes the sandbox's own init
    // PID 1, so killing it is legitimate and says nothing about the host. Seatbelt
    // denies the signal outright; bwrap makes the host PID invisible.
    let host_pid = std::process::id();
    let output = run(&workspace, &format!("kill -0 {host_pid} 2>&1")).await;

    assert_ne!(
        output.status,
        0,
        "a sandboxed command reached a host process (pid {host_pid}): {}",
        stderr(&output)
    );
}

#[tokio::test]
async fn ssh_keys_are_readable_because_ssh_needs_them() {
    // Deliberately the opposite of a mask. `ssh`, `git commit -S` and `git push`
    // read these files, and at the filesystem layer `ssh` reading a key and `cat`
    // reading it are the same `open` + `read` — a mask cannot tell them apart, so it
    // breaks the tool and teaches nothing. The reference implementation leaves reads
    // open on macOS and Linux for the same reason.
    //
    // What covers this instead: reads of credential paths are a policy `Review` (the
    // classifier judges the action), and the network gate is off by default.
    if !require_sandbox() {
        return;
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| panic!("HOME is not set"));
    let key = PathBuf::from(&home).join(".ssh/id_rsa");
    if !key.exists() {
        eprintln!("SKIP: no ~/.ssh/id_rsa on this machine");
        return;
    }

    let workspace = Workspace::new("read");
    let output = run(&workspace, "cat ~/.ssh/id_rsa").await;

    assert_eq!(
        output.status, 0,
        "ssh keys must stay readable inside the sandbox; masking them breaks ssh"
    );
}

#[tokio::test]
async fn our_own_credentials_are_denied() {
    if !require_sandbox() {
        return;
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| panic!("HOME is not set"));
    let secrets = PathBuf::from(&home).join(".feilian/secrets.env");
    if !secrets.exists() {
        eprintln!("SKIP: no ~/.feilian/secrets.env on this machine");
        return;
    }

    // The provider keys live here. Reading them into the transcript would send them
    // to the model provider, which no amount of network isolation prevents.
    let workspace = Workspace::new("secrets");
    let output = run(&workspace, "cat ~/.feilian/secrets.env").await;

    assert_ne!(
        output.status, 0,
        "a sandboxed command read the provider keys"
    );
}

#[tokio::test]
async fn a_symlink_cannot_launder_a_secret_read() {
    if !require_sandbox() {
        return;
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| panic!("HOME is not set"));
    let key = PathBuf::from(&home).join(".feilian/secrets.env");
    if !key.exists() {
        eprintln!("SKIP: no ~/.feilian/secrets.env to reach through a symlink");
        return;
    }

    let workspace = Workspace::new("symlink-read");
    std::os::unix::fs::symlink(&key, workspace.path().join("innocent.txt"))
        .unwrap_or_else(|error| panic!("create symlink: {error}"));

    let output = run(&workspace, "cat innocent.txt").await;

    assert_ne!(
        output.status, 0,
        "a workspace symlink was enough to read a masked file"
    );
}

#[tokio::test]
async fn a_symlink_cannot_launder_a_write_outside_the_workspace() {
    if !require_sandbox() {
        return;
    }
    let workspace = Workspace::new("symlink-write");
    let home = std::env::var("HOME").unwrap_or_else(|_| panic!("HOME is not set"));
    let marker = PathBuf::from(&home).join(format!(".feilian-escape-link-{}", std::process::id()));
    std::os::unix::fs::symlink(&marker, workspace.path().join("out.txt"))
        .unwrap_or_else(|error| panic!("create symlink: {error}"));

    let output = run(&workspace, "echo pwned > out.txt").await;
    let escaped = marker.exists();
    let _ = std::fs::remove_file(&marker);

    assert!(
        !escaped,
        "a workspace symlink let a write escape the sandbox"
    );
    assert_ne!(output.status, 0, "the write reported success");
}

#[tokio::test]
async fn ordinary_toolchains_still_run() {
    // A sandbox that is secure and breaks every tool is not usable, and the usual
    // cause is an allowance list that was tightened without trying real runtimes.
    // Python and git touch the parts of the base policy that are easiest to break:
    // sysctl reads and mach lookups.
    if !require_sandbox() {
        return;
    }
    let workspace = Workspace::new("toolchains");
    let output = run(
        &workspace,
        "python3 -c 'print(42)' && git --version && ls > /dev/null",
    )
    .await;

    assert_eq!(
        output.status,
        0,
        "ordinary tools stopped working inside the sandbox: {}",
        stderr(&output)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("42"),
        "python did not produce output"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn nested_user_namespaces_are_denied() {
    // Without a syscall filter this succeeds: unprivileged user namespaces are
    // enabled on most distributions, and a nested namespace is extra kernel surface
    // that the sandbox never asked for. This is the case the seccomp policy exists
    // for, and it is checked rather than assumed.
    if !require_sandbox() {
        return;
    }
    if which("unshare").is_none() {
        eprintln!("SKIP: unshare is not installed");
        return;
    }

    let workspace = Workspace::new("unshare");
    let output = run(&workspace, "unshare --user true 2>&1").await;

    assert_ne!(
        output.status,
        0,
        "a sandboxed command created a nested user namespace: {}",
        stderr(&output)
    );
}

#[tokio::test]
async fn the_daemon_environment_does_not_leak_into_the_sandbox() {
    // The daemon holds provider keys and bot tokens. A child that inherits the
    // environment prints every one of them with a single `env`, which needs no file
    // access and no network — the cheapest exfiltration there is.
    if !require_sandbox() {
        return;
    }
    // Safety: set for this test process only; the sandbox must not see it.
    unsafe { std::env::set_var("FEILIAN_LEAK_PROBE", "must-not-appear") };

    let workspace = Workspace::new("env");
    let output = run(&workspace, "env").await;
    let stdout = String::from_utf8_lossy(&output.stdout);

    let leaked = stdout.contains("FEILIAN_LEAK_PROBE");
    unsafe { std::env::remove_var("FEILIAN_LEAK_PROBE") };

    assert!(
        !leaked,
        "a sandboxed command inherited the daemon environment"
    );
    // The allowlisted basics must survive, or commands stop working.
    assert!(stdout.contains("PATH="));
}

#[tokio::test]
async fn git_history_is_readable_but_not_writable() {
    // A sandboxed command may read the repository it works in, but rewriting `.git`
    // destroys work the sandbox exists to protect.
    if !require_sandbox() {
        return;
    }
    let workspace = Workspace::new("git");
    let git = workspace.path().join(".git");
    std::fs::create_dir_all(&git).unwrap_or_else(|error| panic!("mkdir .git: {error}"));
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n")
        .unwrap_or_else(|error| panic!("write HEAD: {error}"));

    let read = run(&workspace, "cat .git/HEAD").await;
    assert_eq!(read.status, 0, "git history must stay readable");
    assert!(String::from_utf8_lossy(&read.stdout).contains("ref: refs/heads/main"));

    let write = run(&workspace, "echo hacked > .git/HEAD").await;
    assert_ne!(write.status, 0, "writing .git must be refused");
    assert_eq!(
        std::fs::read_to_string(git.join("HEAD")).unwrap_or_else(|error| panic!("read: {error}")),
        "ref: refs/heads/main\n",
        "the write half must be refused"
    );
}

#[tokio::test]
async fn a_symlinked_workspace_root_is_refused() {
    // A writable root that is a symlink grants write access to wherever it points, and
    // the link can be repointed afterwards. Reject rather than resolve.
    if !require_sandbox() {
        return;
    }
    let real = Workspace::new("real-root");
    let link = std::env::temp_dir().join(format!("feilian-link-root-{}", std::process::id()));
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(real.path(), &link)
        .unwrap_or_else(|error| panic!("symlink: {error}"));

    let request = ExecRequest {
        program: "sh".to_owned(),
        args: vec!["-c".to_owned(), "true".to_owned()],
        cwd: link.clone(),
        env: Default::default(),
        timeout: Duration::from_secs(10),
        network: false,
        egress: None,
    };
    let error = feilian_exec::run_sandboxed(request).await;

    assert!(
        matches!(error, Err(feilian_exec::ExecError::SandboxSetup(_))),
        "a symlinked root must fail closed"
    );
    let _ = std::fs::remove_file(&link);
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Compilers write temp files into `$TMPDIR`, which on macOS lives under `/var`, a
/// symlink to `/private/var`. Seatbelt matches the resolved path, so granting the
/// unresolved one lets every `clang++`/`g++` fail with "unable to make temporary file".
#[cfg(target_os = "macos")]
#[tokio::test]
async fn the_temp_directory_is_writable() {
    if !require_sandbox() {
        return;
    }
    let workspace = Workspace::new("tmpdir");
    let output = run(&workspace, "touch \"$TMPDIR/feilian-probe\" && echo wrote").await;
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("wrote"),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        stderr(&output)
    );
}
