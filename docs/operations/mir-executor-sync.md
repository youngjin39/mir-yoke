# `mir executor`

`mir executor` runs Codex once for an entry of the ledger `tasks/tdd.json`, writes the result there, and
keeps a registry of background jobs. The Main agent decides whether work is delegated at all; this guide
says how the tool behaves when it is, and where the mode of delegation is set.

## Commands

| Command | Work |
|---|---|
| `execute` | one direct run for `--change-id` and `--category`, in the foreground or as a background job |
| `status`, `result`, `list-jobs` | read the job registry |
| `cancel` | asks a job to stop |
| `mir policy resolve` | says which model, effort and backend a category gets |

The commands belong to the `mir` inside the installed plugin `mir-lifecycle-hooks` (`bin/mir`) of an account
on macOS and Linux, not to the account command `mir` on `PATH`. It starts the native program
`executor-query` that the account verified. There is no Python version behind them. Every other `mir`,
and Windows, refuses `mir executor` with exit 127. A project whose own hook file
`tools/mir_executor/local.py` is active, and an uncommon text encoding of the streams, are refused with a
line on standard error. `mir policy resolve` ends with exit 2 when its program is missing, invalid or
turned off.

- **Cancel** sets a mark in the registry. It sends no signal and changes no status.
- **Interrupt.** A background row that was inserted stays `running` when its process is interrupted.
- **Limits of the input.** Unknown options, malformed JSON and paths that cannot be represented end with
  exit 2 and a reason.
- **Main worktree.** `execute` starts Codex only in a linked Git worktree. `MIR_CODEX_MAIN=1` lifts this
  for the main process itself.
- **Results.** `result` prints the paths of the artifacts and the first 500 characters of the stored
  output.

On Windows, without `CODEX_BIN`, the program finds `codex` through `PATH` and `PATHEXT`.

## A task for Codex

`mir executor execute` has no option `--dispatch`: a call with it ends with the usage error for an unknown
option. The options that only a dispatch read left with it (`--dispatch-brief`, `--allow-path`,
`--verify-cmd`, `--execution-backend`, `--max-codex-attempts`, `--artifacts-dir`,
`--finalize-lock-timeout`, `--expect-changes`, `--allow-harness-self-modify`). Start Codex directly from
the shell tool:

1. Make a linked worktree for the task: `git worktree add <folder> -b <branch>`.
2. Start the companion script of the Codex plugin there, with the values of
   `mir policy resolve --category <category>`:

   ```bash
   node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...
   ```

3. Read the diff, run the checks yourself, commit and merge. Codex does none of this for you.

There is no `mir executor resume` either: it continued a job that a dispatch had stored. To go on with a
task, start Codex again in the same worktree.

`mir executor sweep` left too: it looked for the worktrees and artifacts of a dispatch. `list-jobs` shows a
job that never ended with `status=running` and its `started_at`; no command compares that with the time
limit of the job. Remove a worktree with `git worktree remove <folder>`.

## Model and effort

An explicit `--model` or `--reasoning-effort` of `execute` wins, each for itself. Without one, the route of
the category in the policy gives it.

