# Feilian Agent — Architecture (v0 draft)

> Status: **active — M0–M6 complete, ready for M7**. Open items in §19.
> Last updated: 2026-12-08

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
| D5 | IM platforms | **Feishu / Lark and Telegram** (outbound-only transports). No personal WeChat |
| D6 | Model access | OpenAI Responses, OpenAI-compatible (Chinese vendors + OpenRouter), Anthropic, Google AI Studio (`gemini`) |
| D7 | License | Apache-2.0 |
| D8 | Deployment | Daemon on a VPS. Local clients over UDS; IM over **outbound** long connections (no inbound port); the web app is the only inbound surface and sits behind **Cloudflare Access** (see §15) |
| D10 | Feature source | **Claude Code is the reference for flow, tools, prompts and permissions.** hermes is the reference only for cross-session memory, scheduling and channel adapters |
| D11 | Memory | hermes-style: persistent notes, search over past sessions, a user profile, **and automatic curation** |
| D12 | Front ends | **Web is the primary surface** (chat + settings); TUI for people already in a terminal; IM (Feishu, Telegram) for everything else. One session, three doors |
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
| `feilian-provider` | LLM access: `chat_completions`, `responses`, `anthropic_messages`, `gemini` with retries, multimodal media & usage | yes |
| `feilian-core` | Turn state machine, context assembly and compaction, orchestration, interruption | yes |
| `feilian-exec` | Sandboxed execution: native macOS Seatbelt (`sandbox-exec`) and Linux `bwrap` launchers, timeouts, kill-on-drop | yes |
| `feilian-approval` | Deterministic rule table, shell syntax guards, approval decision classification | yes |
| `feilian-prompts` | File-based prompt templates, static/dynamic prefix boundary, variant and snapshot tests | yes |
| `feilian-tools` | Tool registry and built-in tools | yes |
| `feilian-skills` | `SKILL.md` parsing/discovery/indexing, agentskills.io compatible | yes |
| `feilian-memory` | `MEMORY.md` / `USER.md` mirror sync, threat/secret scanner, character budgets | yes |
| `feilian-gateway` | Daemon: session authority, UDS RPC + multi-client broadcast, reviewer, subagents, hooks | yes |
| `feilian-client` | Shared async UDS protocol client (`subscribe`, `steer`, `redirect`, `compact`) | yes |
| `feilian-im` | IM adapter trait, router, pairing, Feishu and Telegram adapters (`docs/im-gateway.md`) | M4–M5 ✅ |
| `feilian-web` | Loopback Axum + embedded Vite React SPA host for the Web surface (`docs/web.md`) | M6 ✅ |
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
     → ExecuteBatch (concurrent read-only batches, serial mutations)
     → AppendResults (Message::Tool)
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
pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;
    fn is_read_only(&self, _arguments: &Value) -> bool { false }
    fn is_concurrency_safe(&self, _arguments: &Value) -> bool { false }
    fn available(&self, _ctx: &ToolContext) -> bool { true }
    fn call<'a>(
        &'a self,
        ctx: &'a ToolContext,
        arguments: Value,
    ) -> Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>>;
}
```

**v1 tool list (cap 15)**: `exec_command`, `read_file`, `write_file`, `edit_file`,
`search_files`, `web_search`, `fetch_url`, `update_plan`, `skills_list`, `skill_view`,
`skill_manage`, `memory`, `session_search`, `delegate_task`, `cronjob`.

Rule learned from hermes: **fewer core tools**. Complex capability ships as a CLI command + skill,
not as a core tool — each tool rides along in every request's `tools[]` and costs tokens.

## 7. Execution and sandboxing

### 7.1 Policy

`feilian-exec` enforces a `workspace-write` sandbox directly (`sandbox-exec` with a Seatbelt profile
derived from codex's `seatbelt_base_policy.sbpl` on macOS; `bwrap` with read-only `/`, writable
workspace, fresh `/tmp`, and private network namespace on Linux), rather than linking codex crates
(ADR 0001).

| Scenario | Default policy | Network |
|---|---|---|
| `exec_command` (interactive) | `workspace-write` | off |
| file writes / `edit_file` | `workspace-write` | — |
| `web_search` / `fetch_url` | in-process, unsandboxed | on |
| explicit `/yolo` | `danger-full-access` | on |
| **unattended (cron / IM)** | `workspace-write` | off, **and no interactive approval** |

### 7.2 Approval

Default mode is `ApprovalMode::Auto` (configurable via `default`, `auto`, `dont_ask`, `bypass`),
evaluated by `feilian-approval::Policy` (`Allow`, `Deny`, `Review`, `AlwaysAsk`) with a
quote-aware shell parser, prefix rule table, and dangerous-prefix guards, plus an optional
automated reviewer (`LlmJudge`). Under sandbox enforcement, `Review` auto-approves while
`AlwaysAsk` still requires human confirmation.

**Cron and background sessions never wait for interactive approval** (`interactive = false`,
`DontAsk`) — dangerous commands are rejected and recorded. Proceeding because nobody answered is a
security incident by design, not a fallback. Interactive IM chats (Feishu cards, Telegram keyboards)
may surface `AlwaysAsk` confirmations only with bound `sender_id` verification and a short bounded
TTL that fails closed (`Deny`) on timeout.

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

Four wires: `responses` (OpenAI Responses API, same as codex), `chat_completions` (OpenAI-
compatible: DeepSeek / OpenRouter / Qwen / Kimi / GLM), `anthropic_messages`, and `gemini`
(Google AI Studio native `generateContent` / `streamGenerateContent?alt=sse`, including `inlineData`
multimodal image/audio, `thoughtSignature` round-tripping, and audio STT).

First-wave coverage (D6):

| Provider | Wire | Notes |
|---|---|---|
| OpenAI | `responses` | Best tool-calling/reasoning compatibility, same as codex |
| DeepSeek / Qwen / Kimi / GLM | `chat_completions` | Availability and price in China |
| OpenRouter | `chat_completions` | Same wire, different base_url/model — **no new adapter** |
| Anthropic | `anthropic_messages` | Strong tool use, separate wire |
| Google AI Studio (`gemini`) | `gemini` | Native `streamGenerateContent?alt=sse`, `x-goog-api-key`, `gemini-helium` (1,048,576 context), `inlineData` image/audio (file/video staged as path notes), `thoughtSignature`, audio STT, built-in `googleSearch` & `urlContext` grounding enabled by default (`thinking_level = "medium"`, `max_output_tokens = 65536`; `code_execution` disabled so local sandboxed `exec_command` stays authoritative) |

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
- **Curation is in** (D11, scheduled for M8): an idle curation pass reviews recent sessions and
  proposes merges under two non-negotiable constraints (SQLite archive/audit schema migration pending M8):
  1. Every curation action is logged with the before/after note (auditable).
  2. Archive, never delete (recoverable).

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

One rule for every adapter: **the daemon dials out, it never listens**. That keeps the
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
| Chat | Same session the TUI and IM see; one WebSocket (`/api/ws`) carrying `feilian-protocol` |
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

1. Sandbox denies network by default; default policy is `workspace-write`. `[sandbox] network = true`
   opts in, which `ssh`, `git push` and installers need; with it on, `~/.ssh` stops being masked,
   because a masked key makes the opt-in useless. The reference implementation's network policy file
   supplies the mach services TLS and DNS need (`trustd`, `SecurityServer`, DNS configuration).
   **Credential stores are masked inside it except `~/.ssh`** (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`,
   `~/.config/gh`, `~/.docker/config.json`, `~/.feilian/secrets.env`, system keychains). Reads are
   otherwise open, because narrowing readable roots breaks ordinary work; a command that prints a
   key would put it in the transcript, and the transcript goes to the model provider, so network
   isolation does not cover this path. The reference implementation does not mask these, so this is
   deliberately stricter than the design we borrowed (which leaves reads open on macOS and Linux and
   keeps them only on Windows). `~/.ssh` is exempt from the mask: `ssh`, `git commit -S` and
   `git push` need it, and the filesystem layer cannot distinguish a key read by `ssh` from one read
   by `cat` — so reads of credential paths are a **policy review** instead, decided by the classifier
   without asking a human, and the network gate stays the real defence. On Linux a **seccomp denylist** closes the
   paths around the sandbox rather than out of it: nested user namespaces, module loading, `ptrace`,
   `io_uring`, `bpf`, keyrings. bwrap applies it to the child via `--seccomp FD`, so the filter never
   reaches bwrap itself, which needs `mount` and the namespace syscalls. The Seatbelt **base policy is a straight copy**
   of the reference implementation's (`crates/feilian-exec/src/seatbelt_base.sbpl`, Apache-2.0,
   attributed) rather than a paraphrase: the allowances a real shell, Python and PyTorch need are
   empirical knowledge we did not earn. `crates/feilian-exec/tests/escape.rs` holds
   the assertions on both platforms.
