# `mir-init`: which of three cases is this repository in

`mir-init plan` reads one directory that you name and reports which case it is in: an empty
target, a repository with content, or a repository that already carries a Mir Yoke adoption record.
It writes nothing, starts no process and opens no network connection. The target repository owns
every decision that follows.

`mir-init` belongs to Mir Central: Mir Harness is the control plane, Mir Yoke the supply (`mir-init`,
the plugins, MCP), [one account file](#global-settings) holds the global settings, and
[`harness/project-policy.json`](#a-projects-own-values) holds a project's own values.

Since Mir Yoke 0.15.0 the `mir-lifecycle-hooks` plugin ships `mir-init` as a release binary for
every supported target (`mir-init.exe` on Windows). After the account install it is `bin/mir-init`
in the installed plugin, for example `active/plugins/mir-lifecycle-hooks/bin/mir-init` under the
capability home. A source build, shown below, gives the same command. The console on PATH has
it as `mir init`, with the same arguments, output and exit codes; the commands that it prints then start
with `mir init`.

## Build and run

With an [installed release](new-machine-setup.md#one-command) there is nothing to build: run `mir init plan <target>`, on
Windows in any shell. A build is for work on the program itself. Prepare your target using the three-case
instructions below before running either plan command.

```bash
cd native/handoff-packet
cargo build --release --bin mir-init
target/release/mir-init plan "/path/to/target"
target/release/mir-init plan "/path/to/target" --provider-revision "$(git rev-parse HEAD)" --json
```

```text
usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json] [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests] [--renew]
       mir-init apply <target> [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests [--tests-plan <sha256>]] [--renew --renew-plan <sha256>]
       mir-init guide [<target>] [--except <job>]...
       mir-init account <plan|apply|restore> ... (see mir-init account --help)
```

For `plan`, the target defaults to the working directory. `--provider-revision` is the full Mir
Yoke commit to compare with; an abbreviated hash is refused. A target whose name starts with a
hyphen is passed as `./-name`.

`apply` executes the plan it makes with its own options, so pass `--except`, `--kind`,
`--switch-plugins`, `--guard-index`, `--keep-wrapper` and `--renew` to both commands alike.
`--renew` takes an earlier Mir Yoke out of a project that changed its copies:
[Renewing a changed project](#renewing-a-changed-project).

### The guide

`mir-init guide [<target>] [--except <job>]...` makes the same plan as `plan` and prints it as
plain English for a person or an agent. It writes nothing and starts no process. Exit codes are those
of `plan`. It has no other option and no JSON form; `plan` is the form for programs.
[The three cases](three-cases.md) is the page that goes with it.

| Part | What it says |
|---|---|
| the first lines | The case as 1, 2 or 3 of 3, and the Git state. |
| What is here | One line for each thing present, with one word. `keep`: the project's own. `goes`: a Mir copy that `apply` removes or replaces. `decide`: look at it yourself. |
| What stops it | The refusals of the plan, grouped by code, with the paths and a remedy, and a target that is no Git root. |
| Next | Numbered steps with the commands for this target and the given `--except` options. |

When [`--renew`](#renewing-a-changed-project) solves a refusal, the guide proposes the renewal first and
the way by hand second. "What stops it" then has two parts: what the renewal leaves to you, and what it
solves.

`decide` marks a Mir file that the project changed, a file that was not read or is not valid, a
missing `CLAUDE.md` or `AGENTS.md` when only the other one exists, a hook that repeats a job of the
account, and a fixed `model` (in `.claude/settings.json`, `.claude/settings.local.json` or
`.codex/config.toml`) or `model_reasoning_effort`.

The guide reads those settings files, `.codex/hooks.json` and `.mcp.json` with the no-follow checks and
the size limit of the conversion. It prints the names of files, keys and events, and counts: hook
commands for each event, the ones that name a Mir script apart; the permission rules under `allow`,
`ask` and `deny`; MCP servers, skills, agents, commands and Git hooks. It prints no value from these files,
because settings can hold secrets. It never opens `.mir/memory.db`.

`mir-init account` is about the computer and not about a repository: it brings the owner's global settings of
Claude Code and Codex from a profile folder. It has [a guide of its own](account-profile.md).

## The three cases and what to do next

The examples name a source build in `native/handoff-packet`. With an installed release write `mir init`
in place of `target/release/mir-init`. Replace
`/path/to/target` with the target's absolute path. For `empty`, create a Git root in its own
directory.

```bash
git init "/path/to/target"
```

For `existing`, use the Git root that holds your files. For `adopted`, use an existing stock
Project Agent Kit Git root. To create one for a trial,
start with an empty directory and follow the first form of the
[Project Agent Kit recipe](../../recipes/project-agent-kit/README.md#phase-1--preflight).
The recipe initializes Git during verification. The stock wrapper requires access to its pinned
Mir Yoke provider for the recipe's memory checks.

The table describes `apply` without options.

| `case` | Meaning | `route` | What `apply` does | Where to continue |
|---|---|---|---|---|
| `empty` | The directory is empty apart from an optional `.git` entry. | `new-project` | At a Git root, opts in to account delivery with the central declaration and adds `.gitignore` if absent. | Check the results under [Applying the conversion](#applying-the-conversion). |
| `existing` | The directory has content and no adoption record. A README counts as content. | `restructure` | Opts in to account delivery with the central declaration and adds `.gitignore` if absent. | [Existing repository: Minimal Starter](../../BOOTSTRAP.md#existing-repository-minimal-starter), the [Harness Engineering Upgrade Guide](harness-engineering-upgrade.md) and, before any wider change, [preservation-first reconciliation](preservation-first-reconciliation.md). |
| `adopted` | At least one adoption record is present. Each is listed as a channel with the revision it records. | `update` | Converts a stock Project Agent Kit project. Projects without a Kit record use the same opt-in as an existing repository. | The channel table below and the [Migration Guide](../../MIGRATION.md). |
| `blocked` | The target cannot be classified. `reason` says why. | none | Leaves the target unchanged. | Resolve the reason and run the command again. |

Opt-in writes no instruction file, memory file, or wrapper. To start with the full
[Project Agent Kit](../../recipes/project-agent-kit/README.md), run that recipe on an empty
directory before opting in. On a host delivering the compaction jobs, the handlers create
`tasks/handoffs/session-handoff-LATEST.md` and begin logging under `.mir/runtime/` at the first
compaction.

An empty directory that lies inside another Git work tree is `blocked`, because a new project
needs a directory of its own.

## Channels of an adopted repository

| `channel` | Marker file | Recorded revision | Where to continue today |
|---|---|---|---|
| `adoption-manifest` | `config/bootstrap-adoption.json` (tracked) | `mir_yoke_source_commit` | [Explicit automation](../../BOOTSTRAP.md#explicit-automation-optional-installed-cli): `mir bootstrap-adoption` from the newer revision. |
| `adoption-receipt` | `.mir/bootstrap-receipt.json` (local, usually ignored by Git) | `source.mir_yoke_commit` | The same; the receipt is rewritten by a passing adoption. |
| `greenfield-receipt` | `.mir/bootstrap-receipt.json` | `cli.source_commit` | [Explicit automation](../../BOOTSTRAP.md#explicit-automation-optional-installed-cli). |
| `central-receipt` | `.mir/bootstrap-receipt.json` with `"mode": "central_form"` | `plugin.commit`, the installed plugin release; absent when `plugin` is `null` | [Bootstrap receipt](#bootstrap-receipt). |
| `capability-lock` | `.mir/capability-lock.json` | `source.commit` | `mir capability status`, then the capability sections of the [Migration Guide](../../MIGRATION.md). |
| `project-agent-kit` | `harness/project-agent-kit.json` | `provider.revision` in forms 3 and 4 | Form 5 records `provider.console_delivery` as `account` and omits the revision. |
| `starter` | `HARNESS.md` | none | Compare with [`starter/`](../../starter/) and merge only what is missing. |

`relation` compares each recorded revision with `--provider-revision`: `same`, `different`, or
`unknown` when either side is absent. This revision does not say whether a different revision is
older or newer.

## Managed copies

For an `existing` or `adopted` target, the planner checks the files named in its embedded Kit
index. The index covers files in the Project Agent Kit template directory
[`templates/common-harness/`](../../templates/common-harness/). Opt-in uses the separate release
digest index for scripts belonging to served jobs.

- `central` means `harness/project-hooks.json` matches the central declaration byte for byte.
- `declared` means `harness/project-hooks.json` is a valid plugin declaration with different bytes.
  The planner preserves it. Its `jobs` list selects jobs or uses `"all"`, and `except` takes
  precedence over that selection. Unknown names are reported and have no effect on delivery.
- `shipped` means the target file matches a shipped version byte for byte.
- `source` means that in the supply repository itself the hook files are sources and are kept.
- `changed` means the path contains different bytes, a directory or another non-regular file,
  or a file the planner cannot read.

On Windows a text with CR LF counts as the same text with LF, in every one of these comparisons, for the
record of a Kit and for a generated registration. Git for Windows gives a clone such line ends, and so does
an earlier renderer of a Kit when it writes `.claude/settings.json` and `.codex/hooks.json` there; the present one
writes LF on every system. Any other
difference makes the file `changed`. On macOS and Linux CR LF is a change, too.

The planner lists one entry per present path it checks, in ascending path order. Missing paths are omitted.
The list is empty for `empty` and `blocked` targets. The planner writes nothing to the target.

## Conversion to the central form

A repeat run finishes the missing write if the account wrapper or form 5 record is already
present. Replacing a revision wrapper requires a resolvable account console. Without a nonempty
`MIR_CAPABILITY_HOME`, discovery uses the operating-system account home, independent of
the shell's `HOME`.

After conversion, `scripts/mir.sh run-python --project-root <dir> -- <script>` uses the
account console's own Python when available. Otherwise it tries the executable
`<dir>/.venv/bin/python`, then `<dir>/.venv/Scripts/python.exe`. If neither is executable,
it uses `uv run --project <dir> python` only when `<dir>/pyproject.toml` is a regular file
and `uv` is on `PATH`. Declare any Python packages the repository needs for its checks
in the project's own environment.

For each target that can be classified, the planner computes the ordered list of file operations
that `apply` executes at a Git root. A target with a Project Agent Kit record at
`harness/project-agent-kit.json` uses the Kit conversion. Other targets use the account-delivery
opt-in.

- `convertible` means the list has operations ready to apply.
- `converted` means no operations remain.
- `refused` means the planner found at least one refusal. It reports all refusals and returns an
  empty operations list. The classification and its exit code still describe the target case.

The planner lists the following operations in execution order. It uses raw bytes for every
comparison and digest.

| Operation | What it would do |
|---|---|
| `mkdir` | For opt-in, create `harness` if it is missing. This operation has no digest. |
| `write` | For opt-in, write `harness/project-hooks.json` when absent, then any edited hook documents, then `.gitignore` with the line `.mir/` and a final LF when absent. For a Kit project, replace a known Kit wrapper at `scripts/mir.sh`, preserving its mode, then write the form 5 Kit record and place the central declaration where the stock declaration is present or the path is missing. The new wrapper uses a nonempty `MIR_CAPABILITY_HOME` or `.local/state/mir/capability-home` under the account home of macOS, Linux or Windows. It returns status 127 when the console is unavailable. The digest covers the new bytes. A Kit project that keeps its compact scripts has its own four writes, described [below](#a-kit-project-that-keeps-its-compact-scripts). |
| `delete` | For opt-in, remove shipped scripts for served jobs. For a Kit project, remove the six shipped lifecycle copies and the two generated registrations when their exact bytes match a known version for that path. On every route a served guard's copy and helpers follow; see [Guard copies](#guard-copies). The digest covers the present bytes. |
| `prune` | Remove `.claude/hooks/_lib`, `.claude/hooks`, `.codex` and `.claude` in that order when they exist and every entry will have been removed by an earlier operation. |

| Refusal code | Meaning |
|---|---|
| `record` | The Kit record cannot be rewritten. Details include `size`, `utf8`, `json`, `duplicate-key` with its scope, `format`, `content` with its member, or `version`. |
| `declaration-changed` | For opt-in, an existing declaration fails validation. For a Kit project, it also matches no shipped version. |
| `declaration-jobs` | Kit lifecycle conversion still has operations to run, and either `--except` was supplied or the project declaration serves fewer than nine jobs. Convert with all nine jobs served before setting exceptions. A Kit project that keeps its compact scripts supplies exactly the three compact jobs instead. Side jobs do not count, so a stock Kit conversion accepts an `--except` list that names only side jobs. |
| `except-differs` | `harness/project-hooks.json` exists, and the set of jobs it leaves to the project is not exactly the set named by `--except`; an invalid or unreadable file counts as different. The tool does not rewrite an existing declaration. It is not reported while a Kit project that keeps its compact scripts, planned with the three compact jobs, still holds a shipped Kit definition at that path. |
| `duplicate-delivery` | The planned declaration would activate a second registration for the reported event: a local registration would remain for a job the declaration serves. The check includes `.claude/settings.local.json` for both routes. A project that already holds its declaration reports the same finding as attention. |
| `copy-changed` | The indicated lifecycle copy differs from every shipped version for that path, or the Kit wrapper is missing or unrecognized. Forms 3 and 4 also accept the stock wrapper rendered with the record's revision, matching the shebang and executable lines. Blank lines and comments may vary. The rendered file must be UTF-8 with LF endings and a final LF, and no line may end with a backslash. For opt-in, the detail identifies the served job, and the code also covers paths that cannot be read as regular files. |
| `console-unavailable` | The account console must resolve before replacing `scripts/mir.sh`. Follow [managed provider activation](global-plugin-migration.md#3-activate-one-pinned-provider) for this account, then run `mir-init plan` again. If activation is unavailable, leave the stock Kit conversion pending. |
| `renderer-changed` | A Kit project that keeps its compact scripts has a `scripts/render-hook-configs.py` that is missing, cannot be read as a regular file, or differs from every shipped version. The tool never runs a project's generator, so it cannot prove what a changed renderer writes. Restore a shipped version, then run `mir-init plan` again. |
| `generated-changed` | The indicated hook registration differs from every known rendering for that path. A `.claude/settings.json` that is a JSON object without the key `hooks` registers nothing, whatever else it holds: it is the project's own, so it is neither refused nor deleted. |
| `registration-unproved` | The indicated hook document contains a registration the planner cannot prove safe to remove for the reported job. |
| `registration-unreadable` | The indicated hook document is not a regular readable file, or cannot be validated for editing and names a script of a served job. A document that cannot be parsed and names no such script is left alone. While the declaration after conversion serves the guard, or the guard is excepted, and `.claude/hooks/pre-tool-use.sh` is present, a `.claude/settings.local.json` that is a link, unreadable or larger than 1,048,576 bytes is refused with this code, because its guard registrations cannot be checked. |
| `guard-event-unserved` | The guard script is registered, in a settings document the plan keeps, on an event the plugin's guard job does not serve: `PermissionRequest`; the detail is the event. The plugin registers its guard on `PreToolUse` only, so removing the registration would drop that check. Nothing is written. Move or remove that registration yourself, or keep the local guard by excepting `pre-tool-use`. |
| `registration-generated` | Removing a registration would require editing a marked generator output. |

For this refusal, remove the job's registration from the source named by the generated mark, run the
project's generator, then run `mir-init plan` again. The tool never edits a generated document or
runs a project's generator.
| `linked` | The indicated component is the first link or wrong file type on an operation path. |
| `too-large` | An operation path contains more than 1,048,576 bytes. |
| `unreadable` | The planner could not verify an operation path, or could not read a candidate executable reference location. |
| `reference` | A retained regular file directly in `.githooks/` or `scripts/` refers to the removed tooling. Opt-in also checks regular files directly in `.claude/hooks/` and `.claude/hooks/_lib/`, and `.claude/settings.local.json`, for the names of scripts being removed. The first matching line is reported. The Kit renderer itself is excluded, and so is the name of a `.claude/settings.json` that stays as the project's own. A line of that file that names a deleted script gets a note instead, described below. |
| `double-pre-tool-guard` | The declaration, or the central declaration a project without one would receive, selects the `pre-tool-use` job while `.claude/hooks/pre-tool-use.sh` is present and `.claude/settings.json`, `.claude/settings.local.json` or `.codex/hooks.json` registers it under `PreToolUse` or `PermissionRequest` as a `command` action, with any matcher and command spelling. A settings file the conversion deletes is not checked. The plan names each registration path and the declaration path and has no operation. A declaration that excepts `pre-tool-use` keeps the local guard: the conversion then deletes and prunes nothing under `.claude/hooks/`, and refuses with `reference` when an operation would change the file the guard resolves to. `--except pre-tool-use` keeps the guard in the same way. Either way, a registration kept for the guard that would deliver a job the declaration serves, the one the plan writes or else the existing one, is refused `duplicate-delivery`. On every route, a guard script whose bytes a guard index holds is deleted with its registrations instead; see [Guard copies](#guard-copies). On a Kit route this refusal comes before anything is written, for a project that registers its own guard beside the Kit. |

Opt-in reports the following path notes when applicable.

- `handoff-snapshot` means an existing handoff file lacks at least one runtime snapshot marker.
  If both markers are missing, the first compaction appends a generated block to the existing
  file. If only one marker is missing, the handler reports unbalanced markers.
- `ignore-missing` means an existing `.gitignore` has no line exactly equal to `.mir`, `.mir/`,
  `.mir/*`, `.mir/runtime` or `.mir/runtime/`, with or without a leading `/`, after trimming
  trailing whitespace. This literal check does not evaluate Git ignore rules. The local runtime
  log may show as untracked.

Every route reports these notes when applicable.

- `side-job-local`, printed as `note: side-job-local harness/project-hooks.json <job>`, names a
  side job left to the project: the declaration excepts it or, without a declaration, `--except`
  names it. The central entry of that job does nothing for this project; the job is its own.
- `own-session-start .codex/hooks.json` means the Codex hook document registers a `SessionStart`
  group whose matcher is not `^compact$` while the plan selects the `session-start` side job
  for plugin delivery.
- `own-pre-merge-gate <path>` means a settings document, as the plan leaves it, names
  `.claude/hooks/pre-merge-gate.sh` under `PreToolUse` while the `pre-merge-gate` side job is
  selected for plugin delivery.

Each note identifies a duplicate registration that the project may remove once it verifies
delivery of that plugin job on the host. The note reports the plan's selection and provides no
evidence that the plugin is installed. To keep local delivery, except the corresponding job.

Opt-in checks the declaration, `.gitignore`, and the file and directory paths the handlers use
under `tasks/handoffs`. An existing handoff must be readable as UTF-8.

Without a Kit record, opt-in removes proven registrations for served jobs from
`.claude/settings.json` and `.codex/hooks.json`, preserving the other entries. The plan creates
`harness` and writes the plugin declaration if needed before these edits, and
only after them deletes served scripts whose exact bytes match a shipped
version for that path. Opt-in preserves excepted jobs; shared helpers go only in the copy pass of
a served guard, described under [Guard copies](#guard-copies). The reference scan
checks that retained scripts do not name a script scheduled for deletion.
`.claude/settings.local.json` remains a local delivery check and is never edited.

A prose `reference` note records a matching line in root Markdown, Markdown within two
subdirectories of `docs/`, `SKILL.md` within two subdirectories of `.claude/skills/` or
`.agents/skills/`, or Markdown directly in `.claude/agents/`. It lists up to 20 lines per file.
Notes leave the operation list eligible to run. The Kit search matches literal strings in these
locations and skips links, oversized files and files that are not UTF-8. It does not resolve
indirect references or cover files outside these locations. In a stock Kit conversion a
`.claude/settings.json` that stays as the project's own gets the same note, in the plan and in the
result of `apply`, for each line that names a script the conversion deletes, such as a status line
that calls `.claude/hooks/_lib/run-python.sh`; correct such a command, because it fails once the
script is gone. `.claude/settings.local.json` is not searched for this. Opt-in matches the deleted script's
basename at filename boundaries. The `scan-limit` note marks the
2,000-file search limit.

A converted project runs its declared plugin jobs only on a host whose `project-hooks capabilities`
output contains `mir-project-hooks-plugin-v2`. The planner checks the `hooks` object in
`.claude/settings.json`, `.claude/settings.local.json` and `.codex/hooks.json` for
`PreCompact`, `PostCompact` and `SessionStart` with a matcher containing `compact`.
Those events correspond to `pre-compact`, `post-compact` and `compact-resume`.
For `Stop`, `StopFailure`, `UserPromptSubmit` and `SessionEnd`, the planner looks for
commands naming `.claude/hooks/mir-stop.sh`, `.claude/hooks/stop-failure-audit.sh`,
`.claude/hooks/user-prompt-submit.sh` and `.claude/hooks/session-end.sh`, respectively.
For `PostToolUse`, it looks for commands naming `.claude/hooks/post-edit-check.sh`
for `post-edit-check` and `.claude/hooks/post-edit-self-ingest.sh` for `post-edit-memory-sync`.
For a `central` or `declared` declaration, each registration for a served job produces
a `duplicate-delivery` attention entry for the current files. Before it writes a declaration, the opt-in plan
refuses duplicate delivery that would remain after its registration edits. Kit conversion removes
matching generated compact registrations from `.claude/settings.json` and `.codex/hooks.json`,
except in a Kit project that keeps its compact scripts, which keeps them.
In a Kit project a registration in `.claude/settings.local.json` for a served job also refuses
conversion, with a `central` and with a `declared` declaration.

### The console wrapper on Windows

`scripts/mir.sh` is one script for every system. On Windows it runs in the Bash of Git, asks Windows for the
folder of the account and starts `mir.exe` of the installed release. It takes no `mir` from the `PATH`. From
PowerShell a person runs `mir` itself.

On Windows `plan` and `apply` do two more things in a project that has a wrapper of the account; `--keep-wrapper`
and a script of the project's own stop both:

- `write scripts/mir.sh`: an earlier wrapper does not know Windows, and Git for Windows usually gives a clone
  CR LF, with which Bash cannot run it. Both are replaced. On macOS and Linux the earlier wrapper does the same
  as the present one, so it counts as present there and no plan names it.
- `write .gitattributes`: the line `scripts/mir.sh text eol=lf` is added at the end when no rule of the project
  says which line ends this path gets. A rule that says something else than LF, such as `eol=crlf`,
  stays, and the plan prints `note: wrapper-line-ends .gitattributes`. The reader knows `.gitattributes`
  and `scripts/.gitattributes`, and it starts no Git.

Neither step has to do with the jobs of the account: a project without them is `converted` for its receipt.
Commit both files. Git does not write a file anew because its rule changed, so a clone that was there before
keeps CR LF after a pull. There `mir-init apply` repairs it, or by hand
`rm scripts/mir.sh && git checkout -- scripts/mir.sh`. A new clone gets LF at once.
A project with `harness/project-agent-kit.json` needs LF in that file, too, else the plan is refused with
`record (format)`.

Which texts count as present, on which systems and why is in
[`present-copies.json`](../../native/handoff-packet/data/present-copies.json). A release delivers it, so that
another program can ask it.

### Keeping a job under project control

Run `mir-init plan <target> --except pre-compact` to preview the opt-in, then run
`mir-init apply <target> --except pre-compact` to write a schema 4 plugin declaration with
`"jobs": "all"` and `"except": ["pre-compact"]` when the declaration is absent. The project
keeps its local `PreCompact` registration. Repeat `--except <job>` for up to eight distinct jobs
chosen from `pre-compact`, `post-compact`, `compact-resume`, `stop-audit`,
`stop-failure-audit`, `prompt-submit`, `session-end`, `post-edit-check` and
`post-edit-memory-sync`. `--except` also takes the side jobs `pre-tool-use`, `session-start`,
`pre-merge-gate` and `closing-check`, which a declaration selects beside the nine; they do not count
toward the eight, and a new declaration lists them after the plugin jobs in `except`. For an existing declaration,
`--except` must match exactly the set of jobs the declaration leaves to the project. Kit
conversion requires all nine jobs until its operations are done, except in a Kit project that
keeps its compact scripts, described next. To change the exceptions later, edit
`harness/project-hooks.json` directly. For `pre-tool-use` on a repository that holds a receipt,
read the drift table under [Bootstrap receipt](#bootstrap-receipt) first.

### A Kit project that keeps its compact scripts

A Kit project can keep its own `pre-compact`, `post-compact` and `compact-resume` scripts and
receive the other six jobs from the account plugin. The planner takes this route when the Kit
record has `"schema_version": 3` and the exceptions are exactly these three jobs, or when the
record already has the form this route writes. The exceptions come from `--except` until the
declaration is written, then from the declaration. Any other set is refused with
`declaration-jobs`. Other records take the stock conversion.

```bash
mir-init plan <target> --except pre-compact --except post-compact --except compact-resume
mir-init apply <target> --except pre-compact --except post-compact --except compact-resume
```

Pass the three options to both commands on every run until the declaration is written,
including a run that resumes an interrupted apply. Without them, a record still at schema 3
takes the stock conversion: it is refused when a Kit copy differs, and otherwise deletes all six
Kit copies and both generated registrations and writes the central declaration. Read the plan
before you apply. A record already rewritten is refused with `declaration-jobs`. After the
declaration is written, no option is needed.

The plan lists four writes, in this order:

1. `harness/local-hooks.json`: a new file with the bytes of the Kit definition now at
   `harness/project-hooks.json`. It is the project's hook definition from then on.
2. `scripts/mir.sh`: the account wrapper, under the same conditions as the stock conversion.
3. `harness/project-agent-kit.json`: the record with `"schema_version": 5`,
   `provider.console_delivery` `account` and no revision, `common_harness.delivery` `plugin`,
   `lifecycle_sources` listing `harness/project-hooks.json` and `harness/local-hooks.json`,
   `generated_hooks` kept, and `hook_render` and `hook_parity` ending in
   `--definition harness/local-hooks.json`, because the renderer otherwise reads
   `harness/project-hooks.json`.
4. `harness/project-hooks.json`, last: the schema 4 plugin declaration with `"jobs": "all"` and
   `"except": ["pre-compact", "post-compact", "compact-resume"]`.

Apart from the copy pass of a served guard, which follows the declaration write (see
[Guard copies](#guard-copies)), nothing else changes: the plan has no other `delete`, `prune` or
registration edit. The project keeps
`scripts/render-hook-configs.py`, the shared helpers in `.claude/hooks/_lib/`, its three compact
scripts, which may differ from the shipped copies, and the generated compact registrations in
`.claude/settings.json` and `.codex/hooks.json`.

If apply stops, the plan with the three options lists exactly the remaining writes, and apply
finishes with the same files as an uninterrupted run.

**Codex on Windows.** Codex starts a hook there with `cmd`, which cannot read the `command` of these
registrations. The renderer therefore writes a `commandWindows` beside the `command` of each `script` for Codex; it
starts the script in the Bash of Git for Windows, which must stand in `%ProgramFiles%\Git`. Two kinds of hook still
do not start there: a `native` hook, which gets no `commandWindows`, and a script whose name has a space or a shell
sign such as `&`, `;`, `(` or `'`; give such a script another name.

An earlier renderer writes no `commandWindows`, and the conversion keeps it, because it is a shipped version. To get
the present one in a project that is converted as above:

1. Update Mir Yoke on every computer that uses the project. An earlier one does not know the present renderer: it
   refuses the project with `renderer-changed`, and its `apply --renew` puts the earlier renderer back.
2. In the project, run the `hook_parity` of its Kit record:
   `scripts/mir.sh run-python --project-root . -- scripts/render-hook-configs.py --check --definition harness/local-hooks.json`.
   When it names `.claude/settings.json` or `.codex/hooks.json`, that file holds something that the renderer does not
   write, such as `permissions`, `env` or a hook of the project. Save a copy of it outside the project: step 4 writes
   both files whole, and the backup of step 3 does not hold them.
3. `mir-init plan "/path/to/target" --renew`, then `apply` with the digest of that preview. It replaces
   `scripts/render-hook-configs.py` and leaves both files alone, so `hook_parity` fails until step 4. A `renew:` line
   of the preview and of the result says that step 4 is due.
4. In the project, run its `hook_render`:
   `scripts/mir.sh run-python --project-root . -- scripts/render-hook-configs.py --definition harness/local-hooks.json`.
   Then merge what you saved back into the file; `hook_parity` names that file again, as it did before. A
   `.claude/settings.json` that step 2 did not name stays the same, except that CR LF, which an earlier renderer wrote
   on Windows, becomes LF.
5. Commit every file that changed: the renderer, `.codex/hooks.json` and, when it changed, `.claude/settings.json`.
   Codex may ask for a new approval, because the text of the hooks changed.

A project whose `scripts/mir.sh` is its own, not a Kit wrapper, adds `--keep-wrapper` to both
commands on every run until the record is written. The plan then neither writes the wrapper nor
compares it with a digest and needs no account console; the wrapper only has to exist. The
record keeps `provider.revision` and gains `provider.console_delivery` `project`. From then on
the record alone keeps the choice, and every plan prints `note: wrapper-kept scripts/mir.sh`. A
project that validates `harness/project-agent-kit.json` against its own schema copy must update
that schema to accept this form.

Codes with a meaning specific to this route:

| Refusal code | Path | Meaning and action |
|---|---|---|
| `declaration-changed` | none | No plugin declaration is in place, and `harness/project-hooks.json` is missing or matches no shipped Kit definition. Only a shipped definition can move; restore one. |
| `declaration-jobs` | `harness/project-hooks.json` | The exceptions are not exactly the three compact jobs. Pass the three options, or correct the `except` list of the declaration. |
| `copy-changed` | `harness/local-hooks.json` | Before the declaration is written: the file holds other bytes than the Kit definition; restore those bytes or remove the file. After: the file is missing; put the project's definition back. |
| `duplicate-delivery` | the registration file; the detail is the event | `.claude/settings.json`, `.codex/hooks.json` or `.claude/settings.local.json` registers a job the new declaration serves. Compact registrations are not duplicates. Remove the named registration, then plan again. |
| `reference` | `<file>:<line>` | See the second caution below. |
| `console-differs` | `scripts/mir.sh` | `--keep-wrapper` was given for a record that already names the account console, or on another route: opt-in or the stock Kit conversion. Drop the option. |

`record`, `console-unavailable`, `copy-changed` for `scripts/mir.sh`, `linked`, `unreadable` and
`too-large` have the meanings in the table above. For a wrapper the project keeps,
`copy-changed scripts/mir.sh` means only that the file is missing.

Two cautions apply until the declaration is written:

- Do not edit `harness/local-hooks.json`. Other bytes are refused `copy-changed`. Afterwards the
  file is the project's to edit, but it must stay present.
- A line in a regular file directly in `.githooks/`, `scripts/` or `tests/` is refused
  `reference` when it contains `harness/project-hooks.json`, because that path will hold the
  plugin declaration, or when it runs `render-hook-configs` with `--check` but without
  `--definition`, because that check would then read the declaration. The renderer is excluded,
  and Markdown in the prose locations gets a note instead. Point the line at
  `harness/local-hooks.json`, or add `--definition harness/local-hooks.json` to the `--check`
  line, then plan again. After the declaration is written, these lines are no longer checked.

The binary also accepts `project-hooks plugin stop-audit`, `project-hooks plugin stop-failure-audit`,
`project-hooks plugin prompt-submit`, `project-hooks plugin session-end`,
`project-hooks plugin post-edit-check` and `project-hooks plugin post-edit-memory-sync` when the
project's declaration serves the job.
The plugin's hooks file registers `stop-audit` on `Stop`, `stop-failure-audit` on `StopFailure`
(Claude Code only), `prompt-submit` on `UserPromptSubmit`, `session-end` on `SessionEnd`, and
`post-edit-check` and `post-edit-memory-sync` on `PostToolUse` with matcher
`^(Bash|PowerShell|apply_patch|Edit|Write)$`. Codex 0.172.0 has no `StopFailure` event, and the configured
3-second `SessionEnd` timeout is Codex's maximum, while Claude Code allows 1.5 seconds total for
a plugin's `SessionEnd` hooks.
The `post-edit-memory-sync` form does nothing in a project that has no `harness_a.toml`.
The binary also accepts the side-job forms `project-hooks plugin pre-tool-use`,
`project-hooks plugin session-start`, `project-hooks plugin pre-merge-gate` and
`project-hooks plugin closing-check`; each acts only when the declaration serves its job.
The plugin's hooks file registers `guard-launcher
PreToolUse` on `PreToolUse` without a matcher, which runs the guard in a `project-hooks` worker
(see [When Codex cannot run the guard](#when-codex-cannot-run-the-guard)),
`session-start` on `SessionStart` without a matcher, beside the common continuity handler,
`pre-merge-gate` on `PreToolUse` with matcher `^(Bash|PowerShell)$`, and `closing-check` on `Stop`, beside
`stop-audit` (see [The check at the end of large work](#the-check-at-the-end-of-large-work)).
`session-start` prints the read-only project memory index in a Codex session and refreshes the
[bootstrap receipt](#bootstrap-receipt); `pre-merge-gate` runs the merge gate of family
`merge_gate`. A project that still carries its own `tools/harness_consistency` with
`config/harness-consistency.json` is checked by that copy; in every other project the gate runs
[`mir check docs`](#checking-the-documents) and stops at a finding.

The plugin hands a finding of `post-edit-check` or `post-edit-memory-sync` and a warning of the guard to
the model as `additionalContext` of the hook answer. The person sees the two kinds of findings as
`systemMessage` too. A refusal of the guard reaches the model on standard error with exit 2.

On Windows Claude Code starts the same `command` in the Bash of Git for Windows, which the plugin needs
there, and Codex starts `commandWindows` with `cmd`. This second text starts `bin/<binary>.exe` itself and
keeps the meaning of the first: a missing, switched-off or broken program lets the call pass, with one line for
`handoff-packet` on `PreToolUse` and `Stop` and one at the start of a session. It does not tell a link from a
file. A program that crashes gives its status to Codex; the Bash of Git makes 127 of it, and the hook steps aside.
[The commands on Windows](#the-commands-on-windows) says how the guard reads a command there.

On every system `session-start` says so when `guard-launcher` does not start. On Windows no record of a failed
guard exists yet: a call that the guard could not check says it itself.

A guard that gives no answer stops nobody. The call goes on when the guard does not start, does not answer within
7.5 seconds, crashes, is ended by the system for want of memory, or is of another release. On macOS and Linux it goes on
without a word, and a private record of the account counts it; on Windows the call says it. A command that the guard can
name as too long or too deep is no such case: it is refused.

### The commands on Windows

The rules of the guard are those for Bash. Client and tool decide how a command is read, never its text:

| Tool | Read as |
|---|---|
| `Bash` of Claude Code | Bash, on Windows the one of Git |
| `PowerShell` of Claude Code | PowerShell, on every system |
| `Bash` of Codex on Windows | PowerShell |

A reader makes the Bash text that starts the same programs out of the text of PowerShell, and the rules look at that. It
follows quotes, here-strings, `;`, `|`, `&&`, `||`, blocks, loops, functions, aliases, shortened parameters, a variable
with a plain value, `iex`, `Start-Process`, `powershell -Command`, `-EncodedCommand`, `cmd /c` and `bash -c`, and a
text that goes into the input of `powershell`, `pwsh` or `cmd`. On Windows it also reads these shells when Git Bash
starts them, with a heredoc, too. A shell in a shell and a job of `Start-Job` have a folder of their own: their `cd`
ends with them. A pattern of a project's `.ai-harness/deny-list.yaml` is looked for in the text as it is written and in
its form for Bash.

A download that goes into the input of `powershell`, `pwsh` or `cmd` is refused like `curl ... | bash`; for `powershell`
and `pwsh` this holds on every system. As an argument of a script file, or as `$input` of a `-Command`, it passes.
On every system the pipe may go over several lines: `curl ... \` with `| bash` on the next line is refused, too.

A forced removal of what a filter left is judged by the filter. One that only says what stays, such as `-Exclude docs`
or `? { $_.Name -ne 'docs' }`, counts as the removal of the whole folder, and so does one by something that can
hold for every file: `"$PWD\*"`, or any property but the name, the folder, the size and the dates, such as
`PSIsContainer` or `Mode`. One that says what goes, such as `-Filter *.tmp`, passes, unless a name that it lets through can be `.git`, `.env`, `.mir`, `secrets` or another of the names that are
always kept. The condition of an `if` and a case of `switch` hold in their block for the thing of the loop;
behind `if ($_.Name -eq 'docs') { continue }` and in `else` the contrary holds. `del` of `cmd` takes files only, so
`del /s /q *.pyc` is judged as such a filter; its `/q` counts as force. With `/s`, and with `Get-ChildItem -Recurse`,
the plain name `memory.db` means the one in `.mir`, too.

A command may be long, but not without end: with the values of its variables and the texts in it, it may have 1 MiB and
64 KiB, of which the reader makes at most four times the command and 256 KiB itself; on Windows what a full path is
longer than its word counts, too. The texts that Bash hands to shells and through pipes may have four times the command
and 64 KiB: a here-document of 100 KB passes through four pipes, not through five. A command beyond that is refused and
says why, and so is one with thousands of words such as `!` or `{` in front of each other.

The guard reads slips, not intent. A block counts as run, whatever else its condition says. As in Bash, a write over a file
passes, and so does a plain removal without `-Recurse` or `-Force`, except of the memory database. A text that the
reader cannot follow is judged by its words, and one that stands too deep in other texts,
or in more than 12 quoted substitutions, is refused. It does not see:

- what a script file or a program does, the registry, or another computer, also not the one of `wsl`;
- the value of another expression, of a splatted table, or of a variable that `Set-Variable`, or `set` and `for` of
  `cmd`, gives;
- a removal by another way than a cmdlet of that kind and `[IO.File]::Delete`: `% Delete`, `& (Get-Command ri)`, the
  objects of `New-Object`;
- what a filter lets go that chose by size, age or number (`Select-Object -First 9`), by a value that the text does not
  show, or by the folder, also when all files share it (`$_.Directory.Name -eq 'project'`), by a pattern with a
  backslash or one that every path fits (`$_.FullName -match '\\\.git'`, `-match 'p'`), or by a test without the file
  (`? { 1 -eq 1 }`);
- the methods of a list (`(gci -Force).ForEach({ ri $_ -r -fo })`), what a loop gives to a variable
  (`$x = foreach ($f in gci -Force) { $f }; $x | ri -r -fo`), what a function or a block gets as its argument
  (`function C($d) { ri $d -r -fo }; C .git`), and a `continue` with a label;
- another file that `del /s` or `gci -Recurse` finds by a plain name in a folder that is always kept: `del /s config`;
- the removal of a file after a `cd` to a kept folder other than `.mir`, as on macOS: `cd secrets`, then `del /q *.txt`;
- a text that a pipe of PowerShell brings to `bash`, and the content of a file that goes to any shell;
- `pushd` of Git Bash, and there the words behind `$(cygpath ...)`;
- a forced removal of a plain name after a `cd` to a folder outside the project, and the way back of `cd -` or over
  two folders at once (`cd docs/api; cd ../..; rm .mir/memory.db`), as on macOS, and the one of `Pop-Location` from there;
- a removal by a variable in more than 40 blocks in each other;
- rare spellings of `cmd`: a redirection in front of its command, `=` in place of a space, an `if` with spaces around its
  signs (`if a == a rd /s /q .git`), a title or a folder behind `start` (`start /d . cmd /c ...`), a command of `cmd`
  itself there (`start /low /b rd /s /q .git`), options behind the name (`rd .git/s/q`), and `cmd` by a variable
  (`& $env:ComSpec /c ...`, `$COMSPEC` in Git Bash);
- the folder of `Start-Job -WorkingDirectory .mir { ... }`, and that `% -Parallel { cd docs }` ends its `cd`;
- the words in a variable for a program (`$a = '-C . push --force origin main'; Start-Process git $a`), a folder by
  `${env:ProgramFiles(x86)}`, `$env:OneDriveCommercial` or `GetFolderPath('Desktop')`, `codex.ps1` in Git Bash, and
  what a pipe of Git Bash brings to `cmd` through another program or `echo -e` (`echo 'rd /s /q .git' | tee a | cmd`);
- a download into a shell behind `winpty`: `curl ... | winpty pwsh -`;
- a text of PowerShell that begins with a byte order mark;
- `rebase`, `reset` and `filter-branch` of a Git with a quoted full name, as on macOS.

A path counts under every name that Windows has for it: `C:\a`, `C:/a`, `/c/a`, `\\?\C:\a`, a short name such
as `PROGRA~1`, another letter case, a dot at its end, `~`, `$HOME`, `%USERPROFILE%`, `$env:USERPROFILE` and
`%HOMEDRIVE%%HOMEPATH%`.
A forced removal inside the project may name its target as `C:\a\build`. In the form `/c/a/build` it is refused, as an
absolute path is on macOS.

### The check at the end of large work

When 10 or more files changed since the last check, `closing-check` lets the session go on once at the
end of a turn. The session then compares the documents and instructions that name what changed, generated
copies, the project's memory and handoff, and the declared checks with the changed files. It repairs what
belongs to the work, lists the rest and gives its final answer again. After a question or a small edit
nothing happens. The number of files decides, never the words of the prompt.

- **What counts.** Files of commits made since the start of the session, and files that are dirty now
  and were not, or differ from then. New files that Git does not ignore and deletions count, and a moved
  file counts at both places. Commits of before the start, merge commits, changes that were taken back,
  `.mir/` and the records of `stop-audit` do not count.
- **Since when.** The first prompt of a session stores the commit and the dirty files in
  `.mir/runtime/closing-check/`. A check stores them anew before it speaks, so the same change is never
  named twice. A state that was not written for 7 days goes when another
  session starts.
- **When it is silent.** The turn was continued by a hook already, Claude Code lists work in the
  background, a merge, rebase, cherry-pick or revert is in progress, the folder is no Git root, `.mir` is a
  link, there is no stored state, or anything fails. It always ends with exit 0.
- **What the text holds.** The number, at most 20 paths, and what `mir check docs` finds, when that takes
  no more than 3 seconds. It has fewer than 1,500 characters.

The files do not say who changed them. Two sessions in one checkout each see the changes of both, and a
commit that somebody else made after the start counts after a pull. In a work tree with more than
20,000 dirty files, or one that Git cannot read in 5 seconds, there is no check.

A project sets the job in its family [`closing_check`](#a-projects-own-values), the account for all
projects in its [global settings](#global-settings). `"except": ["closing-check"]` in the declaration
switches it off as well.

### When Codex cannot run the guard

The registration of `guard-launcher` has `"onFailure": "block"`. Codex 0.173.0 and later then refuse a
tool call when Codex does not start the hook, when the hook runs out of time or when it ends with a
status that is neither 0 nor 2. Without the setting, Codex runs the call. Claude Code does the same from
2.1.295. Older versions of both ignore the key. So a machine on which the guard needs more than 8 seconds
stops every tool call; work goes on when it answers again. A missing or switched-off guard program still ends with 0, so it refuses nothing.

Codex keeps the approval of a plugin's hooks for one content of the plugin, and a session reads it once,
when it starts. So an update of the plugin has these effects:

| Codex session | Until you approve the hooks again | After the approval |
|---|---|---|
| open since before the update | every tool call is refused, in every folder | still refused: start the session again |
| new | every tool call is refused, in every folder | works |

A session that is open since before the first version with this setting keeps the old behaviour. Hooks
that nobody ever approved do not run and refuse nothing.

### A project's own values

A project that needs a central job to write elsewhere, or to keep less, says so in
`harness/project-policy.json`, beside the declaration. The file is a JSON object with
`"schema_version": 1` and one object per job family. A project without the file gets the
default behavior byte for byte, and a key that is absent keeps its default.

- The file is read under the project root the job already has; it cannot choose another root.
  It must be a regular file with no link at `harness` or at the file, at most 65,536 bytes,
  and start with `{`.
- A family the installed binary does not know is ignored. Inside a known family an unknown
  key, a duplicate key, a wrong type or a value outside the allowed set makes that family
  invalid; a duplicate family name or another `schema_version` makes the whole file invalid.
- A link at the file is refused even when it points nowhere; only a path with no entry at all
  counts as no policy.
- With an invalid policy the job writes nothing and prints one line of hook output,
  `{"continue": true, "systemMessage": "harness/project-policy.json (<family>): <reason>"}`.
  It declines visibly instead of running with defaults that would undo a restriction. Family
  `delegation` is the exception: the line is printed and the account-wide mode applies.

`mir-init` writes no policy file; add a key only once the installed plugin reads it. When the
file exists, `plan` prints `policy: <family> valid`, `invalid` or `unknown` per family, in table
order, then unknown names sorted; unknown ones are not refused, as the jobs ignore them. An
invalid family adds `refusal: policy-invalid harness/project-policy.json <family>: <reason>`, an
unreadable file or envelope the same code with the reason alone and no `policy:` lines; either
refuses the conversion. Correct the file and plan again. Until then the guard of a converted project
goes on without the bootstrap gate, so that a session can repair the file, and tells each session once.

Family `stop_audit` is read by `project-hooks stop-audit` and `project-hooks
stop-failure-audit`, including their plugin forms.

| Key | Values | Default | Effect |
|---|---|---|---|
| `stop_directory` | a project-relative directory with `/` between components, at most 255 bytes, no empty, `.` or `..` component | `tasks/sessions` | Where `Stop` records go. Missing components are created as directories; a link at a component is refused with one warning line and no record. |
| `stop_failure_directory` | as `stop_directory` | `tasks/sessions` | Where `StopFailure` records go, with the same rules. Each key applies to its own event only. |
| `assistant_record` | `snippet`, `none`, `chars`, `length_sha256` | `snippet` | What a `Stop` record keeps of the last assistant message: its first 500 characters, nothing, `last_assistant_message_chars`, or `last_assistant_message_length` with `last_assistant_message_sha256`. |
| `non_object` | `skip`, `record` | `skip` | With `record`, an input that is JSON but not an object leaves a parse-failure record with `parse_error` `not a JSON object`. |
| `review` | `environment`, `off` | `environment` | With `off` the stop review never starts, whatever `MIR_REVIEW_GATE` says. |

```json
{"schema_version": 1, "stop_audit": {"stop_directory": "audit/stop", "assistant_record": "none"}}
```

When the audit directory cannot be created, both jobs print one warning line on stderr with
the OS error and the path, exit 0 and write no record.

Family `prompt_submit` is read by `project-hooks prompt-submit`, including its plugin form.

| Key | Values | Default | Effect |
|---|---|---|---|
| `command` | `scripts/mir.sh`, `uv run mir` | `scripts/mir.sh` | The command the retrieval advisory names: `[context-pull] Candidate retrieval: <command> context pull "<references>"`. The plugin adds the advisory only when the prompt names a file, a decision or an ADR, and asks for those names; the direct job asks for the first words of the prompt. A project whose console is its own `mir` under `uv` selects `uv run mir`. |

`note: prompt-submit-silent scripts/mir.sh` means the policy file exists, the plan leaves
`prompt-submit` served with the command `scripts/mir.sh`, and no `scripts/mir.sh` exists or is
planned, so the job stays silent. Set `command` to `uv run mir`, or add the wrapper.

Family `pre_compact` is read by `project-hooks pre-compact` and `project-hooks post-compact`,
including their plugin forms.

| Key | Values | Default | Effect |
|---|---|---|---|
| `handoff` | `refresh`, `preserve` | `refresh` | In `pre_compact`, `preserve` never creates or changes the canonical handoff: the status line says `preserved` for a file and `absent` when there is none. PostCompact accepts curated text without snapshot markers and checks for markers in the recovery file when configured. |
| `recovery_file` | a project-relative file with `/` between components, at most 255 bytes, no empty, `.` or `..` component, backslash or NUL | absent | Allowed with `handoff` set to `preserve`. PreCompact atomically replaces this file with the generated snapshot block, including its markers. The canonical handoff path is excluded. Missing parent directories are created. The plan refuses a `pre_compact.recovery_file` that is the invocation log `.mir/runtime/hook-invocations.jsonl`, lies under it, or is a folder above it, ignoring ASCII case, with `policy-invalid` (`recovery_file conflicts with the invocation log`), and one with a `.git` component or a path that begins with `.mir/memory.db` (`recovery_file is in the repository or on the memory`). An existing file that is not one snapshot block from its begin marker to its end marker is not replaced. That file or a link at the path causes a recovery write error, `[PreCompact] ERROR: Failed to write recovery state.` On a case-insensitive volume a recovery file that differs from the handoff path only by case passes the plan and fails with that error when the job writes; choose another path. |

Family `session_end` is read by `project-hooks session-end`, including its plugin form.

| Key | Values | Default | Effect |
|---|---|---|---|
| `handoff` | `refresh`, `preserve` | `refresh` | With `preserve`, SessionEnd never creates or changes the canonical handoff. |

Direct `pre-compact` and `session-end` print policy errors as
`[PreCompact] ERROR: harness/project-policy.json (<family>): <reason>`.

Family `post_edit_check` is read by `project-hooks post-edit-check`, including its plugin form.

| Key | Values | Default | Effect |
|---|---|---|---|
| `credential_detail` | `first_three`, `presence` | `first_three` | With `presence`, the credential advisory omits its line numbers. The debug advisory keeps its line numbers. |

Family `post_edit_memory_sync` is read by `project-hooks post-edit-memory-sync`,
including its plugin form.

| Key | Values | Default | Effect |
|---|---|---|---|
| `scope` | `native`, `adr_markdown` | `native` | With `adr_markdown`, sync runs only for otherwise eligible Markdown paths whose resolved project-relative spelling starts with `docs/decisions/adr-`, including nested paths under that prefix. |
| `fact_scope` | `off`, `adr_markdown`, `decisions_markdown` | `off` | An edited record also becomes facts, through `memory ingest-md` before the sync: with `adr_markdown` a path as in `scope`, with `decisions_markdown` any Markdown file under `docs/decisions/`. `scope` never implies it. |

One edit stores at most 16 records and shares 25 seconds with the sync. What is not stored is
named on standard error with the command that repeats it, and the job exits 1.

Family `merge_gate` is read by `project-hooks pre-merge-gate`; its plugin form runs only when the
declaration serves the `pre-merge-gate` side job. When `harness/project-hooks.json` exists but
cannot be used, the plugin form prints `[merge-gate] the gate did not run: <path> cannot be used`
on standard error, naming the file, and exits 0; repair the declaration, because until then the
gate does not run. The guard goes on with the refusals that need no declaration. It leaves out only
the bootstrap gate, so that the file can be repaired, and tells each session once what is off. A `harness/project-hooks.json` that is a JSON object without a `delivery` member
is a legacy hook definition, not a plugin declaration: the plugin form stays silent there and
exits 0.

| Key | Values | Default | Effect |
|---|---|---|---|
| `mode` | `off`, `pr_gate` | `off` | With `pr_gate` the job checks merge commands run through Bash. With `off` it reads no input and allows every call. |
| `missing_sanitize_list` | `warn`, `silent` | `warn` | With `silent`, the job does not warn when no restricted-string list is configured. |

Family `delegation` is read by the delegation check of the plugin's `PreToolUse` hook, by the
direct `delegation-gate` and by the executor.

| Key | Values | Default | Effect |
|---|---|---|---|
| `mode` | `force_codex`, `force_claude`, `select`, `per_project`, `unrestricted`, `user_command_priority` | the account-wide mode | This repository's own delegation mode. Only `force_codex` blocks Claude sub-agents. |

The account-wide mode is `delegation.mode` in `.mir/model-routing/sub-agent-policy.json` under the
home of the account (never `HOME`). One change there reaches every project that sets no mode of its
own, without a new file in any of them. When neither file sets a mode, it is `unrestricted`.
`config/model-routing.lock.json` and `config/sub-agent-policy.json` do not decide it.

The family cannot let a Claude sub-agent start Codex. Only the account file can, with
`"claude_sub_agent_codex_launch": "allowed"` in its `delegation`; without a readable account file
that says so, the launch is refused. An invalid account file is named in one line, like an invalid
family, and the default mode applies.

Family `memory_write` is read by `mir memory insert` in the project of the current directory. It is
no job: an invalid policy file makes `insert` refuse with exit 2, because a file that cannot be read
does not say whether it asks for the check.

| Key | Values | Default | Effect |
|---|---|---|---|
| `arguments` | `strict` | none | With `strict`, `mir memory insert` refuses what `mir memory replace` refuses: a subject or predicate that is not canonical, a blank object or one above 65,536 bytes. |

Without the family both commands still refuse what no project can want: a blank subject, predicate or
object, a subject or predicate that holds a control character or a line end, and a subject that starts
with a slash or has a part `..`. `mir memory query` refuses a blank question and a `--limit` outside
1 to 1000. The exit code is 2.

`mir memory insert` and `mir memory replace` store how a fact was reached:

| Option | Values | Effect |
|---|---|---|
| `--method` | `authored`, `measured` | The fact is stated, as is every fact without a method and every fact from a Markdown file. |
| `--method` | `extracted`, `inferred`, `imported` | The fact is automatic. It needs `--source`. |
| `--source` | one line, at most 300 characters | Where the fact came from: a path, a run, a link. Only together with `--method`. |

An automatic fact never ends a stated one. `mir memory replace` refuses that with exit 2 before it
writes, and names the facts: use `--method authored` if a person or the source document said the
value, or keep both with `mir memory insert`. An automatic value ends other automatic ones, and a
stated value takes the place of any. A value that is active already stays as it is, with the method
it has; only a stated value replaces an automatic fact with the same text. `mir memory query` and
`mir context pull` print the method of an automatic fact in brackets, `mir context pull --json` as
the key `method`, and `mir memory inspect` shows the method and the source of every fact that has one.

Family `plan_cursor` is read by `mir loop next` and `mir loop mark` in the current directory. It is no
job either: an invalid policy file makes both refuse with exit 1, because the other section of the plan
could hold finished or old work.

`next` answers `BLOCKED` with the reason `no_machine_steps` when the section has no `Step N:` line with
a status word. That does not say that work is blocked, only that the cursor finds no step to read: read
`tasks/plan.md` itself. A step that is marked `BLOCKED` gives its own `reason=...`, or `circuit breaker state=open`
when the line holds none.

| Key | Values | Default | Effect |
|---|---|---|---|
| `section` | `first`, `first_open`, `active`, `marked` | `first` | Which section of `tasks/plan.md` the cursor reads: the first one, with `first_open` the first one that has an open step, with `active` the first one whose heading is `Active`, alone or with a blank and an em dash (U+2014) behind it, or with `marked` the first one with an open step whose heading holds the word `ACTIVE` or `IN_PROGRESS`, else the one of `first_open`. Without such a section `next` answers `BLOCKED` with the reason `no_active_section`, and `mark` refuses. With `active`, `mark` never changes a step of another section. |

Family `context_pull` is read by `mir context pull` in the project whose memory it searches. It is no
job either: an invalid policy file makes the pull refuse with exit 2. A count is a whole number of at
least 1, written as a string: `"max_results": "20"`.

Without the family a pull still refuses, with exit 2 and one line that names the argument, a blank
query, a `--k` outside 1 to 50, and a `--path` that names nothing inside the project: an absolute or
blank one, or one with `..`. `max_results` can only lower the 50. When no document matches inside
the paths that `--path` names, the answer says so and names the call without it; with `--json` the
line stands in `notices`, and `degraded` is `true`. `--path` names a file or folder from the root of
the project; an archive may lie in any folder there.

| Key | Values | Default | Effect |
|---|---|---|---|
| `max_query_bytes` | a count | no limit | A longer query is refused with exit 2 before any work. The line names the limit. |
| `max_results` | a count | none, `--k` ends at 50 | A larger `--k` is refused in the same way. Without `--k` a pull gives at most this many hits. |
| `max_answer_bytes` | a count | no limit | A longer answer ends after the last whole hit that fits and says how many hits it left out: in its last line, or in `left_out` with `--json`. |
| `fail_when_only_outdated` | `false`, `true` | `false` | When every hit is outdated, the answer says so in its first line, or with `only_outdated` in the JSON. With `true` such a pull ends with exit 1, otherwise with 0. |
| `facts` | `all`, `linked_documents` | `all` | With `linked_documents` an answer holds only facts that the store links to an indexed document, without `--history` to an active one; the others take no place among the results. For a project that keeps a private ledger in the same store. `mir memory query` still finds every fact. |

Family `documents` is read by `mir check docs`, the merge gate and `mir memory render`. An invalid
policy file ends the two commands with exit 2 and stops the merge. A list holds project-relative
paths: `"check_paths": ["tasks/plan.md"]`.

| Key | Values | Default | Effect |
|---|---|---|---|
| `check_paths` | a list of files | none | Further documents that are read like an instruction file. A file of the list that does not exist is a finding. |
| `memory_map_exclude` | a list of path beginnings | none | Documents that `mir memory render` leaves out of the memory map when the call has no `--exclude-path`. |

Family `closing_check` is read by `project-hooks plugin closing-check` and, at the first prompt of a
session, by `project-hooks plugin prompt-submit`.

| Key | Values | Default | Effect |
|---|---|---|---|
| `mode` | `continue`, `notice`, `off` | the account's value, else `continue` | With `continue` the session goes on once. With `notice` only the person sees a line and the session ends. With `off` nothing happens. |
| `files` | a whole number from 1 to 10000, without quotes | the account's value, else 10 | From how many changed files on. |

```json
{"schema_version": 1, "closing_check": {"mode": "notice", "files": 25}}
```

### Checking the documents

`mir check docs` checks the project in the current directory and changes nothing. A finding is one
line, `<file>:<line>: <rule>: <what is wrong>`; `--json` gives one object. It exits with 0 when
nothing is wrong, 1 with findings, and 2 when it could not run. A warning is no finding.

| Rule | What it reports |
|---|---|
| `missing path` | A path that does not exist: in a link of an instruction file or a file below `docs/`, in a code span of an instruction file, in the folder list of `ARCHITECTURE.md`, or in the lists of the Profile that `mir context pull` gives to a session. |
| `path outside the project` | A relative path that leads out of the project. |
| `decision status` | A record `docs/decisions/adr-*.md` without a known status, or an accepted one that names a successor. |
| `decision link` | `supersedes` and `superseded_by` that do not name each other, or name a record that does not exist. |
| `decision index` | A record that `docs/decisions/README.md` or `INDEX.md` does not name, when there is one. |
| `link to a computer` | A warning: a link to a file of one computer, such as `~/…`, `file:` or a home folder of macOS or Linux. |
| `missing path` as a warning | A code span of an instruction file starts with a folder of the project and names something that does not exist, but could also be a name of another kind. |
| `decision number` | A warning: an instruction file names `ADR-<number>`, and the project has records but none with that number. |
| `old generated file` | A warning: `docs/memory-map.md` or `tasks/lessons.md` is not what the memory store would write now. |

Instruction files are `AGENTS.md`, `README.md`, `ARCHITECTURE.md`, `llms.txt`, every `CLAUDE.md`, the
roles and skills below `.claude/`, the two generated files and the files of `check_paths`. Fenced blocks,
patterns and placeholders are not read, nor is a folder `archive`, `_archive` or `history`. A path
may be absent when Git ignores it or the Profile declares it as generated, secret, runtime or optional.
A sentence that says that a path is not there names it without backticks.

### Global settings

The values that are the same in every project stand in one file,
`.mir/model-routing/sub-agent-policy.json` under the home of the account (never `HOME`): the
delegation mode, the model tiers, the default route and the category routes with their efforts,
the spawn limits and, when somebody adds it, the member `closing_check`. A project can set its own mode,
its own closing check and routes of its own; every other value comes from this file for all projects.
The hook and the executor read it, and a change counts from the next call on.

| Layer | Place | Who changes it |
|---|---|---|
| project | `harness/project-policy.json` for the mode and the closing check, `routes` in `config/model-routing.lock.json` for routes | the project, through the control plane for the lock |
| account | `.mir/model-routing/sub-agent-policy.json` in the home of the account | the control plane, or a person |
| release | inside the installed plugin | a new release |

With a valid account file the `policy` in a project's `config/model-routing.lock.json` decides
nothing: it is a copy for a machine without that file, and it fills no gap of the file. The lock
still decides what is the project's own: `routes`, `claude` and `agent_criteria`. A route in `routes`
stands before a shared one of the same name.

A lock with `"form": "own"` has no such copy. Without a valid account file it answers the project's own
routes, and `policy-resolve` refuses every other category with exit 2.

A release carries defaults for the whole file. The `SessionStart` job looks after the file, in each
project whose declaration serves `session-start`. It prints one line at most, which starts with
`[mir] global settings:`, and it never stops a session.

| The file | What the job does | What it prints |
|---|---|---|
| does not exist | It writes the defaults, with mode 0644, and creates the folders. Sessions that start together leave one whole file. | which release wrote which file |
| was written by a release, nobody edited it, and the installed release has other defaults | It replaces the file. | which release, and the top-level values that changed |
| was written by a release and then edited or made read-only, and the installed release has other defaults | It leaves the file as it is. | that the release has other defaults, and how to compare them |
| was written by a later release than the installed one | It leaves the file as it is. | nothing |
| has no member `release` | It leaves the file as it is: the control plane or a person wrote it. | nothing |
| is a link, is no regular file, or cannot be read as one JSON object without a repeated key | It leaves the file as it is. | the reason |
| cannot be written | Nothing changes. | the error |

The member `release` holds the version of the release and the SHA-256 of the other values, so spacing
does not count as an edit. To take the file over, remove that member: from then on no release
touches the file. To get the defaults back, delete the file; the next session writes it again.

The member `closing_check` holds `mode` and `files` as in [the family of a project](#a-projects-own-values):
`"closing_check": {"mode": "notice", "files": 25}`. Each value counts where the project sets none. A
release writes no such member: its defaults, `continue` and 10, stand in the program, and a file without
the member stays valid. An invalid value is named in one line and the defaults of the release count.
Programs of 0.18.0 ignore the member. Adding it to a file that a release wrote is an edit: later
releases leave that file as it is.

`mir settings` shows, for the project around the current folder, the mode, the permission to start
Codex through a Claude sub-agent, the default route and each category route, every one with the layer
it comes from. The layer `lock` is the copy above; it shows up only without a valid account file, and
`none` stands in its place where the lock has no copy. A
route from `project` stands in `routes` of the project's lock, or in its `config/sub-agent-policy.json`,
which counts only where no shared layer has routes. The mode and the number of the closing check follow,
and at the end the values that the project sets in its family `context_pull`.
`mir settings --diff-release` lists each value in which the account file differs from the defaults of
the installed release. The command only reads. To change a value, edit the account file, or let the
control plane render it.

### Asking for a setting from inside a repository

The runtime-continuity skill of the account plugin ships `references/settings-catalog.json` and
the steps in `references/project-settings.md`. The catalogue lists the jobs, side jobs, policy
keys and deny-list row forms of the installed release, the file each is set in
(`harness/project-hooks.json`, `harness/project-policy.json` or `.ai-harness/deny-list.yaml`)
and its class in the member `agent`: an agent writes an `apply` row, writes a `confirm` row only
after the person agrees, and never writes a `never` row, such as the guard exception or a
weakened deny-list row. The shipped catalogue has 41 rows: 19 `apply`, 20 `confirm` and 2
`never`. Every job exception except the guard's is `confirm`, as is adding a deny-list row and
each policy key with a `loosens` value that switches a check off: `stop_audit.review` (`off`),
`pre_compact.handoff` (`preserve`), `merge_gate.mode` (`off`),
`merge_gate.missing_sanitize_list` (`silent`), `context_pull.facts` (`all`), `closing_check.mode`
(`off`) and `delegation.mode` (every mode but `force_codex`). So `pre_compact.handoff = preserve` needs
confirmation, while `session_end.handoff` is `apply`. A `never` request, or one the catalogue does not cover, becomes one line in
`harness/requests.jsonl` for the control plane to answer. Plugin switches are not catalogue
rows; they follow the [repository kind](#repository-kinds).

## Guard copies

On every route, when the declaration after conversion serves the `pre-tool-use` guard, a
`.claude/hooks/pre-tool-use.sh` whose bytes match a published version is deleted and its
registrations in `.claude/settings.json` and `.codex/hooks.json` are removed, instead of being
refused `double-pre-tool-guard`. On a Kit route only the hook documents the route keeps are
edited. `.claude/settings.local.json` is never edited: a registration of the guard there is
refused `reference`.
The published versions come from the public guard index built into the tool. A changed, linked
or unreadable guard script keeps the refusal. On a Kit route such a script also keeps every Kit
helper copy it names, and each one a kept helper names in turn, with the note below; one that
cannot be read keeps them all.

The guard's helpers that the same index lists go with it, unless a file that stays names them:

- A helper is kept when its file name is named by a settings document (`.claude/settings.json`,
  `.codex/hooks.json`, `.claude/settings.local.json`) as the plan leaves it, another kept
  helper, or a regular file in these places: directly in `.claude/hooks`, `.claude/hooks/_lib`,
  `.claude/hooks/lib`, `.githooks` and the Git hooks folder `.git/hooks` (not its `.sample`
  files); in `.husky` and `scripts` down to eight folder levels; a top-level `Makefile`; and the prose locations of the
  `reference` scan. A helper also stays when a file that may call it cannot be followed (a
  link, a `.git` file, a folder below the search depth or an unexpected folder in the hook
  folder); the note then names that path. The plan prints
  `note: guard-helper-kept <helper> <file that names it>`.
- The search lists at most 2,000 files and reads none over 1,048,576 bytes. When it reaches
  either limit, or a folder or file cannot be read, every helper is kept, and the note names
  the path where the search stopped.
- Every other helper is deleted when an index holds its bytes. Otherwise the plan refuses
  `copy-changed <helper> pre-tool-use`; restore a published version, or remove the file.
- `.claude/hooks/_lib`, `.claude/hooks/lib` and `.claude/hooks` are pruned, in that order, when
  every entry in them is deleted.

The guard delete, its helpers and the prunes come after the declaration write. When the guard
script is already gone, a rerun still deletes the indexed helpers and prunes the emptied
folders; a helper neither index holds then stays as the project's own, and a guard registration
is removed where the edit is proven in a document that is not generated.

`--guard-index <file>`, given at most once, adds an index the caller supplies: a regular file of
at most 1 MiB with one `path<TAB>sha256` row per line, each ending in LF, the digest in lowercase
hex, for a path the public index covers. A guard or helper whose bytes it lists is deleted like a
published one. Any other content, such as a row for another path, refuses the plan on every
route with `guard-index-invalid`; correct the file and plan again.

## Declare project tests

Use `--tests` only with authorization for the adoption shown in the plan. Review the
ordinary conversion operations too. The extra option can create one file,
`harness/project-tests.json`, after conversion succeeds. It runs no project command,
installs nothing and leaves the adoption receipt digest rules unchanged.

```sh
mir-init plan ./demo --tests --json
mir-init apply ./demo --tests --tests-plan "$reviewed_digest"
```

Copy `tests.digest` from the reviewed plan into `reviewed_digest`. Pass the same adoption
options, including any `--kind`, to both commands. Plain `apply ./demo --tests`
computes a fresh plan and rechecks its inputs before creation. Use `--tests-plan` to
reject drift from a separate preview. Review `tests.action` (`create`, `skip` or
`refuse`), the proposed `contract`, its origin and any gaps. A valid existing
declaration is skipped byte for byte, including an empty draft.
Correct conflicts, links, duplicate keys or stale references locally and plan again.
Omit `--tests` to leave this file out of the operation entirely.

The draft uses references to the Kit's root `commands` for `test`, `build`, `lint` and
`generated_parity`. It ignores `common_harness.commands`. The
[Kit schema](../../recipes/project-agent-kit/project-agent-kit.schema.json) defines
the recognized argv. A changed command outside the selected pattern yields
`stale-kit`. Each proposal uses the integration level, the adapter `validator` and the
admission `auto`, so `mir test run` can start it as it is, one check for each request.
Review those choices and the claims against the actual wrapper in the plan. In the file, set
`admission` to `approval` or `off` for a check that nothing may start. The wrapper hides the
framework, so its exit code is all that a run reads; declare the argv of the framework with
its own adapter to get counts and names of failed tests. The draft uses
the Kit project slug or, without a Kit, the slug of `.mir/repo-profile.toml` and
then the directory name. A project ID starts
with a lowercase ASCII letter and contains up to 64 lowercase letters, digits,
dots, underscores or hyphens. When none of the three is one, supply a reviewed
declaration with a valid project ID. Without eligible commands the draft has
`checks: []` and lists the gap `no-checks`. A project can declare argv directly.

The draft gives `test` and `build` the claim `product`, `lint` the claim `safety`
and `generated_parity` the claim `reader`.

When the declaration cannot be prepared, the plan is `blocked` and `tests` has
`action: refuse` with one reason:

| Reason | Cause |
| --- | --- |
| `unsafe-path` | The target cannot be made absolute or is not a directory that can be pinned. |
| `invalid-kit` | The Kit record does not parse. |
| `invalid-contract` | The existing declaration does not parse. |
| `invalid-project` | Neither the Kit slug, the Profile slug nor the directory name is a valid project ID. |

`invalid-plan` blocks a plan whose conversion operations cannot be encoded.
`tests.digest` is the SHA-256 of the tag `test-plan-v1`, the target path, the action,
the declaration bytes, the Kit bytes and the conversion operations, each with its
length.
For example, a reviewed project test might use

```json
{"v":1,"kind":"contract","project":"demo","scratch":"private","checks":[
  {"id":"demo.unit","level":"unit","claim":"product","command":{"argv":["uv","run","--locked","pytest","tests"]},"cwd":".","adapter":"pytest","recipe":"offline-py","timeout_s":180,"admission":"approval"}
]}
```

From the project root, send one UTF-8 request to the account console `mir`.

```sh
printf '%s\n' '{"v":1,"kind":"inspect","source":{"working":true,"add":[]}}' | mir test inspect
```

Exit 0 returns a view of declarations and runs nothing. Each row shows the check, its
resolved argv when known, and what `test run` would do with it: `runnable`, the
`refusal` reason if it would not start, and `tool`, the file that would run. A bare tool
name is looked up once in the caller's PATH. File metadata distinguishes a missing local
tool (`tool-missing`) from a file that the system does not start (`tool-not-executable`): on Unix one
without execute bits, on Windows one that does not end with `.exe`, `.com`, `.cmd`, `.bat` or `.sh`.
`effective` is `auto` for a runnable check and `blocked` for any other. `reason` names
what a runnable check still lacks: `tool-unpinned` for a bare name and
`backend-unavailable` for a local file, because this version has no isolated backend. The
contract digest covers the exact declaration and any referenced Kit bytes. Input, policy
and backend are null, because there is no snapshot, no host policy and no isolation. A
view proves no test outcome.

### Run one declared check

```sh
printf '%s\n' '{"v":1,"kind":"run","project":"demo","contract":"<contract of the view>","input":null,"policy":null,"source":{"working":true,"add":[]},"level":"unit","ids":["demo.unit"],"test":null}' | mir test run
printf '%s\n' '{"v":1,"kind":"show","run":null}' | mir test show
```

`run` starts one check as an ordinary child process of this host in the project's own
working tree. Nothing isolates it, so it can do what the same command does in your shell.
Only the declared argv runs, without a shell. An empty `ids` selects the whole level, and a
selection of more than one check is refused. `test` may name one test: a pytest node ID
with `::`, a cargo test path, a dotted unittest name or, for Flutter, the test file, `::`
and the name with its groups (`test/cart_test.dart::cart price`). It is refused with
`no-exact-test` when the declaration already selects tests or hides the framework behind a
wrapper.
A cargo path alone builds and starts every target of the crate. Put the target before a
slash to build that one: `scenarios/cart::price` runs `cart::price` of
`tests/scenarios.rs`, and `lib/cart::price` runs a test of the library.
With the adapter `flutter` declare `flutter test` as you type it: the console
puts `--reporter=json` at the end of the command, `resolved` shows it, and that report
decides. A script that starts the tests has to pass its arguments on.
`auto` runs. `approval` and `off` are refused, and the request cannot override them. The
adapter `steps`, a commit and an overlay are not built.

The child gets a closed stdin, its own process group, the declared deadline and the
caller's environment without variables whose names look like credentials; `env_removed`
names them. At the deadline, or when the console gets SIGINT or SIGTERM, the whole group
gets TERM, and KILL as soon as the started process has ended or after two seconds. What
the check leaves running in its group is ended too. A process that opened its own session
is outside of the group and stays.

On Windows a job takes the place of the group. At the deadline, and when the console ends in
any way, the system ends every process in it at once: nobody asks the check to clean up, and a
console that was stopped writes no record. A bare tool name gets the endings `.com`, `.exe`,
`.bat` and `.cmd` in this order. A `.sh` file of the declaration and a bare `bash` run with the
Bash of Git for Windows. So one declaration with `scripts/verify.sh` serves every system.

The status comes from the exit code and the framework's own report together:

| Status | Exit | Meaning |
| --- | --- | --- |
| `passed` | 0 | Exit 0, a complete report, at least one executed test and no failed or errored one. |
| `failed` | 1 | The report names a failure or an error and the exit code agrees. |
| `exit-hides-failure` | 1 | The report names a failure, but the command ended with 0. |
| `exit-without-failure` | 1 | The report is green, but the command did not end with 0. |
| `no-tests` | 4 | No test was executed. Skipped tests do not count, expected failures do. |
| `no-summary` | 4 | The framework's final summary is missing. |
| `output-cut` | 4 | A stream with the report passed 4 MiB, so the rest was not read. |
| `unclear-report` | 4 | Several summaries from a framework that prints one, or an unknown outcome. |
| `timeout`, `cancelled`, `signaled` | 4 | The deadline, a signal to the console or a signal to the child ended it. |
| `not-reaped`, `not-recorded` | 4 | The group could not be confirmed empty, or the record could not be saved. |

A `validator` declares that its exit code is its meaning. Exit 0 passes, `observed` says
`exit-code` and nothing more was seen. `counts` holds null for a number that the framework
does not print. Up to 20 failures carry the name, the phase and the last 2048 characters
of the message, with credentials redacted.

Each run leaves `result.json`, `stdout.log` and `stderr.log` under
`<temp dir>/mir-test-runs/<project>/<run>/`, readable by the owner only (on Windows by the
access list of the folder). The logs are not
redacted. The newest 20 runs of a project stay. `run` writes nothing into the project or the
account. `show` reads one run by its ID, or the newest of this checkout with null, compares
the logs with the digests of the record, reports `contract_changed`, and never runs
anything. The record is a local note, not proof against someone who can edit it.

### Ask whether a check notices a defect

Not on Windows: `prove` answers `platform-not-built` there and touches nothing. Nobody has shown
on that system that the files come back when the console is ended in the middle.

```sh
printf '%s\n' '{"v":1,"kind":"prove","project":"demo","contract":"<contract of the view>","input":null,"policy":null,"source":{"working":true,"add":[]},"level":"unit","ids":["demo.unit"],"test":null,"break":{"revert":["src/price.py"],"base":null}}' | mir test prove
```

`prove` takes the request of `run` with exactly one ID and a `break`, one of

- `{"revert":[<path>,...],"base":null}`: the files get the bytes that a checkout of `HEAD`,
  or of the commit in `base`, would write. A file that the commit does not have is absent.
- `{"patch":"<unified diff>"}`: a diff with `a/` and `b/` paths from the project root, as
  `git diff --relative` prints it. It applies at its stated lines, without offset or fuzz.
  This needs the `git` program but no repository.

It runs the check, which has to pass, breaks the files in the working tree itself, runs the
same check again and puts the files back. The deadline counts for each of the two runs. The
answer has the fields of a `run`, taken from the broken tree, and besides them `first` (the
status and counts of the first run), `broken` (the status of the second run, or why it did
not start), `break` (with the full commit ID or the digest of the patch) and `files`.

| Status | Exit | Meaning |
| --- | --- | --- |
| `caught` | 0 | A test ran in the broken tree and failed. |
| `not-caught` | 1 | The check still passed. |
| `already-red` | 4 | The check did not pass before the break. Nothing was touched. |
| `not-a-test-failure` | 4 | A compile, import, collection or fixture error, no tests, a deadline, a signal or a cut report. A broken build proves nothing. |
| `changed-meanwhile` | 4 | Somebody else changed a file. The newer bytes stay, and `saved` names a copy of the earlier ones. |
| `not-restored` | 4 | A file could not be written back. The next call tries again. |

Read the failure before you rely on `caught`: a test that imports the product in its own body
also fails on a syntax error. For a `validator` a non-zero exit is all that can be seen, and
`gaps` holds `exit-code-only`.

The earlier bytes and modes are on the disk before the first write, in a directory that only
its owner can open. It lies on the storage of the project, not in the temporary directory:

| Project | Directory |
| --- | --- |
| Git ignores `.mir/runtime`, or there is no repository | `.mir/runtime/mir-test-prove/<run>/` |
| Any other work tree, and a break that changes a `.gitignore` | `mir-test-prove/<run>/` in the Git folder of this work tree (`git rev-parse --absolute-git-dir`) |

So Git never lists it as an untracked file. The directory goes away once every file is
restored. It stays when it holds a copy that `saved` names; remove that one yourself. The logs
and the result stay in the temporary directory as for `run`.

After SIGINT and SIGTERM the files are put back before the exit. When the console is killed in
another way, the next `mir test` call in the same checkout puts them back, also after the
system emptied its temporary directory, whatever the call asks for except `--help`, and its
answer lists them in `restored`. It also finds what an older version left in the temporary
directory. Until that call, do not move the checkout and do not remove ignored files
(`git clean -x`). Restored files are new files with the old bytes and mode and a later
modification time, so build tools take them for changed. Extended attributes and access lists
are not kept.

A `prove` works alone in its checkout: it is refused with `check-running` while another check
runs there, and `run` is refused with `prove-running` while it works. Other worktrees of the
project are not affected. On a volume without file locks it is refused with
`lock-unavailable`. When a running service or another session uses the working tree, do this
in a separate worktree.

Refused before anything is touched, with the path in `field`: `unsafe-path` (outside of the
project, a link, a directory, a file with a second hard link, a missing directory),
`protected-path` (Git's own files, credentials by name or by the profile's
`boundaries.secrets`, the declaration, the Kit record), `empty-break` (the bytes of a named
file would not change), `repeated-path`, `too-large` (over 1 MiB), `too-many-files` (over
20), `unknown-base`, `binary-patch`, `invalid-patch` and `patch-mismatch`. `no-durable-record`
says that there is no repository and that `.mir`, `.mir/runtime` or the directory in it is a link
or a file. When the directory cannot be written after the first run, the answer is
`record-unavailable` with exit 4 and nothing is broken.

For all four verbs, exit 2 reports invalid input, 3 a refused request (including a
missing declaration) and 4 an error. `show` ends with 0 for any record that it can read,
whatever its status.

## Repository kinds

`--kind <id>` chooses a repository kind shipped in [`config/repo-kinds/`](../../config/repo-kinds/):
`app`, `consultation`, `documents`, `operations` or `pipeline`. Each kind lists the plugins it
switches on and the jobs a new declaration leaves to the project. The shipped kinds switch on
`mir-core`, `mir-lifecycle-hooks` and `mir-mcp`, with `mir-code` for `app` and `operations`,
`mir-content` for `consultation` and `documents`, and both for `pipeline`; they leave no job to
the project. A kind never overwrites a file, and it writes no policy file.

With `--kind`, the plan:

1. Writes the record `harness/project-kind.json`, `{"schema_version":1,"kind":"<id>"}`, when it
   is absent, before the declaration.
2. Without a declaration file, gives the new declaration the kind's `except` list, unless
   `--except` is given, which replaces it as a whole. It prints
   `kind-default: harness/project-hooks.json except <jobs>`, with `none` for an empty list.
3. Inserts into `.claude/settings.json` an `enabledPlugins` entry `<plugin>@<marketplace>` for each
   plugin of the shipped marketplace, `true` for the kind's plugins and `false` for the others,
   keeping every other byte, and prints `kind-default: .claude/settings.json enabledPlugins
   <key>=<bool>,...`. For a hand-written config it appends to `.codex/config.toml` a
   `[plugins."<key>"]` table with `enabled = <bool>` for each of the same keys, and prints
   `kind-default: .codex/config.toml plugins <key>=<bool>,...`. Missing folders get a `mkdir`. A
   key already present is kept and printed as `kind-skipped: <file> <member>.<key> exists`.

When the opt-in conversion also edits `.claude/settings.json` and a switch is missing there, the
plan lists two `write` lines for it. The first, before the declaration, adds only the switches to the file on disk; the
second, after the declaration, is the conversion's registration edit on top of the first. Apply
proves the second against the bytes of the first. After an interruption, run the same command
again.

A repository whose `harness/project-hooks.json` already holds a declaration receives only the
record: the plan prints `kind-skipped: harness/project-hooks.json exists` and
`kind-skipped: <file> exists` for each settings file present. `--switch-plugins`, allowed only with
`--kind`, plans the switches there too. In a Kit conversion that replaces the legacy definition,
the switches are planned in the same run: a Kit-rendered `.claude/settings.json` that the
conversion deletes is replaced, in one write before the declaration, by a file holding only
`enabledPlugins`, which later plans leave alone like every settings file without `hooks`. The kind's `except` list does not apply there, because the declaration file exists.

The plan prints `kind: <id> to-write` while the record is still to be written, `kind: <id> recorded`
for a valid record, and `kind: unreadable` for a record that cannot be read or is not that form;
such a record is never rewritten. A repository with a record prints the line without `--kind`
too. The JSON plan carries a `kind` object with `id`, `state`, `defaults` (`path`, `detail`) and
`skipped`. When a generator needs to be rerun, the object includes a `regenerate` array of paths.

| Refusal code | Path | Meaning and action |
|---|---|---|
| `kind-differs` | `harness/project-kind.json` | The record names another kind; the `kind:` line shows it. Pass the recorded kind, or change the record by hand. |
| `kind-record-unreadable` | `harness/project-kind.json` | The record prints `kind: unreadable`, and `--kind` would write the kind's defaults or switches: the repository holds no declaration, or `--switch-plugins` is given. An unreadable record cannot show which kind wrote the files. With a declaration and without `--switch-plugins` the plan is not refused. Repair the record, or remove it so that the plan writes a new one. |
| `kind-settings-rendered` | `.claude/settings.json` | `scripts/render-hook-configs.py` exists and the plan keeps it. The renderer rewrites the whole file, so a switch written there would be lost. Plan without `--kind`. |
| `kind-settings-unreadable` | `.claude/settings.json` | The file is not UTF-8 or not a JSON object, its `enabledPlugins` is not an object, or it holds `enabledPlugins` more than once, so the inserted switches cannot be proven. Correct the file. |
| `kind-settings-invalid` | `.codex/config.toml` | The file is not UTF-8 or not TOML, or its `plugins` is not a table or is an inline table. Correct the file. |
| `kind-settings-generated` | `.codex/config.toml` | A switch key is missing and a generated header or derivative generator script indicates that a generator owns the config. Without a readable generator that declares switch support, the conversion refuses before either CLI's settings are written. Add the generator support below. With a declaration already present, `--kind` without `--switch-plugins` can still write the record. |

### Repository-owned Codex generators

The repository's generator owns all of `.codex/config.toml`. It reads `enabledPlugins` from the
tracked `.claude/settings.json` and maps only keys ending in `@mir-yoke` with a boolean value.
It emits one `[plugins."<key>"]` table per matching key, in source order, with an
`enabled = true` or `enabled = false` line in each table.

Declare support with the whole line `# mir:codex-plugin-switches=1` in
`scripts/generate_codex_derivatives.py` or `scripts/generate_codex_derivatives.sh`.
The planner accepts surrounding whitespace and requires a bounded read without following links.
A config whose first line starts with `# GENERATED FILE` is treated as generated, as is a
config owned by a generator at either of those paths. When a Codex switch is missing and a
generator declares support, the conversion writes the Claude switches and the kind record as
needed and leaves the Codex config to the generator, even if the config does not exist yet.
The plan prints `kind-regenerate: .codex/config.toml` and records the path in `kind.regenerate`
in JSON. After applying the conversion, rerun the project's generator. When all Codex switch
keys already exist, the plan lists them as skipped and omits the regeneration notice.

For example, a POSIX shell generator can call this function from the repository root when it
writes the plugin tables:

```sh
# mir:codex-plugin-switches=1
emit_mir_plugin_switches() {
    python3 - <<'PYTHON'
import json

with open(".claude/settings.json", encoding="utf-8") as settings:
    switches = json.load(settings).get("enabledPlugins", {})

for key, enabled in switches.items():
    if key.endswith("@mir-yoke") and isinstance(enabled, bool):
        quoted = json.dumps(key, ensure_ascii=False).replace(chr(127), r"\u007f")
        print(f"[plugins.{quoted}]")
        print(f"enabled = {str(enabled).lower()}")
        print()
PYTHON
}
```

### Native composition mode

In the supplier source checkout, `scripts/generate_codex_derivatives.sh` runs the
candidate `mir` from `native/handoff-packet` through offline, locked Cargo. It
honors `CARGO_TARGET_DIR` and always selects `--composition` with the reviewed
`config/mir-derivatives.json`. It never selects an installed console, downloads
one, or falls back after a native failure. Direct Python entry dispatches to
the same supplier path; its rendering functions remain the independent legacy
parity oracle.

Use `scripts/generate_codex_derivatives.sh --check` to detect drift without
changing derivative contents, modes, modification times or names. For staging,
set `CODEX_DERIVATION_OUTPUT_ROOT` to an external empty directory; the entry
resolves it physically before passing `--output-root`. `CODEX_DERIVATION_PROFILE`
accepts `core` or `full`; platform and shell options remain explicit. A checkout
whose Profile positively declares `product_adopter` keeps the portable Python
compatibility path, including before adopter slimming removes the supplier
record. The record is a maintainer tool with adopter disposition `remove`.

The `native_handoff` validation job checks candidate self-generation and live
Python/native parity on POSIX. `supported_contracts` builds its own candidate
`mir` before sync verification and retains the project-hook build. Windows
continues running the portable legacy tests.

The native generator writes in place and checks on Windows, too. It writes files with `/` in
every record and no permission bits: a role record has the mode `0644` for each file there. A link
needs the Developer Mode of Windows or an administrator; without it the command ends with status 3
before it writes, and the skill delivery `file-copy` needs no link. A checkout in which Git wrote
links as text files counts as changed.

`mir generate-derivatives --project-root ./synthetic --composition` reads the
project-owned `config/mir-derivatives.json` (`mir.derivatives@1`, renderer contract
1). It also accepts `--check`, `--output-root`, and the platform/shell options.
Without `--composition`, the existing generator behavior is unchanged.

The full form accepts `nested: "tracked-recursive"` for non-hidden, Git-indexed
nested `CLAUDE.md` sources; missing files are skipped and linked or nonregular
sources are refused. `skills.delivery: "file-link-staged"` creates skill file
links in both `.agents/skills/` and `.codex-sync/staging/.agents/skills/`.

The closed `derivatives: {"only":"reviewer"}` form renders only the slug-bound
reviewer skill and read-only agent; `reviewer-and-entrypoint` also copies the root
contract. It requires the exact schema-5 kit inventory and accepts a missing Profile.
Only these files are owned, with no tree pruning. Agent model/effort metadata stays
Claude-only. `--check --output-root DIR` compares existing staged files in this form;
`--skill-profile` is refused.

The closed record selects `agents.instructions` (`full-body` or `sections`),
relative generator-owned paths to `preserve`, and frozen permission keys such as
`approval_policy` and `features.multi_agent`. Preserved paths are omitted from
rendering, comparison, deletion, and the sync manifest. Composition projects the
tracked Claude settings' boolean `@mir-yoke` switches in source order; local
settings never supply switches or permissions.

An optional `derivatives.hooks: "codex-from-settings"` member generates
`.codex/hooks.json` from `.claude/settings.json`, preserving object order and
escaping non-ASCII text. It drops `StopFailure`, root-resolves shared hook
commands, and sets every `SessionEnd` hook timeout to 3. For a synthetic project,
add `"hooks": "codex-from-settings"` inside `derivatives` and remove
`.codex/hooks.json` from `preserve` before recomputing the record digest.

The hooks modes `five-event-project`, `supported-root-path`, and `shared-events`
also read only tracked settings and preserve object order, writing non-ASCII as
UTF-8. They respectively wrap five project events, root-resolve hook paths for
supported events, or remove only `StopFailure`. Missing settings or null/absent
`hooks` yields an empty hooks map; settings must be an object and numbers integers.

The `shared-events-root-exec` mode keeps every event except `StopFailure` and wraps
bare `.claude/` or `scripts/` paths in a repository-root command, preserving UTF-8
and object order. It refuses missing settings or missing/null `hooks`; settings and
`hooks` must be objects, and path suffixes must match `[A-Za-z0-9._/-]+` to be wrapped.
Both root modes also take a path after `"$CLAUDE_PROJECT_DIR"/` or `$CLAUDE_PROJECT_DIR/`
and give the same result as for the bare path.

With `"identity": "family-if-profile-absent"` inside `derivatives`, an absent
Profile may use `.mir/harness-config.json`, for example `{"family_slug":"synthetic"}`.
An existing Profile always takes precedence and must match. Reviewer-only forms
remain digest-checked and refused before writing. Optional `nested` selects `none`,
`project-recursive` (scripts, src, tests, tools), or `immediate-modules` (visible
immediate directories, without filename rewriting or links). Absent `nested` retains
native discovery, including starter. Optional `config` selects `native-agents`,
`agents-fallback`, or `compact-restricted`: all add the AGENTS.md fallback and place
MCP tables last; native enables agents, while compact limits documents to 8192 bytes
and disables default apps and the GitHub plugin. Frozen permission lines stay exact.
Absent `config` retains the native bytes and plugin-after-MCP order.

Four optional full-composition extensions retain renderer contract 1. Records
without them retain their exact output bytes; reviewer-only forms reject them.
All record objects remain closed and reject duplicate members and explicit nulls.

* `agents.instruction_prefix: "config/agent-prefix.md"` reads a bounded UTF-8
  Markdown source through the normal input inventory, refusing links, aliases,
  missing/empty files and escaping paths. LF-normalized, trimmed text replaces
  the fixed role introduction. Prefix, generated tool notice and selected role
  body have one blank line between them; decoded instructions end in one LF.
  Backslashes, quotes and Unicode round-trip through TOML, and every composition
  role TOML is parsed before publication. Role selection and sandbox rules stay
  unchanged.
* `routing: {"policy":"config/task-routing.json",
  "lock":"config/task-routing.lock.json", "role_field":"route_key",
  "compatibility":"config/runtime.json"}` binds rendered roles to repository
  routing. Only `compatibility` is optional. Policy `mainRoute` must belong to
  its nonempty, unique `roles` array. The lock schema is
  `mir-model-routing-lock/v1`; `routes` maps roles to objects containing exactly
  nonempty `tier`, `model` and `effort` strings. Effort is `low`, `medium`, `high`,
  `xhigh` or `max`, also present in `effort_rank` when supplied. Each rendered
  role declares the selected frontmatter field equal to its name, and the
  rendered role set equals the policy set. Root TOML model/effort follow the
  main route; role TOMLs carry no routing metadata. Frozen model/effort keys
  and preserved routing outputs conflict with routing. Compatibility is a
  fixed relative JSON destination under `config/`, distinct from inputs and
  the composition record. Its keys are `_generated`, `model`, then
  `model_reasoning_effort`, with two-space indentation, UTF-8 and final LF.
  `_generated` reads `GENERATED FILE: regenerate from POLICY + LOCK`; the
  manifest maps `POLICY + LOCK` to the compatibility path. Invalid policy,
  lock, coverage, paths or output ownership refuses before publication.
* Generated `.codex/config.toml` ends in exactly one LF and emits no default
  top-level or features personality assignments. `personality: "omit"` remains
  an accepted no-op for existing records. It is the only accepted explicit
  personality value; other values remain invalid. Frozen personality keys
  still conflict with this selector. Without it, explicitly frozen personality
  assignments remain repository-owned selections.
* Generated `.codex/README.md` identifies the actual hook source: project-hook
  definitions, Claude settings selected by the record, preserved repository-owned
  hooks, or no generated hooks. Its header names the relevant inputs. It lists
  frozen root keys (including approval, sandbox and collaboration selections)
  rather than claiming the generator selects none. The ordinary project-hooks
  case without frozen keys retains the existing README text.
* `agents.instructions: "sections"` refuses a role containing a repository
  extension with `extension-requires-full-body` and the role name. Use
  `full-body` to retain the complete extension.
* `hooks: "shared-events-root-approval"` emits only `hooks`, retaining event
  and group order, matchers and handler properties. It rewrites each portable
  relative script path `P` as
  `project_root="$(git rev-parse --show-toplevel)" && CLAUDE_PROJECT_DIR="$project_root" "$project_root/P"`,
  then deep-copies `PreToolUse` into an appended `PermissionRequest`. It never
  renders Claude settings, even when project-hook definitions exist. It accepts
  plain paths and paths preceded by either `"$CLAUDE_PROJECT_DIR"/` or
  `$CLAUDE_PROJECT_DIR/`.
  Paths use `[A-Za-z0-9._/-]+`, with no empty, `.` or `..` components.
  Missing/empty `PreToolUse`, existing `PermissionRequest`, malformed groups,
  empty handlers, non-command handlers, non-string commands, absolute paths,
  traversal, arguments and shell metacharacters are refused. Output uses
  UTF-8, two-space indentation and one final LF.

Optional `skills` selects `delivery` (`file-link`, `directory-link`,
`directory-link-staged`, or `file-copy`), `profiles` (`both` or `full-only`), and
sorted sources such as `[".claude/skills/demo/SKILL.md"]`. Composition-only
`--skill-profile core|full` defaults to `core` for `both` and `full` for
`full-only`; the latter selects no skills under `core`. Foreign skill-tree
entries refuse before writes. Empty `.codex/hooks` directories are omitted.

The repository slug must otherwise match `.mir/repo-profile.toml`. The record digest is
SHA-256 of compact JSON with sorted UTF-8 object keys and the root `digest`
removed. The permission digest covers the exact selected preimage key lines,
including LF, in preimage order. The preimage is always the project's existing
`.codex/config.toml`, including with `--output-root`. Invalid records or changed
frozen lines refuse before writing. A fixed synthetic digest vector is in
`native/handoff-packet/tests/fixtures/derivatives-composition/record.json`.

## Applying the conversion

Run `mir-init apply <target>` with an explicit path. The command runs no Git command,
does not require a clean working tree, and commits nothing. It has converted real repositories on
macOS. On Windows only the hosted test lane has run it.

In the text plan, confirm the expected case and route from the three-case table, check
`git: root`, and review the `operation:` lines. Proceed for `conversion: convertible` or
`conversion: converted`. If the plan says `conversion: refused`, resolve its `refusal:`
lines and plan again. Exit 0 from `plan` only confirms the case.

```bash
target/release/mir-init apply "/path/to/target"
target/release/mir-init plan "/path/to/target"
```

The command plans the target before writing. These checks leave the target unchanged, except that
an already converted target can receive its [bootstrap receipt](#bootstrap-receipt).

| Condition | Exit | Output |
|---|---|---|
| Blocked plan | 3 | `mir-init: apply: target is blocked (<reason>)` on standard error. |
| Target has no local `.git` entry | 1 | `mir-init: apply: <target> is not the root of a Git work tree` on standard error. |
| Refused conversion | 1 | `conversion: refused` and the plan's `refusal:` lines on standard output, with `mir-init: apply: conversion refused` on standard error. |
| Already converted | 0 | `conversion: converted` and the [`receipt:` line](#bootstrap-receipt) on standard output. |
| Missing target argument or extra arguments | 2 | Usage on standard error. |
| Invalid `--except` | 2 | The reason and usage on standard error. |
| Unknown `--kind` | 2 | `mir-init: unknown kind '<id>' (known: <ids>)` and usage on standard error. |
| `--switch-plugins` without `--kind` | 2 | `mir-init: --switch-plugins needs --kind` and usage on standard error. |
| `--guard-index` file missing, a link (even to a regular file), not a regular file or larger than 1 MiB | 2 | `mir-init: --guard-index: <file>: not a regular file of at most 1 MiB` and usage on standard error. |

The last four rows apply to `plan` as well.

The command resolves the path of the target once, so a target reached through a symbolic link or
a `..` component is accepted. Below the target no link is followed. Immediately before each
operation, the command checks the entry through its parent directory opened from the target root
without following links. A delete requires a regular file with the
planned digest. A write requires either the original digest or the original absence, as recorded
by the plan. A regular file that already matches the planned new bytes counts as done. A
replacement preserves the file's permission bits, and a new file gets mode `0644` on POSIX.
A `mkdir` requests mode `0755` on POSIX, subject to the process umask. An existing real directory
counts as done. A prune
requires an empty directory. A missing delete or prune entry counts as done.

Each completed operation, including one already done, prints `applied: <op> <path>`. A failed
operation prints `failed: <op> <path>`, followed by `remaining: <op> <path>` for each operation
the command did not attempt. The cause appears on standard error as `mir-init: apply: <cause>`.
The command stops at the first failure with exit code 1 and leaves completed operations in place.
Resolve the cause and rerun the command to plan and apply the remaining operations.
Every route that writes a declaration writes it, after creating `harness` on opt-in, before it
removes a guard registration or deletes a guard script or helper, so a stop at any point leaves either the local
guard registered or a declaration that serves the plugin's guard. After an interruption, run the
same command again; it finishes the cleanup, also when the guard script is already gone.
When every planned operation is a write, the command checks all of them before the first write.
If a file changed after planning, it writes nothing, prints no `applied:`, `failed:` or
`remaining:` line, prints `mir-init: apply: <path>: write pre-image changed` on standard error
and exits 1. Run the command again.

After all operations, the command checks a fresh plan without command-line options or an assumed
account console. If that plan is not converted, the command prints
`mir-init: apply: final plan is not converted` on standard error and exits 1. On success it
prints `conversion: converted`, the plan's `note:` lines, the following host line and the
[`receipt:` line](#bootstrap-receipt), then exits 0.

```text
host: plugin jobs of this project run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v2
```

For all three cases, the repository change is complete when `apply` exits 0 and the follow-up
`plan` prints `conversion: converted` with no operations. Check `harness/project-hooks.json`
and the receipt outcome below. After opt-in, a central receipt makes the follow-up case
`adopted` and the route `update`. For a previously empty or existing target, check that the
new `.gitignore` contains `.mir/` if it was absent, and that existing project files are still
present. For stock Kit conversion, check that the Kit record has `schema_version` 5 and
`provider.console_delivery` set to `account`, and that the planned legacy copies are gone.

Check the host with the binary from the active `mir-lifecycle-hooks` package. Replace the
example path with that package's path.

```bash
"/path/to/mir-lifecycle-hooks/bin/project-hooks" capabilities
```

When the binary is unavailable or omits `mir-project-hooks-plugin-v2`, leave host delivery
unverified. The repository check above still applies. Verify delivery in the configured CLI
after [activation and restart](global-plugin-migration.md#4-restart-and-prove-activation).

## Renewing a changed project

A project of an earlier Mir Yoke often changed its Mir copies, and the plain plan refuses each one.
With `--renew` the plan takes those files out, too:

```bash
mir-init plan "/path/to/target" --renew
mir-init apply "/path/to/target" --renew --renew-plan <sha256>
```

What the project wrote itself stays: instructions, own hooks, permission rules, every other key of the
settings, and each job that it keeps with `--except` or with its declaration.

**The preview.** `plan --renew` prints the plan as it would be with the renewal and then `renew:` lines
in plain words: how many files are saved, which files are no version that Mir Yoke published, which have no
list of versions, and where a guard registration on `PermissionRequest` goes. When the plan replaces a renderer that
the project keeps, one more line says that the project's `hook_render` is due after apply and that own entries must be
saved first. It ends with "`.claude/settings.json` holds entries of the project" when that file has another key than
`hooks`; own hooks below `hooks` are found by `hook_parity` only. The line
`renew-plan: <sha256>` closes the preview. The digest covers the target, the options (with
`--tests` also the test declaration), every operation with its result, and the present content and
mode of each file that an operation names. A plan that is `refused` or `converted` has no digest.

**The yes.** `apply --renew` acts only on exactly that digest. Without it, or with another one, it exits 3,
writes nothing and says how to get it. On a converted target it exits 0 and writes nothing, not even a receipt;
run `apply` without `--renew` for that.

| With `--renew` | Rule |
|---|---|
| A changed lifecycle copy, guard script, guard helper, Kit script or wrapper, or an own `scripts/render-hook-configs.py` | Deleted or replaced as if it were the shipped file. A renderer that the project keeps is replaced in an earlier shipped version, too. The project's `hook_render` is then due. It writes `.claude/settings.json` and `.codex/hooks.json` whole, so save own entries there first: [the steps](#a-kit-project-that-keeps-its-compact-scripts). A missing wrapper is written. A helper that a file still names stays, with the note `guard-helper-kept`. |
| `scripts/mir.sh` as the whole template of 0.9 to 0.18 had it, without a Kit record | Replaced by the wrapper of the account when the account console resolves. The old one starts a program that only the receipt of `setup.sh` names, and the receipt of a converted project names none. |
| `.claude/hooks/session-start.sh` and `.claude/hooks/pre-merge-gate.sh` | Deleted with their registrations when no Kit record exists and the declaration serves the side job. No list of their versions exists, so the preview names both as possible changes of the project. |
| A hook command that does nothing but call one Mir script of a served job | Removed under any matcher, on the event of the job; the guard also on `PermissionRequest`, because the shared guard runs on `PreToolUse` only. |
| `harness/project-hooks.json` in an older form (`schema_version` 1 to 3 with `events`) | Replaced. A valid declaration is never touched, and every other content is still refused `declaration-changed`. |
| `reference` | Still refused, because the line belongs to a file of the project. Every such line is listed; without `--renew` only the first one of a file is. |
| A link, a folder or an unreadable file at a Mir path | Still refused. |
| `.claude/settings.local.json`, a `registration-generated` document, a `generated-changed` document, `harness/local-hooks.json` | As without `--renew`. |

A command is simple when it has only these parts, in this order. Everything else makes it the project's own:
it stays and is refused as `registration-unproved <file> <job> on <event>`.

1. Optional: `cd "$(git rev-parse --show-toplevel)" &&`, or `NAME="$(git rev-parse --show-toplevel)" &&`.
   `2>/dev/null` may stand inside the parentheses.
2. Assignments of `CLAUDE_PROJECT_DIR` or of a name that starts with `MIR_`, to plain text or to the project's root.
3. Optional: `bash` or `sh`.
4. The path `.claude/hooks/<script>`, alone or below `./`, `$CLAUDE_PROJECT_DIR`, `$PWD`, the variable of part
   1 or the Git command itself, without an argument.
5. Optional: `|| true`.

A `commandWindows` beside it must be simple, too, or exactly the one that the renderer writes for the same script.

**The backup.** Before the first change, `apply` copies every file that it deletes or rewrites, with its mode, to
`.mir/renewed/<UTC time>/<same path>`. The folder has its own `.gitignore` with `*`, so Git never sees it. Its
`manifest.json` (`mir.renewed@1`) lists `path`, `sha256`, `mode`, `happened` (`deleted`, `rewritten` or
`not reached`) and `changed_by_project` (`null` where no list of versions exists). When the backup cannot be written
completely, or a file differs from the plan, `apply` removes the unfinished folder and changes nothing.
When a later step fails, the `failed:` and `remaining:` lines apply and the message names the backup; make a new
preview to go on.

At the end `apply` prints `backup: <folder>` and a `renew:` line with the files that the project had changed, and repeats
the line on `hook_render` when that is due. An agent
reads the changed files there and carries over what still matters: into `harness/project-policy.json`, into a hook of the
project's own, or nowhere.

`plan --renew --json` adds the key `renew` with `digest` (`null` without one), `saves`, `changed`, `unlisted` and
`unserved`: the files that are saved, the ones in no list of versions, the ones without such a list, and the
documents that lose a guard registration on `PermissionRequest`.

`--renew` changes nothing in the source repository of Mir Yoke.

## Bootstrap receipt

A successful receipt write leaves `.mir/bootstrap-receipt.json` in the mode `central_form`.
One writer issues it for three callers. It plans without command-line options, using the host's
resolved console availability. It runs no program and normally replaces only a receipt in
that mode or one that names another project root:

- `mir-init apply`, after `conversion: converted`, prints `receipt: issued`, `receipt: unchanged`
  (the same bytes are already there) or `receipt: not issued (<reason>)`. The line never changes
  the exit code. Only `apply` also replaces an adoption receipt whose manifest is gone.
- The guard, on every tool call before the bootstrap gate, issues it silently when no adoption
  manifest exists, the declaration serves `pre-tool-use`, and the receipt is absent or is central
  but not ready for this root, including a receipt whose recorded facts do not hold. A fresh
  clone or worktree gets its receipt this way. The guard prints no reason; when the writer
  refuses, the gate decides on the receipt as it stands.
- The `session-start` side job, when the declaration serves it and the guard, refreshes the
  receipt and records its runtime, `claude` or `codex`. On a refusal it prints
  `[mir] central receipt not refreshed: <reason>` on standard error and keeps its exit status.

| `<reason>` | Meaning and action |
|---|---|
| `linked-mir` | `.mir` is a link. Replace it with a directory. |
| `adoption-manifest` | `config/bootstrap-adoption.json` exists, so the adoption receipt governs the repository. Retire the manifest, then run `apply`. |
| `not-converted` | A plan without options, with this host's console, is not `converted`. Run `mir-init plan` and `mir-init apply` outside the session. |
| `guard-excepted` | The declaration does not serve the guard; such a project gets no receipt. |
| `foreign-receipt` | Another receipt is kept: a greenfield one, one that is not a regular JSON object file of at most 1 MiB, or one that changed during the write. |
| an error text | Reading or writing failed. |

The receipt records `schema_version` 1, `status` `ready`, `project_root` (the resolved target), the
path and digest of the declaration and of `harness/project-policy.json` (`null` when absent), the
account plugin's `commit` and the package digest of `mir-lifecycle-hooks` from the account
release record `active.json` (`plugin` is `null` when those facts are unavailable), the account
console's path and digest (`null` without a console), and `observed`, the runtimes seen with that
plugin commit. A session counts for the runtime whose plugin cache holds the hook program; on
Windows, or with a program elsewhere, the runtime is unknown and `observed` gets no entry. `post-edit-memory-sync` runs the account console only when the receipt's recorded console path equals the account console this
host resolves at that moment; the recorded console digest is not checked, so a console replaced
at the same path keeps the sync running.

The bootstrap gate reads only files. A central receipt is ready when it says `schema_version` 1
and `status` `ready`, names this root, `.mir` is no link, and its recorded facts hold:

- the declaration at `harness/project-hooks.json`, a regular file of at most 64 KiB with no link
  at `harness` or at the file, is a plugin declaration that serves `pre-tool-use`, and its digest
  equals the receipt's;
- the policy matches: a recorded `null` means no entry, not even a link, may exist at
  `harness/project-policy.json`; a recorded digest must equal the digest of that file, read under
  the same rules.

The plugin commit, the package digest and the console are not compared, so a release or console
update never locks a session. A central receipt that is not ready makes the gate allow only the
safe single shell commands and block every other call with these two lines on standard error:

```text
[BootstrapGate BLOCK] bootstrap is invalid
[BootstrapGate BLOCK] central_form: conversion incomplete; run mir-init plan <root>, then mir-init apply <root>, outside this session
```

Beside an adoption manifest a central receipt is invalid.

| Drift | What happens | What to do |
|---|---|---|
| Declaration or policy file edited | On the next tool call the guard reissues the receipt when a plan without options still reads `converted`, and the session goes on. Otherwise no receipt is issued; the next session start prints the reason, such as `not-converted`. The gate then blocks, except after a policy that cannot be used: that file stays repairable. | Nothing; when blocked, run `mir-init plan` outside the session, correct what its refusals name, then run `apply`, whose `receipt:` line gives the reason from the table above. |
| Plugin or console updated | Nothing is blocked. The next session start refreshes the receipt. If the console moved to another path, `post-edit-memory-sync` prints `[mir-memory] durable edit was not indexed: external Mir CLI is unavailable` until then. | Nothing, or run `apply`. |
| `session-start` excepted | The session start refreshes nothing; the guard still reissues after a declaration or policy edit. | Run `apply` after a plugin or console change. |
| Plan no longer `converted`, declaration and policy unchanged | The receipt still reads ready; the session start prints `not-converted` and keeps it. | Plan and apply again. |
| Adoption receipt left without its manifest | The gate reads it as invalid; hooks never replace it. | Run `apply`. |
| Declaration edited to leave `pre-tool-use` to the project after the receipt was issued | The plugin's guard no longer runs for the project and leaves the receipt as it is. A local registration that calls the guard entry directly is blocked, because the gate reads the receipt as invalid, and no caller replaces it: the guard issues only for a declaration that serves the guard, and `apply` answers `guard-excepted`. | Restore the declaration so that it serves the guard. |

Two limits apply. A policy file saved in a form the plan refuses changes its digest, so the
guard's reissue is refused with `not-converted`. The bootstrap gate stays out until the policy is
repaired, every other rule holds, and each session hears once which file it is and why. A repository that stops being converted while its declaration
and policy stay byte for byte the same still reads ready, because the gate does not plan.

A later `plan` reads `case: adopted`, `route: update` and
`channel: central-receipt .mir/bootstrap-receipt.json <plugin.commit> <relation>`, with the
relation `same` or `different` against `--provider-revision`, and `unknown` without that option.
When the receipt records no plugin commit, the line reads `- unknown` and the plan is not
blocked. The plan adds no receipt note unless an adoption manifest sits beside the receipt.

For a manifest, or a receipt other than a central one, a plan that is not refused adds these
notes on what the receipt gate makes of the receipt:

- `receipt-missing config/bootstrap-adoption.json`: the manifest exists and the receipt does not.
- `receipt-not-ready .mir/bootstrap-receipt.json`: the receipt does not say `"status": "ready"`,
  cannot be read or parsed, or is a central receipt beside a manifest.
- `receipt-evidence <path>`: a planned operation writes, deletes or prunes a file the receipt pins
  as evidence.
- `receipt-stale <path>`: a ready adoption receipt no longer matches the manifest or that evidence
  file; for `.claude/settings.json` a match of the hooks alone counts.

Reissue such a receipt as its channel row in the [channel table](#channels-of-an-adopted-repository)
describes. `apply` prints the notes of the plan it applied, so run `mir-init plan` after `apply`
to see `receipt-stale`.

## Output

Text, one line per fact:

```text
case: adopted
route: update
git: root
channel: adoption-manifest config/bootstrap-adoption.json <revision> different
channel: project-agent-kit harness/project-agent-kit.json <revision> same
channel: starter HARNESS.md - unknown
managed: harness/project-hooks.json central
managed: harness_a.toml shipped
attention: duplicate-delivery .claude/settings.json PreCompact
conversion: refused
refusal: generated-changed .claude/settings.json
note: reference HARNESS.md:12
```

In the `declared` state, text output lists `declared: <job> served` or
`declared: <job> not-served` for each known job immediately after the `managed:` lines.
It then prints `declared-unknown: <name>` once per unknown name, in first occurrence order
across `jobs` and `except`. Text escapes names that contain control characters.

The `policy:` lines and then the `kind` lines follow, when present, before the `attention:` lines.

`--json` prints one object with the keys `schema` (`mir.init-plan@1`), `case`, `reason`, `git`,
`route`, `channels`, `managed`, `attention` and `conversion`, with `declared`, `policy` and `kind`
before `attention` when present. Each channel has `channel`, `marker`,
`revision` and `relation`. The `managed` array is always present and contains objects with `path` and `state`
keys, for example `{"path":"harness_a.toml","state":"shipped"}`. Only the `declared` state
adds a `declared` key. Its `jobs` array contains one object per job with a `job` name and
a boolean `served` value. Its `unknown` array contains the original unknown names in text
output order. The `attention` array
is always present and its entries have `kind`, `path` and `event`. The `conversion` key is
`null` only for a blocked target. Otherwise it contains `state`, `operations`, `refusals` and
`notes`. An operation has `op`, `path` and, where applicable, `sha256`. Refusals have `code` and
can have `path` and `detail`. Notes have `kind`, an optional `path`, a `line` for references and
an optional `detail`, which text prints after the path.

For nonblocked targets, `plan --json` appends an optional `knowledge` object after `conversion`.
Its `claude` and `codex` fields report the current project switch for `mir-core@mir-yoke`
as `on`, `off`, or `unset` (missing file or key). The planner reads `.mir/ontology-map.json`
with schema `mir-semantic-mapping/v1` and contract `mir.common-semantics` version `1.1.0`.
It reports the map's Memory Keeper selection in `binding` as
`absent` (no map), `parent_supplied`, `not_connected`, `on_demand_stdio`, `resident_stdio`,
or `unspecified` (connected without a binding). Invalid, ambiguous, linked, oversized or
unreadable evidence yields `unknown` only for the affected field. No client runs.
The text output prints `operation: <op> <path>` and `refusal: <code> <path> <detail>` lines
with inapplicable fields omitted. References print as `refusal: reference <path>:<line>` or
`note: reference <path>:<line>`. A note with a path and no line prints as `note: <kind> <path>`.
Write payloads are available through the library.

`git` is `root` when the target has a `.git` entry, `inside` when only an ancestor has one, and
`none` otherwise.

| Exit code | Meaning |
|---|---|
| 0 | The target was classified as `empty`, `existing` or `adopted`. |
| 3 | The case is `blocked`; the plan is still printed. |
| 2 | Usage error. Usage is on standard error and standard output is empty. |

| `reason` | Meaning |
|---|---|
| `missing` | The path does not exist. |
| `not-a-directory` | The path is not a directory. |
| `unreadable` | The entries of the directory cannot be listed. |
| `empty-inside-work-tree` | The directory is empty and lies inside another Git work tree. |
| `malformed-marker` | A marker file exists but cannot be read as a JSON object, or its revision is not a string. The one channel listed is that marker. |

## What it reads

The planner lists the target directory, checks for Git entries in the target and its ancestors,
and reads the marker files named above, following symbolic links. For `existing` and `adopted`
targets it also reads the paths in the embedded Kit digest index. That informational inventory
follows symbolic links and reads up to 1,048,576 bytes per file. Opt-in checks served scripts
for its managed entries during conversion, with the no-follow checks below.
For the conversion the Kit record is read a second time. That read, the conversion paths and the
duplicate-delivery candidates are checked from the target root with no-follow metadata checks and
a 1,048,576-byte limit per file, so a linked Kit record is classified and then refused as `linked`. Kit conversion also lists
candidate prune directories and scans the reference locations described above. The planner also
reads `harness/project-policy.json`, `harness/project-kind.json`, the guard copies and their
referrers and, with `--kind`, `.claude/settings.json` and `.codex/config.toml`, with the same
no-follow checks. It starts no process and writes no files.
