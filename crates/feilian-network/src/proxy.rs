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
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::destination::{self, Refusal};
use crate::policy::EgressPolicy;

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

    /// Bind a `0600` Unix socket and serve SOCKS5 on it until the task is dropped.
    ///
    /// This is the Linux half of egress control: the relay in `feilian-netstack`
    /// runs inside the command's private network namespace and reaches this socket
    /// through the filesystem, which is the only route that crosses a network
    /// namespace without granting the sandbox one.
    ///
    /// A stale socket from a previous daemon is replaced; anything else at that
    /// path is an error, so a misconfigured home directory cannot delete a real file.
    pub async fn serve_socks5_unix(
        self,
        path: &Path,
    ) -> std::io::Result<(PathBuf, tokio::task::JoinHandle<()>)> {
        use std::os::unix::fs::FileTypeExt;
        use std::os::unix::fs::PermissionsExt;

        if let Ok(metadata) = std::fs::symlink_metadata(path) {
            if !metadata.file_type().is_socket() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!(
                        "{} exists and is not a socket; refusing to replace it",
                        path.display()
                    ),
                ));
            }
            std::fs::remove_file(path)?;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let listener = tokio::net::UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let policy = Arc::clone(&self.policy);
        let handle = tokio::spawn(crate::socks5::serve(listener, policy));
        Ok((path.to_path_buf(), handle))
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

        // Two checks live in `destination`: the allow list over the name, then the
        // public-address check over what that name resolves to. Both must pass, and
        // the address that passed is the one dialed.
        let default_port = if method.eq_ignore_ascii_case("CONNECT") {
            443
        } else {
            80
        };
        let port = port_of(target, default_port);
        let resolved = match destination::approve(&self.policy, &host, port).await {
            Ok(resolved) => resolved,
            Err(refusal) => {
                let reason = refusal.reason();
                match refusal {
                    Refusal::Denied(_) => {
                        tracing::info!(host = %host, port, reason = %reason, "egress denied");
                    }
                    Refusal::Unresolved(_) => {
                        tracing::warn!(host = %host, port, reason = %reason, "egress refused a private destination");
                    }
                }
                return refuse(&mut client, 403, reason).await;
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

/// The port named in `host:port`, an absolute URI, or a bare host.
fn port_of(target: &str, default_port: u16) -> u16 {
    let after_scheme = match target.find("://") {
        Some(index) => &target[index + 3..],
        None => target,
    };
    let authority = after_scheme
        .split(['/', '?'])
        .next()
        .unwrap_or(after_scheme);
    match authority.rsplit_once(':') {
        Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) && !name.is_empty() => {
            port.parse().unwrap_or(default_port)
        }
        _ => default_port,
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
    fn the_port_is_extracted_with_the_scheme_default() {
        assert_eq!(port_of("example.com:8443", 443), 8443);
        assert_eq!(port_of("example.com", 443), 443);
        assert_eq!(port_of("http://example.com/a", 80), 80);
        assert_eq!(port_of("[::1]:8080", 443), 8080);
        assert_eq!(port_of("[::1]", 443), 443);
    }

    #[test]
    fn an_absolute_uri_is_rewritten_to_origin_form() {
        let head = "GET http://example.com/a/b HTTP/1.1\r\nHost: example.com\r\n\r\n";
        let rewritten = rewrite_to_origin_form(head, "http://example.com/a/b");
        assert!(rewritten.starts_with("GET /a/b HTTP/1.1"));
    }
}
