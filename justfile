# Daily driver commands. Install `just` via `brew install just` or `cargo install just`.
# Recipe names (fmt / clippy / test / ci) intentionally match codex's justfile.

set working-directory := "."

# Deep recursive parsing (JSON / patch) needs a bigger stack; codex uses the same 8 MiB.
rust_min_stack := "8388608"
export RUST_MIN_STACK := rust_min_stack

# List recipes
help:
    @just --list

# Install dev tooling (once)
install-tools:
    cargo install --locked cargo-nextest cargo-deny

# Format
fmt:
    cargo fmt --all

# Check formatting without modifying files (CI)
fmt-check:
    cargo fmt --all -- --check

# Type-check everything including tests and examples
check:
    cargo check --workspace --all-targets

# Lint; any warning is an error
clippy *args:
    cargo clippy --workspace --all-targets -- -D warnings {{args}}

# Auto-fix applicable lints
fix *args:
    cargo clippy --fix --allow-dirty --workspace --all-targets {{args}}

# Cross-check the Linux code path from macOS. Catches cfg(target_os) breakage
# that the local build cannot see. Needs `rustup target add x86_64-unknown-linux-gnu`.
check-linux:
    cargo clippy --target x86_64-unknown-linux-gnu --workspace --all-targets -- -D warnings

# Sync to the Linux box and run the gate there. Anything under
# `#[cfg(target_os = "linux")]` is invisible to the local macOS build, so lint
# and test failures in it can only be found here. Run before pushing.
verify-linux:
    rsync -az --delete --exclude 'target/' --exclude '.git/' --exclude 'internal/' --exclude 'web/node_modules/' -e ssh ./ "$FEILIAN_LINUX_HOST:~/code/feilian-agent/"
    ssh "$FEILIAN_LINUX_HOST" 'cd ~/code/feilian-agent && export PATH="$HOME/.cargo/bin:$PATH" && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace -j 2'

# Tests (nextest preferred)
test *args:
    cargo nextest run --no-fail-fast {{args}}

# Fallback when nextest is not installed
test-cargo *args:
    cargo test --workspace {{args}}

# License and advisory checks
deny:
    cargo deny check

# Structural checks that cargo/clippy cannot express (same script CI runs)
repo-checks:
    python3 .github/scripts/verify_boundaries.py
    python3 .github/scripts/check_secrets.py

# Pre-commit gate: format + lint + structural + test
ci: fmt-check clippy repo-checks test

# Debug build
build:
    cargo build --workspace

# Build the embedded Vite React SPA under web/dist/.
#
# The bundle is embedded with include_dir! at *compile* time, so a rebuild of the SPA
# without a rebuild of the binary leaves the daemon serving the previous UI — which
# looks like "my frontend fix did nothing". Rebuilding here makes that impossible.
web-build:
    pnpm --dir web install --frozen-lockfile && pnpm --dir web build
    cargo build -p feilian-cli

# Run the Vite dev server (proxies /api to loopback daemon)
web-dev:
    pnpm --dir web dev

# Release build
build-release:
    cargo build --workspace --release

# Run the CLI
run *args:
    cargo run -- {{args}}

# Start the daemon
serve *args:
    cargo run -- serve {{args}}

# Build and open docs
doc:
    cargo doc --workspace --no-deps --open
