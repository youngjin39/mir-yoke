<!-- GENERATED FILE: edit CLAUDE.md and rerun scripts/generate_codex_derivatives.sh -->

# Mir Yoke — Harness-Managed Central Capability Supply Contract

Mir Yoke is the Harness-managed central capability supply system for independently owned repositories.
It supplies Mir Central: public, not an agent runtime, with no standing authority over consumers.

## Outcome and completion

- Mir Harness owns direction, reuse decisions, verification and authorized delivery. Yoke owns shared sources, plugins, common commands, `mir-init`, the console, versioned delivery and compatibility evidence.
- Consumers own goals, data, local policy, adapters, execution and every result. No channel is required.

## Sources

- ADR-92 owns delivery: one install per account, `mir-init`, and the project's `harness/project-hooks.json`. Guides: `docs/operations/new-machine-setup.md`, `docs/operations/mir-init.md`.
- `docs/decisions/INDEX.md` names the decisions in force; ADR-86 owns purpose and management. `docs/_archive/` governs nothing.
- `plugins/` owns common skills, hooks and `mir-mcp`; `config/capability-sources.json` pins runtime selection. `native/` and `src/mir/` own the console, which acts only on an explicit target and operation.
- `starter/` is the way without an install. `recipes/project-agent-kit/` creates a project with its own SQLite+FTS5 memory in an empty directory; its wrapper runs the exact provider revision below ignored `.mir/`.
- `config/template-assets.json` classifies assets; `.mir/repo-profile.toml` owns local boundaries; `ARCHITECTURE.md` describes the flows; `.mir/ontology-map.json` indexes meaning (`mir-core:ontology`).
- Sub-agent model/effort: the project's own `routes` in the generated `config/model-routing.lock.json` (never edit it), then the account's global settings, then the lock's copy of them.

## Authority and safety

- Mir Harness may manage Yoke directly within current user authority; `.mir/capability-lock.json` is managed, not protected. This grants no consumer authority.
- Get explicit direction before destructive actions, credentials, consumer writes, commits, pushes, tags, releases or material scope growth. Each destructive action needs its own.
- Preserve unrelated local changes; public material and artifacts stay generic, English and sanitized; user-facing language follows the user.
- Yoke never discovers consumers. Installing `mir` grants no authority.
- The Kit may initialize target-local Git and make one commit only when the target prompt explicitly grants it.
- Plugins are optional; local skills never shadow them. Yoke delivers no common roles; projects own roles and mirrors. Claude commands use project sync or the user-runtime installer.
- `mir-mcp` is opt-in (ADR-91). A changed byte of a hook or MCP package needs a new approval (ADR-88). A project's own hook and MCP policy stays in the project.
- Edit canonical sources first; regenerate every `AGENTS.md` and `.codex/`.

## Execution and evidence

- Work directly on bounded changes; delegation and review follow `runtime-continuity`.
- Finish when affected supported-surface contracts, generated parity and smallest relevant checks pass; broaden for maintainer code or release coupling only.
- Rules for a change: `CONTRIBUTING.md`; plan, handoff, goal: `tasks/plan.md`.
- Checks: `uv run pytest`, `uv run ruff check`, `scripts/verify_codex_sync.py`; surface/ontology: `docs/operations/ontology-verification.md`.
- Cross-project: `python3 scripts/mir_ontology.py mk query "<q>" --soft`; cited evidence, not authority; else go on locally; children get the parent's excerpts only.
- Declared code relations: `docs/knowledge/srr-code-relations.md` with `mir-core:selective-relations`.

## Role policy (template summary)
