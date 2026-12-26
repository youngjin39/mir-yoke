---
name: design
description: "Resolve open design choices, plan implementation, interview for requirements or stress-test a plan."
---

# Design

Architecture precedence: existing, as-built architecture analysis → bluebricks; unresolved architecture choices and new design → design.

Check design fit against the original purpose. Include material rollout decisions for
harnesses, ADRs, templates, fleets, policy and generated surfaces. Tiny bounded changes
may proceed directly.

## Workflow

When installed, follow the method order in the `mir-lifecycle-hooks:runtime-continuity` skill's `references/default-work-method.md`, applying each step proportionally. If `mir-lifecycle-hooks` is not installed, follow the repository's own documented method, or else the order in this skill.

When identity, relation or status meaning affects the task, apply `mir-core:ontology` using the project-owned mapping.
1. Identify the decision, implementation plan or interview needed. Break plans into small steps that each end in a check, the riskiest unknown first.
2. Understand the real flow and stop at the first sufficient Ponytail rung: remove unnecessary work, reuse project code, use built-ins, justify a dependency, and write minimum custom code last.
3. Use only the design, parallel analysis, or independent review needed to resolve consequential uncertainty.
   For a shape that is costly to change, sketch two different ones and take the one in which each state has
   one owner, each task has one way, and callers need to know least. Settle what a run can answer with the
   smallest throwaway experiment instead of a question.
4. For a persisted harness design, include only relevant fields:
   - phase ownership / rollout binding
   - source-of-truth edit surfaces
   - generated-surface regeneration and verifier path
   - verification gate
   - evidence sink
   - template/fleet claim boundary when public or cross-repo wording is involved
5. If a bounded task has an obvious verification path, skip the separate design artifact and execute directly.

## Intent Extraction

1. **Materials and Decision Surface.** Input is material, not ground truth. The Decision Surface is the list of load-bearing decisions: goal and boundary, actors, data and state, behaviour, safety policy, compatibility and operations, verification. Mark each input and decision `confirmed`, `derived`, `observed`, `assumed`, `conflict`, `open` or `tunable`.
2. **Derive first.** Look for the answer in the goals, constraints, code and the repository's register of decisions in force before you ask.
3. **Grill-style elicit.** Ask only open, high-cost decisions, with options, a recommendation and the reason; never what is already answered or what the code shows. Ask the owner about domain and policy; propose technical choices; default tuning values and mark them `tunable`. In an owner-invoked grill or frontier interview, ask every unresolved human decision. In remote channels use numbered text lists. For a vague goal, name what would show that the result is right, other than the owner's or the agent's opinion.
4. **Authority separation.** Code shows what is, not what was intended. A proposed solution is material too: name a simpler path when one serves the intent; the user's explicit trade-off is binding. Memory and earlier decisions are context and do not override the current request. The specification governs over the plan; surface every conflict.
5. **Freeze.** Before a design or spec is frozen, no load-bearing decision stays `assumed`.
6. **Hand-over.** A delegated brief cites the command or file behind each factual premise and labels the rest as assumptions to verify. Handoffs record authority limits and intent that the code cannot show. Record questions and corrections with the [improvement loop](../repo-maintenance/references/improvement-loop.md).

For existing-code onboarding, run a migration interview. Close each policy or behavior item as `code_confirmed`, `user_confirmed`, `derived`, `not_applicable` with a reason, `unresolved`, or `conflict`. Never close `unresolved` or `conflict` by inference. Apply [migration policy confirmation](references/migration-policy-confirmation.md) to separate implementation evidence from owner intent and elicit missing rules.

Apply by triage: **Tiny** skips full extraction (goal, targets, verification, non-goals only); **Normal** classifies materials, enumerates the Decision Surface, and elicits open decisions; **Heavy** adds the migration interview when existing code is involved, plus an independent review when the owner asks for one or executed checks cannot cover the risk.

When the repository provides a design schema, record structured output through its optional `materials`, `decision_surface`, `open_decisions`, `authority_notes`, and `migration_closure` fields.

For consequential or owner-requested interviews, extend the existing elicitation rules with [frontier rounds](references/frontier-interview.md).

When Main authorizes independent intent review before specification freeze, use the advisory [pre-spec intent audit](references/pre-spec-intent-audit.md).

For a consequential choice, Main may use the advisory [decision mode](references/consequential-choice.md) even without a stall.

When an interview cannot proceed, use the [text-only degraded brief](references/interview-fallback.md).

For owner-requested product requirements, use the [product-focused PRD recipe](references/product-prd.md).

Inspired by fn-opt/dryforge at f5aa6d7.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
