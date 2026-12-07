# feilian-agent

Feilian Agent — a local AI agent for macOS and Linux, written in Rust.

Design follows [hermes-agent](https://github.com/NousResearch/hermes-agent) for features and
process model; code execution and sandboxing reuse foundation crates from
[codex](https://github.com/openai/codex).

## Documentation

| Document | Contents |
|---|---|
| [docs/architecture.md](docs/architecture.md) | Architecture draft, decisions, milestones, risks |
| [docs/toolchain.md](docs/toolchain.md) | Toolchain conventions and where they differ from codex |
| [docs/prompts.md](docs/prompts.md) | Prompt files, trust levels, snapshots, debug command |
| [docs/research/hermes-agent.md](docs/research/hermes-agent.md) | hermes-agent architecture study |
| [docs/research/codex.md](docs/research/codex.md) | codex reuse feasibility study |
| [AGENTS.md](AGENTS.md) | Rules for agents and contributors working in this repo |

## Status

Architecture stage; M0 has not started. Stack: Rust 2024 / tokio / rusqlite / ratatui.

## Development

```bash
just ci      # fmt-check + clippy + test
just build   # debug build
```

## License

Apache-2.0. See [LICENSE](LICENSE).
