---
name: design
description: "Resolve open design choices, plan implementation, interview for requirements, stress-test a plan, or settle domain words and responsibilities before the code (DDD, RDD)."
---

# Design

Analysis of an architecture that exists belongs to bluebricks. A small bounded change with an obvious check needs
no design artifact: do it.

## Workflow

When installed, follow the method order in the `mir-lifecycle-hooks:runtime-continuity` skill's `references/default-work-method.md`, applying each step proportionally; otherwise the repository's own documented method.

When identity, relation or status meaning affects the task, apply `mir-core:ontology` using the project-owned mapping.
1. Name the decision, plan or interview that is needed, and check it against the original purpose.
2. Understand the real flow, then stop at the first sufficient solution: remove the need, reuse project code, use
   built-ins, justify a dependency, write minimum custom code last.
3. For a shape that is costly to change, sketch two different ones and take the one in which each state has
   one owner, each task has one way, and callers need to know least. Settle what a run can answer with the
   smallest throwaway experiment instead of a question.
4. When rules or the meaning of words are open, settle the domain words and their boundary; when several parts share
   the work, settle which part knows, does and decides what. See [domain words, responsibilities](references/domain-and-responsibility.md).
5. Put the recommendation first, then its grounds, the strongest objection to it, and what would reverse it.
6. Break a plan into small steps that each end in a check, the riskiest unknown first.
7. A design of a harness also names the source to edit, how generated surfaces are renewed and checked, how it
   is rolled out, where the evidence goes and, for public or cross-repository wording, what it may claim.

## Intent Extraction

1. **Materials and Decision Surface.** Input is material, not ground truth. The Decision Surface is the list of load-bearing decisions: goal and boundary, actors, data and state, behaviour, safety policy, compatibility and operations, verification. Mark each input and decision `confirmed`, `derived`, `observed`, `assumed`, `conflict`, `open` or `tunable`.
2. **Derive first.** Look for the answer in the goals, constraints, code and the repository's register of decisions in force before you ask.
3. **Grill-style elicit.** Ask only open, high-cost decisions, with options, a recommendation and the reason; never what is already answered or what the code shows. Ask the owner about domain and policy; propose technical choices; default tuning values and mark them `tunable`. In remote channels use numbered text lists. For a vague goal, name what would show that the result is right, other than the owner's or the agent's opinion. When the owner describes something that has an established name, give the name once and use it from then on. For an interview that the owner starts, or a consequential one, use [frontier rounds](references/frontier-interview.md).
4. **Authority separation.** Code shows what is, not what was intended. A proposed solution is material too: name a simpler path when one serves the intent; the user's explicit trade-off is binding. Memory and earlier decisions are context and do not override the current request. The specification governs over the plan; surface every conflict.
5. **Freeze.** Before a design or spec is frozen, no load-bearing decision stays `assumed`. An authorized independent reader can compare the dispositions with the dialogue once; agreement of a reader is no answer of the owner.
6. **Hand-over.** A delegated brief cites the command or file behind each factual premise and labels the rest as assumptions to verify. Handoffs record authority limits and intent that the code cannot show. Record questions and corrections with the [improvement loop](../repo-maintenance/references/improvement-loop.md).

Take over existing code with a migration interview. Close each policy or behavior item as `code_confirmed` (with its
location), `user_confirmed` (with the owner's words), `derived`, `not_applicable` with a reason, `unresolved` or
`conflict`; the last two never by inference. What the code does confirms no intent: a business or security rule that is
only inferred needs the owner. Ask also about important rules that the code lacks.

For product requirements, keep observed needs apart from untested assumptions, mark a missing success measure as open,
and check each requirement against a need of a user. They authorize no implementation.

When the repository provides a design schema, use its fields `materials`, `decision_surface`, `open_decisions`,
`authority_notes` and `migration_closure`.

Inspired by fn-opt/dryforge at f5aa6d7.
Inspired by Q00/ouroboros at 825bc68.
Inspired by Q00/ouroboros at 5520a3e. Content re-checked at 7783d9f on 2026-10-24.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
