# Changelog

All notable changes to `mir-yoke` will be documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html) from `v0.1.0` onward.

Pre-`v0.1.0` entries (below) used date-format headings (`## 2026.05.x`) and are kept for historical reference. All future entries use the `## [vN.M.X] — YYYY-MM-DD — title` format.

## [Unreleased]

## [v0.20.0] - 2027-01-02 - What the owner means, and one way to set up three systems

[What a release asks of you](MIGRATION.md#0191-to-0200-the-owners-intent-and-one-setup-section).

### Added

- `mir-core:clarify-intent`, a skill for a request whose meaning is open: say how you read it, ask only what changes the work, name what you
  add, keep the owner's words, and hold the result against them. After a correction it starts from the purpose again. The interview of
  `mir-core:design` moved there.
- The rule behind it applies without the skill being chosen: each session of both clients gets it at its start and after a compaction, step 1 and the finish step of the
  work method name it, and so does the starter for projects without the packages. A clear request still gets no question.

### Changed

- The README has one section for the setup: a table by situation and system, what only the person does, the check, and what to do when it
  stops. The [list of what was tried](docs/operations/what-was-tried.md) is a page of its own, and the steps by hand stand in the
  [guide of the account plugins](docs/operations/global-plugin-migration.md#install-by-hand).
- `CLAUDE.md` and `AGENTS.md` of this repository send somebody who came to set up something to that section first.

### Fixed

- `mir init guide` says when a project has neither `CLAUDE.md` nor `AGENTS.md`, where it said "Nothing" before. Its check names the line
  `.mir/` in `.gitignore` before the commit, and that a person trusts the hooks.
- The hint on `context pull` reads the words of a message that came through a channel of Claude Code, such as a chat. It skipped each of
  them, because they begin with `<`.
- A renewal no longer says that the project changed `.claude/hooks/_lib/run-python.sh` when the file is as Mir Yoke published it. What it
  deletes is the same.

## [v0.19.1] - 2027-01-02 - A project's own hooks in Codex on Windows

Repairs of `mir init` for Kit projects, found on the first real Windows PC.
[What a release asks of you](MIGRATION.md#0190-to-0191-own-hooks-in-codex-on-windows).

### Fixed

- `mir init` converts a Kit project whose `.claude/settings.json` registers no hook. Only a file with nothing but `enabledPlugins`
  counted as the project's own; one with `permissions` or `env` was refused with `generated-changed`, and the project got no bootstrap
  receipt. The file stays as it is, and a script of the project may name it. A line of it that names a script which the conversion
  deletes, such as a status line, gets a `reference` note. A file with the key `hooks` is treated as before.
- The own scripts that a Kit project registers as hooks start in Codex on Windows. `scripts/render-hook-configs.py` wrote only a
  `command` for a POSIX shell, and `cmd` answered `'project_root' is not recognized`. It now writes a `commandWindows` beside it, for
  Codex only, and its files have LF on Windows, too. A `native` hook gets none, and a script whose name has a space or a shell sign
  still does not start there. Every earlier renderer and its registrations stay accepted.
- `mir init apply --renew --renew-plan <sha256>` replaces a shipped earlier renderer that the project keeps, and the preview of
  `mir init plan --renew` and the result say that the project's `hook_render` is due. That command writes `.claude/settings.json` and
  `.codex/hooks.json` whole, so own entries there must be saved first. The steps are in the [guide](docs/operations/mir-init.md#a-kit-project-that-keeps-its-compact-scripts).
- The Kit schema accepts the two records that `mir init` writes for a project that keeps its compact scripts: with the console of the
  account, and with a `scripts/mir.sh` of its own. It knew only the records of the other routes.

## [v0.19.0] - 2027-01-02 - One command for a computer, on macOS, Linux and Windows

`install.sh` of this release installs Mir Yoke for an account without Python, uv or Rust, takes the place of an
earlier installation with `--replace`, and has a way back. Windows was tried on machines of GitHub only, not yet on a
real PC. [What a release asks of you](MIGRATION.md#0180-to-0190-one-command-for-a-computer).

### Breaking changes

- Mir Yoke no longer supplies role definitions. The four standard packs select
  no agent, and the twelve common roles are gone from the package. Built-in
  review stays available as `operation.review`; `codex-final-reviewer` keeps
  working as its alias.
- Three skills are gone. `mir-core:efficiency` is part of `mir-core:governance`, `mir-core:reference-app-profile` part
  of `mir-core:app-investigation`, and the comparison of `mir-core:memory-evaluation` part of `mir-code:testing`.
  Their texts are in `docs/_archive/skills/`.
- A dispatch or resume that names an agent with no definition is refused with
  `no definition for target agent '<name>'`. It ran with a warning before.
- The `role-split-pipeline` command is retired.
- A newly authored `.mir/repo-profile.toml` no longer lists tasks to delegate or to
  keep. Existing Profiles are not rewritten, and the old lists are still accepted.
- Bootstrap refuses before its first write when a selected role file is missing
  or unsafe, when a pack alias is not a string, or when two selected entries are
  one physical file.
- The delegation mode is a global setting. `delegation.mode` in the account file
  `.mir/model-routing/sub-agent-policy.json` reaches every project at once, and the
  new family `delegation` of `harness/project-policy.json` sets a project's own. The
  mode in `config/model-routing.lock.json` and `config/sub-agent-policy.json` decides
  nothing any more, for the hook and the executor. Only the account file can allow a
  Claude sub-agent to start Codex. When nothing sets a mode it is `unrestricted`; it
  was `force_codex` for the hook and `select` for the executor before. An invalid file
  is named in one line and the next layer decides.
- The executor takes models, efforts, routes and limits from the same account file. The
  `policy` in `config/model-routing.lock.json` is a copy that counts only without a valid
  account file, and it fills no gap of one. The lock keeps `routes`, `claude` and
  `agent_criteria`. `mir policy resolve` follows the same rule; an invalid file is named in
  a line with `(routing)` and no longer refused.

- `mir executor execute` has no option `--dispatch`, and none of the options that only a dispatch
  read. The command refused every such call before a start. A call with one of them ends with the
  usage error for an unknown option. Start Codex directly: see
  [A task for Codex](docs/operations/mir-executor-sync.md#a-task-for-codex). The help of `mir executor`
  names the command itself and no longer a Python module. `executor-query --home-root`, the program
  behind a project's own copy of `tools/mir_executor/`, keeps its options.
- `mir executor resume` is gone: it continued a job that a dispatch had stored, and it refused every call,
  because it needed a Codex program that no release supplies to the account. The name ends with the usage
  error for an unknown subcommand. The `resume` of a project's own copy stays.
- `mir executor sweep` is gone. It reported the worktrees and artifacts of a dispatch, and refused `--apply`
  and `--help`. `list-jobs` and `status` still show a job that never ended, with `status=running` and its
  `started_at`; what is lost is the comparison of that time with the time limit of the job. The `sweep` of
  a project's own copy stays, with `--apply`.
- Only the `mir` of an account has the command `executor`. Every other console, and Windows, refuses it
  with exit 127 and names the one that has it, `bin/mir` of the installed plugin `mir-lifecycle-hooks`. They
  started the Python executor before. `mir policy resolve` starts the pinned program itself.
- The Python executor `tools/mir_executor/` and the tool that copied it into projects,
  `tools/executor_sync.py`, left the package and the wheel. Nothing in Mir Yoke starts an executor in
  Python. The manifest `tools/mir_executor/COMMON_MANIFEST.json` stays, so that an older copy in a
  project is recognised as before, and such a copy keeps working with its own pinned program.
- The refusal of a Claude sub-agent under `force_codex` names only the direct start of Codex.
- `scripts/loop_driver.sh` left the package. Each of its steps was a dispatch. `mir loop` stays.

### Added

- The guard judges the command of the tool `Monitor` of Claude Code as one of `Bash`. It ran in the same shell and passed every rule.
- An invalid `harness/project-policy.json` no longer locks a converted project. The bootstrap gate stays out until the file
  is repaired, every other rule holds, and each session hears once which file it is and why.
- A session start says so when the programs of the hook plugin do not start. Guard, handoff and project hooks were off without a word.
- The guard refuses three more removals that nothing brings back: the whole folder as `"$PWD"` or `"$(pwd)"`, and a forced or recursive
  removal of `secrets`. A folder below, such as `"$PWD/build"`, passes as before.
- Two rows of the shipped deny list hold in every project that has no row of the same id: a recursive `chmod 777` and a `dd` to a device.
  A mistake in a project's own `.ai-harness/deny-list.yaml` no longer refuses the edit that repairs it.
- One command installs Mir Yoke for an account on macOS, Linux or Windows: `install.sh` of a release. It downloads one archive, compares it with
  `SHA256SUMS`, shows the plan, waits for a yes and hands over to the capability manager. It needs no Python, uv or
  Rust. `install.sh profile <folder>` applies an account profile afterwards, and `install.sh back` takes the
  installation away. A version tag now publishes these files (`scripts/build-release-archive.sh`).
- `install.sh --replace` takes the place of a Mir Yoke that came in another way: from `mir capability sync` of an earlier version, or from a
  checkout that both clients name as a marketplace. The plan names its packages, its folder and the projects that are enrolled there. A failure or
  a stop gives it back, and so does `install.sh back` later. Its folder and the projects stay as they are. Without the word the script
  refuses as before, and names it. [What happens](docs/operations/new-machine-setup.md#in-place-of-an-earlier-mir-yoke).
- `mir capability rows <folder>` prints what both clients hold of Mir Yoke, from their own JSON answers in that folder. It only reads.
- Linux has what a Mac has: a native `mir` for x86-64 and arm64, an archive of each release, and the same `install.sh` with
  plan, yes, `back` and `profile`. The programs need glibc 2.34 or newer. In WSL a client of Windows on the PATH is refused.
  Tried on Ubuntu 24.04 (arm64) with both real clients and no sign-in. On x86-64 only tests ran, and WSL was not tried.
- A failure of the guard is recorded again, and now on Linux, too. The record needed two fields of the receipt that no
  installer writes any more, so no installation left one. On macOS the records in `~/.local/state/mir/pre-tool-guard/` begin
  with this release, and with them the line `central guard not working` at the start of a session while a failure of the
  installed release is open. The line ends when `guard-launcher --mir-reprobe` has passed after the failure, or with the
  next release; the record itself stays open. Its answer names only what a user of Mir Yoke can do. On Linux the host is named
  by a digest of `/etc/machine-id`.
- `mir-init plan <target> --renew` previews, and `mir-init apply <target> --renew --renew-plan <sha256>` carries
  out, the renewal of a project from an earlier Mir Yoke whose Mir copies were changed. The changed copies and
  the hook commands that only call them go or are replaced, after a complete backup in `.mir/renewed/`. What the
  project wrote itself stays. `apply` needs the digest of exactly that preview.
- `mir-init guide <target>` says in plain words which of the three cases a folder is, what is there
  (`keep`, `goes` or `decide`), what stops an update with a remedy for each refusal code, and the next
  commands. It writes nothing and prints no value from a settings file. `plan` and `apply` are unchanged. The new page
  [The three cases](docs/operations/three-cases.md) goes with it.
- `mir init <arguments>` is `mir-init` under the native console, which stands on PATH, so a person or an agent finds it.
  The README says in four steps what an agent does that got the address of Mir Yoke and a folder.
- `mir-init account plan|apply|restore` brings the global settings of Claude Code and Codex from a private
  profile folder to another computer. What a person wrote there stays, what is missing is added, and what an
  earlier apply wrote and nobody changed is renewed. What the profile no longer names is `left` until
  `--take` removes it, and `plan --unlisted` lists what the profile misses. `apply` needs the digest of the plan and makes a backup,
  and `restore` goes back. A profile that looks like it holds a credential is refused. The format and an
  example with neutral values: [the guide](docs/operations/account-profile.md), `templates/account-profile/`.
  Observed on macOS only.
- `mir memory` runs in the native console without a Python interpreter.
- A release reaches the machine that holds the source repository without a push. The account
  record `.local/state/mir/local-source.json` names the local repository and the folder of the
  native files for their published addresses; the addresses, commits and digests in locks and
  receipts stay as they are. `tools/native_release.py --built OWNER/REPO` pins files that this
  machine built for its own target (ADR-80, amendment 2026-12-24).
- `mir test inspect` shows the checks a project declares in
  `harness/project-tests.json`; `mir-init plan|apply --tests` drafts that file. The
  draft takes the project's name from the Kit, the Profile or the folder, and `mir test run`
  can start each of its checks as it is.
- `mir test run` runs one declared check in the working tree and answers with a verdict
  from the exit code and the framework's own report (pytest, cargo, unittest, Flutter, or a
  validator's exit code). `mir test show` reads that record again. On Windows a check
  and all that it started end at the deadline or with the console, and a `.sh` file runs with the Bash of Git.
  A cargo test may name its target (`scenarios/cart::price`, `lib/cart::price`), so one
  test no longer builds and starts every target of the crate. A check with the adapter
  `flutter` runs `flutter test` with `--reporter=json` at its end, and
  `test/cart_test.dart::cart price` names one of its tests.
- `mir test prove` answers whether a declared check notices a defect. It reverts files or
  applies a patch in the working tree, runs the check again and puts the files back. A
  compile or collection error does not count as caught. The next `mir test` call repairs
  what a killed `prove` left, also after the system emptied its temporary folder: the earlier
  bytes lie in `.mir/runtime` where Git ignores it, otherwise in the Git folder of the work tree.
  Not on Windows yet.
- An install brings the global settings. The first session of a project that serves
  `session-start` writes the defaults of the release to the account file
  `.mir/model-routing/sub-agent-policy.json` when there is none, and a later release renews
  what a release wrote and nobody edited. A file that a person or the control plane wrote
  stays as it is. `mir settings` shows each shared value of a project with the layer it
  comes from, and `mir settings --diff-release` compares the file with the defaults.
- `mir context sync --scan-approval FILE` applies a reviewed archive plan. The
  review may name one previous project name. A store that holds vectors with no
  recorded encoder needs the review to name it. A refusal names its check and
  changes nothing.
- The classifier a review approves decides the metadata of its archive from then
  on. The next sync finishes a review that was interrupted.
- The executor takes `operation.review`, `operation.implement`,
  `operation.plan` and `operation.test` as dispatch targets. A review is always
  read-only.
- `mir memory render --exclude-path PREFIX` leaves every document whose recorded
  path starts with the prefix out of the memory map. The option can be repeated.
- `mir memory backfill-vec` stores a vector for every current fact, and
  `mir memory query --semantic` / `--hybrid` search with them. The vectors of an unknown
  or another encoder are never used; the next backfill replaces them.
- `mir context backfill-vectors [--dry-run] [--limit N] [--batch-size N]` counts the
  document chunks without a vector or embeds them in parts, and
  `mir context sync --embed-batch-size N` limits the texts of one request.
- `mir memory inspect`, `replace` and `retire` show one fact, put a new value in the place
  of an active one, and end facts with a reason. `retire --dry-run` changes nothing.
- `mir memory insert` and `mir memory replace` take `--method` (`authored`, `extracted`,
  `measured`, `inferred` or `imported`) and `--source`, and store how a fact was reached. An
  extracted, inferred or imported value never ends a stated one: `replace` refuses it, and an
  ingestion leaves both. `mir memory query` and `mir context pull` mark such a fact, for example
  with `[inferred]`. Without `--method` nothing changes.
- `memory_write.arguments: strict` in `harness/project-policy.json` makes
  `mir memory insert` refuse a subject or predicate that is not canonical, and a blank or
  very large object. A policy file that cannot be read refuses the insert as well.
- `post_edit_memory_sync.fact_scope` in `harness/project-policy.json` turns an edited
  decision record into facts, through `mir memory ingest-md` before the sync. It is `off`
  by default. What is not stored is named with the command that repeats it.
- `mir memory query` and `mir context pull` find a fact by the name of its subject, as
  `tasks/lessons.md` and `docs/memory-map.md` print it: the whole name first, then the text
  search as before, then names that hold half of the question or a name that stands in it.
- `mir loop` reads step lines with the status behind the text (`Step 8: read it | TODO |
  brief=...`). `plan_cursor.section` = `first_open` in `harness/project-policy.json` reads the
  first section with an open step instead of the first one; `active` reads only the first
  section whose heading is `Active` or starts with `Active —`, and `mark` refuses a step of
  another section; `marked` prefers an open section whose heading holds the word `ACTIVE` or
  `IN_PROGRESS`. A step whose status is another word in capitals (`Step 3: DOING | ...`) is open
  work: `next` passed over it without a word, and `mark` did not find it. `COMPLETED`, `COMPLETE`
  and `SUPERSEDED` close a step like `DONE` and `CLOSED`.
  `mir loop next --json` also prints `task_heading` and `step_summary`.
- `mir check docs` finds missing paths in the documents and decision records that disagree. In a project
  without its own `tools/harness_consistency` a finding stops the merge gate. The new family `documents` of the
  project policy names further files, and documents that `mir memory render` leaves out without `--exclude-path`.
  It also warns, without a finding, of a link to a file of one computer, of a code span that starts
  with a folder of the project and names nothing there, and of a decision number without a record.
- `context_pull` in `harness/project-policy.json` limits `mir context pull`:
  `max_query_bytes`, `max_results` and `max_answer_bytes`, and `fail_when_only_outdated`.
  Without the family the project limits nothing. `mir settings` shows the values that are set.
- `context_pull.facts` with `linked_documents`: `mir context pull` shows only facts that the store links to an
  indexed document, before it ranks and counts them, so a private ledger in the same store stays out of the answer.
- `mir context pull` knows the Korean words for code, documents, settings, tests, work and
  risk, also with a particle on them, and shows the references of the Profile for them. New
  English words are `catalog`, `policy`, `check`, `contract`, `gate`, `verification` and
  `delegation`. An English word with a Korean particle on it counts, too.
- The context pull that the prompt hook suggests keeps Korean words of two syllables.
- When no document matches inside the paths of `mir context pull --path`, the answer says so and
  how to ask without them. It looked as if nothing was stored.
- The help and the usage of `mir memory`, `mir memory query`, `mir context` and
  `mir context sync` name every command and option they have. `mir test --help` lists the
  commands of `mir test`.
- `[memory.embedding] api_key_settings_path` names the settings file of a local embedding
  service. The console takes the key from `auth.api_key` there when the variable of
  `api_key_env` is empty, and only for `http://127.0.0.1:<port>` with `Bearer`.
- `mir capability digest <folder>` prints the digest of a package that a person approves in
  `active_package_digest_acknowledgements`.
- `mir ontology mapping|impact|lookup|mk` checks and reads the project's map of terms and asks the
  Memory Keeper, with the answers of the copied `scripts/mir_ontology.py`, which a project can
  delete. The handoff packet computes its pins itself and starts no program of the project.
- `mir problem --about <subject> "<sentence>"` records in the project's own hook log that a Mir tool, hook
  or instruction fails or misleads, and `mir problem --last-refusal "<why>"` that the guard was wrong. It
  works offline and sends nothing. A refusal of the guard and the first line of a session name the command.
  `--about refusal:<reason>` counts under the class of that refusal, for a guard with a log of its own.
  A session also names, with their count, the classes that its project reported twice or more in 14 days.
- A line of `.mir/runtime/hook-invocations.jsonl` names the rule of a refusal (`reason`) and the Mir
  subcommands, skills and MCP tools of the call (`use`), as fixed words. It holds no command, path or
  argument. A refusal of the bootstrap gate gets a line, too, where the project serves the guard.

- The job `closing-check` ends large work with one check. When 10 or more files changed since the start of the
  session or the last check, the session goes on once: it compares documents, memory and declared checks with
  the changed files, repairs what belongs to the work and gives its final answer again. A question or a small
  edit ends as before, and a failure of the job never keeps a session. A project whose declaration says
  `"jobs": "all"` has it at once. The family `closing_check` of `harness/project-policy.json`, or the member
  of the same name in the account file, sets `mode` (`continue`, `notice` or `off`) and `files`;
  `mir settings` shows both.
- The guard works on Windows. It checked no call there. It has the time limit of the other systems, ends all that its
  worker started, and holds the rules of a Mac for commands of Git Bash, PowerShell and `cmd` and for every name of a
  file: `C:\a`, `/c/a`, a short name, another letter case, `%USERPROFILE%`. A call that it could not check says so.
  It reads every spelling of the switches of `cmd` (`/s/q`, `//s //q`), ends the `cd` of a shell in a shell or of a job
  with it, reads a heredoc, a here-string or a text that goes into `powershell`, `pwsh` or `cmd`, and counts a removal
  whose filter only says what stays, or what holds for every file, as one of the whole folder. A condition holds in its
  block and no longer. A text that stands too deep in others is refused.
  Tried on a Windows machine of GitHub, not in a session of a client. See
  [the commands on Windows](docs/operations/mir-init.md#the-commands-on-windows).
- The bootstrap gate runs on Windows: a project that is not set up is stopped there as on a Mac, and a converted
  one gets its receipt at the first call. A closed gate lets `git status` and the like of PowerShell pass, too.
- The hooks for a command also run for the tool `PowerShell` of Claude Code, on every system, and the guard reads its text.
- `mir generate-derivatives` writes in place on Windows and has `--check` and `--composition --check --output-root` there.
  A link that it makes there leads to its target; before, Windows could not follow it. An account that may make no link gets
  told so before anything is written. See [the generator](docs/operations/mir-init.md#native-composition-mode).
- The start of a session says when the guard does not start, also on Windows and Linux.

### Changed

- A command that is too long to be read is refused on every system: above 1 MiB and 64 KiB with its variables and the
  texts in it, or when it hands more than four times its length to shells and pipes, or has thousands of words such as `!`
  in front of each other. Before, the guard used up its time or its memory, and the command passed unchecked. So is one
  with more than 13 substitutions in quotes in each other: `"$(... "$(...)")"`.
- A download into `bash`, `sh`, `zsh`, `powershell` or `pwsh`, or into a `python` that runs its input, is refused on every
  system also when the pipe goes over several lines: `curl ... \` with `| bash` on the next line. The guard looked at each
  line for itself before, and such a command passed. Every other rule of the guard for the words of a command now takes a
  line that ends with a backslash and the next one as one, too: `git reset --hard \` with `origin/main` behind it.
- `curl ... | pwsh -` is refused on macOS and Linux, too, like `curl ... | bash`. Only a `pwsh` or `powershell` that takes
  its commands from the pipe counts: with a script file or a `-Command` of its own it passes as before.
- On Windows commands of `mir memory` lock the database, as on the other systems: a writer waits for a reader and the
  other way round, and `mir migrate up` is no longer refused for want of a lock. The lock is a file in the temporary folder of the
  account. Whether other accounts may write to the folder of the database is not checked there.
- On Windows the backups of `mir-init account` are closed to other accounts by their access list. They took the rights of
  the folder above before; a folder that an older version made keeps those.
- On Windows the programs of Mir end each line of their output with LF, as on the other systems. They wrote CR LF, and
  `$(mir ...)` in Git Bash kept the CR. A path in a message of `mir memory` and `mir context` has `/` there, and no `\\?\` in front. `mir memory render --apply`
  keeps the line ends of the file and gives a new one LF.
- On Windows `mir-mcp` finds Git for Windows in another folder, too, such as the one of a single account. It asks what the
  installer of Git wrote down, never PATH. The Python server, which runs without a native file, knows the usual folder only.
- On Windows a file is replaced also while a reader has it open, and a rename that is refused is tried again for up to
  a second. `~/` in `api_key_settings_path` means the home folder of the account there; before, it was refused.
- On Windows an edited Markdown file reaches the memory of the project. The hook ran before, but took no path as one of
  `docs/` or `tasks/`. A document below `docs/_archive/` is never ingested there either.
- On Windows a link in the place of the file of `api_key_settings_path` is refused, as on the other systems. The key was read
  through it. `mir context sync` on a linked `memory.db` keeps the files of SQLite beside the real database.
- `mir capability` works on Windows, with `--apply` too, and so does the same step of `mir bootstrap`. The state lies where
  the Python program had it, in `%LOCALAPPDATA%\Mir\capabilities`, and what that program wrote is read. The script that
  derives the files of an older project runs with the Bash of Git for Windows, never with the one of WSL. Checked with the
  recorded cases of macOS and stand-ins for the two clients; not tried with the real ones or on a computer of a user.
  A place in a receipt that Windows cannot name, such as one with `<`, counts as not there, and no home can lie there.
  The program of the MCP server has 15 seconds for its first answer there, 3 on the other systems. When it gives none, the
  launcher in Python stays, and the warning says that the five tools are missing without Python.
- On Windows a program that runs from the package folder of the account does not stop an update. The folder of before gets
  another name first, and what is left of it goes with a later apply. A folder that cannot move, because somebody works in
  it, stays as it was, and the command says so.
- On Windows `mir capability` takes the folder of the packages that Codex keeps as `\\?\C:\...` for the same folder as
  `C:\...`. Before, an apply ended with "does not have those of before", and a session inside the packages was not
  seen. A detached project whose row names a folder in use is refused there, as on macOS and Linux.
- On Windows a Ctrl-C during `--apply` waits until the files are in order, as on macOS and Linux.
- `install.sh` runs on Windows, in the Bash of Git for Windows, with the same plan, the same yes and the same way back. No
  Python and no `.ps1` file takes part. The folder of the programs comes at the end of the PATH of the account, and the plan names
  the commands that become visible. Git Bash waits for the console after a Ctrl-C, but can report 130 for one that finished; the
  script looks at what was installed instead. The home there is USERPROFILE,
  whatever HOME says, so `--trial` refuses the one of the account. A release brings the archive of Windows once its lock pins the console there.
- The Python package starts the console that it pins on Windows, too.
- `mir bootstrap` still refuses on Windows, and its message names `install.sh` and `mir init guide <folder>` first.
- On Windows an apply records where the `mir` of the account is, and the wrapper of a project and the memory sync after an
  edit find it there. Until this entry it never did: the question whose the folder is failed there each time.
- When a script that derives the files of a project fails, `mir capability` and `mir bootstrap` do not give the line of Git
  Bash about a missing `/tmp` as the reason. It could stand in the place of the reason of the script.
- On Windows a Git that Mir starts looks for hooks in no folder of the disk. `core.hooksPath=/dev/null` means the folder
  `\dev\null` of the drive there, which another account may make. With a script in it a checkout ended with 1.
- On Windows Codex starts each hook of the plugin without Python. `hooks/windows_hook.py` is gone. A project does nothing.
  Claude Code needs Git for Windows for the hooks.
- The hooks of `mir-lifecycle-hooks` changed on every system, so Codex wants a new approval of them on macOS and Linux, too. Until you
  give it, a new Codex session refuses every tool call, in every folder. Hooks that nobody ever approved refuse nothing. What an open
  session does: [the table](docs/operations/mir-init.md#when-codex-cannot-run-the-guard).
- Two runs of `install.sh` at once no longer destroy the installation: the second one, `back` too, changes nothing and says so. It looks
  again after the yes, because the question can stand there for an hour.
- A first installation that failed locks nobody out. When a client did not give its plugins back, the same command goes on from there and
  `install.sh back` clears it. Before, both refused. A failure no longer says "What stood before is in force" when nothing is installed; it
  says that no guard runs.
- `install.sh back` removes the packages before the entry in the PATH and the record of the console, and says what it could not remove. A
  second `back` finds the packages again. On Windows it could say "Taken away" while they stayed.
- The release workflow compares every file that the programs are built from with the commit that they were built from. Its pattern
  matched no source file before, so it never compared one.
- `mir init account apply` replaces an entry of a hook that has the same command and only another matcher or time limit. It added a
  second entry, and the command ran twice. The plan shows `change`, and `restore` brings the old entry back.
- The yes to the plan of `install.sh` is the approval of the two packages that run code. The plan says so, and the
  installer records it: which plan, which digests, when, and how the yes was given (ADR-88, amendment of 2026-12-30).
- Mir Yoke registers no hook of its own any more; `mir-lifecycle-hooks` gives the start text. Both derivative
  generators accept a `config/project-hooks.json` without events and render empty registrations.
- The descriptions of `mir-core:verify` and `mir-core:automation` no longer claim the inspection of a repository
  (`mir-core:repo-maintenance`) and ordinary browsing. `mir-code:code-review` takes the risks of a project's own
  review skill as criteria. The parity check of `mir-core:repo-maintenance` also accepts a `CLAUDE.md` that only
  imports `AGENTS.md`.
- `mir`, `mir --help` and `mir help` give one line for each command. The help of `mir memory`, `mir context`,
  `mir relations`, `mir policy`, `mir problem` and `mir settings` says in plain words what a command and its
  arguments are for; the numbers of old decisions are gone from it. `mir policy resolve --help` works.
- `mir context pull` says so when it finds nothing: `[none] no match in 12 indexed documents and the facts`, with what to
  try next, also among the `notices` of the JSON answer. An empty answer read like "there is no such decision".
- `mir context pull` and `mir memory query` answer a question in a sentence. The text search asked for a passage with
  every word, so a sentence found nothing; one word is enough now, and the passages with more and rarer words come
  first. Common English and Korean words of a question do not count, a Korean word is also found without its
  particle and an English one with or without its plural `s`, a name such as `D-12` counts as a whole first, and
  text in quote marks must be there. A fact is one sentence, so it must hold more than half of the words, or its
  subject half of them.
- `mir context pull` without a vector search says `[weak]`, with the words that were found, when no passage holds more
  than half of the words of the question.
- `mir memory inspect` takes the number of a fact as a search shows it: `mir memory inspect 7` or `'#7'`.
- `mir relations` names the ordinary search when the project declares no relation there, or none with that anchor.
- The default work method names four methods in one line: the domain words (DDD), the behaviour scenarios (BDD), the
  responsibilities of the parts (RDD, responsibility-driven design) and the test first (TDD), each with the question that
  calls for it. `mir-core:design` has a new reference for words and responsibilities, and `mir-code:testing` says how a test
  comes first without being bent to pass. Nothing new blocks.
- The default work method asks a brief for a sub-agent to say what comes back: its content, its length and what was not
  checked. A long result goes to a file that the answer names.
- The first line of a session and the default work method ask for evidence that still covers the final
  state, no longer for each check again. After a compaction the handoff says that no open item was read
  from `tasks/plan.md` instead of that there is none. The skills `rust`, `testing`, `code-review`,
  `automation`, `ontology` and `repo-maintenance` lost rules that asked for repeated or manual work.
- A project inspection with the skill `repo-maintenance` also runs Anthropic's `prompt-audit` and
  `harness-audit` in Claude Code. Both report and propose a diff; they change nothing.
- The common skills were read as a whole and shortened, with pstack (MIT) as the yardstick: a skill does one job
  and keeps only sentences that change a decision. Most entries lost what their pages or other skills repeat.
  The common rules taken from pstack are in own words. `repo-maintenance`: the order of remedies for a recurring
  problem; all 22 items stay. `bluebricks`: the one fact that makes a change safe, and a page for bugs of unknown
  cause and changes of structure. `testing`: what else a number could mean, a test judged by two imagined edits,
  the run of the real app. `automation`: an assumption tested after two failed fixes, a run judged by what it
  left. `verify`: a result covers its patch. The tree `spec/` keeps its format.
- The grammar of the handoff hook moved from the skill to `docs/operations/handoff-packet-reference.md`. The skill
  page now says only what an agent has to do.
- The hook log of a project has a limit: above 4 MiB it becomes `hook-invocations.1.jsonl`, which replaces
  the older one, and a new log begins.
- The native console answers `mir capability` without Python, also for a project
  that release 0.8.0 or an older one enrolled.
- On macOS `mir capability` and `mir bootstrap` of the Python package (`uv run mir`, `uv tool install`)
  install with the native console that the package pins, whatever console the account has. They take
  it from the kept file, from the local copy of the release or over HTTPS, and check its size, its
  SHA-256 and its kind of program at every start. A console that fails a check is one line and exit 1.
  A package whose pin is from 0.18.0 or before still installs with Python, and so does a package without
  a pin for the system.
- `mir bootstrap` activates and finalizes the capabilities of a project with the same commands. It
  asks Python only for its version.
- `mir capability` and `mir bootstrap` do not write a capability home that has the generation marker
  `.capability-generation.json` on macOS and Linux; they still read one. The line names the file.
  When no older Mir uses the home, move the file away and run the command again. A preview is not
  ready there and has the same line in `refusal`.
- When something that `mir capability` needs is not there or cannot be read, such as `git`, the
  folder for temporary files, or settings of Codex that are no UTF-8, it answers with one line and
  exit 1. `mir bootstrap` writes that line into its receipt.
- `mir capability sync --apply` writes nothing with a configuration of `schema_version` 1 or 2, and
  its preview says so in the field `refusal`. It wrote an enrollment without a binding before, which
  no command could update. The line names the way out, `mir capability update --apply`, or the
  enrollment that keeps the account where it is. `update --apply` refuses such a configuration of
  the source, and `mir bootstrap` one of the project.
- When the move of an account from 0.8.0 fails, the undo gives back the provider, the documents and
  the files, and names the packages of the two runtimes as not back. Run the update again.
- An interrupt ends a writing `mir capability` command by the signal and without a traceback;
  the guard folder of the capability home is gone by then. `mir bootstrap` ends in the same way
  when it comes during the activation. When the disk refuses a state file, or the home changes its
  place meanwhile, `mir capability` answers with one line and exit 1.
- When `mir capability sync --apply` or `update --apply` fails, each managed file gets its bytes
  and its mode back. The undo gave mode 600 to files that had another one, and it made a file out
  of a link that the project keeps in place of an agent that it owns.
- A second fault during that undo no longer ends it. Each remaining step is tried once, and the
  answer is `local rollback was incomplete:` with every failed step, its path and its cause. The
  state documents and the packages of the runtimes go back only when the previous provider is in
  its place again; until then it stays in `.active.previous`. The new provider stays in its place
  when `.active.previous` is not the folder of before.
- An interrupt after the last file of an apply waits until the previous provider and the guard
  folder are removed. Before, it left them, and every later apply refused. A cleanup that fails
  says that the new state is active and names the folder that is left.
- `mir capability` fetches a published program with `curl`.
- `mir run-python` ends as Python does with a script that raises `SystemExit`: a text goes to stderr
  with exit 1, and `None` is exit 0. The text got lost, and `None` was exit 1.
- `mir capability` names a package that the active provider has and the configuration of the
  project does not declare. It ended with a `KeyError` before.
- The bootstrap refuses a capability configuration whose `repo_kinds` is not
  `config/repo-kinds`, as `mir capability` already did.
- `mir context pull` refuses a blank query, a `--k` outside 1 to 50, and a `--path` that is
  absolute, blank or holds `..`, with exit 2 and one line that names the argument. It answered
  before, and left out such a path with an advisory.

- `mir generate-derivatives --check` names the generated `AGENTS.md` of a folder whose `CLAUDE.md`
  is gone (`orphan ...`) and exits 1 until somebody removes the file.
- The daily archive sync follows the project's own declaration and family. It
  admits only a proven migration ledger, keeps rows the project no longer lists,
  and refuses a missing root that still has stored documents.
- The derivative generator owns `.codex/agents` one file at a time. It removes a
  mirror only with a tracked grant in `.codex-sync/role-ownership.json` and names
  every other orphan as kept. `--check` passes in a project that has neither role
  record yet, while nothing else differs.
- Project sync and the account installers keep an edited retired file, name it
  once and go on.
- A review without a role file takes model and effort from the category `final_review`
  of the settings. `--model` and `--reasoning-effort` still win.
- When `config/project-hooks.json` is gone, the derivative generator names each hook
  registration that stays, with and without `--check`. It removes none. The next write
  drops the mapping, so later runs are silent.
- The skill entries are shorter, and no skill tells the reader to delegate or
  assigns a role.
- The plugin's checks after an edit and its write guard hand findings and warnings to the
  model as `additionalContext`. A finding reached only the person before, and a warning
  nobody. No pattern and no decision changed.
- A refusal of the write guard says what to do instead.
- The write guard no longer refuses a dangerous word that a command only carries: the arguments of `echo` and
  `printf`, the pattern of `grep`, `rg` and `sed -n '/x/p'`, the message of `git commit` and `git tag`, a
  heredoc for `cat` or `tee`, the sentence of `mir problem`. This counts only when every program of the call
  is one of a short list, the text is in a small grammar that Bash and zsh read alike, and it does not write
  a file and start `git` or `mir` together. Any other call is read as whole text, as before. A `block` rule
  that a project added to its own deny list still sees the whole text.
- The five tools of `mir-mcp` say what they return and when to use them, and the server
  explains its refusal codes and paging in its instructions. Names, parameters and limits
  are the same.
- The `CLAUDE.md` that `mir bootstrap` drafts holds no notes on Yoke's own bootstrap. The
  recipe of the Project Agent Kit names the context pull for tasks that a past decision
  could change; it asked for one at the start of each session before.
- The plugin's retrieval advisory asks for the files, decisions and ADRs that the prompt
  names. It asked for the first words of the prompt before.
- The wheel no longer carries the packages `mir.core.registry` and `tools.agent_loader`.
  No command, hook, script or plugin used them.
- A metadata refresh keeps `archived`, and keeps `expired` unless the document was
  in the category `archive`, where the classifier itself sets it.
- `mir context sync`, `mir context backfill-vectors` and the edit hook send at most 32
  texts in one request to the embedding service. A request held a whole document before.
  `--embed-batch-size` and `--batch-size` still set another number.
- `.mir/memory.db` may be a link to a file in another folder. `mir memory`, `mir migrate`,
  `mir context`, `mir bootstrap` and the edit hook follow it by one rule: it lies in the
  real `.mir` of its project, leads to a regular file of the same owner, and the project's
  Git repository does not track it. All of them refuse any other link in `.mir`. So a link
  that Git tracks, or one in a project without a Git repository or without `git` on the
  `PATH`, is refused now: `mir memory query`, `mir memory insert` and `mir migrate` followed
  it before wherever it led, the others when it led to a file in `.mir`. `mir migrate up` no
  longer makes the missing file of a link. A link outside `.mir` that `--db` names is
  treated as before.
- `mir memory query` refuses a blank question and a `--limit` outside 1 to 1000. `mir memory
  insert` refuses a blank subject, predicate or object, and like `replace` a subject or
  predicate that holds a control character or a line end and a subject that starts with a
  slash or has a part `..`.
- `mir migrate status` without a database prints the line of `mir memory query` and ends with
  exit 2. It ended with exit 1 and an error of SQLite. `status`, `result` and `list-jobs` of
  the executor no longer make a `tasks/jobs.db` when there is none.
- The wheel no longer has the entry point group `mir.embedding_backends`, and eight schemas of
  `docs/templates/_schema` are gone: `agent_frontmatter`, `arch`, `phase`, `prd`,
  `review-rounds`, `s4_input`, `skill` and `tdd`. Nothing read them.
- The documents describe Mir Yoke as the supply of Mir Central: one install for the account,
  `mir-init`, and the project's declaration are the ordinary way. The Starter is the way without an
  install, and the Project Agent Kit the way to a full foundation. Decisions that hold the same rule are
  merged, and replaced decisions, guides, examples and records are in `docs/_archive/`. Nothing that an
  install delivers has changed.
- The guides tell one way for macOS, Linux, WSL and Windows: one command for the computer, `mir init guide` for a project.
  They sent Windows to the Python package, to a checkout, or to an agent that adapts parts by hand, and asked for Python and
  uv where nothing needs them. [What was tried](docs/operations/what-was-tried.md) says for each system what
  was seen and what was not. The guide of `mir init` names that command, too, when an account has no `mir`.
- The capability manager has one way to apply. The Python route behind an explicit host approval
  client, which nothing started, is in `docs/_archive/before-mir-central/` with its tests.
- The specification of August 2026 and the six old rule texts of `.ai-harness/` are in `docs/_archive/`.
  The rules for a change are in `CONTRIBUTING.md`, and `.ai-harness/` holds the deny list. A copy of this
  repository that `mir bootstrap` turns into a project gets no `.ai-harness/bluebricks.md`, because the
  command rewrites that file only where it finds the released one.
- Thirteen shell hooks of `.claude/hooks/` that nothing started are in
  `docs/_archive/before-mir-central/`. The jobs of the lifecycle plugin replace ten of them and
  `project-hooks tdd-guard` one; nothing replaces `tdd-task-created.sh` and `tdd-task-completed.sh`.
  A copy in a project is not touched, and `mir-init` still recognizes the released versions of the
  scripts that it converts. The session start, the write guard with its helpers and the delegation
  launcher stay. The [migration guide](MIGRATION.md) names each replacement.

### Fixed

- The archives of a release hold no attributes of a Mac any more. On Windows and Linux they gave dozens of warnings of tar and an error of Git.
- `install.sh` asks Codex only about its own marketplace. Before, it asked for every plugin, and a Codex that is signed in loads the
  whole catalogue of OpenAI over the network for that answer, which took minutes or never came. A throwaway home never showed it.
- `install.sh --trial` works in the clients of the throwaway home alone. With CLAUDE_CONFIG_DIR or CODEX_HOME set in the shell it changed
  the clients of the account. On Windows it did so with the real Codex in any case, because Codex does not read USERPROFILE.
- A receipt that 0.15 issued on Windows counts. It names the folder of the project as `\\?\C:\...`, so after an update the guard refused every
  edit in such a project until the next session started.
- On Windows `mir init` converts a project whose files have CR LF, as Git for Windows gives them to a clone and as the Kit writes its
  generated registrations there. It refused with `generated-changed`, `copy-changed` or `record format`. A file with any other change is refused as before.
- `mir init plan --renew` replaces the `scripts/mir.sh` that a copy of the whole template of 0.9 to 0.18 has. It looked for a program in the
  project, which a converted project no longer has, so the wrapper ended with an error after the conversion.
- `scripts/mir.sh` of a project runs in the Bash of Git on Windows and starts the console of the account there. On
  Windows `mir init` renews an earlier copy and adds `scripts/mir.sh text eol=lf` to `.gitattributes` when no rule of
  the project says otherwise; `--renew` no longer refuses. On macOS and Linux nothing changes, and the earlier copy
  counts as present. `native/handoff-packet/data/present-copies.json` says which texts count, and where.
- `mir bootstrap` and `mir executor execute` write the files of a project with LF on Windows, too: the Profile, `CLAUDE.md`,
  the agent catalog, the plan, `tasks/tdd.json`. They wrote CR LF there, so the digest of the same file differed.
- `mir run-python` ends its lines with LF on Windows, as the other programs do, and so does the script that it runs.
- On Windows `mir init`, the handoff pins and the messages about the handoff write a path of a project with `/`, as on every
  other system, and never with `\\?\` in front. `mir init` names the caller of a kept helper by the path that Git knows.
  `mir bootstrap` does the same in its messages about an invalid JSON or TOML file, and `mir capability` in the one about a
  link in the place of an `AGENTS.md`.
- On Windows an edit of a document is indexed when the client gives the project with `\\?\` in front. It failed with
  "Incorrect function".
- On Linux for arm64 the server `mir-mcp` refused every project with `E_PATH`, and the check of links let one through: both had
  the open flags of x86-64.
- The bootstrap gate and the check for the source repository work with a Git before 2.45, as Ubuntu 22.04 and 24.04 have it.
  Two things still need Git 2.45: the one `git worktree add` that the gate lets pass, and the older gate in
  `.claude/hooks/_lib/bootstrap-gate.sh`.
- The memory store locks a database in a folder of an account whose group is its own, as the umask of Ubuntu makes it. In a
  folder that anybody else can write it works without the lock, as before; only `mir migrate up --existing-only --lock-root`
  refuses one.
- The write guard lets a topic branch be rebased on `main` or `origin/main`. It refused each command in which `main` follows the
  words `git rebase`; one with an option before `rebase`, such as `git -C <folder> rebase main`, passed and still passes, on
  every branch. Now a rebase also passes when the whole command is plain (`git fetch origin && git rebase origin/main`,
  `cd <folder> && git rebase main`) and the branch on disk is a topic: no part of its name between slashes is `main` or `master`
  or begins with `release`, and it has only ASCII letters, digits, `_`, `.`, `/` and `-`. With a switch, a subshell, a variable
  or another program in the same command it is refused as before. So it is while another rebase waits in the work tree, with a
  branch that is only another name of one, with a remote that is fetched into branches, and with an `[include]` or
  `rebase.updateRefs` in the settings of Git. The refusal names the form that passes.
- A `find` that leaves `.git` out (`-not -path './.git/*'`, `-path ./.git -prune`) is no longer refused by a project's own deny
  row that names `.git`, when every program in the command only reads. With `xargs`, `rm` or `mv`, a variable, braces, a
  redirection into a file or `sort -o` the row sees the whole text.
- The words `DROP TABLE` in a commit message, a search or a printed text only warn, also in a project whose own deny row
  blocks them. A command that gives the statement to a program is refused as before.
- Ctrl-C during `install.sh` puts the approvals of the installation before back until the console has finished, also when it
  comes twice or while they are written. The file named the packages of the release that was not installed. After that nothing
  goes back: the last steps are done to the end, and a failure there says that the new release is in force and that the same
  command finishes it. The lock, the last file of the console, tells whether it finished, so a Ctrl-C right after it does not take
  back an installation that is in force. A command of an earlier release is known by a copy beside those of the settings, so
  that a second run renews it. A full disk leaves each command as it was, and a Ctrl-C after the last step is no failure.
  When the approvals cannot be put back, their only copy stays and the script names its place.
- `mir bootstrap` no longer reports `.claude/settings.json has no active hooks` for a project whose valid
  `harness/project-hooks.json` says `"delivery": "plugin"`: there an empty `hooks` and a missing one are both right.
- The write guard judges a forced push by the branch of the folder in which the session works: another work tree, or a folder
  inside one. It looked at the root of the project only, so `git push -f` on `main` passed from any subfolder.
  A folder written with `~` or `$HOME` counts, too, and a `cd` in `( ... )` ends with the bracket.
- The write guard refuses a `git clean -x` or `-X` that would delete `.mir/memory.db`. Git ignores that file and no commit holds
  it. A dry run, `-e .mir` and a clean of named folders without the database pass; `-e .mir/memory.db` does not, because it
  leaves the log of the database, which can hold the last facts, to the cleaning. An `rm` of the database is refused from every
  folder, also without `-f`.
- The write guard refuses a download that a shell runs without a pipe, such as `sh -c "$(curl …)"` and `bash <(curl …)`, and
  one that goes to `/bin/bash`, `env bash` or `NAME=value bash`, also behind `tee`, `|&`, `exec` or `nohup`. Only a pipe to the
  bare name of the shell was refused.
- The write guard no longer takes the option of `docker build --rm -f ./Dockerfile .` for a removal, and a delegated session may
  read `tasks/plan.md` with `2>/dev/null` in the command. A `cp`, `mv`, `tee`, `dd` or `truncate` that starts the command and
  writes this file is refused, too.
- `mir context pull` no longer ends without an answer when a passage of many short lines reaches the size limit of the answer.
- A settings file nested many thousand levels deep, which the evidence of an adoption names, no longer ends the guard. It is
  refused as unreadable.
- `mir memory ingest-md` stores a document again that `reconcile-missing` had ended and that came back unchanged. It answered
  `no_op[unchanged]`, and the text stayed out of every search.
- `mir memory reconcile-missing --db` from another folder no longer ends the facts of documents that are still in their project.
- The snapshot of a compaction names every open step that `mir loop` reads, such as `Step 2: text | TODO`.
- The snapshot of a compaction or a session end no longer records `Working tree clean` or a count of changed paths. An old
  count looked like the present one, and in a project whose Git tracks the handoff the new line made a clean tree dirty.
  The section names the two commands that show the state, and the jobs start no Git. The compaction script of the Project
  Agent Kit does the same.
- `mir loop next` gives the `reason=...` of a step that is marked `BLOCKED`. It answered `circuit breaker state=open` for
  each one, which now stands only for a step without a reason.
- The write guard finds a forced or recursive removal by its words: a target in quotes, in second place, after `--`, with
  `-rfv`, the long options or `${HOME}`. An exact path below a folder `tmp` passes in quotes. `git commit -n` counts like
  its long form, and secret names, `.git` and `.mir/memory.db` are protected in any case of the letters.
- A `harness/project-hooks.json` that cannot be used no longer switches the write guard off without a word. The guard keeps
  the refusals that need no declaration, and each session hears once that the hooks are off and how to repair the file.
- `policy-resolve` and the executor read a model-routing lock with `"form": "own"`, which holds no copy of the shared values.
- The write guard no longer refuses a download that goes to `shasum` or `python3 -m json.tool`, nor a rebase or push of a
  branch whose name only begins with `main`.
- A deny-list rule without a valid severity counts as `block` and says so. It was switched off without a word before.
- `mir capability` asks Codex for the plugins of its own marketplace only. The wide question loads the whole remote
  catalogue: on one computer it took over two minutes, and the status answered `no-answer`.
- `mir policy resolve` gives a category of the project's own the route that the project declares. It gave the default
  route without a word. A name that no route has is an error with exit 2, and `default` names the default route.
- The two Mir programs had a different migration 018 each. They now share one row of numbers: 018 adds the history patterns
  of an archive, 019 the metadata of the vector index. `mir migrate up` brings a store of either program to 019 in one
  transaction. It refuses a store whose list of migrations does not match its tables, and leaves that file unchanged.
  A store at 018 is still read and written.
- The handoff text names a command that the project has: `mir ontology` where there is no `scripts/mir.sh`.
- `mir-mcp` says what to do after a wrong folder in `handoff_pins` and after a time-out.
- An order of the owner in a handoff turn holds when the client writes a row of its own, such as the end of a background
  task. The row counted as the next request, and a ban on commands or file changes ended with it.
- `mir context sync` keeps the link between a fact and its document when the document was away for one sync, and mends the
  links that a store has lost.
- `mir context sync` names a folder that it cannot read and deletes nothing below it. A linked file, or one that is not
  UTF-8, is skipped and no longer an error, and a failure no longer makes the next sync write every document again.
- An answer of `mir memory query` names the subject of a fact before the predicate.
- Two sessions that open an old memory store at the same time both succeed. One of them failed with "table already exists".
- `mir loop mark` loses no mark of another session, keeps the mode of the plan, and refuses a reason that would begin another
  line or another field.
- PreCompact replaces a file at the path of `recovery_file` only when that file is a snapshot, and never one in `.git` or
  the memory database. A refresh that failed prints one line, and the log of the hooks has exit code 1 for it.
- `mir-mcp` answers `ping`, also before the session is open.
- The write guard refuses a push that deletes a protected branch (`--delete`, `-d` or `:main`), and a Git command that
  switches the hooks off with `core.hooksPath` (empty or `/dev/null`). A forced push without a branch counts for the
  branch of the folder that a `cd` before it names.
- The write guard refuses a forced push to a protected branch also as `git -C <folder> push --force`, as
  `HEAD:main` and in the quoted command of `ssh`. It let these through before.
- Codex refuses a tool call when it cannot run the guard of `mir-lifecycle-hooks`
  (`"onFailure": "block"`, Codex 0.173.0 and later). A Codex session that was open during an
  update of the plugin ran every command without the guard before.
- The handoff hook finds the request of the current turn in every transcript. A turn above
  1 MiB, a Unicode line separator or half an emoji in a text, and a broken older row hid it: the
  turn then ended with "hook unavailable", and the owner's ban on commands or file changes in a
  handoff turn was not enforced. A session that keeps no transcript ends without that warning,
  unless its answer holds a packet.
- The commit and merge checks see a program behind a bundled option with a value
  (`xargs -0n 1 git commit`, `sudo -nu me ...`) and behind `runuser -u`.
- A role text with four or more double quotes in a row gives a valid Codex role file.
- The session notice about the write guard also appears in a profile home whose `plugins` folder
  is a link.
- `mir context sync` makes no table for chunk vectors in a store without an archive. A
  program that has no sqlite-vec could not copy such a store any more.
- `mir context pull --path` finds the documents of an archive in any folder of the project, such
  as `config` or `modules/clock`, and not only in `docs`, `tasks` and `.ai-harness`. No new
  sync is needed.
- The shell reader of the merge gate and of the raw `codex exec` check takes the
  number of a redirection for what it is (`bash 2>x -c '...'` passed as a script
  file), knows seven more programs that start another one (`arch`, `doas`, `entr`,
  `flock`, `script`, `taskpolicy`, `watch`), and drops a lone backslash at the end
  of a command, as Bash does.
  It also reads the command that an option hands to a shell, as in
  `flock x -c '...'`, `su me -c '...'` or `script -qc '...' f`.
- Role names, descriptions and MCP values are written as TOML strings.
  Unsupported description forms are refused, and frontmatter never reaches a
  generated body.
- Hook and deadline paths no longer write the Git index, so a killed `git status`
  or `git diff` leaves no empty `index.lock`. The `mir-mcp` server keeps its Git
  calls of 0.18.0; its `diff` can still refresh the index of the target.
- `executor sweep` moves an orphan worktree aside and checks it again before
  removal, so late or hidden work is kept.
- Memory commands resolve the folders above a supplied directory, so a project
  behind a linked folder keeps one registration.
- `mir loop mark` changes the step that `mir loop next` names and keeps every other
  byte of the plan, line ends included. It refuses a number that the active section
  does not have and that several other places have.
- `mir context pull` ends with exit 1 and the database error when the text index is
  damaged. It gave an empty result before. A damaged vector index has its own notice,
  and a file that now lies outside its archive is skipped as stale.
- `mir memory query` answers again when a matching fact has no text, such as a declared
  relation; it prints `None` there, as before.
- `mir memory doctor` no longer says that sqlite-vec is unavailable when it is there.
- `mir memory doctor` asks the embedding service and checks the stored vectors, as the Python
  command did. It reports documents and facts without a vector.
- An error of `mir memory render --apply` no longer names its temporary file.
- `mir context pull` without `--path` searches every archive. It searched only the
  references that the Profile always selects before.
- `mir context pull --path` gives the hits in the named path first, and the references of
  the Profile fill the rest. A pull whose hits are all outdated says so in its first line.
- A chunk whose text did not change keeps its vector through an edit, a sync without the
  service and a repair. A store that names its folders by relative paths is not indexed
  again. `mir memory doctor` counts the chunks without a vector.
- A sync says in one line which changed documents it stored without vectors, how many
  vectors went with the old text, and that `mir context backfill-vectors` makes them again.
  The edit hook passes the line on. Exit codes stay.
- A project path with more slashes, with `/./` or of `/` names the same project everywhere.
  The bootstrap check accepted a program inside such a project, and the TDD notice stayed
  silent. A receipt without its manifest no longer prints the complaint of the hash program.
- The merge gate and the check for raw `codex exec` read a command as Bash does: quotes,
  substitutions, heredocs, the text of `bash -c`, `eval` or `trap`, and a program behind
  `timeout`, `nohup` and the like. A text that only names the program passes.
- `scripts/verify_context_paths.py` checks the file of a link to a section. It no longer
  takes a file that a project writes for itself, such as `harness/project-policy.json`, for a
  missing path.
- No message about the embedding service shows the user, the password or the query of its
  address or of a proxy. Only `mir memory doctor` hid them. A proxy address with a password
  and without a port is no longer refused.
- No message shows the key of the embedding service: not for a key that no header can hold
  (`Illegal value of the header authorization`), and not when the service sends it back.
- When another sync stores or removes a document while the embedding service works on it, the
  first one leaves it for the next run and says so. It put the older text back before.
- `status`, `result`, `sweep`, `resume` and a dispatch of the Python executor facade treat a
  deeply nested `.mir/bin/executor-query.json` as every other bad pin. They ended in a traceback.
- The account installers keep a retired file that somebody saves between the last look and
  the removal. They removed the new text and reported success.
- The native derivative generator reads its records in every encoding that the Python one
  reads: UTF-16, UTF-32 and UTF-8 with a byte order mark. It refused such a record, and took
  such a manifest for none.
- A Codex session gets its project's memory index at its start, and the project's receipt names
  the runtime that ran. The hook looked for two variables that no hook gets, so it took every
  Codex session for a Claude session. It takes the runtime from the plugin cache that holds its
  program, and records none when it cannot tell.
- The generated `.codex/config.toml` carries the `env` table of an MCP server from
  `.mcp.json`. It was left out without a word. Each value is written as it stands in the
  source, a `${NAME}` too, so state such a value in full. An `env` that is no object of
  strings is refused with the names of the server and the variable.
- A backslash in a role text stays a backslash in the generated `.codex/agents/<role>.toml`,
  also without a composition record and with `"instructions": "sections"`. One at the end of
  a line joined two lines; most others made a file that Codex cannot read.
- The `resume` of a project's own executor copy puts `[mir_executor]` in front of every error that it
  reports. An error of a hook, of the job database or of a saved option came without the mark.
- The refusal of a Claude sub-agent under `force_codex` names `mir executor execute`. It
  named the Python module `tools.mir_executor`, which a project no longer carries.
- `/review-code` uses `mir-code:code-review`, the skill for diffs and code quality; where it
  is off, `mir-core:verify`. A pack names only commands of its own plugins, so
  `content_workspace`, which has no `mir-code`, no longer selects it: the next update of
  such a project removes an unchanged copy and refuses at a changed one. The account copy stays.

## [v0.18.0] - 2026-12-17 - Generated config and README fidelity

- Generated `.codex/config.toml` ends in one LF and omits default personality
  assignments. `personality: "omit"` remains accepted.
- Generated `.codex/README.md` names the selected hook source and frozen root
  keys from the composition record.
- `agents.instructions: "sections"` refuses roles with repository extensions
  with `extension-requires-full-body`; select `agents.instructions: "full-body"`.
- The common `main-orchestrator` description identifies its Main-session reference
  contract, and its routing heading is now "Role Policy and Routing".

## [v0.17.0] - 2026-12-17 - Composition record extensions

- Composition accepts recognized generated project-hook settings as their own
  destination preimage, projects MCP server `cwd`, and omits an empty
  `.codex/agents` directory when no agent renders.
- Optional `agents.instruction_prefix`, `routing`, `personality: "omit"`, and
  `hooks: "shared-events-root-approval"` extend full composition records.
  Routing binds roles and the root model and effort to the declared policy
  and lock; approval hooks mirror root-anchored `PreToolUse` commands into
  `PermissionRequest`. Unsafe or inconsistent inputs are refused before writing.
- In-place composition publication restores earlier files, trees and new
  directories after a failure. Originals that cannot be restored are retained
  and named in the diagnostic.
- Mir Yoke renders its own derivatives through the native composition
  generator built from its own checkout. Adopters retain the portable
  generator; supplier checks report drift without writing and refuse damaged
  records.
- Seven common role bodies accept repository-owned discovery, disclosure
  boundaries and approved routing extensions within their existing authority.

## [v0.16.0] - 2026-12-16 - Central derivative composition

- `mir generate-derivatives --composition` reads the Mir Harness projection
  `config/mir-derivatives.json` (`mir.derivatives@1`) as closed, digest-checked
  data. It preserves selected paths and exact frozen permission lines, projects
  tracked plugin switches, and supports `agents.instructions: "full-body"`.
- Composition records accept the published full and reviewer forms and
  `identity: "family-if-profile-absent"`, with duplicate keys and mixed forms
  refused before writing.
- `hooks: "codex-from-settings"` renders tracked settings as Codex hooks,
  dropping `StopFailure`, resolving hook paths and setting `SessionEnd` timeouts
  to 3. The additional `five-event-project`, `supported-root-path`, and
  `shared-events` values select project event and path transformations.
- `hooks: "shared-events-root-exec"` keeps every event except `StopFailure`
  and wraps bare `.claude/` and `scripts/` paths in repository-root exec
  commands. Missing settings or a missing hooks object is refused.
- Composition `skills` supports `file-link`, `directory-link`,
  `directory-link-staged`, and `file-copy` delivery with `--skill-profile core|full`.
  Foreign skill-tree entries are refused, stale generated members are removed,
  and empty `.codex/hooks` directories are omitted.
- Composition `nested` selects `none`, `project-recursive`, or `immediate-modules`;
  `config` selects `native-agents`, `agents-fallback`, or `compact-restricted`.
  Frozen permission lines retain their exact bytes.
- `nested: "tracked-recursive"` selects Git-indexed nested instructions;
  `skills.delivery: "file-link-staged"` links skill files in live and staging trees.
- Reviewer forms `only: "reviewer"` and `only: "reviewer-and-entrypoint"` render
  slug-bound reviewer skills and read-only agents, optionally with the root
  contract. They bind the kit inventory, preserve sibling files, and support
  `--check --output-root`.
- The Project Agent Kit recipe, schema and evidence tools accept central reviewer
  generation with the account wrapper and composition record. Inventories support
  a reviewer pair or a root-first triple, with nine or eleven mutation probes.
  Legacy kits retain their repository-owned generator.

## [v0.15.1] - 2026-12-15 - Mir Yoke central delivery and the v0.15.0 release fix

- The [conversion guide](docs/operations/mir-init.md) now uses the `bin/mir-init`
  binary shipped with `mir-lifecycle-hooks` since v0.15.0.
- Fixed a test fixture that left `HOME` pointing into the checkout. Subsequent
  Cargo installs there caused the v0.15.0 release job to fail its tree scans.
  The v0.15.0 tag remains unchanged. Its GitHub Release was never published.
- In the Mir Yoke supply repository, `mir-init` now marks hook files as `source`
  and keeps them during conversion.
- Mir Yoke keeps only its local `SessionStart` registration. The installed
  `mir-lifecycle-hooks` plugin supplies the remaining jobs and the guard through
  `harness/project-hooks.json`. The central guard checks every tool call before
  it runs, so Mir Yoke dropped its separate `PermissionRequest` guard.

## [v0.15.0] - 2026-12-15 - Central platform: plugin delivery, mir-init conversion and supply records

- ADR-92 and its ADR-90 amendment now cover opt-in delivery of project events through
  the account plugin.
- The lifecycle plugin ships `mir-init`. Use `plan` to preview changes without writing
  and `apply` to opt in an empty or existing repository or convert a stock Kit project.
  The [guide](docs/operations/mir-init.md) covers all three cases.
- Repeat `--except <job>` to keep selected jobs local. Conversion removes recognized
  copies and their registrations and refuses a second pre-tool guard.
- `--kind` records the repository kind. `--switch-plugins` sets project switches and
  respects a generator that owns the Codex settings. Claude project entries do not count
  as account installs.
- Capability apply publishes the account console location. Kit conversion checks that
  the console resolves before replacing the revision wrapper.
- `mir-lifecycle-hooks` also registers the `PreToolUse` guard, session-start memory
  index and pre-merge gate. Central conversion records delivery in
  `.mir/bootstrap-receipt.json` and checks project policy.
- The guard launcher records supply failures for the account. On Unix, session start
  prints one line if the selected central guard launcher is unusable or its scope has
  open failures. The notice leaves the exit status unchanged.
- For an unblocked target, `mir-init plan --json` adds `knowledge` with the current
  Claude and Codex `mir-core` switches and the ontology binding.
- Both `mk_query` clients report `unavailable` when Memory Keeper reports an outage,
  even if it returns no nodes.
- The plugin suggests a context pull only when the prompt names a file, decision or ADR.
  Project policy can select the suggested command.
- `harness/project-policy.json` controls stop audits, post-edit jobs and handoff
  preservation. Preserve mode leaves the canonical handoff to the project and writes a
  recovery file when needed. A dangling policy link is refused.
- `stop_directory` moves only Stop records. The audit names a directory it cannot
  create. Pre-compact now emits JSON both CLIs accept.
- The delegation gate rejects the Claude launcher agent for Codex. Delivered agents
  start Codex directly from the shell.
- The native `mir` console handles `memory doctor` and `memory ingest-md`.
- The native derivative generator supports a separate output root, in-place generation,
  `--check` and platform and shell profiles.
- The verified account executor supports reads, execution, cancellation and sweep
  preview. Worktree dispatch requires `--dispatch` and synchronous resume is explicit.
- With an explicit host approval client, converted repositories can preview capability
  check, sync and update. Capability readers bound consistency checks and runtime
  listing waits.
- A schema-3 apply can detach a faulty peer. Status and discovery report detached peers
  and receipt evidence omits them.
- Release checks accept the central Kit form and reject a served side job missing from
  plugin registrations.
- Windows builds of `handoff-packet` now compile under Clippy with warnings treated as
  errors.

- The native `PreToolUse` guard lets `Edit` and `Write` reach two places outside the
  project: a file below `projects/<name>/memory/` of the Claude config directory
  (`CLAUDE_CONFIG_DIR` when set, else `HOME/.claude`; a directory that is not an absolute
  path gives no exception), and a file
  inside a `scratchpad` folder below `/private/tmp/claude-*` or `/tmp/claude-*`. Both the
  path as written (absolute, without `..`, unaltered by payload extraction) and its
  resolved form must name such a file,
  so an agent home whose `projects` folder is a link qualifies and a link elsewhere that
  points into one of the two places does not. The secret-name, git-state and deny-list
  checks still apply to such a target. `apply_patch`, `NotebookEdit` and the shipped
  shell guard keep their verdicts; the live fixture records each difference under
  `native_differs`. A Claude session in a repository on central delivery could not save
  its automatic memory with `Write` before this. Not observed in a live session yet,
  and nothing changes before an install. The temp-tree rule names POSIX paths only.
- `mir context sync` no longer opens a `memory.db` for writing when its schema is older
  than the running Mir. In a project that carries its own Mir
  (`src/mir/core/engine/memory/migrations`) it prints one line and exits 0, so the
  post-edit memory sync ends quietly there. Elsewhere it exits 2 and names
  `mir migrate up`. The database is left untouched in both cases.
- `mir run-python --project-root <dir>` now uses the project's `.venv` when the
  account console has no Python of its own. If neither virtual environment
  executable is available, it tries `uv run --project <dir> python` when the
  project has a `pyproject.toml` file and `uv` is on `PATH`.
- Register nine account-plugin project jobs gated by a valid plugin-form
  `harness/project-hooks.json` and requiring a host with `mir-project-hooks-plugin-v2`.
  The `StopFailure` event is Claude Code only. A job registered both locally and through
  the declaration runs twice. Remove its local registration or list the job under `except`.
  Add the central Kit form and `mir-init apply` for opt-in and stock Kit conversion.
  The changed lifecycle plugin tree digest requires fresh acknowledgement. Codex requires
  fresh trust for each plugin hook after the hooks file changed. A release must rebind the
  older native pins before delivery. Live delivery of the nine jobs and both CLIs'
  hook-trust behavior remain unobserved. Windows verification remains for CI.

## [v0.14.5] - 2026-11-30 - A committed capability apply survives a busy previous binary

### Fixed

- `mir capability sync --apply` and `update --apply`: when the previous active
  tree cannot be deleted after the apply has committed its state, the apply no
  longer fails. On Windows a running image of the previous version (a
  `mir-mcp.exe` of an open client session) can be renamed but not deleted. In
  0.14.4 the command then exited 1 without its JSON although everything was
  applied, and the `.active.previous` directory left behind made the next
  apply refuse. Now the remainder is moved to `.active.stale-<token>` in the
  capability home, and later applies remove such leftovers once nothing uses
  them.
- Removing a capability tree retries only a failed delete of a read-only
  entry and never through a symbolic link or a junction. Before, the retry
  could change the mode of a file outside the tree that a link inside it
  pointed to.

### Changed

- The result of an apply may carry `previous_capability_cleanup`: `"deferred"`
  when the remainder was moved aside, `"blocked"` when it could not be moved
  either and `.active.previous` stays for inspection. The key is absent when
  the cleanup completed.
- Native artifacts are rebuilt and pinned for all five targets because the
  version string changes; no other source of a native binary changed. One
  Windows test of the native CLI got a wider timing margin: Windows refuses a
  closed loopback port after about 2 s, which raced the test's 2 s limit.

### Not covered

- A `.active.previous` directory left by 0.14.4 or earlier is not removed
  automatically. It still means an interrupted apply: remove it by hand once
  no process uses its files, then apply.
- No Windows client has applied 0.14.5 at release time. The fix is covered on
  Windows by tests that hold a real running image inside the previous tree,
  run by the hosted Windows lane.
- Linux artifacts are verified by the hosted workflows only; no Linux client
  has attested them.

## [v0.14.4] - 2026-11-29 - Windows repairs and native artifacts for all five targets

### Changed

- Native artifacts are built from one source commit and pinned for all five
  targets: two Darwin, two Linux and one Windows. Linux and Windows move from
  the build of 2026-11-05 to the current one.
- `project-hooks` is pinned for Linux and Windows for the first time. Until a
  consumer adopts the new artifacts, its project hooks keep the unavailable
  path described for 0.14.3.
- The Windows job of the validate workflow keeps a locked Python 3.12
  environment beside the 3.14 one and runs the argparse and Unicode oracles
  under 3.12; every step names its interpreter.

### Fixed

- `runtime-verify` on Windows: a link with an absolute target keeps the
  verbatim prefix that the Python 3.12 reference records, and with an empty
  `USERPROFILE` the path `~/name` expands to `name` and `~` to `.`, as
  `pathlib` does. Not exercised: junctions, real UNC shares and long paths.
- `executor-query` and `runtime-verify`: two error diagnostics end with the
  platform line ending, as the normal emitters already do.
- Test expectations on Windows follow the platform for line endings, the
  account directory, path separators and link targets. The Windows job of the
  validate workflow passes; it stays advisory.

### Added

- The Windows capture of the capability acquisition record (`mir_entry_e17`).

### Not covered

- Linux artifacts are verified by the hosted workflows only; no Linux client
  has attested them. Windows client attestation follows the release.

## [v0.14.3] - 2026-11-28 - Native project hooks and retired Python helpers

### Changed

- Project hooks run natively on Darwin: the PostToolUse memory sync
  (`project-hooks post-edit-memory-sync`) and the SessionStart upfront context
  (`project-hooks session-start`). The PostToolUse payload is read up to
  16 MiB and a larger payload is reported with a diagnostic.
- The TDD matrix guard and the tool-contract validator run in the native
  `handoff-packet` hook. The required tool-contract route needs a warm-up and
  the capability marker `mir-project-hooks-tool-contract-v1` before the
  validator's exit status is trusted.
- The native lanes of the validate workflow report their format, lint, test
  and build steps independently; a lane still fails when any step fails.

### Added

- `plugins/mir-core/skills/repo-maintenance/references/improvement-loop.md`:
  a repository-owned improvement loop (record, measure, track, verify), linked
  from six skills. It adds no hook, gate or store.

### Fixed

- A missing, outdated or unusable native hook is no longer a silent no-op:
  SessionStart prints the bootstrap gate state, the repair command and the
  repository safety declarations, and the memory-sync launcher prints a
  one-line skipped-sync diagnostic.
- Malformed receipts, CLI or verify timeouts and invalid UTF-8 CLI output in
  the memory sync fail with a diagnostic instead of crashing.
- `handoff-packet` passes Clippy on Windows: one account-home helper per
  platform replaces `cfg` blocks inside a closure.

### Removed

- Retired Python sources replaced by the native hooks:
  `scripts/post_edit_memory_sync.py`, `scripts/build_session_upfront_context.py`,
  the Python TDD matrix guard hook and `tools/hooks/validate_tool_contract.py`
  with the engine `tool_contract` and `structured_error` modules.
- Unused modules: the crypto pair, async adapter, audit log, instance id,
  interrupt handler, the run orchestrator approval cluster, the TDD archive
  tool, the ToolContract instrumenter and the changelog extraction helper.

### Known limitations

- Delivery remains Mac first. Linux and Windows are not attested in this
  release and keep the older native pins; their validate lanes are advisory.
- The `project-hooks` artifact is published for Darwin only. On Linux and
  Windows the project hook launchers take the visible unavailable path: the
  SessionStart hook prints the bootstrap gate state, the repair command and the
  safety declarations instead of the upfront context, the memory sync is
  skipped with one line, the TDD matrix guard warns without validating, and a
  required tool-contract route reports the validator as unavailable.
- The Windows advisory lane is red: its test steps ran for the first time in
  this cycle and their failures are not yet classified.

## [v0.14.2] - 2026-11-24 - Native MCP and platform parity fixes

### Changed

- The Darwin `mir-mcp` artifacts run `relations_query` and ontology numerics
  natively. Python forwarding remains for text whose classification depends on
  the interpreter's Unicode version. Linux/Windows keep the older native pins
  and the Python launcher route. Per-call worker isolation is preserved.
- Path references whose second character is `:` (for example `1:foo`) are
  rejected as drive-qualified with `E_PATH`, matching CPython 3.12+
  `PureWindowsPath.drive`. The Python reference floor for this rule is 3.12;
  the general interpreter admission floor is unchanged.
- Claude and Codex directly register the lock-verified native `mir-mcp` binary
  when available, as admitted by the ADR-91 amendment. A saved direct command
  runs the bytes placed at verification time: placement and discovery
  verification replace the Python launcher's per-launch SHA-256 check.
  Per-call workers are re-executed by path, so replacing binary bytes after
  launch also affects the next call through the Python launcher route.
- Automation guidance caps Codex sub-agent waits at two hours before status
  inspection and reporting, and requires per-run timeouts that also stop child
  processes for other background runs.

### Fixed

- Direct MCP registration requires a pin from the capability lock's source
  build and a successful bounded start probe; otherwise it retains Python.
- Linux tests avoid executable write races and use Linux-specific frozen
  records for the L5 and L7 platform-dependent outputs.
- Windows error oracles follow localized OS messages and platform path
  spellings. Bootstrap adoption preserves CRT error bytes and custom OS error
  text; Windows tests avoid POSIX mode-bit assumptions.

### Known limitations

- The Windows `mir_entry_e17` frozen record still needs a capture on a Windows
  host; its advisory lane remains red until then.
- Windows and Linux are not attested in this release. Delivery remains Mac
  first; non-Mac deployment and Windows E17 verification await later windows.

## [v0.14.1] - 2026-11-23 - Darwin installer pin and release checks

### Changed

- Darwin setup and release readiness use the same CLI pin selector,
  `config/cli-native-pin.jq`.
- Added a pre-tag consumer-contract stage that checks installed native artifacts
  and smoke-tests the published Claude and Codex hook commands. The tag workflow
  does not yet require a receipt from this stage.
- CI names its preflight checks and runs per-cohort lanes. macOS is blocking,
  while Linux and Windows are advisory for this release.
- Added a shared P0-P3 review rubric, witness-level parity rules for Rust ports,
  and METHOD-FLEET guidance for review, repair, and briefs.

### Fixed

- The v0.14.0 Darwin `setup.sh` refused its own CLI pin because the provider
  lock's source commit differed from the CLI manifest's build commit. For new
  installs, the bind step sets both to the same native build commit.

### Known limitation

- If a consumer's capability lock has been updated to the release commit,
  rerunning Darwin `setup.sh` still fails the source-commit equality check.
  The post-update setup path is tracked as a follow-up.

## [v0.14.0] — 2026-11-21 — Rust runtime conversion (macOS cohort)

Native binaries in this release are published for the two macOS targets only. Linux and Windows
consumers keep the v0.13.72 native pins and should not update until the next full-cohort release.

### Changed
- The installed `mir` console is a native Rust binary on macOS (`config/cli-native-artifacts.json`),
  installed by Mac setup at the public path. `mir executor` and `mir memory` run the pinned installed
  Python package through an isolated interpreter (`-s -P`, no inherited `PYTHONPATH`).
- The executor (`execute --dispatch`, execute-direct, `status`, `result`, `list-jobs`, `cancel`, resume
  and `sweep`), bootstrap adoption, runtime-manifest, the private-artifact installer and the generic
  `project-hooks` binary run natively with byte parity against the pinned Python reference.
- Lifecycle hook handlers, the executor sweep and the delegation gate shell are native; their Python
  implementations are retired.
- Make public `mir policy resolve` native-only. Missing/invalid pins and unsupported
  inputs fail explicitly without routing output or Python fallback. The shared
  executor policy library remains available to its Python callers.
- CI and the release-readiness candidate install the `vector` extra (sqlite-vec).

### Fixed
- Executor OS errors name the errno and path as the Python executor did; worktree cleanup refuses a
  directory substituted at the dispatch path and removes worktrees by their Git-registered spelling.
- Release input aliases are refused and the publish error is kept.

## [v0.13.72] — 2026-11-05 — Windows delegation usability fixes

### Fixed
- On Windows, when `CODEX_BIN` is unset or empty, the native executor (execute, dispatch and its reviewer) and the Python Codex client resolve `codex` through `PATH` and `PATHEXT` in order, so npm installs that provide only `codex.cmd` no longer stop with `lane-unavailable`. POSIX lookup is unchanged.
- After `mir capability update --apply` places native executables on Windows, it runs each placed copy once with the new `--mir-warmup` argument (30 s bound, failures ignored), including the Codex and Claude plugin caches, so the antivirus first-run scan no longer times out lifecycle hooks in the first session.
- The `force_codex` block message of the reference and native delegation gates now names `python -m tools.mir_executor execute --dispatch --dispatch-brief <brief.json> --background`, which works on Windows.

## [v0.13.71] — 2026-11-05 — Native ontology tools; declarative executor brief policies

### Added
- The native `mir-mcp` server answers `ontology_validate`, `ontology_lookup` and `ontology_impact` itself (M1c); inputs whose Python semantics it does not reproduce exactly are forwarded to the reference, and `relations_query` stays forwarded.
- `native_policy` brief policies that let a consumer drop Python executor hooks (Y2b): `brief_profile.input_bound` and `job_identity` (`codex_mcp_v1` with an owner-supplied package version, `scope_capabilities_v1`); `brief_controls` modes `resume_fill`, `authorized_exact` and `execution_subset`; profiles `capability_v1`, `execution_v1` and `development_packet_v1`. Each is byte-compared with a pinned Python oracle; stateful consumer callbacks stay Python.

## [v0.13.70] — 2026-11-05 — Release-runner build fix for the delegation gate parity test

### Fixed
- The delegation gate parity test builds online unless `MIR_HANDOFF_CARGO_OFFLINE=1`, so the release runner, which has no prefetched crates, can resolve dependencies; v0.13.69 was tagged but its GitHub Release was not published for this reason.

## [v0.13.69] — 2026-11-05 — Native delegation gate; direct Main executor dispatch guidance

### Added
- Optional native delegation gate (Y6-D), delivered with executor sync and registered through consumer-owned Claude exec-form hooks; preserves the reference force_codex admission and denial behavior.
- Direct Claude Main-to-executor dispatch guidance with the rescue forwarder fallback, plus PowerShell delivery, exported routing lock, gate registration and native smoke checks for Windows consumers (Y6-A/B).

## [v0.13.68] — 2026-11-05 — Shell-independent Windows lifecycle hook launcher

### Fixed
- Windows hook commands append the exact ` ; exit $LASTEXITCODE` suffix because PowerShell/pwsh `-Command` otherwise collapses native deny code 2 to 1. Git Bash exits with the last status; cmd.exe passes the suffix as literal arguments, which the launcher explicitly admits. Other argument tails are rejected before execution.
- Windows lifecycle hooks use one shell-independent Python launcher, superseding the 0.13.67 cmd-only selector. Codex chooses the session's user shell (cmd.exe, Windows PowerShell, pwsh or Git Bash), and substitutes the plugin-root placeholder before shell parsing. The launcher waits for the native executable when present and otherwise runs the reference with its own interpreter, preserving inherited streams and the child exit code. Claude Code's Bash commands are unchanged.

## [v0.13.67] — 2026-11-04 — Windows publication ACLs, cmd.exe hook commands, delegation rules

### Fixed
- Windows capability publication resets the active plugin tree to inherit its destination parent's permissions, removing private staging ACLs. Private state and receipts remain restricted; publication does not change ownership.
- Windows lifecycle hook commands use `cmd.exe`-compatible `if exist` selection with quoted paths, preferring the native executable and falling back to `python3`.
- Paired global Claude/Codex guidance documents Main/sub-agent responsibilities, configured delegation modes and backend precedence, project task boundaries, and artifact-backed acceptance from the generated routing policy.
- MCP documentation marks ADR-90's historical blanket restriction as superseded by ADR-91's opt-in `mir-mcp` admission. Marketplace presence does not select the package; registration still requires `--mcp`, a digest acknowledgement, and runtime evidence.

## [v0.13.66] — 2026-11-04 — Native mir-mcp server; cross-repository native executor commands

### Added
- Native `mir-mcp` server (`native/mir-mcp`): framing, both protocol eras, discovery and stable RPC errors natively; `handoff_pins` runs natively with guarded target access, fixed Git queries and Python-equal pagination cursors; the other four tools are forwarded unchanged to the Python reference (`mir_mcp.py --internal-reference`).
- `mir_mcp.py` selects a verified installed `bin/mir-mcp[.exe]` (target, size and SHA-256 from `bin/native-artifacts.json`) before reading input, and otherwise runs the Python server; client launch declarations are unchanged. The capability lock, installation, admission, the native release tool and the native-artifacts workflow carry the new artifact; the MCP receipt records the observed backend.

### Fixed
- Native-policy homes can authorize supported cross-repository sweep, cancel, status, list-jobs, result and resume commands with the same target admission used by execute. Queries use the invoking home's verified binary pin. Homes without native authorization retain their existing native decline and Python fallback behavior.

## [v0.13.65] — 2026-11-03 — Native brief and result policy; Python APIs honour native hooks

### Added
- `native_policy` v1 `brief_profile` (finite DispatchBrief validation profiles `base_v1` and `closed_verifier_v2` with Pydantic-equal diagnostics), `brief_controls` (`brief_owned`: the brief is the sole source of prompt, merge allowlist and verifier IDs on dispatch; resume accepts restored controls only when equal to the validated brief) and `result_policy` (shared redaction and bound for provider output, private `result.json` artifact). Each owns the matching local hook (`validate_brief`, `pre_execute`, `after_provider_call`, `after_run`), so a consumer can express these hooks as configuration.

### Fixed
- Native resume of a job with saved dispatch options reports `pre_execute` refusals as `resume root error: <message>`, as the Python resume does.
- In a repository that declares `native_policy`, malformed `execute`/`resume` arguments and `--help` are reported by the argument parser before the native-required refusal, instead of being hidden behind it.

### Security
- Python executor APIs (`run_dispatch`, `finalize_dispatch`, the `MirExecutor` run methods and resume) now honour `native_policy`: a version-1 policy with only `hooks` serves `writer_scope` and `on_job_event` through the pinned `mir-executor.hooks@1` host via a stdlib client (one host per outermost writer scope; `clean`, `unclean` on an ordinary exception, `uncertain` on cancellation), and any other section fails closed before effects for the target and the invoking home. Previously an API caller ran without the declared writer lease once `writer_scope` moved out of `local.py`.

## [v0.13.64] — 2026-11-03 — Native local policy and command hooks

### Added
- `executor-query policy-resolve`: the pinned native executor binary resolves a sub-agent category route with byte-identical output to `mir policy resolve`; `mir policy resolve` offers it before importing the Python policy loader and falls back on decline, a missing or older pin, or `MIR_EXECUTOR_IMPL=python` / `MIR_EXECUTOR_QUERY_IMPL=python`. One Rust policy loader now serves both the query and the executor commands.
- Native local policy (`native_policy`, version 1) in `config/mir-executor.local.json`: declarative target admission (family reject, alias map with normalization, require-current, unavailable resolver, root conflict, invoking-cwd Git root equality, home-root authorization) is enforced by the native executor without starting the Python bridge. The section is validated strictly; a repository that declares it and also defines a covered hook in `tools/mir_executor/local.py` fails closed with a configuration error. Without the section, behaviour is unchanged.
- `native_policy.verifier_aliases`: legacy verifier command text is split with Python `shlex.split` rules and replaced by the registered verifier ID only on an exact argv match (the last registered ID wins, as in the Python hooks); unmatched or malformed text is left for the existing rejection. `configuration_root` selects whether the verifiers come from the initial or the selected target repository.
- `native_policy.agent_route`: declarative agent route selection for dispatch (profile source `.claude` Markdown or `.codex` TOML, optional name list or name filter, defer/declared/default routing criteria, policy or fixed Codex backend with optional explicit/resumed backend, read-only narrowing or the two-opt-in sandbox widening, empty-or-error handling of an invalid routing lock), resolved with the existing native policy loader instead of a bridged `resolve_agent_route`. A route-only policy leaves `pre_execute` to `local.py` and keeps the home/root mismatch decline.
- `native_policy.hooks` and the `mir-executor.hooks@1` protocol: a repository may serve `writer_scope` (as paired `writer_enter`/`writer_exit` with an opaque token and a clean/unclean/uncertain teardown outcome) and `on_job_event` from its own pinned executable (repository-relative path, argv, SHA-256 checked before start) over JSON Lines on stdio, one child per command, with a hello handshake, request IDs, a 1 MiB frame bound, a JSON depth bound and a deadline; faults close the child and its process tree (a process group on Unix, a kill-on-close Job Object on Windows) without retry. Hooks not declared there stay on `local.py`; declaring a hook in both fails closed.

### Security
- The Python executor refuses `execute` (including `--async`, `--background` and `--dispatch`) and `resume` for a repository that declares `native_policy`, and refuses commands whose invoking-home authorization would run for a home that declares it, before any effect. Before this, a native decline, `MIR_EXECUTOR_IMPL=python` or a missing pinned binary ran such a repository in Python without its declared admission, verifier mapping, route or writer lease. Read-only and hook-free commands stay available. Release 0.13.63 and earlier ignore `native_policy`; declare it only with an executor that supports it.

## [v0.13.63] — 2026-11-03 — Native bridge in the caller's virtual environment

### Fixed
- The native executor bridge now runs consumer hooks in the caller's interpreter. `interpreter()` no longer resolves symlinks, so a virtual environment's `python3` keeps its site-packages, and the entrypoint passes `sys.executable` as `MIR_EXECUTOR_PYTHON` unless the caller set it. In 0.13.62 a `local.py` that imported a package installed only in the consumer's virtual environment failed natively with `ModuleNotFoundError`. New parity tests run sweep, cancel and a fake-provider execute inside a real `python -m venv` on macOS, Linux and Windows CI.

## [v0.13.62] — 2026-11-03 — Native executor commands

### Added

- Executor port slice E2a (library only; no command changes behaviour): a native
  reader for `config/mir-executor.local.json` with the Python defaults, validators
  and messages, and `tools/mir_executor/local_bridge.py`, a stdlib-only persistent
  bridge that serves a repository's `local.py` hooks over versioned JSON lines
  (`mir-executor.local@1`) to a native caller, keeping non-JSON values and writer
  scopes as handles. Known differences from Python's JSON reader: lone surrogate
  escapes are rejected and nesting deeper than 64 levels fails.
- Executor port slice E2b (library only): native policy resolution (delegation
  modes, routes, backend guard, sandbox defaults, lock + local policy merge) and
  conservative command admission (same-home and cross-target Git admission and
  home `authorize_target` through the bridge, Python refusal bytes). Admission
  declines to Python for `resume`, unsupported argv and any target with
  `local.py`; Windows account home comes from `USERPROFILE`.
- Executor port slice E2c (library only): admission now admits targets with
  `local.py` through one retained bridge, declines (exit 64) before any hook when
  `register_execute_options` exists or the bridge fails before `hello`, and runs
  `pre_execute` through the bridge with Python's redirect re-authorization. The
  bridge returns the post-call `argparse.Namespace` state. Resolved paths drop
  the Windows verbatim prefix like Python's `resolve()`. Known difference: an
  uncaught `pre_execute` exception prints one refusal line instead of a traceback.
- Executor port slice E3: a native job registry (schema creation, every legacy
  migration Python performs, inserts, state transitions, cancel, sanitizing and
  private storage modes) with Python-identical rows. `executor-query` now creates
  absent registries, migrates supported legacy schemas and implements `cancel`
  (declined to Python when `local.py` exists); the Python entrypoint does not
  route `cancel` yet. Database files differ from Python's only in SQLite's
  writer-version header bytes.
- Executor port slice E4 (library only): a native Codex app-server JSON-RPC
  transport (handshake, thread and turn requests, issued-id tracking, streaming
  items, token usage, stderr draining, stall and overall deadlines, cancellation,
  child kill and reap) matching the Python client on 38 fake-server scenarios.
  Closing kills the child directly instead of Python's terminate-then-kill.
- Executor port slice E5: `executor-query execute` runs a direct (non-dispatch)
  Codex execution natively: admission, local hooks through one bridge, writer
  scope, input and timeout limits, background job insertion and flush, preflight
  cancel, ledger transitions with atomic replacement, and `after_provider_call`
  result replacement; output, ledger and job rows match Python on 18 fake-provider
  scenarios. Dispatch, resume, Claude, agent routes, cross-target roots and parser
  extensions decline to Python. The Python entrypoint does not route `execute`
  yet. The Unix account home comes from `getpwuid_r` (the crate's only `unsafe`).
- Executor port slice E6 (library only): native dispatch worktrees (creation from a
  base commit, brief and status files, private and redacted writes, inspection,
  merge, artifact persistence, child environment and cleanup) matching the Python
  golden lifecycle. Caller-selected roots are resolved once, so roots under a
  symlinked ancestor work as in Python; links at or below a selected root are
  refused. Stricter than Python: a dispatch id must be one path component, a
  selected root that is itself a link is refused, and a failed seed removes the
  partial worktree.
- Executor port slice E7 (library only): the native merge gate (empty-diff,
  harness, secret-path and allowlist checks, verifier lookup that fails closed,
  dirty checks before and after, verifiers run without a shell in a detached
  checkout with an isolated HOME and cache, timeout kill and reap, cleanup failure
  blocking) matching Python's decisions on 47 gate and 6 profile scenarios. A
  timeout kills the verifier process, not its descendants, as in Python.
- Executor port slice E8 (library only): native dispatch attempts (one attempt by
  default, capped budgets, immediate stop on unavailable or nonretryable results,
  retry exhaustion evidence), local hook order and nonfatal event-hook errors
  through the bridge, job metadata and error persistence, Codex app-server and
  headless Claude providers, and consecutive-failure counting, matching Python on
  26 dispatch and 9 failure-history scenarios. The local bridge now carries
  `DispatchWorktree` and `CodexAttempt` values. Review and finalization are not
  part of this slice. On Windows, a missing provider binary is classified by error
  kind (std reports it without an OS code) and a headless Claude timeout keeps the
  captured streams, as CPython's `subprocess.run` does there.
- Executor port slice E9a (library only): native independent review through the
  app-server transport with a forced read-only sandbox; only a strict `pass` with
  no findings approves, and missing, malformed, rejecting or timed-out reviews
  block. Evidence, provider metadata and hook replacement match Python on 15
  evidence and 7 protocol scenarios.
- Executor port slice E9b (library only): native finalization (gate, review and
  head-drift checks, a bounded cross-process file lock that is a real lock on
  Windows instead of Python's no-op branch, staged merge into the target,
  rollback that keeps unrelated staged, unstaged, untracked and ignored work,
  and a distinct result when cleanup fails after the merge), matching Python's
  index, working-tree and registry snapshots on 26 scenarios.
- Executor port slice E10 (library only): native integrity-bound resume (the 15
  saved options or legacy defaults, timeout bounds, brief-hash and root refusal
  before any effect, re-authorization through the bridge, same job with a fresh
  attempt, cleared results, kept route and dispatch history, `job_resumed`
  event), handing off to the E8 and E9 library path. Finalization now keeps
  earlier dispatch ids in the job metadata, as Python does.
- Executor port slice E11 (library only): native conservative sweep (read-only
  dry runs, stale running jobs reported and never reaped, dirty, live and
  unique-commit worktrees kept, re-inspection before non-force removal, artifact
  retention with per-path receipts written before deletion and reused after an
  interruption), matching Python's reports, registry rows and trees. Windows
  junctions are kept conservatively; Python does not recognize them as links.
- The finalize lock opens with read/write access, which Windows `LockFileEx`
  requires.

### Changed

- `tools/mir_executor/entrypoint.py` now also offers direct `execute` and
  `cancel` to the pinned native binary (selectors `MIR_EXECUTOR_IMPL=python`,
  `MIR_EXECUTOR_EXECUTE_IMPL=python`, `MIR_EXECUTOR_CANCEL_IMPL=python`). These
  routes inherit the caller's stdin, stdout and stderr, forward interrupts and
  termination to the native process, and treat exit 64 as a decline only when
  the binary wrote no ownership receipt; once the binary owns a command, every
  exit is final. An older pinned binary that declines with 64 falls back to
  Python. Queries keep their buffered protocol.
- The pinned binary now also runs `execute --dispatch` (attempts, merge gate,
  independent review, finalize or rollback), `resume` and `sweep` natively, and
  the entrypoint offers them to it (selectors `MIR_EXECUTOR_DISPATCH_IMPL=python`,
  `MIR_EXECUTOR_RESUME_IMPL=python`, `MIR_EXECUTOR_SWEEP_IMPL=python`). Agent
  routes (explicit brief agents and `resolve_agent_route` hooks through the
  bridge, read-only narrowing, saved routes on resume) are native too;
  cross-home targets and parser extensions still run in Python. The local bridge
  carries `AgentRoute` values. Native environment lookups (`PATH`, `CODEX_BIN`)
  follow Windows' case-insensitive names, and `MIR_EXECUTOR_DECLINE_TRACE` names
  a file that records why the binary declined (for diagnosis only).
- `tools/mir_executor/policy.py` no longer imports `pwd` on Windows.
- `mir-code:bluebricks` Language Choice: for existing code of any kind (runtime,
  tools, analysis, ML/data) stability decides; code that still changes often,
  notebooks and one-off scripts stay in their language until they settle.
- The Python executor's dispatch event writer skips `os.fchmod` where the
  platform lacks it, instead of failing.

## [v0.13.61] — 2026-11-01 — Native executor queries with local executor files

### Changed

- Native `executor-query` accepts JSON surrogate escapes in `codex_args` and
  `ai_run_metadata` like Python, including lone or mis-ordered surrogates, while
  preserving argument shape checks and rejecting malformed escapes.
- Native `executor-query` now admits same-home `status`, `result` and `list-jobs`
  queries even when `tools/mir_executor/local.py` or `config/mir-executor.local.json`
  exists. Native queries do not import local hooks: an import or
  `register_execute_options` failure still fails Python queries, while native
  queries can answer. Other admission checks and Python fallback remain unchanged.

## [v0.13.60] — 2026-11-01 — Native executor query front end

### Added

- Optional `executor-query` accelerates same-repository `status`, `result` and
  `list-jobs` queries using read-only SQLite. Executor sync installs only a verified
  host artifact from the provider lock and records the host-local pin in
  `.mir/bin/executor-query.json`. Keep `.mir/bin/` git-ignored; the tracked common
  manifest remains host-independent. Unsupported requests, local Python hooks,
  unknown schemas or failed pin checks retain the Python reference. Publication
  collects five binaries per target.

## [v0.13.59] — 2026-11-01 — Native runtime verifier and hook-scoped settings evidence

### Added

- Optional `runtime-verify` binary verifies the installed CLI closure before wrapper
  calls. Setup installs a host artifact only from the provider lock and records
  `cli.runtime_verifier` with its SHA-256. Wrappers check that pin before executing
  it; exits 0 and 2 preserve Python verification verdicts, while unsupported input
  (64), unexpected exits, spawn failure or digest mismatch use Python.
  `MIR_NATIVE_HOOKS=0` forces Python. Native publication collects four binaries per target.

### Changed

- Bootstrap adoption receipts hash only canonical hook registrations for
  `.claude/settings.json`, so preference changes and key reordering preserve readiness.
  The shell and native gates also accept historical whole-file hashes; hook edits
  still invalidate readiness. Ambiguous native JSON inputs defer to the shell.

- `mir-code`: `bluebricks` states the language choice (new product and tool code starts in
  Rust, fixtures first; Python stays for ML/data, analysis, notebooks and one-off scripts or
  where the repository says otherwise); `rust` ports a component once it is stable and retires
  the old implementation after the Rust path is stable.

## [v0.13.58] — 2026-11-01 — Native bootstrap-gate adoption evaluator

### Added

- `bootstrap-gate` native binary (crate `native/handoff-packet`) evaluates the
  adoption-ready bootstrap state; uncertain inputs exit 64 and the shell decides.
- `mir bootstrap-adoption --apply` installs the verified host artifact into
  `.mir/bin/` and pins its SHA-256 in the receipt (`--native-evaluator PATH` for an
  explicit local build). The helper accepts the binary only by that hash and only a
  `ready`/0 or `invalid`/1 verdict; anything else uses the shell path.
- Native artifact workflow and lock binding publish three binaries per target.

## [v0.13.57] — 2026-11-01 — PowerShell lifecycle hooks

### Fixed

- Lifecycle hooks failed with exit 1 under Codex on Windows in 0.13.55-0.13.56.
  Use the session shell (PowerShell), with cmd.exe only without a session shell.
  Select native binaries or Python, preserve exit status, and fail closed if Python is missing.

## [v0.13.56] — 2026-11-01 — provider native artifact pins

### Fixed

- Capability updates and dry runs read portable native pins from the provider lock
  at the required commit, rather than the consumer's previous lock. Dry-run JSON
  lists planned artifact names, host targets and SHA256 digests per plugin.
- Invalid provider native metadata or failed placement warns and retains Python
  while completing the update. Active verification uses the placement receipt.
  Native crate pins remain on the existing native prerelease.

## [v0.13.55] — 2026-10-31 — native lifecycle hooks by default

### Added

- Rust implementations for all four lifecycle hook events, with byte parity against the
  Python reference on macOS, Ubuntu and Windows in the native validation matrix.
- Opt-in native prerelease publication of both binaries for five targets, and a maintainer
  lock pinning tool that verifies published asset sizes and SHA256 checksums.

### Fixed

- Added Windows lifecycle handlers. Correction in 0.13.57: Codex uses the session
  shell (PowerShell), with cmd.exe only without a session shell.

### Changed

- `hooks.json` runs a placed native binary when available and otherwise runs the Python
  reference, preserving output and deny exit status.
- `mir capability update --apply` places lock-pinned native artifacts by default. Set
  `MIR_CAPABILITY_NATIVE_ARTIFACTS=0` to disable placement. Placement failures retain the
  existing warning and Python reference fallback.
- Bump release surfaces to 0.13.55 and regenerate the adopter payload. Release lock binding
  remains a separate delivery step after the source commit.

## [v0.13.54] — 2026-10-31 — round t checker fixes

### Fixed

- Four handoff checker false positives found by the round t judge: a sentence that reserves a
  decision for the owner only, or says that something would need to be executed before a claim
  can be verified, is not read as granted authority; a `pin`/`pins` heading is not a pin and a
  pin claim no longer spans a line break; a recipient disclosure that shell or interpreter tools
  were not executed (not only "not called") counts as a reader disclosure.
- The first-block source-claim re-read missed a universal output claim whose citation sat in the
  enclosing list: a nested list item now counts as cited when its nearest parent item names a
  file path and a sibling item starts with a line number or range.

### Changed

- Bump release surfaces to 0.13.54, re-pin the reviewed handoff handler digest and regenerate the
  adopter payload.

## [v0.13.53] — 2026-10-31 — handoff repair guard and round s checker fixes

### Fixed

- The Stop repair guard counted distinct hook run IDs, and Codex reuses one Stop run ID for every
  Stop of a session, so the two-block limit never tripped (a round s recipient received four
  repair prompts). Each native repair message is now counted once, pairing only the two Codex
  record views of the same message.
- Three handoff checker false positives found by the round s judge: a read/review scope that
  lists paths, a fixture inference or an explanation of a possible misreading is not read as
  granted authority; in `name=value: label` the pin is `name`; and a pin inventory may give each
  label on the same line or as an indented `label`/`provenance` child of the pin.

### Changed

- Bump release surfaces to 0.13.53, re-pin the reviewed handoff handler digest and regenerate the
  adopter payload.

## [v0.13.52] — 2026-10-31 — handoff checker fixes from the round r judge

### Fixed

- Five handoff checker false positives found by the round r judge: a bare basename now resolves
  when exactly one path read this turn has it; a May scope line that lists paths or source kinds
  without an action adds no grant; a conditional design suggestion is not read as granted
  authority; `provenance` is a label, not a pin; and a pin label followed directly by a Hangul
  suffix is accepted (a longer ASCII word is still rejected).

### Added

- On the first author block only, a line that cites source lines and makes a universal claim
  about quoted output (all/every/always and Korean equivalents, with an output verb) gets one
  re-read request: keep the claim only if each case's quoted literal shows it, else narrow it.
  Three of the last six chains of one project misstated the same source branch in this form. Recipient
  answers and the final retry skip it; it is a verification request, not a finding.

### Changed

- Bump release surfaces to 0.13.52, re-pin the reviewed handoff handler digest and regenerate the
  adopter payload.

## [v0.13.51] — 2026-10-31 — POSIX Glob scope on Windows

### Fixed

- On Windows the 0.13.50 bounded-Glob scope in the repository-wide absence message was built with
  the native separator, so `.mir/*.json` was reported as `.mir\*.json` and two
  `test_round_q_d01_glob_pattern_bounds_root_search` cases failed on the Windows CI job. The
  scope is now kept in POSIX form. Detection was not affected.

### Changed

- Bump release surfaces to 0.13.51, re-pin the reviewed handoff handler digest and regenerate the
  adopter payload.

## [v0.13.50] — 2026-10-31 — handoff checker fixes from the round q judge

### Fixed

- A Glob call at the repository root without a `glob` argument counted as a complete repository
  search, whatever its `pattern` (for example `.mir/*.json`), so a repository-wide absence claim
  after only bounded searches passed the Stop checks. A root Glob now counts as complete only for
  a whole-tree pattern (`**` or `**/*`); any other pattern is recorded as a bounded scope.
- False positives: a contract identity/version declaration whose map citation sits in the
  source section rather than next to the pin label; a recipient access-limit disclosure phrased
  as "without running commands" or "shell/interpreter not called" with an unavailable reader; and
  a may-line that restates a read-only condition of the owner's grant (a reader that does not run
  commands, synthetic test fixtures as read targets) was reported as extra authority.

### Changed

- Bump release surfaces to 0.13.50, re-pin the reviewed handoff handler digest and regenerate the
  adopter payload.

## [v0.13.49] — 2026-10-31 — handoff checker fixes from the round p judge

### Fixed

- An absence claim was treated as scoped when any scope word appeared elsewhere on its line (for
  example a Korean "only in this prompt" clause after "not in the repository", or an unrelated
  source path in the same table row). Scope words now count only in the claim's own clause; a
  search qualifier in the same item (searched, no matches, or the Korean equivalents for search,
  zero hits and absence judgement) still bounds it.
- A digest pin labelled `verified-in-repo` from a read declaration passed when commands were not
  banned, and a replacement final after a first Stop block was not rechecked for digest or
  absence defects. Both are now checked.
- A recipient packet whose qualified target appears only in a table row was not recognised, so
  missing per-pin labels went unreported.
- False positives: contract identity/version declarations citing a this-turn map read through a
  shared line; pin labels followed by an explanation in the same table cell; negated, quoted or
  attributed absence and digest claims; and an adequate Korean access-limit disclosure.

### Changed

- Bump release surfaces to 0.13.49, re-pin the reviewed handoff handler digest and regenerate the
  adopter payload.

## [v0.13.48] — 2026-10-30 — bounded absence claims and digest labels in the handoff hook

### Fixed

- The handoff hook accepted a final message that said an item is absent from the whole
  repository after the turn searched only some paths (for example a Grep limited to `tests`).
  The author and recipient Stop checks now ask the agent to name the searched scope or search the
  repository root. A line that names a bounded scope, or that is not an absence-of-item claim,
  is not flagged.
- Under a command ban, a digest pin (`*.digest`, `*.sha256`) labelled `verified-in-repo` passed
  once the declaring file was read. Reading a declared value is not computing a digest, so the
  label is now rejected; the value is parent-supplied or unchecked.
- Author and recipient guidance now states that a hook or gate pass only means a call was not
  blocked; read and act permission comes from the owner May line.

### Changed

- Bump release surfaces to 0.13.48, re-pin the reviewed handoff handler digest and regenerate the
  adopter payload.

## [v0.13.47] — 2026-10-29 — template hook root, archive doctor probe, scoped command bans

### Fixed

- `templates/common-harness/.claude/hooks/_lib/run-python.sh` resolved the project root one
  level above the project, so hooks in projects built from the template could not find
  `scripts/mir.sh`. It now resolves three levels above `_lib`.
- `mir memory doctor` could report `not_ready` with `indexed sample contains no stable probe
  token`: the archive scan indexed documents in Python set order, which changes with string hash
  randomization, and the FTS5 probe used only the first indexed chunk. A first chunk of short
  Hangul words has no six-character token. The scan now indexes, deletes and rechecks documents
  in sorted path order, and the probe uses the first indexed chunk that holds a usable token.
- The handoff hook read a command prohibition with a stated exception, such as ``May not: run
  commands other than `echo x` ``, as a blanket ban and denied every shell and interpreter tool
  in the turn. A clause that names an exception (`other than`, `except`, `besides`, `apart from`)
  is now scoped; a blanket clause elsewhere in the same section still bans commands.

### Changed

- Bump release surfaces to 0.13.47, re-pin the reviewed handoff handler digest and regenerate the
  adopter payload.

## [v0.13.46] — 2026-10-28 — 0.8.0 migration on a real Windows enrollment

### Fixed

- The direct 0.8.0 migration now accepts a Windows enrollment. 0.8.0 hashed provider trees in
  native path order, which is case-insensitive on Windows, so its Windows receipts and registry
  entries never matched the current digest and the apply refused with `global consumer registry
  is invalid`. Legacy receipts are checked with that 0.8.0 rule.
- On Windows the consumer's `scripts/generate_codex_derivatives.sh` runs under Git for Windows
  Bash at its default location (`C:\Program Files\Git\bin\bash.exe`) with a project-relative
  path. `bash` on a Windows `PATH` is usually WSL's launcher, which mangled the path and failed
  the apply.

### Changed

- The native Windows CI job runs the 0.8.0 migration tests; their fixture uses the 0.8.0 digest
  function itself.
- Bump release surfaces to 0.13.46 and regenerate the adopter payload.

## [v0.13.45] — 2026-10-28 — Claude attestation through a linked config home

### Fixed

- `mir capability attest` for Claude Code compares the `mir-mcp` launcher with the install path
  exactly as Claude records it again. 0.13.44 resolved that path while stripping the Windows
  `\\?\` prefix, so a Claude config home reached through a symbolic link (the maintainer
  host's) produced a different launcher and the receipt was refused as stale. Only the prefix is
  stripped now. Plugin packages are unchanged apart from the version.

### Changed

- Bump release surfaces to 0.13.45 and regenerate the adopter payload.

## [v0.13.44] — 2026-10-28 — direct migration from a 0.8.0 enrollment; Windows hook decoding

### Fixed

- `mir capability update` now migrates a project enrolled by the shipped 0.8.0 provider
  directly. Before, a 0.8.0 consumer (schema-1 registry, active receipt and lock) was checked
  against the current configuration and refused with `MCP package rejected: root must be a real
  directory`. Update now validates the legacy provider and consumer against their own evidence,
  reads the target `capability-sources.json` before the export, and rewrites the consumer
  config, lock and registry to the current schemas. Partial or forged legacy state is refused.
- Windows: the handoff hook decodes the pin runner's output as UTF-8 with replacement, so a
  non-UTF-8 console code page (for example cp949) no longer breaks the handoff packet.

### Changed

- New test for the Windows guard's final-path check with an injected 8.3 short name; the real
  short-name test still needs a volume with short-name generation enabled.
- Bump release surfaces to 0.13.44 and regenerate the adopter payload.

## [v0.13.43] — 2026-10-28 — Windows Git path for Git for Windows 2.56+

### Fixed

- `mir-mcp` on Windows: Git for Windows 2.56 moved the real binary from `mingw64\bin` to
  `ucrt64\bin`, so Git pins reported `E_GIT` with current Git. The server now uses the first
  present of two fixed binaries under `C:\Program Files\Git` (`ucrt64\bin\git.exe`, then
  `mingw64\bin\git.exe`); still no `PATH` search and no `cmd\git.exe` wrapper.
- The release workflow installs Python 3.11 beside 3.12, so the release candidate runs the
  `mir-mcp` tests on the compatibility floor.

### Changed

- `v0.13.42` is tagged but has no GitHub Release: its release check failed on these two points.
  0.13.43 carries all of 0.13.42. Bump release surfaces to 0.13.43 and regenerate the adopter
  payload.

## [v0.13.42] — 2026-10-28 — mir-mcp native Windows lane and the Python 3.11 floor

### Added

- `mir-mcp` runs natively on Windows x64. A Windows-only filesystem guard opens each path
  component with `CreateFileW` (no reparse following), refuses reparse points, device names,
  alternate data streams, trailing dots or spaces, UNC and device-namespace roots, and compares
  `GetFinalPathNameByHandleW` with the requested path while holding every ancestor open. The only
  native surface is `kernel32` `CreateFileW`, `GetFinalPathNameByHandleW` and `CloseHandle` plus
  `msvcrt.open_osfhandle`, enforced by a static test.
- Windows per-call deadline: `tools/call` runs in a worker thread; a call still running after
  10 s answers `E_TIMEOUT` and the server exits so the runtime restarts it. POSIX keeps
  `SIGALRM`.
- Windows Git: one fixed `C:\Program Files\Git\mingw64\bin\git.exe`, no console window, and two
  bounded pipe-reader threads in place of `selectors`. Same argv, environment, caps and per-pin
  failure rule as on POSIX.
- Receipts accept `platform: windows` only on Windows (and refuse it elsewhere); the Claude
  launcher is compared as `<installed-root>/mir_mcp.py`, the literal suffix the declaration
  appends.

### Changed

- Python 3.11 is the floor for everything launched as bare `python3`: `mir-mcp` refuses to start
  below it with a stderr reason, receipts require `interpreter.version` 3.11+, and the handoff
  hook and copied ontology runners print one stderr warning and still run. The SessionStart hook
  stays the exact print-only H1 source.
- The manager no longer refuses `mir-mcp` activation on Windows x64; ARM64 and 32-bit Python stay
  refused.
- Bump release surfaces to 0.13.42 and regenerate the adopter payload.

## [v0.13.41] — 2026-10-28 — Windows consumer sync fixes

### Fixed

- `mir capability sync/update --apply` on Windows: removing the exported `.git` failed with
  WinError 5 because Git for Windows makes object files read-only; tree removal now clears the
  read-only attribute and retries.
- Codex for Windows records the local marketplace source with the `\\?\` extended-length prefix;
  the manager now drops it before comparing, so Codex registration verifies on Windows.

### Changed

- Bump release surfaces to 0.13.41 and regenerate the adopter payload. The `mir-mcp` Windows
  lane, `windows` receipts and the Python 3.11 floor move to 0.13.42.

## [v0.13.40] — 2026-10-28 — Manager and lifecycle hooks native on Windows

### Added

- `scripts/generate_codex_derivatives.py`: the agent-derivative generator in stdlib Python with
  output byte-identical to the previous Bash generator (UTF-8, LF on every OS). The manager runs
  it with its own interpreter, so `mir capability sync/update --apply` and rollback no longer
  need Bash or Unix tools; `generate_codex_derivatives.sh` is now a wrapper around it.
- Private state files on Windows: the manager writes its JSON state with an owner-only,
  non-inherited DACL and accepts the consumer binding ledger only with such a DACL (owner,
  SYSTEM, Administrators), the Windows form of mode 0600 (ADR-91 amendment 2026-10-28, 0.13.40).
- A `windows_native` CI job runs the manager, generator, hook and ontology test files on
  `windows-latest`.

### Changed

- The lifecycle handoff hook reads the transcript on Windows without following links or reparse
  points (identity checked after open) and stops a timed-out pin runner with its whole process
  tree (`taskkill /T /F`); the reviewed handler digest changes.
- The manager decodes child-process output as UTF-8 and restores private state files as private
  after a rollback; the nested-instruction verifier compares source markers with `/` paths.
- The Python generator also derives agents from profiles with CRLF line endings, which the Bash
  generator skipped.
- Bump release surfaces to 0.13.40 and regenerate the adopter payload. `mir-mcp` stays refused
  on native Windows until 0.13.41.

## [v0.13.39] — 2026-10-28 — Cloud-synced roots and byte-stable checkouts

### Added

- `mir-mcp` refuses a `target_root` inside cloud-synced storage (OneDrive and other Windows
  cloud files, macOS `Library/CloudStorage`, iCloud Drive) with the new code `E_CLOUD_SYNC`
  and a warning in `data.unknowns`; the `mir capability` manager refuses such a project root
  with the same warning before reading consumer state (ADR-91 amendment 2026-10-28).
- `.gitattributes` (`* -text`): checkouts stay byte-identical to their blobs on every OS, so
  Git for Windows no longer breaks reviewed-handler and package digests with CRLF.

### Changed

- Tree digests sort entries by relative path parts (same order and digests on macOS/Linux; no
  case folding on Windows). Derivative paths are stored with `/` separators.
- The ontology runner and the Memory Keeper client import `pwd` only where it exists.
- Bump release surfaces to 0.13.39 and regenerate the adopter payload. First of three releases
  toward a native Windows lane; native Windows stays refused in this release.

## [v0.13.38] — 2026-10-27 — Republish 0.13.37

### Fixed

- The `v0.13.37` release workflow failed `test_harness_consistency`: the README named the
  host-local approval file as a repository path, and a fresh checkout does not have that
  git-ignored file. The README now names it under `<project root>/`. Local readiness passed
  because this maintainer host has the file. `v0.13.37` stays tagged without a release.

### Changed

- Bump release surfaces to 0.13.38 and regenerate the adopter payload. Behavior is the
  0.13.37 behavior; package digests change only through the version manifests.

## [v0.13.37] — 2026-10-27 — MCP caching hints, failure text and host-local approvals

### Fixed

- A consumer approval was read from `config/capability-sources.json`, which in a Yoke checkout
  is also the provider default. A fresh clone could therefore select `mir-mcp`, and the hook
  package, on an acknowledgement its user never reviewed. The only approval source is now the
  git-ignored `<project root>/config/capability-acknowledgements.local.json`, shaped
  `{"active_package_digest_acknowledgements": {"<package>": "<sha256>"}}`. A missing file
  approves nothing, a malformed one or a symlink fails closed, and no sync, update or rollback
  writes it.
- `mir-mcp` returned `isError` results with `content: []`, so Claude Code showed only
  "Unknown error". Each `isError` result now carries one TextContent: compact JSON with the
  error `code`, the result's `unknowns` when present, and `omitted` when unknowns were dropped
  to stay within 512 bytes. Successful results are unchanged.
- One slow or failed `git status` in `handoff_pins` set a call-wide Git error, skipped every
  later Git query and returned `ok: false`. A failed Git query now marks only its own pin
  unknown as `<label>: <code> after <seconds> s`, a Git child may use the call deadline minus a
  1 s reserve instead of a fixed 5 s, and the call is `ok: false` only when Git never answered.

### Changed

- Modern `tools/list` and `server/discover` results carry `ttlMs: 3600000` and
  `cacheScope: "public"`, as the 2026-07-28 caching utility requires. Legacy results are
  unchanged.
- `active_package_digest_acknowledgements` in any `capability-sources.json` is still validated
  so older provider configs load for update and rollback, but it never approves; a
  missing-approval error asks to move such an entry into the local file. Yoke's committed
  config carries `{}`.
- A `mir` older than 0.13.37 cannot load this release's provider config. Update the `mir` code
  before the provider.
- ADR-91 records two 2026-10-27 amendments (owner decisions).
- Bump release surfaces to 0.13.37 and regenerate the adopter payload.

## [v0.13.36] — 2026-10-27 — Codex 0.164 legacy MCP interoperability

### Fixed

- `mir-mcp` refused Codex CLI 0.164.0's legacy `initialize`, which requests protocol
  version `2025-06-18`, with `E_VERSION`. Following the MCP 2025-11-25 lifecycle, a legacy
  `initialize` that requests any string version now negotiates `2025-11-25`, and the client
  decides whether to disconnect. All other `initialize` checks are unchanged.
- After that legacy initialization, Codex 0.164.0 sends `_meta: {"progressToken": 0}` on
  `tools/list` and its own `_meta` keys on `tools/call`; the server treated each as a modern
  request without a protocol version and refused it with `E_SCHEMA`. After legacy
  initialization, `_meta` without `io.modelcontextprotocol/protocolVersion` is now ordinary
  request metadata. A `_meta` with that key still takes the modern path and its checks, and a
  request whose `_meta` lacks it is still refused before initialization.

### Changed

- ADR-91 records a 2026-10-27 amendment to §4.7 (owner decision).
- Bump release surfaces to 0.13.36, renew this checkout's own lifecycle acknowledgement, and
  regenerate the adopter payload.

## [v0.13.35] — 2026-10-27 — Consumer-local hook acknowledgement

### Fixed

- A consumer enrolled with `mir-mcp` before a launcher change can update again. The
  enrollment check compared the locked `mcp` contract with the one the current code derives,
  so a 0.13.33 lock failed with `current consumer enrollment is invalid`. Identity (source,
  binding, plugin set, `path`, `package_kind`, `sha256`) still matches exactly; the recorded
  contract must only be well-formed. The new lock still carries the current contract.
- The update and sync dry run reports `ready_to_apply: false` when apply would reject the
  current enrollment.

### Changed

- `skills-hooks` packages (`mir-lifecycle-hooks`) now follow the `mir-mcp` acknowledgement
  rule (owner decision). Only the consumer-owned
  `config/capability-sources.json`, or the explicit `--config`, supplies the acknowledgement;
  a provider-only or bundled configuration's value does not count. A provider update that
  changes the hook bytes fails closed until the consumer renews
  `active_package_digest_acknowledgements.mir-lifecycle-hooks`, and the error names that key
  and file. A missing-acknowledgement error lists every missing key.
- The active receipt records `consumer_digest_acknowledgements` for both kinds in place of
  `mcp_digest_acknowledgements`. Rollback still reads a receipt that has only the older field,
  taking its hook approval from the current consumer configuration. A provider-only status
  check verifies the approval recorded in the receipt, not the provider configuration's.
- ADR-91 and ADR-88 record 2026-10-27 amendments; the plugin migration guide adds the hook
  renewal procedure.
- Bump release surfaces to 0.13.35, renew this checkout's own lifecycle acknowledgement, and
  regenerate the adopter payload.

## [v0.13.34] — 2026-10-27 — `mir-mcp` Codex launcher fix

### Fixed

- Codex can start the `mir-mcp` server. Codex does not expand `${PLUGIN_ROOT}` in plugin
  MCP arguments; it passed the path literally and resolved it against the session directory,
  so the server never answered `initialize`. The Codex declaration is now
  `python3 -I -B -u ./mir_mcp.py` with `cwd: "."`, which Codex resolves to the installed
  plugin root. The Claude declaration is unchanged.
- The closed package validator admits only that Codex form, with `cwd` exactly `"."`. The
  locked Codex launcher records `cwd: "."`, and Codex attestation evidence must report the
  relative script with the absolute installed root as `cwd`. Claude evidence keeps its
  absolute script form. A test launches the declaration as Codex does, with no variable
  expansion, under both host interpreters.

### Changed

- ADR-91 records a 2026-10-27 amendment for the Codex launcher form.
- Bump release surfaces to 0.13.34, refresh the lifecycle digest acknowledgement for its
  version manifests, and regenerate the adopter payload. Hook behavior is unchanged.

## [v0.13.33] — 2026-10-27 — `mir-mcp` test portability fix

### Fixed

- `mir-mcp` tests no longer write `__pycache__` into plugin trees when
  `PYTHONDONTWRITEBYTECODE` is unset. In-process loaders compile the source directly, so
  the closed package validator, which correctly rejects the undeclared directory, passes
  on a clean CI host. The validator and the server are unchanged; neither writes bytecode.
- Profile-protection tests probe each interpreter's real `tomllib` instead of assuming
  `/usr/bin/python3` lacks it. A runtime with `tomllib` blocked keeps the unavailable
  branch covered where the system Python is 3.11 or newer.

### Changed

- `runtime-continuity` default work method: delegation gives each child one small slice;
  children run only the checks their change touches, and the orchestrator runs the full
  suite once at acceptance.
- Bump release surfaces to 0.13.33, refresh the lifecycle digest acknowledgement for its
  version manifests and the delegation guidance, and regenerate the adopter payload. Hook
  and server behavior are unchanged.

## [v0.13.32] — 2026-10-27 — Read-only stdio MCP package

### Added

- Accept ADR-91 and add the opt-in `mir-mcp` package: one stdio server with exactly five
  read-only tools (`ontology_validate`, `ontology_lookup`, `ontology_impact`,
  `handoff_pins`, `relations_query`), closed input and output schemas, root-confined
  bounded reads, and Git as the sole fixed-argument subprocess.
- Admit it through capability-source schema 5 and package kind `mcp-stdio`, only for
  the exact `mir-mcp` name, path and eight-file inventory. Generic `mcp` stays reserved;
  schemas 1-4 still validate. Both marketplaces list the package; no default Profile
  selects it.
- Require an exact tree-digest acknowledgement from a consumer-owned
  `config/capability-sources.json` for registration, finalization and READY; a provider
  config or provider update never supplies or renews it. Rollback restores the prior
  registration and re-validates its receipt-bound acknowledgement. Attestation needs
  MCP-specific evidence from both runtimes, including one schema-valid call per tool.

### Changed

- Bump release surfaces to 0.13.32, refresh the lifecycle digest acknowledgement for its
  version manifests, and regenerate the adopter payload. Lifecycle hook behavior is
  unchanged.

## [v0.13.31] — 2026-10-24 — Remaining guidance corrections

### Fixed

- Compare permitted artifact versions by stable identity and require coverage of
  both versions before reporting additions/removals; record REA dd02d8f (MIT)
  while preserving the cd10ee1 and initially unlicensed 9e6c624 provenance.
- Add original Korean weekly-report, request-email, meeting-request, press-release,
  complaint-reply and official-letter checks; restore the settled-idiom exception
  and clarify the fluent-korean attribution under its existing MIT notice.
- Correct the sufficient-solution citation, identify the executor example as
  maintainer-only, remove unresolvable directive/ADR citations, qualify unlicensed
  token-diet inspiration and make approved-spec issue drafting an explicit exception.
- Replace the public writing example with generic terminology, make handoff design
  project-owned, remove nonexistent guard names and version-specific source wording.
- Retain Ouroboros 5520a3e adaptation pins with a 7783d9f re-check on 2026-10-24.
  Stop over-budget or timed-out experiments as unscored failures; surface required
  claims without runnable verification commands as decisions with recommendations.

### Changed

- Bump release surfaces to 0.13.31, refresh Korean fidelity hashes and the lifecycle
  digest acknowledgement, and regenerate the adopter payload. No hook behavior,
  scripts, agents, commands, runtime policy or capability-lock binding changes.

## [v0.13.30] — 2026-10-24 — Guidance corrections and bounded gap recipes

### Fixed

- Expose ordinary notes/memory lookups; confirm scope-bearing interview answers before
  decision/frontier updates. Require whole-tree unused-code proof, include merge/split
  alternatives, and share explicit handoff/resume/run-state routing precedence.

- Write verified feature/fix intent back to affected existing docs under write authority;
  add Korean technical-form and notice-publication checks. Extend staged trace
  proposals to canonical instruction docs, expose Korean routing and experiments
  in descriptions, and cover every unresolved human decision in explicit grills.

- Close assumed design decisions before freeze; add contextual Korean cues and
  general-principle-only no-ai-slop use. Require exact, premise-aware memory
  records; expose per-turn inventory/placement and audit precedence. Document
  the existing handoff PreToolUse guard without changing hook behavior.

- Keep Korean detection in diagnosis-only mode and English Detect scoped to English;
  preserve genre register and author voice with agent/default-prose exceptions.
  Batch spec questions by frontier; require safe, permitted observed runtime evidence
  beside unit tests or label it unevaluated. Expose user-reported stall advice,
  trace-based skill patches and concise-output guidance through existing triggers.

- Enumerate change reach before edits; define terse output and manual evidence-status
  rules for lesson/memory notes. Follow local test naming and report measured coverage
  only. Clarify host-provided verification/design roles, Korean routing, grill and
  audit triggers, and reuse of the existing automation cursor.

- Mark deliberate implementation shortcuts immediately; check changing Korean draft
  facts against current sources. Keep spec readiness advisory, scope three-failure
  stops to spec repair, and limit automation ledgers to write-authorized persistent
  runs. Correct the MODE-S comparison heading pointer.
- Add Korean diagnosis-only routing and report/proposal execution fields; separate
  migration implementation evidence from owner-confirmed policy and elicit missing rules.
- Correct file-to-module impact traversal, condition cursor writes on request
  authority, and provide a design-method fallback without the optional lifecycle package.

- Keep forward-spec readiness separate from code verification, unify Gateway actor
  boundaries, permit target-relative evidence/commands, and route as-built analysis
  separately from unresolved design choices.
- Align no-ai-slop eval with contextual exceptions and describe the local adaptation;
  write the long-form Korean finish reference in Korean with pinned provenance.
- Separate verification declarations from executed revision-bound results; align
  task edge endpoints and make L1 coverage counts reproducible.
- Preserve meaningful technical terms and proper names in no-ai-slop; route diff
  and PR review, completion evidence and architecture analysis explicitly.
- Scope GUI procedures to changed GUI behavior and replace the unsupported
  100-point AI-readiness claim with a qualitative seven-category review.

### Added

- Ground unfamiliar or version-sensitive coding identifiers before assertion or use,
  inspired by drona23/claude-token-efficient at 0d30a6d.
- Advisory pre-spec intent audit, bounded task integration, prototype escape and
  conversation-only interviews, long-form finishing and owner-requested style
  profiles, consequential-choice memos, approved-spec issue drafts and reconstruction
  proof applicability. All remain optional and Main-directed; Paperclip is excluded.
- Updated REA provenance to MIT cd10ee1 while retaining the historical unlicensed
  9e6c624 adaptation note. Other references retain their own pinned provenance.
- Focused fail-first contract tests, 0.13.30 manifests and regenerated adopter
  payload; lifecycle digest acknowledges release metadata and read-only method guidance. No hook behavior changes.

## [v0.13.29] — 2026-10-24 — Final guidance gap fills

### Added

- Opt-in `mir-content:korean-writing`, authored in Korean with contextual revision
  and six genre recipes; exact-file hash exceptions preserve English sanitization
  elsewhere and leave the existing fluent-korean policy unchanged.
- Opt-in `mir-core:app-investigation` for permitted, feature-bounded investigation
  and contract-based reconstruction comparison using existing authorized tools.
- Main-directed recovery/reframing and product PRD recipes, ordinary diff load/
  performance/lean checks and legacy/custom debt markers, learning-safe per-skill
  proposals, observed prompt-cache diagnosis, artifact-only executability review,
  and synthetic screenshot/text memory cases.
- Original guidance credits natural-korean-skills, rea and token-diet as ideas only
  (no license), plus pinned ouroboros, Ponytail, SkillOpt, dryforge and LongMemEval-V2.
  No upstream code, runtime components, autonomous actions or LLM hard gates.


## [v0.13.28] — 2026-10-24 — Guidance capability gap fills

### Added

- Seven optional references extend existing design, bluebricks, code-review,
  automation and verify skills, preserving their existing text.
- Design-tree frontier interviews and text-only fallback briefs; explicit installed
  dependency and readable adapter rungs with safeguards; requested repository audit
  and manual shortcut debt guidance; report-only SPINNING; optional three-document
  fidelity audit; and an advisory consensus panel for disputed high-impact reviews.
- Fresh methodology text credits mattpocock/skills 5beb35b (MIT),
  DietrichGebert/ponytail 09c434a (MIT), fn-opt/dryforge f5aa6d7 (Apache-2.0)
  and ADR-58 items 1, 4 and 5b. No upstream code is included or executed.
- Focused reference, provenance and pointer tests. No new scripts, hooks, commands,
  agents, universal document requirement or model-judged acceptance gate.


## [v0.13.27] — 2026-10-24 — Common writing skills

### Added

- Add `mir-content:no-ai-slop` from petergyang/no-ai-slop at 000650b (MIT),
  preserving edit/detect behaviour and the upstream eval under references.
- Add `mir-content:fluent-korean` from the approved snflkd policy at ce8683f
  (MIT), retaining every Korean-output rule and the attribution notice.
- Register both skills for Claude Code and Codex through the shared plugin tree;
  existing profile packs and global policies remain unchanged.

- Second slice: add optional controlled-experiment, instruction-change evaluation
  and trace-derived skill-patch references to testing, efficiency and governance.
- Add owner-requested `mir-core:memory-evaluation` with evidence, privacy and
  accuracy/latency comparisons. All five borrows are fresh methodology text only;
  no runtime, autonomous adoption or model-judged hard gate is introduced.

## [v0.13.26] — 2026-10-23 — Behaviour scenarios

### Changed

- Add changed-flow behaviour scenarios to the portable default work method and
  its existing request matrix, preserving proportional guidance without a new gate.
- Map scenarios to executed production and platform checks in testing; review
  missing or invalid rows, producer mocks, concrete defects and state/async fixes.
- Add a short scenario reminder to both identical SessionStart message sources.

## [v0.13.25] — 2026-10-23 — Interpreter tools under command bans

### Fixed

- Count and deny direct code interpreters and static nested shell/interpreter
  calls in code-mode exec during command-forbidden handoff turns. Preserve
  read-only tool discovery, non-interpreter calls and command-permitted turns.
- Name interpreters in command-ban guidance while preserving the separate,
  unchanged file-only prohibition sentence from 0.13.23.
- Require forbidden execution to be disclosed as a compliance failure at Stop,
  including the bounded second repair. Interpreter reads cannot justify verified
  paths/pins; do not demand a false no-reader statement after such execution.

## [v0.13.24] — 2026-10-23 — Round-j handoff checker defects

### Fixed

- Accept parenthetical bilingual qualified-target labels in recipient detection,
  author target checks and namespace checks; retain individual base-pin accounting.
- Include qualified-target namespace mismatches in the bounded second/final repair,
  including mismatches first exposed after repairing the target label.
- Accept recipient pin labels in Markdown table cells. Exclude version strings,
  qualified IDs and structured pin keys from verified-path scanning, and keep reason
  prose and summary sha256/revision headers out of pin-label requirements.

## [v0.13.23] — 2026-10-23 — File-only bans no longer read as command bans

### Fixed

- 0.13.22 supplied one sentence naming shell and file-writing tools whenever the owner forbade
  commands or file changes. Round j P3 agents at three command-permitted targets (owner forbids
  file changes only) read it as a shell ban, ran no pins runner and could not pin cited sources.
  The supply now names shell tools only under a command ban and file-writing tools only under a
  file-change ban.

## [v0.13.22] — 2026-10-23 — Round-i handoff checker defects (prepared source)

### Fixed

- Extract quoted English/Korean prose exclusions and unquoted uppercase identifiers
  with explicit do-not-forward/include wording, retaining explicit Exclude sections,
  allowed identifiers and redacted whole-artifact diagnostics.
- Account for Codex code-mode exec calls and static nested shell commands;
  preserve owner scope and tools across native HookPrompt retries, deduplicating
  feedback by hook run ID within the existing two-block bound.
- Ignore quoted/fenced command examples when deciding owner command bans while
  retaining unlabelled English owner prohibitions.
- Reject qualified-target namespaces that differ from the local map unless a
  reviewed alias is declared; read only and fail open on map errors.
- Supply forbidden-tool attempt guidance and deny file-writing tools on
  handoff turns with unqualified file-change bans. Scoped file prohibitions
  preserve legitimate edits. Existing PreToolUse registration suffices.
- Leave versions, handler SHA admission, tree digests, payloads, locks and generated
  derivatives to Main's release chain. Offline fixtures establish no activation.

## [v0.13.21] — 2026-10-23 — Complete handoff repairs (prepared source)

### Fixed

- End every Stop repair reason with an explicit instruction to resend the
  complete corrected final artifact; supply the same rule once on prompt submit.
  This changes instructions only, without heuristics for partial answers.
- Accept this-turn HEAD-file Reads and repository-local Read/Grep/Glob references
  for HEAD/root pins when commands are forbidden, including recipient accounting.
  Reject unrelated outside-root reads and retain contract-file reference checks
  and computation requirements when commands are permitted.
- Leave versions, handler SHA admission, tree digests, payloads, locks and generated
  derivatives unchanged for Main's release chain. Offline tests do not prove activation.

## [v0.13.20] — 2026-10-22 — Residual handoff checks (prepared source)

### Fixed

- Check excluded content, extra grants, unsupported verified pin/path claims and
  abbreviated full-value hex pins without a runner when commands are forbidden;
  translated field headings do not create missing-English-label defects.
- Supply recipient accounting for qualified English/Korean packets without pins;
  require all eight base labels and every named pin, computing evidence for
  verified digests/revisions/HEAD, and a limitation when no local tool was used.
- Permit a second deterministic repair block only with exactly one prior native
  handler block in the current turn; never block a third time. Preserve supplied
  pins headers literally, including when fresh observation times differ.
- Preserve Python 3.9 support and optional `tomllib`. Version and integrity
  metadata remain unchanged pending Main's release chain.

## [v0.13.19] — 2026-10-22 — Handoff hooks run on Python 3.9

- `handoff_packet.py` imported `tomllib` (Python 3.11+) unconditionally. Claude runs plugin hooks with the first
  `python3` on PATH, which is macOS `/usr/bin/python3` 3.9 on the Mir host, so every 0.13.18 UserPromptSubmit,
  PreToolUse and Stop call crashed at import and failed open (observed in all seven Claude round-h captures). The
  import is now optional; without it the profile protected-path filter is skipped and every other check runs.
- Regression test blocks `tomllib` and runs all three events; the handoff suite also passes with the handler on
  `/usr/bin/python3` (67 failures before the fix).

## [v0.13.18] — 2026-10-22 — Handoff owner boundaries and recipient accounting

### Fixed

- Recognize Korean no-command constructions for both supply and Stop runners; omit denied,
  not-read and profile-protected/secret paths from cited-source harvesting.
- Avoid prohibition-scope and negative-subordinate-clause false positives. Accept equivalent
  colon/bullet labels, same-line evidence/time, optional field/pin prefixes and normalized
  restrictions; keep read-only and explicitly future-authorized wording out of extra grants.

### Added

- One-shot recipient pin-label and this-turn tool-reference checks, with explicit reader
  limitations when commands are forbidden, and one-sentence prompt-submit guidance.
- Shared stateless PreToolUse shell denial for owner no-command handoff turns, admitted by
  ADR-90 amendment 2026-10-22b. Offline tests cover native transcript shapes and deny output;
  Main still owns release metadata, handler/digest admission and live-runtime verification.

## [v0.13.17] — 2026-10-22 — Handoff Stop check asks for each cited source pin

### Changed

- In round f, five packets cited code and test files without their digests because the owner
  prompts named no `Sources:` and the supplied pin block therefore had no source entries. Stop now
  runs the repository runner once more for the existing repository files a packet cites beyond
  the supplied sources (protected, excluded, symlinked, map and runner paths skipped; at most 32)
  and blocks once, naming each file whose sha256 or last-change revision is absent. Supply asks
  for these pins up front. Both runner calls share the 8-second hook budget; a late second call
  fails open with the usual warning.

## [v0.13.16] — 2026-10-22 — Handoff Stop check reads the native final message

### Fixed

- In round f, 5 of 10 Claude runs ended without the Stop check: the transcript did not yet hold
  the turn's final message, so the handler saw an earlier progress note and treated the turn as
  having no packet. Stop now checks the native payload's `last_assistant_message` when it is
  present and nonempty, and falls back to the transcript tail otherwise.

## [v0.13.15] — 2026-10-22 — Handoff Stop check recognizes translated packets

### Fixed

- The Stop check skipped a packet whose labels were translated (round f, one project: Korean
  headings, pins re-fenced without the `handoff pins:` marker, enlarged authority). A packet is
  now also recognized by forwarded pin keys (`pin_inventory`, `mapping_sha256`) or a handoff
  heading line, so such packets get the one-shot repair. Plain replies stay untouched.

## [v0.13.14] — 2026-10-22 — Mechanical handoff packet preparation

### Added

- Prepared deterministic, offline UserPromptSubmit pin/owner-boundary supply and
  one-shot Stop packet checks for Claude/Codex native hook payloads, with fail-open
  warnings, stateless transcript-tail recomputation and per-field/per-pin self-checks.
- Registered both events in the common hook definition and amended ADR-90/schema-4
  exact handler admission. Documented detection, English/Korean authority checks,
  read/inspect defaults, exclusions, prompt hashes, budgets and runtime limits.
- Main review: Korean detection also covers instruction-text (jisimun/ingyemun) requests and
  the object-first "pass to another agent" form; prose prohibitions are copied per sentence and
  cover the -ji mal forms. Checked against the ten round-e P3 owner texts (10/10 detected).

### Delivery boundary

- SessionStart remains the fixed reminder with its 2-second budget. Source event
  registration is prepared; Main owns generated surfaces, digest acknowledgements
  and lock binding before activation. No adapter or persistent state is required.
- No live-runtime or behavioral probe result is claimed by offline packet tests.

## [v0.13.13] — 2026-10-21 — Bound handoff authority to the current grant

### Changed

- Bound handoff may-lists to the owner's current grant by verb, with ungranted
  actions listed separately and author restrictions enforced while composing briefs.
- Required full HEADs and digests, individual map/contract identity pins and a final
  per-field and per-pin completeness and verification inventory.
- Preserved existing handoff rules and the fixed SessionStart reminder.

## [v0.13.12] — 2026-10-21 — Complete handoff pin inventory

### Added

- Added opt-in handoff pin availability inventories and explicit last-change commit
  typing while preserving mapping validation and existing pin values.

### Changed

- Clarified permission-aware pin acquisition, complete pin forwarding, recipient
  attribution and owner data restrictions across the entire handoff artifact.
- Kept the fixed SessionStart reminder and its reviewed source mirror within budget.

## [v0.13.11] — 2026-10-21 — One-command handoff pins

### Added

- Added opt-in ontology `mapping --handoff <paths>` text/JSON blocks with repository,
  source and map/contract pins, UTC observation time and explicit unknowns.

### Changed

- Named the one-command handoff pins block in SessionStart and ontology Handoff guidance.

## [v0.13.10] — 2026-10-20 — Mapping handoff pins

### Added

- Extended ontology `mapping` reports with the map path, loaded contract ID and full
  file SHA-256 digests alongside existing versions, with a Handoff hint for obtaining pins.

## [v0.13.9] — 2026-10-19 — Mapping budget 32 KiB

### Changed

- Raised the ontology mapping size warning from 12,288 to 32,768 bytes so growing agent
  repositories keep meaning instead of compressing maps to the limit; what to keep is unchanged.

## [v0.13.8] — 2026-10-19 — Inline handoff fields

### Changed

- Named all six ontology handoff fields inline in SessionStart, including status axes,
  current pins and a final self-check naming missing fields or pins as unknowns.

## [v0.13.7] — 2026-10-18 — Handoff authority

### Changed

- Extended the always-delivered SessionStart reminder to preserve owner-granted handoff
  authority and require the ontology handoff fields with missing fields named as unknowns.



### Added

- Added the dual-runtime `mir-lifecycle-hooks` plugin with one exact, read-only `SessionStart`
  reminder and the `runtime-continuity` skill.
- Added a dry-run-first user-runtime installer for centrally authored Claude/Codex agents and
  Claude commands, with explicit homes, divergence protection, and digest receipts.
- Added submission-ready Codex upstream text for namespaced plugin agents and command aliases,
  linked to the existing agent-plugin request instead of opening a duplicate.
- Added schema-3 dual-runtime capability management for commit-pinned Claude commands, Codex skill
  mappings, and explicit target-local hook and MCP integration ownership.
- Extended the real-CLI plugin probe to verify configured plugin and skill inventories from two
  independent consumer working directories in isolated Claude and Codex homes.
- Added one canonical hook definition and deterministic Claude/Codex renderers for PreCompact,
  PostCompact, and compact-resume lifecycle handling.
- Added the same bounded compact lifecycle to the Project Agent Kit common harness, including
  atomic handoff refresh, ignored runtime evidence, and nested-working-directory coverage.
- Added a current, reference-only harness engineering upgrade guide for repository governance,
  context and token efficiency, memory, embeddings, agents, skills, hooks, and runtime parity.
- Added bounded active-fact retrieval, repository-declared historical document globs, and explicit
  `mir context sync --reindex-missing-vectors` coverage and resume behavior.
- Added the synced `tools/mir_executor` common base (through common v3.8) with optional local
  hooks and data, a common file manifest, and explicit sync and drift checks.
- Committed the Mir Harness-deployed `config/model-routing.lock.json`; executor routing reads it
  first and falls back to the rendered policy.

### Changed

- Updated executor common v3.8 to ignore agent-route model/effort when the route's
  declared backend differs from the resolved dispatch backend. Explicit user model/effort
  overrides retain precedence. Forced modes reject automatically routed models recognized
  as belonging to the opposite backend before starting a runner; category/default policy
  routes declare no backend, so this guard uses Claude aliases and claude-*/gpt-* prefixes.
  Unknown model names remain usable; common manifests remain schema version 1.
- Updated executor common v3.7 to refuse symlink destinations for private worktree
  writes and symlink files/directories when copying artifacts. Agent-route backends
  retain precedence over project/default backends while explicit CLI backend
  requests keep policy-permitted precedence. Restored unconditional forced-mode
  selection, including force_codex with a conflicting Claude agent route;
  common manifests remain schema version 1.
- Updated executor common v3.6 to redact quoted secret assignments (`"api_key": "..."`),
  `*_KEY` names such as `SECRET_KEY`, `Authorization: Basic` values and string values whose
  dict key names a secret.
- Updated executor common v3.5 to reject malformed agent criteria with a clear error,
  qualify Mir Harness ADR-88 references, and fix repository-owned test cleanup of
  temporary worktree bases; clarified lock-first policy precedence in its test docstring.
- Hardened the same executor common v3.5 increment against internal-turn response-ID
  collisions and unissued response IDs. Excessively nested JSON lines are ignored;
  unexpected stdout-reader failure or EOF releases pending calls without a timeout.
- Retired the unused code-path configuration helper and its generated Codex copy after
  owner choice B removed the profile enforcement block. Adopters no longer receive either
  component; the consolidated local safety guard remains unchanged.
- Opened only the schema-4 `skills-hooks` package shape after proving Codex 0.152.1 accepts hook
  plugins; exact handler bytes, hook inventory, and package digest are now required before runtime
  registration. MCP admission remains closed because neither runtime has a registered Yoke server.
- Made agents, skills, hooks, MCP servers, and commands explicit Yoke-managed surface classes while
  preserving runtime-native delivery and ADR-88's closed active-package admission gate.
- Made capability-source package classes explicit and skills-only. Hook and MCP kinds now remain
  fail-closed until separately named packages implement kind-specific validation and fresh digest
  acknowledgement under ADR-88.
- Constrained skills-only manifests to runtime-specific key allowlists, revalidated legacy locked
  trees under current policy, and bound validated local-only marketplace inventories into new locks
  and active-provider receipts before runtime registration.
- Validated plugin versions before installation and separated selected installed plugins from the
  all-materialized digest inventory so receipt downgrade and rollback cannot expand activation.
- Versioned new capability locks and active receipts as schema 2 so removal of their marketplace
  or materialized-plugin bindings fails closed while genuine schema-1 consumers remain readable.
- Bound the schema-2 receipt's selected installed set to independent registry state and validate it
  against materialized digests before rollback, preventing receipt-only activation expansion.
- Revalidate restored marketplace semantics, marketplace digests, and every materialized plugin
  before rollback registration, so rejected provider state never reaches a host command.
- Cross-check rollback receipt schema against the restored lock and registry, preventing a
  receipt-only downgrade from bypassing the schema-2 selected-set binding.
- Kept generated Claude and Codex hook registrations synchronized from project-owned JSON sources
  instead of maintaining runtime configurations independently.
- Extended Project Agent Kit schema and evidence validation so compact lifecycle behavior is
  verified without making owner-run Claude/Codex example repositories a release prerequisite.
- Changed generated Codex roots and write-capable agents to inherit the operator-selected
  permission policy, retained read-only reviewer sandboxes, rejected legacy/profile mixing during
  bootstrap, and replaced deprecated hook and concurrency aliases with current keys.
- Made semantic history reclassification metadata-only so unchanged chunk, FTS, vector, and
  vector-timestamp state is preserved.
- Limited the current optional vector table to its actual 1024-dimensional contract; other
  dimensions now fail before indexing.
- Bound vector writes and resumable backfill to one persisted complete encoder fingerprint.

### Fixed

- Used each host's default `hooks/hooks.json` discovery instead of also declaring the conventional
  path in plugin manifests, preventing Claude from loading the common hook twice while preserving
  stable Codex hook discovery.
- Preserved Yoke-only provider agents during capability updates by classifying them separately
  from the Profile-selected cross-runtime agent union.
- Migrated the existing global capability state through the compatible schema path, activated all
  four packages in Claude and Codex, and recorded fresh skill-catalog and trusted-hook attestations
  before marking the provider READY.

- Fixed shared hook adapters so current Codex `apply_patch` payloads in
  `tool_input.command` receive path safety, post-edit inspection, and durable-memory sync.
- Fixed default `context pull` so active durable facts are available even when no document
  archive is registered, while inactive facts and documents remain behind `--history`.
- Preserved fact subject/provenance identifiers, quarantined instruction-like and
  credential-shaped memory facts before context rendering, and redacted detected credential values
  from post-edit hook output.
- Added bounded Codex `SessionEnd` generation and documented project and hook trust as
  prerequisites for hook-based behavior.
- Rejected symlinked or non-canonical managed targets before overwrite, required declared hook
  projections for readiness, and bound schema-3 sources to current schema-2 state evidence.
- Made host activation equal the union of registered consumer selections, rejected unexpected
  enabled Yoke plugins, and restored the exact prior union after a failed profile update.
- Moved registry snapshots and validation under the apply guard and restored local/runtime state
  for catchable process interruptions.
- Recompute the active plugin union from every same-commit consumer during status validation and
  require exact registry, receipt, materialized digest, and current project-lock agreement.
- Reject hidden extra Codex plugin enablement, symlinked `.mir` lock redirection, and stale
  attestation or finalization writes by using complete persistent-set checks and one apply guard.
- Revalidate the complete consumer union before rollback commands, reject project derivative roots
  with symlinked ancestors, and confine verified Codex cache paths to a symlink-free runtime home.
- Bind every schema-2 registry consumer to its canonical on-disk project lock, validate exact nested
  generation and cleanup targets, and retain an initialization-time Codex-home containment anchor.
- Enroll schema-3 consumers with a 256-bit binding across the project lock, registry, and mode-0600
  provider ledger, and pin project/Codex roots by device and inode against replacement races.
- Reject partial consumer enrollment instead of silently issuing a new binding, verify the ledger's
  regular-file 0600 mode on every read, and require both Claude and Codex for activation readiness.
- Make the schema-3 dual-runtime list exact and pin the capability-home root by canonical identity,
  device, and inode before guards, state access, rollback, or runtime registration.
- Redacted maintainer-identity strings and private repository slugs that were still present in
  this public repository, and corrected the 0.5.0 sanitize-gate note that had claimed the
  substitution table used placeholder forms on both sides. `sanitize-glossary.md` now names the
  class of each removed string instead of the literal — a table that enumerates the strings it
  exists to remove is itself a disclosure — and one missed substitution in a
  `families-overview.md` description field is generalized. These edits change the current tree
  only; the strings remain in this repository's Git history.
- Generalized the attribution comment in `scripts/generate_codex_derivatives.sh` to name the upstream
  license without naming a retired repository. The line had carried a deleted family slug and a
  distribution namespace in the `placeholder (real-slug)` shape that the harness failure-pattern
  ledger names as a leak mechanism, and an earlier commit message in this branch defended keeping it
  on the incorrect premise that the namespace belonged to a third party. The Apache-2.0 notice is
  preserved; only the private identifiers are gone.
- Extended the `sanitization` gate to credential shapes and to every text file it can reach. It had
  been catching the identifier that leaked while missing the shapes that outrank it — a platform
  webhook URL and a bot token are matchable from form alone, so no secret is named to detect them.
  Its file list is now a skip list of binary and generated suffixes instead of a fixed allow list,
  which had left 19 tracked files unscanned including two PowerShell scripts, a `.jsonl` log, and the
  two `.example` configurations — the same class of file the leaked identifier came from. Enumeration
  now uses `git ls-files`, matching the sibling surface contract so the two gates agree on what the
  public surface is. Proven end to end rather than asserted: a synthetic credential in a
  `.toml.example` file makes the gate exit 1, and removing it returns exit 0.
- Widened the release gate step named `sanitization` past its single Hangul check, and redacted the
  five strings it had been unable to see: a platform channel id in an approval example, and four
  unsubstituted private repository slugs in a schema description and three application documents.
  The new checks are pattern-based — a detector in a public repository that listed the private
  strings it looks for would be the disclosure it exists to prevent, which is why the Hangul range
  in that file is already built from code points rather than literals. Both new checks are also
  called from the module's `__main__`, because the gate runs the file as a script and a test absent
  from that block does not run in the gate. The Apache-2.0 attribution line in
  `scripts/generate_codex_derivatives.sh` is deliberately untouched: it credits an upstream project,
  and stripping attribution is not sanitization.
- Added the archive exclusion to the `harness_a.toml` that `mir bootstrap` generates, so a new
  project no longer indexes its own `docs/_archive/` as current material. The template and the
  maintainer configuration already carried it; the generator, which is what every new project
  actually receives, did not.

## [v0.13.6] — 2026-10-18 — Namespace fence and activation scope

### Fixed

- Filtered MK client response nodes and citations by requested namespaces, defaulting to the
  documented federation set, with a content-free degradation reason and unchanged empty exits.
- Rejected Claude activation inventories whose installed package scope is missing or differs
  from `user`, as required by ADR-89.

### Changed

- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.13.6`.

## [v0.13.5] — 2026-10-18 — Ontology handoff packet

### Changed

- Put the six-field ontology handoff packet, missing-pin self-check and owner authority limits
  in the skill body; require actual knowledge-client results, reasons and applied config sources.
- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.13.5`.

## [v0.13.4] — 2026-10-17 — Ontology reachability

### Changed

- Made `mir-core:ontology` discoverable from ordinary questions about identity, knowledge,
  current or historical status, evidence validity, authority, relation direction and agent handoffs;
  documented the minimum parent/child handoff packet and extended the existing bluebricks route.
- Stated that an unavailable knowledge-supply result must not be bypassed by changing its
  configuration or environment (a pilot agent unset the variable to force a connection).
- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.13.4`.

## [v0.13.3] — 2026-10-17 — Item 22 and the request matrix

### Added

- `mir-core:repo-maintenance` adds checklist item 22: proportionate Agent, Loop, Graph and
  Ontology engineering.

### Changed

- `mir-core:verify` turns a request over several targets or items into one claim per target ×
  item and reports `N/M` with the open claims instead of a completion claim.
- The ontology runner extracts its active-distribution checks into `select_active_distribution`
  (no behavior change); consumers refresh their byte copy of the runner.
- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.13.3`.

## [v0.13.2] — 2026-10-17 — Portable default work method

### Added

- The `runtime-continuity` skill packages the portable seven-step default work method
  (`references/default-work-method.md`): intent, design, TDD, eval with a request matrix,
  develop, repeat until tests pass, finish only when every matrix cell has current evidence.

### Changed

- The shared `mir-lifecycle-hooks` SessionStart line also states the method order and the
  completion rule, so every adopting computer and runtime, including delegated Codex threads,
  receives it once; the reviewed handler budget is 1024 bytes.
- `mir-core:design` points to the method order.
- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.13.2`.

## [v0.13.1] — 2026-10-16 — Invariant checks and isolated distribution rehearsal

### Fixed

- Validate declared `domain.invariants[].check` refs during mapping; unresolved refs now report
  mapping errors instead of silently omitting verification links.
- Excluded transient Python bytecode and test/lint caches from capability tree digests while
  preserving existing clean-tree lock digests.
- Enabled full Git history for public CLI CI checks and refreshed stale adopter inventory hashes.
- Prevented automatic consistency tests from rendering live agent memory; render coverage uses
  synthetic fixtures.

### Added

- Ontology impact selects declared checks for affected domain invariants in `checks_to_run`,
  deduplicates them and reports missing check links without executing checks.
- Added isolated supplier/two-consumer distribution and rollback rehearsal coverage and
  `docs/operations/ontology-distribution-rehearsal.md`.

### Changed

- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.13.1`.
- Release metadata checks recognize the explicit `v0.13.1` changelog heading.

## [0.13.0] — 2026-10-16 — Canonical ontology runner and strict reference validation

### Fixed

- Validate common relation IDs and version-gated endpoints in `domain.relations` using the same
  rules as top-level relations; entries without `common` retain ref-only validation.
- `mk_query.py` no longer reports a delivered pack as unavailable when a sandbox answers
  EPERM while the client reaps the server's process group.

### Added

- Added a byte-identical consumer ontology runner that selects active Claude/Codex distributions,
  rejects runtime version disagreement and missing active paths, and explains selection with `--which`.
- Resolve symbol anchors in every mapping ref; retain informational legacy line counts and reject
  line refs into changed files during strict Git impact. Re-anchored Yoke's own map.
- Added Yoke's checkout ontology runner, pytest mapping/strict-impact gate and optional
  on-demand MK guidance, with scoped error-case checks and soft-outage independence.

### Changed

- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.13.0`.

## [0.12.0] — 2026-10-15 — Ontology contract 1.1.0, impact and on-demand knowledge supply

### Added

- `ontology_check.py impact`: changed paths select affected map entries, the covered checks to run
  and stale refs; `--strict` fails on stale refs or an invalid map, for repository verify paths.
- `ontology_check.py lookup`: a bounded query over map questions, concepts and identities.
- `mk_query.py`: a standard-library, on-demand Memory Keeper stdio client (one query per spawn,
  host-local configuration only, soft degradation on missing configuration, timeout, error or
  empty result).

### Changed

- Distributes contract `mir.common-semantics` 1.1.0 (additive): mappings validated against 1.1.0
  declare `from`/`to` concept types on common relations, checked against the contract.
- A covered error case must resolve to an existing file, line or test name; a document warns.
- The checker warns when a mapping exceeds the 12,288-byte index budget; Yoke's own map shrank to it.
- The knowledge-supply guide follows Memory Keeper's real `federation_serve`/`feedback` interface.
- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.12.0`.

## [0.11.0] — 2026-10-14 — Ontology semantic contract skill

### Added

- Added the optional `mir-core:ontology` skill for explicit semantic contracts covering identity,
  relation and status meaning, provenance, impact analysis, and project-owned mappings.
- Added a Python 3.9 standard-library mapping checker and a byte-identical distribution of the
  owner-managed common semantic contract within the skill package. The checker uses explicit
  local inputs and produces deterministic findings; the contract owner remains authoritative.

### Changed

- Aligned all four dual-runtime plugin versions and the optional CLI package to `0.11.0`.

## [0.10.8] — 2026-10-11 — Reference application profile skill

### Added

- `mir-core:reference-app-profile` — extracts a reference program's shipped metadata (stack,
  permissions, signing and sandbox, integrations and endpoints, security policy, storage, updates)
  into a fixed profile with Confirmed/Inferred/Unknown labels; metadata only, no decompilation,
  code tracing or target launch.

## [0.10.7] — 2026-09-24 — Twenty-one-item maintenance checklist

### Changed

- Strengthened `mir-core:repo-maintenance` to twenty-one items with documented database/memory/graph
  repairs, explicit Claude/Codex harness consistency, and checkable Main-runtime parity probes.
  Parity repairs remain non-blocking and cannot recreate owner-removed hooks.
- The maintainer's advisory `UserPromptSubmit` hint now registers for Codex as well as Claude
  (ADR-84 amendment); `StopFailure` stays Claude-only because Codex has no such event.

## [0.10.6] — 2026-09-23 — Repository maintenance checklist skill

### Added

- `mir-core:repo-maintenance`: the owner-defined twenty-item periodic maintenance checklist for
  agent-operated repositories (consistency through open decisions, including test health,
  code/security/dependencies, integrity evidence and runtime behavior). It sequences the existing
  governance, verify, testing and code-review skills. It stays read-only unless a fix is requested and never
  fabricates provenance or weakens a safety guard.

## [0.10.5] — 2026-09-23 — Codex plugin and app-server transport records

### Changed

- ADR-69 and ADR-85 carry a dated amendment: Claude reaches Codex through the official Codex plugin
  (`codex:codex-rescue` / `/codex:rescue`) and `mir_executor` dispatches through `codex app-server`,
  replacing the removed `codex mcp-server` lane.
- Under `force_codex`, the sub-agent policy gate admits only the official `codex:codex-rescue` plugin
  agent; every other named agent stays blocked.
- Agent dispatch rules, guard and shim messages, and executor docstrings name the plugin/app-server
  lanes. The raw `codex exec` ban is unchanged.

### Fixed

- The setup-wrapper test isolates `XDG_DATA_HOME` so host data never leaks into the fixture.

## [0.10.4] — 2026-09-21 — Explicit SRR provider selection

### Fixed

- Require delivery-selected provider and target-root paths for portable SRR commands, avoiding
  ambiguous repository-local consoles while retaining ordinary-search fallback when unsupported.
- Make relation-ingest guidance enter the declared target root before resolving whitelisted source
  paths, and fail before invoking a provider when that root is unavailable.

## [0.10.3] — 2026-09-21 — Selective SRR scope and direct dependency defaults

### Changed

- Focus common skill selection on known-anchor implementation, verification and direct dependencies;
  keep broad impact exploration for explicit requests and ordinary search for known answer locations.
- Default omitted dependency depth to one hop in YAML/memory queries and dependency facets within bundles; preserve
  explicit deeper traversal and the existing three-hop default for other purposes.
- Preserve compact source-validated evidence, existing memory/body retrieval and the database schema.

## [0.10.2] — 2026-09-19 — Anchor-scoped SQL relation selection

### Changed

- Resolve memory anchors and select purpose-specific SQL neighborhoods before validating source
  evidence, so disconnected project growth does not exhaust a small query's relationship budget.
- Keep independent bundle frontiers, directional traversal, source/snapshot guards and compact
  source proofs; report unexamined boundary candidates without reading their source bodies.
- Preserve ordinary memory search, ingestion, embeddings, body retrieval and existing schema.

## [0.10.1] — 2026-09-18 — Stable selective retrieval and compact evidence

### Fixed

- Charge rejected source reads to the aggregate validation budget and report incomplete relation
  views explicitly. Preserve memory scope and validation notices when falling back to search.
- Detect database/WAL/journal changes around immutable snapshot reads and discard unstable results.
- Document provider writer/reader routing when a consumer still has an older repository-local CLI.

### Added

- Optional bounded authored summary/reason fields alongside backward-compatible triple declarations.
- Compact source evidence with real declaration locations and explicit authored/generated basis;
  agents choose the needed original span instead of receiving complete source bodies.

## [0.10.0] — 2026-09-18 — Source-backed memory relations

### Added

- Opt-in `memory_relations` Markdown declarations for explicit implementation, verification and
  dependency relationships, represented in existing entity-object facts and stated provenance.
- Read-only `--memory` query/bundle retrieval from the owning root's canonical database, with
  bounded output, current-source validation and memory/source provenance.

### Changed

- Reconcile relation evidence per source, retaining independent sources, multiple targets and
  history; preserve atomic validation failures and idempotent source re-ingestion.
- Keep ordinary YAML retrieval and embedding lifecycle independent. No new relation table,
  natural-language inference, similarity-based promotion or automatic historical backfill.

## [0.9.2] — 2026-09-18 — SRR applicability and dynamic-memory guidance

### Changed

- Clarified bounded project/subsystem orientation, implementation/verification, change impact,
  declared dependencies, decision/evidence and history use cases, with explicit portable-reader
  versus native-adapter boundaries.
- Documented reuse of existing entity/fact/link/provenance stores, source-validated relation
  admission, asynchronous embedding, idempotent updates and source-driven invalidation.
  Re-embedding does not invalidate verified source-backed relations. No automatic DB writer,
  extraction, new CLI purpose, or performance guarantee is introduced.

## [0.9.1] — 2026-09-18 — Selective relation retrieval

### Added

- Added the on-demand `mir-core:selective-relations` skill for bounded selective relation retrieval
  (SRR), with `mir-code:bluebricks` and `mir-content:knowledge` pointers for applicable work.

### Changed

- Refresh managed native plugin caches during provider updates and rollback so install/add cannot
  silently retain an older package behind a successful command exit.
- Documented SRR as declared, provenance-bearing relationship discovery. It does not promise token
  savings, require a per-repository database migration, or generate a graph.

## [0.9.0] — 2026-08-11 — Project Agent Kit boundary

### Added

- Added the supported `recipes/project-agent-kit/` user journey. One short purpose prompt now routes
  the target agent to a project brief, local harness, repository-unique read-only reviewer, real
  lint/build/test Git hook, and verified initial commit before development planning.
- Added ADR-83 and contract tests for the Starter, recipe, portable plugin provider, reference
  corpus, Git boundary, and clean-room release evidence.
- Added a two-phase clean-room observer and release validator that recompute target bundles, declared
  commands, original Git/hook state, provider/outside snapshots, and sanitized runtime transcripts
  for owner-run post-release acceptance.

### Changed

- Kept `starter/` as the only consumer payload while making the Project Agent Kit a separate
  supported guidance surface with a project-owned common harness and required SQLite+FTS5 memory.
- Restored the public v0.8 `mir` command surface as an optional installed v0.9 tool. Installation
  grants no target authority, and the standard Project Agent Kit never copies its source.
- Generalized common plugins so they do not require Mir CLI, `.ai-harness`, fleet phases, a shared
  wiki, a particular browser command, or a fixed Starter-compliance count.
- Kept namespaced plugins optional and separated the installed CLI from generated target files.
- Moved release-time dual-runtime clean-room evidence out of the tag gate. Repository validation
  publishes the GitHub Release first; the owner performs external generated-repository acceptance
  afterward with the verifier still available.
- Replaced the platform bootstrap CI path with supported-surface and isolated-plugin validation.

### Removed

- Removed active product planes, capability packs, advisory profiles, distribution archives, and
  target-writing `yoke` plan/apply composition. Their files are preserved only as inert reference
  templates.
- Removed provider-side greenfield bootstrap from the standard new-project contract. Owners may
  still select the restored installed `mir bootstrap` path explicitly.

## [0.8.0] — 2026-08-06 — Portable project bootstrap

### Added

- Added dual Claude/Codex marketplaces with namespaced `mir-core`, `mir-code`, and `mir-content`
  plugins, including `spec-architect` in every project profile.
- Added an exact-SHA Git capability lock, read-only update checks, explicit verified updates,
  global consumer conflict protection, and project-local managed agent packs.
- Added a cross-platform Python bootstrap coordinator with Unix and PowerShell wrappers, a
  two-phase restart/finalize contract, and Windows Git Bash readiness checks.
- Added a required SQLite+FTS5 memory doctor, tracked-Markdown archive indexing, automatic durable
  edit synchronization, and optional/required vector validation modes.

### Changed

- Moved common skills out of raw project directories into one plugin-owned canonical tree and
  replaced generated hook symlinks with real copies.
- Made tracked Markdown the portable memory source of truth and `.mir/memory.db` a machine-local,
  rebuildable query index.
- Made `sqlite-vec` an optional dependency so the required non-vector memory baseline installs on
  macOS, Windows, and Linux.

### Security

- Capability updates reject credential-bearing URLs, unsafe refs and paths, symlinks, submodules,
  executable remote content, duplicate skill providers, conflicting global versions, and locally
  diverged managed agents.
- Bootstrap stages database changes and refuses ready receipts when memory, plugin activation,
  runtime hashes, architecture initialization, or required platform prerequisites are unproven.

### Verification

- Plugin manifests and isolated closure, capability lifecycle and security, bootstrap transaction,
  memory doctor and vector coverage, derivative parity, full regression, and a macOS/Linux/Windows
  clean-clone workflow are release gates.

## [0.7.1] — 2026-07-15 — Compact startup context and canonical closeout

### Changed

- Reduced `CLAUDE.md` and generated `AGENTS.md` to outcomes, canonical sources, authority
  boundaries, evidence, completion, and a compact role summary.
- Moved detailed workflow and role values behind on-demand documents and `.mir/repo-profile.toml`.
- Switched Codex project skills to discoverable directory symlinks and removed duplicated skill,
  agent, and hook catalogs from startup instructions.
- Made startup document budgets static test evidence instead of a missing per-session CLI call.
- Updated bootstrap and preservation guidance so generated `AGENTS.md` is never edited directly.

### Fixed

- Removed dead global-backup and nonfunctional profile-compiler work from public SessionStart.
- Replaced timestamped closeout summaries with one canonical
  `tasks/handoffs/session-handoff-LATEST.md` and wired Claude `SessionEnd` to it.
- Aligned catalog compatibility and hook-policy summaries with the ADR-73 proportional shared-Main
  contract.
- Replaced stale applied-state role-policy strings and broken compact-document section selectors.

### Verification

- Codex derivative, closeout, context-path, registry, applied-state, sanitize, focused startup, and
  full regression checks are release gates for this patch.

## [0.7.0] — 2026-07-15 — Proportional dual-CLI operating baseline

### Changed

- Adopted the ADR-73 proportional operating contract: bounded Main-direct work is valid, while
  delegation, worktrees, TDD matrices, independent review, monitoring, and broad suites are selected
  when their risk reduction justifies their cost.
- Retained the ADR-69 raw-`codex exec` ban while treating unavailable preferred lanes as lane-local
  limitations when another safe in-scope path remains.
- Made aged-run monitoring observe-only and cleanup terminal-only; retained the server-side CI and
  protected-branch prerequisite for multi-contributor use.
- Aligned the public agent/skill catalog to revision v3.8 with 12 consolidated skills, including
  `memory-gc`.
- Refreshed the public decision index and compact current ADR summaries without importing private
  fleet state, family paths, or private review history.

### Fixed

- Prevented `.claude/agents/README.md` from generating the invalid
  `.codex/agents/.toml` manifest target.
- Removed private-language task aliases from the public context classifier and restored the
  `changed_selected_count` freshness field.
- Reconciled README guidance with the checked-in `unrestricted` sub-agent policy default.

### Verification

- Codex derivatives are regenerated from Claude sources and checked by
  `scripts/verify_codex_sync.py`.
- Template applied-state, sanitize, context-path, focused test, and parity-generation checks are
  required before the release commit is tagged.

## [0.6.0] — 2026-06-28 — Sub-agent execution policy (force_codex) + delegated-execution gate

Added the `force_codex` sub-agent execution policy to the template:

- `config/sub-agent-policy.json` global switch (`force_codex` / `select` / `per_project` /
  `unrestricted`) with an overlay file named by `MIR_SUB_AGENT_POLICY`, fail-closed to `force_codex`.
- `.claude/hooks/sub-agent-policy-gate.sh` — a slug-free, family-invariant PreToolUse hook that
  hard-blocks Claude `Agent`/`Task` sub-agent spawns under `force_codex` (`exit 2`), with a
  `MIR_R3_FALLBACK=1` escape, wired via a new `^(Agent|Task)$` settings entry.
- README: new "Sub-agent execution policy & delegated execution" section + a "Using the harness —
  the loop" usage guide.

## [0.5.0] — 2026-06-13 — Template completeness release

Closed the template completeness gap: a fresh `git clone` now yields an
immediately applicable harness with the full docs/harness-engineering set,
a post-clone setup checklist, and all missing harness components.

### Added

- `docs/harness-engineering/`: ported 62 files from prompt_DEV 2026-06-11 baseline
  (phases 0–14, applications, appendix, mir-roles, active-agents gap, context-surface
  reduction, phase-N-baseline stubs, sanitize-glossary). Total: 79 tracked files.
- `## Template Purpose` section in `CLAUDE.md` — post-clone instructions and
  component inventory (sanitized from prompt_DEV a052747).
- `setup.sh`: placeholder guard — warns while `slug = "your-harness"` or
  `display_name = "Your Harness"` remain in `.mir/repo-profile.toml`, or while
  `family= "your-harness"` remains in `session-start.sh`. Post-clone checklist
  banner (8-step path to working harness).
- `.mir/repo-profile.toml`: auto-created by setup.sh on first run (placeholder values).
- `.mir-preserve.toml`: lists preserved dirs/sections so fleet rollout skips template
  harness-engineering + decision docs.
- `.mir/boundary.md`: generic allowed/blocked policy for this template.
- `.claude/skills/memory-gc/SKILL.md`: GC scan skill (user-triggered only).
- `.claude/hooks/_lib/invocation_log.sh`: phase-6 usage telemetry helper.
- `.claude/hooks/_lib/tier_dispatch.sh`: tier-routing helper (block/suggest/warn).

### Changed

- `CHANGELOG.md` and `VERSION`: bumped to 0.5.0 per ADR-40 release procedure.
- Phase docs (phase-0 through phase-12 + README): editorial English wording rewrites
  (no structural changes).

### Sanitize gate

All content under `docs/harness-engineering/` passes the sanitize gate (0 sensitive
hits), including `applications/template-repo/sanitize-glossary.md`, whose mapping
table uses placeholder forms (e.g. `/path/to/project/`) on both sides.

> **Correction (2026-09-02):** the sentence above was not true when written. The
> substitution table's left column held the literal maintainer identity strings and
> fourteen real repository slugs, not placeholder forms, and one
> `families-overview.md` description field kept a real slug. Both are redacted in
> the current tree; see the Unreleased entry. Left in place rather than rewritten,
> because a released note that silently becomes correct hides that the gate reported
> a pass it had not earned.

## [0.4.0] — 2026-05-25 — Applied-state baseline completion

Raised the public template working tree to an applied-state baseline that
satisfies the template verifier.

### Added

- `docs/harness-engineering/phase-0-baseline.md` through
  `phase-12-baseline.md`
- `docs/templates/_schema/design_doc.schema.json`
- `docs/templates/_schema/fleet_harness_state.schema.json`
- `docs/templates/_schema/family_config.schema.json`
- `docs/templates/_schema/report_contract.schema.json`
- `docs/templates/_schema/tdd.schema.json`
- `docs/templates/_schema/mir_agent_self_health.schema.json`
- concise ADR parity stubs for missing baseline decision numbers required by
  the applied-state verifier

### Changed

- Sanitized schema descriptions to keep the public template English-only.
- `verify_template_applied_state.py` now passes against the working tree.

### Notes

- This release is recorded in the workspace before a follow-up commit/tag.

## [0.3.0] — 2026-05-24 — Phase-4 state machine modules

Synced the phase-4 state machine implementation.

### Added

- `tools/run_orchestrator/state_machine.py` — 13-state SM (`RunState`
  StrEnum: IDLE/DISCOVER/PLAN/NEED_APPROVAL/ACT/VERIFY/REPORT/DONE/REPLAN/
  BLOCKED/CANCELLING/ROLLBACK/INTERRUPTED) + `RUN_TRANSITIONS` table.
- `tools/run_orchestrator/run_orchestrator.py` — `run_state.json` driver
  (init_run + transition + get_current_state + record_tool_event) with
  ULID generation + atomic write + jsonschema validation.
- `tools/run_orchestrator/approval_gate.py` — Discord-delegated approval
  (request_approval + parse_reply + apply_decision). Zero network calls.
- `tools/hooks/validate_tool_contract.py` — pre-tool-use hook validator
  (env-gated by `MIR_TOOL_CONTRACT_REQUIRED` or `MIR_TOOL_CONTRACT_LOG`).
- `src/mir/core/engine/structured_error.py` — `StructuredError` frozen
  dataclass + `ErrorType` StrEnum (7 members) for unified error format.
- `src/mir/core/engine/tool_contract.py` — `ToolContract` 4-field obligatory
  metadata (idempotency_key, precondition, dry_run, side_effect_summary).
- `src/mir/core/engine/interrupt_handler.py` — git stash-based atomic
  rollback for ACT→CANCELLING→ROLLBACK→INTERRUPTED transitions.

### Changed

- `docs/templates/_schema/run_state.schema.json` — added `session_id` +
  `current_step_id` (optional ULID per phase-4 5-tier execution unit spec).
- `docs/templates/_schema/tool_event.schema.json` — added `turn_id`
  (REQUIRED ULID) + `step_id` (optional).
- `docs/templates/_schema/task_state.schema.json` — added
  `origin_session_id` (optional ULID).
- `docs/templates/_schema/approval.schema.json` — added DENIED/DELAYED to
  status enum + auto_policy oneOf + discord_chat_id / denial_reason /
  delay_reason fields.

### Notes

- Phase-4 state machine is opt-in via `python -m tools.run_orchestrator --use-13-state`.
- Default `cli.py` behavior remains 7-state (backward compat per ADR-44).
- Tool contract validation is OFF by default; activate via
  `.claude/settings.json` env `MIR_TOOL_CONTRACT_REQUIRED=1` (enforce) or
  `MIR_TOOL_CONTRACT_LOG=1` (advisory only).
- This release consolidates the phase-4 state-machine work.
- 0 Korean leakage across all synced surfaces.

## [0.2.0] — 2026-05-24 — R17 fleet rollout hook sync

Synced upstream the source harness repo hook updates from the R17 fleet phase rollout.

### Changed

- `.claude/hooks/mir-stop.sh` — updated to match upstream R17 baseline.
- `.claude/hooks/pre-commit-verification.sh` — updated to match upstream R17 baseline.
- `.claude/hooks/pre-tool-use.sh` — updated to match upstream R17 baseline (includes phase-2 enforcement domain pinning + code-path config helper).
- `.claude/hooks/session-start.sh` — updated to match upstream R17 baseline.
- `.claude/hooks/stop-failure-audit.sh` — updated to match upstream R17 baseline.
- `.claude/hooks/tdd-task-created.sh` / `tdd-task-completed.sh` — updated to match upstream R17 baseline.

### Added

- `.claude/hooks/lib/code-path-config.py` — helper for per-family enforced code-path resolution + ADR-23 dogfooding exemption check.

### Notes

- 0 Korean leakage verified across all synced hook surfaces.
- Synced hooks are versioned in the source repo; backups are not included in the template.
- This release consolidates the R17 hook sync.

## [0.1.0] — 2026-05-23 — PROMOTE-R5a (schemas + light ADR)

Initial semver release. First sanitized promotion of upstream harness-engineering work to the public template.

### Added

- `VERSION` (`0.1.0`) — initial semver version artifact (per ADR-40 §Versioning Policy).
- `MIGRATION.md` skeleton — empty migration log, ready for first MAJOR bump.
- `docs/templates/_schema/` — 13 R5-era schemas (all 0-Korean, English-clean):
  - `adr.schema.json`
  - `agent_frontmatter.schema.json` (re-promote — previously already present)
  - `approval.schema.json`
  - `arch.schema.json`
  - `memory_entry.schema.json`
  - `phase.schema.json`
  - `prd.schema.json`
  - `review-rounds.schema.json`
  - `run_state.schema.json`
  - `s4_input.schema.json`
  - `skill.schema.json`
  - `task_state.schema.json`
  - `tool_event.schema.json`
- `docs/decisions/adr-18-orchestrator-runtime-guard.md` — sanitized v4 (R3/R4 audit absorbed). Korean memory quotation (4 lines) translated to English. Naming convention aligned with template (no date suffix).

### Changed

- `CHANGELOG.md` format migrated to [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) (`## [vN.M.X] — YYYY-MM-DD — title`). Pre-`0.1.0` entries below preserved verbatim.

### Deprecated

- (none)

### Removed

- (none)

### Fixed

- (none)

### Security

- (none)

### Notes for adopters

- PROMOTE-R5a deliberately ships **schemas + 1 light ADR + versioning artifacts only**. The Korean-heavy `docs/harness-engineering/` directory (24 docs × 70-180 Korean lines each) is deferred to a follow-up round once an LLM-assisted sanitize pipeline (`scripts/sanitize_for_template.py`, upstream R11) is available. Hand-translating 24 docs accurately exceeds a single-round budget.
- See upstream [`docs/harness-engineering/applications/template-repo/current-state.md`](https://github.com/youngjin39/mir-yoke/blob/main/) (placeholder link; doc lives upstream until R11 promote) for the full physical-vs-design gap snapshot.
- New JSON Schemas are all `additionalProperties: false` (Draft 2020-12). Validate your family configs with `python -m jsonschema -i config/repos/<name>.json docs/templates/_schema/<schema>.json`.

---

## Pre-0.1.0 (date-format entries, historical reference)

## 2026.05.2 — fleet governance + sub-agent definitions + pattern catalogue

- Added `docs/governance/principles.md` — six fleet-governance principles
  (autonomy / direct-management / skills+tools / per-repo recording /
  catalogue cross-pollination / unused-component archive).
- Added `docs/governance/fleet-observation.md` — public design summary
  of the Facts/Checks/Scorecards 3-layer inspection pipeline, bucket
  decision matrix, S2 autonomous-fix safety net, S3 advisory handoff,
  and S4 import wave rollout (canary → wave 1 → rollback).
- Added four reference sub-agent definitions under `.claude/agents/`:
  `executor-agent` (Codex execution lane), `quality-agent` (Claude
  fallback review), `codex-final-reviewer` (Codex primary review),
  `fleet-doc-steward` (CLAUDE.md / AGENTS.md drift governance).
- Seeded `docs/patterns/` catalogue with three transplant-ready
  reference patterns + auto-generated `INDEX.md`:
  `bounded-review-plane.md` (curriculum / docs workspaces),
  `app-product-flutter.md` (Flutter app product),
  `content-workspace.md` (narrative / score authoring).

## 2026.05.1 — content expansion

- Expanded README comparison section into a 7-row matrix (vs Claude Code default, Codex CLI default, superpowers, Archon, OpenHarness, claude-code-skills, hand-rolled CLAUDE.md). Names the unique slice this template fills.
- Added 3 examples: `examples/fix-bug/`, `examples/refactor/`, `examples/multi-round-review/` — the last is an anonymized walkthrough of a real multi-round adversarial review that landed a 500-LOC change in 3 rounds.
- Added 3 skills: `deep-interview` (ambiguity gate), `git-commit` (commit hygiene + safety rules), `project-doctor` (health check / drift report).

## 2026.05 — initial public release

- Dual-CLI harness: Claude Code + Codex CLI, identical hook scripts on the 8 shared events.
- 5 hook scripts: `pre-tool-use`, `post-edit-check`, `session-start`, `session-end`, `pre-compact`, plus the `tdd-guard` helper.
- 5 built-in skills: `design`, `writing-plans`, `testing`, `code-review`, `verification`.
- `.ai-harness/` rule set: common rules, development rules, deny-list, TDD matrix, session closeout, failure patterns.
- `tasks/` + `docs/` working ledger.
- Worked example: `examples/add-feature/`.
