# Feilian Agent — Architecture (v0 draft)

> Status: **under discussion**. Open items in §19.
> Last updated: 2026-12-07

## 1. Positioning

A local AI agent for public distribution: **single-binary** (macOS / Linux), fast startup, no
language runtime dependency. **Security isolation** is the differentiator — every code execution
runs inside a sandbox with explicit approval and execution policy. Feature scope follows
hermes-agent: sessions, skills, memory, subagents, scheduled tasks, IM integrations.

## 2. Decisions

| # | Decision | Outcome |
|---|---|---|
| D1 | codex reuse | **Reference, not dependency.** Codex informs our sandbox policy vocabulary, tool definition shape, and event model; `feilian-exec` implements the sandbox itself (ADR 0001). No codex crate is linked |
| D2 | Product shape | **daemon + thin clients**; the daemon is the single session authority |
| D3 | v1 scope | Session persistence + FTS, skills, long-term memory, parallel subagents, cron, IM gateway |
| D4 | Priorities | Single-binary distribution / performance, security isolation, public product |
| D5 | IM platforms | Telegram, Feishu/Lark, DingTalk, WeCom, QQ (**no personal WeChat**) |
| D6 | Model access | OpenAI Responses, OpenAI-compatible (Chinese vendors + OpenRouter), Anthropic |
| D7 | License | Apache-2.0 |
| D8 | User model | **Single user, local**; the daemon listens on a UDS only, never the public internet |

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

- **One binary, two roles.** `feilian serve` runs the daemon; with no subcommand, `feilian` is a
  TUI client that **auto-spawns the daemon** if the UDS is not alive.
- **The Linux sandbox helper is the same binary** (ARGV[0] hidden dispatch, see §7.3), preserving
  the single-file distribution promise.
- **The daemon is the only writer.** Clients never touch SQLite. On reconnect, events are replayed
  from a sequence number (§5.3).

## 4. Crates

| Crate | Responsibility | M0 |
|---|---|---|
| `feilian-protocol` | RPC methods, events, DTOs; single contract source, later exported to TS via `ts-rs` | yes |
| `feilian-config` | Layered config (CLI > env > `config.toml` > defaults), profiles, `FEILIAN_HOME` | yes |
| `feilian-store` | SQLite (bundled rusqlite) + FTS5; repositories for sessions/messages/tool calls/skills/memory/cron | yes |
| `feilian-provider` | LLM access: `responses` / `chat_completions` / later `anthropic_messages` | yes |
| `feilian-core` | Turn state machine, context assembly and compaction, orchestration, interruption | yes |
| `feilian-exec` | Sandboxed execution: wraps `codex-sandboxing` + `codex-linux-sandbox`, PTY, streaming output | yes |
| `feilian-tools` | Tool registry and built-in tools; aligned with `codex-tools::ToolDefinition` | yes |
| `feilian-skills` | `SKILL.md` parsing/discovery/indexing, agentskills.io compatible | M2 |
| `feilian-memory` | `MEMORY.md` / `USER.md` read/write and injection | M2 |
| `feilian-gateway` | Daemon: session authority, RPC server, subagent scheduling, cron, IM bus | M3/M4 |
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

**v1 tool list (cap 15)**: `exec_command`, `apply_patch`, `read_file`, `write_file`,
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
| file writes / `apply_patch` | `workspace-write` | — |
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

`messages_fts`: FTS5 virtual table backing `session_search`.

## 11. Skills and memory

- Skills: `SKILL.md` + YAML frontmatter, `skills/<category>/<name>/`, user dir `~/.feilian/skills/`,
  agentskills.io compatible. v1 does load / list / view / manual create; auto-generation and
  self-improvement come later.
- Memory: `MEMORY.md` + `USER.md`, entry separator `\n§\n`, character budget, injected into the
  system prompt. **Scan writes for prompt-injection patterns** — memory lands in the system prompt,
  which makes it a high-value injection target.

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

Platforms and transport (D5):

| Platform | Transport | Notes |
|---|---|---|
| Telegram | Bot API long polling | First: simplest, no review process |
| Feishu / Lark | Official open platform, WebSocket | Most complete bot capabilities; second |
| DingTalk | Official Stream mode | Weaker docs/SDK than Feishu |
| WeCom | App messages + callback | Heavier permission/review flow |
| QQ | Official Bot API | Open ecosystem, last |
| ~~personal WeChat~~ | — | Unofficial protocol, ban and compliance risk; **explicitly out of scope** |

The unattended approval downgrade (§7.2) matters most on IM: no interactive approval, dangerous
commands rejected outright.

## 15. Clients

- `feilian` (no args) → TUI (ratatui): multiline editing, slash commands, streaming tool output,
  approval prompts, session switching.
- `feilian run "..."` → headless one-shot, NDJSON or plain text.
- Future desktop clients reuse the same RPC contract.

## 16. Security model

1. Sandbox denies network by default; default policy is `workspace-write`.
2. Secrets in the OS keychain (`keyring` crate); `.env` only as a fallback.
3. UDS permissions `0600` plus peer credential checks (`SO_PEERCRED` / `LOCAL_PEERCRED`).
4. Memory and skill writes pass a threat scan before landing.
5. Unattended sessions never use interactive approval (§7.2).
6. Telemetry off by default and opt-in only.

## 17. Milestones

| Stage | Contents | Acceptance |
|---|---|---|
| **M0** ✅ | Skeleton: workspace + config + protocol + store + provider(chat_completions) + core loop + exec(sandbox) + `feilian run` | On macOS and linux-box, "model runs `ls` and summarizes" works, and the sandbox is proven (write to `/etc` denied, network blocked) |
M0 was verified on both platforms on 2026-12-07: a live tool call ran under
Seatbelt on macOS and under bwrap on `linux-box`, and the sandbox tests (including the
unsandboxed control) pass on both.

| **M1** (nearly done) | daemon split ✅ + event log ✅ + TUI ✅ + approval (3 layers) ✅ + history replay ✅ | Kill the TUI, reconnect; session and output resume from where they stopped |
| **M2** | Skills + memory + system prompt assembly + compaction | After compaction, the agent still recalls early conclusions correctly |
| **M3** | Daemon split + UDS RPC + multiple clients + subagents | Two clients watch one session without stepping on each other |
| **M4** | cron + IM (Telegram first) | An unattended scheduled task runs, and dangerous commands are rejected |
| **M5** | Packaging: macOS signing/notarization, Linux distribution, auto-update | One command on a clean machine, `feilian` works |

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

Decided on 2026-12-07: D1–D8 (§2).

Not blocking M0:

- **Branding**: is `feilian` / 飞廉 final? The binary name appears in PATH, install scripts, and
  package managers — cheaper to settle early.
- **i18n**: public product may need zh-CN / en. Hermes' five-level fallback is a cautionary tale;
  at most two locales.
- **Telemetry**: off by default is non-negotiable; whether to offer opt-in anonymous metrics is open.
- **M0 task breakdown**: §17 defines the stage; issue-level breakdown happens when work starts.
