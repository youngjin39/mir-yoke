---
name: code-review
description: "Review diffs and PRs or audit code quality, debt and merge risk. Use verify for spec compliance and completion evidence, bluebricks for architecture."
allowed-tools: Read, Grep, Glob, Bash
---

# Code Review

## Review policy

- Review the bounded diff directly. Seek independent review when uncertainty, blast radius or self-approval risk justifies it.
- Primary correctness evidence is the smallest executed check that can fail for the changed behavior.
- Findings require a verified file and line citation. A plausible pattern without source evidence is not a finding.

## Workflow

1. Read the user request, the current task plan or scenario card when present, and `git diff` to pin the intended scope, acceptance criteria, and protected boundaries.
2. Check behaviour scenarios first: missing rows for touched flows (entry point, failure or late result, lifecycle, concurrency, platform), unreachable rows, wrong expected outcomes, and mocks that disagree with their real producer. Identify changed behavior, its callers and consumers, persistent-state boundaries, permission changes, and platform assumptions.
3. Inspect each changed file for correctness, error handling, security, naming, duplication, unnecessary complexity, transaction safety, and source-of-truth drift.
4. Run or inspect the smallest relevant verification. Record missing tools or unrunnable checks as unevaluated, never as passes.
5. Drop pattern matches that do not reproduce in context. Give a defect that the base already has one line;
   it does not block, unless the change copies it or newly reaches it. Judge the comment of another reviewer
   on its merits, and dismiss it only with a concrete disproof.
6. Apply the severity rubric and assign one scope status: `fix-now`, `reroute`, `escalate`, `user-confirm`, or `false-positive`.
7. Report findings first; finish with counts, verification evidence, residual risks, and a `Sound` or `Changes requested` verdict.

## Trivial documentation pass

A direct single-pass review is sufficient only when the diff is at most ten lines, changes no executable or structured-data file, changes no instruction/harness/task/config/schema surface, and cannot affect behavior. State that classification explicitly; ambiguity means the normal workflow applies.

## Severity rubric

Use the acceptance criteria that govern the reviewed scenario, including any
recorded owner ruling or allowed deviation. Where parity governs, matching the
pinned reference satisfies that criterion. If the criterion is missing or the
applicable sources conflict without a governing ruling, report a scope question
without severity. Classify any independently demonstrated violation on its own.

Apply the highest severity supported by the observed effect.

| Severity | Observed effect |
|---|---|
| **P0** | Data loss, an effect on the wrong process or file, or a false red-to-green in normal use (the operation or gate reports success despite the underlying failure). |
| **P1** | A stated acceptance criterion is broken on a supported path. |
| **P2** | A bounded functional defect or evidence gap. |
| **P3** | A low-impact documentation or diagnostic defect with the expected outcome preserved. |

## Finding format

A defect states the concrete input, the wrong outcome and the violated
requirement. Put preferences in a separate suggestion list with status
`user-confirm`. Give every finding a stable ID in its first round (for example,
`R1-01`) and carry it forward even if the file line or severity changes.
On re-review, classify prior findings as **closed** when evidence shows the fix or
a governing ruling resolves them, and as **recurring** while they remain open
or if they reappear. Mark newly identified defects **new** and give them new IDs.
Report counts by status. For a fix, cite the executed check and observed result as
closure evidence. A fix to a finding gets rows for the flow it changes and gets
the finish check again when it changes state or asynchronous behaviour. Repair ownership
and the round limit follow the `mir-lifecycle-hooks:runtime-continuity` default work method.
Keep the reviewer's submitted severity unchanged; the orchestrator records its ruling separately and cites the rubric clause when lowering or rejecting a finding.
Close a finding from reading only after its check has run; record the result.
For recurrence tracking, use `mir-core:repo-maintenance`'s `references/improvement-loop.md` when available.

Include ID, file and line, severity, scenario and finding, verified source and impact, scope status, smallest fix and closure evidence.

For P0, also record a concrete alternative and recommendation, or explain why no
alternative is viable.

## Review checklist

- Errors and rejected inputs preserve the documented runtime contract.
- Inputs cannot cross command, path, SQL, template, or credential boundaries unsafely.
- Multi-step writes are atomic or have an explicit recovery path.
- Public interfaces, schemas, generated files, and their consumers stay in sync.
- The change does not silently widen permissions or external-write authority.
- New behavior has proportionate regression evidence.
- Every scenario row has executed evidence or is reported open.
- The diff contains no unrelated cleanup or pre-existing user work.

For a requested repository audit or manual shortcut review, use [audit and debt guidance](references/repository-audit-and-debt.md).

For disputed high-impact reviews, see [advisory consensus](references/advisory-consensus.md).

For ordinary relevant diffs, apply the [bounded load, performance and lean checks](references/repository-audit-and-debt.md) to changed paths and callers.

Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
