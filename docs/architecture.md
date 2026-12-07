# Feilian Agent — Architecture (v0 draft)

> Status: **active — M0/M1 complete, M2 in progress**. Open items in §19.
> Last updated: 2026-12-07

## 1. Positioning

A personal AI agent whose point of entry is the place you already are: a phone IM, a web page, or a
terminal. One daemon, three doors, the same conversation.

The interaction model — tool loop, permission decisions, prompt structure — follows **Claude
Code**, because that is the part that has been battle-tested by a mass of developers. The
cross-session parts — memory, scheduling, channel adapters — follow **hermes-agent**, because
Claude Code does not have them.

Single binary, macOS and Linux, published as a free-standing daemon that an IM client can reach.

## 2. Decisions

| # | Decision | Outcome |
|---|---|---|
| D1 | codex reuse | **Reference, not dependency.** Codex informs our sandbox policy vocabulary, tool definition shape, and event model; `feilian-exec` implements the sandbox itself (ADR 0001). No codex crate is linked |
| D2 | Product shape | **daemon + thin clients**; the daemon is the single session authority |
| D3 | v1 scope | Session persistence + FTS, skills, memory **with curation**, parallel subagents, cron, IM gateway, web chat |
| D4 | Priorities | Single-binary distribution / performance, security isolation, public product |
| D5 | IM platforms | **Feishu first, then Telegram**; DingTalk, WeCom and QQ are deferred. No personal WeChat |
| D6 | Model access | OpenAI Responses, OpenAI-compatible (Chinese vendors + OpenRouter), Anthropic |
| D7 | License | Apache-2.0 |
| D8 | Deployment | Daemon on a VPS. Local clients over UDS; IM over **outbound** long connections (no inbound port); the web app is the only inbound surface and sits behind **Cloudflare Access** (see §15) |
| D10 | Feature source | **Claude Code is the reference for flow, tools, prompts and permissions.** hermes is the reference only for cross-session memory, scheduling and channel adapters |
| D11 | Memory | hermes-style: persistent notes, search over past sessions, a user profile, **and automatic curation** |
| D12 | Front ends | **Web is the主 surface** (chat + settings); TUI for people already in a terminal; IM (Feishu, Telegram) for everything else. One session, three doors |
| D9 | Branding | `feilian` / 飞廉 (binary name `feilian`, home `~/.feilian/`) |

## 3. Process model

```
+------------------- clients (thin) ------------------+
|  feilian tui            feilian run (one-shot)       |
|  future: macOS desktop / web / mobile                |
+----------------------+-------------------------------+
                       | JSON-RPC 2.0 over UDS (default, local)
                       | same protocol over WebSocket (remote, opt-in)
+----------------------v-------------------------------+
|                    feiliand                          |
|  +-----------+  +-----------+  +------------------+  |
|  | gateway   |  | scheduler |  | IM adapters      |  |
|  |(authority)|  |  (cron)   |  | (telegram, ...)  |  |
|  +-----+-----+  +-----+-----+  +--------+---------+  |
|        +--------------+-----------------+             |
|                 session authority                     |
|  +-------------------------------------------------+  |
|  | core: turn loop / context / tools               |  |
|  +------+---------------------------+--------------+  |
|  +------v--------+     +------------v-------------+   |
|  | store (SQLite)|     | exec: codex sandbox      |   |
|  +---------------+     +--------------------------+   |
+-------------------------------------------------------+
```

- **One binary, multiple roles.** `feilian serve` runs the daemon; `feilian tui`, `feilian run`,
  `feilian sessions`, and `feilian prompt` connect as thin clients (auto-spawning the daemon if the
  UDS is not alive).
- **No external sandbox helper binary.** `feilian-exec` invokes `/usr/bin/sandbox-exec` on macOS and
  `bwrap` on Linux directly (ADR 0001), preserving the single-file distribution promise.
- **The daemon is the only writer.** Clients never touch SQLite. On reconnect, events are replayed
  from a sequence number (§5.3).

## 4. Crates

