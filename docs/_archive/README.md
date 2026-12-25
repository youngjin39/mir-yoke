# docs/_archive — Cold Historical Records

This subtree holds records that are no longer current authority — retired
decisions and retired engineering documents. It exists so the live `docs/` tree
carries only what governs today, while the full text of a retired record stays
retrievable in version control.

## What is here

Measured 2026-10-01: 95 archived documents.

- `decisions/` — 21 retired decision records.
- `harness-engineering/` — 74 retired engineering documents: phase specifications,
  application runbooks, and the template-repo guides, mirroring their original
  layout under `docs/harness-engineering/`.

Every file is named `<original-slug>-historical.md`, and every one is reachable
from a compact pointer left at the document's original live path — under
`docs/decisions/` for the first group and `docs/harness-engineering/**` for the
second.

## Why a pointer stays behind

Removing a document outright breaks every reference to it — agent surfaces,
runtime docstrings, other decisions, and the release manifest all cite these
paths. A pointer at the original path keeps those references resolving while the
retired body leaves the live corpus. Mir Harness established this pattern and
enforces it byte-wise; this tree ports it.

## Status values

An archived record keeps the status its authority repository assigned it:
`superseded` when a later decision replaced it, `archived` when it was retired
without a direct successor. A mirrored reference stub carries the same value as the
Mir Harness counterpart it mirrors, not the value it held while it incorrectly
claimed to be current.

## Properties

- **Reversible**: every file arrived through `git mv`, so history is preserved.
- **Not consumer payload**: `config/template-assets.json` classifies this tree as
  `historical`, which `config/adopter-boundary.json` lists in
  `remove_classifications`. Adopters never receive it.
- **Ledger-tracked**: `INDEX.md` records one append-only row per archived item,
  and it is complete — 95 rows for 95 documents, verified in both directions.

## Centralization decisions

Mir Yoke once carried fleet concepts that are not part of its product (ADR-78). Their records are
history, not operating instructions, release gates or permission grants:

- ADR-26: rollout and share pipeline
- ADR-27: back-propagation
- ADR-48: central fleet management and direct apply
- ADR-52: fleet administration and writes across repositories
- ADR-54: fleet parity manifest anchored to the template

The phase and application documents under `harness-engineering/` belong to the same period. Git
history is the source for removed programs.

Do not add new working documents here. Write them under the live `docs/` tree;
they arrive here only once retired and recorded in the ledger.
