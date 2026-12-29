---
name: automation
description: "Resume long-running jobs, investigate stalls or run a browser procedure step by step. For ordinary browsing use the browser tool's own skill."
---

# Automation

A brief or handoff for another agent belongs to `mir-core:ontology`; resuming after a session transition or
compaction belongs to `mir-lifecycle-hooks:runtime-continuity`.

## Long runs

1. Record the run in the repository's existing cursor or ledger, when write authority exists: identifier, goal,
   owner, checkpoint, completion test, process identifiers, output location and a safe resume command. Create a
   ledger only when the repository has none, never a second cursor, and never rely on the chat as the only state.
2. Before a launch, look at the ledger and the running processes, so that a resumed session does not start
   an active run twice.
3. Bound every wait. Check a Codex sub-agent task at least every two hours, and let it go on while it makes
   progress. Give other background runs a timeout that also stops their child processes; a hung run never
   sends an exit notification.
4. Judge a delegated or background run by what it left (commits, files, output), not by its status text.
5. What a run leaves behind, such as a lock, a temporary file or a claimed job, must be recognizable as stale
   by the next run. Write a file to a temporary path and rename it into place.
6. It is complete when the recorded completion test passes; never relax that test to finish. Revert an attempt
   that did not help. Otherwise leave a true state: running, paused or blocked, with the next command.

For a stall or a repeated failure, use [stalls](references/stalls.md).

## Browser

Take a semantic or accessibility-tree snapshot with the available browser tool, do the smallest action, and
verify the new page state before the next one. Without a browser tool, report the step as not evaluated. A
one-off read-only observation needs no ledger.

Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
