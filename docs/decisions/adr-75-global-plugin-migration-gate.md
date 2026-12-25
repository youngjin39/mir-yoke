---
title: Global Plugin Migration Gate for Existing Repositories
status: accepted
date: 2026-08-07
updated: 2026-12-25
amended_by: [adr-89, adr-92]
---

# ADR-75 — Global Plugin Migration Gate for Existing Repositories

## Context

A plugin at user scope is visible to every repository that the account opens. A repository can already
hold a raw skill of the same name. That copy may be old common work, a wanted variant or the source
itself, and equal bytes do not tell which one it is.

## Decision

Before the first activation on a host, the operator completes four steps:

1. **Inventory.** List every repository that the account opens and report skills of the same name in
   `.claude/skills` and `.agents/skills`. This step reads only. The name counts, not the content.
2. **Disposition.** The owner of each repository chooses `adopt_global`, `rename_local` or
   `local_authority_exception` for each collision. `adopt_global` removes the raw copy only when a backup
   or a commit exists.
3. **Activation.** One canary repository applies the provider when no collision is open. A failed or
   incomplete inventory blocks the whole account.
4. **Proof.** New sessions of Claude Code and Codex record the skills and hooks that they show. The
   session ID comes from the CLI. The names are an observation of the operator, not a signed statement.

Mir Yoke searches no neighbouring repository by itself. The operator or a control plane brings the list.
No command deletes, renames, commits or pushes repository content by itself.

A rollback turns the provider off before a raw skill of the same name comes back.

After the first activation a project needs no step of its own for a new release
([ADR-92](adr-92-central-platform-account-delivery.md)). The commands are in
[Account plugins](../operations/global-plugin-migration.md).

## Rejected alternatives

- Activate first and repair collisions when they appear: a session could load both instructions.
- Delete local skills with equal bytes: equality does not prove who owns them.

Earlier wording: [the text before 2026-12-25](../_archive/decisions/adr-75-global-plugin-migration-gate-2026-12-25-historical.md).
