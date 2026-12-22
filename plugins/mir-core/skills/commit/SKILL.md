---
name: commit
description: "Prepare an authorized commit with evidence trailers."
---

# Commit

## Workflow
1. Inspect `git status --short` and the relevant diff. Separate the requested change from pre-existing user work.
2. Record the checks that already cover the staged diff; run one only if none does.
3. Stage only files owned by the current task and inspect the staged diff before committing.
4. Use an English `type(scope): summary` subject with a concise imperative summary.
5. Add `Constraint:` trailers for material boundaries, `Rejected:` for consequential alternatives, and `Not-tested:` when any relevant check was omitted.
6. Do not amend, force-push, or push unless the user explicitly authorized that operation.
