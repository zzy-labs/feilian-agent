# Codex 复用可行性研究

> 对象：`openai/codex` 的 `codex-rs/`（约 140 个 workspace 成员、6,351 个 `.rs`、`Cargo.lock` 1,519 个包）
> 版本基线：workspace `version = "0.0.0"`、edition 2024、toolchain `1.99.1`、license Apache-2.0
> 结论先行：**只复用底座 crate，agent loop 自写**（方案 C）。

## 1. 三种复用路线

| 路线 | 做法 | 耦合 | 关键障碍 |
|---|---|---|---|
| **A. 依赖 `codex-core-api`** | `ThreadManager::new(...)` + `start_thread` + `next_event` | 极高 | `ThreadManager::new` 需 **13 个必填参数**；`Session` 是 `pub(crate)`；无 semver；`#[deny(unreachable_pub)]` 只保证门面导出，不保证稳定 |
| **B. `codex app-server` 子进程** | 拉进程走 JSON-RPC stdio | 中 | 协议漂移：v1→v2 已**破坏性删除** `newConversation`/`sendUserTurn`，改为 `thread/*` + `turn/*`；必须锁 commit |
| **C. 只复用底座** | 自写 loop，依赖 core-free crates | 低 | 需自写 LLM 流式与工具编排 |

**选 C**：可控性最高、不跟 upstream 漂，且「LLM 工具调用」这一层本来就是我们换供应商最灵活的地方。

## 2. 可直接依赖的 crate（**均不依赖 `codex-core`**，已核验 manifest）

| crate | 提供什么 |
|---|---|
| `codex-protocol` | `SandboxPolicy`、`AskForApproval`、`ResponseItem`（`FunctionCall`/`FunctionCallOutput`/`Message`）、`Op`/`EventMsg` |
| `codex-tools` | `ToolDefinition`、`ToolSpec`、`ToolExecutor` trait、`ToolInput` |
| `codex-shell-command` | shell 命令解析（`parse_command`） |
| `codex-sandboxing` | macOS Seatbelt + Linux bwrap/seccomp 统一封装，`SandboxManager` |
| `codex-linux-sandbox` | Linux 沙箱 helper（lib + bin） |
| `codex-execpolicy` / `codex-execpolicy-rules` | Starlark 前缀规则求值，`Decision { Allow, Prompt, Forbidden }` |
| `codex-apply-patch` | patch 解析与应用 |
| `codex-network-proxy`（可选） | 域名白名单网络代理 |

依赖方式：这些 crate **未发布到 crates.io**（`version = 0.0.0`），只能 `git = "https://github.com/openai/codex"` + `rev = "<commit>"` 锁定，并在 `Cargo.lock` 固化。

## 3. Agent 主循环（自写时的参照）

`core/src/session/turn.rs`：`run_turn` → `run_sampling_request` → `try_run_sampling_request`（内层 loop 消费流式响应）→ `ToolCallRuntime::handle_tool_call`（`tools/parallel.rs`）→ 回填 `ResponseItem::FunctionCallOutput` → 外层 loop 进入下一步。

事件模型双通道：客户端 → `Op`（`Interrupt`/`ExecApproval`/`UserTurn`…），服务端 → `EventMsg`（`TurnStarted`/`AgentMessage`/`ExecCommandEnd`/`TurnComplete`…）。

## 4. 工具模型

**原生 function calling**，不是自定义协议：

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

内置工具：`unified_exec`（→ `exec_command`/`shell`）、`apply_patch`、`view_image`、`update_plan`、`tool_search`、`request_user_input`、`get_goal/create_goal/update_goal`、`mcp__*`、`multi_agents`。

**对我们的价值**：实现 `ToolExecutor`（或对齐其 `ToolDefinition` 结构），`spec()` 序列化后直接就是我们发给任意 OpenAI 兼容端点的 `tools` 数组——零改造。

## 5. 沙箱（两处认知纠偏）

| 平台 | 实现文件 | 机制 |
|---|---|---|
| macOS | `sandboxing/src/seatbelt.rs` | `/usr/bin/sandbox-exec` + `.sbpl` profile（base / network / read_only_platform_defaults） |
| Linux | `sandboxing/src/linux.rs` + `linux-sandbox/` | **bubblewrap 为默认 + seccomp**；Landlock 仅 `--use-legacy-landlock` 回退 |

**纠偏 1**：Linux 主路径是 bwrap + seccomp，不是 Landlock。
**纠偏 2**：`codex-linux-sandbox` 虽是独立二进制，但通过 **arg0 自调用**注入——`exec.arg0 = Some("codex-linux-sandbox")`，helper 解析 `--permission-profile <JSON>` 后 `execv` 目标命令。

