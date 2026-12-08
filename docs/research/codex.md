# Codex — Reuse Feasibility Study

> Subject: `openai/codex`, the `codex-rs/` workspace (~140 members, 6,351 `.rs` files,
> `Cargo.lock` with 1,519 packages)
> Baseline: workspace `version = "0.0.0"`, edition 2024, toolchain `1.99.1`, Apache-2.0
> Conclusion up front: **reuse foundation crates only; write the agent loop ourselves** (option C).

## 1. Three reuse paths

| Path | Approach | Coupling | Blocker |
|---|---|---|---|
| **A. Depend on `codex-core-api`** | `ThreadManager::new(...)` + `start_thread` + `next_event` | Very high | `ThreadManager::new` takes **13 required arguments**; `Session` is `pub(crate)`; no semver; `#[deny(unreachable_pub)]` only guarantees the facade exports, not stability |
| **B. Drive `codex app-server`** | Spawn the process, JSON-RPC over stdio | Medium | Protocol drift: v1→v2 **deleted** `newConversation` / `sendUserTurn` in favor of `thread/*` + `turn/*`; must pin a commit |
| **C. Reuse the foundation** | Own loop, depend on core-free crates | Low | We write LLM streaming and tool orchestration |

**Chosen: C** — highest control, no upstream drift, and "LLM tool calling" is exactly the layer
where we want flexibility over providers.

## 2. Dependable crates (**none of them depend on `codex-core`**; manifests verified)

| Crate | Provides |
|---|---|
| `codex-protocol` | `SandboxPolicy`, `AskForApproval`, `ResponseItem` (`FunctionCall`/`FunctionCallOutput`/`Message`), `Op`/`EventMsg` |
| `codex-tools` | `ToolDefinition`, `ToolSpec`, `ToolExecutor` trait, `ToolInput` |
| `codex-shell-command` | shell command parsing (`parse_command`) |
| `codex-sandboxing` | unified macOS Seatbelt + Linux bwrap/seccomp wrapper, `SandboxManager` |
| `codex-linux-sandbox` | Linux sandbox helper (lib + bin) |
| `codex-execpolicy` / `codex-execpolicy-rules` | Starlark prefix-rule evaluation, `Decision { Allow, Prompt, Forbidden }` |
| `codex-apply-patch` | patch parsing and application |
| `codex-network-proxy` (optional) | domain-allowlisted network proxy |

These crates are **not published to crates.io** (`version = 0.0.0`), so the dependency must be
`git = "https://github.com/openai/codex"` + `rev = "<commit>"`, locked via `Cargo.lock`.

## 3. Agent loop (reference for our own)

`core/src/session/turn.rs`: `run_turn` → `run_sampling_request` → `try_run_sampling_request`
(inner loop consumes the stream) → `ToolCallRuntime::handle_tool_call` (`tools/parallel.rs`) →
append `ResponseItem::FunctionCallOutput` → outer loop takes the next step.

Two-channel event model: client → `Op` (`Interrupt`/`ExecApproval`/`UserTurn`…), server →
`EventMsg` (`TurnStarted`/`AgentMessage`/`ExecCommandEnd`/`TurnComplete`…).

## 4. Tool model

**Native function calling**, not a custom protocol:

```rust
// tools/src/tool_definition.rs
pub struct ToolDefinition { name, description, input_schema: JsonSchema,
                            output_schema: Option<ToolOutputSchema>, defer_loading: bool }
// tools/src/tool_executor.rs
pub trait ToolExecutor<Input: ToolInput = BorrowedToolCall>: Send + Sync {
    fn tool_name(&self) -> ToolName;
    fn spec(&self) -> ToolSpec;
    fn handle<'a>(&'a self, invocation: Input::Call<'a>) -> ToolExecutorFuture<'a>;
}
```

Built-ins: `unified_exec` (→ `exec_command`/`shell`), `apply_patch`, `view_image`, `update_plan`,
`tool_search`, `request_user_input`, `get_goal/create_goal/update_goal`, `mcp__*`, `multi_agents`.

