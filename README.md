# Mir Yoke

**The supply of Mir Central: a Harness-managed central capability supply system for independently
owned repositories.**

Mir Yoke is public. It is versioned source files and the plugins, commands and programs built from
them. It is not an agent runtime, not a service and not a control plane, and it has no standing
authority over a repository that uses it.

## How Mir Central works

| Part | What it does |
|---|---|
| Mir Harness | The control plane. It decides direction, policy and releases, and delivers a release to a computer. |
| Mir Yoke | The supply: `mir-init`, the account plugins, the `mir` console and the MCP server `mir-mcp`. |
| A computer | Holds one installed release. An update there reaches every project on it from the next session on. |
| A project | Holds its declaration and its own settings, and no copy of the shared code. |

One file in the home of the account holds the values that all projects share: the delegation mode,
the models, the routes and the limits
([Global settings](docs/operations/mir-init.md#global-settings)).

A project says what it takes in four files. Only the first one is needed:

| File in the project's `harness` folder | What it says |
|---|---|
| `project-hooks.json` | The project takes its hook jobs from the account plugin, with the jobs it keeps for itself. |
| `project-kind.json` | The [kind of repository](docs/operations/mir-init.md#repository-kinds): `app`, `documents`, `consultation`, `pipeline` or `operations`. |
| `project-policy.json` | The [project's own values](docs/operations/mir-init.md#a-projects-own-values) where they differ from the shared ones. |
| `project-tests.json` | The [checks](docs/operations/mir-init.md#declare-project-tests) that `mir test` may run. |

## Start

1. **Install once per computer.** The [setup guide](docs/operations/new-machine-setup.md) shows what
   is installed, what must be reviewed first and how to check the result in both CLIs. Nothing is
   written to a home folder before the owner of the computer agrees.
   Cloning or pulling Yoke never installs anything by itself.
2. **Bring a project in.** The lifecycle plugin ships the command `mir-init`.

   ```bash
   mir-init plan <target>
   mir-init apply <target>
   ```

   `plan` writes nothing. It says whether the folder is `empty`, `existing`, `adopted` or `blocked`
   and lists each operation or the reason for a refusal. `apply` works at a Git root and carries out
   that plan. The [`mir-init` guide](docs/operations/mir-init.md) describes every case.
3. **Update the computer, not the project.** A new release changes no tracked file of a project for
   the parts that the account delivers.

### A new project with a full foundation

For an empty Git repository, `mir-init` writes the declaration and an ignore file and stops there. The
[Project Agent Kit recipe](recipes/project-agent-kit/README.md) is for an agent that should also
write the project's brief, its contract for both CLIs, a reviewer, memory, real checks and a first
commit. It keeps a record of these files in a form that `mir-init` reads.

### Without an install

[`starter/`](starter/) is the way without an install: four Markdown files that an agent adapts to a
repository. The four-file Starter does not require a CLI, a plugin, a hook, a memory database, a
specification or a sub-agent. Nothing updates it later.

## What the supply contains

| Part | Content |
|---|---|
| `mir-core`, `mir-code`, `mir-content` | Skills for both CLIs: design, verification and governance; code, tests and Rust; knowledge and writing. |
| `mir-lifecycle-hooks` | The common session hooks, the nine jobs a project can take, the guard, the session start and the merge gate, with the programs that run them, among them `mir-init` and on macOS the `mir` console. |
| `mir-mcp` | Five read-only tools over stdio for the project map, handoff pins and declared relations. A repository kind switches it on for a project. |
| Commands for Claude Code | Five short commands. Codex reaches the same work through the skills. |

A project keeps its own roles. Yoke supplies none.

On Linux, WSL and Windows the `mir` console is the Python package of this repository:

```bash
uv tool install --force --link-mode copy \
  "git+https://github.com/youngjin39/mir-yoke.git@v0.18.0"
mir --help
```

An installed console grants no authority. A command that writes needs a named project and a named
operation.

## Systems

macOS comes first: it is where releases are built, installed and proven. Linux and WSL are separate
lanes with their own homes and evidence. Native Windows x64 has builds of the hooks, `mir-init` and
`mir-mcp`; a project in the central form is not proven there, and automated bootstrap is not
supported there.
The [Windows and WSL guide](docs/operations/windows-wsl-reference-adaptation.md) has the details.

An owner with several computers keeps the global settings of both clients in a private profile folder, and
`mir-init account` brings them to each computer: [the same settings everywhere](docs/operations/account-profile.md).

## Boundary

Yoke does not look for repositories, write into one, measure drift, start agents, push, publish or
send messages. Each write in a project happens on the word of its owner, who names the project and
the operation. The project keeps its goals, data, policy, adapters and checks.

## Read on

- [Architecture](ARCHITECTURE.md): the parts and how they fit together.
- [Decisions](docs/decisions/INDEX.md): what is in force, and what is history.
- [Bootstrap](BOOTSTRAP.md): the ways to begin, and recovery of a bootstrap receipt.
- [Harness upgrade guide](docs/operations/harness-engineering-upgrade.md): context, memory and
  embeddings.
- [Migration](MIGRATION.md) and [changelog](CHANGELOG.md): what a release changes.
- [Contributing](CONTRIBUTING.md).

## Work on this repository

```bash
uv sync
uv run pytest
uv run ruff check
uv run python scripts/verify_codex_sync.py
```

[The maintainer plan](tasks/plan.md) says where the current work is recorded.

## License

MIT, see [`LICENSE`](LICENSE).