| Crate | Responsibility | M0 |
|---|---|---|
| `feilian-protocol` | RPC methods, events, DTOs; single contract source, later exported to TS via `ts-rs` | yes |
| `feilian-config` | Layered config (CLI > env > `config.toml` > defaults), profiles, `FEILIAN_HOME` | yes |
| `feilian-store` | SQLite (bundled rusqlite) + FTS5; repositories for sessions/messages/tool calls/skills/memory/cron | yes |
| `feilian-provider` | LLM access: `chat_completions`, `responses`, `anthropic_messages` with retries & usage | yes |
| `feilian-core` | Turn state machine, context assembly and compaction, orchestration, interruption | yes |
| `feilian-exec` | Sandboxed execution: native macOS Seatbelt (`sandbox-exec`) and Linux `bwrap` launchers, timeouts, kill-on-drop | yes |
| `feilian-approval` | Deterministic rule table, shell syntax guards, approval decision classification | yes |
| `feilian-prompts` | File-based prompt templates, static/dynamic prefix boundary, variant and snapshot tests | yes |
| `feilian-tools` | Tool registry and built-in tools | yes |
| `feilian-skills` | `SKILL.md` parsing/discovery/indexing, agentskills.io compatible | M2 |
| `feilian-memory` | `MEMORY.md` / `USER.md` mirror sync, threat/secret scanner, character budgets | yes |
| `feilian-gateway` | Daemon: session authority, UDS RPC + multi-client broadcast, reviewer, subagents, hooks | yes |
| `feilian-client` | Shared async UDS protocol client (`subscribe`, `steer`, `redirect`, `compact`) | yes |
| `feilian-im` | IM adapter trait and per-platform implementations (`docs/im-gateway.md`) | M4 |
| `feilian-tui` | ratatui client (slash commands, session picker, live steer/interrupt) | yes |
| `feilian-cli` | `feilian` binary entry (serve/tui/run/config) | yes |

Dependency direction is one-way: `cli → gateway → core → {provider, tools, store, exec}`.
`protocol` is depended on by everything and depends on nothing.

## 5. Agent loop

### 5.1 Turn state machine

```
Idle → Preflight (budget check; compact if over threshold)
     → BuildRequest (system prompt + tools + history)
     → Sampling (streaming, interruptible)
     → tool calls? --no--> Finalize (persist + notify)
            | yes
            v
     Approval (per policy; may block on a client)
     → ExecuteBatch (parallel, bounded by concurrency/timeout)
     → AppendResults (ResponseItem::FunctionCallOutput)
     → back to Sampling
```

`max_steps` defaults to 100 (hermes uses 500, which is too loose). Every step is persisted, so a
crash is recoverable.

### 5.2 Interruption (hermes semantics)

| Operation | Behavior |
|---|---|
| `interrupt` | Cancel the in-flight model request and running tools (SIGTERM, then SIGKILL on timeout); end the turn |
| `steer` | Do not interrupt; after the current tool batch, inject as a separate user row |
| `redirect` | Cancel only the sampling request; record `assistant(placeholder) → user(correction)` to keep role alternation and prefix stability |

### 5.3 Events and replay

Every session keeps a monotonically increasing `seq`; events are stored in the `events` table.
`SessionEvents { from_seq }` replays from any point. This is what makes "multiple clients at once"
and "resume after disconnect" work — and why a desktop client later needs no rework.

Implemented in M1: the daemon publishes every event to the replay log **before** pushing it to the
socket, so anything a client saw live can also be replayed. Writes are serialized by a single writer
task per connection rather than a mutex held across `await`.

