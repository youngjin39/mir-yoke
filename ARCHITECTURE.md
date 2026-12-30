# Mir Yoke Architecture

Mir Yoke is the supply of Mir Central: the Harness-managed central capability supply system for
independently owned repositories. It is public. It is not an agent runtime: it has no provider
runtime, starts nothing by itself and has no standing authority over a consumer repository.

The detailed architecture of the main flow, with a code pointer for each statement, is in
[`docs/architecture/central-init/`](docs/architecture/central-init/). Read there in this order:
[terms](docs/architecture/central-init/domain-model.md),
[parts and files](docs/architecture/central-init/components-and-data.md),
[flows and invariants](docs/architecture/central-init/flows-and-invariants.md),
[scenarios](docs/architecture/central-init/scenarios.md).

## Who owns what

| Owner | Owns |
|---|---|
| Mir Harness | Direction, reuse decisions, verification and the delivery of a release. |
| Mir Yoke | The shared sources, the plugins and their versions, and the evidence that they work. |
| The account on a computer | The installed release, the global settings file and the marketplace registrations. |
| A project | Its goals, data, policy, declaration, adapters, roles and checks. |

## The main flow

1. **Release.** `config/capability-sources.json` names the plugins, commands and packs.
   `.mir/capability-lock.json` pins the source commit, the digest of each plugin tree and one
   binary per target. A changed byte needs a new approval.
2. **Account install.** The capability manager materializes the pinned release in the capability home,
   registers the plugins at user scope in Claude Code and Codex, and publishes the place of the
   `mir` console. The [setup guide](docs/operations/new-machine-setup.md) has the steps.
3. **Opt-in.** `mir-init plan` classifies one named repository and writes nothing. `mir-init apply`
   writes the declaration, removes the older copies that it recognizes by their bytes and issues a
   local receipt. A copy that it does not recognize makes it refuse, with the reason.
4. **Session.** The plugin's hooks run in every project. Without a valid declaration a project job
   does nothing and says nothing. With one, the job runs with the project's own values.
5. **Update.** A new release replaces the installed one. No tracked file of a project changes.

## Parts

- **Entry command**: [`native/handoff-packet/src/mir_init.rs`](native/handoff-packet/src/mir_init.rs)
  with its planner. The kinds of repository are data in [`config/repo-kinds/`](config/repo-kinds/).
- **Hooks**: [`hooks.json`](plugins/mir-lifecycle-hooks/hooks/hooks.json) registers the four common
  events, nine project jobs and four side jobs: the guard, the session start, the merge gate and
  the closing check.
  `project-hooks` runs the jobs. `guard-launcher` runs the guard under a time limit.
- **Skills**: `mir-core`, `mir-code` and `mir-content` under [`plugins/`](plugins/), one tree for both
  CLIs. A skill loads from its own package and needs no file of this repository.
- **MCP server**: [`native/mir-mcp/`](native/mir-mcp/) and [`plugins/mir-mcp/`](plugins/mir-mcp/), five
  read-only tools over stdio.
- **Console**: `mir` is a native program on every system, delivered with the lifecycle plugin. The Python
  package in [`src/mir/`](src/mir/) is the older console, for a repository that installs from a checkout. For
  `mir capability` it starts the native console wherever it pins one for the system.
- **Executor**: `mir executor` runs Codex once for a ledger entry, through `codex app-server`, and keeps
  the job registry. [Its guide](docs/operations/mir-executor-sync.md) also says where the delegation mode is set.
- **Mirrors for Codex**: a project authors its instructions and roles for Claude Code, and
  `mir generate-derivatives` writes the Codex form. The [rules for role mirrors](docs/operations/role-projection.md)
  say which file belongs to whom.
- **Memory**: SQLite with FTS5 in the project's `.mir/`, built from tracked Markdown. Vectors are
  optional. The [upgrade guide](docs/operations/harness-engineering-upgrade.md) explains it.
- **Terms**: [`.mir/ontology-map.json`](.mir/ontology-map.json) maps this repository's words to the
  common contract of `mir-core:ontology`.
- **Forms**: [`recipes/project-agent-kit/`](recipes/project-agent-kit/) holds the record form that
  `mir-init` reads and the recipe for a new project; [`templates/common-harness/`](templates/common-harness/)
  holds the files by which older copies are recognized;
  [`templates/account-profile/`](templates/account-profile/) is an example for `mir-init account`. [`starter/`](starter/) is the four-file way
  without an install.

## Rules that hold everywhere

- A write needs a named project and a named operation. Reading, planning and checking write nothing.
- The declaration is read from the project's `harness` folder only as a regular file of at most 65,536
  bytes; a link at either place counts as no opt-in.
- A hook that cannot run lets the call go on, except where the delegation check refuses it.
- An apply proves the bytes it replaces, refuses links and leaves unrecognized content alone.
- Shared code is approved once per release, by a person who saw the exact bytes.
- A digest proves which bytes are there. It proves no activation and grants no authority.
- No inventory, version, score, difference or older decision gives authority over a project.
- New programs are written in Rust. Python stays where the console and the capability manager need it.
- Generated files are regenerated, not edited: `AGENTS.md`, `.codex/`, `docs/memory-map.md`,
  `tasks/lessons.md` and `config/adopter-payload.json`.
- Every tracked file has one class in `config/template-assets.json`.

## Where the truth is

| Question | Source |
|---|---|
| What is decided | [Decision index](docs/decisions/INDEX.md), ADR-92 first |
| What a command does | The [`mir-init` guide](docs/operations/mir-init.md) and `mir <command> --help` |
| What a release changed | [Changelog](CHANGELOG.md) and [migration guide](MIGRATION.md) |
| What is worked on | [`tasks/plan.md`](tasks/plan.md); evidence in [`tasks/change_log.md`](tasks/change_log.md) |
| What no longer applies | [`docs/_archive/`](docs/_archive/README.md) |

## Verification

`uv run pytest` runs the Python gate, `cargo test` in `native/handoff-packet` and `native/mir-mcp` the
native one, and `mir check docs` checks the paths and decisions that the documents name.
`scripts/verify_release_readiness.py` checks a release candidate, and
`scripts/verify_plugin_cli_activation.py` installs the plugins into isolated homes of both CLIs. A
green source check proves no installed host: activation is observed in a new session of each CLI.
