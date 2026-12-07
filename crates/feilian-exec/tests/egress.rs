//! End-to-end proof that the Linux sandbox reaches only what the proxy allows.
//!
//! One command goes out through the real sandbox — bwrap, a private network
//! namespace, the TUN relay, the SOCKS5 proxy — and is expected to succeed for an
//! allowlisted host. The same command against a host that is not on the list must
//! fail, and fail for the right reason: the proxy answers, not the network.
//!
//! Ignored by default. It needs bwrap, unprivileged user namespaces, `/dev/net/tun`,
//! outbound internet, and a built daemon binary to re-execute as the relay helper.
//! On a Linux host:
//!
//! ```text
//! cargo build -p feilian-cli
//! FEILIAN_NETSTACK_HELPER=$PWD/target/debug/feilian \
//!     cargo test -p feilian-exec --test egress -- --ignored --nocapture
//! ```
#![cfg(target_os = "linux")]
// The relay helper is a child process by design; this file is the one test that
// spawns one.
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use feilian_exec::{EgressProxy, EgressRelay, ExecOutput, ExecRequest, run_sandboxed};
use feilian_network::{EgressPolicy, Proxy};

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "feilian-egress-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)
            .unwrap_or_else(|error| panic!("create scratch dir: {error}"));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn helper() -> PathBuf {
    let path = std::env::var_os("FEILIAN_NETSTACK_HELPER").unwrap_or_else(|| {
        panic!(
            "set FEILIAN_NETSTACK_HELPER to a built feilian binary; it is re-executed as the \
             relay helper (cargo build -p feilian-cli)"
        )
    });
    let path = PathBuf::from(path);
    assert!(path.is_file(), "{} is not a file", path.display());
    path
}

fn request(
    scratch: &Scratch,
    relay: &EgressRelay,
    program: &str,
    args: Vec<String>,
) -> ExecRequest {
    ExecRequest {
        program: program.to_owned(),
        args,
        cwd: scratch.path().to_path_buf(),
        env: Default::default(),
        timeout: Duration::from_secs(60),
        // Egress mode overrides this either way; stated explicitly because a raw
        // network would make the test prove nothing.
        network: false,
        egress: Some(EgressProxy::Transparent(relay.clone())),
    }
}

async fn run(
    scratch: &Scratch,
    relay: &EgressRelay,
    program: &str,
    args: Vec<String>,
) -> ExecOutput {
    run_sandboxed(request(scratch, relay, program, args))
        .await
        .unwrap_or_else(|error| panic!("sandbox refused to start on this host: {error}"))
}

async fn curl(scratch: &Scratch, relay: &EgressRelay, url: &str) -> ExecOutput {
    run(
        scratch,
        relay,
        "curl",
        ["-sS", "-o", "/dev/null", "-w", "%{http_code}", url]
            .map(str::to_owned)
            .to_vec(),
    )
    .await
}

/// `ssh` is the point of transparent TCP: it has no proxy support at all.
fn ssh(scratch: &Scratch, relay: &EgressRelay, host: &str) -> ExecRequest {
    request(
        scratch,
        relay,
        "ssh",
        [
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "PreferredAuthentications=none",
            "-T",
            host,
        ]
        .map(str::to_owned)
        .to_vec(),
    )
}

#[tokio::test]
#[ignore = "needs rootless namespaces, /dev/net/tun, outbound network, curl and FEILIAN_NETSTACK_HELPER"]
async fn an_allowlisted_host_is_reachable_and_another_host_is_not() {
    let scratch = Scratch::new("allow-deny");
    let socket = scratch.path().join("egress.sock");
    let policy = EgressPolicy::new(vec!["example.com".to_owned()], Vec::new());
    let (proxy_socket, _server) = Proxy::new(policy)
        .serve_socks5_unix(&socket)
        .await
        .unwrap_or_else(|error| panic!("bind the SOCKS5 proxy: {error}"));
    let relay = EgressRelay {
        proxy_socket,
        helper: helper(),
    };

    // Allowlisted: the name resolves through the sandbox resolver, the relay dials the
    // proxy by name, and the proxy reaches the host.
    let allowed = curl(&scratch, &relay, "http://example.com/").await;
    assert_eq!(
        allowed.status,
        0,
        "allowlisted host failed\nstdout: {}\nstderr: {}",
        allowed.stdout_lossy(),
        String::from_utf8_lossy(&allowed.stderr)
    );
    assert!(
        !allowed.stdout_lossy().trim().is_empty(),
        "curl reported no status code"
    );

    // Denied: DNS still answers (the responder does not know the policy), so curl
    // gets as far as connecting. The relay's SOCKS request is refused, the stack
    // aborts the flow, and curl must fail rather than hang.
    let denied = curl(&scratch, &relay, "http://example.org/").await;
    assert_ne!(
        denied.status,
        0,
        "a host outside the allowlist was reachable\nstdout: {}\nstderr: {}",
        denied.stdout_lossy(),
        String::from_utf8_lossy(&denied.stderr)
    );
}

/// The control for the test above: run the same command with no proxy at all. Without
/// this, a broken `curl`, a missing DNS server, or a typo in the URL would look
/// exactly like enforcement.
#[tokio::test]
#[ignore = "needs outbound network and curl; control for the egress test"]
#[allow(clippy::disallowed_methods)]
async fn the_same_command_succeeds_without_the_sandbox() {
    let scratch = Scratch::new("control");
    let status = std::process::Command::new("curl")
        .args(["-sS", "-o", "/dev/null", "http://example.com/"])
        .current_dir(scratch.path())
        .status()
        .expect("run unsandboxed control");
    assert!(
        status.success(),
        "the unsandboxed control failed on its own"
    );
}

/// The same enforcement for a tool that has no proxy support: `ssh` reaches the
/// allowlisted host (the server's key exchange happens, then authentication is
/// refused because the test offers no credentials), and never reaches the other one.
#[tokio::test]
#[ignore = "needs rootless namespaces, /dev/net/tun, outbound ssh, and FEILIAN_NETSTACK_HELPER"]
async fn ssh_reaches_an_allowlisted_host_and_not_another() {
    let scratch = Scratch::new("ssh");
    let socket = scratch.path().join("egress.sock");
    let policy = EgressPolicy::new(vec!["github.com".to_owned()], Vec::new());
    let (proxy_socket, _server) = Proxy::new(policy)
        .serve_socks5_unix(&socket)
        .await
        .unwrap_or_else(|error| panic!("bind the SOCKS5 proxy: {error}"));
    let relay = EgressRelay {
        proxy_socket,
        helper: helper(),
    };

    let allowed = run_sandboxed(ssh(&scratch, &relay, "github.com"))
        .await
        .unwrap_or_else(|error| panic!("sandbox refused to start on this host: {error}"));
    let stderr = String::from_utf8_lossy(&allowed.stderr);
    assert!(
        stderr.contains("Permission denied")
            || stderr.contains("successfully authenticated")
            || stderr.contains("Hi "),
        "ssh did not reach the server's key exchange\nstatus: {}\nstderr: {stderr}",
        allowed.status
    );

    let denied = run_sandboxed(ssh(&scratch, &relay, "example.org"))
        .await
        .unwrap_or_else(|error| panic!("sandbox refused to start on this host: {error}"));
    let stderr = String::from_utf8_lossy(&denied.stderr);
    assert_ne!(
        denied.status, 0,
        "ssh exited successfully through a denied host"
    );
    assert!(
        !stderr.contains("Permission denied"),
        "ssh reached a host outside the allowlist\nstderr: {stderr}"
    );
}
