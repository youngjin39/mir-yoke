# Mir Yoke Supported-Surface Architecture

## Product boundary

Mir Yoke is the Harness-managed central capability supply system for independently owned
repositories. It versions and distributes generic sources through a public template, agent-guided
recipe, optional installed CLI, portable plugin provider, and reference corpus. Mir Harness owns
management direction, reuse decisions, verification, and authorized delivery coordination. Yoke is
not a universal installer, target composer, agent runtime, service, or control plane; it has no
provider runtime and no standing authority over consumer repositories. Consumers retain their
goals, data, local policy, adapters, and execution.

`starter/` is the only fixed consumer payload. The Project Agent Kit recipe is guidance read by the
target's active AI; it never becomes a provider-side target writer. The installed `mir` CLI is a
separate operator-selected surface and never becomes an implicit recipe dependency.

## Supported flows

### Minimal adoption

1. The active AI inspects an existing target and its instructions without mutation.
2. It identifies purpose, paths, authority, protected surfaces, and real checks.
3. It merges, renames, or skips Starter material without overwriting repository-owned work.
4. It verifies the local diff with the target's own checks.

### New Project Agent Kit

1. The target AI proves one explicit target is empty and outside an existing Git worktree.
2. It reads the published recipe and Mir Yoke revision as read-only reference.
3. It creates project-owned intent, a bounded common harness, required local SQLite+FTS5 memory,
   runtime entrypoints, reviewer sources, generated Codex parity, a machine-readable toolchain
   foundation, and real lint/build/test verification.
4. Only when the target prompt explicitly grants Git initialization and commit authority, it
   initializes Git after verification, installs the tracked pre-commit hook and creates one verified initial commit.
5. It stops before product planning or implementation.

The target agent owns every write. The generated repository owns its harness, tracked durable
memory sources, and rebuildable local database. It receives no copy of the Mir package or CLI
source. Its thin project-owned wrapper executes the exact recorded provider revision with all
runtime state confined below ignored `.mir/`. Mir Yoke stores no target path, plan, receipt, or
adopter state for this recipe.

### Optional installed CLI

An owner may separately install the v0.8-compatible public `mir` command set from an immutable
release. This host-global operator tool is distinct from the Kit's thin revision-pinned wrapper.
It supplies explicit bootstrap, memory, capability, context, execution, hook, and verification
operations. Installation is not authorization: read-only commands remain read-only, and every
mutation requires the user's explicit target and operation. The CLI starts no standing provider
process and exposes no `yoke` composer.

### Central opt-in and conversion

`mir-init plan` (read-only) and `mir-init apply` work on one operator-selected repository
([entry point](native/handoff-packet/src/mir_init.rs)): they opt it in to plugin delivery or
convert a recognized Project Agent Kit. The repository declares the jobs it takes in
`<project>/harness/project-hooks.json` (schema version 4, `"delivery": "plugin"`): nine project jobs and
three side jobs (guard, session start, pre-merge gate) registered in the
[plugin hooks file](plugins/mir-lifecycle-hooks/hooks/hooks.json). Excepted jobs, adapters and
policy stay with the repository. A repository kind (one of the five
[kind files](config/repo-kinds/)) is recorded in `<project>/harness/project-kind.json` and sets plugin
switches. After a conversion, `apply` writes the `central_form` receipt
`.mir/bootstrap-receipt.json` for an eligible target
([writer](native/handoff-packet/src/central_receipt.rs)). Components, invariants and scenarios
are in the [central init architecture](docs/architecture/central-init/); commands and refusals
are in the [`mir-init` guide](docs/operations/mir-init.md).

## Modules

- **Starter** — `starter/` provides the four-file minimum contract.
- **Recipe** — `recipes/project-agent-kit/` defines the greenfield user journey and gates.
- **Optional CLI** — `src/mir/` supplies the installed v0.8-compatible operator surface without
  becoming a Project Agent Kit payload.
- **Plugin provider** — `plugins/` and marketplace manifests publish three role-oriented,
  skills-only packages plus the `mir-lifecycle-hooks` package (the read-only common hook and the
  declared project jobs above). All four are shared by Claude and Codex. The separate, read-only
  stdio `mir-mcp` package has schema-5 admission under ADR-91 and requires explicit selection, an
  exact human digest acknowledgement and MCP-specific runtime evidence. No capability Profile
  selects it; marketplace presence does not select it. Account registration requires explicit
  `mir capability sync --mcp --apply`; the five repository kinds switch it on per repository
  (ADR-89 section 2.2 amendment). Project-coupled hooks and MCP configuration still require
  repository-owned adapters.
  Version 0.9.1 adds the on-demand
  `mir-core:selective-relations` SRR skill, with pointers from `mir-code:bluebricks` and
  `mir-content:knowledge` when a bounded question has declared typed relationship evidence. It does
  not guarantee token savings, require per-repository database migration, or generate graphs.
