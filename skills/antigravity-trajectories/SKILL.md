---
name: antigravity-trajectories
description: Read the local conversation/agent trajectories produced by Antigravity (Google's agentic IDE) when another agent's session needs to be inspected — what it did, where it stopped, and what it left unfinished. Use when a task says "read the Antigravity conversation", "what did that agent do", or when resuming work that an Antigravity session started.
---

# Reading Antigravity trajectories

Antigravity keeps its agent transcripts **on disk** under the user's home directory. This skill
documents where they are, how they are stored, and how to turn them back into readable steps.

## Where the data lives

```
~/.gemini/antigravity/
  conversations/<cascade-id>.db     ← one SQLite file per conversation (~1 GB total)
  conversation_summaries.db         ← titles / index across conversations
  antigravity_state.pbtxt           ← app state (protobuf text format)
  sidecar_data/swarm/swarm_board/   ← per-subagent event JSON (readable directly)
  brain/<cascade-id>/scratch/       ← files the agent wrote or edited
```

Deceptive neighbours that hold **no** conversation data:

- `~/Library/Application Support/Antigravity/` — Electron cache, window state, `app_storage.json`
  with empty `"tabs":[]` entries. This is where a search for "Antigravity" leads first, and it is
  the wrong place.
- `~/Library/Caches/com.google.antigravity`, `~/Library/Logs/Antigravity` — caches and logs.

Pick the conversation by modification time: `ls -lt ~/.gemini/antigravity/conversations/*.db`.

## Schema

Every conversation database has the same tables:

| Table | Contents |
|---|---|
| `steps` | the transcript: `idx`, `step_type`, `status`, `step_payload` (protobuf blob) |
| `trajectory_meta` | `trajectory_id`, `cascade_id`, `trajectory_type`, `source` |
| `gen_metadata`, `executor_metadata`, `parent_references`, `trajectory_metadata_blob`, `battle_mode_infos` | supporting metadata |

`step_payload` is an unlabelled protobuf message: no `.proto` ships with the app, so the fields
cannot be decoded by name. What works is walking the wire format and pulling the length-delimited
strings out, which recovers the text of each step: user prompts, tool calls (with JSON arguments),
file edits, and the agent's own summaries.

Observed `step_type` values: `132` (tool / command execution) and `15` (message text) dominate;
`17`, `101`, `14`, `23` appear rarely. Status `3` means done.

## Extracting a conversation

`scripts/dump.py` does the decoding. Run it read-only so a live app cannot be corrupted:

```bash
python3 scripts/dump.py ~/.gemini/antigravity/conversations/<id>.db --tail 40
python3 scripts/dump.py <db> --grep "just ci"          # find a command or phrase
python3 scripts/dump.py <db> --json > /tmp/conv.json   # machine-readable
```

Options: `--tail N` (last N steps), `--grep PATTERN` (substring, case-insensitive), `--json`.

## Reading the result

- Tool steps carry JSON in their payload (`{"CommandLine": "…"}`, `{"Path": "…", "Replacement": …}`),
  which is usually the fastest way to see what the agent changed.
- The agent's own todo list appears as a JSON step with `"steps":[{"status":"done","title":…}]` — the
  best single indicator of progress when resuming work.
- The last steps before the session ends show where it stopped: a failing command, a running build,
  or an unfinished edit.

## Rules

1. **Open read-only.** Use `sqlite3.connect('file:…?mode=ro', uri=True)`; the app may be running.
2. **Never trust the transcript over the working tree.** An agent writes a plan, then the plan
   changes. Confirm against `git status` / `git diff` before continuing its work.
3. **Do not copy secrets out.** Payloads can contain API keys from command lines or env dumps. Quote
   the shape of a command, not its credentials.
4. The conversation is the *other* agent's context, not ours: summarise it, do not replay it.
