---
name: bluebricks
description: "Trace as-built code boundaries, hidden callers and change impact, repair a bug of unknown cause or change the structure of code. Use design for unresolved choices."
---

# Bluebricks

Analyse and change existing code. A new design with open choices belongs to design.

Read the repository's own instruction, architecture, test, deny-list and failure-pattern documents
when present and relevant; their absence is valid and never a reason to invent or install a harness.
Check an unfamiliar or version-sensitive API, flag, package or commit against the project, the installed
interface or its official documents before you use it, and leave unknowns explicit.

## Workflow

When identity, relation scope, lifecycle, evidence boundaries or an agent handoff affects the task, apply `mir-core:ontology` using the project-owned mapping.
1. Name the boundary of the task and the affected module. When a known requirement or module has an open
   question about what implements, verifies or depends on it, `mir-core:selective-relations` may answer it.
2. Before editing, list the callers, tests, fixtures, configs, exports and cross-cutting sites that the change
   must reach. When adding to or removing from a collection, find tests or snapshots that hard-code its
   size or members. Look where a symbol search stops: formats and stored keys that another program reads,
   flags, start and teardown order, the source of a pinned dependency. Finish every reached site.
3. Fix a bug once, at its cause in shared code. When the cause is unknown, or for a change of structure,
   follow [repair and reshape](references/repair-and-reshape.md).
4. Stop at the first sufficient solution: remove the need, reuse project code, use built-ins, use a
   dependency that you can justify, an installed one first, and only then write minimum custom code (a new product or tool program in Rust, unless the repository has an established language, see `mir-code:rust`). Never simplify away security, privacy, protection of
   data, compatibility, accessibility or an explicit requirement. Mark a deliberate limitation with a
   [`shortcut:` comment](../code-review/references/repository-audit-and-debt.md).
5. When a change looks safe but much depends on it, name the one fact that makes it safe and prove it with a
   run of the real code against the versions the project ships; otherwise report it as unproven.
6. Run the smallest check that can fail for the changed behavior, then the checks of the affected boundary;
   the full suite only for a broad, shared or release risk. When the repository already owns `tasks/tdd.json`,
   use it and the full matrix only for such work.
7. With write authority, re-read the governing intent (spec, plan, cursor) after the change and update the
   existing documents it affects. Show the owner a conflict instead of overwriting it. Create no new document
   tree, and record a hazard only when it is reusable and not obvious.

## Limits

- Keep the module boundaries, one source of truth and the project's own words for its domain. Report a violation
  outside the task instead of rewriting it.
- Do not edit generated files, except where generation is the task, or merged migrations; add a new migration.
- Do not remove a legacy field before its dependents are checked.
- Search with `rg`; read large logs, databases and generated files by slice.
- When several workers share one result, give shared files and regeneration a single owner and check the
  combined revision; isolated passes do not show that it works. Keep failed worktrees and unmerged work; removing
  them needs authority.

Report the change, files, checks, risks and assumptions, with confirmed risks apart from cleared ones.

Inspired by drona23/claude-token-efficient at 0d30a6d.
Inspired by DietrichGebert/ponytail at 09c434a.
Inspired by fn-opt/dryforge at f5aa6d7.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
