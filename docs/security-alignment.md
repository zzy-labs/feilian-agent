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
| Network opt-in is raw egress, not filtered | matches the reference: a profile setting does not start their proxy either |

## What we deliberately did not copy

| Not copied | Why |
|---|---|
| Windows ACL / capability-SID / WFP stack | no Windows target; thousands of lines and elevation |
| MITM proxy + credential broker + SigV4 signing | a control-plane product (`network-proxy` ≈ 30k lines); ours is a single binary |
| Full-disk read without any of the above | their posture is defensible only because of the egress stack; we keep masking our own secrets file |
| The full "Guardian" reviewer loop | our classifier is one `allow`/`block` call; we only borrowed its rule shape (`critical` ⇒ hard deny, never overridable) |

## Where we are stricter

- `~/.feilian/secrets.env` stays masked: nothing legitimate reads it, unlike `~/.ssh`.
- The classifier is consulted for destructive shell commands even when the sandbox is
  on, and `AlwaysAsk` short-circuits it.

## Known gaps, ordered by value

1. **Egress allowlist.** `[sandbox] network = true` currently opens the whole internet.
   The reference gates it behind a domain allowlist with per-host approval. This is the
   single largest remaining hole once the network is on.
2. **Write protection for `.git` inside the workspace.** A command can rewrite history
   or hooks today; the reference protects these paths and routes changes through
   approval.
3. **Writable roots containing symlink components.** They reject such a root instead of
   resolving it; we canonicalize and continue.
4. **Secret material in tool output.** The reference does not redact output either, so
   this is a shared exposure rather than a regression — but it is the one place where a
   redaction filter would buy real safety for little code.

## How to verify claims here

`crates/feilian-exec/tests/escape.rs` asserts the sandbox behaviour; the credential-read
rule and the four-way requirement have unit tests in `feilian-approval`. A claim in this
document without a test is a claim that will drift.
