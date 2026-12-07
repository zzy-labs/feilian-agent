# Hermes Agent 架构研究

> 对象：`NousResearch/hermes-agent`（Python，13,456 个 `.py`、约 319 万行）
> 用途：飞廉 Agent 的功能参照系。本文只记录**影响我们设计**的部分。

## 1. 两条设计铁律

来自仓库 `AGENTS.md`，比任何模块划分都重要：

1. **每会话 prompt 缓存神圣不可破坏。** 中途改历史、换工具集、重载记忆或重建 system prompt 都会打断缓存前缀，成倍放大成本。唯一例外是上下文压缩。
2. **核心是窄腰，能力在边缘。** 每个模型工具都会出现在每次 API 请求里，所以新增**核心**工具的门槛极高；新能力应作为「CLI 命令 + skill」「服务门控工具」或「插件」出现。

## 2. 进程模型（对我们最关键的一点）

- `gateway` 是**唯一 canonical session 写者**，AIAgent 以线程形式跑在 gateway 进程内（`gateway/run_background.py`）。
- CLI、TUI、Electron 桌面、Web、ACP 编辑器、cron、22 个 IM 平台**全是客户端**，经 `/api/ws` 向 gateway 投递 `session.create` / `session.prompt`。
- 一个 gateway 进程可服务多 profile（`gateway.multiplex_profiles`），所有跨轮次代码必须显式绑定 scope。
- 契约由 Python 类型生成 TS（`apps/shared/src/gateway-contract.generated.ts`）——类型化 wire 是他们后期才补的教训。

**对我们的启示**：选「daemon + 瘦客户端」是对的，但契约必须**从一开始**就是单一事实源（我们走 Rust → `ts-rs`/JSON Schema 导出）。

## 3. 一轮对话的执行链

```
用户输入
 → process_input
 → turn_preflight（压缩闸门：超阈值先压缩）
 → turn_request_assembly → turn_api_request
 → turn_api_call（可中断流式）
 → turn_response_intake / check
 → turn_tool_round::run_tool_round（并发批次工具执行）
 → turn_final_response / finalizer
```

同步阻塞循环，`max_iterations=500`，消息一律 OpenAI 格式。

**中断语义三档（值得抄）**：

| 操作 | 语义 | 行为 |
|---|---|---|
| `interrupt` | 硬停 | 置位标志 → 取消当前 HTTP → 广播子代理 |
| `steer` | 不打断 | 工具批结束后作为独立 user 行注入 |
| `redirect` | 只取消请求 | 落成 `assistant(占位) → user(修正)`，保持角色交替与缓存前缀稳定 |

## 4. 工具系统

- 注册：每个 `tools/*.py` 导入时 `registry.register(name, toolset, schema, handler, check_fn, requires_env)`；靠模块清单发现（38 个模块），**导入即副作用**。
- Schema：`tools/schemas.py::get_tool_definitions` 产出 OpenAI function schema，LRU 缓存键含 toolset 指纹与 `check_fn` TTL。
- 渐进披露：`tools/deferral.py` 把 MCP/插件工具折叠成 `tool_search`/`tool_describe`/`tool_call` 三桥，BM25 目录检索。
- 兼容：**MCP 兼容**（stdio/SSE/HTTP + OAuth + 惰性连接）、**agentskills.io 兼容**。
- 约 28 个 toolset / 189 个工具文件：terminal、file、browser(CDP)、web、vision、code_exec、memory、skills、delegation、cron、kanban、computer_use、媒体生成、messaging。

**启示**：`check_fn` 门控（工具是否可用取决于可达性/开关）和渐进披露都值得保留；但「导入即自注册」不适合 Rust，改为编译期清单。189 个工具是**反面教材**——我们 v1 控制在 15 个以内。

## 5. 模型接入

