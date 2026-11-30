# `mir-init`: which of three cases is this repository in

`mir-init plan` reads one directory that you name and reports which case it is in: an empty
target, a repository with content, or a repository that already carries a Mir Yoke adoption record.
It writes nothing, starts no process and opens no network connection. The target repository owns
every decision that follows.

Status of this revision: only the read-only `plan` command exists. There is no `apply` command, and
no artifact is published for `mir-init` yet; build it from source as shown below.

## Build and run

```bash
cd native/handoff-packet
cargo build --release --bin mir-init
target/release/mir-init plan /path/to/target
target/release/mir-init plan /path/to/target --provider-revision "$(git rev-parse HEAD)" --json
```

```text
usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json]
```

The target defaults to the working directory. `--provider-revision` is the full Mir Yoke commit to
compare with; an abbreviated hash is refused. A target whose name starts with a hyphen is passed as
`./-name`.

## The three cases and what to do next

| `case` | Meaning | `route` | Where to continue today |
|---|---|---|---|
| `empty` | The directory has no entry other than `.git`. | `new-project` | [Start a new project](../../README.md#start-a-new-project) with the [Project Agent Kit](../../recipes/project-agent-kit/README.md). |
| `existing` | The directory has content and no adoption record. A repository that holds only a README is `existing`, not `empty`. | `restructure` | [Existing repository: Minimal Starter](../../BOOTSTRAP.md#existing-repository-minimal-starter), the [Harness Engineering Upgrade Guide](harness-engineering-upgrade.md) and, before any wider change, [preservation-first reconciliation](preservation-first-reconciliation.md). |
| `adopted` | At least one adoption record is present. Each is listed as a channel with the revision it records. | `update` | The channel table below and the [Migration Guide](../../MIGRATION.md). |
| `blocked` | The target cannot be classified. `reason` says why. | none | Resolve the reason and run the command again. |

An empty directory that lies inside another Git work tree is `blocked`, because a new project
needs a directory of its own.

## Channels of an adopted repository

| `channel` | Marker file | Recorded revision | Where to continue today |
|---|---|---|---|
| `adoption-manifest` | `config/bootstrap-adoption.json` (tracked) | `mir_yoke_source_commit` | [Explicit automation](../../BOOTSTRAP.md#explicit-automation-optional-installed-cli): `mir bootstrap-adoption` from the newer revision. |
| `adoption-receipt` | `.mir/bootstrap-receipt.json` (local, usually ignored by Git) | `source.mir_yoke_commit` | The same; the receipt is rewritten by a passing adoption. |
| `greenfield-receipt` | `.mir/bootstrap-receipt.json` | `cli.source_commit` | [Explicit automation](../../BOOTSTRAP.md#explicit-automation-optional-installed-cli). |
| `capability-lock` | `.mir/capability-lock.json` | `source.commit` | `mir capability status`, then the capability sections of the [Migration Guide](../../MIGRATION.md). |
| `project-agent-kit` | `harness/project-agent-kit.json` | `provider.revision` | The project owns this pin and its `scripts/mir.sh` wrapper; changing it is the project's decision. |
| `starter` | `HARNESS.md` | none | Compare with [`starter/`](../../starter/) and merge only what is missing. |

`relation` compares each recorded revision with `--provider-revision`: `same`, `different`, or
`unknown` when either side is absent. This revision does not say whether a different revision is
older or newer.

## Managed copies

For an `existing` or `adopted` target, the planner checks the files named in its embedded index.
The index covers the files in the Project Agent Kit template directory
[`templates/common-harness/`](../../templates/common-harness/) and includes a digest for every
version of their contents that Mir Yoke shipped.

- `central` means `harness/project-hooks.json` matches the central declaration byte for byte.
- `shipped` means the target file matches a shipped version byte for byte.
- `changed` means the path contains different bytes, a directory or another non-regular file,
  or a file the planner cannot read. A checkout with converted line endings reads as `changed`
  because the conversion changes the bytes.

The planner lists one entry per present path in ascending path order. Missing paths are omitted.
The list is empty for `empty` and `blocked` targets. The planner writes nothing to the target.

## Conversion to the central form

For an `existing` or `adopted` target with a Project Agent Kit record at
`harness/project-agent-kit.json`, the planner computes the exact ordered list of file operations
a later `apply` would execute. The `apply` command does not exist yet.

- `convertible` means the list has operations ready to apply.
- `converted` means no operations remain.
- `refused` means the planner found at least one refusal. It reports all refusals and returns an
  empty operations list. The classification and its exit code still describe the target case.

The planner lists the following operations in execution order. It uses raw bytes for every
comparison and digest.

| Operation | What it would do |
|---|---|
| `write` | Rewrite the Kit record to the central form, then place the central declaration where the stock declaration is present or the path is missing. The digest covers the new bytes. |
| `delete` | Remove the six shipped lifecycle copies and the two generated registrations when their exact bytes match a known version for that path. The digest covers the present bytes. |
| `prune` | Remove `.claude/hooks/_lib`, `.claude/hooks`, `.codex` and `.claude` in that order when they exist and every entry will have been removed by an earlier operation. |

| Refusal code | Meaning |
|---|---|
| `record` | The Kit record cannot be rewritten. Details include `size`, `utf8`, `json`, `duplicate-key` with its scope, `format`, `content` with its member, or `version`. |
| `declaration-changed` | The declaration matches neither a shipped version nor the central asset. |
| `copy-changed` | The indicated lifecycle copy differs from every shipped version for that path. |
| `generated-changed` | The indicated hook registration differs from every known rendering for that path. |
| `linked` | The indicated component is the first link or wrong file type on an operation path. |
| `too-large` | An operation path contains more than 1,048,576 bytes. |
| `unreadable` | The planner could not verify an operation path, or could not read a candidate executable reference location. |
| `reference` | A regular file directly in `.githooks/` or `scripts/` refers to the removed tooling. The first matching line is reported. The renderer itself is excluded. |

A prose `reference` note records a matching line in root Markdown, Markdown within two
subdirectories of `docs/`, `SKILL.md` within two subdirectories of `.claude/skills/` or
`.agents/skills/`, or Markdown directly in `.claude/agents/`. It lists up to 20 lines per file.
Notes leave the operation list eligible to run. The search matches literal strings in these
locations and skips links, oversized files and files that are not UTF-8. It does not resolve
indirect references or cover files outside these locations. The `scan-limit` note marks the
2,000-file search limit.

A converted project runs compaction hooks only on a host whose `project-hooks capabilities` output
contains `mir-project-hooks-plugin-v1`. When the central declaration and a local registration are
both present, the planner reports a `duplicate-delivery` attention entry for each affected local
file and event. It checks for `PreCompact`, `PostCompact` and a `SessionStart` matcher containing
`compact` in the `hooks` object of `.claude/settings.json` or `.codex/hooks.json`.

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

`--json` prints one object with the keys `schema` (`mir.init-plan@1`), `case`, `reason`, `git`,
`route`, `channels`, `managed`, `attention` and `conversion`. Each channel has `channel`, `marker`,
`revision` and `relation`. The `managed` array is always present and contains objects with `path` and `state`
keys, for example `{"path":"harness_a.toml","state":"shipped"}`. The `attention` array
is always present and its entries have `kind`, `path` and `event`. The `conversion` key is
`null` outside eligible Kit targets. Otherwise it contains `state`, `operations`, `refusals` and
`notes`. An operation has `op`, `path` and, where applicable, `sha256`. Refusals have `code` and
can have `path` and `detail`. Notes have `kind` and, for references, `path` and `line`.
The text output prints `operation: <op> <path>` and `refusal: <code> <path> <detail>` lines
with inapplicable fields omitted. References print as `refusal: reference <path>:<line>` or
`note: reference <path>:<line>`. Write payloads are available through the library.

`git` is `root` when the target has a `.git` entry, `inside` when only an ancestor has one, and
`none` otherwise.

| Exit code | Meaning |
|---|---|
| 0 | The target was classified as `empty`, `existing` or `adopted`. |
| 3 | The case is `blocked`; the plan is still printed. |
| 2 | Usage error; the usage line is on standard error and standard output is empty. |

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
follows symbolic links and reads up to 1,048,576 bytes per file.
For the conversion the Kit record is read a second time. That read, the conversion paths and the
duplicate-delivery candidates are checked from the target root with no-follow metadata checks and
a 1,048,576-byte limit per file, so a linked Kit record is classified and then refused as `linked`. Conversion also lists
candidate prune directories and scans the reference locations described above. It starts no
process and writes no files.
