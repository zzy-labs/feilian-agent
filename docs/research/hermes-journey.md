# Hermes Agent: the user journey

Read from the checkout at commit `4519129` (~13.5k Python files, 478 MB). Judgements are for
Feilian (`docs/architecture.md`): Rust daemon, web/TUI/IM, sandbox-first, 15-tool core.

## 1. Install and first run

Install is a shell one-liner with platform variants: `curl … | bash` on Linux/macOS/WSL2,
PowerShell on native Windows, a signed APT repo on Android/Termux (`README.md:37-61`). The script
stages a SHA-256-pinned `uv` and refuses an unsupported OS/arch rather than degrading
(`setup-hermes.sh:6-13,70,84`). It resolves Python 3.14 plus Node/npm/pnpm, ripgrep and FFmpeg
(`README.md:53-55`); Python support is 3.14 in practice (`pyproject.toml:15`).

Credentials come first: Nous Portal OAuth in one command (`hermes setup --portal`,
`README.md:132-137`) or any provider key via `hermes model` (`README.md:111`). With no provider,
`hermes` prints "It looks like Hermes isn't configured yet" and asks "Run setup now? [Y/n]"
(`hermes_cli/main.py:1431-1448`); without a TTY it exits 1 (`main.py:1444-1446`). The wizard has
five sections: model, terminal backend, agent settings, messaging, tools (`hermes_cli/setup.py:3-6`).

First screen: caduceus banner showing model, cwd, session, provider, toolset availability, MCP
servers and available skills (`hermes_cli/banner.py:708-724`), one rotating tip
(`hermes_cli/cli_info_mixin.py:617`), then `❯`. The docs advertise two minutes to first conversation
(`README.md:170`); a cold install resolves a whole toolchain, so realistically minutes.

Failure modes: antivirus quarantines bundled `uv.exe` (`README.md:72-103`), unsupported arch
(`setup-hermes.sh:84`), Python outside 3.11–3.14 (`pyproject.toml:15`), no TTY.
`hermes doctor --fix` is the built-in repair path (`locales/en.yaml:3726`).

**worth ignoring** — our single binary is the opposite; only the "no provider → offer setup" guard
is free UX.

## 2. First useful task

The CLI scaffolds nothing: a prompt, a tip, and an open invitation to chat (`README.md:67`). The
moves are the general tool loop over named toolsets (`tools/toolsets.py:91`) plus `@file`, `@diff`,
`@url` injection (`locales/en.yaml:3699-3705`) and 500 turns per task (`locales/en.yaml:3721`).
The exception is Desktop onboarding, which walks name/theme/layout/connectors/plugins and ends by
building "the first thing" (`agent/onboarding_text.py:119`).

**already have** — web/TUI chat; the single "build one thing" onboarding beat is the only stealable part.

## 3. Daily use

|Surface|What it is|Verdict|
|---|---|---|
|CLI/TUI|`hermes` chat; `--tui` full-screen Ink app (`hermes_cli/_parser.py:95`); slash commands, inline approvals|already have|
|Desktop|Electron shell with settings, connectors, projects, guided onboarding (`apps/desktop/package.json:6`)|worth ignoring|
|Web|React dashboard on `:9119` for config, keys, sessions, memory, cron (`web/README.md:3,26`)|already have (partial)|
|IM|One gateway, ~20 adapter plugins: Telegram, Discord, Slack, WhatsApp, Signal, Email, Matrix, Teams, SMS, IRC (`README.md:25`, `plugins/platforms/`)|already have|
|API|OpenAI-compatible `/v1/chat/completions` and `/v1/responses` (`gateway/platforms/api_server_openai_routes.py:3-4`)|worth ignoring|

The gateway's first message is fixed: "Welcome to Hermes Agent! Type your message or /help for
commands." (`hermes_cli/gateway_chat_view.py:665`).

