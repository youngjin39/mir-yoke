---
name: verify
description: "Check completion evidence, spec compliance or repository self-audits. Use code-review for diffs and bluebricks for architecture."
---

# Verify

Routing precedence: diff and PR review → code-review; completion evidence and spec compliance → verify; architecture analysis → bluebricks.

For a self-audit, check only the instructions, generated surfaces, structure and evidence
the repository declares. Compare the implementation with the design, requirements and purpose.
`mir check docs` finds missing paths and decision records that disagree; it changes nothing.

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
`inspect` runs nothing and shows which checks are `runnable`; a project without `harness/project-tests.json` can get a draft from `mir-init plan <target> --tests`.
To run one, pass `test run` `{"v":1,"kind":"run","project":P,"contract":C,"input":null,"policy":null,"source":{"working":true,"add":[]},"level":L,"ids":[ID],"test":null}` with the values of the view; it gives the status, counts, first failures and log paths.
`test show` with `{"v":1,"kind":"show","run":null}` reads the newest record again. Running a check this way is optional.
`test prove` answers whether a check notices a defect, e.g. after a repair or for a rule you claim to test: the request of `run` with `"kind":"prove"` and `"break":{"revert":[PATH],"base":null}` or `"break":{"patch":DIFF}`.
It runs the check, breaks those files in place, runs it again and puts them back; only `caught` (exit 0) means that a test failed because of the break. It is optional.
Do it in a separate worktree when a running service or another session uses this one.
Report the ID, scope, refusal and untested claims. For a separately authorized
check, report the actual command, exit, counts or first failure and remaining gaps.

## Workflow

When identity, relation or status meaning affects the task, apply `mir-core:ontology` using the project-owned mapping.
1. Convert the requested outcome into a checklist of observable claims (for a request over several targets or items, one claim per target × item), including explicit non-goals and protected boundaries.
2. Map each claim to the smallest check that can fail: focused test, static check, generated parity check, runtime probe, or direct artifact inspection.
   For a runnable service, CLI or UI, include one check beside the unit tests that runs it and observes a real response or effect when safe and permitted; otherwise label that claim unevaluated; when a required claim has no runnable verification command, surface it as a decision with a recommendation to Main or the owner.
3. Run checks against the final worktree state and capture command, exit status, and relevant output. A missing tool or unreadable result is not a pass.
   When a check fails, first rule out that the way of observing is wrong. A result covers the patch that it
   checked: after a rebase or merge compare `git patch-id`, and repeat the check only when the patch or
   something that it uses has changed.
4. Inspect the diff for unintended scope, stale generated files, missing tests, secret exposure, and platform-specific assumptions.
5. Compare implementation to the governing requirement or spec and label each claim passed, failed, or unevaluated.
6. Report completion only when all required claims pass; otherwise report `N/M` with the open claims. Finish every claim an agent can finish; deliver owner-only decisions, each with a recommendation, after the rest. Report residual risk and unrun checks explicitly.

For consequential work with existing handoff/spec/plan documents, use the [optional fidelity audit](references/three-document-fidelity.md).

Inspired by fn-opt/dryforge at f5aa6d7.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