策略模型（`protocol/src/protocol.rs`）：

```rust
pub enum SandboxPolicy {
    DangerFullAccess,
    ReadOnly { network_access: bool },
    ExternalSandbox { network_access: NetworkAccess },
    WorkspaceWrite { writable_roots, network_access, exclude_tmpdir_env_var, exclude_slash_tmp },
}
```

网络：默认拒绝。macOS 走 seatbelt 网络策略 + 代理注入；Linux 走 `--unshare-net` + `managed_tcp` 透明代理；域名白名单在 `codex-network-proxy`。

### 单二进制可行性（已验证）

`arg0/src/lib.rs` 的 `Arg0DispatchPaths { codex_self_exe, codex_linux_sandbox_exe }` 允许把 helper 指向**自己的可执行文件**；`sandboxing/src/linux.rs` 只在 `exe.file_name() == "codex-linux-sandbox"` 时用绝对路径，否则用 arg0 名 `codex-linux-sandbox`。

→ 我们只需在 `main` 里实现一个**隐藏的 arg0 分发分支**（argv[0]/隐藏子命令命中即调 `codex_linux_sandbox::linux_run_main`），即可保持「单二进制分发」不变。

## 6. 审批与执行策略

```rust
pub enum AskForApproval {
    UnlessTrusted,
    OnRequest,   // 默认，别名 on-failure
    Granular(GranularApprovalConfig),  // sandbox_approval / rules / skill_approval / request_permissions / mcp_elicitations
    Never,
}
```

链路：`Op::ExecApproval` → `EventMsg::ExecApprovalRequest` → 回填 `ReviewDecision`。
execpolicy = Starlark 前缀规则，按命令 token 前缀匹配，`AmendError` 支持把「本次允许」沉淀为规则。

## 7. 外部集成三条路线（备查）

| 路线 | 形状 | 稳定性 |
|---|---|---|
| `codex exec --json` | NDJSON：`thread.started` / `turn.started` / `item.started|updated|completed` / `turn.completed` / `turn.failed` | 低耦合但**无审批回传** |
| `codex app-server` | JSON-RPC v2：`initialize`、`thread/start`、`thread/resume`、`turn/start`、`turn/steer`、`turn/interrupt`、`thread/read`、`fs/readFile`、`review/start` | 能力最全（含审批、steer），需锁 commit |
| `codex exec-server` | 独立执行服务，能力协商见 `exec-server-protocol/src/capabilities.rs` | 只解决「执行」，不含 agent |

> 已实地确证：`newConversation` / `sendUserTurn` 全仓零命中，`thread/start`、`turn/start`、`turn/steer`、`turn/interrupt` 均在 `app-server-protocol/src/protocol/common.rs`。

## 8. 编译与依赖

- `Cargo.lock` 1,519 包；`codex-core` 自身 116 个依赖；core 源码约 30 万行。
- 需 C/C++ 工具链：`openssl-sys`（vendored，需 perl+make+cc）、`aws-lc-sys`（需 cmake/ninja）、`libsqlite3-sys`、`zstd-sys`、`curl-sys`。
- **好消息**：V8（`rusty_v8`）只被 `codex-code-mode-runtime` ← `codex-code-mode-host` 引入，而后者在 workspace 内**无人依赖**，默认构建图不含 V8。
- 3GB x86_64 机器（我们的 `linux-box`）：能编但要调——`-j1`/`-j2` + `lld`/`mold`，`aws-lc-sys` 是最可能 OOM 的单点，首次全量约 25–50 分钟，峰值 RSS 约 2.2–3.0 GB，磁盘 ≥8 GB。

## 9. 落地规矩

1. **不要依赖 `codex-core` 内部模块**（`session` 是 `pub(crate)`）。真要完整能力时改走方案 B，并把协议 pin 到 commit hash。
2. 沙箱走 `SandboxManager::transform` + `spawn_process`，**不要自己拼** `sandbox-exec` / `bwrap` 参数。
3. 消息模型直接复用 `codex_protocol::models::ResponseItem`，工具回填格式与 codex 天然同构。
4. 工具层复用 `ToolDefinition`/`ToolSpec`，我们自己的工具实现同名 trait。
5. **macOS 与 Linux 必须分别回归**：CI 显式断言 `get_platform_sandbox()` 结果，别让 Linux 静默降级到 landlock 或直接不沙箱。
6. Linux 目标机必须有 `bwrap`（bubblewrap），否则主路径不可用——需要在安装/自检里显式检查。
