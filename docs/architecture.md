# 飞廉 Agent 架构设计（v0 草案）

> 状态：**讨论中**，待决策项见 §17
> 最后更新：2026-12-07

## 1. 定位

面向公众的本地 AI 智能体：**单二进制分发**（macOS / Linux），启动快、无语言运行时依赖；**安全隔离**是差异点——所有代码执行走沙箱，审批与执行策略可控；具备 hermes-agent 的核心能力（会话、技能、记忆、子代理、定时任务、IM 接入）。

## 2. 已定决策

| # | 决策 | 结论 |
|---|---|---|
| D1 | codex 复用方式 | **只复用底座 crate，agent loop 自写**（`codex-protocol`/`tools`/`sandboxing`/`shell-command`/`execpolicy`/`apply-patch`） |
| D2 | 产品形态 | **daemon + 瘦客户端分离**，daemon 是唯一会话权威 |
| D3 | v1 能力 | 会话持久化+FTS、技能、长期记忆、子代理并行、cron、IM 网关 |
| D4 | 优先目标 | 单二进制分发/性能、安全隔离、面向公众 |
| D5 | IM 平台 | Telegram、飞书/Lark、钉钉、企业微信、QQ（**微信个人号不做**） |
| D6 | 模型接入 | OpenAI Responses、OpenAI 兼容（国产为主 + OpenRouter）、Anthropic |
| D7 | 许可证 | Apache-2.0 |
| D8 | 用户模型 | **单用户本地**；daemon 默认只监听 UDS，不暴露公网 |

## 3. 进程模型

```
┌─────────────── 客户端（瘦） ───────────────┐
│  feilian tui          feilian run（一次性） │
│  未来：macOS 桌面 / Web / 手机              │
└───────────────────┬────────────────────────┘
                    │ JSON-RPC 2.0 over UDS（本地默认）
                    │ 同协议可换 WebSocket（远程，可选）
┌───────────────────▼────────────────────────┐
│                feiliand                     │
│  ┌──────────┐ ┌───────────┐ ┌────────────┐ │
│  │ gateway  │ │ scheduler │ │ IM adapter │ │
│  │(会话权威)│ │  (cron)   │ │ (telegram…)│ │
│  └────┬─────┘ └─────┬─────┘ └─────┬──────┘ │
│       └─────────────┴─────────────┘        │
│              session authority              │
│  ┌──────────────────────────────────────┐  │
│  │ core：turn loop / context / tools    │  │
│  └──────┬────────────────────┬──────────┘  │
│  ┌──────▼───────┐  ┌─────────▼──────────┐  │
│  │ store(SQLite)│  │ exec：codex 沙箱   │  │
│  └──────────────┘  └────────────────────┘  │
└─────────────────────────────────────────────┘
```

- **单二进制，双角色**：`feilian` 一个产物，`feilian serve` 起 daemon，无子命令时作为 TUI 客户端并**按需自动拉起 daemon**（UDS 探活 → 不存在则后台 spawn）。
- **Linux 沙箱 helper 也走同一二进制**：ARGV[0] 命中隐藏分发名时进入 helper 分支（见 §7.3），保持「单文件分发」承诺。
- **daemon 是唯一写者**：客户端不碰 SQLite；断线重连按事件序号补发（§5.3）。

## 4. Crate 划分

| crate | 职责 | M0 |
|---|---|---|
| `feilian-protocol` | RPC 方法、事件、DTO；单一契约源，后续用 `ts-rs` 导出给桌面端 | ✅ |
| `feilian-config` | 分层配置（CLI > env > `config.toml` > 默认）、profile、`FEILIAN_HOME` | ✅ |
| `feilian-store` | SQLite（rusqlite bundled）+ FTS5；会话/消息/工具调用/技能/记忆/cron 仓储 | ✅ |
| `feilian-provider` | LLM 接入：`responses` / `chat_completions` /（later `anthropic_messages`） | ✅ |
| `feilian-core` | turn 状态机、上下文组装与压缩、编排、中断语义 | ✅ |
| `feilian-exec` | 沙箱执行：包 `codex-sandboxing` + `codex-linux-sandbox` + PTY + 流式输出 | ✅ |
| `feilian-tools` | 工具注册表 + 内置工具；对齐 `codex-tools::ToolDefinition` | ✅ |
| `feilian-skills` | `SKILL.md` 解析/发现/索引，agentskills.io 兼容 | M2 |
| `feilian-memory` | `MEMORY.md` / `USER.md` 读写与注入 | M2 |
| `feilian-gateway` | daemon：会话权威、RPC server、子代理调度、scheduler、IM 总线 | M3/M4 |
| `feilian-im` | IM adapter trait + 各平台实现 | M4 |
| `feilian-tui` | ratatui 客户端 | M1 |
| `feilian-cli` | `feilian` 二进制入口（serve/tui/run/config） | ✅ |

