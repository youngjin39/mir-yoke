---
adr: 90
title: "Role plugins and common hook architecture"
type: template-adr
created: 2026-09-03
updated: 2026-12-25
status: accepted
amends: [adr-88, adr-89]
amended_by: [adr-91, adr-92]
template_scope: mir-yoke
schema: docs/templates/_schema/adr.schema.json
---

# ADR-90 — Role Plugins and Common Hook Architecture

## 1. Context

> Common working methods that were previously copied into each repository are grouped into
> role-oriented plugins.

This is the owner's rule. One implementation of a hook serves every repository, instead of generated
copies that drift apart. It must not take from a repository what belongs to it: profile data, protected
paths, code paths, trust decisions and session state.

## 2. Decision

### 2.1 Role plugins are the source of common work

`mir-core`, `mir-code` and `mir-content` carry the common skills by role. A project selects packages and
copies no common skill. The name of a package is part of the public contract.

Repository-unique instructions, roles, policy data and generated files stay the property of the repository.

A new workflow goes into the smallest role package whose scope holds it. It gets a package of its own only
when it changes what runs with authority, as hooks and MCP servers do.

### 2.2 `mir-lifecycle-hooks`: the common hooks

`mir-lifecycle-hooks` is the one package for hooks. Both CLIs find `hooks/hooks.json` by themselves. It
carries four common hooks, `SessionStart`, `UserPromptSubmit`, `PreToolUse` and `Stop`, for every session
of the account:

- `SessionStart` prints one fixed reminder on continuity. It has 2 seconds.
- The other three serve handoffs between agents and have 8 seconds each. In a turn that is no handoff they
  print nothing.

The common hooks are stateless and need no target adapter. They make no writes, no network calls and no
LLM calls. They read the transcript that the CLI names, at most its last 64 MiB, and search for no other. (1 MiB until 2026-12-26: a longer turn hid its own request.)
They compute the pins of a handoff themselves with the contract of their own release. They start no
program of the project. Read-only Git calls are their only children and share 5 seconds. An error warns
and lets the turn go on.

| Hook | Work in a handoff turn |
|---|---|
| `UserPromptSubmit` | gives the writer the pins and the owner's words on what is allowed, and gives the recipient the rule for labels |
| `PreToolUse` | is the no-command guard: when the owner forbids commands it denies shell tools and code interpreters, and when the owner forbids every file change it denies the tools that write files. A ban with an exception or a scope denies nothing here |
| `Stop` | checks the packet or the recipient's answer and can ask for a repair |

Rules of the check:

- It blocks at most twice in a turn, and a repair is the complete corrected text.
- Content that the owner excluded never appears in a packet, and a message about it hides the value.
- A packet gives no permission that the owner did not give. A passed hook is no permission either.
- `verified-in-repo` needs a tool call of this turn that computes the value. Reading a file proves no
  digest and no history.
- A claim that something is absent holds only for the places that were searched.
- A target in another namespace is refused unless the project's map declares a reviewed alias.
- A command that ran under a ban is reported as a compliance failure.

These are checks on words and tool calls. They prove no truth and no success of a tool, and they hold no
persistent authority state. The complete grammar is in the
[handoff reference](../operations/handoff-packet-reference.md).

### 2.3 Native programs

Every hook runs a native program that the capability lock pins by SHA-256. There is no Python event
fallback. A missing, invalid or turned-off program lets the call pass, and `PreToolUse` and `Stop` say so
in one line on stderr. Blocking every tool because an install is broken was rejected.

Windows starts the same program without a launcher: Claude Code with the text for POSIX in Git Bash, Codex with
`commandWindows`. (Until 2026-12-30 a Python file, `hooks/windows_hook.py`, stood between.) The ontology runners that some projects copied need Python 3.11 and warn
below it.

### 2.4 Project jobs for repositories that opt in

The same hook file registers the project jobs: the compaction jobs, of which `compact-resume` runs on
`SessionStart` with the matcher `^compact$`, the audits, the checks after an edit, the merge gate, the
session start, the check after large work on `Stop` and the guard. They call `project-hooks plugin <job>` and the guard launcher.

A job works only in a repository whose tracked `harness/project-hooks.json` selects it. Without a declaration it
exits 0 with no output and no write. In a repository that opted in, a job reads and writes that repository's own
files, after the check of the write paths. [ADR-92](adr-92-central-platform-account-delivery.md) governs
the declaration, and [`mir-init`](../operations/mir-init.md) lists the jobs.

A project never registers a job locally that the plugin serves for it. The plugin never writes
`.claude/settings.json`, `.codex/hooks.json` or the policy files of a project.

### 2.5 Admission

Capability-source schema 5 admits the kinds `skills`, `skills-hooks` and `mcp-stdio`
([ADR-88](adr-88-active-plugin-component-admission.md)). `skills-hooks` is no general way for code: the
validator compares the manifest, the event order, the complete hook file, the Windows launcher, the file
modes and the inventory with reviewed values, and refuses links and undeclared files.

A person approves the exact tree digest under `active_package_digest_acknowledgements` in the local file
of the consumer. In the one-command installation on a Mac the yes to its plan is this approval, and the installer
writes the file ([ADR-88](adr-88-active-plugin-component-admission.md), amendment of 2026-12-30). A changed byte ends
the approval before any registration. Installation proves neither
trust nor execution, so both CLIs also record the observed hooks in a new session.

### 2.6 MCP

`mir-mcp` is the one MCP package, admitted by [ADR-91](adr-91-stdio-mcp-package-admission.md) in its exact
shape. The general kind `mcp` stays reserved.

### 2.7 Agents and commands

When this was decided, on 2026-09-03, Codex plugins carried no custom agents and no command aliases, so
both stay files that a project or an account installs. The former Codex switch `plugin_hooks` is
gone, which does not mean that plugin hooks were removed: they are part of the stable plugin feature.
Mir Yoke supplies no common agents. A project owns its roles and generates the Codex form from
`.claude/agents/`.

## 3. Consequences

- A common method changes in one place, and no repository holds a copy.
- Each changed byte of a hook package needs a new approval. This cost is intended.
- A repository without a declaration gets the reminder and the handoff checks and nothing else.

## 4. Rejected alternatives

- General admission of hook packages.
- Project scripts in the global package without the repository's own opt-in: they hold paths and policy
  that differ.
- The same event registered by the project and by the plugin: it runs twice and can write twice.

## 5. Verification

- `tests/test_capability_security.py` holds the admission, the event order and the launcher.
- `native/handoff-packet/tests/handoff_hook.rs` replays the frozen calls of
  `native/handoff-packet/tests/fixtures/handoff-adr-90.json`, one row for each rule of the check, and
  `native/handoff-packet/tests/handoff_pins.rs` holds the pins.
- `native/handoff-packet/tests/project_hooks_plugin.rs` holds the silence without a declaration.

Earlier wording, with the reason for each repair of the check:
[the text before 2026-12-25](../_archive/decisions/adr-90-role-plugins-and-common-hooks-2026-12-25-historical.md).
