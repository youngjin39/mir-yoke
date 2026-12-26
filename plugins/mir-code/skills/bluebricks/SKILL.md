---
name: bluebricks
description: "Trace as-built code boundaries, hidden callers and change impact. Use design for unresolved choices."
---

# AI-Ready Bluebricks Development

Routing precedence: diff and PR review → code-review; completion evidence and spec compliance → verify; architecture analysis → bluebricks.
Architecture precedence: existing, as-built architecture analysis → bluebricks; unresolved architecture choices and new design → design.

Do not use this skill for pure writing, research, summaries, or other non-code tasks.

## Repository Context

Read the repository's own instruction, architecture, test, deny-list, and failure-pattern documents
when present and relevant. Common locations include `.ai-harness/`, `docs/`, and nested instruction
files, but their absence is valid and never a reason to invent or install a local harness. Follow the
actual repository contract instead of assuming Mir Yoke's maintainer layout.

Before asserting or using unfamiliar or version-sensitive API names, flags, package names, versions or commit identifiers, verify them against project code, installed interfaces or authoritative docs; leave unknowns explicit.
Inspired by drona23/claude-token-efficient at 0d30a6d.

For unresolved implementation, verification, or direct-dependency questions with a known anchor,
apply `mir-core:selective-relations` when that namespaced skill and maintained evidence are available.
Do not add relationship retrieval as a preflight to every code task. Without that skill follow
[the relation pointer](references/selective-relations.md). The relation adapter and graph
are optional; use direct search when the answer location is already known or the question is outside
the supported declared relationships.

New product and tool code starts in Rust, fixtures first (see `mir-code:rust`).
Port stable components, including analysis and ML/data tools, with parity.
Retire the old implementation once Rust is stable. Keep frequently changing code, notebooks
and one-off scripts in their language until stable. Follow local policy exceptions.

## Workflow

When identity, relation scope, lifecycle, evidence boundaries or an agent handoff affects the task, apply `mir-core:ontology` using the project-owned mapping.
1. Define the exact task boundary.
2. Identify the affected module or bluebrick.
   Before editing, enumerate callers, tests, fixtures, configs, exports and cross-cutting sites
   the change must reach. When adding to or removing from a collection, find tests or snapshots
   that hard-code its size or member set. For a bug, fix the root cause once in shared code,
   rather than patching one call site; when the cause is unknown, or for a change of structure, follow
   [repair and reshape](references/repair-and-reshape.md). Finish every reached site before reporting.
   Tiny local edits need only a quick search.
   When a change looks safe but much depends on it, name the one fact that makes it safe and prove it
   with a run of the real code against the versions the project ships; otherwise report it as unproven.
   Look where a symbol search stops: formats and stored keys that another program reads, flags, start and
   teardown order, the source of a pinned dependency. List confirmed risks apart from the cleared ones.
3. Decide whether the work is local, cross-module, or orchestration-level.
4. Follow the Ponytail ladder before adding code: remove unnecessary work, reuse project code, use built-ins, justify a dependency, and write minimum custom code last.
   When implementation deliberately introduces a known limitation, leave a `shortcut:` marker immediately with a ceiling and an observable upgrade trigger using the [existing recipe](../code-review/references/repository-audit-and-debt.md).
5. For non-trivial logic, run the smallest check that can fail for the changed behavior.
6. When the repository already owns `tasks/tdd.json`, use it and the full matrix only for broad,
   high-risk, release, restartable, or explicitly ledger-driven work. Otherwise use the
   repository's existing ledger, if any.
7. Record a newly discovered hazard only when it is reusable and non-obvious.
   After verifying a feature or fix, and only with write authority, re-read the governing
   intent (spec, plan, handoff or cursor). Update only existing durable docs affected by
   the change: architecture, business rules, security and engineering notes. Record
   intended behavior, not only code behavior; check for stale statements in both directions:
   changed behavior against docs and doc statements against the change. Escalate conflicting
   in-scope content instead of overwriting it. Create no new doc tree or layout; skip this
   for tiny local edits.

## Context Hygiene
- Scope reads/searches: `rg`/`grep` skip huge non-source artifacts (`*.sqlite*`, session/rollout logs, `.git`, `.venv`, `node_modules`) and avoid `--hidden`/`--no-ignore` on large trees; read large generated/data files by slice (`jq`/`grep`/ranged), not whole — override when the logs/data are the target.

## Safe Modification Rules
- Apply repository-declared structure principles when present. Otherwise preserve existing module
  boundaries, avoid unexplained hardcoding, identify transaction boundaries, and keep one source of
  truth. Report out-of-boundary violations instead of rewriting them.
- Do not edit generated files unless generation is the task.
- Do not edit merged migration files; create a new one.
- Do not remove legacy fields without dependency checks.

## Validation Order
1. the smallest behavior-specific check
2. ledger commands when a ledger is used
3. affected-boundary lint, typecheck, build, or integration checks
4. full test suite only for broad, shared, or release risk

Report the change, files, checks, risks, assumptions and any new AI-ready rules.

When selecting a solution, apply the [expanded ladder and safeguards](references/sufficient-solution.md).

For authorized multi-task work, use the [bounded integration recipe](references/bounded-task-integration.md).

Inspired by DietrichGebert/ponytail at 09c434a.
Inspired by fn-opt/dryforge at f5aa6d7.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan). The one fact that makes a change safe.