依赖方向单向：`cli → gateway → core → {provider, tools, store, exec}`；`protocol` 被所有层依赖，不反向依赖。

## 5. Agent 主循环

### 5.1 单轮状态机

```
Idle → Preflight（预算检查，超阈值压缩）
     → BuildRequest（system prompt + tools + history）
     → Sampling（流式，可中断）
     → 有工具调用？ ──否──→ Finalize（持久化 + 通知）
            │是
            ▼
     Approval（按策略，可能挂起等客户端）
     → ExecuteBatch（并行，受并发/超时约束）
     → AppendResults（ResponseItem::FunctionCallOutput）
     → 回到 Sampling
```

`max_steps` 默认 100（hermes 是 500，太松）。每一步都持久化，进程崩溃可恢复。

### 5.2 中断三档（沿用 hermes 语义）

| 操作 | 行为 |
|---|---|
| `interrupt` | 取消当前模型请求与运行中工具（SIGTERM→超时 SIGKILL），本轮直接结束 |
| `steer` | 不打断；工具批结束后作为独立 user 消息注入 |
| `redirect` | 只取消当前采样请求，落成 `assistant(占位) → user(修正)`，保持角色交替与前缀稳定 |

### 5.3 事件与重放

每个会话维护单调递增 `seq`，事件落 `events` 表。客户端 `session/events { from_seq }` 可从任意点补发——这是「多客户端同时在线 + 断线续传」的基础，也是桌面端后置时不用重构的原因。

## 6. 工具层

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn def(&self) -> ToolDefinition;              // 复用 codex-tools 结构
    async fn call(&self, ctx: &ToolCtx, args: JsonValue) -> Result<ToolOutput>;
    fn available(&self, ctx: &ToolCtx) -> bool;   // 对应 codex check_fn 门控
}
```

**v1 工具清单（15 个上限）**：`exec_command`、`apply_patch`、`read_file`、`write_file`、`search_files`、`web_search`、`fetch_url`、`update_plan`、`skills_list`、`skill_view`、`skill_manage`、`memory`、`session_search`、`delegate_task`、`cronjob`。

原则（来自 hermes 的教训）：**核心工具宁少勿多**；复杂能力做成「CLI 命令 + 技能」，不要进核心工具表——每个工具都进每次请求的 `tools[]`，直接摊在 token 成本上。

## 7. 执行与沙箱

### 7.1 策略

直接反序列化 codex 的 `SandboxPolicy`（`danger-full-access` / `read-only` / `workspace-write` / `external-sandbox`）。

| 场景 | 默认 policy | 网络 |
|---|---|---|
| `exec_command`（交互会话） | `workspace-write` | 关闭 |
| 写文件 / `apply_patch` | `workspace-write` | — |
| `web_search` / `fetch_url` | 宿主进程内，不沙箱 | 开 |
| 用户显式 `/yolo` | `danger-full-access` | 开 |
| **无人值守会话（cron / IM）** | `workspace-write` | 关闭，**且禁止交互审批** |

### 7.2 审批

默认 `AskForApproval::OnRequest`；可选 `unless-trusted` / `never`。审批请求作为事件推给发起会话的客户端，回填 `ReviewDecision`。**无人值守路径没有交互审批**——危险命令直接拒绝并记录，这是必须的安全默认，不能靠「等不到审批就放行」。

execpolicy 复用 `codex-execpolicy` 的 Starlark 前缀规则，支持把「本次允许」沉淀为规则。

### 7.3 单二进制与 sandbox helper

`codex-sandboxing` 在 Linux 上通过 arg0 自调用 helper。我们把自己的可执行文件路径作为 `codex_linux_sandbox_exe` 传入，并在 `main` 最前面加隐藏分发：

```rust
if arg0_is("codex-linux-sandbox") { return codex_linux_sandbox::linux_run_main(); }
```

这样不需要随包分发第二个二进制。**M0 必须实测**：macOS 断言 seatbelt profile 生效（写 `/etc` 被拒），Linux 断言 bwrap 生效（`/proc` 只读、无网络）。不允许静默降级。

## 8. 模型接入

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    async fn stream(&self, req: LlmRequest, cancel: CancellationToken)
        -> Result<BoxStream<'static, ProviderEvent>>;
}
pub enum ProviderEvent { TextDelta(..), ReasoningDelta(..), ToolCallDelta(..), Usage(..), Done(..) }
```

