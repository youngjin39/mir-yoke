---
name: verify
description: "Check completion evidence, spec compliance or repository self-audits. Use code-review for diffs and bluebricks for architecture."
---

# Verify

Completion is an evidence claim, not a statement of confidence.

## Workflow

When identity, relation or status meaning affects the task, apply `mir-core:ontology` using the project-owned mapping.
1. Turn the requested outcome into observable claims, one for each target and item, with the explicit
   non-goals and protected boundaries.
2. Map each claim to the smallest check that can fail. For a runnable service, CLI or UI, add one check that
   runs it and observes a real response, when that is safe and permitted. When a required claim has no
   runnable check, bring that to the Main or the owner as a decision with a recommendation.
3. Run the checks against the final state and keep the command, exit status and relevant output. A required
   check that cannot be evaluated (missing tool, unreadable output) counts as failed.
   When a check fails, first rule out that the way of observing is wrong. A result covers the patch that it
   checked: after a rebase or merge compare `git patch-id`, and repeat the check only when the patch or
   something that it uses has changed.
4. Read the diff for unintended scope, stale generated files, missing tests, exposed secrets and platform assumptions.
5. Compare the result with its sources. Between handoff, spec and plan, look for goals, limits and exclusions
   that got lost or weaker on the way; the spec governs over the plan. Each requirement needs a step and
   evidence, and each step a requirement.
6. Report complete only when every required claim passes, otherwise `N/M` with the open claims. Finish what an
   agent can finish, then give the owner's decisions, each with a recommendation, and name the unrun checks.

For a self-audit, check only the instructions, generated surfaces, structure and evidence that the repository
declares. `mir check docs` finds missing paths and decision records that disagree; it changes nothing. A remedy
for a recurring problem is proven by the next period's measurement; follow the
[improvement loop](../repo-maintenance/references/improvement-loop.md).

## Checks that a project declares

The account console runs them in either client. Set `MIR_CONSOLE` to its verified absolute path, and work from
the project root. This is optional.

```sh
printf '%s\n' '{"v":1,"kind":"inspect","source":{"working":true,"add":[]}}' | "$MIR_CONSOLE" test inspect
```

- `inspect` runs nothing. It shows which checks are `runnable`, with their claim, level and gaps; take the narrowest
  one that covers the change. A project without `harness/project-tests.json` can get a draft from
  `mir-init plan <target> --tests`.
- `test run` takes `{"v":1,"kind":"run","project":P,"contract":C,"input":null,"policy":null,"source":{"working":true,"add":[]},"level":L,"ids":[ID],"test":null}`
  with the values of that view, and gives the status, counts, first failures and log paths.
  `test show` with `{"v":1,"kind":"show","run":null}` reads the newest record again.
- `test prove` answers whether a check notices a defect: the request of `run` with `"kind":"prove"` and
  `"break":{"revert":[PATH],"base":null}` or `"break":{"patch":DIFF}`. It runs the check, breaks those files in place, runs it
  again and puts them back; only `caught` (exit 0) means that a test failed because of the break. Use a separate worktree when
  a running service or another session uses this one.

Inspired by fn-opt/dryforge at f5aa6d7.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
