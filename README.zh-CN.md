# 🪶 飞廉智能体（`feilian`）

[English](README.md) | **简体中文**

**面向 macOS 与 Linux、以单个 Rust 二进制分发的轻量安全型个人 AI Agent。**  
*一个守护进程，三端统一入口 —— Web 控制台、终端 TUI 与飞书 / Telegram 机器人共用同一份对话权威状态。* 🚪✨

---

## ✨ 核心特性

- **⚡ 单二进制守护进程 + 轻量客户端（`feilian serve`）**  
  守护进程通过本地 Unix Domain Socket（`0600` 权限与对端凭证校验）独占管理 `state.db` 与 FTS5 全文检索；Web、TUI 与 IM 随时接入同一个会话无缝接力。
- **🌐 内嵌本地回环 Web 工作台（`feilian-web`）**  
  Vite + React + TypeScript 单页应用通过 `include_dir!` 编译进二进制，无需额外前端托管。内置中英双语、浅色/深色/跟随系统主题、4 步初始化向导、结构化可展开工具调用卡片（终端命令输出/代码 Diff/输入输出详情）与对话删除。服务严格绑定本机回环地址（`127.0.0.1` / `::1`），生产环境配合 [Pingclair](https://github.com/dorianverlaine/pingclair) 反向代理与 Cloudflare Access JWT（`RS256`/`ES256` 本地 JWKS 验签）+ Same-Origin/CSRF 双重校验。
- **💬 出站 IM 网关适配器（`feilian-im`）**  
  - **飞书 / Lark**：基于长连接出站（零公网入站端口），支持 CardKit 卡片流式更新、收信即贴敲键盘表情、带超时自动拒绝的审批交互卡片、私聊配对授权与 `#new` / `开启一个新话题` 话题隔离。  
  - **Telegram**：长轮询接收消息，收信即刻回复 `👀` Reaction、支持群组 Topic 线程隔离、Inline 按钮审批与媒体暂存。
- **🔐 默认失败关闭（Fail-Closed）的 OS 沙箱（`feilian-exec`, `feilian-netstack`, `feilian-network`）**  
  绝不静默降级裸奔：macOS 调用原生 Seatbelt（`sandbox-exec`），Linux 使用 `bwrap` + 非特权用户命名空间 + seccomp 系统调用黑名单。默认隔离主机网络，可按需开启 `[sandbox.egress]` 域名白名单代理（Linux 下通过用户态 TCP 中继强制兜底）。
- **🛡️ 分层审批与高危命令审查（`feilian-approval`）**  
  引号感知 Shell 解析器 + 确定性前后缀规则表 + `<tool_output>` 非受信隔离标签 + 可选 Auto Judge 自动审查；无人值守会话遇到高危操作一律拒绝并落盘，绝不挂起等待确认。
- **🧠 长期记忆与可移植技能（`feilian-memory`, `feilian-skills`）**  
  字符预算受控且经过威胁/密钥扫描的 `USER.md` / `MEMORY.md` 双向镜像存储，兼容 `agentskills.io` 的 `SKILL.md` 索引与按技能开关控制。
- **🔌 多协议模型接入（`feilian-provider`）**  
  原生支持 `chat_completions`（DeepSeek、OpenRouter 及各类兼容端点）、`responses`（OpenAI）与 `anthropic_messages`，密钥优先存入系统钥匙串（支持 `secrets.env` 回退）。
- **🩺 本地优先的诊断日志（`feilian logs`, `feilian doctor`）**  
  不采集遥测，不自动上传崩溃数据。结构化 `tracing` 滚动日志仅保存在本地 `<FEILIAN_HOME>/logs/` 目录。

---

## 🏗️ 仓库架构

Crate 依赖严格保持单向（`cli → gateway → core → {provider, tools, store, exec}`），`feilian-protocol` 处于第 0 层：

```text
crates/
├── feilian-protocol   # 统一 JSON-RPC / 事件线缆契约
├── feilian-config     # 分层 TOML 配置、Profile 与系统密钥存取
├── feilian-store      # SQLite + FTS5 存储仓库与编号迁移
├── feilian-provider   # chat_completions / responses / anthropic_messages 适配器
├── feilian-exec       # macOS Seatbelt 与 Linux bwrap + seccomp 沙箱执行器
├── feilian-netstack   # Linux 沙箱网络隔离用户态 TCP 中继
├── feilian-network    # 出口域名白/黑名单代理策略
├── feilian-approval   # Shell 词法解析、前后缀规则表与审批策略
├── feilian-prompts    # 外部 Markdown 提示词模板与快照校验
├── feilian-skills     # SKILL.md 发现、解析与数据库索引
├── feilian-memory     # 受控 USER.md / MEMORY.md 同步与注入威胁扫描
├── feilian-tools      # 内置工具注册表（Shell、读写编辑、搜索、网页、子智能体）
├── feilian-core       # Turn 状态机、并发批处理、上下文压缩与生命周期 Hook
├── feilian-gateway    # 会话权威守护进程、多端广播、子智能体与管理 RPC
├── feilian-client     # 异步 UDS RPC 客户端
├── feilian-im         # 飞书与 Telegram IM 网关适配器
├── feilian-web        # 回环 Axum 服务端、Cloudflare Access JWT/CSRF 与内嵌 SPA
├── feilian-tui        # 终端交互界面（ratatui）
└── feilian-cli        # `feilian` 单二进制命令行入口
web/                   # Vite + React + TypeScript 前端源码与构建产物 dist/
```

---

## 🚀 快速开始

### 环境依赖

- **Rust** `1.100.1`（见 [rust-toolchain.toml](rust-toolchain.toml)）
- **Node 24 + pnpm 10+**（仅修改前端重新打包时需要）与 [`just`](https://github.com/casey/just)
- **仅 Linux 需要**：安装 `bubblewrap`（`bwrap`）并启用非特权用户命名空间

### 源码构建

```bash
cargo build --release --bin feilian
# 可选：重新编译前端并生成内嵌资源到 web/dist/
just web-build
```

### 通过 Web 配置向导本地启动

无需手写 TOML，可直接启动回环 Web 页面并在浏览器内完成引导配置：

```bash
# 本地开发回环预览（仅限 localhost 访问时绕过 Cloudflare Access JWT）
FEILIAN_WEB_ENABLED=1 FEILIAN_WEB_INSECURE=1 ./target/release/feilian serve
```

浏览器打开 **http://127.0.0.1:8080/**，点击左下角用户卡片 → **首次配置向导**，即可分 4 步完成模型服务商（DeepSeek / OpenRouter / OpenAI / Anthropic / 自定义端点）、只写 API Key、人设、沙箱网络与飞书/Telegram 渠道配置。

### 常用命令行

```bash
feilian                      # 启动终端 TUI（未启动守护进程时会自动拉起）
feilian run "git status"     # 执行单次非交互任务
feilian doctor               # 检查沙箱可用性、配置、Web/IM 状态与崩溃记录
feilian logs -f              # 实时查看本地滚动守护进程日志

feilian web setup            # 向 config.toml 写入 [web] 回环监听配置
feilian web pingclair --domain chat.example.com  # 生成 Pingclairfile 反代配置片段

feilian im setup feishu      # 引导配置飞书应用凭证与访问策略
feilian im setup telegram    # 引导配置 Telegram Bot Token 与访问策略
feilian im approve <platform> <CODE>             # 批准私聊配对授权码
```

---

## 🛠️ 开发与验证

```bash
just fmt           # 格式化 Rust 代码
just ci            # 格式检查 + clippy (-D warnings) + 边界检查 + nextest
just test-cargo    # 使用标准 cargo test 运行全量测试
just web-build     # 构建前端 SPA 到 web/dist/
just web-dev       # 启动 Vite 热更新开发服务（自动代理 /api 至 127.0.0.1:8080）
just deny          # 运行 cargo-deny 检查安全公告、协议与依赖来源
just verify-linux  # 同步到 Linux 验证机执行 clippy 与 bwrap/seccomp 测试
```

---

## 🗺️ 开发路线图

| 里程碑 | 内容范围 | 当前状态 |
|---|---|---|
| **M0–M2** | OS 沙箱、SQLite + FTS5 存储、多模型协议、基础工具、分层审批、提示词、TUI、记忆与压缩 | ✅ 已完成 |
| **M3** | 并行子智能体（`delegate_task`）、多端会话实时广播、中途引导/重定向/中止与 Hook | ✅ 已完成 |
| **M4** | 飞书长连接网关、CardKit 流式卡片与带超时控制的交互式审批 | ✅ 已完成 |
| **M5** | Telegram Bot 适配器（即时 `👀` 反馈、Topic 线程隔离、Inline 按钮审批与媒体暂存） | ✅ 已完成 |
| **M6** | 回环 Web 控制台（`feilian-web` + Vite React SPA）、Pingclair + Access JWT、CSRF 与向导 | ✅ 已完成 |
| **M7** | 无人值守 `cron` 定时调度器、`cronjob` 工具及 IM / 本地结果投递 | 🚧 下一步 |
| **M8** | 深度记忆策展（空闲自动整理、变更前后审计记录与归档恢复） | 📋 规划中 |

---

## 📚 延伸文档（英文）

| 文档 | 内容说明 |
|---|---|
| [docs/architecture.md](docs/architecture.md) | 总体架构设计、核心决策（`D1`–`D12`）、安全模型与里程碑 |
| [docs/web.md](docs/web.md) | Web SPA 架构、Pingclair 反向代理部署、Cloudflare Access JWT 与 CSRF 防护 |
| [docs/im-gateway.md](docs/im-gateway.md) | 飞书与 Telegram 网关设计、配对机制、流式推送与卡片审批 |
| [docs/security-alignment.md](docs/security-alignment.md) | 沙箱边界、密钥保护、出口网络控制与已知安全差异追踪 |
| [docs/prompts.md](docs/prompts.md) | 系统提示词拼装逻辑、信任分级与快照测试 |
| [docs/toolchain.md](docs/toolchain.md) | Rust 工具链版本锁定、Lint 规范与 CI 工作流 |
| [docs/releasing.md](docs/releasing.md) | 发布打标、构建产物打包与校验流程 |
| [AGENTS.md](AGENTS.md) | 仓库架构不变量与开发协作约束 |

---

## 📄 开源协议

基于 **Apache License, Version 2.0** 开源，详情请见 [LICENSE](LICENSE)。
