---
name: lark-task
description: Create, update, complete Feishu tasks, lists, and reminders
requires:
  channel: feishu
  bin: lark-cli
---

# Lark task

To-dos, task lists, reminders, and completion. Task ids are GUIDs; most commands
also accept a task applink URL in place of the id.

## Ground rules

- `--as user` or `--as bot`, never omitted and never `auto` (it resolves to the
  bot; a bot read of user data returns `ok: true` with `null`).
- Success is `ok == true`, not `code == 0`; failures are on stderr with
  `error.subtype`, `missing_scopes`, `console_url`.
- Exit 10 is the high-risk gate: ask the user, then re-run with `--yes`.
- Missing scopes are reported, not worked around: show `missing_scopes` and
  `console_url`, then stop.
- Local paths stay under cwd, `/tmp`, or `~/files`, else exit 2 `unsafe file path`.
- Rate limits (`99991400`, `9499`, HTTP 429) back off a minute and serialize.
- Use `--page-all`, `--jq`, and `--dry-run` where they save a round trip.

## Identity

- Tasks created `--as user` belong to the human; `--as bot` tasks belong to the
  app. Only `user` sees "my tasks" surfaces.
- `+get-my-tasks`, `+search`, `+get-related-tasks`, and `+tasklist-search` are
  user-only. `--as bot` exits 2 with `only supports: user` — switch the workflow
  rather than dropping the query.

## Create a task

```bash
lark-cli task +create --as user --summary "Draft Q1 plan" \
  --due 2026-12-15 --assignee ou_xxx --follower ou_yyy
lark-cli task +create --as user --summary "Ship fix" --due +2d \
  --tasklist-id <tasklist_guid> --description "Repro in the issue"
```

- `--due` takes `YYYY-MM-DD`, a relative offset (`+2d`), ISO 8601, or an ms
  timestamp. The `date:` prefix that `--help` advertises is rejected — use the bare
  date, and echo the resolved instant before setting deadlines for others.
- `--assignee` and `--follower` take `ou_...` for people or `cli_...` for apps.
- `--tasklist-id` accepts a tasklist GUID or applink; omit it for the default list.
- `--idempotency-key` prevents duplicate creation when a call is retried.

## Read tasks

```bash
lark-cli task +get-my-tasks --as user --complete=false --due-end +7d --page-all
lark-cli task +search --as user --query "Q1" --assignee ou_xxx --completed=false
lark-cli task +get-related-tasks --as user --followed-by-me --page-all
```

- `+get-my-tasks` filters by `--complete` (omit for both), `--due-start`/
  `--due-end`/`--created_at`, and `--query`; `--page-all` up to 40 pages.
- `+search` filters by assignee, creator, follower, completion, and due range, and
  `+get-related-tasks --created-by-me|--followed-by-me` covers tasks where the
  human is a participant but not the assignee.

## Update, complete, reopen

```bash
lark-cli task +update --as user --task-id <guid> --summary "Draft Q1 OKRs" --due 2026-12-18
lark-cli task +complete --as user --task-id <guid>
lark-cli task +reopen --as user --task-id <guid>
```

- `+update` changes title, description, and due date; use `--data` for fields the
  flags do not cover. It does not complete tasks — that is `+complete`.
- `+complete` changes shared state: pick the right task when several share a
  title, and echo back what you completed.
- `+assign --add`/`--remove` manages assignees; `+followers` manages watchers;
  `+comment --content "..."` records progress.

## Reminders

```bash
lark-cli task +reminder --as user --task-id <guid> --set 1h
lark-cli task +reminder --as user --task-id <guid> --remove
```

`--set` schedules a reminder relative to the due date (`15m`, `1h`, `1d`);
`--remove` clears all of them. A reminder without a due date is meaningless, so
set the due first.

## Task lists

```bash
lark-cli task +tasklist-create --as user --name "Q1 launch" --member ou_xxx
lark-cli task +tasklist-search --as user --query "Q1" --page-all
```

`+tasklist-create` seeds tasks with `--data`; `task tasklists list` enumerates
lists. `+tasklist-task-add --tasklist-id <guid> --task-id <guid>` moves tasks —
confirm before moving tasks that belong to someone else.

## Attachments

```bash
lark-cli task +upload-attachment --as user --resource-id <guid> --file ./design.pdf
```

`--resource-type` defaults to `task` (`task_delivery` for task agents); files are
capped at 50 MB.

## Failure modes

- Empty `+get-my-tasks` as a bot: user-only command, wrong identity. Re-run as the
  human; do not report "no tasks" from that output.
- Deadline looks off by a time zone: bare dates resolve in the account zone —
  echo the resolved instant back before committing.
- Not-found on a task id: GUID and applink forms are not interchangeable — pass
  the id returned by create/search, not one edited by hand.
- Bulk updates trip `99991400`: serialize them and wait a minute between batches.
