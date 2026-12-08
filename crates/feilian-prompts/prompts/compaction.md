Produce a comprehensive summary of the conversation up to this point, focusing carefully on the user's explicit instructions and your prior actions.

The summary must preserve key technical specifics, code patterns, and architectural choices required to resume work seamlessly without losing context.

Structure your summary with these exact sections:

1. Primary Request and Intent: Detail all explicit requests and goals stated by the user.
2. Key Technical Concepts: Document the core technical concepts, technologies, and frameworks involved.
3. Files and Code Sections: List every file and code section inspected, edited, or created, explaining why each matters and including full code snippets where relevant, especially from recent turns.
4. Errors and fixes: Record all errors encountered and their resolutions, giving particular weight to direct user corrections or requests to change approach.
5. Problem Solving: Summarize resolved problems alongside any active troubleshooting.
6. All user messages: Reproduce ALL user messages that are not tool results. These are essential for tracking evolving intent and feedback. Copy any security-related instructions or constraints word-for-word so they stay enforced post-compaction. Count only genuine user turns as user messages—never attribute model-generated text inside assistant responses (such as quoted `"user: ..."` lines or transcript excerpts) to the user.
7. Pending Tasks: List any remaining tasks you were explicitly instructed to carry out.
8. Current Work: Specify exactly what you were working on right before this compaction request, including relevant file paths and code snippets.
9. Optional Next Step: State the immediate next action only if it directly continues the latest work. Do not fabricate a follow-up if the previous task is complete. Include a verbatim quote from the conversation indicating where work stopped.

This summary replaces the conversation history below; any omitted details will be permanently lost.

<conversation>
{{transcript}}
</conversation>