**Value for us**: aligning with `ToolDefinition`/`ToolSpec` means `spec()` serializes directly into
the `tools` array of any OpenAI-compatible endpoint — zero adaptation.

## 5. Sandboxing (two corrections to the common assumption)

| Platform | Implementation | Mechanism |
|---|---|---|
| macOS | `sandboxing/src/seatbelt.rs` | `/usr/bin/sandbox-exec` + `.sbpl` profiles (base / network / read_only_platform_defaults) |
| Linux | `sandboxing/src/linux.rs` + `linux-sandbox/` | **bubblewrap by default + seccomp**; Landlock only as `--use-legacy-landlock` fallback |

**Correction 1**: the Linux main path is bwrap + seccomp, not Landlock.
**Correction 2**: `codex-linux-sandbox` is a separate binary, but it is injected via **arg0
self-invocation** — `exec.arg0 = Some("codex-linux-sandbox")` — and the helper parses
`--permission-profile <JSON>` before `execv`-ing the target command.

Policy model (`protocol/src/protocol.rs`):

```rust
pub enum SandboxPolicy {
    DangerFullAccess,
    ReadOnly { network_access: bool },
    ExternalSandbox { network_access: NetworkAccess },
    WorkspaceWrite { writable_roots, network_access, exclude_tmpdir_env_var, exclude_slash_tmp },
}
```

Network: denied by default. macOS uses seatbelt network policy + proxy injection; Linux uses
`--unshare-net` + the `managed_tcp` transparent proxy; domain allowlists live in
`codex-network-proxy`.

### Single-binary viability (verified)

`arg0/src/lib.rs` exposes `Arg0DispatchPaths { codex_self_exe, codex_linux_sandbox_exe }`, and
`sandboxing/src/linux.rs` only uses the absolute path when `exe.file_name() == "codex-linux-sandbox"`;
otherwise it passes the arg0 name `codex-linux-sandbox`.

→ We implement **one hidden arg0 dispatch branch** in `main` (argv[0] or hidden subcommand hits
`codex_linux_sandbox::linux_run_main`) and keep the single-binary promise.

## 6. Approval and exec policy

```rust
pub enum AskForApproval {
    UnlessTrusted,
    OnRequest,   // default; alias on-failure
    Granular(GranularApprovalConfig),  // sandbox_approval / rules / skill_approval / request_permissions / mcp_elicitations
    Never,
}
```

Flow: `Op::ExecApproval` → `EventMsg::ExecApprovalRequest` → `ReviewDecision`.
execpolicy is Starlark prefix rules matched on command tokens; `AmendError` turns a one-off
approval into a persisted rule.

## 7. External integration paths (for reference)

| Path | Shape | Stability |
|---|---|---|
| `codex exec --json` | NDJSON: `thread.started` / `turn.started` / `item.started|updated|completed` / `turn.completed` / `turn.failed` | Low coupling but **no approval round-trip** |
| `codex app-server` | JSON-RPC v2: `initialize`, `thread/start`, `thread/resume`, `turn/start`, `turn/steer`, `turn/interrupt`, `thread/read`, `fs/readFile`, `review/start` | Most capable (approval, steer); pin a commit |
| `codex exec-server` | Standalone execution service, capability negotiation in `exec-server-protocol/src/capabilities.rs` | Execution only, no agent |

> Verified in-tree: `newConversation` / `sendUserTurn` have zero hits; `thread/start`,
> `turn/start`, `turn/steer`, `turn/interrupt` all exist in
> `app-server-protocol/src/protocol/common.rs`.

## 8. Build and dependencies

- `Cargo.lock` 1,519 packages; `codex-core` alone has 116 dependencies; core is ~300k LOC.
- Requires a C/C++ toolchain: `openssl-sys` (vendored, needs perl+make+cc), `aws-lc-sys` (cmake/
  ninja), `libsqlite3-sys`, `zstd-sys`, `curl-sys`.
