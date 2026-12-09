---
name: lark-drive
description: Search, upload, download, share, and comment on Drive files
requires:
  channel: feishu
  bin: lark-cli
---

# Lark Drive

Feishu Drive files, folders, permissions, and comments — plus document export,
import, and download. For document bodies, use `lark-doc`.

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

- `user` works in the human's space; `bot` only sees what the app owns or was
  shared with it, so a bot listing a user's folder returns `ok: true` and nothing.
- Bot uploads belong to the app and get automatic `full_access` only when newly
  uploaded; `--file-token` overwrites leave permissions alone. `--need-notification`
  and department collaborators are user-only.

## Find and identify

```bash
lark-cli drive +search --as user --query "q4 budget" --doc-types docx,sheet --sort edit_time
lark-cli drive +inspect --as user --url https://<tenant>.larksuite.com/wiki/xxxx
```

- `+search` filters: `--doc-types`, `--mine` vs `--created-by-me`, `--folder-tokens`,
  `--space-ids`, `--edited-since` (relative `7d`, date, RFC3339), `--only-title`.
  `--query` is capped at 30 characters.
- `+inspect` returns `type`, `title`, and the canonical token, unwrapping wiki
  URLs; run it when a URL's type is unclear. Neither command auto-paginates —
  follow `--page-token` while `has_more` is true.

## Upload and download

```bash
lark-cli drive +upload --as user --file ./report.pdf --folder-token fld_xxx
lark-cli drive +download --as user --file-token file_xxx --output ./out --overwrite
```

- Uploads over 20 MB switch to multipart automatically; `--name` renames on upload.
- `--folder-token` and `--wiki-token` are exclusive; omit both for the root
  folder. `--file-token` overwrites a file in place.
- `+download` accepts `--file-token`, `--url`, or `--wiki-token`; existing outputs
  need `--overwrite`.

## Export and import

```bash
lark-cli drive +export --as user --url <docx_url> --file-extension pdf --output-dir ./out
lark-cli drive +import --as user --file ./spec.docx --type docx --folder-token fld_xxx
```

- `+export` converts doc/docx/sheet/bitable/slides to `docx|pdf|xlsx|csv|markdown|
  base|pptx`; wiki URLs resolve, and async jobs poll with `+task_result`.
- `+import` turns `.docx`/`.xlsx`/`.md`/`.pptx`/`.base` into a cloud document.

## Organize

```bash
lark-cli drive +create-folder --as user --name "Q4" --folder-token fld_parent
lark-cli drive +move --as user --file-token file_xxx --type file --folder-token fld_xxx
lark-cli drive +update-title --as user --url <doc_url> --title "Q4 plan"
```

`+delete` is `high-risk-write` (exit 10 without `--yes`); `+copy` takes
`--folder-token my_space` for the caller's root. Renames are rate limited
(99991400) — serialize bulk renames instead of running them in parallel.

## Permissions

```bash
lark-cli drive +member-list --as user --token <url> --fields name,type
lark-cli drive +permission-get-setting --as user --token <url> --type docx
lark-cli drive +member-add --as user --token <url> --member-type email --member-id alice@example.com --perm view
```

- `+member-add` and `+member-remove` exit 10 before sending: confirm the target,
  the collaborator, and the role with the human, then re-run with `--yes`.
  `--perm` defaults to `view`; `--dry-run` previews an `edit`/`full_access` grant,
  and `--member-type` must match the id shape (`ou_...` with `email` is rejected).
- `+permission-get-setting` reads public/sharing/comment settings without
  recursing. `981004 forbidden` means no edit right, not a missing scope.

## Comments

```bash
lark-cli drive +list-comments --as user --url <doc_url> --solved-status false
lark-cli drive +add-comment --as user --doc <doc_url> --content @comment.json \
  --block-id <block_id>
```

`+add-comment` without a location is a full-document comment; `--block-id` anchors
it (docx block, `sheetId!cell`, slide id, `tableId!recordId!viewId`). `+add-reply`,
`+list-replies`, `+resolve-comment`, `+delete-reply` finish the thread.

## Failure modes

- Empty listing from a bot: identity, not data — re-run `--as user` once the human
  authorized the scope.
- `981003 not found`: wrong token, or `--type`/`--doc-type` mismatches the resource;
  `+inspect` the URL and retry with the canonical token.
- Partial bulk writes: serialize them; rename and move are rate limited, not
  idempotent.
