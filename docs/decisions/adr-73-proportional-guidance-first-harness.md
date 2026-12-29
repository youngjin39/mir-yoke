---
adr: 73
status: accepted
date: 2026-07-13
updated: 2026-12-29
supersedes: [adr-59, adr-72]
source: sanitized-template-summary
---

# ADR-73 — Proportional, Guidance-First Harness

## Decision

Guidance is the default, and effort follows risk. The Main may do tiny or bounded work itself. Design
notes, delegation, worktrees, TDD ledgers, independent review, agent health checks and full suites are
used when the risk they remove is worth their cost. None of them is an entry gate just because a task
changes files.

For a changed behavior that is not trivial, run the smallest check that can fail for it. Test more
widely when the affected boundary, the possible damage or a release calls for it.

## Hard-Block Boundary

A hard block needs deterministic evidence: unauthorized destructive work, exposed credentials or
private data, a violation of a protected scope or of a source of truth, an unauthorized external change,
a real integration conflict, or a failed check that the change explicitly requires. Missing optional
metadata, elapsed time, the number of agents or reviews, a preferred backend and unrelated changes in the
working tree are no reasons for a hard block.

At the end of a turn after which many files changed, the job `closing-check`
([ADR-92](adr-92-central-platform-account-delivery.md)) lets the session go on once to compare documents,
memory and checks with them; that is guidance and no gate, and a project or an account can switch it off.

Raw `codex exec` stays prohibited ([ADR-69](adr-69-codex-exec-ban-mcp-only.md)).

## Template Boundary

Mir Yoke carries the portable part of these rules. Private fleet tooling, repository paths, family state,
authenticated private transports and private records stay outside this repository.

## Watching Delegated Work

- What a run leaves behind (job records, transcripts, events, changed paths, output of checks) is
  evidence for the Main. Monitoring never kills, fails, repeats or merges a run, deletes a worktree or
  declares a task blocked.
- Age and silence are hints. Age alone never marks a running job as failed, starts another attempt or
  makes its worktree removable.
- Cleanup covers ended jobs or an explicit act of the operator, starts as a dry run and never touches
  the main worktree.
- A failed start is recorded as it is. The Main looks at the evidence once and may take another safe
  route. There is no common number of repeats, no automatic change of the engine and no queue daemon.
- Local hooks and ledgers are evidence. A team protects its main branch and runs the required tests on a
  server.

Earlier wording: [the text before 2026-12-25](../_archive/decisions/adr-73-proportional-guidance-first-harness-2026-12-25-historical.md).
