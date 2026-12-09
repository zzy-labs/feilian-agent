# AGENTS.md

Working agreement for humans and AI agents in this repository.
Every rule here exists because something goes wrong without it. Keep it that way: no vision
statements, no rules nobody can violate.

Deeper material lives in `docs/`; this file is the short version that must stay true.

## What this is

Feilian Agent: an AI agent you reach from a phone IM, a web page, or a terminal, written in Rust,
shipped as a single-binary daemon for macOS and Linux. `feilian serve` runs the daemon (the session
authority); the TUI, the web app and the IM adapters are thin clients of it. The interaction model
follows Claude Code; cross-session memory, scheduling and channel adapters follow hermes-agent.
Codex is a reference for policy vocabulary and tool-shape, not a dependency (ADR 0001).

- Architecture and decisions: `docs/architecture.md`
- Web surface design (SPA, Cloudflare Access): `docs/web.md`
- Research that drove those decisions: `docs/research/`
- Toolchain rationale: `docs/toolchain.md`
- Release process: `docs/releasing.md`
- Security alignment and known gaps: `docs/security-alignment.md`
- Session list, pinning, archive and projects: `docs/sessions.md`

## Invariants

Breaking one of these requires an explicit callout in the PR description and reviewer agreement.

1. **The prompt-cache prefix is sacred.** Apart from context compaction, nothing may mutate
   history, the tool set, or the system prompt mid-conversation — defer it to the next session.
   Every tool ships in every request's `tools[]`, so a new core tool costs tokens forever.
2. **The core is narrow.** New capability arrives as a CLI command + skill, or as its own crate.
   Cap during M0: 15 core tools.
3. **Unattended sessions never wait for interactive approval.** cron and IM sessions have nobody
   watching. Dangerous commands are rejected and recorded. "Proceed because approval timed out" is
   a security incident, not a fallback.
4. **Sandboxing never degrades silently.** If the platform sandbox is unavailable, the turn fails.
   On Linux, no read-only `/proc` or no network isolation means failure.
5. **The daemon is the only session writer.** Clients never touch SQLite; every state change goes
   through RPC.

## Layout and dependency direction

```
crates/
  feilian-protocol   RPC / events / DTOs — single wire contract, depends on nothing internal
  feilian-config     layered config, profiles, FEILIAN_HOME
  feilian-store      SQLite + FTS5, migrations, repositories
  feilian-provider   LLM wires (responses / chat_completions / anthropic_messages)
  feilian-exec       sandboxed process execution (own seatbelt/bwrap launchers)
  feilian-approval   quote-aware shell parser, prefix rule table, approval policy
  feilian-prompts    external Markdown prompt sections, budget & snapshot checks
  feilian-client     shared async UDS RPC client
  feilian-skills     SKILL.md discovery, parsing, indexing
  feilian-memory     MEMORY.md / USER.md mirror sync, threat scanner, character budgets
  feilian-tools      tool registry and built-in tools
  feilian-core       turn state machine, context assembly, compaction, hooks
  feilian-gateway    daemon: session authority, RPC server, scheduler, subagents
  feilian-im         IM adapters (Feishu, Telegram)
  feilian-web        loopback Axum host + Cloudflare Access JWT/CSRF + embedded SPA
  feilian-tui        ratatui client
  feilian-cli        the `feilian` binary
```

Dependencies point one way: `cli → gateway → core → {provider, tools, store, exec}`.
`feilian-protocol` is depended on by everyone and depends on nothing.
On a reverse edge, push the shared type down — do not hide it behind `#[allow]`.
`.github/scripts/verify_boundaries.py` encodes this; run `just repo-checks`.

## Language

Code comments, doc comments, commit messages, PR text, and everything under `docs/` are **English**.
Conversations with users are not part of the repo and may be Chinese.

`internal/` is git-ignored local-only material. Never make the build, tests, or docs depend on it,
and never add negation rules that would commit files from it.

## Commands

`just --list` shows everything. The four that matter:

| Command | Purpose |
|---|---|
| `just fmt` | format |
| `just clippy` | lint; warnings are errors |
| `just test` | nextest (`just test-cargo` if nextest is missing) |
| `just ci` | every check CI runs: fmt, structure, spelling, lint, licences, tests, web bundle |

**`just ci` must pass before you commit.** If it cannot, say why in the PR. Never skip silently.

## Code rules

**Errors.** `thiserror` per crate; `anyhow` only at binary boundaries. `unwrap`/`expect` are denied
in production paths (tests are exempt via `clippy.toml`). A panic in the daemon is a lost session.

