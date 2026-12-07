//! Map DNS names to stable synthetic addresses for one command.
//!
//! The command resolves names through the command-local responder, which hands out
//! addresses from a range that is never routed anywhere. When a flow to such an
//! address arrives at the stack, the name is recovered from this table and sent to
//! the proxy as a name — which is what the policy matches on. A raw IP destination
//! stays an IP, and the proxy's address check still applies.
//!
//! An address is assigned once and never reassigned while the command runs, so a
//! client's DNS cache expiry cannot make a later connection reach a different host
//! than the one the command asked for.
//!
//! Ported from `codex-rs/linux-sandbox/src/managed_tcp_dns.rs` (Apache-2.0,
//! https://github.com/openai/codex).

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Upper bound on distinct names per command: enough for a package manager's
/// dependency graph, small enough that the table cannot grow without bound.
pub const MAX_NAMES: usize = 8192;

/// 198.18.0.0/15, the benchmarking range: assigned to names by one-based index.
pub const V4_BASE: u32 = u32::from_be_bytes([198, 18, 0, 0]);
/// `fdc0:de00::/32`, a unique-local prefix, for the same index.
pub const V6_BASE: u128 = 0xfdc0_de00_0000_0000_0000_0000_0000_0000;

#[derive(Default)]
pub struct Names {
    // Append only: both synthetic families encode the same one-based index, so the
    // position in `assigned` is the identity and a removed entry would renumber
    // every later one.
    assigned: Vec<String>,
    index_of: HashMap<String, u32>,
}

impl Names {
    /// The name that owns `ip`, `Ok(None)` for an address outside the synthetic
    /// ranges, and an error for an address inside them that was never assigned.
    ///
    /// That last case is a bug or a forged packet, not a name; refusing it keeps the
    /// proxy from ever seeing a destination that looks synthetic but means nothing.
    pub fn lookup(&self, ip: IpAddr) -> io::Result<Option<String>> {
        let id = match ip.to_canonical() {
            IpAddr::V4(ip) if u32::from(ip) & 0xfffe_0000 == V4_BASE => u32::from(ip) - V4_BASE,
            IpAddr::V6(ip) if u128::from(ip) >> 32 == V6_BASE >> 32 => u128::from(ip) as u32,
            _ => return Ok(None),
        };
        let name = id
            .checked_sub(1)
            .and_then(|index| self.assigned.get(index as usize));
        name.cloned()
            .map(Some)
            .ok_or_else(|| io::Error::other("unassigned synthetic address"))
    }

    /// The one-based id for `host`, assigning one if the table has room.
    fn id(&mut self, host: String) -> Option<u32> {
        if let Some(id) = self.index_of.get(&host) {
            return Some(*id);
        }
        if self.assigned.len() >= MAX_NAMES {
            return None;
        }
        let id = self.assigned.len() as u32 + 1;
        self.assigned.push(host.clone());
        self.index_of.insert(host, id);
        Some(id)
    }

    /// The synthetic address for `host`, assigning one on first use.
    pub fn address(&mut self, host: &str, ipv6: bool) -> Option<IpAddr> {
        let id = self.id(host.to_owned())?;
        Some(if ipv6 {
            IpAddr::V6(Ipv6Addr::from(V6_BASE + u128::from(id)))
        } else {
            IpAddr::V4(Ipv4Addr::from(V4_BASE + id))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_assigned_name_survives_for_both_families() {
        let mut names = Names::default();
        let v4 = names.address("example.com", false).expect("v4");
        let v6 = names.address("example.com", true).expect("v6");
        assert_eq!(
            names.lookup(v4).expect("assigned").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            names.lookup(v6).expect("assigned").as_deref(),
            Some("example.com")
        );
    }

    #[test]
    fn addresses_are_stable_and_never_reassigned() {
        let mut names = Names::default();
        let first = names.address("a.example", false).expect("a");
        let second = names.address("b.example", false).expect("b");
        assert_ne!(first, second);
        assert_eq!(names.address("a.example", false), Some(first));
    }

    #[test]
    fn a_real_destination_is_not_a_name() {
        let names = Names::default();
        assert!(
            names
                .lookup("93.184.216.34".parse().expect("public"))
                .expect("not synthetic")
                .is_none()
        );
    }

    #[test]
    fn an_unassigned_synthetic_address_is_an_error() {
        let names = Names::default();
        let unassigned = IpAddr::V4(Ipv4Addr::from(V4_BASE + 7));
        assert!(names.lookup(unassigned).is_err());
    }

    #[test]
    fn the_table_stops_growing_at_the_bound() {
        let mut names = Names {
            assigned: (0..MAX_NAMES).map(|i| format!("n{i}.example")).collect(),
            index_of: (0..MAX_NAMES)
                .map(|i| (format!("n{i}.example"), i as u32 + 1))
                .collect(),
        };
        assert!(names.address("one-too-many.example", false).is_none());
        assert!(names.address("n1.example", false).is_some());
    }
}
