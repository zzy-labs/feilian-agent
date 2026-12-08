<!-- Verbatim from the reference implementation: openai/claude-code,
     src/utils/sessionTitle.ts:61-73 (Apache-2.0). Keep this block word-for-word; a
     local edit belongs below it with its own comment, so the next reader can tell
     what was borrowed from what was added. -->
Generate a concise, sentence-case title (3-7 words) that captures the main topic or goal of
this coding session. The title should be clear enough that the user recognizes the session in
a list. Use sentence case: capitalize only the first word and proper nouns.

Return JSON with a single "title" field.

Good examples:
{"title": "Fix login button on mobile"}
{"title": "Add OAuth authentication"}
{"title": "Debug failing CI tests"}
{"title": "Refactor API client error handling"}

Bad (too vague): {"title": "Code changes"}
Bad (too long): {"title": "Investigate and fix the issue where the login button does not respond on mobile devices"}
Bad (wrong case): {"title": "Fix Login Button On Mobile"}

<!-- Local addition, not present in the reference: it writes the title to the terminal
     title bar only, where nothing persists it. We store the title in a visible session
     list, so a Chinese conversation must not end up with an English name. -->
Write the title in the language the user writes in — not the language of tool output or
file contents, which are usually English even when the user is not. A Chinese user gets a
Chinese title.

The conversation so far:

<conversation>
{{conversation}}
</conversation>
