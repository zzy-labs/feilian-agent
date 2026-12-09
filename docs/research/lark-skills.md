# lark-cli Skills Inventory

Researched 2026-12-09 on `lark-cli` 1.0.100. Skills are embedded in the binary (`lark-cli skills list` = 25) and installed at `~/.agents/skills/lark-*` (28 dirs, symlinked from `~/.claude/skills`): 24 functional + 4 redirect stubs. Embedded and installed copies match.

Legend: U = user identity (`--as user`), B = bot/tenant (`--as bot`).

## Catalogue

| Job | Skill | Purpose | Commands | Auth / scope | R/W |
|---|---|---|---|---|---|
| Msg | lark-im | Messages, chats, cards, media | `im`: +messages-send/reply/search, +chat-* | U/B; `im:message*` | R/W |
| Docs | lark-doc | Docx read/create/edit, media | `docs`: +fetch/+create/+update; `mindnotes` | U; `docx:document:*` | R/W |
| Docs | lark-markdown | Native `.md` create/fetch/patch/diff | `markdown`: +create/+fetch/+patch/+diff | U pref.; `drive:file:*` | R/W |
| Docs | lark-wiki | Spaces, nodes, members | `wiki`: +space-*, +node-*, +member-* | U pref.; `wiki:*` | R/W |
| Docs | lark-slides | Presentations, pages | `slides`: +create/+add-slide/+update-slide | U; `slides:presentation:*` | R/W |
| Docs | lark-whiteboard | Export/edit boards | `whiteboard`: +export/+update | U; `board:whiteboard:*` | R/W |
| Tables | lark-sheets | Cells, formulas, charts, history | `sheets`: +workbook-*, +cells-*, +chart-* | U; `sheets:spreadsheet.*` | R/W |
| Tables | lark-base | Tables, records, views, forms, dashboards | `base`: +base-*, +table-*, +record-*, +field-* | U pref.; `base:*` | R/W |
| Cal | lark-calendar | Agenda, events, rooms, RSVP | `calendar`: +agenda/+create/+freebusy/+room-find | U; `calendar:calendar.*` | R/W |
| Tasks | lark-task | Tasks, lists, reminders | `task`: +create/+update/+complete/+get-my-tasks | U; `task:task*` | R/W |
| Tasks | lark-okr | Cycles, objectives, KRs, progress | `okr`: +cycle-*, +batch-create, +progress-* | U; `okr:*` | R/W |
| Appr | lark-approval | Query, approve/reject, initiate | `approval approvals/instances/tasks` | U only; `approval:*` | R/W |
| People | lark-contact | Name/email ↔ open_id, profiles | `contact`: +search-user/+get-user/+search-bot | U only; `contact:user*` | R |
| People | lark-attendance | Own check-ins | `attendance user_tasks query` | U; `attendance:task:readonly` | R |
| Files | lark-drive | Search, transfer, comments, permissions | `drive`: +search/+upload/+download/+import/+member-* | U/B; `drive:file:*` | R/W |
| Meet | lark-meeting | Meetings, notes, minutes | `vc`, `minutes`, `note`: +search/+detail/+todo | U; `vc:*`, `minutes:*` | R/W |
| Meet | lark-workflow-meeting-summary | Notes → report | `vc +search` → `note +detail` → `docs +create` | U; vc+drive+minutes | R/W |
| Auto | lark-shared | Auth, identity, scopes, output, risk | `auth`, `config`, `whoami`, `doctor` | device flow | R/W creds |
| Auto | lark-event | NDJSON event stream | `event list/schema/consume/status` | U/B; app events | R |
| Auto | lark-apps | Miaoda dev, DB, logs, releases | `apps`: +create/+release-*, +db-*, +log-* | U; apps | R/W |
| Auto | lark-openapi-explorer | Unregistered OpenAPI discovery | `api`, `schema`, `llms.txt` | per endpoint | R (raw writes) |
| Auto | lark-skill-maker | Author new skills | none; writes `SKILL.md` | none | R |
| Auto | lark-workflow-standup-report | Agenda + open tasks | `calendar +agenda`, `task +get-my-tasks` | U; calendar+task | R |
| Auto | stubs (4) | note/minutes/vc/vc-agent → lark-meeting | — | — | — |

## Design answers

### 1. Authentication
Two identities: U uses OAuth 2.0 device flow (user access + refresh token); B uses appId+appSecret (tenant token). Fresh install: `npx @larksuite/cli@latest install`, `config init --new` (browser app creation; `--app-secret-stdin`), then `auth login --recommend` or `--domain`/`--scope`. Agents use split flow: `--no-wait --json` → `verification_url`+`device_code` → user authorizes → `auth login --device-code`. Verify via `auth status --json --verify`, `whoami`, `doctor`. `~/.lark-cli/config.json` holds appId and keychain refs; tokens and DPoP master key sit in the OS keychain (`config keychain-downgrade` for sandboxes). Bot needs no login; `logout` clears local tokens only.