2. Secrets in the OS keychain (`keyring` crate); `.env` only as a fallback.
3. UDS permissions `0600` plus peer credential checks (`SO_PEERCRED` / `LOCAL_PEERCRED`).
4. **Web is the only inbound surface; the daemon binds loopback only behind Pingclair.** IM adapters
   dial out; Pingclair terminates TLS/HTTP2/HTTP3 and proxies to `127.0.0.1`, relying on three
   conditions together (`docs/web.md`): origin unreachable except via Cloudflare Tunnel, the daemon
   verifying `Cf-Access-Jwt-Assertion` directly against Cloudflare Access JWKS, and CSRF checks on
   mutating requests (`FEILIAN_WEB_INSECURE=1` bypasses JWT on loopback dev only).
5. Memory and skill writes pass a threat scan before landing.
6. Unattended sessions never use interactive approval (§7.2).
7. No remote telemetry or automatic crash upload: structured `tracing` diagnostics stay in local
   rolling logs (`<FEILIAN_HOME>/logs/`), and crashes leave only a redacted local marker that
   prompts the user before filing an upstream GitHub issue.

## 17. Milestones

Order follows the product: the IM door is the reason the project exists.

| Stage | Contents | Acceptance |
|---|---|---|
| **M0–M2** ✅ | Sandbox, store, provider, turn loop, tools, approval, prompts, TUI, `session_search`, memory notes, compaction | Done; verified on macOS and Linux |
| **M3** ✅ | Subagents (`delegate_task`), multi-client broadcast, interruption triad, skills tools, sandboxed hooks | Two clients watch one session; a child agent returns a summary (done; verified on macOS and Linux) |
| **M4** ✅ | **Feishu adapter over a long connection**: message → turn → tools → streamed reply → bounded-TTL card approval | A conversation in Feishu completes a task with a tool call, and a destructive command waits for a card tap (denies on timeout) (done; verified on macOS and Linux) |
| **M5** ✅ | Telegram adapter (long polling, forum topics, inline keyboards, media staging) | The same `ImAdapter` trait carries a second platform without special cases (done; verified on macOS and Linux) |
| **M6** ✅ | Web UI (`feilian-web` + Vite SPA) behind Pingclair + Cloudflare Access JWT + CSRF + management RPCs | A browser session joins a conversation the TUI started and mutates settings/skills/memory (done; verified on macOS and Linux) |
| **M7** | cron scheduler + `cronjob` tool + IM/local delivery | A scheduled task runs unattended (`DontAsk`) and posts its result to IM |
| **M8** | Memory depth: automatic idle curation, before/after audit log, archive-and-restore, user profile enrichment | Curation actions record before/after notes in SQLite; an archived note can be restored |

