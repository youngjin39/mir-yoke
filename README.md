# Mir Yoke

**The supply of Mir Central: a Harness-managed central capability supply system for independently
owned repositories.**

Mir Yoke is public. It is versioned source files and the plugins, commands and programs built from
them. It is not an agent runtime, not a service and not a control plane, and it has no standing
authority over a repository that uses it.

## Set up

This section is the whole way, for a person and for an agent, on macOS, Linux, WSL and Windows. To let an agent do it, open
the folder of your project with Claude Code or Codex; an empty folder is fine. Then write:

> Apply https://github.com/youngjin39/mir-yoke to this folder and make the first commit.
> The project is for: (one or two sentences).

### 1. Which line is yours

| Your situation | macOS, Linux, WSL, and Git Bash on Windows | PowerShell on Windows |
|---|---|---|
| Git is missing | macOS: `xcode-select --install`. Linux: `git`, `curl` and `diffutils` from the package manager | [Git for Windows](https://gitforwindows.org) |
| Claude Code or Codex is missing | [Claude Code](https://code.claude.com/docs/en/setup), [Codex](https://developers.openai.com/codex/cli). The installation needs both, signed in | the same |
| The computer has no Mir Yoke | [A](#a-install) | [A](#a-install) |
| The computer has an earlier Mir Yoke | [A](#a-install); when it stops and names `--replace`, with that word | the same |
| An empty folder (for a [full foundation](#3-give-the-project-its-words) the recipe comes first, without `git init`) | `git init .`, then `mir init apply .`, then [part 3](#3-give-the-project-its-words) | the same |
| A folder with files, or a project of an earlier Mir Yoke | `mir init guide .`, then what it says under "Next" | the same |
| Your global settings from another computer | `bash install.sh profile <folder>` ([profile](docs/operations/account-profile.md)) | the same with Git's `bash.exe`, as in A |
| No installation is wanted, or there is only one of the two clients | [Without an install](#without-an-install) | the same |

`mir init guide <target>` writes nothing, in any folder. It says which of [the three cases](docs/operations/three-cases.md) the folder is (`empty`,
`existing` or `adopted`, or `blocked` with the reason) and prints the next commands. `mir init plan <target>` writes nothing either, and
`mir init apply <target>` does what the plan lists, at a Git root ([reference](docs/operations/mir-init.md)). The plugin carries the same program as `mir-init`. When a line says that `mir` is not found, or that it knows no `init` or no `guide`, the computer has no current Mir Yoke: take line three or four.

#### A. Install

In a temporary folder, not in the project. macOS, Linux, WSL, Git Bash:

```bash
curl -fsSLO https://github.com/youngjin39/mir-yoke/releases/latest/download/install.sh
bash install.sh
```

PowerShell ([another place of Git](docs/operations/new-machine-setup.md#on-windows); a plain `bash` there can be WSL, a Linux of its own):

```powershell
curl.exe -fsSLO https://github.com/youngjin39/mir-yoke/releases/latest/download/install.sh
& "$env:ProgramFiles\Git\bin\bash.exe" install.sh
```

No Python, uv or Rust is needed. Linux needs glibc 2.34 or newer, as Ubuntu 22.04 and Debian 12 have it. The
[script](scripts/install-account.sh) belongs to one release. It downloads one archive, compares it with the digest in `SHA256SUMS`, shows the
plan and waits for a `yes`. The digest finds a damaged or mixed download; it is no signature. `bash install.sh back` is the way back, and the script of a newer
release renews the installation. [More about it](docs/operations/new-machine-setup.md#one-command).

### 2. What only the person does

An agent shows the plan, waits, and says at the end which of these are left.

- Install the two clients and sign in to them.
- Say yes to the plan of the computer. Without a terminal the script ends with a value; the agent uses it with `--agreed` only after that yes.
- Agree to `--replace`, to `--renew`, and to a commit that nobody asked for.
- **Trust the hooks.** Open a new session of each client after the installation, read the hooks of `mir-lifecycle-hooks` and approve them (in Codex
  `/hooks` lists them). Until then the guard does not run, or Codex refuses each tool call.
- Open a private repository that holds the profile.

### 3. Give the project its words

`apply` connects the project and writes no instructions. Where the guide found none, write a short `HARNESS.md` from what the user said, after
the [pattern](starter/HARNESS.md), and `CLAUDE.md` and `AGENTS.md` that lead to it. Keep the general rules of the pattern, and leave out each line
about a file that the folder does not have. List what is not decided yet, such as the language and the check command, instead of
inventing it. Ask when the purpose is missing.

When the user names a full foundation (a brief, memory, a reviewer and checks), follow the
[Project Agent Kit recipe](recipes/project-agent-kit/README.md) in an empty folder before `apply`. That way needs `uv`.

### 4. Check

- `mir init plan .` says `conversion: converted`.
- `.gitignore` has the line `.mir/` before the first commit: what lies there belongs to this computer.
- Commit only if the user asked for it. Git needs a name and an address for it (`git config user.name`, `user.email`): ask for them, never invent them.
- `claude plugin list` and `codex plugin list` name the packages of `mir-yoke`, and a new session starts with the line "Work from what the owner means".
- Say what was written, what is open, and what of part 2 is left.

### When it stops

| What you see | What to do |
|---|---|
| `mir` is not found right after the installation | Open a new terminal. In the same one use `~/.local/bin/mir`, on Windows the folder that the script named |
| The script says that a client is missing | Install it, or go [without an install](#without-an-install) |
| It names an earlier installation | `bash install.sh --replace`, after the owner's yes. It has a way back |
| The guide says `blocked` | It names the reason. Nothing was written |
| Something went wrong later | `bash install.sh back` for the computer, for the project "Undo" of [its case](docs/operations/three-cases.md) |

To look at a release first, `bash install.sh --trial` with a throwaway `HOME` leaves the account alone
([how](docs/operations/new-machine-setup.md#one-command)).

### Without an install

[`starter/`](starter/) is four Markdown files that an agent adapts to a repository. The four-file Starter does not require a CLI, a plugin, a
hook, a memory database, a specification or a sub-agent. Nothing updates it later. Run `git init .` where there is no repository, and go on with part 3.
Read what you need over the web or from a copy outside the folder; never clone Mir Yoke into the project.

## How Mir Central works

| Part | What it does |
|---|---|
| Mir Harness | The control plane. It decides direction, policy and releases, and delivers a release to a computer. |
| Mir Yoke | The supply: `mir init`, the account plugins, the `mir` console and the MCP server `mir-mcp`. |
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

A new release changes no tracked file of a project for the parts that the account delivers: update the computer, not the project.
Cloning or pulling Mir Yoke installs nothing.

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

macOS, Linux, WSL and Windows x64 get the same command and the same programs, and each keeps its own homes and evidence.
[What was tried](docs/operations/what-was-tried.md) says for each system what was seen and what was not; the
[Windows and WSL guide](docs/operations/windows-wsl-reference-adaptation.md) says what is different there.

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
