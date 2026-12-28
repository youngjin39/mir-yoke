# Compare two versions of an instruction

Inspired by drona23/claude-token-efficient at 0d30a6d.
Inspired by bugbug9999/token-diet at 82ac6a7 (ideas only, no license; wording original).
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).

A saving is a hypothesis until it is measured. Run a comparison only when it is authorized. It changes no
configuration, routing, profile, MCP server or safeguard, installs nothing, and sends no traffic only to probe or to
warm a cache.

1. State the acceptance rule before the first run, so that cheaper failed attempts do not look like savings.
2. Run baseline and candidate repeatedly on representative tasks with the same model, client and profile.
   Include a task that needs a full answer, and one unrelated task that the text must not change.
3. A grader sees outputs without labels and, for pairs, in both orders. Take from tool records, not from the
   answer, whether a run opened the text.
4. Report task success, retained facts and corrections first, then recurring input, output, cache use and cost
   for each accepted result. Keep neutral and negative results. Mark estimates, and assume no price, cache
   duration or ratio of bytes to tokens.

To decide where a text belongs, list each instruction file, memory entry, tool schema and skill description
with its size, how often it loads and how that was seen. Count what the client really exposes, not everything that is
configured. Then propose: always, on a condition, or history.
