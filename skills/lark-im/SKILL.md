---
name: lark-im
description: Send, reply to, search, and manage Feishu chats and cards
requires:
  channel: feishu
  bin: lark-cli
---

# Lark IM

Messages, chats, media, and interactive cards. Pair with `lark-shared` for auth
and the output contract.

## Rules that decide success

1. **Name the identity.** `--as user` or `--as bot` on every call. Omitting it
   uses the profile default and `--as auto` resolves to the bot (a dry run still
   reports `"identity": "bot"`). A bot reading user chats returns `ok: true` and
   `null` — wrong identity looks like an empty result, not an error.
2. **Success is `ok == true`**, not `code == 0`: the success envelope has no
   top-level `code`. Failures go to stderr with `error.subtype`,
   `missing_scopes`, `console_url`.
3. **Exit 10 is the high-risk gate, not a failure.** Ask the user, then re-run the
   same command with `--yes`.
4. **Missing scopes are reported, not worked around** — show `missing_scopes` and
   `console_url`, then stop.
5. **Local paths must stay inside cwd, `/tmp`, or `~/files`**; anything else fails
   with exit 2 and `unsafe file path`.
6. **Rate limits back off** (`99991400`, `9499`, HTTP 429): wait a minute,
   serialize bulk sends.
7. **Save round trips** with `--page-all`, `--jq`, and `--dry-run`.

## Which identity

- `bot` sends as the app: the bot must be in the chat, and the send appears as an
  app message. `+messages-edit` accepts the bot identity only.
- `user` sends as the human, DM included. User-only surfaces: `+chat-list
  --types group,p2p`, `--exclude-muted`, and `+chat-messages-list --user-id`.
- Reading a user's chat history, search results, or member lists needs `user`;
  the bot only sees chats it belongs to.

## Find a chat

```bash
lark-cli im +chat-search --as user --query "project x" --page-all
lark-cli im +chat-list --as user --types group,p2p --sort active_time --page-all
lark-cli im +chat-members-list --as bot --chat-id oc_xxx --member-types user
lark-cli contact +search-user --as user --query "alice@example.com"   # returns p2p_chat_id
```

`+chat-search` matches member names before group names; `--member-ids` narrows by
participants. `+chat-list` defaults to groups only.

## Send and reply

```bash
lark-cli im +messages-send --as bot --chat-id oc_xxx --text "build finished"
lark-cli im +messages-send --as user --user-id ou_xxx --markdown "**done**"
lark-cli im +messages-reply --as bot --message-id om_xxx --text "on it" --reply-in-thread
```

- `--chat-id` and `--user-id` are mutually exclusive; one is required.
- `--text` is plain text, `--markdown` wraps a post, `--content` takes the raw
  JSON string with `--msg-type` (`text|post|image|file|audio|media|interactive|share_chat|share_user`).
- Add `--idempotency-key` (≤50 chars) whenever a retry could duplicate the send.
- Media: `--image`, `--file`, `--video` (needs `--video-cover`), `--audio` (Opus
  only); `--attachment` only decorates a `post` message.
- `--dry-run` shows the resolved receive_id and body before you commit.

## Read and search

```bash
lark-cli im +chat-messages-list --as user --chat-id oc_xxx \
  --start 2026-12-01T00:00:00+08:00 --order asc --page-all
lark-cli im +messages-search --as user --query "release" --chat-id oc_xxx --page-all
lark-cli im +messages-mget --as bot --message-ids om_a,om_b      # up to 50
lark-cli im +messages-resources-download --as user --message-id om_xxx \
  --file-key file_xxx --type file --output ./downloads
```

- `+messages-search` filters by chat, sender, `--start`/`--end`, `--is-at-me`,
  attachment type. `+message-read-users` answers "who has read this".
- `+chat-messages-list --download-resources` pulls attachments into
  `./lark-im-resources/` in one step.

## Create chats

```bash
lark-cli im +chat-create --as user --name "Incident 42" \
  --users ou_a,ou_b --type private --chat-mode group
```

`--chat-mode topic` creates a topic chat; `--type public` requires `--name`;
`--set-bot-manager` is bot-only.

## Interactive cards

- Send or reply with a card by passing card JSON: `--msg-type interactive
  --content @card.json`. `--markdown` is not a card.
- Update a card you sent within 14 days and 30 KB:
  `lark-cli im messages patch --as bot --message-id om_xxx --data @patch.json`.
- Button callbacks arrive as `card.action.trigger`:
  `lark-cli event consume card.action.trigger` (bot identity, console callback
  subscription required). The callback token is valid 30 minutes for at most two
  updates; answer with `lark-cli api POST /open-apis/interactive/v1/card/update`.

## Failure modes

- `230001 invalid receive_id`: wrong `oc_`/`ou_`, or the bot is not in the chat —
  `--dry-run` does not check membership, so this appears only on the real send.
- Empty search or empty history: check identity first, then the `search:message`
  / `im:message:readonly` scopes.
- `--as bot` says the command only supports user: switch the whole workflow to
  the user identity rather than dropping history.
- Bursts of sends return `subtype: "rate_limit"`: serialize and wait a minute.
