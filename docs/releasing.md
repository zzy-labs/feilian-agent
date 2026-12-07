# Releasing

The process is modelled on the reference implementation's (`openai/codex`): the
version in the repository is a placeholder, and a release is a tag whose version must
agree with `Cargo.toml`.

## The version is `0.0.0` between releases

`crates/*/Cargo.toml` take the workspace version, which is pinned to `0.0.0`. That is
deliberate: a build from `main` must never claim to be a release. `feilian --version`
prints `0.0.0` and that is the correct answer for anything not cut from a tag.

## Cutting a release

1. Bump the workspace `version` in `Cargo.toml` (and the `version` pins in
   `[workspace.dependencies]`, which exist so cargo-deny does not see a wildcard) to
   the version being released. Commit it.
2. Tag the commit: `git tag feilian-vX.Y.Z && git push origin feilian-vX.Y.Z`.
3. CI validates that the tag matches `Cargo.toml` before it builds anything. A tag
   that disagrees fails in the first job, so a mismatch costs a minute rather than a
   half-built release.
4. CI builds the binaries per target, signs and notarizes the macOS ones, and
   attaches the artifacts to the GitHub release for that tag.

Any change that breaks the wire protocol bumps `PROTOCOL_VERSION` in the same release
and is called out in the release notes; clients are expected to refuse a mismatch
rather than guess.

## What is intentionally not automated yet

- **Publishing to package managers** (Homebrew, cargo, apt). Each carries a review
  process and a maintenance promise; neither belongs before the first public release.
- **Changelog generation.** Until the commit history is stable enough to group, the
  release notes are written by hand from `git log --oneline`.
- **Nightly or rolling builds.** Every untagged binary is a support question.

## Platform notes

- macOS: signing and notarization need an Apple Developer identity and a keychain
  profile in CI. A keychain-backed binary also has a stable signature, which matters
  for the secret store: an unsigned rebuild looks like a different program to the OS
  and re-prompts for keychain access.
- Linux: static-ish binaries or a glibc floor stated in the release notes. We do not
  build musl variants until someone asks.
