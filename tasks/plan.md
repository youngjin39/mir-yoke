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
3. When it is finished, [the change log](change_log.md) gets one entry with the evidence, and this file
   goes back to "No open task".

Commit, push, tag and release need the current word of the owner.