## 6. Tool layer

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn def(&self) -> ToolDefinition;              // reuses codex-tools structure
    async fn call(&self, ctx: &ToolCtx, args: JsonValue) -> Result<ToolOutput>;
    fn available(&self, ctx: &ToolCtx) -> bool;   // codex's check_fn equivalent
}
```

**v1 tool list (cap 15)**: `exec_command`, `read_file`, `write_file`, `edit_file`,
`search_files`, `web_search`, `fetch_url`, `update_plan`, `skills_list`, `skill_view`,
`skill_manage`, `memory`, `session_search`, `delegate_task`, `cronjob`.

Rule learned from hermes: **fewer core tools**. Complex capability ships as a CLI command + skill,
not as a core tool — each tool rides along in every request's `tools[]` and costs tokens.

## 7. Execution and sandboxing

### 7.1 Policy

We deserialize codex's `SandboxPolicy` directly (`danger-full-access` / `read-only` /
`workspace-write` / `external-sandbox`).

| Scenario | Default policy | Network |
|---|---|---|
| `exec_command` (interactive) | `workspace-write` | off |
| file writes / `edit_file` | `workspace-write` | — |
| `web_search` / `fetch_url` | in-process, unsandboxed | on |
| explicit `/yolo` | `danger-full-access` | on |
| **unattended (cron / IM)** | `workspace-write` | off, **and no interactive approval** |

### 7.2 Approval

Default `AskForApproval::OnRequest`; optionally `unless-trusted` or `never`. Approval requests are
emitted as events to the originating client and answered with `ReviewDecision`. **Unattended paths
have no interactive approval** — dangerous commands are rejected and recorded. Proceeding because
nobody answered is a security incident by design, not a fallback.

execpolicy reuses `codex-execpolicy`'s Starlark prefix rules, including "allow once, persist as a
rule".

### 7.3 Implementation

`feilian-exec` builds the launcher itself (ADR 0001):

| Platform | Launcher | Enforcement |
|---|---|---|
| macOS | `/usr/bin/sandbox-exec -p <profile>` | Seatbelt, profile derived from codex's `.sbpl` (Apache-2.0, attributed) |
| Linux | `bwrap` | `/` read-only, workspace bind-mounted writable, fresh `/tmp`, `--unshare-net` |

No second binary and no arg0 helper trick. A missing launcher (`sandbox-exec`, or `bwrap` and
usable user namespaces) is a hard error, not a fallback.

Enforcement is proven by tests, not assumed: a write outside the workspace must fail **and** the
same command must succeed unsandboxed. Without the control, a broken path looks identical to a
working sandbox.

## 8. Model access

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    async fn stream(&self, req: LlmRequest, cancel: CancellationToken)
        -> Result<BoxStream<'static, ProviderEvent>>;
}
pub enum ProviderEvent { TextDelta(..), ReasoningDelta(..), ToolCallDelta(..), Usage(..), Done(..) }
```

Three wires: `responses` (OpenAI Responses API, same as codex), `chat_completions` (OpenAI-
compatible: DeepSeek / OpenRouter / Qwen / Kimi / GLM), `anthropic_messages`.

First-wave coverage (D6):

| Provider | Wire | Notes |
|---|---|---|
| OpenAI | `responses` | Best tool-calling/reasoning compatibility, same as codex |
| DeepSeek / Qwen / Kimi / GLM | `chat_completions` | Availability and price in China |
| OpenRouter | `chat_completions` | Same wire, different base_url/model — **no new adapter** |
| Anthropic | `anthropic_messages` | Strong tool use, separate wire, last to land |

Required: streaming tool-call delta assembly (aggregate fragments by `tool_call_id`), retry with
backoff, rate limiting, timeouts, usage accounting.

## 9. Context management

Order follows hermes: **prune old tool results first (no LLM call) → pick a compaction boundary →
generate a structured summary with an auxiliary model**. Default trigger at 50% of the model
context window. **Compaction is the only operation allowed to break the cache prefix**; everything
else waits for the next session.

## 10. Persistence

`FEILIAN_HOME` (default `~/.feilian/`), database `state.db`:

| Table | Key columns |
|---|---|
| `sessions` | id, title, cwd, provider, model, parent_id (subagent lineage), archived, created_at |
| `messages` | id, session_id, seq, role, content_json, tokens, created_at |
| `tool_calls` | id, message_id, name, args_json, result_json, status, started_at, ended_at |
| `compactions` | id, session_id, from_seq, to_seq, summary |
| `events` | session_id, seq, payload_json (for replay) |
| `skills` | name, path, description, frontmatter_json, enabled |
| `memories` | scope, key, content, updated_at |
| `cron_jobs` | id, name, rrule, prompt, target_json, next_run_at, enabled |
| `session_plans` | session_id, plan_json, updated_at |

`messages_fts`: FTS5 virtual table backing `session_search`.

## 11. Skills and memory

- Skills: `SKILL.md` + YAML frontmatter under `~/.feilian/skills/<name>/`, agentskills.io
  compatible. `skills_list`, `skill_view`, and `skill_manage` cover discovery, progressive
  disclosure (including `references/`, `scripts/`, `templates/`, `assets/`), and security-scanned
  create/edit/patch/toggle/delete. Prompt index descriptions shrink-to-fit within 1% of the context
  window before degrading gracefully to names only.
- Memory: persistent notes in two scopes (`user`: who they are, `memory`: feedback/project/reference
  learned across sessions), backed by SQLite, mirrored atomically (`0600`) to `MEMORY.md` /
  `USER.md`, bounded by character/line limits (`2200` / `1375` chars, `200` lines), and screened at
  write time for prompt injection, invisible unicode, shell pipes, and credential leaks.
- **Curation is in** (D11): scheduled idle curation (M4+) reviews recent sessions and proposes merges
  while logging every curation action and preserving recoverable history.

## 12. Subagents

In-process `tokio::spawn` via `delegate_task` (`Explore`, `Plan`, `general-purpose`). Each subagent
is a separate SQLite session (`parent_id` lineage, persisted depth limit `<= 2`), restricted toolset
(`Explore` and `Plan` disallow writes/edits and enforce strict read-only shell classification),
headless `DontAsk` permissions, parent interrupt propagation, and concise summary return.

## 13. Scheduled tasks

`cron_jobs` table + in-memory scheduler, `rrule` parsing. At-most-once: advance `next_run_at`
before dispatch. Delivery targets: local client / IM. Bounded retries; a watchdog catches runs that
drift.

## 14. IM gateway

```rust
#[async_trait]
pub trait ImAdapter {
    async fn run(&self, sink: EventSink, ctx: AdapterCtx) -> Result<()>;
    async fn send(&self, msg: Outbound) -> Result<()>;
}
```

Adapters handle ingress/egress only; session binding, approval, and rate limiting live in the
gateway.

Platforms and transport (D5), in build order:

| Platform | Transport | Notes |
|---|---|---|
| **Feishu / Lark** | Official open platform, **outbound WebSocket** | First: no inbound port, no domain, no certificate — a VPS dials out. Approval arrives as a card with buttons |
| **Telegram** | Bot API long polling | Second: proves the adapter trait carries a second platform without special cases |
| DingTalk / WeCom / QQ | Stream mode / callback / Bot API v2 | Detailed design in [`docs/im-gateway.md`](im-gateway.md) |

One rule for every adapter: **the daemon dials out, it never listens** (with an explicit
loopback-only HTTPS bridge option when Enterprise WeCom requires webhooks). That keeps the
default deployment story to "a VPS or home host with no inbound ports except the web chat".

The unattended approval downgrade (§7.2) matters most on IM: no interactive approval, dangerous
commands rejected outright. Full transport, streaming, pairing, and thread-binding specs live in
[`docs/im-gateway.md`](im-gateway.md).

## 15. Clients

Design for the web surface lives in [`docs/web.md`](web.md).

Three doors, one conversation. The web app is the primary one: settings, skills, memory and
scheduled tasks cannot be managed from a chat window, and most users will never open a terminal.

### Web (primary)

| Page | Purpose |
|---|---|
| Chat | Same session the TUI and IM see; SSE for streamed tokens |
| Settings | Providers and keys, default model, approval mode, compaction threshold |
| Skills | Enable/disable, read the body |
| Memory | Notes, **curation history with before/after**, restore an archived note |
| Scheduled tasks | List, create, choose a delivery target |