- `ProviderProfile`（dataclass）是唯一 provider 声明点，实体在 `plugins/model-providers/<name>/`。
- 统一三种 `api_mode`：`chat_completions` / `codex_responses` / `anthropic_messages`，各 wire 在 `agent/transports/`，全部收敛为 OpenAI 消息格式。
- 解析链：`(provider, model)` → `(api_mode, api_key, base_url)`。
- 压缩：`ContextCompressor`，默认阈值 50%，顺序为「先剪旧 tool 结果（不调 LLM）→ 选边界 → 辅助模型生成结构化摘要」。

## 6. 执行环境抽象

```python
class BaseEnvironment(ABC):
    def _run_bash(self): ...    # 子类只实现这个
    def cleanup(self): ...
    def execute(self): ...      # 基类统一处理 cwd 跟踪/超时/中断/输出截流
```

六后端表驱动：local / docker / ssh / modal / daytona / vercel_sandbox，`_check_requirements` 做探测降级。

**启示**：「基类统一生命周期 + 子类只实现执行原语」这个二分法是最干净的可移植边界。

## 7. 记忆与技能

| | 形态 | 位置 |
|---|---|---|
| 记忆 | `MEMORY.md` + `USER.md` 纯文件，条目分隔符 `\n§\n`，有字符预算，注入 system prompt | `get_memory_dir()` |
| 技能 | `SKILL.md` + YAML frontmatter（`name`/`description`≤60/`version`/`platforms`/`metadata.hermes.*`），可带 `scripts/ references/ templates/` | `skills/<category>/<name>/`、`~/.hermes/skills/` |
| 技能自改进 | `agent/curator.py` 空闲触发，用辅助模型 fork 子代理做 pin/archive/consolidate/patch，**只归档不删除** | `.curator_state` |

技能工具面：`skills_list` / `skill_view` / `skill_manage`。

## 8. 会话持久化

`~/.hermes/state.db`（SQLite + FTS5）。契约层 `persistence/` 有 34 个 Protocol、22 个 repository，后端 `persistence/sqlite/`。会话有 **lineage**（压缩产生父子），就地压缩用 `active=0/1` 代际归档。轨迹另存 ShareGPT JSON。

## 9. 子代理 / cron / IM

- **子代理**：`spawn.py::_build_child_agent` 在主线程构造子 AIAgent，`DaemonThreadPoolExecutor` 中运行——**同进程线程隔离**，独立 session_id 与 DB 行，可独立 provider/model，`delegate_task.tasks[]` 按 group 并行。
- **cron**：JSON 存 `~/.hermes/cron/jobs.json`，`scheduler.tick` 驱动，at-most-once（先推进 `next_run_at` 再 dispatch）。
- **IM**：`gateway/platforms/base.py` 基类 + 插件，adapter 只做 ingress/egress，每平台预设基础 toolset。

## 10. 配置

- `.env` **只放 secret**，行为配置进 `config.yaml`。
- 优先级：CLI flag > 环境变量/`.env` > `config.yaml` > 默认值。
- 路径由 `get_hermes_home()` 决定（context override > `HERMES_HOME` > `~/.hermes`）。

---

## 11. 对飞廉的取舍结论

**照搬**
- daemon 作为唯一会话权威 + 瘦客户端模型
- 中断三档语义（interrupt / steer / redirect）
- `BaseEnvironment` 式的「生命周期与执行原语分离」
- SKILL.md / agentskills.io 兼容的技能格式
- 压缩前先剪 tool 结果、再摘要的两段式
- SQLite + FTS5 + 会话 lineage

**改造**
- 「导入即注册」→ 编译期工具清单 + 显式 `ToolDef`
- thread-local / contextvar 的隐式全局（`_interrupt_requested`、`_last_resolved_tool_names`）→ Rust 必须显式传 `TurnContext`
- 36 个 `turn_*` 相位 → 收敛成约 8 个显式状态机阶段

**砍掉**
- ACP 编辑器适配器、动态 Python 插件系统、22 个 IM 平台（按需做 2–4 个）、五层 i18n、compat 迁移 shim
- 189 个工具 → v1 控制在 15 个以内