三种 wire：`responses`（OpenAI Responses API，与 codex 同款）、`chat_completions`（DeepSeek/OpenRouter/Qwen/Kimi 等 OpenAI 兼容端点）、`anthropic_messages`。统一收敛为内部消息模型 + `ResponseItem`。

首批覆盖（D6）：

| provider | wire | 备注 |
|---|---|---|
| OpenAI | `responses` | 与 codex 同接口，工具调用/推理兼容性最好 |
| DeepSeek / Qwen / Kimi / GLM | `chat_completions` | 国内可用性 + 价格 |
| OpenRouter | `chat_completions` | 同一个 wire，只是 base_url 与模型名不同，**不新增适配器** |
| Anthropic | `anthropic_messages` | 工具调用强，wire 独立，最后接 |

必须有：流式工具调用增量拼装（`tool_call_id` 分片聚合）、重试与退避、限流、超时、用量记账。

## 9. 上下文管理

排序沿用 hermes：**先剪旧 tool 结果（不调 LLM）→ 选压缩边界 → 辅助模型生成结构化摘要**。默认阈值按模型上下文 50% 触发。**压缩是唯一允许破坏缓存前缀的操作**，其余一律等到下一个会话。

## 10. 持久化

`FEILIAN_HOME`（默认 `~/.feilian/`）下 `state.db`：

| 表 | 关键列 |
|---|---|
| `sessions` | id, title, cwd, provider, model, parent_id(子代理 lineage), archived, created_at |
| `messages` | id, session_id, seq, role, content_json, tokens, created_at |
| `tool_calls` | id, message_id, name, args_json, result_json, status, started_at, ended_at |
| `compactions` | id, session_id, from_seq, to_seq, summary |
| `events` | session_id, seq, payload_json（重放用） |
| `skills` | name, path, description, frontmatter_json, enabled |
| `memories` | scope, key, content, updated_at |
| `cron_jobs` | id, name, rrule, prompt, target_json, next_run_at, enabled |

`messages_fts`：FTS5 虚表，支撑 `session_search`。

## 11. 技能与记忆

- 技能：`SKILL.md` + YAML frontmatter，目录 `skills/<category>/<name>/`，用户目录 `~/.feilian/skills/`，agentskills.io 兼容。v1 只做「加载 + 列表 + 查看 + 手动创建」，自动生成/自改进后置。
- 记忆：`MEMORY.md` + `USER.md`，条目分隔 `\n§\n`，有字符预算，注入 system prompt。**写入前做注入威胁扫描**（记忆会进 system prompt，是提示注入的高价值落点）。

## 12. 子代理

同进程 `tokio::spawn`，每个子代理是独立 session（独立上下文、独立 DB 行、可独立 provider/model），工具子集受限，深度上限 2，并发上限可配。父代理只收汇总结果，不收子代理完整轨迹——这是「零上下文成本」的关键。

## 13. 定时任务

`cron_jobs` 表 + 内存调度器，`rrule` 解析。at-most-once：先推进 `next_run_at` 再派发。投递目标：本地客户端 / IM。失败重试有上限，跑偏要有 watchdog。

## 14. IM 网关

```rust
#[async_trait]
pub trait ImAdapter {
    async fn run(&self, sink: EventSink, ctx: AdapterCtx) -> Result<()>;
    async fn send(&self, msg: Outbound) -> Result<()>;
}
```

adapter 只做 ingress/egress；会话绑定、审批、限流都在 gateway。

平台与接入方式（D5）：

