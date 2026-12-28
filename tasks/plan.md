# Plan

Mir Harness owns the direction of Mir Yoke and keeps the plan for it
([ADR-86](../docs/decisions/adr-86-mir-harness-managed-repository-maintenance.md)). This file holds only
what is open in this repository.

## Open work

No open task.

## How a task runs here

1. The owner or Mir Harness names the target and the scope.
2. While the task runs, its open steps stand under "Open work" as `- [ ]` items. The compaction hook puts
   them into the handoff.
3. An exception to a rule, or a change of who does which work, is recorded here with its reason.
4. When it is finished, [the changelog](../CHANGELOG.md) names what users see, the commit message holds the evidence, and this file
   goes back to "No open task".
5. A session that ends with open work updates [the handoff](handoffs/session-handoff-LATEST.md): finished
   work and decisions, open points with the next action, changed files, observed results and remaining
   risks. There is one handoff and no second summary; long history goes to the change log. The job
   `session-end` refreshes only the generated snapshot in it.
6. A new goal goes into `tasks/intent.json` with the command below, which keeps the former goal in the
   history.

   ```sh
   scripts/mir.sh run-python --project-root . -- scripts/intent_store.py --goal "<goal>" --updated <YYYY-MM-DD>
   ```

The [rules for a change](../CONTRIBUTING.md#rules-for-a-change) hold for every task. Commit, push, tag and
release need the current word of the owner.
