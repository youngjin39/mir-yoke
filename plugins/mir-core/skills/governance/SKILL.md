---
name: governance
description: "Audit instruction sources, generated parity, registry policy, context cost, per-turn instruction load or AI readiness, or improve skills and instructions from past sessions."
---

# Repository Governance

Report by default; change a file only when the request asks for a change.

1. Find the source of truth of the instructions and the files generated from it. Use a fleet, registry, console,
   memory store or bootstrap only when the repository declares it.
2. Keep binding local policy, generated projections, observations and history apart. That something is
   there does not mean that it was adopted or has authority.
3. Classify each finding with the repository's own terms: contract violation, drift, improvement or intended
   local exception.
4. Measure the load: what enters every session and every turn (instruction files, skill descriptions, hook output,
   tool schemas), repeated reads and calls, and rework that missing structure causes. Keep counts apart from
   estimates, and give the formula of an estimate. For a cache miss, compare a hit and a miss and find the earliest
   change in the prompt prefix; record hashes instead of content, and call a missing metric Unknown.
5. Judge each rule against the official prompt guidance for the target model: flag for removal what restates default
   behavior, blanket brevity rules, and what is repeated in files that load together. Keep what only the project
   knows, text that changes a decision, and exact commands, paths and identifiers. Point at the type, file or
   command that holds a fact instead of restating it. Retire a safety or operating rule only when a check
   enforces it and has failed on a real violation. What leaves goes verbatim to the repository's log or archive.
6. Change the source first, regenerate with the repository's command, and keep narrower path-scoped policy. Then
   verify size, generated parity, unique registry entries, hooks and the declared gates.
7. Inspect several repositories one by one under their own contracts. Observation grants no write authority in another.

AI readiness has no invented score. Report strengths, gaps and evidence for: finding the instructions, module
boundaries, entry points for checks, durable state, security boundaries, current documents, and equal rules in both clients.

Compare two versions of an instruction with [the comparison method](references/instruction-change-evaluation.md).
Improve a skill or instruction from recorded cases with [the patch method](references/skill-patch-from-traces.md).

Inspired by drona23/claude-token-efficient at 0d30a6d.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
