---
name: automation
description: "Resume long-running jobs, investigate stalls or automate browser actions."
---

# Automation

Routing precedence: writing or receiving a brief or handoff for another agent → ontology Handoff packet; resuming after a session transition or compaction → mir-lifecycle-hooks:runtime-continuity; persistent or long-running run state → automation.

## Workflow
Ledger creation and updates apply only to persistent or long-running runs
where write authority exists (steps 1–3 and 5–6). A one-off, read-only browser observation creates no record;
use step 4 and verify the requested outcome without a ledger.

1. Give the run a stable identifier; use the repository's existing cursor or task ledger when one exists,
   and record its goal, owner, current checkpoint, and completion test there. Never create a second cursor.
   Create a run ledger only when the repository has none and write authority exists.
2. Before launching work, inspect the ledger and running processes so a resumed session does not duplicate an active run.
3. Persist every external process identifier, output location, last verified checkpoint, and safe resume command. Never rely on chat history as the only state.
   Bound every wait: check a Codex sub-agent task at least every two hours, and let it go on while it makes progress. Give other background runs (tests, mutation loops) a per-run timeout that
   also stops their child processes; a hung run never sends an exit notification.
   Judge a delegated or background run by what it left (commits, files, output), not by its status text.
   What a run leaves behind, such as a lock, a temporary file or a claimed job, must be recognizable as
   stale by the next run. Write a file to a temporary path and rename it into place.
4. For browser work, use an available browser tool, take the best supported semantic or accessibility-tree snapshot,
   perform the smallest action, and verify the resulting page state before the next action. If no
   compatible browser capability exists, report the unevaluated browser boundary instead of
   inventing a command.
5. On compact or handoff, update the same ledger with observed evidence, remaining work, and the exact next command.
6. Mark completion only after the recorded completion test passes, and never relax that test to finish. Revert an attempt that did not help. Otherwise leave a truthful running, paused, or blocked state.

For stagnation in an observed run, use the [report-only SPINNING check](references/spinning-report.md).

For Main-directed or user-reported stall diagnosis, use [recovery and reframing](references/recovery-and-reframing.md) beside the existing SPINNING report.

Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
