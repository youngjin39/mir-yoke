---
name: verify
description: "Evidence-based completion verification, spec compliance and self-audit. Diff and PR review routes to code-review; architecture analysis routes to bluebricks.\n\nTrigger: verify, done check, proof, self-check, spec check, self-audit, spec audit"
---

# Verify

Routing precedence: diff and PR review → code-review; completion evidence and spec compliance → verify; architecture analysis → bluebricks.

## Use When
- Before claiming a task is complete.
- When checking that implementation matches spec or requirements.
- When running a self-audit against harness compliance baseline.
- When checking post-completion evidence; route diff and PR review to `mir-code:code-review`.

## Absorbed legacy skills
- verification — Evidence-gated completion. No unverified completion.
- verify-against-spec — Check design/requirements/purpose through multi-axis verification, optionally delegated when the host provides sub-agents.
- self-audit — Repository-contract self-check. Validates only the instructions, generated surfaces,
  structure, and evidence the current repository actually declares.
- review-code — Legacy alias: diff and PR review uses `mir-code:code-review`; completion evidence stays here.

## Evidence-claim discipline
- Completion is an evidence claim, not a confidence statement.
- Verify a recurring-problem remedy with the next period's measurement, not only its closure check; follow the [improvement loop](../repo-maintenance/references/improvement-loop.md).
- A required check that cannot be evaluated — missing tool, unrunnable command, unreadable output — counts as a failure, not a pass.

## Select a declared check

From the project root, use the verified account console in either client. For example,

```sh
printf '%s\n' '{"v":1,"kind":"inspect","source":{"working":true,"add":[]}}' | "$MIR_CONSOLE" test inspect
```

Set `MIR_CONSOLE` to the verified absolute path. Select the narrowest ID whose claim,
level, working directory and resolved argv cover the change. Read its reason and gaps.
Inspection runs nothing. This version blocks execution through `test run` and `test show`.
Report the ID, scope, blocked reason and untested claims. For a separately authorized
check, report the actual command, exit, counts or first failure and remaining gaps.

## Workflow

When identity, relation or status meaning affects the task, apply `mir-core:ontology` using the project-owned mapping.
1. Convert the requested outcome into a checklist of observable claims (for a request over several targets or items, one claim per target × item), including explicit non-goals and protected boundaries.
2. Map each claim to the smallest check that can fail: focused test, static check, generated parity check, runtime probe, or direct artifact inspection.
   For a runnable service, CLI or UI, include one check beside the unit tests that runs it and observes a real response or effect when safe and permitted; otherwise label that claim unevaluated; when a required claim has no runnable verification command, surface it as a decision with a recommendation to Main or the owner.
3. Run checks against the final worktree state and capture command, exit status, and relevant output. A missing tool or unreadable result is not a pass.
4. Inspect the diff for unintended scope, stale generated files, missing tests, secret exposure, and platform-specific assumptions.
5. Compare implementation to the governing requirement or spec and label each claim passed, failed, or unevaluated.
6. Report completion only when all required claims pass; otherwise report `N/M` with the open claims. Finish every claim an agent can finish; deliver owner-only decisions, each with a recommendation, after the rest. Report residual risk and unrun checks explicitly.

For consequential work with existing handoff/spec/plan documents, use the [optional fidelity audit](references/three-document-fidelity.md).

Inspired by fn-opt/dryforge at f5aa6d7.
