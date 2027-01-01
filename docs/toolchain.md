# Toolchain

Modelled on `openai/codex`'s engineering conventions (its `justfile`, `codex-rs/{rust-toolchain,
rustfmt,clippy,deny}.toml`, and workspace lints), mapped onto this repository.

## At a glance

| File | Purpose | Relation to codex |
|---|---|---|
| `rust-toolchain.toml` | Pins 1.100.1 + clippy/rustfmt/rust-src | Same |
| `rustfmt.toml` | edition 2024 | **Deviation**: no nightly-only `imports_granularity` |
| `clippy.toml` | unwrap/expect exempt in tests, no lock across await, large-error threshold 256 | Same (ratatui/sqlx entries dropped, rusqlite entries added) |
| `Cargo.toml` `[workspace.lints]` | deny `unwrap_used`/`expect_used` + a batch of `manual_*` | Same |
| `Cargo.toml` `[profile.*]` | dev keeps line tables only; release thin LTO + 4 CGU | Same |
| `deny.toml` | license allowlist, duplicate-version warnings, git sources allowed | Simplified |
| `justfile` | `fmt` / `clippy` / `test` / `ci` semantics | Same, minus bazel/python recipes |
| `AGENTS.md` | Repo rules (invariants, dependency direction, commands, code rules) | Borrows their layered-AGENTS.md approach |

## Why these choices

**Pinned toolchain.** codex pins its compiler version on purpose — we pin `1.100.1` because
edition 2024 plus a deep dependency graph is sensitive to compiler version. Everyone and CI on the
same compiler removes a whole class of "works on my machine" failures.

**Deny `unwrap_used` / `expect_used`.** This is a daemon: a panic means a lost session. Let errors
propagate with `?` to a boundary that handles them. Tests are exempt via
`allow-unwrap-in-tests`.

**`await-holding-invalid-types`.** Holding a `MutexGuard` across `await` is the classic async Rust
deadlock. Catching it at compile time beats code review.

**No `imports_granularity`.** codex can enable it because they run nightly fmt internally. We stay
on stable, so we drop one formatting rule rather than have `just fmt` warn locally and behave
differently in CI.

**CI runs Linux only.** macOS sandbox behaviour is verified on the developer machine, where
`just ci` runs the same tests; macOS runners queue slowly and get cancelled when a sibling job
fails, which produced more noise than signal. The trade-off is explicit: the seatbelt path is
covered by whoever changes it, on their own Mac.

## CI

Structured the way codex does it, not as one flat workflow:

```
blocking-ci.yml          single required status check
├── rust-ci.yml          fmt + clippy, then tests on macOS and Linux
├── cargo-deny.yml       licenses and advisories
├── codespell.yml        spelling
└── repo-checks.yml      structural invariants (dependency direction, YAML parses)
```

Four conventions worth calling out, each copied for a reason:

1. **One required check.** `blocking-ci` is the only status a branch ruleset needs to require.
   Adding a check means adding a job to that file, which keeps the merge gate reviewable.
2. **`required` uses `if: always()`.** Without it, GitHub skips the job when a dependency fails
   and the required check can report success. The job then reads `toJSON(needs)` via
   `check_ci_results.py`, which treats anything other than `success` (including `skipped` and
   `cancelled`) as a failure.
3. **Actions pinned by commit SHA** with the version in a trailing comment. Tags are mutable;
   a compromised action release should not be able to run in our release pipeline.
4. **`check-clean-worktree` after every job.** A formatting or codegen step that silently dirties
   the tree means CI validated something other than the commit.

`repo-checks` runs `verify_boundaries.py`, which encodes the dependency layers from `AGENTS.md`:
a crate may only depend on its own layer or below. `just repo-checks` runs the same script
locally.

## Linux development box

The Linux verification target is a Fedora x86_64 box with 8 cores and 3.6 GB of RAM —
small enough that the flags below matter. Any similar machine works; set `FEILIAN_LINUX_HOST`
to its SSH host alias.

- Repo lives at `~/code/feilian-agent`; push it with
  `rsync -az --delete --exclude target/ --exclude .git/ --exclude internal/ ./ "$FEILIAN_LINUX_HOST:~/code/feilian-agent/"`.
- Toolchain: rustup, minimal profile, 1.100.1 (matches `rust-toolchain.toml`).
- **Network is high latency with packet loss** (RTT ~250 ms to 1.1.1.1, ~4.4 MB/s
  bulk). Direct `cargo fetch` is painfully slow; prefix builds with the LAN proxy:
  `export https_proxy=http://<proxy>:<port> http_proxy=http://<proxy>:<port>` (crates.io is not always
reachable from a home lab box).
  That proxy only exists while the Mac is on the same network.
- Build with `-j 2`: 3.6 GB total RAM, and the linker is the peak consumer.
- `bubblewrap 0.12.0` is installed and unprivileged user namespaces work, so the
  Linux sandbox tests run for real there (`cargo test -p feilian-exec`).

## Local-only material

`internal/` is ignored by git and never referenced by the build, tests, or docs — a fresh clone
does not have it. Put business notes, customer details, and non-public drafts there.

## To do

- Re-run `just deny` after M0 pulls in the codex crates, then tighten the allowlist against the real
  dependency tree.
- Add a sandbox smoke test that fails CI when `get_platform_sandbox()` returns `None` — currently
  there is nothing to test yet.
- Checks codex has that we lack (e.g. `cargo-shear` for unused dependencies) get added once the
  crate count justifies them.
