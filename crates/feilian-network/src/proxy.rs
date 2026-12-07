//! A minimal HTTP proxy that enforces an [`EgressPolicy`].
//!
//! Only what an agent's tools actually use: absolute-URI `GET`/`POST` requests and
//! `CONNECT` tunnels for TLS. No MITM, no caching, no authentication — the listener is
//! bound to loopback and reachable only from inside the sandbox, which is what makes
//! the omission safe.
//!
//! A denied host gets `403` and a short reason, so a failed command explains itself
//! instead of looking like a network outage.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::policy::{EgressPolicy, Verdict};

/// How much of a request head to read before giving up on it.
const MAX_HEAD: usize = 16 * 1024;

#[derive(Clone)]
pub struct Proxy {
    policy: Arc<EgressPolicy>,
}

impl Proxy {
    pub fn new(policy: EgressPolicy) -> Self {
        Self {
            policy: Arc::new(policy),
        }
    }

    /// Bind on loopback and serve until the task is dropped.
    ///
    /// Returns the bound address so the caller can hand the port to the sandbox and
    /// to the child's proxy environment variables.
    pub async fn serve(self) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let proxy = self.clone();
                        tokio::spawn(async move {
                            if let Err(error) = proxy.handle(stream).await {
                                tracing::debug!(error = %error, "egress proxy connection ended");
                            }
                        });
                    }
                    Err(error) => {
                        tracing::warn!(error = %error, "egress proxy accept failed");
                        break;
                    }
                }
            }
        });
        Ok((address, handle))
    }

    async fn handle(&self, mut client: TcpStream) -> std::io::Result<()> {
        let head = read_head(&mut client).await?;
        let Some((method, target)) = first_line(&head) else {
            return refuse(&mut client, 400, "malformed request").await;
        };

        // `CONNECT host:port` for TLS, or an absolute URI for plain HTTP. Both forms
        // carry the host in the target, so one extraction handles them.
        let Some(host) = host_of(target) else {
            return refuse(&mut client, 400, "no host in the request").await;
        };

        match self.policy.check(&host) {
            Verdict::Allow => {}
            Verdict::Deny(reason) => {
                tracing::info!(host = %host, reason = %reason, "egress denied");
                return refuse(&mut client, 403, &reason).await;
            }
        }

        // A host on the allow list can still resolve to a private address: DNS is
        // controlled by whoever owns that domain, so `github.com` could answer
        // `127.0.0.1` or a cloud metadata endpoint. The allow list decides *names*;
        // this decides *destinations*, and the two must agree.
        let default_port = if method.eq_ignore_ascii_case("CONNECT") {
            443
        } else {
            80
        };
        let address = with_default_port(&host, default_port);
        let resolved = match resolve_public(&address).await {
            Ok(resolved) => resolved,
            Err(reason) => {
                tracing::warn!(host = %host, reason = %reason, "egress refused a private destination");
                return refuse(&mut client, 403, &reason).await;
            }
        };

        if method.eq_ignore_ascii_case("CONNECT") {
            let upstream = match TcpStream::connect(resolved).await {
                Ok(stream) => stream,
                Err(error) => {
                    return refuse(&mut client, 502, &format!("cannot reach {host}: {error}"))
                        .await;
                }
            };
            client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await?;
            tunnel(client, upstream).await
        } else {
            // Plain HTTP: connect, forward the request head, then pipe both ways.
            let upstream = match TcpStream::connect(resolved).await {
                Ok(stream) => stream,
                Err(error) => {
                    return refuse(&mut client, 502, &format!("cannot reach {host}: {error}"))
                        .await;
                }
            };
            // Rewrite the absolute URI to origin form; everything else passes through.
            let rewritten = rewrite_to_origin_form(&head, target);
            let mut upstream = upstream;
            upstream.write_all(rewritten.as_bytes()).await?;
            tunnel(client, upstream).await
        }
    }
}

