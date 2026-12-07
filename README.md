# feilian-agent

Feilian Agent — a local AI agent for macOS and Linux, written in Rust.

Design follows [hermes-agent](https://github.com/NousResearch/hermes-agent) for features and
process model and [codex](https://github.com/openai/codex) for sandbox semantics and Rust
engineering conventions (ADR 0001).

## Documentation

| Document | Contents |
|---|---|
| [docs/architecture.md](docs/architecture.md) | Architecture draft, decisions, milestones, risks |
| [docs/toolchain.md](docs/toolchain.md) | Toolchain conventions and where they differ from codex |
| [docs/prompts.md](docs/prompts.md) | Prompt files, trust levels, snapshots, debug command |
| [docs/im-gateway.md](docs/im-gateway.md) | IM gateway architecture: Telegram Bot and China platforms (Feishu, DingTalk, WeCom, QQ) |
| [docs/research/hermes-agent.md](docs/research/hermes-agent.md) | hermes-agent architecture study |
| [docs/research/codex.md](docs/research/codex.md) | codex reuse feasibility study |
| [AGENTS.md](AGENTS.md) | Rules for agents and contributors working in this repo |

## Status

M0–M5 are complete (sandbox, store, providers, turn loop, tools, skills, memory, subagents, broadcast, Feishu IM outbound WS + CardKit v1, and Telegram IM long polling + reactions/topics/inline keyboards); ready for M6 (Web + Cloudflare Access). Stack: Rust 2024 / tokio / rusqlite / ratatui.

## Development

```bash
just ci      # fmt-check + clippy + test
just build   # debug build
```

## License

Apache-2.0. See [LICENSE](LICENSE).
