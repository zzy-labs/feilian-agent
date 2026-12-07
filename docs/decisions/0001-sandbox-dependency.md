# ADR 0001: How much of codex's sandbox do we actually embed?

- Status: **resolved** — option B implemented; C abandoned
- Date: 2026-12-07
- Related: architecture D1, AGENTS.md invariant 4

## Context

D1 said we reuse codex's foundation crates for execution and sandboxing. `feilian-exec` does exactly
that and works: `codex-sandboxing` runs commands under Seatbelt, and the tests prove a write outside
the workspace is refused while the same write succeeds unsandboxed.

That came at a cost nobody priced in: `codex-sandboxing` hard-depends on `codex-network-proxy`,
which pulls `rama` (HTTP/TLS stack) and `rama-dns` → `hickory-proto 0.25.2` → `hickory-resolver`.
`cargo-deny` against the advisory database now reports **18 advisories**, all from that subtree:

- 17 `RUSTSEC-2026-*` vulnerabilities in `hickory-proto 0.25.2` (DNSSEC validation, zone-file
  parsing, message encoding, SVCB/HTTPS parsing). Fixed upstream in `hickory-proto 0.26.x`, which
  `rama-dns 0.3.0-alpha.4` does not accept.
- 1 unmaintained-`chrono` advisory, reachable through both `codex-network-proxy` and
  `codex-protocol`.

None of this code is used by our execution path: we disable network in the sandbox and never take a
`PreparedNetworkRoute`. But it is compiled into the binary and therefore in the attack surface and
in the audit scope. For a product whose differentiator is security, "it is only a transitive
dependency" is not a defensible answer.

## Options

**A. Ignore the advisories.** Keep everything. Fastest, and the ignores can be written with a
reason. Worst security story: 17 known-vulnerable parsers ship in every binary, and the ignore list
becomes permanent archaeology.

**B. Own a thin sandbox layer.** Drop `codex-sandboxing` (and `codex-utils-pty`); build the command
ourselves: `sandbox-exec -p <profile>` on macOS, `bwrap ...` on Linux. Vendor codex's `.sbpl`
profiles with attribution (Apache-2.0) instead of re-inventing them. Roughly 300–400 LOC.
Removes `rama`, `hickory`, `chrono`, `aws-sigv4`, `rustls` and friends from the graph, removes the
need for the arg0 helper on Linux, and shrinks both the binary and CI time. Cost: we now own the
enforcement semantics and must test them on both platforms ourselves.

**C. Fork `codex-sandboxing`, make `codex-network-proxy` optional.** A feature gate removes the
network stack when we do not need it, and an upstream PR could make that permanent. Keeps codex's
tested policy logic. Cost: a fork to maintain, and the API surface mentions proxy types
(`SandboxCommand::managed_network`) so gating is not purely mechanical.

**D. Wait for rama to adopt hickory-proto 0.26.** Zero work now, but blocks any serious security
audit indefinitely and depends on a third party's roadmap.

## Decision

**B** — own a thin sandbox layer (implemented 2026-12-07).

Option C was accepted first and then abandoned before implementation. Measuring the work changed
the trade: 33 production references across 7 files plus ~72 in tests, a fork to rebase, and an
upstream feature gate that openai/codex does not currently want. Against that, the surface we
actually need is two platform launchers — `sandbox-exec` plus a profile, and `bwrap` plus eleven
flags — with no managed networking, no approval plumbing, and no proxy injection.

Outcome: `feilian-exec` now has **18 transitive dependencies** (tokio + thiserror), every advisory
ignore was deleted from `deny.toml`, and both platform backends are covered by tests.

### Abandoned option C

Fork `codex-sandboxing`, make `codex-network-proxy` optional behind a default-on feature, and offer
the gate upstream.

Fork: `zzy-labs/codex` (created 2026-12-07), branch `feilian/optional-managed-network`.
Our build depends on the fork with `default-features = false`.

### Measured scope (2026-12-07)

The coupling is wider than it first looks, but concentrated:

| Area | References |
|---|---|
| `manager.rs` | 11 |
| `violation.rs` | 8 |
| `seatbelt.rs` / `linux.rs` | 4 each |
| `windows.rs` / `windows_mxc.rs` / `lib.rs` | 3 / 2 / 1 |
| **production total** | **33** |
| tests (`manager_tests` 38, `seatbelt_tests` 16, `violation_tests` 7, `seatbelt_tls_tests` 6, others 5) | ~72 |

Production sites are the real work; the test files can be gated wholesale by module.

### Implementation plan

1. `sandboxing/Cargo.toml`: `managed-network = ["dep:codex-network-proxy"]`, `default = ["managed-network"]`,
   dependency `optional = true`. Upstream behaviour is unchanged by default.
2. Gate the proxy-facing API in `manager.rs` (`SandboxCommand::managed_network`,
   `SandboxExecRequest::network`, `SandboxNetwork::proxy`, the `EnvironmentNetworkProxy` error
   variant) and the transform branches that consume them.
3. Gate the backend network-policy builders in `seatbelt.rs` / `linux.rs` / `windows*.rs`; with the
   feature off they must always resolve to "no proxy, no managed enforcement".
4. Gate `violation.rs`'s `BlockedRequest`-based variants.
5. Test modules that construct proxy types get `#![cfg(feature = "managed-network")]`.

### Verification loop (important)

Do **not** verify inside the codex workspace: resolving it pulls all ~140 members and the
chromium/abseil submodule. Verify from our repo instead — point the dependency at the fork branch
with `default-features = false` and run `just ci`. That builds only the needed subgraph.

Success criteria: `just ci` green, and `cargo deny check` clean **after deleting every entry from
the temporary ignore list in `deny.toml`**.

## Recommendation (superseded by the decision above)

**B**, with codex kept as the reference implementation we read and borrow profiles from. The
sandbox surface we need is small and stable — writable roots, read-only everything else, no
network, no approval escalation — and it is the part of the product where a small, auditable
implementation is worth more than reuse. Codex's value to us is its *semantics and vocabulary*, not
its dependency graph.

If B turns out to be more work than estimated, fall back to C rather than A.

## Temporary state

`deny.toml` carries an explicit `ignore` list for these 18 advisories so `main` stays green while
this decision is open. The list is not a resolution: it must be deleted, not extended, once the
decision lands.
