---
name: selective-relations
description: "Query declared relations for a known anchor and an unresolved question. Use direct search for known locations or runtime behavior."
---

# Selective Relation Retrieval

Use it when a known anchor and maintained, declared relations can answer an open question: what implements a
requirement, what verifies it, or what a module depends on directly. It is no preflight for code work. Use ordinary
search when the location is known, the anchor is unknown, the question is about runtime behavior, or the relation type
is not declared.

## Rules

- One purpose for each question. Use a bundle only when several open purposes concern the same anchor.
- Start at depth 1 for dependencies, read the compact result, and stop when it answers the question. Do not raise
  depth or limits because a result was cut; a cut result is incomplete evidence.
- `impact` runs only when the task asks for declared consumers downstream. It is no upstream query and no complete
  inventory of effects at run time.
- A relation is a pointer with a source, not proof of a call or of behavior. A missing edge proves no absence. Open
  the relevant source span before a claim about behavior or an edit, not every file that came back.
- Retrieval reads only. Never create a graph, extract links, index a store, migrate a database or install a runtime
  to make it available.

## Command

`mir relations query` and `mir relations bundle`, where `mir` is the account console on the PATH; a project of the
Project Agent Kit starts the same console with `scripts/mir.sh`. Name the project with `--root`, from
its root `--root .`. Do not take `uv run mir` or `.venv/bin/mir`: a program of the project with that name can be
another or an older one.

For the YAML graph the tool `relations_query` of the server `mir-mcp` reads the same relations, but not
the memory. When `mir relations query --help` shows no `--memory`, or the relation source is missing, use
ordinary search.

When identity, relation or status meaning affects the task, apply `mir-core:ontology` using the project-owned mapping.
Prefer an adapter of the repository when it covers the relation. The portable reader knows `implementation`,
`verification`, `impact` and `dependencies`: read [its reference](references/selective-relations.md) before the first
use, and [the memory reference](references/memory-relations.md) for `--memory` or for an authorized task that writes
relations into an existing Mir memory.
