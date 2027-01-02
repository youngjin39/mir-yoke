# Migration Guide

What a new release asks of a computer, of a project and of a maintainer. The
[changelog](CHANGELOG.md) lists every change. Sections for versions before 0.15.0 are in the
[archived guide](docs/_archive/front/MIGRATION-2026-12-25-historical.md).

## 0.19.1 to 0.20.0 the owner's intent and one setup section

| Change | What to do |
|---|---|
| Each session gets a second line at its start: how to treat a request that can lead to different work. | Nothing. A project that says the same in its own instructions can drop it there. |
| `mir-core:clarify-intent` holds the interview that `mir-core:design` had. | A project that names `design` for an interview names the new skill. |
| The commands of the hooks are the same as in 0.19.1; only the programs behind them changed. | Update the computer, then open a new session in each client. |

## 0.19.0 to 0.19.1 own hooks in Codex on Windows

| Change | What to do |
|---|---|
| The renderer of a Kit writes `commandWindows` for the scripts of a project. | Only for a project that kept its compact scripts and is used with Codex on Windows. Update every computer that uses the project first. Then follow [the steps of the guide](docs/operations/mir-init.md#a-kit-project-that-keeps-its-compact-scripts) in their order: `hook_parity`, `mir init plan . --renew` and `apply` with its digest, `hook_render`. The last one writes `.claude/settings.json` and `.codex/hooks.json` whole: what `hook_parity` names there holds entries of the project, which you save first and merge back. Every other project changes nothing. |
| A Kit project whose `.claude/settings.json` registers no hook was refused with `generated-changed`. | Run `mir init plan` there again. A `note: reference .claude/settings.json:<line>` names a line that calls a script which the conversion deletes; correct it. |

## 0.18.0 to 0.19.0 one command for a computer

| Change | What to do |
|---|---|
| The supply holds no role definitions. | A dispatch that names an agent without a definition is refused. Keep the roles you need as files of the project. `operation.review` works without one. |
| The delegation mode is a global setting. | Set `delegation.mode` in the account file, or in the family `delegation` of the project's own policy file. The mode in a project's lock or in `config/sub-agent-policy.json` decides nothing. Without a value it is `unrestricted`. See [Global settings](docs/operations/mir-init.md#global-settings). |
| Models, efforts, routes and limits come from the same account file. | Nothing, when the control plane or a release wrote the file. The lock of a project keeps its own `routes`, `claude` and `agent_criteria`. |
| `mir context pull` and `mir memory` refuse blank or impossible arguments. | Correct scripts that passed them. |
| `.mir/memory.db` may be a link only under one rule. | Read the entry in the changelog before you link it. |
| Codex refuses tool calls when it cannot run the guard of the plugin. | After an update approve the hooks in Codex and start open Codex sessions again. See [When Codex cannot run the guard](docs/operations/mir-init.md#when-codex-cannot-run-the-guard). |
| After 10 or more changed files a session goes on once before it ends and checks documents, memory and checks. | Nothing, when your declaration says `"jobs": "all"`; with a list, add `closing-check` to have it. To switch it off, set `"closing_check": {"mode": "off"}` in `harness/project-policy.json`, or in the account file for all projects. After the update approve the hooks in Codex again. See [The check at the end of large work](docs/operations/mir-init.md#the-check-at-the-end-of-large-work). |
| `mir ontology` replaces the copied `scripts/mir_ontology.py`. | A project can delete its copy. |
| `mir executor execute` has no `--dispatch`. | Start Codex directly in a linked worktree: see [A task for Codex](docs/operations/mir-executor-sync.md#a-task-for-codex). `scripts/loop_driver.sh`, which started each step this way, left too; a copy in your project stops with the usage error. |
| `mir executor resume` is gone. | Start Codex again in the worktree of the task. `status`, `result` and `cancel` still read an old job. |
| `mir executor sweep` is gone. | Look for jobs that never ended with `bin/mir executor list-jobs --status running` of the installed plugin `mir-lifecycle-hooks`. Remove an old worktree with `git worktree remove <folder>`. |
| The Python executor `tools/mir_executor/` and `tools/executor_sync.py` left the package and the wheel. | A project that still holds its own copy keeps it, and it runs as before; no release renews it. Without a copy, use the executor of the account, `bin/mir executor` of the installed plugin `mir-lifecycle-hooks`, or start Codex directly. `mir executor` outside an account, and on Windows, ends with exit 127. A program that imported `tools.mir_executor` from the wheel has to stop doing so. |
| The native `mir` stands on every system. One command installs it with the packages: `install.sh` of a release. | A computer needs no Python, uv or checkout for it any more: see [One command](docs/operations/new-machine-setup.md#one-command). An account that got its packages in another way is refused; renew it that way. When the Python package stood on the PATH before, `mir` can still be that one: `uv tool uninstall mir-harness` takes it away. |
| The Python package starts its pinned native console for `mir capability` and `mir bootstrap`, on each system that it pins one for. | On Linux the console needs glibc 2.34 or newer (Ubuntu 22.04, Debian 12, RHEL 9); on an older one `mir capability` ends with an error of the system. With musl, such as on Alpine, nothing changes: the installer in Python goes on, and no native program is placed. The first command of a release fetches about 7 MB over HTTPS into `~/Library/Caches/mir/console/`, on Linux and Windows into `~/.cache/mir/console/`; a folder there of a release that you no longer use can go. Without a connection, let the [record of local copies](docs/decisions/adr-80-release-runtime-isolation-and-adopter-ownership.md) name the files of the release. |
| Thirteen shell hooks of `.claude/hooks/` left the package. | Nothing, unless your project registered one of them itself: see [Shell hooks that left the package](#shell-hooks-that-left-the-package). |

### Shell hooks that left the package

A copy that your project holds and registers is not touched, but it gets no more changes. `mir-init plan`
shows which copies and registrations a conversion removes. Do not let a local script and the plugin job
do the same work.

| Script in `.claude/hooks/` | Use instead |
|---|---|
| `pre-compact.sh`, `post-compact.sh`, `compact-resume.sh`, `session-end.sh` | the plugin job of the same name. The first form of the Project Agent Kit keeps its own compact scripts. |
| `mir-stop.sh` | the plugin job `stop-audit` |
| `stop-failure-audit.sh`, `post-edit-check.sh` | the plugin job of the same name |
| `user-prompt-submit.sh` | the plugin job `prompt-submit` |
| `post-edit-self-ingest.sh` | the plugin job `post-edit-memory-sync` |
| `pre-merge-gate.sh` | the plugin job `pre-merge-gate`. The script was an empty stub that allowed every call. |
| `tdd-guard.sh` | `project-hooks tdd-guard <path>`. The plugin registers no job for it. |
| `tdd-task-created.sh`, `tdd-task-completed.sh` | Nothing replaces them. They only printed advice. |

## 0.17.0 to 0.18.0 generated config and README fidelity

Generated `.codex/config.toml` drops the default personality assignments and
ends in one LF, and generated `.codex/README.md` names the selected hook source
and lists frozen root keys. Repositories with generated Codex derivatives see
`--check` report drift on these two files until they regenerate once; runs
with and without `--composition` keep their selection behaviour.
`personality: "omit"` remains accepted. A record combining
`agents.instructions: "sections"` with a role extension is refused with
`extension-requires-full-body` and needs `agents.instructions: "full-body"`.
The common `main-orchestrator` description and one section heading changed;
its frontmatter authority remains unchanged.

## 0.16.0 to 0.17.0 composition record extensions

Adopters need no action. The new composition record fields are optional;
records without them render as before. Runs without `--composition` behave
as before. Seven common role bodies changed text; their frontmatter authority
remains unchanged.

## 0.15.1 to 0.16.0 central derivative composition

Adopters need no action. `mir generate-derivatives --composition` is opt-in
and reads `config/mir-derivatives.json` (`mir.derivatives@1`), published by
Mir Harness. Runs without `--composition` behave as before. Kits with their
own reviewers keep working; legacy kits retain their existing generator.

## 0.15.0 to 0.15.1 central delivery in Mir Yoke

Adopters need no action. In a Mir Yoke checkout, contributors now receive
lifecycle jobs from the installed `mir-lifecycle-hooks` plugin. The checkout
keeps only its local `SessionStart` registration.

## 0.15.0 account delivery for project jobs

The account plugin registers nine project jobs gated by a valid plugin-form
`harness/project-hooks.json` and requiring a host with `mir-project-hooks-plugin-v2`.
The `StopFailure` event is Claude Code only. A job registered both locally and through
the declaration runs twice. Remove its local registration or list the job under `except`.
`mir-init apply` opts empty and existing Git roots in or converts
a stock project to the central Kit form. See the [`mir-init` guide](docs/operations/mir-init.md)
for the exact scope and refusals. The lifecycle plugin tree digest changed and requires fresh
acknowledgement. Codex requires fresh trust for each plugin hook after the hooks file changed.
0.15.0 binds the native pins of all five targets, so the entries deliver events. On macOS,
sessions of both CLIs in converted repositories ran the plugin hooks after the install and
the renewed Codex hook trust. On Windows the release was installed and attested, and no
converted repository has run there yet. The release observer accepts a target created in the central form
and does not observe a converted target (a second commit after `mir-init apply`).

## 0.14.5 to 0.15.0 central delivery

Review the new `mir-lifecycle-hooks` digest and renew Codex hook trust.
Run `mir-init plan <target> --json` before conversion. For an unblocked
target, `knowledge` reports both clients' current `mir-core` switches and the
ontology binding. Use the same options with `mir-init apply <target>`.

Converted repositories receive the selected guard and project hooks from
`mir-lifecycle-hooks`. Check for duplicate local registrations and use
`--except` for jobs you keep locally where the [conversion guide](docs/operations/mir-init.md)
permits it. On Unix, follow the session-start notice if the central guard
launcher is unusable or has unresolved supply failures.

## A project with a capability lock of its own

`mir capability status --project-root <project>` reads the lock and the host and changes nothing. A
project in the central form needs no lock: it takes the release that the computer has. For a lock
from before 0.15.0, read the archived guide for that version first.

## Release procedure

This part is for a maintainer. No step here happens without the current word of the owner, and none
of them changes a project.

### Check a candidate

Smoke-test an authorized real install path beside the checks of the repository. Regenerate the file
inventory after the last change, and check it in a clean clone at the submitted commit.

On the maintainer's Mac, `NATIVE_ASSETS` names the folder outside the checkout that holds the pinned
native files, with their release names and executable modes:

```sh
UV_OFFLINE=1 uv run --no-sync python scripts/verify_release_readiness.py --current-clean-tree \
  --native-artifacts-dir "$NATIVE_ASSETS"
```

The stage copies the plugins and the files into a temporary consumer, checks modes and SHA-256
digests, and runs each published POSIX hook command with a synthetic event. When
`MIR_RELEASE_CONSUMER_CHECK` is set, it must name an executable that accepts the temporary install
path and exits 0. A red stage blocks the release. Record the commit of the candidate, the commit of
the consumer and the SHA-256 of each checked file. The hosted tag job does not verify this stage.

### Local delivery

A computer that holds this repository can install its commit without a push. The record
`.local/state/mir/local-source.json` of the account names the local copy of each published address.
`tools/native_release.py --built OWNER/REPO` pins the files that this computer built for its own
target ([ADR-80](docs/decisions/adr-80-release-runtime-isolation-and-adopter-ownership.md)). Such a pin
commit stays local.

### Published native files

The workflow `native-artifacts` uploads by default. With `publish=true` it creates the prerelease
`native-<first 12 characters of the source commit>` and its tag. A full publication has 60 files for
five targets; a Mac cohort has 24 for the two macOS targets.

```sh
gh workflow run native-artifacts.yml --repo OWNER/REPO --ref SOURCE_REF -f publish=true
gh workflow run native-artifacts.yml --repo OWNER/REPO --ref SOURCE_REF -f publish=true -f mac_only=true
```

Wait for the build, smoke and publish jobs, then compare the prerelease's `target_commitish` and its
file list. The commit must be the full commit that the workflow built.

Pin the files with the first command for a full release and the second for a Mac cohort.
`SOURCE_SHA` holds the full commit.

```sh
uv run python -m tools.native_release --repo OWNER/REPO --tag native-0123456789ab \
  --source "$SOURCE_SHA" --lock path/to/capability-lock.json \
  --cli-pin config/cli-native-artifacts.json
uv run python -m tools.native_release --repo OWNER/REPO --tag native-0123456789ab \
  --source "$SOURCE_SHA" --lock path/to/capability-lock.json \
  --cli-pin config/cli-native-artifacts.json --mac-only
```

The tool validates the tag, the complete file list, the sizes and the SHA-256 checksums before it
writes the lock and the pin of the console. A Mac cohort keeps the pins of the other targets. For an
offline review, put the API answer in `assets/release.json` beside the files and pass
`--directory assets` in place of `--repo` and `--tag`.

Set `.source.commit` in `.mir/capability-lock.json` to the same full commit, and check the pins of the console
before you commit. After a Mac cohort leave Linux and Windows out:

```sh
lock_source=$(jq -er '.source.commit' .mir/capability-lock.json) || exit 1
test "$lock_source" = "$SOURCE_SHA" || exit 1
for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu \
    x86_64-pc-windows-msvc; do
  jq -e --arg target "$target" --arg commit "$lock_source" \
    -f config/cli-native-pin.jq config/cli-native-artifacts.json || exit 1
done
```

A changed byte needs a new pin, also after signing or packaging. `mir capability update --apply`
places the pinned files; `MIR_CAPABILITY_NATIVE_ARTIFACTS=0` turns the placement off.

### Public version

`VERSION`, `pyproject.toml`, the package entry in `uv.lock` and the heading in `CHANGELOG.md` must
agree (`tests/test_release_metadata.py`). The version tag is separate from the native tag.

A version tag stands on a commit whose lock pins both macOS targets to one native prerelease. The release workflow
downloads its files, and `scripts/build-release-archive.sh` makes what `install.sh` needs and publishes with the
version: `install.sh`, one `mir-yoke-<target>.tar.gz` for each target whose console the lock pins to that prerelease,
and `SHA256SUMS`. After a full publication these are two macOS and two Linux targets and the one of Windows, after a Mac cohort the two of macOS. An archive holds `VERSION`, `source.git` with the one commit, and the eleven programs of its target.
To try a release before its tag, build the files from a folder and run `bash install.sh --from <folder> --trial` with a
throwaway `HOME`.
