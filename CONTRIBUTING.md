# Contributing

Thanks for considering it. This file covers setup and process; the rules a change must
satisfy live in [`AGENTS.md`](AGENTS.md), which applies to humans and AI agents alike.

## What this project wants

Feilian is a single-binary agent you reach from a phone IM, a web page, or a terminal.
That shape decides what belongs here:

1. **Security boundaries first.** Sandbox escapes, approval bypasses and egress holes are
   the highest-value reports and patches. See [`SECURITY.md`](SECURITY.md) for the model.
2. **Correctness on both platforms.** macOS and Linux are both shipped; a change that
   only works on one is half a change.
3. **Fewer, sharper core tools.** A new core tool costs tokens in every request forever.
   Most capability belongs in a skill or its own crate
   ([`AGENTS.md`](AGENTS.md), invariant 2).
4. **Documents that match the code.** A behaviour change without the matching doc update
   is a bug in this repository.

## Before you start

- Search the issue tracker. A duplicate costs a maintainer the time it takes to prove
  the duplicate.
- For anything larger than a bug fix, open an issue first. "I rewrote the scheduler" is
  hard to merge; "here is why the scheduler should change, and roughly how" is easy to
  discuss first.
- Security issues go through [Security Advisories](https://github.com/zzy-labs/feilian-agent/security/advisories/new),
  never a public issue.

## Development setup

| Requirement | Notes |
|---|---|
| Rust | The toolchain is pinned in `rust-toolchain.toml`; `rustup` picks it up automatically |
| `just` | Task runner; `just --list` shows everything |
| Node + pnpm | Only for the web app (`web/`); the Rust build embeds a prebuilt bundle |
| Linux sandbox | `bubblewrap` and unprivileged user namespaces (checked at startup) |

| Command | Purpose |
|---|---|
| `just ci` | Everything CI runs: format, structure, spelling, lint, licences, tests, the web bundle — **must pass before you commit** |
| `just fmt` / `just clippy` / `just test` | The individual steps, for a tight loop |
| `just web-build` | Rebuild the SPA *and* the binary that embeds it |
| `just verify-linux` | clippy + tests on a second Linux machine; set `FEILIAN_LINUX_HOST` |

Two traps worth knowing, both of which have cost real time here:

- **The web bundle is embedded at compile time.** Editing `web/` without `just web-build`
  leaves the daemon serving the previous UI. `just web-build` rebuilds both.
- **The daemon must be restarted** to pick up a new binary; clients talk to a long-lived
  process.

## Making a change

1. Read [`AGENTS.md`](AGENTS.md) — it is short, and every rule in it exists because
   something went wrong without it.
2. Keep one logical change per commit. A commit that changes behaviour updates the doc
   that describes it, in the same commit.
3. Add the test that would have caught the bug. If a change is hard to test, say so in
   the PR instead of skipping silently.
4. Run `just ci`. If it cannot pass, explain why in the PR.

### Commit messages

Conventional Commits: `feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `perf:`, `build:`,
`ci:`, `chore:`. English, imperative mood, and the body explains *why* — the diff
already explains *what*.

### Prompts

Prompt text is product behaviour: it changes what the model does. A prompt edit is a
behaviour change, needs the snapshot refreshed
(`UPDATE_SNAPSHOTS=1 cargo test -p feilian-prompts`), and should say in the commit what
changed in the model's behaviour and why.

Write prompt text in your own words. Do not copy it from another product: their licence
governs their text, and this project distributes under Apache-2.0.

## Pull requests

- Describe what changed, why, and whether any invariant in `AGENTS.md` is affected.
- Keep the diff focused. Do not reformat files you did not otherwise touch — it hides
  the real change.
- CI must be green. The required check is `CI required`, which aggregates the rest.
- Expect review questions about tests and docs first, style second.

## Reporting issues

Use the issue templates. The feature template is deliberately loose: an uncertain note
is worth opening, and a note you never wrote is worth nothing. For bugs, the smallest
reproduction is worth more than a stack trace.

## License

Contributions are accepted under the Apache License 2.0 (see [`LICENSE`](LICENSE)), and
copied code keeps its own attribution in [`NOTICE`](NOTICE).
