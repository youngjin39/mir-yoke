---
title: Harness Upgrade Guidance and Runtime Hygiene
type: template-adr
created: 2026-08-28
updated: 2026-12-25
status: accepted
amends: [adr-74, adr-83]
amended_by: [adr-85]
schema: docs/templates/_schema/adr.schema.json
---

# ADR-84 — Harness Upgrade Guidance and Runtime Hygiene

ADR-86's 2026-09-06 amendment controls the purpose of Mir Yoke and its relation to Mir Harness and the
projects. This record gives no authority over a project.

## 1. Context

An owner who improves an existing harness needs one guide that follows the topics. The console and the
generated files need rules, so that a session gets current and safe material and no file overrides the
operator.

## 2. Decision

### 2.1 One upgrade guide

[Harness upgrade guide](../operations/harness-engineering-upgrade.md) is the reference for an owner. It
sorts by concern, names sources and checks and says when to leave something out. It writes nothing, and
the archive is no part of it.

### 2.2 Context and memory

- `mir context pull` joins active facts with current document passages. `--history` widens both.
- A fact that looks like an instruction to override, a request for credentials, a credential or a role tag
  is held back. The notice names the ID of the fact and never its text.
- A shown fact keeps its subject and the IDs of its sources. Facts have a limit of 2,048 bytes, passages
  one of 6,144 bytes, and a cut is marked.
- Documents with the status `superseded`, `deprecated`, `rejected`, `archived` or `historical`, and those
  with `source: mirrored-summary`, count as history. A project adds patterns with `historical_glob`.
- A new classification changes the metadata only. It neither deletes nor computes an embedding.
- Tracked Markdown is the source, and SQLite is an index that can be built again.

### 2.3 Embeddings

- Vectors are off by default ([ADR-74](adr-74-portable-bootstrap-capability-sources-and-memory.md)).
- `mir context sync` never fills missing vectors silently. `--reindex-missing-vectors` does it, stops when
  embeddings or `sqlite-vec` are missing, reports `vector_coverage=<indexed>/<eligible>` and ends with an
  error when an archive stays incomplete. Each document is one transaction, so a second run continues.
- The operator writes the complete fingerprint of the encoder. The table stores it and refuses another one
  before a vector is written or compared.
- The vector table has 1024 dimensions, and the configuration refuses any other number.
- A changed model, runtime, quantization, normalization, pooling or instruction needs a new index. Filling
  missing vectors is no migration ([Embeddings](../operations/embedding-lifecycle-operations.md)).

### 2.4 Generated runtime files

- Hook adapters read the patch of Codex `apply_patch` from `tool_input.command` first and accept the older
  fields after it.
- The generated root configuration for Codex sets no `sandbox_mode`, `sandbox_workspace_write` or
  `default_permissions`. Agents that write inherit the operator's choice. Read-only roles keep
  `sandbox_mode = "read-only"`. ADR-85 supersedes the part on concurrency and native agents.
- A hook of a project enforces nothing before the user trusts the project and the current hash of the hook.
- `StopFailure` exists in Claude Code only. `SessionEnd` has a limit of three seconds in Codex.

### 2.5 Amendment of 2026-09-24

`UserPromptSubmit` runs in both CLIs. The hook of a project reads the prompt and prints at most one hint
for a search. It searches nothing, calls no network, writes nothing and never blocks.

### 2.6 No umbrella skill

The upgrade has no skill of its own. The existing skills cover its steps, and the guide names them.

## 3. Out of scope

- Observation of a fleet, drift enforcement, daemons and notifications.
- A larger Starter, or console source in a project.
- Several embedding models side by side, automatic model migration and a shared vector service.

## 4. Verification

`tests/test_adr53_phase3b_context_cli.py` and the tests of the native crate hold the rules of `mir context`.
`tests/test_codex_derivation_script.py` holds the generated configuration.

Earlier wording, with the exclusion of `UserPromptSubmit` that held before 2026-09-24:
[the text before 2026-12-25](../_archive/decisions/adr-84-harness-upgrade-guidance-and-runtime-hygiene-2026-12-25-historical.md).