## 18. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Platform sandboxes depend on OS primitives (`sandbox-exec` on macOS, `bwrap` + userns on Linux) | Missing/deprecated backend fails execution | Contained inside `feilian-exec`; fail closed at startup/call time rather than running unsandboxed |
| Linux VPS has ~3 GB RAM | Slow or OOM parallel Linux builds | Build/test with `-j 2` on the Linux box; develop on macOS and run `just verify-linux` before pushing |
| Chinese IM platforms are semi-open/private protocols | High adapter cost | Prefer official Bot/Webhook/Stream modes; personal WeChat excluded |
| Publicly exposed daemon | Auth bypass | UDS by default; web binds `127.0.0.1` behind Pingclair + Cloudflare Access JWT + CSRF |

## 19. Open items

Decided on 2026-12-07/08: D1–D12 (§2).

Not blocking M2:

- **i18n**: public product may need zh-CN / en. Hermes' five-level fallback is a cautionary tale;
  at most two locales.
- **Telemetry** *(resolved)*: no remote telemetry or automatic upload; local rolling `tracing` logs
  (`feilian logs`) and user-confirmed post-crash GitHub issue prompts only.

## Working directories

Where a session works is decided by the daemon, not by the client, and never by the
process's own directory.

- Clients send `.`, `auto`, `cwd` or an empty string when they have no preference. Those
  are placeholders, not paths.
- A placeholder resolves to `[agent] workspace` (`~/feilian-working` by default), which is
  created if missing. An IM platform's `default_cwd` overrides it; `~` is expanded there
  too, and leaving it unset means the channel shares the agent workspace rather than
  inventing a directory.
- A relative path is resolved against `[agent] workspace`; an absolute path is used as
  given, and refused before the turn starts if it is not a directory.
- Sessions store the resolved absolute path. A `cwd` of `.` in the database means the
  repair at startup did not run.

The rule exists because taking `.` literally tied every web conversation to wherever
`feilian serve` was launched: two clients answered the same question from different
directories, and restarting the daemon from another directory moved every conversation.
