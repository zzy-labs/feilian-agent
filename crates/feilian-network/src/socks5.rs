//! A SOCKS5 server that enforces an [`EgressPolicy`].
//!
//! This is the Linux egress enforcement point. The command inside the sandbox has
//! no route off the machine; its TCP packets end up at the relay in
//! `feilian-netstack`, which dials this server over a Unix socket. The destination
//! the relay names is the original one — a hostname when the command resolved one
//! through the sandbox's DNS responder, an IP literal otherwise — and this server is
//! where that name is checked, resolved and dialed.
//!
//! Only what the relay sends: RFC 1928 `CONNECT`, no authentication, no BIND, no
//! UDP ASSOCIATE. The listener is a `0600` Unix socket inside `FEILIAN_HOME`, so
//! "no authentication" is not an omission: there is no other client.
//!
//! Ported from `codex-rs/network-proxy/src/socks5.rs` (Apache-2.0,
//! https://github.com/openai/codex), reduced to the subset this proxy needs.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixListener;

use crate::destination::{Refusal, approve};
use crate::policy::EgressPolicy;

pub const VERSION: u8 = 0x05;
const METHOD_NO_AUTH: u8 = 0x00;
const METHOD_NONE: u8 = 0xff;
const COMMAND_CONNECT: u8 = 0x01;
const RESERVED: u8 = 0x00;

pub const ADDRESS_IPV4: u8 = 0x01;
pub const ADDRESS_DOMAIN: u8 = 0x03;
pub const ADDRESS_IPV6: u8 = 0x04;

pub const REPLY_SUCCEEDED: u8 = 0x00;
const REPLY_GENERAL_FAILURE: u8 = 0x01;
pub const REPLY_NOT_ALLOWED: u8 = 0x02;
const REPLY_HOST_UNREACHABLE: u8 = 0x04;
const REPLY_COMMAND_NOT_SUPPORTED: u8 = 0x07;
const REPLY_ADDRESS_NOT_SUPPORTED: u8 = 0x08;

/// How long a name lookup and a dial may take. A proxy that waits forever on one
/// destination holds a connection slot the command cannot get back.
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);

/// The destination a client asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Domain(String),
    Ip(IpAddr),
}

impl Target {
    /// The text the policy is matched against.
    pub fn host(&self) -> String {
        match self {
            Self::Domain(name) => name.clone(),
            Self::Ip(ip) => ip.to_string(),
        }
    }
}

/// The greeting a client sends: version plus the methods it supports.
pub fn greeting() -> [u8; 3] {
    [VERSION, 1, METHOD_NO_AUTH]
}

/// The exact CONNECT frame for `target:port`, for the relay's (synchronous) client.
///
/// The frame is built once, in one write, because a client that dribbles its header
/// across writes is indistinguishable from a slow one under the relay's timeouts.
pub fn connect_request(target: &Target, port: u16) -> Vec<u8> {
    let mut frame = Vec::with_capacity(262);
    frame.extend_from_slice(&[VERSION, COMMAND_CONNECT, RESERVED]);
    match target {
        Target::Domain(name) => {
            // A name longer than the length byte can express is clamped rather than
            // truncated silently by a cast: such a name is not a valid DNS name, and
            // the server will refuse the frame either way.
            let name = name.as_bytes();
            let length = name.len().min(usize::from(u8::MAX));
            frame.push(ADDRESS_DOMAIN);
            frame.push(length as u8);
            frame.extend_from_slice(&name[..length]);
        }
        Target::Ip(IpAddr::V4(ip)) => {
            frame.push(ADDRESS_IPV4);
            frame.extend_from_slice(&ip.octets());
        }
        Target::Ip(IpAddr::V6(ip)) => {
            frame.push(ADDRESS_IPV6);
            frame.extend_from_slice(&ip.octets());
        }
    }
    frame.extend_from_slice(&port.to_be_bytes());
    frame
}

/// A server reply header, decoded enough to know whether the dial succeeded.
pub struct Reply {
    pub code: u8,
    /// Bytes of the bound address that still have to be consumed before the tunnel
    /// carries application data.
    pub address_length: usize,
}

/// Decode the four bytes every reply starts with.
pub fn decode_reply_header(header: [u8; 4]) -> io::Result<Reply> {
    if header[0] != VERSION {
        return Err(io::Error::other("unsupported SOCKS version in reply"));
    }
    let address_length = match header[3] {
        ADDRESS_IPV4 => 4,
        ADDRESS_IPV6 => 16,
        ADDRESS_DOMAIN => return Err(io::Error::other("domain in a bound address")),
        _ => return Err(io::Error::other("unknown address type in reply")),
    };
    Ok(Reply {
        code: header[1],
        address_length,
    })
}

pub fn reply_bytes(code: u8) -> [u8; 10] {
    [VERSION, code, RESERVED, ADDRESS_IPV4, 0, 0, 0, 0, 0, 0]
}

