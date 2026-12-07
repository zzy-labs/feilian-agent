//! Wire contract shared by the daemon and its clients.
//!
//! Nothing behavioral lives here: DTOs, RPC method names, and event shapes only.
//! This is the single source of truth that a future desktop client will consume,
//! so every type here must be serializable and version-explicit.

/// Protocol version negotiated during `initialize`.
///
/// Bumped on any breaking change to request or event shapes. Clients refuse to
/// talk to a daemon speaking a different major version instead of guessing.
pub const PROTOCOL_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use super::PROTOCOL_VERSION;

    #[test]
    fn protocol_version_starts_at_one() {
        assert_eq!(PROTOCOL_VERSION, 1);
    }
}
