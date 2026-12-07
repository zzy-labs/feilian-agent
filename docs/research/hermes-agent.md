# Hermes Agent — Architecture Study

> Subject: `NousResearch/hermes-agent` (Python; 13,456 `.py` files, ~3.19M lines)
> Purpose: feature reference for Feilian. Only what **shapes our design** is recorded here.

## 1. Two design laws

From the repo's `AGENTS.md`; more important than any module boundary:

1. **Per-conversation prompt caching is sacred.** Mutating history, swapping toolsets, reloading
   memories, or rebuilding the system prompt mid-conversation breaks the cached prefix and
   multiplies cost. The only exception is context compaction.
2. **The core is a narrow waist; capability lives at the edges.** Every model tool rides along in
   every API call, so the bar for a new *core* tool is very high. New capability should arrive as a
   CLI command + skill, a service-gated tool, or a plugin.

## 2. Process model (the most important lesson for us)

- `gateway` is the **only canonical session writer**; AIAgent runs as a thread inside the gateway
  process (`gateway/run_background.py`).
- CLI, TUI, Electron desktop, web, ACP editors, cron, and 22 IM platforms are **all clients**,
  posting `session.create` / `session.prompt` over `/api/ws`.
- One gateway process can serve multiple profiles (`gateway.multiplex_profiles`); all cross-turn
  code must bind scope explicitly.
- Contracts are generated from Python types into TS
  (`apps/shared/src/gateway-contract.generated.ts`) — typed wire was retrofitted, not designed in.

**Takeaway**: "daemon + thin clients" is right, but the contract must be a single source of truth
from day one (for us: Rust → `ts-rs` / JSON Schema export).

## 3. One turn

```
user input
 → process_input
 → turn_preflight (compaction gate: compact before exceeding budget)
 → turn_request_assembly → turn_api_request
 → turn_api_call (interruptible streaming)
 → turn_response_intake / check
 → turn_tool_round::run_tool_round (batched, concurrent tool execution)
 → turn_final_response / finalizer
```

Synchronous blocking loop, `max_iterations=500`, messages always in OpenAI format.

**Interruption semantics worth copying**:

| Operation | Semantics | Behavior |
|---|---|---|
| `interrupt` | Hard stop | Set flag → cancel in-flight HTTP → broadcast to subagents |
| `steer` | No interruption | Inject as a separate user row after the tool batch |
| `redirect` | Cancel request only | Record `assistant(placeholder) → user(correction)`; keeps role alternation and prefix stability |

## 4. Tool system

- Registration: each `tools/*.py` calls `registry.register(...)` at import time; discovery via a
  module list (38 modules) — **import side effects as the registry**.
- Schema: `tools/schemas.py::get_tool_definitions` emits OpenAI function schemas; LRU cache keyed
  by toolset fingerprint and `check_fn` TTL.
- Progressive disclosure: `tools/deferral.py` collapses MCP/plugin tools into
  `tool_search` / `tool_describe` / `tool_call` with a BM25 catalog.
- Compatibility: **MCP** (stdio/SSE/HTTP + OAuth + lazy connect) and **agentskills.io**.
- ~28 toolsets / 189 tool files: terminal, file, browser (CDP), web, vision, code_exec, memory,
  skills, delegation, cron, kanban, computer_use, media generation, messaging.

**Takeaway**: `check_fn` gating (is the tool reachable?) and progressive disclosure are worth
keeping; "import registers itself" does not map to Rust — use an explicit compile-time table.
189 tools is the **anti-pattern**: cap v1 at 15.

## 5. Model access

- `ProviderProfile` (dataclass) is the single declaration point; concrete providers live in
  `plugins/model-providers/<name>/`.
- Three `api_mode`s: `chat_completions` / `codex_responses` / `anthropic_messages`; wires live in
  `agent/transports/` and all normalize to OpenAI message format.
- Resolution: `(provider, model)` → `(api_mode, api_key, base_url)`.
- Compaction: `ContextCompressor`, 50% default threshold; order is "prune old tool results (no LLM)
  → pick boundary → auxiliary model writes a structured summary".

## 6. Execution environment abstraction

```python
class BaseEnvironment(ABC):
    def _run_bash(self): ...    # subclasses implement only this
    def cleanup(self): ...
    def execute(self): ...      # base class owns cwd tracking/timeout/interrupt/truncation
```

Six backends, table-driven: local / docker / ssh / modal / daytona / vercel_sandbox, with
`_check_requirements` probing and fallback.

**Takeaway**: "base class owns lifecycle, subclass owns the one execution primitive" is the
cleanest portable boundary.

## 7. Memory and skills

| | Form | Location |
|---|---|---|
| Memory | `MEMORY.md` + `USER.md` plain files, entry separator `\n§\n`, character budget, injected into system prompt | `get_memory_dir()` |
| Skills | `SKILL.md` + YAML frontmatter (`name`/`description<=60`/`version`/`platforms`/`metadata.hermes.*`), optional `scripts/ references/ templates/` | `skills/<category>/<name>/`, `~/.hermes/skills/` |
| Skill self-improvement | `agent/curator.py` runs when idle, forks a subagent to pin/archive/consolidate/patch — **archives, never deletes** | `.curator_state` |

Skill tools: `skills_list` / `skill_view` / `skill_manage`.

## 8. Persistence

`~/.hermes/state.db` (SQLite + FTS5). The `persistence/` contract layer has 34 Protocols and 22
repositories; the backend is `persistence/sqlite/`. Sessions have **lineage** (compaction creates
parent/child), in-place compaction uses `active=0/1` generation archiving. Trajectories are also
written as ShareGPT JSON.

## 9. Subagents / cron / IM

- **Subagents**: `spawn.py::_build_child_agent` builds a child AIAgent on the main thread and runs
  it in a `DaemonThreadPoolExecutor` — **same-process thread isolation**, own session id and DB
  rows, own provider/model, `delegate_task.tasks[]` parallel by group.
- **cron**: JSON at `~/.hermes/cron/jobs.json`, driven by `scheduler.tick`, at-most-once (advance
  `next_run_at` before dispatch).
- **IM**: `gateway/platforms/base.py` base class + plugins; adapters do ingress/egress only, each
  platform pre-sets a base toolset.

## 10. Configuration

- `.env` holds **secrets only**; behavior goes in `config.yaml`.
- Precedence: CLI flag > env/`.env` > `config.yaml` > defaults.
- Paths come from `get_hermes_home()` (context override > `HERMES_HOME` > `~/.hermes`).

---

## 11. What we adopt, change, and drop

**Adopt**
- daemon as sole session authority + thin clients
- interruption triad (interrupt / steer / redirect)
- `BaseEnvironment`-style lifecycle vs. primitive separation
- SKILL.md / agentskills.io skill format
- two-stage compaction (prune tool results, then summarize)
- SQLite + FTS5 + session lineage

**Change**
- "import registers itself" → compile-time tool table with explicit `ToolDef`
- thread-local / contextvar implicit globals (`_interrupt_requested`, `_last_resolved_tool_names`)
  → Rust must pass an explicit `TurnContext`
- 36 `turn_*` phases → ~8 explicit state-machine stages

**Drop**
- ACP editor adapters, dynamic Python plugin system, 22 IM platforms (we do 2–5 on demand),
  five-level i18n fallback, compat migration shims
- 189 tools → cap at 15 for v1
