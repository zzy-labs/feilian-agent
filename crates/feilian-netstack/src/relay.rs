//! Namespace-side relay: receive the private descriptors, prove the stack works,
//! then dial the enforcing proxy for every flow the stack accepts.
//!
//! The relay runs in the trusted helper, outside bubblewrap but inside the command's
//! network namespace. It never sees the command's files and the command never sees
//! this process: the only thing between them is the TUN.
//!
//! Ported from `codex-rs/linux-sandbox/src/managed_tcp.rs` (Apache-2.0,
//! https://github.com/openai/codex). Two deliberate differences: the upstream is a
//! Unix socket rather than a host bridge, because the daemon's proxy is reachable
//! from the helper's mount namespace and does not need a socket to be passed across
//! the network namespace; and there is no approval-abort relay, because this proxy
//! decides immediately instead of asking a human mid-connection.

use std::io;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use feilian_network::socks5;

use crate::names::Names;
use crate::namespace::Namespace;
use crate::stack;

pub const TIMEOUT: Duration = Duration::from_secs(10);

/// The descriptors and destination the relay needs, prepared before the workload
/// exists so a setup failure cannot leave a half-networked command behind.
pub struct Relay {
    namespace: Namespace,
    proxy: PathBuf,
}

impl Relay {
    pub fn prepare(namespace: Namespace, proxy: &Path) -> Self {
        Self {
            namespace,
            proxy: proxy.to_path_buf(),
        }
    }

    /// Start the resolver and the stack, and prove a TCP connection traverses them.
    ///
    /// The probe connects to [`stack::PROBE`], an address no DNS answer ever uses and
    /// the proxy never dials. Passing it means the TUN, the stack and the loopback
    /// route all work; starting the workload before that would turn a setup bug into
    /// a customer-visible timeout.
    pub fn start(self) -> io::Result<()> {
        let names = Arc::new(Mutex::new(Names::default()));
        crate::dns::serve(
            Arc::clone(&names),
            self.namespace.dns_udp,
            self.namespace.dns_tcp,
        )?;
        let (started, readiness) = mpsc::sync_channel(1);
        let proxy = self.proxy.clone();
        thread::Builder::new().spawn(move || {
            // Relay exit must take the workload with it: a command with no network is
            // better than one that silently loses its route. The helper is bubblewrap's
            // parent, and bubblewrap dies with it.
            if let Ok(Err(error)) =
                std::panic::catch_unwind(|| stack::run(self.namespace.tun, &proxy, names, started))
            {
                eprintln!("transparent TCP stack exited: {error}");
            }
            std::process::exit(1);
        })?;

        let probe = TcpStream::connect_timeout(&stack::PROBE, TIMEOUT)?;
        let source = readiness
            .recv_timeout(TIMEOUT)
            .map_err(io::Error::other)??;
        if source != probe.local_addr()? {
            return Err(io::Error::other("unexpected readiness source"));
        }
        Ok(())
    }
}

/// Accept, retrying the errors that mean "temporarily out of descriptors".
pub fn accept_with_backoff(listener: &std::net::TcpListener) -> io::Result<TcpStream> {
    loop {
        let error = match listener.accept() {
            Ok((stream, _)) => return Ok(stream),
            Err(error) => error,
        };
        match error.raw_os_error() {
            Some(libc::EINTR | libc::ECONNABORTED) => continue,
            Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM) => {
                thread::sleep(Duration::from_millis(100))
            }
            _ => return Err(error),
        }
    }
}

/// Dial `target` through the proxy, naming it when the resolver can recover a name.
///
/// The name is what the policy matches, so a client that resolved a hostname through
/// the sandbox resolver is checked against the allow list; a client that used a bare
/// address is checked as an address, which is a much weaker grant.
pub(crate) fn connect(
    target: SocketAddr,
    proxy: &Path,
    names: &Mutex<Names>,
) -> io::Result<UnixStream> {
    let destination = match names
        .lock()
        .map_err(|_| io::Error::other("DNS name table is unavailable"))?
        .lookup(target.ip())?
    {
        Some(host) => socks5::Target::Domain(host),
        None => socks5::Target::Ip(target.ip()),
    };

    let mut upstream = UnixStream::connect(proxy)?;
    upstream.set_read_timeout(Some(TIMEOUT))?;
    upstream.set_write_timeout(Some(TIMEOUT))?;
    upstream.write_all(&socks5::greeting())?;
    let mut greeting = [0_u8; 2];
    upstream.read_exact(&mut greeting)?;
    if greeting != [socks5::VERSION, 0x00] {
        return Err(io::Error::other("managed SOCKS5 handshake failed"));
    }
    upstream.write_all(&socks5::connect_request(&destination, target.port()))?;
    read_reply(&mut upstream)?;
    upstream.set_nonblocking(true)?;
    Ok(upstream)
}

/// Consume the CONNECT reply, including the bound address, and fail on a refusal.
fn read_reply(upstream: &mut UnixStream) -> io::Result<()> {
    let mut header = [0_u8; 4];
    upstream.read_exact(&mut header)?;
    let reply = socks5::decode_reply_header(header)
        .map_err(|error| io::Error::other(format!("invalid SOCKS5 reply: {error}")))?;
    // The bound address is irrelevant to a relay, but it is part of the frame and
    // leaving it unread would hand the first upstream bytes to the tunnel as garbage.
    let mut bound = vec![0_u8; reply.address_length + 2];
    upstream.read_exact(&mut bound)?;
    if reply.code != socks5::REPLY_SUCCEEDED {
        return Err(io::Error::other(format!(
            "managed SOCKS5 proxy refused the destination (reply {})",
            reply.code
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_reply_is_an_error_and_a_success_is_not() {
        let (mut client, mut server) = UnixStream::pair().expect("socketpair");
        server
            .write_all(&[
                socks5::VERSION,
                socks5::REPLY_NOT_ALLOWED,
                0,
                1,
                0,
                0,
                0,
                0,
                0,
                0,
            ])
            .expect("write");
        let error = read_reply(&mut client).expect_err("denied reply");
        assert!(error.to_string().contains("refused"));

        let (mut client, mut server) = UnixStream::pair().expect("socketpair");
        server
            .write_all(&[
                socks5::VERSION,
                socks5::REPLY_SUCCEEDED,
                0,
                1,
                0,
                0,
                0,
                0,
                0,
                0,
            ])
            .expect("write");
        read_reply(&mut client).expect("success reply");
    }
}