| 平台 | 接入方式 | 备注 |
|---|---|---|
| Telegram | Bot API 长轮询 | 最先做，最简单，无审核 |
| 飞书 / Lark | 官方开放平台，WebSocket 长连接 | 机器人能力完整，优先级第二 |
| 钉钉 | 官方 Stream 模式长连接 | 文档/SDK 略弱于飞书 |
| 企业微信 | 应用消息 + 回调 | 权限与审核较繁 |
| QQ | 官方 Bot API | 生态开放，放最后 |
| ~~微信个人号~~ | — | 非官方协议，封号与合规风险，**明确不做** |

无人值守会话的审批降级（§7.2）对 IM 通道尤其关键：IM 侧默认不提供交互审批，危险命令直接拒绝。

## 15. 客户端

- `feilian`（无参数）→ TUI（ratatui）：多行编辑、slash 命令、流式工具输出、审批弹窗、会话切换。
- `feilian run "..."` → headless 一次性执行，输出 NDJSON 或纯文本。
- 未来桌面端复用同一 RPC 契约。

## 16. 安全模型

1. 沙箱默认**拒网络**、默认 `workspace-write`。
2. 秘密存 OS keychain（`keyring` crate），`.env` 仅作回退。
3. UDS 权限 `0600` + 对端凭据校验（`SO_PEERCRED` / `LOCAL_PEERCRED`）。
4. 记忆与技能内容写入前做威胁扫描。
5. 无人值守会话禁止交互审批（§7.2）。
6. 遥测默认关闭，需显式 opt-in。

## 17. 里程碑

| 阶段 | 内容 | 验收标准 |
|---|---|---|
| **M0** | 骨架：workspace + config + protocol + store + provider(chat_completions) + core loop + exec(沙箱) + `feilian run` | macOS 与 linux-box 上各跑通「模型发起 `ls` 并总结」，且沙箱实测生效（写 `/etc` 被拒、断网） |
| **M1** | TUI + 会话恢复 + 审批 + FTS 检索 + 事件重放 | 杀掉 TUI 重连，会话与输出可从断点续上 |
| **M2** | 技能 + 记忆 + system prompt 组装 + 上下文压缩 | 长会话触发压缩后仍能正确回忆早期结论 |
| **M3** | daemon 拆分 + UDS RPC + 多客户端 + 子代理 | 两个客户端同时看同一会话，互不打架 |
| **M4** | cron + IM（Telegram 优先） | 定时任务无人值守跑通且危险命令被拒 |
| **M5** | 打包发布：macOS 签名公证、Linux 分发、自动更新 | 干净机器一条命令装好，`feilian` 直接可用 |

## 18. 风险

| 风险 | 影响 | 应对 |
|---|---|---|
| codex 是 git 依赖、`0.0.0`、无 semver | 升级即破坏 | 锁 `rev` + `Cargo.lock`；`feilian-exec` 是隔离层，必要时换自研沙箱 |
| 编译重（1,519 包），linux-box 仅 3GB | Linux 侧迭代慢 | `-j1` + `lld`；mac 上开发、linux-box 只跑集成测试；必要时加内存 |
| Linux 依赖 `bwrap` 与用户命名空间 | 部分发行版不可用 | 启动自检 + 明确报错，不静默降级 |
| macOS `sandbox-exec` 长期看可能被 Apple 移除 | 沙箱失效 | 抽象在 `feilian-exec` 内；备选 `EndpointSecurity`/容器方案 |
| 中国 IM 平台多为私有/半开放协议 | 适配成本高 | 优先官方 Bot/Webhook/Stream 模式，个人号微信不做 |
| 公网 daemon 暴露风险 | 认证缺失导致越权 | 默认仅 UDS；远程必须显式开启 + token |

## 19. 已决策与遗留

2026-12-07 已定：D1 codex 只复用底座、D2 daemon + 瘦客户端、D3 v1 能力范围、D4 优先目标、D5 五个 IM 平台、D6 三种 wire、D7 Apache-2.0、D8 单用户本地。

本轮**不阻塞 M0**、后续再定的问题：

- **品牌与产品名**：`feilian` / 飞廉 是否定稿；二进制的名字会出现在用户 PATH、安装脚本、包管理器里，越早定越省事。
- **i18n**：面向公众是否需要中英双语（hermes 的五层回退是反面教材，我们最多做 zh-CN / en 两套）。
- **遥测**：默认关闭是底线；要不要提供完全关闭之外的 opt-in 匿名指标。
- **M0 的任务拆分粒度**：见 §17，具体到 issue 级拆分在动工时定。
