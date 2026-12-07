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
| D8 | Deployment | Daemon on a VPS. Local clients over UDS; IM over **outbound** long connections (no inbound port); the web chat needs its own auth because it is the only inbound surface |
| D10 | Feature source | **Claude Code is the reference for flow, tools, prompts and permissions.** hermes is the reference only for cross-session memory, scheduling and channel adapters |
| D11 | Memory | hermes-style: persistent notes, search over past sessions, a user profile, **and automatic curation** |
| D12 | Front ends | TUI, IM (Feishu + Telegram first), and a web chat. One session, three doors |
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
| `feilian-memory` | `MEMORY.md` / `USER.md` read/write, threat scan, and injection | M2 |
| `feilian-gateway` | Daemon: session authority, UDS RPC server, automated reviewer, subagent scheduling, cron, IM bus | M1+ |
| `feilian-client` | Shared async UDS protocol client for CLI/TUI | M1 |
| `feilian-im` | IM adapter trait and per-platform implementations | M4 |
| `feilian-tui` | ratatui client | M1 |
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

- Skills: `SKILL.md` + YAML frontmatter, `skills/<category>/<name>/`, user dir `~/.feilian/skills/`,
  agentskills.io compatible. v1 does load / list / view / manual create; auto-generation and
  self-improvement come later.
- Memory: persistent notes in two scopes (`user`: who they are, `memory`: what was learned about the
  work), injected as a prompt section, ordered by key so the block stays byte-stable. **Scan writes
  for prompt-injection patterns** — memory lands in the system prompt, which makes it a high-value
  injection target.
- **Curation is in** (D11): while idle, an auxiliary model reviews recent sessions and proposes
  merges, rewrites and archives of existing notes. Two rules keep it honest, because hermes' version
  is the part its users cannot predict:
  1. **Every curation action is logged** as an event with the before/after note, so the transcript
     answers "who changed what and when".
  2. **Archive, never delete.** A note removed by curation must be recoverable; a bad edit is then a
     nuisance instead of a loss.

## 12. Subagents

In-process `tokio::spawn`. Each subagent is a separate session (own context, own DB rows, own
provider/model), with a restricted tool subset, depth limit 2, configurable concurrency. The parent
receives only the summarized result, not the child's full trajectory — that is what keeps the turn
"zero context cost".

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
| DingTalk / WeCom / QQ | Stream mode / callback / Bot API | Deferred until the first two are boring to maintain |

One rule for every adapter: **the daemon dials out, it never listens.** That keeps the deployment
story to "a VPS with no inbound ports except the web chat".

The unattended approval downgrade (§7.2) matters most on IM: no interactive approval, dangerous
commands rejected outright.

## 15. Clients

- `feilian` (no args on a TTY) / `feilian tui` → TUI (ratatui): multiline editing, streaming tool output,
  approval prompts, session switching.
- `feilian run "..."` → headless one-shot, plain text + usage summary.
- `feilian doctor` / `feilian config` / `feilian prompt dump` → diagnostics and config management.
- Future desktop clients reuse the same RPC contract.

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
