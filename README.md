# 🪶 Feilian Agent (`feilian`)

**English** | [简体中文](README.zh-CN.md)

**A fast, security-first personal AI agent in a single Rust binary for macOS and Linux.**  
*One daemon, three doors — Web UI, Terminal TUI, and IM bots (Feishu / Telegram) sharing the exact same conversation authority.* 🚪✨

---

## ✨ Key Features

- **⚡ Single-Binary Daemon + Thin Clients (`feilian serve`)**  
  The daemon owns all SQLite state (`state.db` + FTS5 full-text search) over local Unix domain sockets (`0600`, peer-credential checked). Switch seamlessly between Web, TUI, and IM on the exact same session.
- **🌐 Embedded Loopback Web Workspace (`feilian-web`)**  
  Two-island Vite + React + TypeScript SPA compiled straight into the binary via `include_dir!`. Features bilingual UI (`中文` / `English`), light/dark/system themes, a 4-step Setup Wizard, structured expandable tool call terminal/diff cards, and session deletion. Binds strictly to loopback (`127.0.0.1` / `::1`) behind TLS reverse proxy [Pingclair](https://github.com/dorianverlaine/pingclair) + local Cloudflare Access JWT (`RS256`/`ES256` JWKS) + Same-Origin & CSRF verification.
- **💬 Outbound IM Gateways (`feilian-im`)**  
  - **Feishu / Lark**: WebSocket long connection (no inbound port), CardKit streaming cards, typing indicator reaction, interactive approval buttons with fail-closed TTL timeouts, DM pairing, and `#new` topic isolation.  
  - **Telegram**: Long polling, instant `👀` receipt reactions, forum topic threads, inline approval keyboards, and local media staging.
- **🔐 Fail-Closed OS Sandboxing (`feilian-exec`, `feilian-netstack`, `feilian-network`)**  
  No sandbox, no execution. Uses native macOS Seatbelt (`sandbox-exec`) and Linux `bwrap` + unprivileged user namespaces + seccomp syscall denylist. Child processes have isolated filesystem roots and optional domain allowlist egress proxying (`[sandbox.egress]`) with a user-space TCP relay on Linux.
- **🛡️ Layered Approvals & Auto Review (`feilian-approval`)**  
  Quote-aware shell parser + deterministic prefix allow/deny rules + prompt-injection tagging (`<tool_output>`) + optional Auto Judge review. Unattended IM and cron sessions never hang waiting for interactive human taps.
- **🧠 Persistent Memory & Portable Skills (`feilian-memory`, `feilian-skills`)**  
  Bounded `USER.md` & `MEMORY.md` SQLite mirrors gated by secret/threat scanners, plus `SKILL.md` (`agentskills.io`-compatible) discovery and per-skill prompt controls.
- **🔌 Multi-Wire Providers (`feilian-provider`)**  
  Native adapters for `chat_completions` (DeepSeek, OpenRouter, compatible endpoints), `responses` (OpenAI), and `anthropic_messages`, with OS keychain secret storage (`secrets.env` fallback).
- **🩺 Local-First Diagnostics (`feilian logs`, `feilian doctor`)**  
  Zero telemetry and zero automatic crash uploads. Structured `tracing` rolling logs stay on disk (`<FEILIAN_HOME>/logs/`).

---

## 🏗️ Workspace Architecture

Dependencies flow strictly one way (`cli → gateway → core → {provider, tools, store, exec}`), with `feilian-protocol` at layer 0:

```text
crates/
├── feilian-protocol   # Single JSON-RPC / event wire contract
├── feilian-config     # Layered TOML config, profiles, FEILIAN_HOME, secrets
├── feilian-store      # SQLite + FTS5 repositories & numbered migrations
├── feilian-provider   # chat_completions / responses / anthropic_messages wires
├── feilian-exec       # Native macOS Seatbelt & Linux bwrap + seccomp sandbox
├── feilian-netstack   # Linux user-space TCP relay for egress proxy isolation
├── feilian-network    # Domain allow/deny egress proxy policy
├── feilian-approval   # Quote-aware shell parser, prefix rules & approval modes
├── feilian-prompts    # External Markdown system prompts with snapshot tests
├── feilian-skills     # SKILL.md discovery, parsing & indexing
├── feilian-memory     # Bounded USER.md / MEMORY.md sync & threat scanner
├── feilian-tools      # Built-in tool registry (shell, files, search, web, subagents)
├── feilian-core       # Turn loop, batching, compaction & lifecycle hooks
├── feilian-gateway    # Session authority daemon, broadcast, subagents & RPCs
├── feilian-client     # Async UDS RPC client
├── feilian-im         # Feishu & Telegram IM gateway adapters
├── feilian-web        # Loopback Axum server, Access JWT/CSRF & embedded SPA
├── feilian-tui        # Terminal UI client (ratatui)
└── feilian-cli        # `feilian` single binary CLI entry point
web/                   # Vite + React + TypeScript frontend source & built dist/
```

---

## 🚀 Quick Start

### Prerequisites

- **Rust** `1.100.1` (pinned in [rust-toolchain.toml](rust-toolchain.toml))
- **Node 24 + pnpm 10+** (only needed when rebuilding `web/`) & [`just`](https://github.com/casey/just)
- **Linux only**: `bubblewrap` (`bwrap`) with unprivileged user namespaces enabled

### Build from Source

```bash
cargo build --release --bin feilian
# Optional: rebuild embedded Web SPA assets into web/dist/
just web-build
```

### Launch Locally with Web Setup Wizard

You can configure everything interactively in the browser without hand-editing TOML files:

```bash
# Local loopback preview mode (bypasses Cloudflare Access JWT on localhost only)
FEILIAN_WEB_ENABLED=1 FEILIAN_WEB_INSECURE=1 ./target/release/feilian serve
```

Then open **http://127.0.0.1:8080/** — open the bottom-left user menu → **Setup Wizard** to pick your provider (`DeepSeek`, `OpenRouter`, `OpenAI`, `Anthropic`, or custom endpoint), paste your write-only API key, tune persona/safety settings, and optionally enable Feishu or Telegram.

### Common CLI Commands

```bash
feilian                      # Launch TUI (auto-starts daemon if needed)
feilian run "git status"     # Run one non-interactive headless turn
feilian doctor               # Check sandbox availability, config, Web, IM & crashes
feilian logs -f              # Tail local rolling daemon logs

feilian web setup            # Save [web] loopback settings to config.toml
feilian web pingclair --domain chat.example.com  # Print Pingclairfile snippet

feilian im setup feishu      # Guided Feishu app credentials & pairing setup
feilian im setup telegram    # Guided Telegram bot token & pairing setup
feilian im approve <platform> <CODE>             # Approve DM pairing request
```

---

## 🛠️ Development & Verification

```bash
just fmt           # Format Rust workspace
just ci            # fmt-check + clippy (-D warnings) + boundary checks + nextest
just test-cargo    # Run standard cargo test suite across workspace
just web-build     # Install & build Vite SPA into web/dist/
just web-dev       # Run Vite dev server (proxies /api to 127.0.0.1:8080)
just deny          # cargo-deny advisories, licenses, bans & sources check
just verify-linux  # Sync workspace to Linux host & verify clippy + bwrap/seccomp tests
```

---

## 🗺️ Roadmap

| Milestone | Scope | Status |
|---|---|---|
| **M0–M2** | Sandbox, SQLite + FTS5 store, LLM wires, tools, approvals, prompts, TUI, skills, memory & compaction | ✅ Complete |
| **M3** | Parallel subagents (`delegate_task`), multi-client session broadcast, steer/redirect/interrupt & hooks | ✅ Complete |
| **M4** | Feishu WebSocket gateway, streaming CardKit updates & card approval prompts | ✅ Complete |
| **M5** | Telegram Bot adapter (`👀` instant reaction, forum topics, inline keyboards & media staging) | ✅ Complete |
| **M6** | Loopback Web UI (`feilian-web` + Vite React SPA), Pingclair + Cloudflare Access JWT, CSRF & Setup Wizard | ✅ Complete |
| **M7** | Unattended `cron` scheduler, `cronjob` tool & IM / local delivery targets | 🚧 Next |
| **M8** | Memory curation depth (idle curation, before/after audit log & archive restore) | 📋 Planned |

---

## 📚 Documentation

| Document | Contents |
|---|---|
| [docs/architecture.md](docs/architecture.md) | System architecture, decisions (`D1`–`D12`), security model & milestones |
| [docs/web.md](docs/web.md) | Loopback Web SPA design, Pingclair deployment, Cloudflare Access JWT & CSRF |
| [docs/im-gateway.md](docs/im-gateway.md) | Feishu & Telegram adapter architecture, pairing, streaming & approvals |
| [docs/security-alignment.md](docs/security-alignment.md) | Sandbox policy, credential handling, egress control & gap tracking |
| [docs/prompts.md](docs/prompts.md) | System prompt assembly, trust levels & snapshot tests |
| [docs/toolchain.md](docs/toolchain.md) | Rust toolchain pins, lint configuration & CI setup |
| [docs/releasing.md](docs/releasing.md) | Release tagging, packaging & checksums |
| [AGENTS.md](AGENTS.md) | Repository invariants and engineering conventions |

---

## 📄 License

Licensed under the **Apache License, Version 2.0**. See [LICENSE](LICENSE) for details.
