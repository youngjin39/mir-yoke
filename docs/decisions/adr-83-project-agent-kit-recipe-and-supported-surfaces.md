---
title: Project Agent Kit Recipe and Supported Surfaces
type: template-adr
created: 2026-08-11
status: accepted
amended: 2026-12-25
amends: [adr-78, adr-81]
supersedes: [adr-82]
schema: docs/templates/_schema/adr.schema.json
---

# ADR-83 — Project Agent Kit Recipe and Supported Surfaces

ADR-86's 2026-09-06 amendment controls the purpose of Mir Yoke and the relationship of Mir Harness,
Mir Yoke and a consumer. ADR-92 controls how the platform reaches a project. This record owns the
Project Agent Kit recipe and the list of supported surfaces.

## 1. Context

`mir-init apply` writes the declaration into an empty Git root and nothing else. A project brief, one
contract for both CLIs, a reviewer, memory, real checks and a verified first commit depend on the
purpose of the project, so an agent has to write them. A fixed payload cannot.

## 2. Decision

### 2.1 Supported surfaces

| Surface | Use |
|---|---|
| Account delivery with `mir-init` (ADR-92) | the ordinary way into Mir Central |
| Project Agent Kit recipe, `recipes/project-agent-kit/` | what an agent adds in one explicit empty directory |
| Starter, `starter/` (ADR-81) | the way without an install: four Markdown files, with no runtime and no memory prerequisite |
| Installed `mir` console | an operator tool of the host |

No surface needs another one, and none gives Mir Yoke authority over a project. An installed console
grants no authority over a target: every use that changes state needs the user's explicit target and
operation.

### 2.2 The recipe

1. The recipe is agent guidance for one explicit empty target. The active agent reads Mir Yoke as
   reference and creates the result under the user's authority over the target.
2. It creates a project brief, a bounded common harness that the project owns,
   required SQLite+FTS5 memory, entrypoints for Claude Code and Codex, a code-review skill with a
   name of its own, a read-only reviewer agent, a parity check of the generated files, the record
   `harness/project-agent-kit.json`, a Git pre-commit gate with real lint, build and test commands,
   and a verified initial commit.
3. It must not copy the full Mir package or CLI source, or the Git history of Mir Yoke. The thin
   wrapper of the project runs the exact recorded provider revision, with its runtime state below the
   ignored `.mir/`.
4. It may create only a toolchain foundation that is neutral to the domain. Product planning and
   implementation are later work.
5. The user's prompt grants bounded authority for the named empty target, a local `git init` and the
   initial commit. A missing Git identity or toolchain, an existing Git boundary, protected scope, or
   a consequential decision that cannot be derived stops the flow before a claim of completion.
6. Claude sources of the project are canonical. A generator in the target writes the Codex files and
   checks parity. Slugs of common plugins are never copied into the target.

The forms of the record and their use are in the
[recipe](../../recipes/project-agent-kit/README.md). `mir-init` reads the record.

### 2.3 Composition stays absent

Product planes, capability packs, the `yoke` commands for build, provider, plan and apply, provider
pins and composer receipts of ADR-82 are not part of the product. Selected files are kept as inert
references under
[`docs/_archive/reference-templates/advanced-composition/`](../_archive/reference-templates/advanced-composition/README.md).

### 2.4 Release evidence

The tag gate runs the release readiness checks of the repository and publishes the GitHub Release. It
does not claim a run in a generated repository. Separate runs with Claude Code and Codex in a
generated repository are post-release owner acceptance. The observer and the verifier validate their
bounded evidence.

## 3. Consequences

- The prompt stays short because the published recipe holds the workflow.
- Every target gets a foundation for its purpose; two targets do not get the same files.
- A target owns the later maintenance of its harness, reviewer, hook and generated files.

## 4. Out of scope

- Product planning, feature work, a remote, a push, a release or a deployment.
- Rebuilding an existing repository. `mir-init` converts it, and it keeps the project's own files.
- Discovery of targets, rollout, state across consumers, or drift enforcement by Mir Yoke.

## 5. Verification

- `tests/test_project_agent_kit*.py` hold the confinement to the target, the ownership of the files,
  the read-only reviewer, the real commands, the hook installation, the conditions of the first
  commit and the planning stop.
- `tests/test_minimal_starter.py` holds the four files of the Starter.
- `tests/test_advanced_reference_templates.py` holds that no composition surface is active.
- `scripts/observe_project_agent_kit.py` proves that the target was empty, runs the declared checks,
  mutates every declared surface, and publishes only sanitized bounded evidence.
