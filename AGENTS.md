# AGENTS.md

Working agreement for AI agents and humans in this repository.
**Only rules that actually get violated** — no vision statements.

## What this is

Feilian Agent: a local AI agent for macOS and Linux, written in Rust.
Architecture lives in `docs/architecture.md`; research notes in `docs/research/`.
Execution and sandboxing reuse codex's foundation crates; the agent loop is ours.

## Invariants

Breaking any of these requires an explicit callout in the PR and reviewer agreement:

1. **The prompt-cache prefix is sacred.** Apart from context compaction, anything that mutates
   history, the tool set, or the system prompt mid-conversation must be deferred to the next
   session. Every tool ships in every request's `tools[]`; justify the cost before adding one.
2. **Keep the core narrow.** New capability should arrive as a CLI command + skill, or as a
   separate crate — not as another core tool. Cap: 15 core tools during M0.
3. **Unattended sessions never wait for interactive approval.** cron and IM sessions have nobody
   watching. Dangerous commands must be rejected and recorded. Never "proceed when approval
   times out".
4. **Sandboxing must never silently degrade.** If the platform sandbox is unavailable, fail
   loudly. On Linux, "no read-only `/proc`, no network isolation" means failure, not a warning.
5. **The daemon is the only session writer.** Clients never touch SQLite; all state changes go
   through RPC.

## Layout and dependency direction

```
crates/
  feilian-protocol   RPC / events / DTOs — single contract source, depended on by all
  feilian-config     layered config and profiles
  feilian-store      SQLite + FTS5
  feilian-provider   LLM wires (responses / chat_completions / anthropic_messages)
  feilian-core       turn state machine, context, compaction
  feilian-exec       sandboxed execution (wraps codex-sandboxing)
  feilian-tools      tool registry and built-in tools
  feilian-gateway    daemon: session authority, RPC server, scheduler, subagents
  feilian-im         IM adapters
  feilian-tui / feilian-cli
```

Dependencies flow one way: `cli → gateway → core → {provider, tools, store, exec}`.
On a reverse dependency, push the shared type down instead of hiding it behind `#[allow]`.

## Language

All code comments, doc comments, commit messages, and files under `docs/` are **English**.
Conversations with the user are not part of the repo and may be Chinese.

`internal/` is git-ignored local-only material. Never make the build, tests, or docs depend on it,
and never add negation rules that would commit files from it.

## Commands

Use `just` (`just --list` for everything):

| Command | Purpose |
|---|---|
| `just fmt` / `just fmt-check` | format / check only |
| `just clippy` | lint, warnings are errors |
| `just test` | nextest (or `just test-cargo`) |
| `just ci` | pre-commit gate = fmt-check + clippy + repo-checks + test |
| `just deny` | license and advisory checks |

**`just ci` must pass before committing.** If it cannot, say why in the PR — never skip silently.

## Code rules

- Rust 2024; the toolchain is pinned by `rust-toolchain.toml`. Do not bypass it with `+nightly`.
- No `unwrap` / `expect` in production paths (workspace lints deny them; tests are exempted via
  `clippy.toml`). Use `thiserror` in libraries and `anyhow` at binary boundaries.
- Never hold a lock across `await`; if you must, use `tokio::sync` and keep I/O outside the guard.
- SQLite is only accessed through `feilian-store` (`clippy.toml` bans raw `Connection::open`).
- Comments on public API explain **why**, not "sets foo to bar".
- Introduce an abstraction when the second caller appears, not the first.

## Testing

- Parsing logic (patch / shell / JSON) needs table-driven unit tests.
- Sandbox behavior must be verified **on both platforms**: assert seatbelt works on macOS and
  bwrap works on Linux (see architecture §7.3).
- Persistence changes need an integration test proving state survives a process restart.

## Dependencies

- codex foundation crates are pulled from git **pinned to a fixed rev**; upgrades are a separate
  PR that updates `Cargo.lock`.
- Before adding a dependency: can std do it? Does an existing crate already cover it? Is its
  license on the `deny.toml` allowlist?
- Avoid C/C++ toolchain dependencies. If unavoidable, document the build impact per platform in
  the PR.
