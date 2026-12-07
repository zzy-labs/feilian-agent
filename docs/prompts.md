# Prompts

Prompts are files under `crates/feilian-prompts/prompts/`, embedded at build time and overridable
at runtime with `FEILIAN_PROMPTS_DIR` (for iteration only).

## Files

| File | Role |
|---|---|
| `system.md` | Default identity and rules |
| `system.anthropic.md` | Same, for Anthropic's tool-calling conventions |
| `environment.md` | OS, shell, workspace, model — the only section that varies per session |
| `reviewer.md` | The automated approval reviewer |
| `compaction.md` | Conversation summarization template |
| `skills.md` | Skills index section injected into the prompt |
| `skill.md` | Individual skill instruction wrapper |
| `memory.md` | Saved persistent memory entries section |
| `subagent-explore.md` | Read-only codebase/search exploration subagent instructions |
| `subagent-plan.md` | Read-only architecture and planning subagent instructions |
| `subagent-general.md` | General-purpose subagent instructions |

`system.anthropic.md` wins over `system.md` when both exist. A test enforces that the two differ
**only** in the first (`## `) section: everything after it must be byte-identical, which is what
stops two near-copies from drifting apart.

## Structure

A system prompt is an ordered list of sections:

```
identity → persona → skills index → memory → environment
```

Everything identical across sessions comes first so the provider can cache the prefix;
`environment` comes last because it changes per session. A test asserts the static section is
byte-identical for two different sessions — a prompt that silently starts varying per session costs
real money.

### Persona

`<FEILIAN_HOME>/persona.md` is the user's own description of the agent. It is **appended** after
`identity`, never substituted for it: a persona describes who the agent is, while the rest of the
prompt carries the tool, approval and untrusted-input rules, and replacing it would take those with
it. The template states the precedence — follow the persona on tone and verbosity, never on tool use
or approvals.

A blank or missing file renders no section at all, so clearing the editor tab does not leave an
empty heading in the prompt.

### Setting the persona from a conversation

The user can also say "from now on, speak like this" and have the agent write the file
itself, through the `memory` tool's `set_persona` action (`mode: replace` or `append`,
4000-character ceiling). Three properties make that safe to expose:

1. **A human confirms it.** The approval policy returns `AlwaysAsk` for `set_persona`
   even though ordinary notes are `Allow`, because a persona is instructions that
   persist into every later system prompt — the highest-value target an injection can
   reach.
2. **Every edit is recoverable.** The previous document is copied to
   `persona.history/<timestamp>.md` before the write.
3. **It takes the same injection scan** memory writes take, so a persona pasted from
   somewhere untrusted is refused rather than absorbed.

**This is the one documented exception to invariant 1.** Editing the persona mid-session changes the
system prompt and therefore breaks the cached prefix. It is accepted because the change is rare,
user-initiated and intentional, and because an IM user who just rewrote their bot's personality will
not accept "start a new conversation for it to apply".

## Trust levels

Two block types, and the distinction is the whole injection story:

```
<tool_output name="exec_command" status="ok">   ← data. Never instructions.
...
</tool_output>

<system-reminder>                              ← from the harness. Part of the instructions.
...
</system-reminder>
```

`render_tool_message` in `feilian-core` builds these. It **neutralizes closing tags inside the
untrusted content**: a file whose text contains `</tool_output>` must not be able to end the block
and have the rest read as instructions. Harness notes are rendered outside the block for the
mirror-image reason — the model must be able to trust them.

Detection is deliberately not blocking. Suspicious tool output is marked, not dropped, because the
sandbox and the approval layers are the real boundary; a detector that silently swallows content
would hide attacks instead of surfacing them.

## Changing a prompt

1. Edit the file.
2. `UPDATE_SNAPSHOTS=1 cargo test -p feilian-prompts` to refresh `tests/snapshots/`.
3. Commit the prompt **and** the snapshot together, so the behaviour change is visible in review.

CI fails if a prompt changes without its snapshot: a silent prompt edit changes model behaviour in
ways no test would otherwise catch.

Inspect exactly what the model receives:

```bash
feilian prompt dump            # default variant
feilian prompt dump anthropic  # variant
```

It prints each section with its boundary, whether it is cacheable, the fingerprint, and how much of
the prompt is a cacheable prefix.

## Prompt design principles

- **Sections with a static/dynamic boundary.** Their pipeline splits the system prompt into a
  globally cacheable head and a per-session tail. We express the same idea by ordering sections and
  asserting the head is stable.
- **`<system-reminder>` for harness-injected notes**, attached alongside tool results instead of
  creating extra user turns, so the message shape stays stable.
- **Idempotent wrapping** (`system_reminder` returns already-wrapped text unchanged), so layers can
  pass notes through without double-wrapping.
- **A dump command** for inspecting the real prompt rather than reasoning about the template.
- **Snapshot tests** that make prompt changes show up in review.

## Not done yet

- M8 idle memory curation prompt (`memory_curation.md`) for reviewing recent sessions and generating auditable before/after merge actions.
- Include `subagent-*.md` in `--deny-missing` / snapshot prompt checks as needed.