/// Accept connections until the listener fails, serving each on its own task.
pub async fn serve(listener: UnixListener, policy: Arc<EgressPolicy>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let policy = Arc::clone(&policy);
                tokio::spawn(async move {
                    if let Err(error) = handle(stream, &policy).await {
                        tracing::debug!(error = %error, "socks5 connection ended");
                    }
                });
            }
            Err(error) => {
                tracing::warn!(error = %error, "socks5 accept failed");
                break;
            }
        }
    }
}

/// Serve one client connection to completion.
pub(crate) async fn handle<S>(mut client: S, policy: &EgressPolicy) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if !negotiate(&mut client).await? {
        return Ok(());
    }
    let Some((target, port)) = read_connect(&mut client).await? else {
        return Ok(());
    };

    let host = target.host();
    let address = match approve(policy, &host, port).await {
        Ok(address) => address,
        Err(refusal) => {
            let code = match refusal {
                Refusal::Denied(_) => REPLY_NOT_ALLOWED,
                Refusal::Unresolved(_) => REPLY_HOST_UNREACHABLE,
            };
            tracing::info!(host = %host, port, reason = %refusal.reason(), "socks5 refused a destination");
            client.write_all(&reply_bytes(code)).await?;
            return Ok(());
        }
    };

    let upstream =
        match tokio::time::timeout(DIAL_TIMEOUT, tokio::net::TcpStream::connect(address)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                tracing::info!(host = %host, port, error = %error, "socks5 dial failed");
                client
                    .write_all(&reply_bytes(REPLY_HOST_UNREACHABLE))
                    .await?;
                return Ok(());
            }
            Err(_) => {
                client
                    .write_all(&reply_bytes(REPLY_GENERAL_FAILURE))
                    .await?;
                return Ok(());
            }
        };

    tracing::debug!(host = %host, port, %address, "socks5 dial approved");
    client.write_all(&reply_bytes(REPLY_SUCCEEDED)).await?;
    let mut upstream = upstream;
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

/// Read the greeting and answer it. Returns whether the conversation continues.
async fn negotiate<S: AsyncRead + AsyncWrite + Unpin>(client: &mut S) -> io::Result<bool> {
    let mut head = [0_u8; 2];
    client.read_exact(&mut head).await?;
    if head[0] != VERSION {
        return Ok(false);
    }
    let count = usize::from(head[1]);
    if count == 0 {
        client.write_all(&[VERSION, METHOD_NONE]).await?;
        return Ok(false);
    }
    let mut methods = vec![0_u8; count];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&METHOD_NO_AUTH) {
        client.write_all(&[VERSION, METHOD_NONE]).await?;
        return Ok(false);
    }
    client.write_all(&[VERSION, METHOD_NO_AUTH]).await?;
    Ok(true)
}

