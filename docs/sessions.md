# Sessions and the sidebar

The session list is the product's home screen: it is where someone finds yesterday's work.
This document defines what a session row can be, which operations exist, and the rules that
keep them from contradicting each other.

## What the reference implementation does

Measured against `openai/claude-code` (local CLI, not the cloud bridge):

| Capability | There | Notes |
|---|---|---|
| Rename | yes | `/rename`, Ctrl+R in the picker; one appended `custom-title` line |
| Generated title | yes | `ai-title`, a separate field so it can never clobber a rename |
| Branch / fork | yes | `/branch` copies the transcript into a new session |
| Tags | internal only | `/tag` is gated on an internal user type |
| Project grouping | **derived** | `projects/<sanitized-cwd>/`, plus git worktrees; nothing stored |
| Pin / star / order | **no** | sort is mtime with a created-at tiebreak |
| Archive (local) | **no** | remote archive is session teardown, not a flag |
| Lock / read-only | **no** | — |
| User folders / move-to-project | **no** | — |
| Per-row delete | **no** | only age-based retention |

So the features asked for here are *beyond* the reference. The parts worth copying are the
rules, not the feature set:

1. **Metadata is append-only.** A rename appends a record; readers take the last one. No
   transcript rewrite, and two writers cannot corrupt each other.
2. **Human intent and machine guesses live in different fields** (`custom-title` vs
   `ai-title`). A generated value may never overwrite a human one.
3. **Grouping is derived, not stored, unless a human moves something.** The reference derives
   the project from the working directory.
4. **List reads stay bounded.** Stat, then read the head and tail of a row, enrich only what
   is visible. A sidebar must never read every transcript.

## Our model

We already store sessions in SQLite, which gives us something the reference's file-per-session
layout cannot: transactional metadata and a cheap list query. The design keeps the reference's
*separation* rules and drops its append-only file mechanics, because a column plus a row-level
update is the same guarantee with less machinery.

### Fields on `sessions`

| Column | Meaning |
|---|---|
| `title` + `title_source` | `default` / `auto` / `user`; automatic titling only touches `default` |
| `pinned_at` | non-null sorts first; clearing it unpins |
| `archived_at` | non-null hides the session from the default list, keeps every byte |
| `locked` | refuses rename, archive, delete and automatic retitle until unlocked |
| `project_id` | nullable; null means "derive from `cwd`" (the reference's behaviour) |

Derived grouping keeps project membership out of the way until a human says otherwise, which
is exactly the reference's rule.

### Operations

| Operation | Rules |
|---|---|
| `session_rename` | Refused while locked. Sets `title_source = 'user'`. |
| `session_pin` / `session_unpin` | Idempotent. Ordered by `pinned_at` descending. |
| `session_archive` / `session_unarchive` | Refused while locked. Archived sessions are excluded from `/api` lists unless asked for. |
| `session_lock` / `session_unlock` | A locked session: no rename, no archive, no delete, no automatic title. The agent may not unlock. |
| `session_move` | Sets `project_id`; null returns it to the derived project. |
| `session_delete` | Refused while locked. |

Every mutating call returns the updated `SessionInfo` and publishes a `SessionUpdated` event,
so a second client sees the change without refetching.

### Ordering

`pinned first (by pinned_at desc)`, then `updated_at desc`. Archived rows are excluded unless
the request asks for them. This is one `ORDER BY`, not a client-side sort: a list that sorts
differently in two clients is a bug report waiting to happen.

### Events

One event, `SessionUpdated { session: SessionInfo }`, replaces a per-operation event. Clients
already re-fetch the list on `session_renamed`; carrying the whole row means they can patch the
row in place and keep scroll position.

## Phasing

| Phase | Contents | Why this order |
|---|---|---|
| **P1** | `pinned_at`, `archived_at`, RPCs, ordered list, sidebar sections and row menu | The two actions people use daily, no new concepts |
| **P2** | `locked` with its refusal rules and a visible indicator | Protection only matters once rename/archive/delete exist |
| **P3** | `projects` table, `project_id`, move-to-project, project filter | Needs a picker UI and an empty-state design; the only phase with a new entity |

`SessionUpdated` ships in P1 so P2 and P3 add operations without touching the event shape.

## What we deliberately do not do

- **No manual drag ordering.** Pin is a boolean plus a timestamp; a full manual order is a
  different feature with its own persistence and conflict rules.
- **No folders inside folders.** One level of projects; the reference has none at all.
- **No soft-delete with undo.** Archive is the reversible action; delete stays final and
  confirmed.
- **No per-session model or prompt.** That is global configuration; per-session overrides would
  break the prompt-cache invariant for no clear gain.
