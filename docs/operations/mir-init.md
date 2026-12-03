# `mir-init`: which of three cases is this repository in

`mir-init plan` reads one directory that you name and reports which case it is in: an empty
target, a repository with content, or a repository that already carries a Mir Yoke adoption record.
It writes nothing, starts no process and opens no network connection. The target repository owns
every decision that follows.

No artifact is published for `mir-init` yet. Build it from source as shown below.

## Build and run

```bash
cd native/handoff-packet
cargo build --release --bin mir-init
target/release/mir-init plan /path/to/target
target/release/mir-init plan /path/to/target --provider-revision "$(git rev-parse HEAD)" --json
```

```text
usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json] [--except <job>]...
       mir-init apply <target> [--except <job>]...
```

For `plan`, the target defaults to the working directory. `--provider-revision` is the full Mir
Yoke commit to compare with; an abbreviated hash is refused. A target whose name starts with a
hyphen is passed as `./-name`.

## The three cases and what to do next

The table describes `apply` without options.

| `case` | Meaning | `route` | What `apply` does | Where to continue |
|---|---|---|---|---|
| `empty` | The directory is empty apart from an optional `.git` entry. | `new-project` | At a Git root, opts in to account delivery with the central declaration and adds `.gitignore` if absent. | [Start a new project](../../README.md#start-a-new-project) with the [Project Agent Kit](../../recipes/project-agent-kit/README.md). |
| `existing` | The directory has content and no adoption record. A README counts as content. | `restructure` | Opts in to account delivery with the central declaration and adds `.gitignore` if absent. | [Existing repository: Minimal Starter](../../BOOTSTRAP.md#existing-repository-minimal-starter), the [Harness Engineering Upgrade Guide](harness-engineering-upgrade.md) and, before any wider change, [preservation-first reconciliation](preservation-first-reconciliation.md). |
| `adopted` | At least one adoption record is present. Each is listed as a channel with the revision it records. | `update` | Converts a stock Project Agent Kit project. Projects without a Kit record use the same opt-in as an existing repository. | The channel table below and the [Migration Guide](../../MIGRATION.md). |
| `blocked` | The target cannot be classified. `reason` says why. | none | Leaves the target unchanged. | Resolve the reason and run the command again. |

Opt-in writes no instruction file, memory file, or wrapper. Use the
[Project Agent Kit recipe](../../recipes/project-agent-kit/README.md) to add those.
The handlers create `tasks/handoffs/session-handoff-LATEST.md` and begin logging under
`.mir/runtime/` at the first compaction.

An empty directory that lies inside another Git work tree is `blocked`, because a new project
needs a directory of its own.

## Channels of an adopted repository

| `channel` | Marker file | Recorded revision | Where to continue today |
|---|---|---|---|
| `adoption-manifest` | `config/bootstrap-adoption.json` (tracked) | `mir_yoke_source_commit` | [Explicit automation](../../BOOTSTRAP.md#explicit-automation-optional-installed-cli): `mir bootstrap-adoption` from the newer revision. |
| `adoption-receipt` | `.mir/bootstrap-receipt.json` (local, usually ignored by Git) | `source.mir_yoke_commit` | The same; the receipt is rewritten by a passing adoption. |
| `greenfield-receipt` | `.mir/bootstrap-receipt.json` | `cli.source_commit` | [Explicit automation](../../BOOTSTRAP.md#explicit-automation-optional-installed-cli). |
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
- `changed` means the path contains different bytes, a directory or another non-regular file,
  or a file the planner cannot read. A checkout with converted line endings reads a copy that
  is matched by bytes as `changed`, because the conversion changes the bytes.

The planner lists one entry per present path it checks, in ascending path order. Missing paths are omitted.
The list is empty for `empty` and `blocked` targets. The planner writes nothing to the target.

## Conversion to the central form

A repeat run finishes the missing write if the account wrapper or form 5 record is already
present. Replacing a revision wrapper requires a resolvable account console.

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
| `write` | For opt-in, write any edited hook documents first, write `harness/project-hooks.json` when absent, then write `.gitignore` with the line `.mir/` and a final LF when absent. For a Kit project, replace a known Kit wrapper at `scripts/mir.sh`, preserving its mode, then write the form 5 Kit record and place the central declaration where the stock declaration is present or the path is missing. The new wrapper uses a nonempty `MIR_CAPABILITY_HOME` or `.local/state/mir/capability-home` under the Darwin or Linux account home. It returns status 127 when the console is unavailable. The digest covers the new bytes. |
| `delete` | For opt-in, remove shipped scripts for served jobs. For a Kit project, remove the six shipped lifecycle copies and the two generated registrations when their exact bytes match a known version for that path. The digest covers the present bytes. |
| `prune` | Remove `.claude/hooks/_lib`, `.claude/hooks`, `.codex` and `.claude` in that order when they exist and every entry will have been removed by an earlier operation. |

| Refusal code | Meaning |
|---|---|
| `record` | The Kit record cannot be rewritten. Details include `size`, `utf8`, `json`, `duplicate-key` with its scope, `format`, `content` with its member, or `version`. |
| `declaration-changed` | For opt-in, an existing declaration fails validation. For a Kit project, it also matches no shipped version. |
| `declaration-jobs` | Kit lifecycle conversion still has operations to run, and either `--except` was supplied or the project declaration serves fewer than nine jobs. Convert with all nine jobs served before setting exceptions. |
| `except-differs` | `harness/project-hooks.json` exists, and the set of jobs it leaves to the project is not exactly the set named by `--except`; an invalid or unreadable file counts as different. The tool does not rewrite an existing declaration. |
| `duplicate-delivery` | The planned declaration would activate a second registration for the reported event: a local registration would remain for a job the declaration serves. The check includes `.claude/settings.local.json` for both routes. A project that already holds its declaration reports the same finding as attention. |
| `copy-changed` | The indicated lifecycle copy differs from every shipped version for that path, or the Kit wrapper is missing or unrecognized. Forms 3 and 4 also accept the stock wrapper rendered with the record's revision, matching the shebang and executable lines. Blank lines and comments may vary. The rendered file must be UTF-8 with LF endings and a final LF, and no line may end with a backslash. For opt-in, the detail identifies the served job, and the code also covers paths that cannot be read as regular files. |
| `console-unavailable` | The account console must resolve before replacing `scripts/mir.sh`. Sync Mir capabilities for this account, then run `mir-init plan` again. |
| `generated-changed` | The indicated hook registration differs from every known rendering for that path. |
| `registration-unproved` | The indicated hook document contains a registration the planner cannot prove safe to remove for the reported job. |
| `registration-unreadable` | The indicated hook document is not a regular readable file, or cannot be validated for editing and names a script of a served job. A document that cannot be parsed and names no such script is left alone. |
| `registration-generated` | Removing a registration would require editing a marked generator output. |

For this refusal, remove the job's registration from the source named by the generated mark, run the
project's generator, then run `mir-init plan` again. The tool never edits a generated document or
runs a project's generator.
| `linked` | The indicated component is the first link or wrong file type on an operation path. |
| `too-large` | An operation path contains more than 1,048,576 bytes. |
| `unreadable` | The planner could not verify an operation path, or could not read a candidate executable reference location. |
| `reference` | A retained regular file directly in `.githooks/` or `scripts/` refers to the removed tooling. Opt-in also checks regular files directly in `.claude/hooks/` and `.claude/hooks/_lib/`, and `.claude/settings.local.json`, for the names of scripts being removed. The first matching line is reported. The Kit renderer itself is excluded. |
| `double-pre-tool-guard` | The declaration, or the central declaration a project without one would receive, selects the `pre-tool-use` job while a published local guard registration of `.claude/hooks/pre-tool-use.sh` is present. The plan names each registration path and the declaration path and has no operation. A declaration that excepts `pre-tool-use` keeps the local guard: the conversion then deletes and prunes nothing under `.claude/hooks/`, and refuses with `reference` when an operation would change the file the guard resolves to. |

Opt-in reports the following path notes when applicable.

- `handoff-snapshot` means an existing handoff file lacks at least one runtime snapshot marker.
  If both markers are missing, the first compaction appends a generated block to the existing
  file. If only one marker is missing, the handler reports unbalanced markers.
- `ignore-missing` means an existing `.gitignore` has no line exactly equal to `.mir`, `.mir/`,
  `.mir/*`, `.mir/runtime` or `.mir/runtime/`, with or without a leading `/`, after trimming
  trailing whitespace. This literal check does not evaluate Git ignore rules. The local runtime
  log may show as untracked.

Opt-in checks the declaration, `.gitignore`, and the file and directory paths the handlers use
under `tasks/handoffs`. An existing handoff must be readable as UTF-8.

Without a Kit record, opt-in removes proven registrations for served jobs from
`.claude/settings.json` and `.codex/hooks.json`, preserving the other entries. It then writes
the plugin declaration if needed and deletes served scripts whose exact bytes match a shipped
version for that path. Opt-in preserves excepted jobs and shared helpers. The reference scan
checks that retained scripts do not name a script scheduled for deletion.
`.claude/settings.local.json` remains a local delivery check and is never edited.

A prose `reference` note records a matching line in root Markdown, Markdown within two
subdirectories of `docs/`, `SKILL.md` within two subdirectories of `.claude/skills/` or
`.agents/skills/`, or Markdown directly in `.claude/agents/`. It lists up to 20 lines per file.
Notes leave the operation list eligible to run. The Kit search matches literal strings in these
locations and skips links, oversized files and files that are not UTF-8. It does not resolve
indirect references or cover files outside these locations. Opt-in matches the deleted script's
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
matching generated compact registrations from `.claude/settings.json` and `.codex/hooks.json`.
In a Kit project a registration in `.claude/settings.local.json` for a served job also refuses
conversion, with a `central` and with a `declared` declaration.

### Keeping a job under project control

Run `mir-init plan <target> --except pre-compact` to preview the opt-in, then run
`mir-init apply <target> --except pre-compact` to write a schema 4 plugin declaration with
`"jobs": "all"` and `"except": ["pre-compact"]` when the declaration is absent. The project
keeps its local `PreCompact` registration. Repeat `--except <job>` for up to eight distinct jobs
chosen from `pre-compact`, `post-compact`, `compact-resume`, `stop-audit`,
`stop-failure-audit`, `prompt-submit`, `session-end`, `post-edit-check` and
`post-edit-memory-sync`. For an existing declaration,
`--except` must match exactly the set of jobs the declaration leaves to the project. Kit
conversion requires all nine jobs until its operations are done. To change the exceptions later, edit `harness/project-hooks.json` directly.

The binary also accepts `project-hooks plugin stop-audit`, `project-hooks plugin stop-failure-audit`,
`project-hooks plugin prompt-submit`, `project-hooks plugin session-end`,
`project-hooks plugin post-edit-check` and `project-hooks plugin post-edit-memory-sync` when the
project's declaration serves the job.
The plugin's hooks file registers `stop-audit` on `Stop`, `stop-failure-audit` on `StopFailure`
(Claude Code only), `prompt-submit` on `UserPromptSubmit`, `session-end` on `SessionEnd`, and
`post-edit-check` and `post-edit-memory-sync` on `PostToolUse` with matcher
`^(Bash|apply_patch|Edit|Write)$`. Codex 0.172.0 has no `StopFailure` event, and the configured
3-second `SessionEnd` timeout is Codex's maximum, while Claude Code allows 1.5 seconds total for
a plugin's `SessionEnd` hooks.
The `post-edit-memory-sync` form does nothing in a project that has no `harness_a.toml`.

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
  It declines visibly instead of running with defaults that would undo a restriction.

Family `stop_audit` is read by `project-hooks stop-audit` and `project-hooks
stop-failure-audit`, including their plugin forms.

| Key | Values | Default | Effect |
|---|---|---|---|
| `stop_directory` | a project-relative directory with `/` between components, at most 255 bytes, no empty, `.` or `..` component | `tasks/sessions` | Where `Stop` records go. `StopFailure` records stay in `tasks/sessions`. Missing components are created as directories; a link at a component is refused with one warning line and no record. |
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
| `command` | `scripts/mir.sh`, `uv run mir` | `scripts/mir.sh` | The command the retrieval advisory names: `[context-pull] Candidate retrieval: <command> context pull "<terms>"`. A project whose console is its own `mir` under `uv` selects `uv run mir`. |

Family `pre_compact` is read by `project-hooks pre-compact` and `project-hooks post-compact`,
including their plugin forms.

| Key | Values | Default | Effect |
|---|---|---|---|
| `handoff` | `refresh`, `preserve` | `refresh` | In `pre_compact`, `preserve` never creates or changes the canonical handoff: the status line says `preserved` for a file and `absent` when there is none. PostCompact accepts curated text without snapshot markers and checks for markers in the recovery file when configured. |
| `recovery_file` | a project-relative file with `/` between components, at most 255 bytes, no empty, `.` or `..` component, backslash or NUL | absent | Allowed with `handoff` set to `preserve`. PreCompact atomically replaces this file with the generated snapshot block, including its markers. The canonical handoff path is excluded. Missing parent directories are created. A link or a path that conflicts with the hook invocation log causes a recovery write error. |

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

## Applying the conversion

Run `mir-init apply <target>` with an explicit path. The command runs no Git command,
does not require a clean working tree, and commits nothing. Verification has run on synthetic
repositories only. Windows verification remains for CI.

The command plans the target before writing. These checks leave the target unchanged.

| Condition | Exit | Output |
|---|---|---|
| Blocked plan | 3 | `mir-init: apply: target is blocked (<reason>)` on standard error. |
| Target has no local `.git` entry | 1 | `mir-init: apply: <target> is not the root of a Git work tree` on standard error. |
| Refused conversion | 1 | `conversion: refused` and the plan's `refusal:` lines on standard output, with `mir-init: apply: conversion refused` on standard error. |
| Already converted | 0 | `conversion: converted` on standard output. |
| Missing target argument or extra arguments | 2 | Usage on standard error. |
| Invalid `--except` | 2 | The reason and usage on standard error. |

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

After all operations, the command checks a fresh plan. If that plan is not converted, the command
prints `mir-init: apply: final plan is not converted` on standard error and exits 1. On success it
prints `conversion: converted`, the plan's `note:` lines, and the following host line, then exits 0.

```text
host: plugin jobs of this project run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v2
```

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

`--json` prints one object with the keys `schema` (`mir.init-plan@1`), `case`, `reason`, `git`,
`route`, `channels`, `managed`, `attention` and `conversion`. Each channel has `channel`, `marker`,
`revision` and `relation`. The `managed` array is always present and contains objects with `path` and `state`
keys, for example `{"path":"harness_a.toml","state":"shipped"}`. Only the `declared` state
adds a `declared` key. Its `jobs` array contains one object per job with a `job` name and
a boolean `served` value. Its `unknown` array contains the original unknown names in text
output order. The `attention` array
is always present and its entries have `kind`, `path` and `event`. The `conversion` key is
`null` only for a blocked target. Otherwise it contains `state`, `operations`, `refusals` and
`notes`. An operation has `op`, `path` and, where applicable, `sha256`. Refusals have `code` and
can have `path` and `detail`. Notes have `kind`, an optional `path`, and a `line` for references.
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
candidate prune directories and scans the reference locations described above. It starts no
process and writes no files.