Resume: `hermes -c`, `-c "title"`, `--resume <id>` (`locales/en.yaml:3715`;
`hermes_cli/chat_launch.py:62-92`), `/resume`, `hermes sessions browse`
(`locales/en.yaml:3675,3731`). Sessions are shared across surfaces (`README.md:25`) — a Telegram
thread can continue a CLI conversation. `hermes chat --checkpoints` snapshots files before
destructive edits and `/rollback` restores a checkpoint or one file (`locales/en.yaml:3671-3673`) —
**worth copying**: our approval flow rejects a command but has no undo.

Memory: two curated files, `MEMORY.md` (agent notes) and `USER.md` (profile) (`tools/memory_tool.py:2`),
one external provider at a time (`agent/memory_manager.py:3-4`), plus FTS5 search over past sessions
(`tools/session_search_tool.py:5`). Skills are procedural memory loaded on demand and authored by the
agent itself (`tools/skill_manager_tool.py:6-8`).

**already have** memory, session search and cross-surface identity; nothing here is missing.

## 4. Power features

|Capability|What it does|Verdict|
|---|---|---|
|Cron|Natural-language ("every monday 9am"), 5-field cron, ISO one-shot; per-job skills/model/script/`context_from`/workdir/timezone; multi-platform delivery; at-most-once advance; idle watchdog (`cron/AGENTS.md:8-22,38-39`)|worth copying|
|Subagents|`delegate_task` with isolated context; background delegation returns as a new turn; `/bg` (`tools/delegate_task_tool.py:1-2`, `agent/subagents/background.py:1-7`)|worth copying (async completion)|
|Plugins|2,917-entry catalogue, human-merged, full-SHA pins, declared capabilities (`plugin-catalog/README.md:14-35`); plugins run in-process with full privilege (`SECURITY.md:155-170`)|worth ignoring (copy schema only)|
|Browser|CDP attach to your Chromium, cloud providers (Browserbase, Browser Use, Firecrawl), Lightpanda (`locales/en.yaml:3689`, `plugins/browser/`)|worth ignoring|
|Computer use|Desktop control via a skill and tool (`skills/autonomous-ai-agents/computer-use/SKILL.md:3`)|worth ignoring|
|Approvals|Policy gate plus classifier, write-approval, `/yolo` (`approval/`, `locales/en.yaml:3682`)|already have|
|Sandbox|Terminal backends local/Docker/SSH/Modal/Daytona/Vercel (`README.md:29`); local default is not a boundary (`SECURITY.md:58-62,105-115`)|already have (stronger)|
|Memory providers|Pluggable, one at a time (`plugins/memory/config_schema.py:1-8`)|worth ignoring|
|Multi-model|Any provider, `/model` mid-session, per-job model override (`locales/en.yaml:3683`, `cron/AGENTS.md:12`)|already have|
|MCP|Client (`hermes mcp add`) and server (`hermes mcp-serve`) (`locales/en.yaml:3738-3739`)|worth copying (client, isolated)|
|Hooks|Lifecycle hooks incl. `pre_tool_call`, `post_tool_call`, `on_session_end` (`plugins/disk-cleanup/plugin.yaml:5-8`)|already have|
|Kanban, goals, profiles, voice|Multi-agent work queue, `/goal`, `-p` homes, TTS (`cron/AGENTS.md:1`, `hermes_cli/kanban.py:1`)|worth ignoring|

## 5. Skill catalogue

Format: `SKILL.md` with YAML frontmatter — `name`, `description`, `version`, `author`, `license`,
`platforms`, `metadata.hermes.{tags,category,related_skills,config}` (`skills/AGENTS.md:16-21`).
Descriptions are capped at 60 characters (`skills/AGENTS.md:28`); bodies use progressive disclosure
with `references/`, `scripts/`, `templates/` (`skills/AGENTS.md:39-41`); the format is
agentskills.io-compatible. All one-liners are drawn from each skill's `SKILL.md:3`.

**Bundled — 44 skills, active by default** (`skills/AGENTS.md:8`):

