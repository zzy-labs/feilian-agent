//! Egress control: a local proxy and the allowlist it enforces.
//!
//! The sandbox stops a command from writing outside the workspace, but once it can
//! reach the network, the workspace is no longer the boundary: anything readable is
//! one request away from leaving. So network access does not grant a route to the
//! internet — it grants a route to **this proxy**, which allows a host only if the
//! configuration says so.
//!
//! The policy shape follows the reference implementation's network policy types
//! (`codex-rs/network-policy-types`): patterns are exact names, `*.suffix` wildcards,
//! or `*`, and a deny beats an allow for the same pattern. Their MITM and credential
//! broker layers are deliberately absent — a first slice that enforces the host list
//! is worth more than a faithful port that is too large to finish.

pub mod policy;
pub mod proxy;

pub use policy::{EgressPolicy, Verdict};
pub use proxy::Proxy;
