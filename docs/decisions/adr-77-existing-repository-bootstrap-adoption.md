---
title: Preservation-First Existing-Repository Bootstrap Adoption
status: accepted
date: 2026-08-07
updated: 2026-12-25
amended_by: [adr-92]
---

# ADR-77 — Preservation-First Existing-Repository Bootstrap Adoption

## Context

A mature repository has its own policy, archives and specification. A tool that creates files as for a
new project can overwrite them. The repository still needs honest evidence that its controls work.

## Decision

An existing repository joins Mir Central with `mir-init`
([ADR-92](adr-92-central-platform-account-delivery.md)), and the receipt that `mir-init apply` issues
needs no manifest. This record governs `mir bootstrap-adoption`, the command for a repository that keeps
its own manifest `config/bootstrap-adoption.json`.

### 1. Preservation

- The command reads the manifest and checks. It writes only with `--apply`, and then only the local
  receipt `.mir/bootstrap-receipt.json` and the optional program of section 5, after every check passed.
- It installs or changes no hook, profile, archive, memory or specification. Memory is opened read-only.
- A failed run leaves the receipt before it byte for byte.

### 2. Manifest

The manifest names the repository and the exact Mir Yoke commit and is tracked. It lists seven surfaces:
`bootstrap_start_gate`, `project_profile`, `identity_finalize`, `managed_python_launcher`,
`content_onboarding`, `memory_acceptance` and `phase2_spec`. Each has one disposition:

| Disposition | Meaning |
|---|---|
| `applied` | the Mir control is present |
| `repository_owned` | the repository's own machinery does the work |
| `not_applicable` | only for content onboarding in a repository without content work |
| `exception` | a deviation with reason, blockers and evidence |

An exception can lead to a ready receipt, so that a mature repository is not frozen. The receipt repeats
it, and nobody may present it as a control that works.

The repository type decides when the type and the overlay differ. `[execution].non_code_profile` is no
identity.

### 3. Evidence

- For `applied` and `repository_owned` the command checks the start gate, the runtime wiring, the Python
  launcher, the content classes and real FTS hits in the existing archives.
- For the specification it parses the repository's own files. Coverage, ready items, open gaps and the
  five review dimensions have to equal the claims of the manifest: four layers with a positive total, no
  open item, no open gap, and evidence for each review dimension.
- The receipt holds the SHA-256 of the manifest and of every evidence path. Of `.claude/settings.json`
  only the `hooks` object counts, so a changed preference ends nothing. The older digest of the whole
  file stays valid.

### 4. The gate and its repair

At each session start and before each change the gate compares the commit, the manifest, the list of
evidence and the live digests. A missing, added, changed, doubled, absolute or climbing path ends the
readiness.

While the gate is closed it allows edits of the manifest, the content onboarding, the specification and
the declared evidence. It recognizes whole command forms. Compound commands, redirections, substitutions,
test and lint runners and the deletion of the manifest stay refused.

An invalid receipt must not prevent its own repair. The agent may create one detached worktree with
`git worktree add --detach`. The gate takes the commit from the manifest and requires the official `origin`
of Mir Yoke, a target that does not exist yet in the owner's temporary folder, and a name made of the first
twelve characters of the commit. Checkout hooks, fsmonitor, filter drivers, external attributes,
replacement objects and lazy fetches are off or end the command. The adoption then runs only from a source
checkout without changes. Fetch, force, branch changes and compound commands stay refused. The agent does this, not the operator.

### 5. Native evaluator

A passing `--apply` may install `.mir/bin/bootstrap-gate` after it checked source, size and SHA-256. The
receipt records path and digest. `--native-evaluator PATH` takes a local build, and its digest is local
evidence only. The program answers only for a ready adoption and only while its digest matches. Without a
pin, and with `MIR_NATIVE_HOOKS=0`, the shell answers. Dry runs and failed runs install nothing.

## Consequences

The manifest and its evidence belong to the repository and are committed. The receipt stays local.
Exceptions are visible debt in every new receipt.

Earlier wording: [the text before 2026-12-25](../_archive/decisions/adr-77-existing-repository-bootstrap-adoption-2026-12-25-historical.md).
