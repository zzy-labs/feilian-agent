# OpenClaw — a user journey through the feature surface

Evidence: `github.com/openclaw/openclaw` at commit `317d97e4f`; citations are `path:line` there. Verdicts judge each capability against Feilian (`docs/architecture.md`): Rust daemon, web + TUI + IM, sandboxing as the differentiator.

## 1. Install and first run

| Stage | What the user meets | Evidence |
|---|---|---|
| Install | `curl … install.sh`, PowerShell, or `npm i -g openclaw@latest`; installer provisions Node | `README.md:28-43` |
| Requirement | Node 24.16+ on 24.x or 26.1+; the macOS app ships its own runtime | `docs/start/getting-started.md:15`, `docs/start/onboarding.md:14-15` |
| Onboarding | One prompt: scan saved auth → `CODEX_HOME` → Claude CLI → API keys → local models; at most four tries, first live completion wins | `docs/start/onboarding.md:185-196` |
| Gating | Workspace, gateway and channels are configured only after inference passes | `docs/start/onboarding-overview.md:13-14` |
| Service | "Keep running in the background?" → LaunchAgent, systemd user unit, Scheduled Task | `docs/start/getting-started.md:37-41`, `:88-96` |
| Ready | Gateway on 18789, dashboard opens, first message | `docs/start/getting-started.md:114-128` |

"About 5 minutes" is the vendor claim (`docs/start/getting-started.md:9-10`); provider sign-in takes longer (`:78-80`). Failures are concrete: no route drops to manual provider setup (`:38-40`); an expired Claude login is named and fixed with `claude auth login` (`docs/start/onboarding.md:226-228`); `EADDRINUSE` (`docs/help/troubleshooting.md:288`); an unapproved DM sender reads as "no replies" (`:232`). `openclaw triage` writes a sanitized diagnosis for an agent handoff (`docs/start/getting-started.md:182-190`).

- Detected-credential quick start — **worth copying.**
- Live-completion gate before saving config — **worth copying.**
- Installer provisioning Node and a service — **worth ignoring** (single Rust binary).
- `triage` → coding-agent handoff — **worth copying.**

## 2. First useful task

The first turn is a ritual: it seeds `AGENTS.md`, `SOUL.md`, `IDENTITY.md`, `USER.md`, `BOOTSTRAP.md` (`docs/start/bootstrapping.md:20`), asks the agent's name, offers a soul line, four generated avatars, and "minimal recommended plugin set or maximum convenience" (`:21-31`), then deletes `BOOTSTRAP.md` (`:34`). The real invitation is chat in the Control UI (`docs/start/getting-started.md:125-128`); the fastest second door is Telegram with one bot token (`docs/channels/index.md:21-24`).

- Prompt-level identity ritual — **worth copying** (no new core tool).
- Generated avatars and plugin recommendations — **worth ignoring.**

## 3. Daily use

| Surface | What it is | Evidence |
|---|---|---|
| Control UI | Vite SPA on 18789, speaking the Gateway WebSocket | `docs/web/control-ui.md:11-28` |
| TUI | `openclaw tui`, or `openclaw chat`/`--local`; local mode loses Gateway features | `docs/web/tui.md:22-47` |
| IM | 33 catalogued channels; Telegram first | `docs/channels/index.md:21-24`, `:41-73` |
| Desktop / mobile | macOS, Windows Hub, Linux, iOS, Android | `README.md:19`, `docs/start/onboarding-overview.md:26-32` |
| Browser | Chrome extension drives signed-in tabs; automation only | `docs/tools/chrome-extension.md:15-21` |

`openclaw resume` fuzzy-matches key, name or label across 50 recent sessions and accepts a `--handoff` payload from the Control UI (`docs/cli/resume.md:12-23`, `:37`).

Memory is four Markdown files — `USER.md`, `MEMORY.md`, `memory/YYYY-MM-DD.md`, `DREAMS.md` — with no hidden state (`docs/concepts/memory.md:9-41`); untrusted provenance quarantines a file and surfaces it in `doctor` (`:13-24`); background "dreaming" consolidation is on by default (`docs/concepts/dreaming.md:13-19`).

Skills: `SKILL.md` plus frontmatter across seven precedence levels (`docs/tools/skills.md:11-15`, `:39-48`); Skill Workshop gives agent-written skills history, undo and a 30-day archive (`docs/tools/skill-workshop.md:16-19`).

- Control UI and TUI — **already have.**
- Channel breadth (33 platforms) — **worth ignoring.**
- Resume picker with handoff payload — **worth copying.**
- Markdown memory with dated notes — **already have.**
- Read-time provenance quarantine — **worth copying** (we scan writes only).
- Learned-skill versioning and undo — **worth copying.**

## 4. Power features