**Async.** Never hold a lock across `await`. `tokio::spawn` only for work that outlives the call
that started it — otherwise `join!`. Long-lived tasks take a `CancellationToken` and exit on
cancel; nothing spawns detached work that the session cannot stop.

**Processes.** All child processes go through `feilian-exec`; `clippy.toml` bans `Command::new`
elsewhere. `feilian-exec` owns the platform sandbox arguments (`sandbox-exec` / `bwrap`) and is the
only crate carrying `#[allow(clippy::disallowed_methods)]`.

**Size.** Files ≤ 800 lines, functions ≤ 100 lines, nesting ≤ 4. Growth past that means the module
is doing two jobs; split it instead of ratcheting the limit.

**Comments.** Explain *why* and the constraint that made the code necessary. Do not narrate *what*
the next line does. Delete stale comments in the same change that makes them stale.

**Naming.** `feilian_*` crates, `Feilian*` types where the prefix disambiguates, snake_case modules.
Wire types may drop the prefix — they live in `feilian-protocol` and share one namespace.

**Logging.** `tracing` with structured fields. Never log secrets, prompts, file contents, or tool
arguments at `info` or above. Session-scoped spans carry `session_id`; turns add `turn_id`.

## Wire protocol

`feilian-protocol` is the only place wire types live. A future desktop client consumes these, so
treat them as a published API even while we are pre-1.0.

- Additive changes only within a protocol version: new fields are `Option` with `#[serde(default)]`.
  Never repurpose a field, change a field's type, or reorder an enum's semantics in place.
- Client-bound event enums carry an `Unknown` fallback (`#[serde(other)]`); an old client must be
  able to ignore a new event instead of failing the connection.
- Any breaking change bumps `PROTOCOL_VERSION` and is called out in the PR.
- Event `seq` is monotonically increasing per session and never renumbered. Replay correctness
  depends on it.

## Persistence

- Schema changes are numbered migrations under `crates/feilian-store/migrations/`. **Never edit a
  migration that has shipped**; add the next number.
- SQL lives in repositories only. Other crates call repository methods, never SQL strings.
- Persistence behavior changes need a test proving state survives a process restart.
- FTS5 rows stay in sync with `messages` in the same transaction. A write that succeeds but is not
  searchable is a bug, not a follow-up.

## Sandbox and execution

- `SandboxPolicy` comes from config and profiles, never from model output.
- Every execution path must state its policy explicitly. No default that happens to be safe.
- Linux requires `bwrap` and unprivileged user namespaces; check at startup and fail loudly.
- Approval flows go through `feilian-core`; a tool must not prompt for approval itself.

## Testing

- Parsers (patch, shell, JSON) get table-driven unit tests.
- **No sleeps or timeouts to synchronize tests.** Wait on an explicit signal or observable state;
  let the runner enforce the timeout.
- Sandbox behavior is tested on both platforms: seatbelt on macOS, bwrap on Linux. One platform is
  no coverage.
- Integration tests run against a temporary `FEILIAN_HOME`; never touch the developer's real
  `~/.feilian`.
- Prefer real SQLite files over mocks. Mocking the store hides exactly the bugs we care about.

## Dependencies

- We do not link codex crates (ADR 0001). Borrowing code from codex means copying it into our tree
  with an attribution comment and an entry in the commit message — not adding a git dependency.
- Before adding a crate: can std do it? Does an existing dependency already cover it? Is its license
  on the `deny.toml` allowlist?
- Avoid dependencies that need a C/C++ toolchain. If unavoidable, document the per-platform build
  impact in the PR.

## Commits and pull requests

- Conventional Commits prefixes: `feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `perf:`, `build:`,
  `ci:`, `chore:`.
- One logical change per commit. A commit that changes behavior also updates the doc that describes
  it, in the same commit.
- PR description states: what changed, why, and whether any invariant in this file is affected.
- Do not reformat files you did not otherwise touch — it hides the real diff.

## Review checklist

Before asking for review, confirm:

1. `just ci` passes locally.
2. No new core tool without an argument for its token cost.
3. No new `unwrap`/`expect` outside tests.
4. Any wire, schema, or sandbox-policy change has the matching doc and test update.
5. Nothing under `internal/` is referenced.
6. Commit messages are English and conventional.

## Nested AGENTS.md

A crate may add its own `AGENTS.md` for rules that only make sense locally (like codex's per-area
files). Nested files may add rules; they must never contradict this one. If they disagree, this file
wins and the nested file gets fixed.
