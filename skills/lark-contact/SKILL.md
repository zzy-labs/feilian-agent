---
name: lark-contact
description: Resolve names and emails to open_ids and look up profiles
requires:
  channel: feishu
  bin: lark-cli
---

# Lark contact

Turn a human name, email, or id into an `open_id`, and turn an `open_id` back
into a person. Every other Feishu action that takes an `ou_...` starts here.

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

## Identity: contact search is user-only

| Command | Identity | Purpose |
|---|---|---|
| `contact +search-user` | `--as user` only | keyword/email/name search, or batch by `--user-ids` |
| `contact +search-bot` | `--as user` only | find a bot/app by name |
| `contact +get-user` | either | profile by id; omit `--user-id` for self (user only) |
| `contact user_profiles batch_query` | `--as user` only | status and signature for known ids |

`--as bot` on a user-only shortcut exits 2 with `--as bot is not supported, this
command only supports: user`. Do not fall back to another command to dodge it —
switch the workflow to the user identity, or ask the user to re-authorize.

## Name or email to open_id

```bash
lark-cli contact +search-user --as user --query "alice"
lark-cli contact +search-user --as user --query "alice@example.com"
lark-cli contact +search-user --as user --queries "alice,bob,zhang"
lark-cli contact +search-user --as user --user-ids "ou_xxx,me"
```

- `--query` accepts a name or an email; ≤50 characters. `--queries` runs several
  keywords in parallel and returns a flat `users[]` with `matched_query`.
- Each hit carries `open_id` and `p2p_chat_id` — feed `open_id` to
  `im +messages-send --user-id`, `calendar +create --attendee-ids`, or
  `task +create --assignee`.
- There is no auto-pagination. `has_more: true` means the result is incomplete:
  tighten `--query`, add `--user-ids`, or filter — do not invent page tokens.
- Disambiguate same-name hits with `--has-chatted` (people you have messaged),
  `--exclude-external-users`, `--has-enterprise-email`, `--left-organization`, or
  `--page-size` (1–30). If two people still match, ask the user which one.
- `--user-ids me` is the supported way to read your own profile.

## open_id to person

```bash
lark-cli contact +get-user --as bot --user-id ou_xxx
lark-cli contact +get-user --as user --user-id-type open_id --user-id ou_xxx
```

- `--user-id-type` must match the id you pass: `open_id` (default), `union_id`,
  `user_id`. A mismatch fails instead of guessing.
- Omitting `--user-id` returns the caller, which requires user identity; a bot
  must always pass an id.
- Name, department, email, and contact fields come from `+get-user`. Personal
  status and signature need the separate `user_profiles batch_query`:

```bash
lark-cli contact user_profiles batch_query --as user \
  --data '{"user_ids":["ou_xxx"],"query_option":{"include_personal_status":true,"include_description":true}}'
```

## Find a bot

```bash
lark-cli contact +search-bot --as user --query "meeting assistant"
lark-cli contact +search-bot --as user --query "assistant" --chat-ids oc_xxx
```

Returns the bot's `open_id` and app id. `--has-chatted` narrows to bots already
in a conversation with the human. Same `has_more` rule as user search.

## Failure modes

- `has_more: true` with no obvious filter left: report what you found and ask;
  a truncated list presented as complete is a wrong answer.
- An empty `users[]` is not an error: refine the keyword or widen the filters
  before telling the human the person does not exist.
- External (cross-tenant) people are included by default; add
  `--exclude-external-users` when the human means colleagues only.
- 99991672/99991679 on `contact:user:search`: the app has not been granted the
  scope or the user has not authorized it — show `console_url` and stop.
