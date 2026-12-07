//! User-space TCP stack for the Linux sandbox.
//!
//! The Linux sandbox cannot both reach a proxy on the host and have no other route:
//! a network namespace has no path to the host's loopback, and a namespace with a
//! path to the host is raw egress. The reference implementation solves this with a
//! TUN device driven by `smoltcp` inside the namespace: the command's TCP packets
//! are terminated here, and every flow is dialed through the enforcing SOCKS5 proxy,
//! which is the only thing that ever connects to the internet.
//!
//! The pieces, all ported from `codex-rs/linux-sandbox` (Apache-2.0,
//! https://github.com/openai/codex):
//!
//! - [`namespace`] creates the private user/network namespace, the TUN device, the
//!   command-local resolver sockets and the address plan (`tcp_namespace.rs`).
//! - [`dns`] answers A/AAAA for names with stable synthetic addresses (`managed_tcp_dns.rs`).
//! - [`stack`] runs `smoltcp` over the TUN, one socket per flow (`managed_tcp_stack.rs`).
//! - [`relay`] receives the namespace descriptors, proves the stack works, and dials
//!   the proxy (`managed_tcp.rs`).
//!
//! The host side of the proxy is [`feilian_network::socks5`]; the two share the wire
//! format but not a process, because the relay lives inside the namespace and the
//! proxy must live outside it.
//!
//! Linux-only: the whole design is namespace and TUN syscalls.
#![cfg(target_os = "linux")]

pub mod dns;
pub mod names;
pub mod namespace;
pub mod relay;
pub mod stack;
