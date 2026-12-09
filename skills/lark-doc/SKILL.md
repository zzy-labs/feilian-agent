---
name: lark-doc
description: Read, create, and edit Feishu documents and insert media
requires:
  channel: feishu
  bin: lark-cli
---

# Lark docs

Feishu Docx: read, create, edit block by block, and attach images or files.
Accepts docx URLs, wiki URLs, and bare tokens.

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

- `user` sees and edits the human's documents; `bot` only touches what the app
  created or was granted. A bot `+fetch` of a user's doc returns an empty document
  with `ok: true` — check identity before blaming the content.
- Documents created `--as bot` belong to the app; `--as user`, to the human.

## Read

```bash
lark-cli docs +fetch --as user --doc <URL_OR_TOKEN>
lark-cli docs +fetch --as user --doc <URL> --scope keyword --keyword "budget|forecast"
lark-cli docs +fetch --as user --doc <URL> --detail with-ids --scope section \
  --start-block-id blk_xxx
```

- `--scope full|outline|section|range|keyword` keeps large documents cheap;
  `--max-depth` caps outline/subtree depth (`-1` unlimited).
- `--doc-format xml` (default) keeps DocxXML structure and is what you edit; `markdown`
  returns plain text plus a comments sidecar; `im-markdown` downgrades residual XML for chat.
- `--detail with-ids` is required before any `block_*` edit — it returns the
  block ids an edit targets; `full` adds styles and edit metadata.
- Wiki URLs are unwrapped automatically; if one is ambiguous, resolve it first
  with `lark-cli drive +inspect --url <URL>`. `--revision-id` reads older revisions.

## Create

```bash
lark-cli docs +create --as user --title "Release notes" \
  --doc-format markdown --content @notes.md --parent-token <folder_or_wiki_node>
lark-cli docs +create --as user --title "Plan" --content -   # XML on stdin
```

- `--doc-format` must match `--content`: `xml` (default, richer blocks) or
  `markdown`. Do not feed Markdown with the default XML mode.
- `--title` is prepended to the content, so it wins over a title inside the body.
- `--parent-token` places the document in a folder or wiki node;
  `--parent-position my_library` puts it in My Space (mutually exclusive).
- Prefer `@file` or `-` for long or quoted content; shell-escaped XML breaks.

## Edit

```bash
lark-cli docs +update --as user --doc <URL> --command str_replace \
  --pattern "old text" --content "new text"
lark-cli docs +update --as user --doc <URL> --command append \
  --doc-format markdown --content "## Update"
```

`--command` values: `str_replace`, `block_insert_after`, `block_replace`,
`block_delete`, `block_copy_insert_after`, `block_move_after`, `append`,
`overwrite`.

- `str_replace` matches inline text only (`--pattern`); an empty `--content`
  deletes the match. Multi-line or structural changes need `block_replace`.
- `block_insert_after` / `block_copy_insert_after` / `block_move_after` need
  `--block-id` plus `--src-block-ids` for copies and moves.
- `block_replace` / `block_delete` take `--block-id`, or a `--start-block-id` /
  `--end-block-id` sibling range (`-1` = document end).
- Refetch with `--detail with-ids` after any structural change; earlier block ids
  are stale. `overwrite` discards unrelated content — use it only on request.

## Media

```bash
lark-cli docs +media-insert --as user --doc <URL> --file ./chart.png --type image --caption "Q4"
lark-cli docs +media-insert --as user --doc <URL> --file ./report.pdf --type file --file-view preview
lark-cli docs +media-download --as user --token <file_token> --output ./media
```

`+media-insert` appends at the document end and rolls back on failure;
`--width`/`--height` are image-only. `+media-download --type whiteboard` pulls a
board thumbnail; `+media-preview` renders inline previews.

## Find documents

```bash
lark-cli docs +search --as user --query "release notes" --page-size 20
lark-cli drive +search --as user --query "release" --doc-types docx --sort edit_time
```

`docs +search` is user-only and searches titles and bodies; `drive +search`
filters by type, owner, and time window. Neither auto-paginates.

## Failure modes

- Document reads as empty: wrong identity, or the bot was never shared the doc.
  There is no error to catch; fix the identity or ask for a share.
- `block_replace`/`block_delete` rejected: ids came from a stale fetch — refetch
  with `--detail with-ids`.
- `--doc-format` mismatch shows up as literal tags; fix the flag, then overwrite
  the bad block. Edit permission is a per-document grant, not a scope — scope
  failures are `99991672`/`99991679` and carry a `console_url`.
