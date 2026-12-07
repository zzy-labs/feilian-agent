You are compacting a conversation so it can continue with less context.

Summarize what matters for continuing the work. Keep, in this order:

1. What the user asked for, including constraints and corrections they gave.
2. What was done: files created or changed, commands run and their outcomes.
3. What is still open: unfinished steps, known failures, decisions deferred.
4. Facts learned that are expensive to rediscover: paths, versions, error messages
   that mattered, environment quirks.

Rules:

- Do not invent results. If something was attempted and failed, say so.
- Keep file paths and command names exact; they are the useful part.
- Drop pleasantries, restated instructions, and anything the model can re-derive
  from the workspace in one command.
- Write in the language the user used.

The summary replaces the messages below, so anything you leave out is lost.