Transport: an embedded HTTP server (axum) serving an **embedded SPA** — Vite output compiled into
the binary with `include_dir`, so the single-file promise holds. The SPA speaks the existing
`feilian-protocol` over one WebSocket: no second API to keep in sync, and reconnect is a replay
rather than a reload.

**Auth is Cloudflare Access**, and that only works if all three of these hold:

1. The origin is not directly reachable: Cloudflare Tunnel dials out, and the daemon binds loopback
   behind Pingclair, which is the only public listener.
2. The daemon **verifies the `Cf-Access-Jwt-Assertion` header** against Cloudflare's JWKS (aud, iss,
   exp). Passing through the edge does not make a request trustworthy.
3. State-changing requests carry CSRF protection, because the settings page can change API keys.

Skipping 2 is the common mistake: it looks protected and is not.

### TUI

For people already in a terminal: same RPC contract, approvals inline, no settings. Deliberately
second-class — it is not the surface the product is designed around.

### IM (Feishu, then Telegram)

Dial-out adapters (§14). Approvals arrive as cards with buttons; a message that needs a decision
never silently waits.

## 16. Security model

1. Sandbox denies network by default; default policy is `workspace-write`.
2. Secrets in the OS keychain (`keyring` crate); `.env` only as a fallback.
3. UDS permissions `0600` plus peer credential checks (`SO_PEERCRED` / `LOCAL_PEERCRED`).
4. **The web chat is the only inbound surface.** IM adapters dial out; the daemon never listens for
   them. The web listener therefore needs its own auth (a token issued at first run, stored like a
   secret) and must refuse to start without one.
5. Memory and skill writes pass a threat scan before landing.
6. Unattended sessions never use interactive approval (§7.2).
7. Telemetry off by default and opt-in only.

## 17. Milestones

Order follows the product: the IM door is the reason the project exists.

| Stage | Contents | Acceptance |
|---|---|---|
| **M0–M2** ✅ | Sandbox, store, provider, turn loop, tools, approval, prompts, TUI, memory notes, compaction | Done; verified on both platforms and against live models |
| **M3** 🟡 | Subagents (`delegate_task`), multi-client broadcast | Two clients watch one session; a child agent returns a summary |
| **M4** | **Feishu adapter over a long connection**: message → turn → tools → streamed reply → card approval | A conversation in Feishu completes a task with a tool call, and a destructive command waits for a card tap |
| **M5** | Telegram adapter | The same adapter trait carries a second platform without special cases |
| **M6** | Web chat + auth | A browser session joins a conversation the TUI started |
| **M7** | cron delivery | A scheduled task runs unattended and posts its result to IM |
| **M8** | Memory depth: session search tool, user profile, curation | Curation actions appear in the transcript; an archived note can be restored |

## 18. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| codex is a git dependency at `0.0.0` with no semver | Upgrades break us | Pin `rev` + `Cargo.lock`; `feilian-exec` is the isolation layer, swap to our own sandbox if needed |
| Heavy build (1,519 packages); linux-box has 3GB | Slow Linux iteration | `-j1` + `lld`; develop on macOS, run integration tests on linux-box; add RAM if needed |
| Linux needs `bwrap` and user namespaces | Unusable on some distros | Startup self-check with an explicit error; never degrade silently |
| macOS `sandbox-exec` may eventually be removed by Apple | Sandbox lost | Contained inside `feilian-exec`; fallback to EndpointSecurity/containers |
| Chinese IM platforms are semi-open/private protocols | High adapter cost | Prefer official Bot/Webhook/Stream modes; personal WeChat excluded |
| Publicly exposed daemon | Auth bypass | UDS only by default; remote requires explicit opt-in + token |

## 19. Open items

Decided on 2026-12-07: D1–D9 (§2).

Not blocking M2:

- **i18n**: public product may need zh-CN / en. Hermes' five-level fallback is a cautionary tale;
  at most two locales.
- **Telemetry**: off by default is non-negotiable; whether to offer opt-in anonymous metrics is open.
