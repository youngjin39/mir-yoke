---
title: Windows and WSL
keywords: [windows, wsl, agent, plugin, hook, portability]
created: 2026-09-04
updated: 2026-12-30
type: operations
---

# Windows and WSL

For an agent that works with Mir Yoke on a Windows computer. This guide is no installer and gives no
permission to copy a checkout of Mir Yoke into a project. ADR-92 decides the order of the systems,
ADR-79 what may be claimed about each.

## Lanes

| Lane | What it is | What a result says |
| --- | --- | --- |
| macOS | the first platform | Checks and receipts there can prove a computer ready. |
| Linux | a Bash lane of its own | Its result speaks for Linux only. |
| WSL | a Linux host of its own | It has its own homes, caches, receipts and storage, and shares no state with Windows. |
| Native Windows | builds exist, readiness is not proven | The project owns its files and proves its own behavior. Mir Yoke gives no ready receipt. |

A Git clone proves only that reference sources are available. It installs no plugin, writes no home,
trusts no hook, selects nothing for a project and allows no change in it.

## What exists for native Windows x64

- The release has Windows builds of the hook programs, `mir-init` and `mir-mcp`. The `mir` console there
  is the Python package.
- The lifecycle plugin starts `bin/<name>.exe` itself. It needs Git for Windows: Claude Code starts its hooks in Git
  Bash, and the guard runs the checks of a project there. Codex starts them with `cmd`. No hook needs Python.
- The guard of the plugin reads the commands of Git Bash, PowerShell and `cmd` and the paths of the file tools, with the
  rules of a Mac: [the commands on Windows](mir-init.md#the-commands-on-windows). The bootstrap gate stops a project
  that is not set up; set it up with `mir-init`, because `setup.sh` needs WSL.
- The hooks and the guard were tried on a Windows machine of GitHub, with events made by a test. Nobody has seen
  them in a session of Claude Code or Codex on Windows.
- `mir-mcp` reads the state of a repository with the Git that its installer put on the computer or into the account. It
  does not find a portable Git or one of Scoop; the answers then say that Git is not available (`E_GIT`).
- `mir test` has no `prove` there. The [`mir-init` guide](mir-init.md) names the limits.
- Automated bootstrap is not supported: `setup.ps1` ends with status 1 before it does anything.
- No converted project has been observed on Windows.

The release was not proven on your computer. Check each part in a fresh session before you rely on it.

## What does not carry over

- A command with POSIX paths, pipes, `scripts/mir.sh` or `scripts/generate_codex_derivatives.sh`.
- A home, a volume or a path from an example. It is evidence from one computer.
- An install inside WSL. Claude Code and Codex on Windows do not see it.

Do not translate these mechanically. First find out whether the project needs the behavior. If it does,
write the smallest Windows form in the project and record the choice there.

## Where to read

| For | Read |
| --- | --- |
| Which plugins fit | `config/capability-sources.json`, `config/repo-kinds/` |
| Skills | `plugins/mir-core/skills/`, `plugins/mir-code/skills/`, `plugins/mir-content/skills/`. Prefer the plugin install. Otherwise adapt only the workflow you need, under a name of your own. |
| Hooks | `plugins/mir-lifecycle-hooks/` and [ADR-90](../decisions/adr-90-role-plugins-and-common-hooks.md). Never take protected paths or trust from Mir Yoke. |
| MCP | `plugins/mir-mcp/`. `.mcp.json.example` is an inactive example. |
| Roles | the project's own roles and its generated mirrors; Mir Yoke has no common roles |

## Procedure

1. Read the project's instructions, profile, protected paths, hooks and settings. Its policy wins.
2. Record the commit of Mir Yoke that you read. Do not call the presence of sources an install.
3. List the skills, roles, commands, hooks and MCP servers that exist. Stop at a collision of names or
   behavior; overwrite nothing.
4. Select only the plugins that are needed, and keep the parts of the project.
5. Replace each POSIX path, launcher, variable and shell command by a Windows form that the project
   owns. Do not edit Mir Yoke for it.
6. Review and trust the exact hook before it runs.
7. Generate the files of both CLIs with a script of the project, or keep their number small and write
   down which file comes from which.
8. Run the project's own lint, tests, hook, discovery and restart checks. Report them as evidence of the
   project, never as readiness of Mir Yoke on Windows.

## Prompt for an agent in a Windows project

```text
Target: <absolute Windows project path>
Reference: https://github.com/youngjin39/mir-yoke at commit <40-character SHA>

Use Mir Yoke as read-only reference material, not as an installer or fixed payload.
Read this project's instructions and platform definition first. Select only the necessary role
plugins, skills, agents, command intent, hook semantics, and structure. Preserve all project-owned
components and stop on collisions. Replace POSIX paths, Bash scripts, python3 launchers, and Unix
environment expansion with the smallest target-owned Windows equivalents. Do not run Yoke
bootstrap or claim Yoke readiness. Verify the resulting project with its native Windows checks and
record exactly what was adapted, omitted, and tested.
```

## WSL

Treat WSL as a Linux host. Clone Mir Yoke inside the WSL file system, use the homes of Claude Code and
Codex in WSL, and set a `MIR_CAPABILITY_HOME` of its own. Its cache, trust decisions and receipts stay
apart from Windows. A failure there says nothing about macOS. What the installation does there and what it
refuses stands [with the one command](new-machine-setup.md#in-wsl).
