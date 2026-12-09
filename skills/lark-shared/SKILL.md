---
name: lark-shared
description: Auth, identity, scopes, and output contract for lark-cli
requires:
  channel: feishu
  bin: lark-cli
---

# lark-cli shared rules

Every `lark-cli` call goes through these rules; the per-domain skills assume it.

## Identity: name it explicitly on every call

| `--as` | Who acts | Can reach |
|---|---|---|
| `user` | the authorizing human (OAuth device flow) | their calendar, Drive, docs, tasks, DMs |
| `bot` | the app itself (tenant token) | only resources the app owns |

- Pass `--as user` or `--as bot` every time. Omitting it falls back to the profile
  default, and `--as auto` is accepted by the parser and resolved to the bot — a
  dry run reports `"identity": "bot"`. Both paths are silent.
- The trap this avoids: a bot reading user resources returns `{"ok": true}` with
  `null` or empty `data`. Wrong identity looks like missing data, not an error.
- `lark-cli whoami` shows the effective `identity` and `identitySource`;
  `auth status --json --verify` shows both identities, `tokenStatus`, `verified`.
- `user`-only reads: `contact +search-user`, `contact +search-bot`,
  `task +get-my-tasks`, `task +search`, `docs +search`, personal `calendar +agenda`.
  `bot`-only: `im +messages-edit`, event callbacks, app-owned resources.

## Setup, login, diagnosis

```bash
lark-cli config init --new                 # create/attach an app; blocks on a browser step
lark-cli config init --app-id cli_xxx --app-secret-stdin --brand feishu|lark
lark-cli auth login --domain docs,im --no-wait --json
lark-cli auth login --device-code <code>   # after the human approves
lark-cli auth qrcode <url> -o qr.png       # render a QR beside any verification URL
lark-cli auth status --json --verify
lark-cli auth scopes                       # scopes enabled for the app
lark-cli doctor [--offline]
```

- `config init --new` blocks until the human finishes in the browser: run it in
  the background and surface the verification URL. Inside an agent workspace
  (`OPENCLAW_HOME` / `HERMES_HOME`) it refuses — use
  `config bind --identity bot-only|user-default`, after the human confirms.
- A plain `auth login` requests every known domain. Narrow with repeatable
  `--domain`, explicit `--scope`, or `--exclude`; grants accumulate. When you
  cannot block, `--no-wait --json` returns a verification URL and device code;
  send the URL, end the turn, finish with `--device-code` after the human confirms.
- User tokens expire (roughly 2 h access, 7 d refresh). When the user identity is
  `missing` the bot still works; user calls fail or return empty — the API is not
  broken. `auth logout` clears local tokens only. `config strict-mode` and
  `config default-as` are policy switches: leave them alone unless asked.

## Scopes: report, do not route around

- Inspect first with `lark-cli schema <service>.<resource>.<method>`; it lists
  parameters, types, and required scopes. `auth check --scope "<scope>"` exits 0/1.
- The error envelope carries `error.missing_scopes[]`, `error.console_url`, and
  `error.hint`. Show the scopes and the console URL to the human, then stop.
- `99991672` = the app never applied for the scope (developer console);
  `99991679` = the user never granted it (device flow). Bot scopes are
  console-only: never run `auth login` for a bot. Never retry under the other
  identity to "make it work" — that changes who acts, and the user decides that.

## Output contract

Success on stdout, exit 0:
`{"ok": true, "identity": "user", "data": {...}, "meta": {...}}`.
Failure on stderr, non-zero exit: `{"ok": false, "identity": "bot", "error":
{"type", "subtype", "code", "message", "hint", "missing_scopes", "console_url"}}`.

- **Success is `ok == true`.** There is no top-level `code` on success; the
  OpenAPI numeric code only exists inside `error`. Testing `code == 0` marks every
  successful call a failure.
- `--format json` (default) also takes `pretty`, `table`, `ndjson`, `csv`.
  `--jq <expr>` / `-q` filters before printing — use it instead of piping to jq.
  `--dry-run` prints the request and never trips the risk gate: show a mutation
  to the user this way before running it.
- `--page-all` with `--page-limit` / `--page-delay` follows pagination where
  offered and reports `meta.pagination`. Commands without it (`drive +search`,
  `docs +search`, `contact +search-user`) page by hand.
- A `_notice` key may ride along on success (update or skill drift). Ignore it, or
  silence it with `LARKSUITE_CLI_NO_UPDATE_NOTIFIER=1 LARKSUITE_CLI_NO_SKILLS_NOTIFIER=1`.

## Exit codes (observed)

`0` success (still check `ok`), `1` API or runtime error (read `error.code`),
`2` validation / `invalid_argument` (fix flags, paths, or `--as`), `3`
authorization (`missing_scope` — report scopes and console URL), `10` high-risk
confirmation required (**not a failure** — see below).

## High-risk writes: exit 10 means ask

`drive +delete`, `drive +member-add`, `drive +member-remove`, and
`calendar +delete` are `high-risk-write`. Without `--yes` they exit 10 and print
`error.type: "confirmation"`, `error.subtype: "confirmation_required"`,
`error.hint: "add --yes to confirm"`, plus `risk` and `action`.

Show the human `error.action`, the target, and the parameters; wait for explicit
agreement; then re-run the same command with `--yes` appended. Never add `--yes`
pre-emptively, never treat exit 10 as a network or auth error, and never bypass
the gate because a turn is unattended.

## File paths

`--file`, `--output`, `--output-dir`, and `@file` must resolve inside the cwd,
`/tmp`, or `~/files`; absolute paths count only inside those roots, while `..`
escapes and system directories such as `/etc` fail with exit 2 and `unsafe file
path`. Write artifacts there, and use `-`/stdin for large content.

## Rate limits

`99991400`, `9499`, and HTTP 429 arrive as `error.subtype: "rate_limit"` with
`retryable: true`. Wait at least a minute, serialize batches (bulk renames, sends,
member grants), and back off exponentially instead of retrying in a tight loop.
Slow pagination with `--page-delay` rather than hammering pages.
