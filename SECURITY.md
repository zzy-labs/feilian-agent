# Security Policy

Feilian Agent runs commands on the machine it is installed on. That makes its security
model part of the product, not an implementation detail, so this document states the
boundaries before it asks anyone to report against them.

## 1. Reporting a vulnerability

Use **[GitHub Security Advisories](https://github.com/zzy-labs/feilian-agent/security/advisories/new)**.
Do not open a public issue for a vulnerability. There is no bug bounty.

A useful report contains:

- What breaks, and how bad it is when it does.
- The component, by file and line range (`crates/feilian-exec/src/linux.rs:120-160`).
- Environment: `feilian --version`, commit, OS, and whether the sandbox reported itself
  as available (`feilian doctor`).
- A reproduction against `main`.
- **Which boundary in §2 is crossed.** A report that does not name one is usually a
  hardening idea, and is welcome as a regular issue instead.

## 2. Trust model

The project treats these as load-bearing. Everything else is defence in depth.

### 2.1 The sandbox

Every command the agent runs goes through `feilian-exec`, which on macOS uses Seatbelt
(`sandbox-exec` with a profile) and on Linux uses `bubblewrap` plus a seccomp denylist.
The guarantees, in order of importance:

1. **Writes are confined to the workspace.** `.git` inside the workspace is readable
   but not writable.
2. **The network is off unless configuration enables it** — and when enabled with an
   egress allowlist, the only reachable destination is the local proxy that enforces it.
3. **The sandbox never degrades silently.** If the platform sandbox is unavailable, the
   turn fails. Running unsandboxed is never a fallback.

A report that makes a sandboxed command write outside the workspace, reach a host the
allowlist excludes, or run when the sandbox reported itself unavailable is in scope.

### 2.2 Approval

Three layers decide whether a tool call runs: a deterministic policy table
(`allow`/`review`/`always_ask`/`deny`), an LLM classifier, and a human. A `deny` is
final in every mode. Unattended sessions (cron, IM) never wait for a human: a call that
needs approval is rejected and recorded.

Reports that show a denied action running, an unattended session blocking on a prompt,
or an approval answered on behalf of a different session are in scope.

### 2.3 The daemon's trust boundary

The daemon holds the credentials and is the only writer to the session database.
Clients — the TUI, the web app, IM adapters — are untrusted and speak JSON-RPC over a
Unix socket (`0600`). The web app is the only inbound surface; it binds loopback behind
a reverse proxy and verifies a Cloudflare Access JWT itself rather than trusting a
header.

Reports that let a client read another session's data, mutate state without RPC, or
reach the web surface without passing JWT verification are in scope.

## 3. Out of scope

- **Prompt injection through tool output.** The prompt is designed to treat tool output
  as data, and the classifier and approval layers are the mitigation. A model that can
  be talked into running a denied command is a bug; a model that can be talked into
  *proposing* one is expected.
- **A command the user approved doing what it says.** Approval is consent.
- **Vulnerabilities in the model provider, the OS sandbox, or `bwrap` itself** — report
  those upstream. If we misconfigure them, that is ours.
- **Resource exhaustion by the user's own command** (a fork bomb you approved, a
  disk-filling build). The sandbox bounds *reach*, not *quantity*.
- **Reads of files outside the workspace.** Reads are open by design: the reference
  implementation does the same, and a mask cannot distinguish `ssh` reading a key from
  `cat` reading it. Credential *reads* are routed to the classifier, and the network
  gate is what prevents exfiltration.

## 4. Operator hardening

- Keep `[sandbox] network` off unless a task needs it. It is raw egress.
- Prefer the egress allowlist over raw egress where the platform supports it.
- Run the daemon as a user, never root. The sandbox is not a privilege boundary.
- Treat `~/.feilian/` as secret material: it holds the database, the session
  transcripts, and (depending on configuration) credentials.

## 5. Disclosure

We will acknowledge a report within seven days, and aim to ship a fix or a documented
mitigation within thirty. Reporters are credited in the release notes unless they ask
otherwise.
