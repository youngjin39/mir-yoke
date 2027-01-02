# Mir Yoke

**The supply of Mir Central: a Harness-managed central capability supply system for independently
owned repositories.**

Mir Yoke is public. It is versioned source files and the plugins, commands and programs built from
them. It is not an agent runtime, not a service and not a control plane, and it has no standing
authority over a repository that uses it.

## Give this address to your agent

Open the folder of your project with Claude Code or Codex. An empty folder is fine. Then write:

> Apply https://github.com/youngjin39/mir-yoke to this folder and make the first commit.
> The project is for: (one or two sentences).

### If you are the agent

Read what you need here over the web or from a copy outside the folder. Never clone into it.

1. **Ask the computer.** Run `mir init guide .` in the folder. It writes nothing. Where `mir` has no
   `init`, look for the program `mir-init` in the `bin` folder of the installed `mir-lifecycle-hooks`
   plugin, and use its name in the commands below.
   Without either one, or when it knows no `guide`, this computer has no current Mir Yoke. Say so, let the
   user choose, and write nothing before the answer:
   - *Install it for the account.* [One command](#install) shows its plan and then installs, on every
     [system](#systems). Then start again here.
   - *Without an install.* Run `git init .` where there is no repository, and go to step 3. The project gets
     the texts of [`starter/`](starter/) and no hook, and nothing updates them later.
2. **Do what the guide says under "Next".** For an empty folder that is `git init .` and
   `mir init apply .`. Take the [full foundation](#a-new-project-with-a-full-foundation) instead only when
   the user names it: a brief, memory, a reviewer and checks. For a folder with content, show the user the
   plan before `apply`.
3. **Give the project its words.** `apply` writes no instructions. Where the guide found none, write a short
   `HARNESS.md` from what the user said, after the [pattern](starter/HARNESS.md), and `CLAUDE.md` and
   `AGENTS.md` that lead to it. Keep the general rules of the pattern, and leave out each line about a file
   that the folder does not have. List what is not decided yet, such as the language and the check
   command, instead of inventing it. Ask when the purpose is missing.
4. **Check and hand over.** After an `apply`, `mir init plan .` must say `conversion: converted`. Commit only if
   the user asked for it. Say what was written, what is still open, and that a new session reads it.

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

## Install

You need Git, Claude Code and Codex, signed in, and nothing else: no Python, no uv, no Rust. On Linux, WSL
included, the system needs glibc 2.34 or newer, as Ubuntu 22.04 and Debian 12 have it.

```bash
curl -fsSLO https://github.com/youngjin39/mir-yoke/releases/latest/download/install.sh
bash install.sh
```

On Windows the same script runs in the Bash of [Git for Windows](https://gitforwindows.org). In PowerShell:

```powershell
curl.exe -fsSLO https://github.com/youngjin39/mir-yoke/releases/latest/download/install.sh
& "$env:ProgramFiles\Git\bin\bash.exe" install.sh
```

[Another place of Git](docs/operations/new-machine-setup.md#on-windows). A plain `bash` in PowerShell can be WSL, a Linux of its own.

The [script](scripts/install-account.sh) belongs to one release and is short enough to read first. It
downloads one archive of that release, compares it with the digest in `SHA256SUMS`, shows the plan and
waits for your `yes`. An agent gets the plan and a value; it shows you the plan and uses the value only
after your yes. The digest finds a damaged or mixed download. It is no signature.

```bash
bash install.sh profile <folder>   # then, when you have one: your own global settings
bash install.sh back               # the way back
bash install.sh --replace          # in place of an earlier Mir Yoke, with a way back
```

A newer release has a script of its own that renews the installation.
[More about it](docs/operations/new-machine-setup.md#one-command).

## Start

1. **Install once per computer.** Use the command above. The
   [setup guide](docs/operations/new-machine-setup.md) shows what
   is installed, what must be reviewed first and how to check the result in both CLIs. Nothing is
   written to a home folder before the owner of the computer agrees.
   Cloning or pulling Yoke never installs anything by itself.
2. **Bring a project in.** Run `mir-init guide <target>`, a command of the lifecycle plugin. It writes
   nothing and says which case the folder is, what stops it and what to do next.

   | Case | What you have | Command | Read |
   |---|---|---|---|
   | 1 `empty` | A new, empty folder | the recipe below, or `mir-init apply <target>` | [New](docs/operations/three-cases.md#case-1-a-new-project-empty) |
   | 2 `existing` | A project with its own content | `mir-init plan <target>`, then `apply` | [Content](docs/operations/three-cases.md#case-2-a-project-with-content-existing) |
   | 3 `adopted` | A project from an earlier Mir Yoke | solve what `guide` names, then `plan` and `apply`, with `--renew` when Mir copies were changed | [Earlier](docs/operations/three-cases.md#case-3-a-project-from-an-earlier-mir-yoke-adopted) |

   A `blocked` folder is none of the three, and the guide says why. `plan` writes nothing; `apply`
   works at a Git root and does what `plan` lists ([reference](docs/operations/mir-init.md)).
3. **Update the computer, not the project.** A new release changes no tracked file of a project for
   the parts that the account delivers.

### A new project with a full foundation

In an empty folder `mir-init` writes only the connection. The
[Project Agent Kit recipe](recipes/project-agent-kit/README.md) is for an agent that also writes the
brief, the contract for both CLIs, a reviewer, memory, real checks and a first commit. It comes
before `apply`, because it wants an empty folder.

### Without an install

[`starter/`](starter/) is the way without an install: four Markdown files that an agent adapts to a
repository. The four-file Starter does not require a CLI, a plugin, a hook, a memory database, a
specification or a sub-agent. Nothing updates it later.

## What the supply contains

| Part | Content |
|---|---|
| `mir-core`, `mir-code`, `mir-content` | Skills for both CLIs: design, verification and governance; code, tests and Rust; knowledge and writing. |
| `mir-lifecycle-hooks` | The common session hooks, the nine jobs a project can take, the guard, the session start, the merge gate and the closing check after a large change, with the programs that run them, among them `mir-init` and the `mir` console. |
| `mir-mcp` | Five read-only tools over stdio for the project map, handoff pins and declared relations. A repository kind switches it on for a project. |
| Commands for Claude Code | Five short commands. Codex reaches the same work through the skills. |

A project keeps its own roles. Yoke supplies none.

An installed console grants no authority. A command that writes needs a named project and a named
operation.

## Systems

macOS, Linux, WSL and Windows x64 get the same command and the same programs, and each keeps its own homes and
evidence.

| System | What was tried |
|---|---|
| macOS | It comes first: releases are built, installed and proven here. |
| Linux | Ubuntu 24.04 (arm64) with both real clients, not signed in. On x86-64 only the tests ran. |
| WSL | Nothing. What the guide says about it follows from the code. |
| Windows | One real PC: the published release 0.19.0 took the place of an earlier one, and the hooks of both clients ran there by hand. No session of a signed-in client was looked at. Beside it tests on machines of GitHub. |

The setup guide has [the exact list](docs/operations/new-machine-setup.md#what-was-tried), the
[Windows and WSL guide](docs/operations/windows-wsl-reference-adaptation.md) what is different there.

An owner with several computers keeps the global settings of both clients in a private profile folder, and
`mir-init account` brings them to each computer: [the same settings everywhere](docs/operations/account-profile.md).

## Boundary

Yoke does not look for repositories, write into one, measure drift, start agents, push, publish or
send messages. Each write in a project happens on the word of its owner, who names the project and
the operation. The project keeps its goals, data, policy, adapters and checks.

## Read on

- [The three cases](docs/operations/three-cases.md): which one a repository is in, and what to do.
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
