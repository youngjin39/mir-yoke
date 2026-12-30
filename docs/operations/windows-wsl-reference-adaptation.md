---
title: Windows and WSL
keywords: [windows, wsl, agent, plugin, hook, portability]
created: 2026-09-04
updated: 2026-12-30
type: operations
---

# Windows and WSL

What is different for a person or an agent on a Windows computer. The installation and the first project go as on every
system: [one command](new-machine-setup.md#on-windows) for the account, then `mir init guide .` in the project. Neither
needs Python, uv, WSL or a checkout of Mir Yoke.

A Git clone proves only that reference sources are available. It installs no plugin, writes no home,
trusts no hook, selects nothing for a project and allows no change in it.

## Windows or WSL

They are two computers in one case. Each has its own homes, plugins, trust and receipts, and an installation in one is
not seen by the clients of the other. Use the one in which your clients run; both can stand beside each other.

| Lane | What a result there says |
| --- | --- |
| Windows | It speaks for Windows. ADR-92 names it a target after macOS, and ADR-79 says what may be claimed. |
| WSL | It is a Linux of its own and speaks for that Linux. [What the script does there](new-machine-setup.md#in-wsl). |

## What works on Windows x64

- **Console.** `mir` is the native `mir.exe` of the release. PowerShell, `cmd` and Git Bash find it in a new window.
- **Hooks.** The lifecycle plugin starts `bin/<name>.exe` itself: Claude Code in the Bash of Git for Windows, Codex with
  `cmd`. The guard also runs the checks of a project in that Bash.
- **Guard.** It reads the commands of Git Bash, PowerShell and `cmd` and the paths of the file tools, with the
  rules of a Mac: [the commands on Windows](mir-init.md#the-commands-on-windows). The bootstrap gate stops a project
  that is not set up; `mir init` sets it up.
- **Project.** `mir init` writes what it writes elsewhere, and in a project with `scripts/mir.sh`
  [two things more](mir-init.md#the-console-wrapper-on-windows).
- **MCP server.** `mir-mcp` reads the state of a repository with the Git that its installer put on the computer or into
  the account.

## What does not

- `mir bootstrap`, `setup.sh` and `setup.ps1` end with status 1 before they do anything. They belong to the older way, and
  no project needs them. The ready receipt of that way does not exist on Windows. The receipt of a converted project is
  another one: `mir init apply` writes it there, too.
- `mir test` has no `prove`, and `mir executor` ends with exit 127.
- `mir-mcp` does not find a portable Git or one of Scoop; the answers then say that Git is not available (`E_GIT`).
- A failure of the guard leaves no record. A call that it could not check says so itself.
- Nobody checks who owns the [record of local copies](new-machine-setup.md#on-windows) and who may write it.

## What was seen

Tests on a machine of GitHub, with events and clients made by the tests:
[the list](new-machine-setup.md#what-was-tried). Nobody has seen a hook, the guard or a converted project in a session of
Claude Code or Codex on Windows. Check each part in a fresh session before you rely on it, and report it as evidence of your
project, never as readiness of Mir Yoke on Windows.

## Older scripts of a project

A project can hold scripts of its own that were written for macOS or Linux: POSIX paths, `python3` launchers, variables of
a Unix shell, an example with the home of another computer. `mir init` does not translate them. First find out whether the
project needs the behavior. If it does, write the smallest form that runs on Windows in the project, record the choice
there, and run the project's own checks. Claude Code starts a hook of a project in Git Bash, so a plain Bash script often
needs no change but LF line ends.

An agent that only takes ideas from Mir Yoke, without an installation, uses it as reading material. Do not run Yoke
setup scripts for that, and copy no checkout into the project.