- **Automations** — cron, inbound webhooks, Gmail PubSub; output to a channel, webhook or nowhere (`docs/automation/cron-jobs.md:3-12`). Cron — **already have** (M7); external triggers — **worth ignoring.**
- **Subagents** — `sessions_spawn` with `isolated` vs `fork`, depth 5, 5 children, 8 concurrent, announces results (`docs/tools/subagents.md:12-14`, `docs/tools/subagents/tool-reference.md:17-20`, `docs/tools/subagents/nesting.md:17-27`). **Already have** (`delegate_task`, depth ≤2); the fork switch — **worth copying.**
- **Plugins** — 189 extension packages; the inventory lists 80 core, 104 external, 3 source-only (`docs/plugins/plugin-inventory.md:55`, `:219`, `:431`); manifest validated without executing code (`docs/plugins/manifest.md:27-31`). **Worth ignoring** — in-process JS contradicts a single binary and a 15-tool core.
- **Approvals** — `deny`/`allowlist`/`ask`/`auto`/`full` (`docs/tools/permission-modes.md:42-48`), tighten-only (`docs/tools/exec-approvals.md:24-30`), pending queue resolved from the CLI (`docs/cli/approvals.md:37-41`). **Already have**; tighten-only and the queue — **worth copying.**
- **Sandboxing** — off by default; Docker, Podman, SSH, OpenShell, Crabbox; "not a perfect security boundary" (`docs/gateway/sandboxing.md:9-12`, `docs/gateway/sandboxing/modes-scope-and-backend.md:17`). **Worth ignoring** — fail-closed seatbelt/bwrap is our edge.
- **Multi-model** — auth rotation then model fallback (`docs/concepts/model-failover.md:11-14`); cheaper subagent models (`docs/tools/subagents.md:25-32`). Fallback chain — **worth copying**; provider breadth — **already have.**
- **MCP** — both directions: serve channel conversations, and a registry for outbound servers with OAuth (`docs/cli/mcp.md:11-22`). **Worth copying** — we have none.
- **Hooks** — in-process JS on message and session events, trusted and unsandboxed (`docs/automation/hooks.md:13-17`, `:32-36`); five bundled (`docs/automation/hooks/bundled-hooks.md:16-22`). **Already have** (sandboxed); their model — **worth ignoring.**
- **Computer use** — experimental CUA driver needing Accessibility and Screen Recording (`extensions/cua-computer/README.md:3-9`); `screen` only rearranges Control UI panes (`docs/tools/screen.md:11-13`). **Worth ignoring.**
- **Worktrees, nodes, voice, multiplayer** — per-task git worktrees (`docs/concepts/managed-worktrees.md:3-11`), device nodes (`docs/nodes/index.md:14-20`). **Worth ignoring.**

## 5. Skill / plugin catalogue

A skill is `SKILL.md` with `name`, a one-line `description` shown to the agent, and `metadata.openclaw` (`os`, bins, brew install) — `skills/peekaboo/SKILL.md:5-20`, `docs/tools/creating-skills.md:55-60`. A plugin is `openclaw.plugin.json` plus `package.json`, validated statically; Claude, Codex and Cursor bundles are auto-detected (`docs/plugins/manifest.md:11-31`). Publishing is ClawHub-first — `openclaw plugins search`, `openclaw skills install`, `clawhub package publish` behind review, `npm:` as escape hatch (`docs/plugins/community.md:21-53`, `docs/cli/skills.md:32-38`).

| Domain | Bundled skills | Purpose |
|---|---|---|
| Automation and dev | 11 — `coding-agent`, `github`, `gh-issues`, `tmux`, `spike`, `oracle`, `gemini`, `mcporter`, `peekaboo`, `node-inspect-debugger`, `python-debugpy` | Delegate coding, git/PRs, debugging, macOS UI |
| Productivity | 8 — `notion`, `obsidian`, `trello`, `gog`, `apple-notes`, `apple-reminders`, `bear-notes`, `things-mac` | Notes, boards, mail, tasks |
| Media | 9 — `creative-project`, `diagram-maker`, `meme-maker`, `gifgrep`, `songsee`, `nano-pdf`, `summarize`, `visualize`, `create-blobster` | Images, diagrams, PDFs, summaries |
| Audio | 7 — `openai-whisper`, `openai-whisper-api`, `sherpa-onnx-tts`, `sag`, `spotify-player`, `blucli`, `sonoscli` | STT/TTS, playback |
| Home | 3 — `openhue`, `eightctl`, `camsnap` | Lights, sleep pod, cameras |
| Web | 3 — `weather`, `goplaces`, `blogwatcher` | Weather, places, feeds |
| Comms | 2 — `himalaya`, `xurl` | Mail, X |
| Security | 2 — `1password`, `healthcheck` | Secrets, hardening |
| Self-operation | 6 — `control-ui`, `node-connect`, `clawhub`, `model-usage`, `skill-creator`, `create-template` | Operate and extend itself |
| Food | 1 — `ordercli` | Order status |

Plus four custodian skills (`custodian-skills/`): add a provider, configure a channel, diagnose the gateway, bake a cloud image.

- `SKILL.md` format — **already have** (agentskills.io compatible).
- ClawHub marketplace — **worth ignoring.**
- Foreign Claude/Codex/Cursor bundles — **worth ignoring.**

## 6. What a user cannot do

- Get host-level isolation: sandboxing is opt-in, container-only, imperfect (`docs/gateway/sandboxing.md:9-12`).
- Isolate third-party code: plugins and hooks are in-process (`docs/automation/hooks.md:32-36`, `docs/gateway/sandboxing/supported-capability-matrix.md:26`).
- Install without Node 24+ (`docs/start/getting-started.md:15`); no single binary.
- Rely on a native Windows Gateway; it falls back to WSL (`docs/platforms/windows.md:11-14`).
- Use Gateway features in TUI local mode (`docs/web/tui.md:47`).
- Receive unknown DMs without pairing (`README.md:81`).
- Chat from the browser extension (`docs/tools/chrome-extension.md:19-21`).
- Run multi-tenant: "designed for one trusted operator" (`docs/start/onboarding.md:88`).

Six bundled skills are macOS-only (`skills/peekaboo/SKILL.md:10`). These gaps are our differentiator or deliberate scope; nothing here is worth copying.
