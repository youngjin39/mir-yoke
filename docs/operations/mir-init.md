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

- `shipped` means the target file matches a shipped version byte for byte.
- `changed` means the path contains different bytes, a directory or another non-regular file,
  or a file the planner cannot read. A checkout with converted line endings reads as `changed`
  because the conversion changes the bytes.

The planner lists one entry per present path in ascending path order. Missing paths are omitted.
The list is empty for `empty` and `blocked` targets. The planner writes nothing to the target.

## Output

Text, one line per fact:

```text
case: adopted
route: update
git: root
channel: adoption-manifest config/bootstrap-adoption.json <revision> different
channel: starter HARNESS.md - unknown
managed: harness_a.toml shipped
```

`--json` prints one object with the keys `schema` (`mir.init-plan@1`), `case`, `reason`, `git`,
`route`, `channels` and `managed`. Each channel has `channel`, `marker`, `revision` and
`relation`. The `managed` array is always present and contains objects with `path` and `state`
keys, for example `{"path":"harness_a.toml","state":"shipped"}`.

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

The entries of the target directory, the marker files named above, and whether a `.git` entry
exists in the target and its ancestors. For `existing` and `adopted` targets, it also reads the
files named in the embedded Kit digest index. Symbolic links are followed. Nothing else is read, and
the result says which adoption records and managed copies a checkout carries, not which hooks or
binaries it runs.