/// Read a CONNECT request, replying in-protocol to anything else.
///
/// `None` means the connection is finished (an error was already reported to the
/// client, or the frame was malformed).
async fn read_connect<S: AsyncRead + AsyncWrite + Unpin>(
    client: &mut S,
) -> io::Result<Option<(Target, u16)>> {
    let mut header = [0_u8; 4];
    if client.read_exact(&mut header).await.is_err() {
        return Ok(None);
    }
    if header[0] != VERSION || header[2] != RESERVED {
        return Ok(None);
    }
    if header[1] != COMMAND_CONNECT {
        client
            .write_all(&reply_bytes(REPLY_COMMAND_NOT_SUPPORTED))
            .await?;
        return Ok(None);
    }
    let target = match header[3] {
        ADDRESS_IPV4 => {
            let mut octets = [0_u8; 4];
            client.read_exact(&mut octets).await?;
            Target::Ip(IpAddr::V4(Ipv4Addr::from(octets)))
        }
        ADDRESS_IPV6 => {
            let mut octets = [0_u8; 16];
            client.read_exact(&mut octets).await?;
            Target::Ip(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        ADDRESS_DOMAIN => {
            let mut length = [0_u8; 1];
            client.read_exact(&mut length).await?;
            if length[0] == 0 {
                client
                    .write_all(&reply_bytes(REPLY_ADDRESS_NOT_SUPPORTED))
                    .await?;
                return Ok(None);
            }
            let mut name = vec![0_u8; usize::from(length[0])];
            client.read_exact(&mut name).await?;
            let Ok(name) = String::from_utf8(name) else {
                client
                    .write_all(&reply_bytes(REPLY_ADDRESS_NOT_SUPPORTED))
                    .await?;
                return Ok(None);
            };
            Target::Domain(name)
        }
        _ => {
            client
                .write_all(&reply_bytes(REPLY_ADDRESS_NOT_SUPPORTED))
                .await?;
            return Ok(None);
        }
    };
    let mut port = [0_u8; 2];
    client.read_exact(&mut port).await?;
    Ok(Some((target, u16::from_be_bytes(port))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use tokio::net::{TcpListener, TcpStream};

    async fn server(policy: EgressPolicy) -> SocketAddr {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind test proxy");
        let address = listener.local_addr().expect("test proxy address");
        let policy = Arc::new(policy);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let policy = Arc::clone(&policy);
                tokio::spawn(async move {
                    let _ = handle(stream, &policy).await;
                });
            }
        });
        address
    }

    /// One full client exchange: greeting, then a CONNECT frame. Returns the reply
    /// header, or `None` when the server closed the connection during negotiation.
    async fn exchange(
        address: SocketAddr,
        method: u8,
        request: Vec<u8>,
    ) -> std::io::Result<Option<[u8; 4]>> {
        let mut stream = TcpStream::connect(address).await?;
        stream.write_all(&[VERSION, 1, method]).await?;
        let mut greeting = [0_u8; 2];
        stream.read_exact(&mut greeting).await?;
        if greeting[1] == METHOD_NONE {
            return Ok(None);
        }
        stream.write_all(&request).await?;
        let mut header = [0_u8; 4];
        stream.read_exact(&mut header).await?;
        Ok(Some(header))
    }

    #[tokio::test]
    async fn a_host_outside_the_allowlist_is_refused_before_any_dial() {
        let address = server(EgressPolicy::new(
            vec!["allowed.example".to_owned()],
            vec![],
        ))
        .await;
        let reply = exchange(
            address,
            METHOD_NO_AUTH,
            connect_request(&Target::Domain("blocked.example".to_owned()), 443),
        )
        .await
        .expect("exchange")
        .expect("server accepted the negotiation");
        assert_eq!(reply[0], VERSION);
        assert_eq!(reply[1], REPLY_NOT_ALLOWED);
    }

    /// The second half of enforcement: a name the policy allows, resolving to a
    /// loopback address, must not be dialed.
    #[tokio::test]
    async fn an_allowed_host_resolving_to_loopback_is_refused() {
        let address = server(EgressPolicy::new(vec!["localhost".to_owned()], vec![])).await;
        let reply = exchange(
            address,
            METHOD_NO_AUTH,
            connect_request(&Target::Domain("localhost".to_owned()), 80),
        )
        .await
        .expect("exchange")
        .expect("server accepted the negotiation");
        assert_eq!(reply[1], REPLY_HOST_UNREACHABLE);
    }

    #[tokio::test]
    async fn a_client_without_the_no_auth_method_is_turned_away() {
        let address = server(EgressPolicy::default()).await;
        let reply = exchange(address, 0x02, Vec::new()).await.expect("exchange");
        assert!(reply.is_none(), "the server must not select a method");
    }

    #[tokio::test]
    async fn a_command_other_than_connect_is_refused_in_protocol() {
        let address = server(EgressPolicy::default()).await;
        let mut request = connect_request(&Target::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)), 80);
        request[1] = 0x02; // BIND
        let reply = exchange(address, METHOD_NO_AUTH, request)
            .await
            .expect("exchange")
            .expect("server accepted the negotiation");
        assert_eq!(reply[1], REPLY_COMMAND_NOT_SUPPORTED);
    }

    #[test]
    fn every_target_encodes_its_own_address_type() {
        let domain = connect_request(&Target::Domain("example.com".to_owned()), 443);
        assert_eq!(
            &domain[..4],
            &[VERSION, COMMAND_CONNECT, RESERVED, ADDRESS_DOMAIN]
        );
        assert_eq!(domain[4], 11);
        assert_eq!(&domain[5..16], b"example.com");
        assert_eq!(&domain[16..], &443_u16.to_be_bytes());

        let v4 = connect_request(&Target::Ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))), 80);
        assert_eq!(
            &v4[..4],
            &[VERSION, COMMAND_CONNECT, RESERVED, ADDRESS_IPV4]
        );
        assert_eq!(&v4[4..8], &[1, 1, 1, 1]);

        let v6 = connect_request(&Target::Ip(IpAddr::V6(Ipv6Addr::LOCALHOST)), 22);
        assert_eq!(
            &v6[..4],
            &[VERSION, COMMAND_CONNECT, RESERVED, ADDRESS_IPV6]
        );
        assert_eq!(&v6[4..20], &Ipv6Addr::LOCALHOST.octets());
    }

    #[test]
    fn reply_headers_are_decoded_and_unknown_types_rejected() {
        let reply = decode_reply_header([VERSION, REPLY_SUCCEEDED, 0, ADDRESS_IPV4]).expect("v4");
        assert_eq!(reply.code, REPLY_SUCCEEDED);
        assert_eq!(reply.address_length, 4);
        assert!(decode_reply_header([VERSION, 0, 0, 0x09]).is_err());
        assert!(decode_reply_header([0x04, 0, 0, ADDRESS_IPV4]).is_err());
    }
}