### 2. Scope
Scopes are per method, listed by `schema <svc>.<res>.<method>` under `_meta.scopes`/`access_tokens`. Request with `--domain` (repeatable/comma), `--scope`, `--recommend`, `--exclude`; grants accumulate. Diagnose via `auth status --verify`, `auth scopes` (app-enabled), `auth check --scope` (exit 0/1). Errors supply `subtype=missing_scope`, `missing_scopes[]`, `console_url`, `hint`. Bot scopes are console-only; never `auth login` a bot.

### 3. Output
Default `--format json`; also pretty/table/ndjson/csv; plus `--json`, `--jq`, `--dry-run`, `--page-all/--page-limit/--page-delay`. Success: stdout `{ok,identity,data,meta}`; failure: stderr `{ok:false,error:{type,subtype,code,message,hint,missing_scopes,console_url}}`, non-zero exit. Test `ok == true`, never `code == 0`. `event consume` emits NDJSON, a stderr ready marker, and exits 0–5. Skills depend on envelopes, `error.subtype`, jq, and exit 10.

### 4. Failure modes
- Not configured; `config init` refuses in `OPENCLAW_HOME`/`HERMES_HOME` (use `config bind`).
- Expired user auth (~2 h access, ~7 d refresh) while bot works.
- Identity mismatch: auto often picks bot; bot reads of user resources return empty *success*.
- Missing scope (`99991679`) with `missing_scopes`/`console_url`.
- Token exclusivity: bot-only (edit, urgent) vs user-only (search-user, feed, approval).
- Rate limit (`99991400`/`9499`): back off ≥1 min, serial batches.
- Exit 10 confirmation gate: ask user, then append `--yes`.
- Absolute file paths rejected (`unsafe file path`).
- `_notice` noise; suppress with `LARKSUITE_CLI_NO_UPDATE_NOTIFIER=1 LARKSUITE_CLI_NO_SKILLS_NOTIFIER=1`.

### 5. Minimal viable set
Pick 7: **lark-shared, lark-im, lark-contact, lark-doc, lark-drive, lark-calendar, lark-task**. Shared is the auth/identity/output/risk substrate; im receives, replies, and searches; contact resolves names to open_ids; doc and drive handle handoff artifacts; calendar and task close scheduling and follow-ups. Skip sheets/base/slides/wiki/mail/approval/okr/apps until a job demands them — each adds scopes, context cost, and mutating risk.

## Sources
- `~/.agents/skills/lark-*/SKILL.md`; `lark-shared/references/lark-shared-{identity-and-permissions,output-contract,config-init,high-risk-approval,update-notice}.md`
- `lark-im/SKILL.md`, `lark-event/SKILL.md`, `lark-drive/SKILL.md`, `lark-drive/references/lark-drive-export.md`
- `@larksuite/cli/README.md`; `~/.lark-cli/config.json`; `lark-cli --help`, `skills list|read`, `auth status|login|scopes|check`, `config init|show|keychain-downgrade`, `doctor`, `whoami`, `schema`.

## Corrections after verifying against the binary

Written while the bundled skills were checked command-by-command against `lark-cli 1.0.100`.
The sections above are the reading; these are the measured facts that differ.

| Claim above | What the binary does |
|---|---|
| "Absolute file paths rejected (`unsafe file path`)" | An **allowlist**, not a rejection: uploads must resolve inside the current directory, `/tmp`, or `~/files`. Relative paths work. `/tmp/x` succeeds, `../etc/passwd` fails with a denylist message. lark-cli's own shared skill ("only relative paths") is stale too. |
| `task +create --due date:YYYY-MM-DD` | Advertised by `--help` and then rejected: `failed to parse due time`. Working forms are bare `YYYY-MM-DD`, ISO 8601 with offset, a Unix timestamp, or `+2d`. |
| `--as auto` "often picks bot" | `--help` lists only `user|bot`, but `auto` is accepted and resolves to `bot` — confirmed with `--dry-run`, which reports `"identity": "bot"`, and `auth status` shows `"defaultAs": "auto"`. |
| Exit codes "non-zero" | Discrete: `0` success, `1` API/runtime (`subtype: rate_limit`, `retryable: true`), `2` validation, `3` authorization, `10` confirmation required. |
| `mindnotes` inside `lark-doc` | Separate top-level domain with `nodes create|list`. |
