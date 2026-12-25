---
adr: 69
status: accepted
date: 2026-07-05
amended: 2026-12-25
source: sanitized-template-summary
amended_by: [adr-73, adr-85]
---

# ADR-69 — Raw Codex Exec Ban

## Decision

- Raw `codex exec` is prohibited in every delegated route, because it hangs.
- A Claude Main starts Codex from its shell tool with the companion script of the official Codex
  plugin. The command and the refusal of a launch through a Claude sub-agent are in
  [ADR-85](adr-85-global-policy-inheritance-and-agent-contracts.md).
- A Codex Main uses its native sub-agents.
- `mir executor execute` runs Codex once for a ledger entry, through `codex app-server`. It has no
  dispatch since 2026-12-26.
- A missing route never permits raw `codex exec`.

## Limits of the check

The ban applies when work is delegated. Whether to delegate is the Main's choice
([ADR-73](adr-73-proportional-guidance-first-harness.md)). A route that is not available makes that
route unavailable, not the task.

The shell check recognizes the plain command forms. It is not a shell parser and must not grow into
one.

Earlier wording: [the text before 2026-12-25](../_archive/decisions/adr-69-codex-exec-ban-mcp-only-2026-12-25-historical.md).