/// Read until the end of the request head.
async fn read_head(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > MAX_HEAD {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

fn first_line(head: &str) -> Option<(&str, &str)> {
    let mut parts = head.lines().next()?.split_whitespace();
    Some((parts.next()?, parts.next()?))
}

/// The host part of `host:port`, an absolute URI, or a bare host.
fn host_of(target: &str) -> Option<String> {
    let after_scheme = match target.find("://") {
        Some(index) => &target[index + 3..],
        None => target,
    };
    let authority = after_scheme.split(['/', '?']).next()?;
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, port)| {
            if port.chars().all(|c| c.is_ascii_digit()) {
                host
            } else {
                authority
            }
        });
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        None
    } else {
        Some(host.to_owned())
    }
}

/// `host:port` with the scheme's default port filled in.
fn with_default_port(host: &str, default_port: u16) -> String {
    match host.rsplit_once(':') {
        Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) && !name.is_empty() => {
            format!("{name}:{port}")
        }
        _ => format!("{host}:{default_port}"),
    }
}

fn rewrite_to_origin_form(head: &str, target: &str) -> String {
    let Some(path_start) = target.find("://").and_then(|index| {
        target[index + 3..]
            .find('/')
            .map(|offset| index + 3 + offset)
    }) else {
        let slash = target.find('/').unwrap_or(target.len());
        return head.replacen(target, &target[slash..], 1);
    };
    head.replacen(target, &target[path_start..], 1)
}

/// Resolve `host:port`, refusing any address that is not publicly routable.
///
/// Loopback, private, link-local and metadata ranges are the destinations an SSRF
/// wants; a DNS answer is not authorization to reach them.
async fn resolve_public(address: &str) -> Result<SocketAddr, String> {
    let resolved = tokio::net::lookup_host(address)
        .await
        .map_err(|error| format!("cannot resolve {address}: {error}"))?
        .collect::<Vec<_>>();

    if resolved.is_empty() {
        return Err(format!("{address} resolved to no addresses"));
    }
    for candidate in &resolved {
        if !is_public(candidate.ip()) {
            return Err(format!(
                "{address} resolves to {}, which is not a public address",
                candidate.ip()
            ));
        }
    }
    resolved
        .into_iter()
        .next()
        .ok_or_else(|| format!("{address} resolved to no addresses"))
}

fn is_public(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                // 100.64.0.0/10 carrier-grade NAT, 169.254.0.0/16 metadata.
                || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
                || (v4.octets()[0] == 169 && v4.octets()[1] == 254))
        }
        std::net::IpAddr::V6(v6) => {
            !(v6.is_loopback()
                || v6.is_unspecified()
                // Unique local (fc00::/7) and link-local (fe80::/10); the latter also
                // carries the cloud metadata endpoint on some providers.
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80)
        }
    }
}

async fn tunnel(mut client: TcpStream, mut upstream: TcpStream) -> std::io::Result<()> {
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

async fn refuse(stream: &mut TcpStream, status: u16, reason: &str) -> std::io::Result<()> {
    let reason = reason.replace(['\r', '\n'], " ");
    let body = format!("egress denied: {reason}\n");
    let response = format!(
        "HTTP/1.1 {status} Error\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_extracted_from_every_request_form() {
        assert_eq!(host_of("github.com:443").as_deref(), Some("github.com"));
        assert_eq!(
            host_of("http://example.com/path?q=1").as_deref(),
            Some("example.com")
        );
        assert_eq!(host_of("example.com").as_deref(), Some("example.com"));
    }

    #[test]
    fn private_and_metadata_addresses_are_not_public() {
        for text in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
            "172.16.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fc00::1",
        ] {
            let ip: std::net::IpAddr = text
                .parse()
                .unwrap_or_else(|error| panic!("{text}: {error}"));
            assert!(
                !is_public(ip),
                "{text} must not be reachable through the proxy"
            );
        }
        for text in ["1.1.1.1", "140.82.121.4", "2606:4700:4700::1111"] {
            let ip: std::net::IpAddr = text
                .parse()
                .unwrap_or_else(|error| panic!("{text}: {error}"));
            assert!(is_public(ip), "{text} is a public address");
        }
    }

    #[test]
    fn an_absolute_uri_is_rewritten_to_origin_form() {
        let head = "GET http://example.com/a/b HTTP/1.1\r\nHost: example.com\r\n\r\n";
        let rewritten = rewrite_to_origin_form(head, "http://example.com/a/b");
        assert!(rewritten.starts_with("GET /a/b HTTP/1.1"));
    }
}
