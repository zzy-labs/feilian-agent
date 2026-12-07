//! The egress relay helper: build the namespace, start the relay, run bubblewrap.
//!
//! This is a re-execution of the daemon binary, chosen by
//! [`crate::RELAY_HELPER_ARG`]. It must run before any runtime, thread or logging is
//! started: the network namespace is process-wide, so a later unshare would drag the
//! daemon's other threads into it.
//!
//! It runs *outside* bubblewrap, as bubblewrap's parent, because the namespace has to
//! exist before bubblewrap would otherwise create one. The command inherits it, gets
//! a TUN as its only route, and never sees this process or the proxy socket.
//!
//! The supervisor shape is adapted from `codex-rs/linux-sandbox/src/linux_run_main.rs`
//! and `tcp_net_setup.rs` (Apache-2.0, https://github.com/openai/codex): fork the
//! workload only after the relay can serve it, and let the relay's exit take the
//! workload with it.

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;

use crate::RELAY_HELPER_ARG;

/// Entry point. Exits with the sandboxed command's status.
pub(crate) fn main() -> ! {
    let code = match run() {
        Ok(code) => code,
        Err(error) => {
            // The caller captures stderr, so this is how a broken relay explains
            // itself instead of looking like a hung command.
            eprintln!("feilian egress relay failed: {error}");
            1
        }
    };
    std::process::exit(code)
}

fn run() -> Result<i32, Box<dyn Error>> {
    let Invocation {
        proxy_socket,
        program,
        args,
    } = parse(std::env::args_os().skip(1))?;

    let namespace = feilian_netstack::namespace::create()?;
    feilian_netstack::relay::Relay::prepare(namespace, &proxy_socket).start()?;

    // Everything after this point runs in the private namespace. bubblewrap needs no
    // namespace flags of its own: it inherits this one and adds the filesystem view.
    let status = std::process::Command::new(&program).args(&args).status()?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}

struct Invocation {
    proxy_socket: PathBuf,
    program: OsString,
    args: Vec<OsString>,
}

/// `--socket PATH -- PROGRAM [ARGS...]`, exactly as [`crate::linux`] emits it.
fn parse(mut args: impl Iterator<Item = OsString>) -> io::Result<Invocation> {
    let malformed = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "relay helper expects `--socket PATH -- PROGRAM [ARGS...]`",
        )
    };
    if args.next().as_deref() != Some(OsStr::new(RELAY_HELPER_ARG)) {
        return Err(malformed());
    }
    if args.next().as_deref() != Some(OsStr::new("--socket")) {
        return Err(malformed());
    }
    let proxy_socket = PathBuf::from(args.next().ok_or_else(malformed)?);
    if proxy_socket.as_os_str().is_empty() {
        return Err(malformed());
    }
    if args.next().as_deref() != Some(OsStr::new("--")) {
        return Err(malformed());
    }
    let program = args.next().ok_or_else(malformed)?;
    Ok(Invocation {
        proxy_socket,
        program,
        args: args.collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = OsString> {
        list.iter().map(OsString::from)
    }

    #[test]
    fn the_invocation_is_parsed_exactly() {
        let parsed = parse(args(&[
            RELAY_HELPER_ARG,
            "--socket",
            "/run/egress.sock",
            "--",
            "/usr/bin/bwrap",
            "--ro-bind",
            "/",
            "/",
        ]))
        .expect("valid invocation");
        assert_eq!(parsed.proxy_socket, PathBuf::from("/run/egress.sock"));
        assert_eq!(parsed.program, OsString::from("/usr/bin/bwrap"));
        assert_eq!(
            parsed.args,
            vec![
                OsString::from("--ro-bind"),
                OsString::from("/"),
                OsString::from("/")
            ]
        );
    }

    #[test]
    fn a_malformed_invocation_is_refused() {
        for broken in [
            vec!["--wrong"],
            vec![RELAY_HELPER_ARG, "--socket"],
            vec![RELAY_HELPER_ARG, "--socket", "", "--", "prog"],
            vec![RELAY_HELPER_ARG, "--socket", "/run.sock", "--"],
            vec![RELAY_HELPER_ARG, "--socket", "/run.sock"],
        ] {
            assert!(parse(args(&broken)).is_err(), "{broken:?}");
        }
    }
}