- **Capability management** — `config/capability-sources.json` selects commit-pinned plugins,
  Claude command sources with Codex skill equivalents, and target-local hook
  and MCP integration boundaries. The four packs explicitly select zero common roles. Projects own local roles and mirrors.
  Explicit sync copies and locks only selected commands;
  it never copies target hook or MCP policy. The separately selected `mir-mcp` package uses the
  admitted plugin registration path under ADR-91, without merging target-owned MCP settings.
- **User runtime distribution** — `scripts/install_user_runtime_agents.py` separately installs the
  reviewed Claude-command allowlist into explicitly named user homes. It defaults to a
  dry run, refuses unmanaged divergence, and records exact source and target digests. Repository
  definitions retain precedence.
- **Executor common source** — `tools/mir_executor/` is a common runtime with an optional local
  hook adapter; `config/mir-executor-common.json` lists its files and explicit sync/drift checks
  are in `docs/operations/mir-executor-sync.md`. Routing reads the
  [global settings](docs/operations/mir-init.md#global-settings) of the account first, then the Mir
  Harness-deployed `config/model-routing.lock.json`; sync acts only on an explicit target and writes
  neither policy file.
- **Upgrade guide** — `docs/operations/harness-engineering-upgrade.md` routes existing repositories
  through selective, target-owned harness improvements without creating another payload.
- **Maintenance** — tests, classification, sanitization, generated checks, and the clean-room
  observer validate Mir Yoke without becoming a target installer.
- **Reference corpus** — retained source, tools, examples, specifications, history, and the inert
  ADR-82 advanced-composition templates remain inspectable without active-command claims. The
  centralization-era harness phase corpus is historical and not current operational guidance.

Dependencies point from the recipe to Starter concepts and its project-owned common harness and
memory contract. No plugin, installed CLI, reference implementation, or historical decision can
become a target prerequisite by presence alone.

## Source of truth and generation

For identity, relation or status meaning, use `mir-core:ontology` and the task-relevant entries in
[the project ontology mapping](.mir/ontology-map.json), which indexes definitions without replacing them.

The [decision index](docs/decisions/INDEX.md) records authority and the complete ADR register.
The [specification tree](spec/STATE.md) is a completed historical v0.8 automation snapshot;
ADR-83 defines current support. Maintainer work uses the single active
[`tasks/plan.md`](tasks/plan.md) cursor and archives completed evidence in
[`tasks/change_log.md`](tasks/change_log.md).

Mir Yoke authors its root contract in `CLAUDE.md` and regenerates `AGENTS.md` and Codex surfaces.
Agents use Claude Markdown as their source and generated Codex TOML as their projection. They may
be delivered as project files by capability sync or as separate user-level files by the explicit
runtime installer. Claude commands use the same two delivery scopes, while Codex resolves each
mapped workflow through an existing namespaced plugin skill instead of a duplicate command wrapper.
The Project Agent Kit establishes an equivalent one-way Claude-to-Codex generator inside each new
target for repository-unique reviewer surfaces. Generated files are checked, never hand-edited.

## Data and deployment

The Starter stores no runtime data. A Project Agent Kit target owns tracked durable memory sources
and a rebuildable local SQLite+FTS5 database; these are target data, not provider state. Optional
plugins and the CLI are installed into the operator's host. Generated targets are independent
repositories; source revision is provenance only, and template version lag is not drift.

## Verification

`tests/test_project_agent_kit.py` pins prompt routing, target ownership, common harness, required
memory, reviewer, pre-commit, Git, and no-composer boundaries. `tests/test_minimal_starter.py` pins
the four-file core, and `tests/test_installed_cli.py` proves the CLI runs outside the source tree.
Plugin tests, classification, sanitization, generated parity, Ruff, and the full regression protect
shared and release-sensitive surfaces. The real-CLI plugin probe also validates identical installed
plugin and skill digests from two non-provider working directories. Tag validation does not claim a generated-repository runtime
run; after publication, the owner performs separate Claude and Codex acceptance and may validate
the resulting bounded evidence with the retained verifier.
