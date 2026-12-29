---
name: code-review
description: "Review a diff or PR against its plan, callers and trust boundaries with a severity and verdict that the Main can accept, or audit the code quality and debt of a repository. Use verify for spec compliance and completion evidence, bluebricks for architecture."
allowed-tools: Read, Grep, Glob, Bash
---

# Code Review

## Workflow

1. Pin the scope, acceptance criteria and protected boundaries from the request, the plan and `git diff`.
   When the project has a review skill of its own, take its risks as criteria and this skill as the method.
2. Check the behaviour scenarios first: missing rows for touched flows (entry point, failure or late result,
   lifecycle, concurrency, platform), unreachable rows, wrong expected outcomes, and mocks that disagree
   with their real producer.
3. Inspect each changed file with its callers and consumers for what a run may not show: rejected inputs;
   command, path, SQL, template and credential boundaries; atomic or recoverable multi-step writes; schemas
   and generated files that must move together; a second name for a known domain word; a rule decided outside the
   part that owns it; widened permissions; unrelated cleanup or somebody else's work.
   For load, performance and lean alternatives, and for a requested repository audit or shortcut review, use
   [audit and debt guidance](references/repository-audit-and-debt.md).
4. Run or inspect the smallest check that can fail for the changed behavior. A missing tool or an unrunnable
   check is unevaluated, never a pass.
5. Keep only findings with a verified file and line that reproduce in context. Give a defect that the base
   already has one line; it does not block, unless the change copies it or newly reaches it. Judge the comment
   of another reviewer on its merits, and dismiss it only with a concrete disproof.
6. Give each finding a severity and a scope status: `fix-now`, `reroute`, `escalate`, `user-confirm` or `false-positive`.
7. Report findings first, then counts, evidence, what was not checked, and the verdict `Sound` or `Changes requested`.

Seek an independent review when uncertainty, blast radius or self-approval justifies it. In a dispute, state the
strongest case for the change and the strongest counterexample against the same requirement. A vote decides
nothing: executed checks and the owner do.

One direct pass is enough for a diff of at most ten lines that touches no executable, structured-data,
instruction, harness, task, config or schema file and cannot affect behavior. Say so in the report; in doubt, use
the normal workflow.

## Severity

Judge against the acceptance criteria that govern the reviewed scenario, including recorded owner rulings and
allowed deviations; where parity governs, matching the pinned reference satisfies them. When the criterion is
missing or its sources conflict, report a scope question without severity. Take the highest severity that the observed
effect supports.

| Severity | Observed effect |
|---|---|
| **P0** | Data loss, an effect on the wrong process or file, or a false red-to-green in normal use (the operation or gate reports success despite the underlying failure). |
| **P1** | A stated acceptance criterion is broken on a supported path. |
| **P2** | A bounded functional defect or evidence gap. |
| **P3** | A low-impact documentation or diagnostic defect with the expected outcome preserved. |

## Finding

- Write the ID, file and line, severity, the concrete input, the wrong outcome, the violated requirement, the
  scope status, the smallest fix and the evidence that would close it. For P0 add an alternative and a
  recommendation, or say why there is none. Preferences go into a separate list with status `user-confirm`.
- Keep the ID of the first round (for example `R1-01`), even when the line or severity changes. On a re-review
  mark each finding **closed**, **recurring** (still open, or back again) or **new** and count them.
- Close a finding only after its check has run, or by a governing ruling. A fix gets rows for the flow it
  changes, and the finish check again when it changes state or asynchronous behaviour.
- The submitted severity stays; the orchestrator records its ruling separately with the clause of this rubric.
  Repair ownership and the round limit follow the `mir-lifecycle-hooks:runtime-continuity` default work method.

Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