A route that the project's lock names in `routes` is the project's own and comes first. The values that
all projects share come from the account file ([Global settings](mir-init.md#global-settings)). The
`policy` in `config/model-routing.lock.json` counts only without a valid account file, and
`config/sub-agent-policy.json` adds the project's own values beneath the shared ones. An invalid layer
prints `[mir policy] <file> (delegation): <reason>`, or `(routing)` for the other values, and the next
layer decides. A lock that cannot be read beside a valid account file prints `(routes)`: only the
project's own routes are missing then.

`mir policy resolve` answers for the shared categories, the project's own routes and `default`, the default
route. Any other name ends with exit 2 and a line that names the known ones. `execute` takes the default route
for such a name.

## A project with its own copy

A project that still holds its own copy of `tools/mir_executor/` keeps the dispatch, the resume and the
sweep of that copy, and its own `.mir/bin/executor-query` serves them as before. This section is about such
a copy only.

### Agent, model and backend

A brief can name a `target_agent`. Its definition `.claude/agents/<name>.md` gives the instructions, the
model, the effort and the backend; a name without a definition is refused before anything starts.
`operation.review` is the built-in review without writes and needs no definition; the older name
`codex-final-reviewer` means the same.

1. An explicit `--model` or `--reasoning-effort` wins, each for itself.
2. Then the definition of the agent, when its backend is the one that runs.
3. Then the route of the category in the policy.

Mode `force_codex` always takes Codex. A model name of the other backend is refused in a forced mode
before the run starts, unless the caller names the model. A definition that denies `Write` and `Edit`
makes the run read-only, and nothing in a project widens it.

A Codex dispatch works in its worktree with `workspace-write`. A reviewer uses `read-only`, is off by
default, and has to approve when the project sets `require_review`.

### Merge gate and declared secrets

The merge gate refuses a changed file that is outside the allowed paths, and any file that matches
`[boundaries].secrets` in `.mir/repo-profile.toml`, even inside the allowed paths. A pattern without a
slash, such as `.env.*`, names a file at any depth. `[paths].protected_paths` gives advice only, because
it also lists ordinary folders that a task may have to change.

Verifiers run the argument lists that the project registered, never a shell string from a brief. A
stored job redacts secrets in its arguments and its output, private keys included, and the registry has
file mode `0600`. The executor refuses a link where it writes into a worktree or collects an artifact.

## Where the delegation mode is set

The project is `CLAUDE_PROJECT_DIR` (or the current directory). The first of these that sets a
mode decides it:

1. `mode` of the family `delegation` in the project's `harness/project-policy.json`
   ([A project's own values](mir-init.md#a-projects-own-values)).
2. `delegation.mode`, else the older top-level `mode`, in the account file:
   `.mir/model-routing/sub-agent-policy.json` under the home of the account, not `HOME`.
3. The default, `unrestricted`.

`config/model-routing.lock.json` and `config/sub-agent-policy.json` decide neither the mode nor
the permission below. An existing file named by `MIR_SUB_AGENT_POLICY` stands in the account file's
place for the direct gate and the executor. The plugin hook ignores that variable.

The account file is a regular file, not a link, of at most 65,536 bytes that holds one JSON object
without a repeated key. The hook reads it only for an `Agent` or `Task` call. The older spelling
`obey_user` of `user_command_priority` is accepted there and not in the project family. An invalid
layer blocks nothing: one line `<file> (delegation): <reason>` names it (as `systemMessage` of the
hook output, or on stderr before a refusal), and the next layer decides. Only `force_codex` blocks;
its message names the file that set the mode.

## Delegation gate

The `PreToolUse` hook of the lifecycle plugin checks each `Agent` and `Task` call. The program
`delegation-gate` is the same rule for a project that registers a gate of its own. Other tools, such as
`spawn_agent`, are not its concern, and it refuses malformed hook input with exit 2.

- **No Claude sub-agent starts Codex.** The gate refuses `codex-rescue` and every name that ends in
  `:codex-rescue`, in any mode. Only the exact text `allowed` at
  `delegation.claude_sub_agent_codex_launch` in the account file lifts this. A missing or invalid
  account file leaves it in force, and no project file can lift it. A Claude Main starts Codex from its
  shell tool with
  `node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...`.
- **`force_codex`** refuses the remaining `Agent` and `Task` calls with exit 2. `MIR_R3_FALLBACK=1` lets
  one through, with a note.
- The gate makes no network call and writes nothing.

`.claude/hooks/sub-agent-policy-gate.sh` is the launcher for such a gate. It runs a regular `.mir/bin/delegation-gate` and blocks with exit 2 when that file is missing, a link or
broken. A project that takes its jobs from the plugin does not register it a second time.
The file stays in the package for a project with a gate of its own: it refuses the call when the program is missing.

## Settings of a project

Verifiers, limits, retention, environment, brief profiles, admission rules and hooks of a project are in
[Settings of a project for `mir executor`](mir-executor-project-settings.md).

## For maintainers of Mir Yoke

The Python package `tools/mir_executor/` left on 2026-12-26 for
[the archive](../_archive/before-mir-central/tools/mir_executor/), with its tests and the tool that copied
it into projects. Two uses remain:

- `tools/mir_executor/COMMON_MANIFEST.json` stays unchanged. A fleet view reads it from the installed
  release and compares the older copies of projects with its digests. It can go when no project holds a
  copy, or when that view has its own list.
- Tests that stand for a project with an older copy read the archived files
  (`tests/support_archived_executor.py`), and `tests/test_archived_executor.py` compares these with the
  digests. A generator of a frozen record that imports the package runs with
  `PYTHONPATH=docs/_archive/before-mir-central`.
