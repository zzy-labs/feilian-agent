# feilian-agent

飞廉 Agent —— 面向 macOS / Linux 的本地 AI 智能体，Rust 实现。

设计上参照 [hermes-agent](https://github.com/NousResearch/hermes-agent) 的功能与进程模型，
代码执行与沙箱复用 [codex](https://github.com/openai/codex) 的底座 crate。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/architecture.md](docs/architecture.md) | 架构设计草案、决策记录、里程碑、风险 |
| [docs/research/hermes-agent.md](docs/research/hermes-agent.md) | hermes-agent 架构研究（功能参照系） |
| [docs/research/codex.md](docs/research/codex.md) | codex 复用可行性研究（底座选型依据） |

## 当前状态

架构设计阶段（M0 未开工）。技术栈：Rust 2024 / tokio / rusqlite / ratatui。

## 开发

待补充。