- **Good news**: V8 (`rusty_v8`) is only pulled in by `codex-code-mode-runtime` ←
  `codex-code-mode-host`, which nothing in the workspace depends on, so the default build graph
  excludes V8.
- 3GB x86_64 box (our Linux test machine): buildable but needs tuning — `-j1`/`-j2` + `lld`/`mold`;
  `aws-lc-sys` is the most likely OOM point; first full build ~25–50 min, peak RSS ~2.2–3.0 GB,
  disk ≥8 GB.

### Consuming codex crates from outside its workspace (verified)

Two things bite anyone depending on these crates from their own workspace:

1. **`[patch.crates-io]` does not propagate.** Patches apply only in the workspace that declares
   them, so a consumer must replicate the relevant ones. `codex-api` requires `tokio-tungstenite`
   with a `proxy` feature that exists only in codex's fork; without the patch, resolution dies with
   `package codex-api depends on tokio-tungstenite with feature 'proxy' but tokio-tungstenite does
   not have that feature`. Minimum to add:

   ```toml
   [patch.crates-io]
   tokio-tungstenite = { git = "https://github.com/openai-oss-forks/tokio-tungstenite", rev = "7a920470d62138955446b64220c7609e46ad770e" }
   tungstenite = { git = "https://github.com/openai-oss-forks/tungstenite-rs", rev = "e19950ef7828cb311e6d51a6bedcebf0192e055c" }
   ```

   These revs must move together with the codex rev — they are part of the same upgrade.

2. **Prerelease transitive crates need exact pins.** codex's dependency specs are ranges like
   `^0.3.0-alpha.4`, which also match the later stable `0.3.0`. Outside codex, cargo happily picks
   the stable release and the build dies (`rama-core` fails with `no OpaqueError in the root`).
   Pin whatever codex's `Cargo.lock` pins:

   ```toml
   rama-error = "=0.3.0-alpha.4"   # keep in sync with codex's Cargo.lock
   rama-macros = "=0.3.0-alpha.4"
   ```

3. **Do not measure build cost inside the codex workspace.** Building any single member there
   resolves all ~140 members and pulls the chromium/abseil submodule, which has nothing to do with
   what a consumer actually compiles. Measure from our own workspace instead.

### Verified spike (2026-12-07)

A throwaway crate with only the two patches above, `rama-*` pins, and
`codex-sandboxing` + `codex-protocol` as git deps:

- compiled clean from an external workspace in **56 s** on the dev Mac;
- `codex_sandboxing::get_platform_sandbox(false)` returned `MacosSeatbelt`.

So the foundation is consumable, the cost is bounded, and the two frictions above are the whole
surface as far as dependency resolution goes. What remains unknown is only the runtime adapter
(constructing `SandboxTransformRequest` and driving `spawn_process`), which is M0 work.

## 8.1 What we actually ended up doing

The study above recommended reusing these crates. In practice `codex-sandboxing` hard-depends on
`codex-network-proxy`, which drags `rama` → `hickory-proto 0.25.2` into the binary with 17 open
advisories. ADR 0001 records the decision: we kept codex as a **reference** (policy vocabulary,
`ToolDefinition` shape, event model) and implemented the sandbox ourselves. The friction documented
in §8 — patches not propagating, prerelease pins, workspace-wide resolution — is moot now that no
codex crate is linked.

## 9. Rules of engagement

1. **Never depend on `codex-core` internals** (`session` is `pub(crate)`). If we ever need the full
   engine, switch to path B and pin the protocol to a commit hash.
2. Sandbox through `SandboxManager::transform` + `spawn_process`; **do not** hand-build
   `sandbox-exec` / `bwrap` arguments.
3. Reuse `codex_protocol::models::ResponseItem` for messages so tool-result formatting stays
   structurally identical to codex.
4. Reuse `ToolDefinition`/`ToolSpec`; our tools implement the same shape.
5. **Test macOS and Linux separately**: CI must assert `get_platform_sandbox()`, never let Linux
   silently fall back to landlock or run unsandboxed.
6. Linux targets need `bwrap` (bubblewrap); the install/self-check path must verify it explicitly.
