//! Egress control: a local proxy and the allowlist it enforces.
//!
//! The sandbox stops a command from writing outside the workspace, but once it can
//! reach the network, the workspace is no longer the boundary: anything readable is
//! one request away from leaving. So network access does not grant a route to the
//! internet — it grants a route to **this proxy**, which allows a host only if the
//! configuration says so.
//!
//! Two ingress protocols reach that policy:
//!
//! - [`proxy`]: an HTTP `CONNECT` proxy on loopback, used on macOS where Seatbelt can
//!   allow exactly one port;
//! - [`socks5`]: a SOCKS5 server on a `0600` Unix socket, used on Linux where the
//!   command's traffic arrives through the transparent relay in `feilian-netstack`.
//!
//! Both call [`destination::approve`], so "the policy" means one thing: the allow list
//! is applied to the name, and the name's resolved addresses are checked against the
//! private/loopback/link-local/metadata ranges before anything is dialed.
//!
//! The policy shape follows the reference implementation's network policy types
//! (`codex-rs/network-policy-types`): patterns are exact names, `*.suffix` wildcards,
//! or `*`, and a deny beats an allow for the same pattern. Their MITM and credential
//! broker layers are deliberately absent — a first slice that enforces the host list
//! is worth more than a faithful port that is too large to finish.

pub mod destination;
pub mod policy;
pub mod proxy;
pub mod socks5;

pub use policy::{EgressPolicy, Verdict};
pub use proxy::Proxy;
