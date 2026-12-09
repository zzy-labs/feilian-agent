---
name: lark-calendar
description: Agenda, events, free/busy, RSVP, and meeting rooms
requires:
  channel: feishu
  bin: lark-cli
---

# Lark calendar

Agendas, event CRUD, availability, attendees, and room booking. All times are
ISO 8601 with an explicit offset, e.g. `2026-12-10T14:00:00+08:00`.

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

## Identity and calendars

- `user` reads the human's calendars; `bot` has its own app calendar and cannot
  see the human's schedule. A bot `+agenda` returns its own (usually empty) week —
  an empty agenda is the identity trap, not a free day.
- `--calendar-id` defaults to the caller's primary calendar; pass a shared
  calendar's id for anything else. In `+freebusy`, a bot must pass at least one
  `--user-id`; a user defaults to themselves.

## Read

```bash
lark-cli calendar +agenda --as user
lark-cli calendar +agenda --as user --start 2026-12-10 --end 2026-12-11
lark-cli calendar +search-event --as user --query "design review" --start 2026-12-01 --end 2026-12-31
```

`+agenda` defaults to today on the primary calendar; `--start` alone extends to
that day's end. `+search-event` filters by keyword, window, and attendees
(same-type ids are OR, not AND). `+get --event-id` returns one event and
`+list-attendees --type user|resource|chat|third_party` the guest list.

## Create

```bash
lark-cli calendar +create --as user --summary "Design review" \
  --start 2026-12-10T14:00:00+08:00 --end 2026-12-10T15:00:00+08:00 \
  --attendee-ids "ou_aaa,ou_bbb,oc_xxx" --description "Agenda: <doc_url>"
```

- `--attendee-ids` accepts user `ou_...`, chat `oc_...`, and room `omm_...` ids.
- `--description` is Markdown; local images must be cwd-relative and inside the
  cwd (absolute or out-of-tree image paths are rejected).
- `--rrule` takes RFC 5545, e.g. `FREQ=WEEKLY;BYDAY=MO;COUNT=4`.
  `--meeting-owner-id` only applies to a bot on the app calendar.

## Update or delete

```bash
lark-cli calendar +update --as user --event-id <event_id> \
  --add-attendee-ids ou_ccc --remove-attendee-ids ou_aaa
lark-cli calendar +delete --as user --event-id <event_id> --apply-to all
```

- `--start` and `--end` must change together; `--notify` defaults to true.
- On a recurring event `+update` and `+delete` require `--apply-to`
  `single|all|this-and-following`. Without it the call fails — guessing risks
  rewriting the whole series, so ask which occurrence is meant.
- `+delete` is `high-risk-write`: it exits 10 until you confirm with the human
  which occurrences disappear, then re-run with `--yes`.

## Availability and scheduling

```bash
lark-cli calendar +freebusy --as user --user-id ou_aaa --user-id ou_bbb \
  --start 2026-12-10T09:00:00+08:00 --end 2026-12-10T18:00:00+08:00 \
  --type common_free --min-duration 30m
lark-cli calendar +suggestion --as user --attendee-ids "ou_aaa,ou_bbb" \
  --duration-minutes 45 --start 2026-12-10T09:00:00+08:00 --end 2026-12-12T18:00:00+08:00
```

- `--type busy` (default) merges busy intervals, `raw_busy` keeps per-event RSVP
  detail, `free` lists per-user gaps, `common_free` intersects everyone and honours
  `--min-duration`.
- `+suggestion` returns candidate blocks; `--exclude` drops windows and
  `--timezone` pins the zone. Confirm a slot with the human before creating it.

## Meeting rooms

```bash
lark-cli calendar +room-find --as user --slot "2026-12-10T14:00:00+08:00~2026-12-10T15:00:00+08:00" \
  --city "Shanghai" --min-capacity 6 --floor F3
```

`+room-find` only searches: `--slot` is repeatable (`start~end`), and `--building`,
`--floor`, `--room-name`, `--min-capacity`, `--max-capacity` narrow the list.
Booking means adding the room id as an `omm_...` attendee on `+create`/`+update`.
Confirm the room with the human first; a room invite is a real reservation.

## RSVP and organizer

`+rsvp --event-id <event_id> --rsvp-status accept|decline|tentative` answers an
invitation; `+join-event --share-token <t>` joins from a share link or card.
`+transfer` moves the organizer role and cannot be undone from your side.

## Failure modes

- Empty agenda with a bot: wrong identity; re-run `--as user` once the human has
  authorized calendar access.
- Missing `--apply-to` on a recurring event: state the occurrence you mean and ask.
- A room that cannot be found: widen city/building/floor or drop capacity filters.
- A wrong time zone is silent: send an offset and echo the resolved time back.