|Domain|Skills|
|---|---|
|apple (4)|`apple-notes` Notes CRUD; `imessage` send/read iMessage; `findmy` track devices; `apple-reminders` reminders|
|autonomous-ai-agents (4)|`claude-code` delegate to Claude Code; `codex` delegate to Codex CLI; `computer-use` drive the desktop; `hermes-agent` configure/extend Hermes|
|creative (9)|`architecture-diagram` SVG infra diagrams; `ascii-video` video→ASCII; `baoyu-infographic` infographics; `claude-design` HTML artifacts; `humanizer` strip AI-isms; `manim-video` Manim; `p5js` sketches; `popular-web-designs` 54 design systems; `songwriting-and-ai-music` Suno prompts|
|productivity (9)|`document-to-action-items`; `google-workspace` Gmail/Calendar/Drive; `maps` geocode/routes; `meeting-action-items`; `microsoft-office` docx/pptx/xlsx; `pdf` create/OCR/fill; `product-price-monitor`; `teams-meeting-pipeline`; `weekly-review-planning`|
|software-development (8)|`codebase-inspection` LOC stats; `dogfood` exploratory QA; `github` PRs/issues via `gh`; `requesting-code-review`; `simplify-code` 4-agent cleanup; `spike` throwaway experiments; `systematic-debugging` root cause; `test-driven-development` RED-GREEN|
|research (3)|`arxiv` paper search; `competitor-news-monitor` cited digests; `grounded-citations` verified sources|
|email (2)|`email-inbox-triage`; `himalaya` IMAP/SMTP CLI|
|web/note-taking/media/devops/social (1 each)|`blocked-page-recovery` 403/paywall bypass; `obsidian` vault notes; `youtube-content` transcripts→summaries; `sdlc-review` Kanban handoffs; `xurl` X/Twitter CLI|

**Optional — 141 skills, installed on demand** (`optional-skills/DESCRIPTION.md:3-5`) in 22 domains:
creative 31, mlops 23, research 13, software-development 10, productivity 10, finance 9, devops 7,
autonomous-ai-agents 7, security 6, web-development 5, blockchain/mcp 3 each, the rest ≤2. Installed
with `hermes skills install official/<category>/<skill>` (`skills/AGENTS.md:6-8`).

**Marketplace**: the Skills Hub aggregates skills.sh, well-known endpoints, GitHub taps, ClawHub,
LobeHub and browse.sh plus vendor indexes, cached in `skills/index-cache/`
(`hermes_cli/subcommands/skills.py:14-16`). The agent's own skills are maintained by an idle
curator that archives (never deletes) stale ones and tracks usage (`skills/AGENTS.md:64-72`,
`agent/curator.py:1-7`).

**Plugin spec**: `plugin.yaml` (`name`, `version`, `kind`, `provides_hooks`,
`provides_browser_providers`) plus a catalogue entry (`repo`, 40-char `sha`, `capabilities`,
`tier`, `requires_hermes`) (`plugins/browser/firecrawl/plugin.yaml:1-5`,
`plugin-catalog/a2a-async.yaml:1-20`).

**worth copying** the SKILL.md frontmatter and 60-char description discipline (we have the format,
not the authoring rules), and the curator lifecycle; **worth ignoring** the 141-skill breadth and
the 2,917-plugin catalogue; **already have** the skill file format.

## 6. What a user cannot do

- **Be safe against adversarial content by default.** The default local backend runs on the host;
  the security policy itself says in-process heuristics are "not boundaries" (`SECURITY.md:58-62,137-150`).
- **Share one install.** Single-tenant, no roles or multi-user isolation (`SECURITY.md:32-36`).
- **Trust third-party skills or plugins without reading them.** Both execute arbitrary Python in
  the agent process (`SECURITY.md:137-170`).
- **Ship one binary.** Python 3.14, Node 26 and a package manager are runtime dependencies
  (`pyproject.toml:15`, `apps/desktop/package.json:15`).
- **Use a native phone app or WeChat.** Termux only (`README.md:59`); WeChat is a community bridge
  (`README.md:235`).
- **Run cron without a gateway.** Headless ticks refuse to spawn one (`cron/AGENTS.md:45-46`).
