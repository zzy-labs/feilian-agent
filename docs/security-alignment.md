# Security alignment with the reference implementation

What we checked in `openai/codex`, what we copied, what we deliberately did not, and
where we differ on purpose. Written after `~/.ssh` turned out to be the tip of an
iceberg.

## The shape of their model

Reads are open on macOS and Linux; writes are confined to the workspace; **the
boundary is egress**, not file access. Secrets are protected by *not putting them
where the child can read them* — environment scrubbing and a credential broker that
injects a secret only at an allowlisted destination — rather than by hiding files.

Windows is the exception: its sandbox is built from a list of granted read roots, so
credential directories are simply left out of that list.

## What we copied

| Mechanism | Where we do it |
|---|---|
| Child environment rebuilt, never inherited | `feilian-exec`: `env_clear` + a fixed allowlist (`BASE_ENV`) |
| Reads open, writes confined, network off by default | same posture as the reference |
| Credential **reads** judged by the classifier, not walled off | `feilian-approval::reads_credentials` → `Review` |
| Network opt-in gated by an egress allowlist, not raw egress | `feilian-network::EgressPolicy`, enforced by Seatbelt on macOS and by a network namespace plus relay on Linux |
| Transparent TCP so non-proxy-aware tools obey the allowlist (`ssh`, `git`) | `feilian-netstack` (Linux) and the SOCKS5 ingress in `feilian-network` |

## What we deliberately did not copy

| Not copied | Why |
|---|---|
| Windows ACL / capability-SID / WFP stack | no Windows target; thousands of lines and elevation |
| MITM proxy + credential broker + SigV4 signing | a control-plane product (`network-proxy` ≈ 30k lines); we borrowed the SOCKS5 ingress and its destination check, not the TLS interception or the credential broker |
| Full-disk read without any of the above | their posture is defensible only because of the egress stack; we keep masking our own secrets file |
| The full "Guardian" reviewer loop | our classifier is one `allow`/`block` call; we only borrowed its rule shape (`critical` ⇒ hard deny, never overridable) |

## Where we are stricter

- `~/.feilian/secrets.env` stays masked: nothing legitimate reads it, unlike `~/.ssh`.
- The classifier is consulted for destructive shell commands even when the sandbox is
  on, and `AlwaysAsk` short-circuits it.

## The Linux egress path

On macOS the allowlist is enforced by Seatbelt: the sandbox may reach one loopback
port, and the HTTP `CONNECT` proxy behind it applies the policy before dialing. Linux
has no equivalent — a network namespace either has no route (so the proxy is
unreachable) or a raw one (so nothing is filtered) — so we ported the reference's
managed-network design:

1. `feilian-exec` re-executes the daemon binary with a hidden argument. That helper
   creates a user and network namespace, a TUN device and a resolver on `127.0.0.53`,
   starts the relay, and only then spawns bubblewrap. The command inherits the
   namespace; nothing in it can reach the host's stack.
2. Inside the namespace the only routes are loopback and the TUN. Every TCP SYN is
   terminated by a `smoltcp` stack in `crates/feilian-netstack`, which recovers the
   name behind the synthetic address the command-local resolver handed out, and asks
   the SOCKS5 proxy on the host — over a `0600` Unix socket in `FEILIAN_HOME` — to
   connect.
3. The SOCKS5 proxy is the single enforcement point: it applies the allow/deny policy
   to the name, resolves it, refuses any answer that is not a public unicast address,
   and dials the address it checked. A refused flow is reset, so `ssh`, `curl`,
   package managers and anything else that ignores proxy variables still cannot get
   out.

Copied files, all Apache-2.0 from `openai/codex`
(https://github.com/openai/codex); each file carries the same note:

| This repository | Source |
|---|---|
| `crates/feilian-netstack/src/stack.rs` | `codex-rs/linux-sandbox/src/managed_tcp_stack.rs` |
| `crates/feilian-netstack/src/relay.rs` | `codex-rs/linux-sandbox/src/managed_tcp.rs` |
| `crates/feilian-netstack/src/dns.rs` | `codex-rs/linux-sandbox/src/managed_tcp_dns.rs` |
| `crates/feilian-netstack/src/namespace.rs` | `codex-rs/linux-sandbox/src/tcp_namespace.rs`, `proxy_routing.rs` |
| `crates/feilian-network/src/socks5.rs` | `codex-rs/network-proxy/src/socks5.rs` |
| `crates/feilian-network/src/destination.rs` | `codex-rs/network-proxy/src/connect_policy.rs`, `policy.rs` |
| `crates/feilian-exec/src/linux.rs`, `relay_helper.rs` | `codex-rs/linux-sandbox/src/bwrap.rs`, `linux_run_main.rs`, `tcp_net_setup.rs` |

## Known gaps, ordered by value

1. **Per-host approval.** The allowlist is static configuration; the reference can stop
   a connection and ask a human. We deny, which is the unattended-safe direction
   (AGENTS.md invariant 3) but coarser: adding a host means editing configuration.
2. **UDP other than DNS.** The relay carries TCP; DNS is answered by the command-local
   responder, and other UDP is dropped. The reference's transparent path is TCP-only
   too, so QUIC falls back to TCP or fails.
3. **Write protection for `.git` inside the workspace.** A command can rewrite history
   or hooks today; the reference protects these paths and routes changes through
   approval.
4. **Writable roots containing symlink components.** They reject such a root instead of
   resolving it; we canonicalize and continue.
5. **Secret material in tool output.** The reference does not redact output either, so
   this is a shared exposure rather than a regression — but it is the one place where a
   redaction filter would buy real safety for little code.

## How to verify claims here

`crates/feilian-exec/tests/escape.rs` asserts the sandbox behaviour; the credential-read
rule and the four-way requirement have unit tests in `feilian-approval`. A claim in this
document without a test is a claim that will drift.
