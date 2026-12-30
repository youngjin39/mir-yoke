# Central init: components and data

This document lists the parts the central init path is built from: the native binaries that the init tool, the guard,
the bootstrap gate and the plugin jobs use, the source modules behind them and how they call each other, the plugin hook
registrations with the Windows hook launcher, every file these parts read or write with its limits and fields, and what
a release ships and checks. It does not describe sequences, states, refusal handling or the cross-unit invariants and
seams (see `flows-and-invariants.md`), the meaning of terms and entities (see `domain-model.md`), or behaviour scenarios
(see `scenarios.md`).

State: Status text reconciled with the code on 2026-12-12 at `610a9c699c18437ca5d66ca7378d6146720dca1a`.

Reading order: `domain-model.md` first, then this file, then `flows-and-invariants.md`, then `scenarios.md`.

Conventions:

- Every normative statement carries a tag. `[built]` gives a code pointer that was read for this document; `[planned]`
  is decided but not in the code read; `[open]` is not decided, with who decides and the choices.
- Code pointers are relative to `native/handoff-packet/` unless they start with another top-level folder of this
  repository; `fn` names a function, `const` a constant, `test` a test. Where a pointer and the code differ later,
  the code wins.

## 1. Binaries

`Cargo.toml` declares 15 binaries; seven serve this path. Outside this document: `runtime-verify`, `executor-query`,
`delegation-gate`, `run-python`, `run-python-launcher`, `runtime-manifest`, `adoption-install`, `user-runtime-install`.
[built] `Cargo.toml`

| Binary | Source | Started by | Arguments and single-argument modes | Exit statuses and their meaning to the caller | Tag |
|---|---|---|---|---|---|
| `mir-init` | `src/mir_init.rs` | The operator, outside a session | `plan [<target>] [--provider-revision <40 or 64 lowercase hex>] [--json] [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--renew]`; `apply <target>` with the same options except `--provider-revision` and `--json`, and with `--renew-plan <sha256>` beside `--renew`. `--help`/`-h` and `--version` alone. `guide [<target>] [--except <job>]...` prints the plan in plain words. `plan` and `guide` without a target use `.`. | `plan` and `guide`: 0 for every plan that is not blocked, including a refused conversion; 3 for a blocked plan. `apply`: 0 converted (or already converted); 1 not a Git root, refused conversion, failed operation, pre-image changed or final plan not converted, or with `--renew` no complete backup; 3 blocked plan, or `--renew` without the digest of this plan. All: 2 for a usage error (unknown option, repeated option, unknown kind, unknown or repeated `--except` job, excepting all nine plugin jobs, `--switch-plugins` without `--kind`, a `--guard-index` that is no regular file of at most 1 MiB). 1 with `mir-init: <error>` for an I/O error. The receipt line never changes the status. | [built] `src/mir_init.rs` `fn run`, `fn apply`, `fn receipt`; `src/init_plan/guide.rs`, `src/init_plan/renew.rs` |
| `project-hooks` | `src/project_hooks.rs` | Plugin hook commands (`plugin <job>`), the launcher (`plugin pre-tool-use-worker-v1`), local project hooks (direct subcommands) | A lone `--mir-warmup`: 0. Beside other arguments it also gives 0 unless a subcommand branch takes the list first (`tdd-matrix`, `tdd-guard`, three-argument `invocation-log`, the two-argument `plugin` forms); `invocation-log <name> --mir-warmup` gives 64. `capabilities`: prints 15 capability lines, last `mir-project-hooks-plugin-pre-tool-use-v1`. `plugin <job>` for the nine plugin jobs, `plugin session-start`, `plugin pre-merge-gate`, `plugin closing-check`, `plugin pre-tool-use`, `plugin pre-tool-use-worker-v1` (prints the marker line `mir-project-hooks-plugin-pre-tool-use-v1` first). Direct: `pre-tool-use`, `session-start`, `pre-merge-gate`, `post-edit-memory-sync`, `invocation-log <name> <exit>`, the compact jobs and others. | 0 for every plugin job whose project is not admitted (no declaration or the job not served), without reading stdin; `plugin prompt-submit` reads it also where only `closing-check` is served. `plugin closing-check`: always 0. Guard paths: 0 allow, 2 block. `pre-merge-gate`: 0 or 2; `plugin pre-merge-gate` with a declaration that exists but cannot be used: one stderr line, 0. `session-start`: 0, 1 only when stdout cannot be written; a receipt refusal is one stderr line. `post-edit-memory-sync`: 1 when the sync fails. `invocation-log`: the given exit. Unknown subcommand: 64. | [built] `src/project_hooks.rs` `fn main`, `fn response` |
| `guard-launcher` | `src/guard_launcher_main.rs`, `src/guard_launcher.rs` | The plugin `PreToolUse` registration | `--mir-warmup` alone: 0 before admission. `--mir-record-failure` alone: the record writer. `--mir-reprobe` alone (Unix): the recheck. Any other argument list, including the registered `PreToolUse`, is not read and runs the supervisor. | Not admitted: 0. Event unreadable or over 16 MiB: 2 with the guard's refusal line. Budget spent while reading: 0. Worker verdict: the worker's status, stdout and stderr relayed. Supply failure (worker cannot start, exits, or misses the 7.5 s budget): a failure record is attempted, then the shared delegation check may refuse (its status), else 0. Off Unix: 0. Record writer: 0 recorded, 80 request, 81 member, 82 deadline, 83 writer. | [built] `src/guard_launcher.rs` `fn run_cli`, `fn supervise`, `fn relay`, `const DEFAULT_BUDGET`; `src/guard_record_writer.rs` `const EXIT_*` |
| `bootstrap-gate` | `src/bootstrap_gate.rs` | A repository's pinned copy `.mir/bin/bootstrap-gate`, run with `<root>` by the adoption check; callers of the other modes were not read. The guard calls the modules, not the binary. | `--mir-warmup`; `--capabilities` (three protocols `mir.bootstrap-state@1`, `mir.bootstrap-enforce@1`, `mir.bootstrap-instructions@1`); `--version`; `state --protocol 1 <root>` (prints one JSON line: `schema` `mir.bootstrap-state@1`, `supported`, `state`, `mode`, `shell_exit`); `enforce --protocol 1 <root>` (event on stdin); `instructions --protocol 1 <state> <root>`; `<root>` alone (adoption verdict). | `state`: 0 ready or provider source, 1 any other state, 64 unsupported (Windows, a root with a backslash, control character or drive letter). `enforce`: 0 allow, 2 block, 64 unsupported. `<root>`: 0 `ready`, 1 `invalid`, 64 undecided. Any malformed call: 64. | [built] `src/bootstrap_gate.rs` `fn main`; `src/bootstrap_state.rs` `fn evaluate`, `fn native_verdict`; `src/bootstrap_enforce.rs` `fn enforce` |
| `handoff-packet` | `src/main.rs` | Plugin `UserPromptSubmit`, `PreToolUse`, `Stop` | `--mir-warmup`; otherwise one event on stdin. | `PreToolUse`: 2 with a `deny` decision when the delegation check refuses, else 0. Other events: 0, with a warning line when the event cannot be handled. | [built] `src/main.rs` `fn handle`, `fn main` |
| `runtime-continuity` | `src/runtime_continuity.rs` | Plugin `SessionStart` (every source) | `--mir-warmup`. | 0; prints one fixed continuity line. | [built] `src/runtime_continuity.rs` `fn main` |
| `mir` (account console) | `src/mir.rs` | `post-edit-memory-sync` (through the central receipt's `console`); other callers not read | `init <arguments>` is `mir-init` in the same process, with its own name in the commands it prints (`fn console`, `src/mir_init.rs`). The rest is not read for this document. Its location is `<capability home>/active/plugins/mir-lifecycle-hooks/bin/mir`. | Not read. | [built] `src/account_console.rs` `fn resolve_with` (location only) |

The guard's work runs in the `project-hooks` worker: admit the project (the declaration serves `pre-tool-use`), read one
event of at most 16 MiB, apply the delegation check, then strip trailing LF and NUL bytes, issue the central receipt
when needed, run the bootstrap gate (any nonzero gate status, 64 included, blocks with 2), run the guard policy, and
append one invocation-log row (4.11), also when the gate refuses. [built] `src/plugin_pre_tool_entry.rs` `fn run`, `fn read_event`; `src/pre_tool_use.rs`
`fn run_for_project`, `fn issue_central_receipt`

## 2. Modules

One row per module of this path. "Calls" lists the relevant crate modules, not all. [built] for every row (one shared
tag): the `use` lines and named functions of the file in the first column.

| Module | Responsibility | Public entry points | Calls |
|---|---|---|---|
| `src/mir_init.rs` (bin) | Command line of the init tool; prints the plan or applies it, then issues the receipt | `fn main` | `init_plan`, `central_receipt`, `repo_kind`, `plugin_declaration`, `account_console` |
| `src/init_plan.rs` | Classifies the target, reads markers, decides guard selection and duplicate delivery, assembles the conversion | `fn plan_with_options` and six thinner entries (`fn plan`, `fn plan_with_exceptions`, `fn plan_for_host`, `fn plan_for_kind`, `fn plan_with_guard_index`, `fn plan_with`), `fn plan_conversion`, `fn plan_conversion_for_host`, `struct PlanOptions`, `struct InitPlan`, `struct Conversion` | `plugin_declaration`, `repo_kind`, `digest`, submodules below |
| `src/init_plan/convert.rs` | Opt-in, Kit and partial-Kit routes, the Kit routes' guard pass; bounded no-link reads; reference scan | `fn convert`, `fn read_file`, `fn read_bounded`, `fn directory`, `const SCANNED` (crate-internal); `fn plan_kit_guard` | `guard_copy`, `kit_record`, `registrations`, `plugin_declaration`, `digest` |
| `src/init_plan/registrations.rs` | Byte-span removal of job and guard registrations from the generated settings documents; recognises published guard registrations | `fn remove`, `fn remove_many`, `fn published_guard_registered`, `const JOBS`, `const GUARD`, `const GUARD_EVENTS`, `const GUARD_SERVED_EVENTS` | `plugin_declaration`, `convert` |
| `src/init_plan/guard_copy.rs` | Public guard index, caller's extra index, guard and helper deletes, prunes | `fn extra_index`, `fn plan_delete`, `fn plan_copy`, `fn keep_sourced`; `fn plan_helpers`, `fn callers`, `const CALLERS` (private) | `convert`, `registrations`, `digest` |
| `src/init_plan/kit_record.rs` | Reads and rewrites the Kit record byte-preservingly (forms 3, 4, 5, partial) | `struct KitRecord` `fn read`, `fn into_account`, `fn into_partial`, `fn into_partial_project` | none in the crate |
| `src/init_plan/kind.rs` (+ `kind_claude.rs`, `kind_codex.rs`) | Kind record, kind exceptions for a new declaration, plugin switches in both settings files | `fn plan_kind`, `fn except`, `fn policy_file` | `convert`, `repo_kind`, `digest` |
| `src/init_plan/policy.rs` | Plan-time check of the project policy against the jobs' closed table | `fn check_policy`, `fn first_reason` | `project_policy`, `plugin_pre_tool_entry`, `plugin_declaration`, `convert` |
| `src/init_plan/receipt.rs` | Notes on an adoption or greenfield receipt, from files only | `fn add_notes`, `const CENTRAL_FORM` | `convert`, `digest`, `bootstrap_json` |
| `src/init_plan/apply.rs` | Applies a convertible plan through descriptor-relative, link-refusing operations, then re-plans | `fn apply_conversion`, `struct ApplyError` | `adoption_fs`, `digest`, `init_plan` |
| `src/plugin_declaration.rs` | Parses the schema-4 declaration; renders a new one | `struct PluginDeclaration` `fn parse`, `fn serves`, `fn serves_side`, `fn serves_pre_tool_use`, `fn serves_session_start`, `fn serves_pre_merge_gate`; `const PLUGIN_JOBS`, `const SIDE_JOBS`, `const MAX_DECLARATION_BYTES`; `fn starts_with_object` | none |
| `src/repo_kind.rs` | Embedded kind files (`build.rs`), their validation and lookup | `fn all`, `fn find`, `fn validate`, `const REQUIRED_PLUGIN`, `const MCP_TOOLS` | `plugin_declaration`, `init_plan::kind`, `init_plan::policy`, `mir_cli::bootstrap` (`PROFILE_CHOICES`) |
| `src/settings_catalog.rs` | Renders the settings catalogue bytes | `fn render` | `plugin_declaration` |
| `src/central_receipt.rs` | The one writer of the central receipt | `fn issue`, `fn issue_with_console`, `enum Issue` | `init_plan` (`plan_conversion_for_host`), `plugin_declaration`, `plugin_pre_tool_entry`, `account_console`, `adoption_fs`, `digest` |
| `src/bootstrap_state.rs` | Bootstrap state of a root (greenfield, adoption, central receipt, provider) | `fn evaluate`, `fn central_facts_hold` | `plugin_declaration`, `bootstrap_json`, `digest` |
| `src/bootstrap_enforce.rs` | Bootstrap gate decision for one tool event; recovery instructions | `fn enforce`, `fn instructions` | `bootstrap_state`, `bootstrap_json`, `project_path` |
| `src/plugin_pre_tool_entry.rs` | Project root, harness file reader, admission, bounded event read, delegation framing | `fn read_harness_object`, `fn admit_project`, `fn plugin_opted_in`, `fn plugin_project`, `fn direct_project`, `fn read_event`, `fn delegation_decision`, `fn run` | `plugin_declaration`, `delegation_policy`, `project_path` |
| `src/project_path.rs` | One spelling of the project path, and what lies below it | `fn clean`, `fn below` | none |
| `src/closing_check.rs` | The check at the end of large work: stored state, changed files, settings, text | `fn first_prompt`, `fn stop`, `fn settings`, `fn decode` | `project_policy`, `delegation_policy`, `plugin_pre_tool_entry`, `invocation_log`, `readonly_index`, `mir_cli::check_docs` |
| `src/shell_read.rs` | Reads a command as Bash does, for the merge gate, the check for raw `codex exec` and the Mir subcommands of a call | `fn runs`, `enum Search` | none |
| `src/pre_tool_use.rs` (in `project-hooks`) | The guard: central receipt issue, bootstrap gate, deny-list and path policy | `fn run`, `fn run_for_project` | `central_receipt`, `bootstrap_state`, `bootstrap_enforce`, `invocation_log`, `mir_use`, `pre_commit_verification`, `tool_contract_hook`, `project_path`, `shell_read` |
| `src/guard_launcher.rs` (+ `guard_record_*`, `guard_reprobe`, `guard_supply_state`) | Supervises the worker under a time budget; records supply failures | `fn run_cli`, `fn supervise`, `const DEFAULT_BUDGET`, `const WRITER_ALLOWANCE` | `plugin_pre_tool_entry`, `guard_record_facts`, `guard_record_writer`, `guard_supply_state` |
| `src/project_hooks.rs` (bin) | Dispatch of plugin and direct jobs | `fn main` | `plugin_declaration`, `plugin_pre_tool_entry`, `session_start_memory`, `central_receipt`, `pre_merge_gate`, `post_edit_memory_sync`, `checkpoint`, `stop_audit`, `prompt_submit`, `closing_check`, `post_edit_check` |
| `src/project_policy.rs` | Reads one family of the project policy, envelope first | `fn read_family`, `enum Family` | `plugin_declaration` |
| `src/session_start_memory.rs` | Memory index block for the `session-start` side job (Codex sessions) | `fn plugin_block`, `fn memory_block`, `fn session_memory_block` | `plugin_pre_tool_entry`, `plugin_declaration`, `adoption_fs`, `account_home` |
| `src/pre_merge_gate.rs` (in `project-hooks`) | Merge gate for Bash merge commands | `fn run`, `fn run_for` | `project_policy`, `plugin_pre_tool_entry`, `pre_merge_classify`, `pre_merge_checks`, `tdd_ledger`, `mir_cli::check_docs` |
| `src/post_edit_memory_sync.rs` | Indexes edited files through the account console | `fn run`, `fn policy`, `fn project_root`, `const MAX_PAYLOAD_BYTES` | `account_console`, `digest`, `executor_process_unix`, `python_json` |
| `src/account_console.rs` | Resolves the account console as the Kit wrapper does | `fn resolve` | `account_home`, `executor_process_unix` |
| `src/checkpoint.rs` | Compact jobs | `fn telemetry`, `fn policy` | `project_policy`, `invocation_log` |
| `src/invocation_log.rs` | The hook log: its lines, its limit, its path check, the last refusal and repeated problems | `fn hook`, `fn problem`, `fn path_error`, `fn last_refusal`, `fn repeated_problems` | none |
| `src/mir_use.rs` (in `project-hooks`) | Names the Mir functions of a tool call | `fn of_call` | `mir_front`, `shell_read`, `plugin_pre_tool_entry` |
| `src/mir_cli/problem.rs` (in `mir`) | `mir problem`: the report of an agent | `fn console` | `invocation_log`, `plugin_pre_tool_entry` |

## 3. Hook registrations

### 3.1 Registrations in `plugins/mir-lifecycle-hooks/hooks/hooks.json`

Seventeen commands, each in the guarded form of section 3.2 with a `commandWindows` of the form
`python3 "${CLAUDE_PLUGIN_ROOT}\hooks\windows_hook.py" <binary> <second argument> ; exit $LASTEXITCODE`: the fourteen
below and the three side-job commands of section 3.3. [built] hooks.json. The manager compares an installed hooks file
with its hook schema table, which holds the same seventeen commands, the guard included. [built]
the repository file `src/mir/core/capabilities/manager.py` `_HOOKS_SCHEMA`

| Event | Matcher | Binary and arguments | Timeout (s) | Windows second argument | Tag |
|---|---|---|---|---|---|
| `SessionStart` | none | `runtime-continuity` | 2 | `SessionStart` | [built] hooks.json |
| `SessionStart` | `^compact$` | `project-hooks plugin compact-resume` | 30 | `compact-resume` | [built] hooks.json |
| `UserPromptSubmit` | none | `handoff-packet` | 8 | `UserPromptSubmit` | [built] hooks.json |
| `UserPromptSubmit` | none | `project-hooks plugin prompt-submit` | 30 | `prompt-submit` | [built] hooks.json |
| `PreToolUse` | none | `handoff-packet` | 8 | `PreToolUse` | [built] hooks.json |
| `PreToolUse` | none | `guard-launcher PreToolUse` | 8 | `PreToolUse` (binary `guard-launcher`) | [built] hooks.json |
| `Stop` | none | `handoff-packet` | 8 | `Stop` | [built] hooks.json |
| `Stop` | none | `project-hooks plugin stop-audit` | 30 | `stop-audit` | [built] hooks.json |
| `PreCompact` | none | `project-hooks plugin pre-compact` | 60 | `pre-compact` | [built] hooks.json |
| `PostCompact` | none | `project-hooks plugin post-compact` | 60 | `post-compact` | [built] hooks.json |
| `SessionEnd` | none | `project-hooks plugin session-end` | 3 | `session-end` | [built] hooks.json |
| `StopFailure` | none | `project-hooks plugin stop-failure-audit` | 30 | `stop-failure-audit` | [built] hooks.json |
| `PostToolUse` | `^(Bash\|apply_patch\|Edit\|Write)$` | two commands: `project-hooks plugin post-edit-check`, then `project-hooks plugin post-edit-memory-sync` | 30 each | `post-edit-check`, `post-edit-memory-sync` | [built] hooks.json |

### 3.2 POSIX command form

`if [ "${MIR_NATIVE_HOOKS:-1}" != 0 ] && [ -f BIN ] && [ -x BIN ] && [ ! -L BIN ] && BIN --mir-warmup </dev/null >/dev/null 2>&1; then ( exec BIN ARGS ); status; statuses 64, 126 and 127 fall through, any other status is the hook's status; fi; exit 0`,
where `BIN` is `"${CLAUDE_PLUGIN_ROOT}/bin/<binary>"`. The `handoff-packet` registrations for `PreToolUse` and `Stop`
print `mir-lifecycle-hooks: native handoff-packet unavailable for <event>` on stderr before `exit 0`. [built] hooks.json
So when `guard-launcher` is absent, not executable, a link, fails its warmup or returns 64, 126 or 127, the call is
allowed without a line; the Windows hook launcher prints a line in the same case (section 3.4). No init code checks
that the launcher is in place before a local guard registration is removed. [built] `src/init_plan.rs`
`fn plan_with_options`. What happens when the launcher cannot run is [open], decided by the owner; the choices, in this
order: (1) the conversion refuses when the launcher is not placed, and afterwards the wrapper allows with one visible
line; (2) the wrapper blocks when the launcher cannot run, with the rebuild command reachable; (3) the wrapper allows
silently, as today, and records only what it can.

### 3.3 Side-job registrations

| Event | Matcher | Binary and arguments | Timeout (s) | Windows command | Tag |
|---|---|---|---|---|---|
| `SessionStart` | none (second command of the first group) | `project-hooks plugin session-start` | 30 | same form as all others, second argument `session-start` | [built] hooks.json; `tests/plugin_side_job_registration.rs` `registers_session_start_side_job_once` |
| `PreToolUse` | `^Bash$` (own group) | `project-hooks plugin pre-merge-gate` | 90 | same form as all others, second argument `pre-merge-gate` | [built] hooks.json; `tests/plugin_side_job_registration.rs` `registers_pre_merge_gate_for_bash_only` |
| `Stop` | none (third command of the group) | `project-hooks plugin closing-check` | 30 | same form as all others, second argument `closing-check` | [built] hooks.json; `tests/plugin_hook_commands.rs` `every_registered_command_has_the_one_form` |

The guard's registration is in section 3.1 (test `tests/plugin_guard_registration.rs` `registers_one_silent_guard_command`).
A release never calls a side job served unless its hooks file registers it, checked at release. [planned] No script
checks that today. [built] `scripts/verify_release_readiness.py` `fn _probe_hooks` (runs registered commands only)

### 3.4 Windows hook launcher admission list

The Windows hook launcher `plugins/mir-lifecycle-hooks/hooks/windows_hook.py` takes two arguments (or five with
`; exit $LASTEXITCODE`) and only these pairs, else exits 1 unrun. It runs `bin/<binary>.exe` after a `--mir-warmup`
probe, with `plugin <job>` for `project-hooks` and no argument otherwise. A missing or linked binary,
`MIR_NATIVE_HOOKS=0`, a failed probe or a status 64, 126 or 127 returns 0, with the line
`mir-lifecycle-hooks: native <binary> unavailable for <event>` when the second argument is `PreToolUse` or `Stop`
(so a missing `guard-launcher` prints it, a missing `project-hooks` for a side job does not).
[built] `windows_hook.py` `EVENTS`, `fn main`, `fn unavailable`; the repository's top-level `tests/` folder,
`test_lifecycle_windows_launcher.py` `test_every_registered_windows_command_is_admitted`,
`test_launcher_absent_uses_event_class`

| Binary | Admitted second arguments | Tag |
|---|---|---|
| `runtime-continuity` | `SessionStart` | [built] `EVENTS` |
| `handoff-packet` | `UserPromptSubmit`, `PreToolUse`, `Stop` | [built] `EVENTS` |
| `project-hooks` | the nine plugin jobs, `session-start`, `pre-merge-gate`, `closing-check` | [built] `EVENTS` |
| `guard-launcher` | `PreToolUse` (run with no argument) | [built] `EVENTS`, `fn main` |

The Windows hook launcher's digest is pinned in the repository file `src/mir/core/capabilities/manager.py`
`_WINDOWS_LAUNCHER_SHA256`, re-pinned to the current file, and checked by the repository's top-level test file
`test_capability_security.py`. [built] The hook-freeze fixture `native/handoff-packet/tests/fixtures/w1/manifest.json`
records a different digest of the same file (top-level test `test_w1_hook_freeze.py`). [built] Whether that record
is re-pinned or a frozen reference copy is kept is [open], decided by the maintainers after a test run: re-pin when the
recorded cases reproduce, else a frozen reference copy. The adopter payload and the capability lock, with a
`guard-launcher` pin, are regenerated when the change lands. [planned] Windows behaviour is to be verified on Windows.
[planned] The guard's hook timeout is 8 s against a launcher budget of 7.5 s: [open] (live
check measures; keep or widen either). The plugin registers the guard only on `PreToolUse`, no `PermissionRequest`.
[built] hooks.json. Whether it should is [open] (owner: serve `PermissionRequest`, or keep a local guard where a project
registers one there). Meanwhile a plan that would remove a guard registration on an event the plugin does not serve
refuses `guard-event-unserved`. [built] `src/init_plan.rs` `fn plan_with_options`; `src/init_plan/registrations.rs`
`const GUARD_SERVED_EVENTS`

## 4. Files and formats

### 4.1 Common read rules

| Reader | Limit | Link rule | Other checks | Used for | Tag |
|---|---|---|---|---|---|
| `harness/` file reader | 65,536 bytes | No link at `harness`; a link at the file is an entry and refused; absent through a linked `harness` counts as absent | Regular file; first non-space byte `{` | Declaration and policy for jobs, guard, receipt writer, plan policy check | [built] `src/plugin_pre_tool_entry.rs` `fn read_harness_object` |
| Plan reader | 1,048,576 bytes (`too-large`) | No link at any component below the target (`linked`) | Regular file; directory where a folder is expected | Every file the planner reads besides markers | [built] `src/init_plan/convert.rs` `fn read_file`, `fn check_path`, `const MAX_BYTES` |
| Marker reader | none | Follows a link at the file | JSON object, else blocked `malformed-marker` | Adoption manifest, receipt, capability lock, Kit record as channels | [built] `src/init_plan.rs` `fn read_marker` |
| Bootstrap gate reader | 65,536 bytes for harness files; none for the central receipt | `harness` not linked, file regular; receipt must be a regular file and is refused when linked | JSON; duplicate keys keep the last | Bootstrap gate, guard reissue check | [built] `src/bootstrap_state.rs` `fn harness_file`, `fn read_json`, `fn evaluate` |
| Receipt writer | 1,048,576 bytes for the old receipt and `active.json`; 64 MiB for the console | Regular files only | JSON object | Receipt issue | [built] `src/central_receipt.rs` `fn read_regular`, `fn hash_regular` |

### 4.2 Declaration `harness/project-hooks.json`

Writers: `mir-init apply` (new file, or the Kit routes' replacement), a person. Readers: every plugin job's admission,
the guard, the bootstrap gate, the receipt writer, the planner. Schema version 4. At most 65,536 bytes for `parse`;
first non-space byte `{`. [built] `src/plugin_declaration.rs` `fn parse`, `const MAX_DECLARATION_BYTES`

| Field | Type | Required | Allowed values | Meaning | Tag |
|---|---|---|---|---|---|
| `schema_version` | integer | yes | `4` | Form of the declaration | [built] `fn parse` |
| `delivery` | string | yes | `plugin` | Jobs come from the account plugin | [built] `fn parse` |
| `jobs` | string or array of strings | yes | `"all"`, or unique names | Jobs selected; any other string makes the file invalid | [built] `fn parse` |
| `except` | array of strings | yes | unique names | Jobs left to the project; an exception wins over `jobs` | [built] `fn parse` |

No other member. Names outside the nine plugin jobs, side-job names included, go to `unknown` in first order. Served: a
plugin job when selected and not excepted; a side job (`pre-tool-use`, `session-start`, `pre-merge-gate`,
`closing-check`) the same way, so `"all"` serves all thirteen. The rendered form is
`{"schema_version": 4, "delivery": "plugin", "jobs": "all", "except": [<names>]}` plus LF, names in the fixed order of
the nine jobs then the four side jobs; with no exception it equals the shipped central bytes
`recipes/project-agent-kit/central/harness/project-hooks.json`. [built] `src/plugin_declaration.rs` `fn parse`,
`fn render_plugin_declaration`; `src/init_plan/convert.rs` `const CENTRAL`. A declaration that cannot be read or parsed
serves no plugin job, as with no declaration. The guard keeps the rules that need no declaration, without the
bootstrap gate, and tells each session once; `.mir/runtime/unusable-declaration-sessions` names the sessions that
heard it. [built] `src/plugin_pre_tool_entry.rs` `fn admit_root`, `fn plugin_opted_in`; `src/pre_tool_use.rs`
`fn run_undeclared`. The plugin pre-merge gate, and only that job,
writes one stderr line `[merge-gate] the gate did not run: <root>/harness/project-hooks.json cannot be used` and exits
0 when the file exists but cannot be read (a link at the file or at `harness`, a folder, over 65,536 bytes, a wrong
first byte), its bytes are not a readable JSON object (not UTF-8, truncated), or it is a JSON object with a `delivery`
member that still fails the declaration parse (for example another schema version); stdin and the policy stay unread.
An absent declaration, one that does not serve the job, and a readable JSON object without a `delivery` member (a
legacy hook definition, such as the shipped one) stay silent. So a project whose declaration carries `delivery` with an
older schema version sees the line on every Bash call; a project holding the legacy definition sees nothing. [built]
`src/project_hooks.rs` `fn main` (`plugin pre-merge-gate` branch); `tests/project_hooks_plugin_pre_merge.rs`
`plugin_pre_merge_unusable_declaration_one_line_gate_not_run`, `plugin_pre_merge_line_only_for_an_unusable_declaration`,
`plugin_pre_merge_unserved_project_is_silent`.
The merge itself is not refused.

### 4.3 Project policy `harness/project-policy.json`

Writer: a person, or an agent through the settings catalogue. Readers: each job reads its own family when it runs; the
planner checks every family; the central receipt records its digest. No kind writes it. [built] `src/init_plan/kind.rs`
`fn plan_kind` (no policy write). Envelope: a JSON object, UTF-8, no duplicate key at the root or at any depth of the
selected family, `schema_version` exactly the token `1`, every other member an object. A family with an unknown key is
invalid. Every family and every key is optional; every value is a string, in family `documents` a list of strings. A name no job reads is listed as `unknown` and
ignored. [built] `src/project_policy.rs` `fn read_family`; `src/init_plan/policy.rs` `fn check`

| Family | Key | Values | Default | Runtime reader | Tag |
|---|---|---|---|---|---|
| `stop_audit` | `stop_directory`, `stop_failure_directory` | project-relative path: at most 255 bytes, no backslash or NUL, no empty, `.` or `..` component | `tasks/sessions` | `src/stop_audit.rs` | [built] `src/init_plan/policy.rs` `fn stop_audit` |
| `stop_audit` | `assistant_record` | `snippet`, `none`, `chars`, `length_sha256` | `snippet` | `src/stop_audit.rs` | [built] `fn stop_audit` |
| `stop_audit` | `non_object` | `skip`, `record` | `skip` | `src/stop_audit.rs` | [built] `fn stop_audit` |
| `stop_audit` | `review` | `environment`, `off` | `environment` | `src/stop_audit.rs` | [built] `fn stop_audit` |
| `prompt_submit` | `command` | `scripts/mir.sh`, `uv run mir` | `scripts/mir.sh` | `src/prompt_submit.rs` | [built] `fn prompt_submit` |
| `pre_compact` | `handoff` | `refresh`, `preserve` | `refresh` | `src/checkpoint.rs` `fn policy` | [built] `fn pre_compact` |
| `pre_compact` | `recovery_file` | relative path as above, not the handoff file; only with `handoff: preserve`; for the planner also not, after ASCII lowercase folding and by path components, the invocation log, a path under it or a folder that holds it, a path with a `.git` component or one that begins with `.mir/memory.db` | absent | `src/checkpoint.rs` `fn policy` | [built] `fn pre_compact`; `src/project_policy.rs` `fn recovery_conflict` |
| `session_end` | `handoff` | `refresh`, `preserve` | `refresh` | `src/checkpoint.rs` `fn policy` | [built] `fn session_end` |
| `post_edit_check` | `credential_detail` | `first_three`, `presence` | `first_three` | `src/post_edit_check.rs` | [built] `fn post_edit_check` |
| `post_edit_memory_sync` | `scope` | `native`, `adr_markdown` | `native` | `src/post_edit_memory_sync.rs` `fn policy` | [built] `fn post_edit_memory_sync` |
| `post_edit_memory_sync` | `fact_scope` | `off`, `adr_markdown`, `decisions_markdown` | `off` | `src/post_edit_memory_sync.rs` `fn policy` | [built] `fn post_edit_memory_sync` |
| `merge_gate` | `mode` | `off`, `pr_gate` | `off` | `src/pre_merge_gate.rs` `fn policy` | [built] `fn merge_gate` |
| `merge_gate` | `missing_sanitize_list` | `warn`, `silent` | `warn` | `src/pre_merge_gate.rs` `fn policy` | [built] `fn merge_gate` |
| `delegation` | `mode` | `force_codex`, `force_claude`, `select`, `per_project`, `unrestricted`, `user_command_priority` | absent: the account-wide mode | `src/delegation_policy.rs` | [built] `fn delegation` |
| `memory_write` | `arguments` | `strict` | absent: no check | `src/mir_cli/memory/fact.rs` `fn check_insert` | [built] `fn memory_write` |
| `plan_cursor` | `section` | `first`, `first_open`, `active`, `marked` | `first` | `src/mir_cli/loop.rs` `fn section_choice` | [built] `fn plan_cursor` |
| `context_pull` | `max_query_bytes`, `max_results`, `max_answer_bytes` | a count: a whole number of at least 1, as a string without sign or leading zero | absent: no limit of the project | `src/mir_cli/context/limits.rs` `fn read` | [built] `fn context_pull` |
| `context_pull` | `fail_when_only_outdated` | `false`, `true` | `false` | `src/mir_cli/context/limits.rs` `fn read` | [built] `fn context_pull` |
| `context_pull` | `facts` | `all`, `linked_documents` | `all` | `src/mir_cli/context/limits.rs` `fn read` | [built] `fn context_pull` |
| `documents` | `check_paths`, `memory_map_exclude` | a list of project-relative paths; each as `stop_directory`, a `/` at the end is allowed | absent: no path | `src/mir_cli/check_docs.rs` `fn settings` | [built] `fn documents` |
| `closing_check` | `mode` | `continue`, `notice`, `off` | the account's value, else `continue` | `src/closing_check.rs` `fn settings` | [built] `fn closing_check` |
| `closing_check` | `files` | a JSON number from 1 to 10000 | the account's value, else 10 | `src/closing_check.rs` `fn settings` | [built] `fn closing_check` |

Defaults live only in the catalogue table. [built] `src/settings_catalog.rs` `const POLICY`. The planner and
`checkpoint` `fn policy` share the `recovery_file` rule. The planner also refuses `policy-invalid` (reason
`recovery_file conflicts with the invocation log`) a recovery file that, after ASCII lowercase folding and compared by
path components, is `.mir/runtime/hook-invocations.jsonl`, lies under it, or is a folder that holds it (`.mir`,
`.mir/runtime`); a sibling such as `.mir/runtime/recovery.md` is accepted. With the reason `recovery_file is in the
repository or on the memory` it refuses a path with a `.git` component and one that begins with `.mir/memory.db`. The
job accepts these values when it reads the policy and refuses only when it writes, by the same function; there it also
refuses to replace a file that is not one snapshot block. [built] `src/project_policy.rs` `fn recovery_conflict`,
`src/init_plan/policy.rs` `fn pre_compact`, `src/checkpoint.rs` `fn write_recovery`; `tests/init_policy.rs`
`recovery_file_on_the_invocation_log_refused`, `recovery_file_in_the_repository_or_on_the_memory_refused`

### 4.4 Kind record `harness/project-kind.json`

Writer: `mir-init --kind`, only when absent, before the declaration write, as `{"schema_version":1,"kind":"<id>"}` plus
LF. Reader: the planner (plan reader). [built] `src/init_plan/kind.rs` `fn plan_kind`, `fn recorded`

| Field | Type | Required | Allowed values | Meaning | Tag |
|---|---|---|---|---|---|
| `schema_version` | integer | yes | `1` | Form | [built] `fn recorded` |
| `kind` | string | yes | nonempty, `[a-z0-9-]` only | The kind chosen first | [built] `fn recorded` |

No other member. A record that cannot be read or has another form is `unreadable` and is never rewritten; with `--kind`
it refuses `kind-record-unreadable` unless the run is the record-only step. A recorded kind other than `--kind` refuses
`kind-differs`. [built] `fn plan_kind`. The record accepts ids the kind file rule refuses (a leading digit or hyphen,
any length). [built] compare `fn recorded` with `src/repo_kind.rs` `fn valid_id`

### 4.5 Kind files `config/repo-kinds/<id>.json`

Shipped; embedded at build time in stem order by `build.rs`; read only while planning. Five files: `app`,
`consultation`, `documents`, `operations`, `pipeline`. A file that fails validation is left out of the list at run time
without a message; only `test every_shipped_kind_validates` (`tests/repo_kind.rs`) catches it. No size limit. [built]
`build.rs`; `src/repo_kind.rs` `fn all`, `fn validate`

| Field | Type | Required | Allowed values | Meaning | Tag |
|---|---|---|---|---|---|
| `schema_version` | integer | yes | `1` | Form | [built] `fn validate` |
| `id` | string | yes | `^[a-z][a-z0-9-]{1,31}$`, equal to the file stem | Kind name for `--kind` | [built] `fn validate`, `fn valid_id` |
| `label` | string | yes | any | Display name; no reader in the init path | [built] `struct RepoKind` |
| `capability_profile` | string | yes | `code_app`, `hybrid_pipeline`, `infra_runtime`, `content_workspace` | Profile pack; no reader in the init path | [built] `fn validate`; `src/mir_cli/bootstrap_authored_text.rs` `const PROFILE_CHOICES` |
| `plugins` | array of strings | yes | sorted, unique, names of the shipped marketplace, must hold `mir-lifecycle-hooks` | Plugins the switches turn on; every other shipped plugin is switched off | [built] `fn validate`; `src/init_plan/kind_claude.rs` `fn plan_switches` |
| `mcp_tools_off` | array of strings | yes | unique, from `ontology_validate`, `ontology_lookup`, `ontology_impact`, `handoff_pins`, `relations_query` | Validated; nothing applies it | [built] `fn validate`, `const MCP_TOOLS` |
| `except` | array of strings | yes | unique plugin job names, never `pre-tool-use`, fewer than nine | Exceptions of a new declaration when no `--except` is given and no declaration exists | [built] `fn validate`; `src/init_plan/kind.rs` `fn except` |
| `policy` | object of objects | yes | must pass the plan's policy table | Validated; nothing writes it | [built] `fn validate`, `fn policy_allowed` |

All five shipped kinds have empty `except`, `mcp_tools_off` and `policy`. [built] `config/repo-kinds/*.json`. A kind
writes its `policy` only where no policy file exists. [planned] The guide says a kind writes no policy file, and
`fn plan_kind` marks the policy write as a later extension point. The per-tool MCP key, and so any use of
`mcp_tools_off`, is [open]: decided by the live checks, then the maintainers.

### 4.6 Settings catalogue `references/settings-catalog.json`

In `plugins/mir-lifecycle-hooks/skills/runtime-continuity/`, read by agents; bytes equal `fn render`
(`test shipped_catalog_matches_render`, `tests/settings_catalog.rs`). [built] `src/settings_catalog.rs` `fn render`

| Member | Content | Tag |
|---|---|---|
| `schema` | `mir.settings-catalog@1` | [built] `fn render` |
| `files` | `jobs` `harness/project-hooks.json`, `policy` `harness/project-policy.json`, `deny_list` `.ai-harness/deny-list.yaml`, `requests` `harness/requests.jsonl` | [built] `fn render` |
| `settings` | one row per line: 12 job rows, 23 policy rows, 2 deny-list rows | [built] `fn render` |
| `not_selectable` | `["plugins and skills (account scope)"]` | [built] `fn render` |

| Row kind | Members (null members left out) | Classes | Tag |
|---|---|---|---|
| `job`, `side-job` | `id` `job:<name>`, `kind`, `event`, `default` `served`, `set` `except`, `agent`, `effect` | `never` for `pre-tool-use`, `confirm` for the other twelve | [built] `fn render`, `const JOBS` |
| `policy` | `id` `policy:<family>.<key>`, `kind`, `family`, `key`, `values` (`"path"`, `"paths"`, `"count"`, `"number"` or a list), `default`, `loosens`, `agent`, `effect` | `confirm` when `loosens` is set (`stop_audit.review` off, `pre_compact.handoff` preserve, `merge_gate.mode` off, `merge_gate.missing_sanitize_list` silent, `delegation.mode` every mode but `force_codex`, `context_pull.facts` all, `closing_check.mode` off), else `apply` | [built] `fn render`, `const POLICY` |
| `deny-list` | add row: `id`, `kind`, `fields`, `severity`, `agent`, `effect`; remove row: `id`, `kind`, `agent`, `effect` | `confirm` to add, `never` to remove or downgrade | [built] `fn render` |

Totals: 18 `apply`, 17 `confirm`, 2 `never`. [built] `const JOBS`, `const POLICY`, `fn render`

### 4.7 Central receipt `.mir/bootstrap-receipt.json`

Writer: `central_receipt::issue`, called by `mir-init apply` (may replace an adoption receipt whose manifest is gone),
the guard before the bootstrap gate (when absent, or central but not ready for this root, or its recorded facts no
longer hold, and the declaration serves the guard and no manifest exists), and the `session-start` side job (when the
declaration serves it and the guard; records the runtime). Readers: the bootstrap gate (the code also calls it the
receipt gate: `src/init_plan/receipt.rs` `fn add_notes`), the guard's reissue check, the planner (channel
`central-receipt`), `post-edit-memory-sync`. [built] `src/central_receipt.rs` `fn issue_with_console`;
`src/pre_tool_use.rs` `fn issue_central_receipt`; `src/project_hooks.rs` `fn main`; `src/bootstrap_state.rs`
`fn central`; `src/init_plan.rs` `fn plan_with_options`; `src/post_edit_memory_sync.rs` `fn sync`

Write rules: not when `.mir` is a link (`linked-mir`), an adoption manifest entry exists (`adoption-manifest`), the plan
without options for this host is not converted (`not-converted`), the declaration does not serve the guard
(`guard-excepted`), or an existing receipt is not a regular JSON object of at most 1 MiB, or is another mode for this
root (`foreign-receipt`). Staged as `.mir/.bootstrap-receipt-<pid>.tmp`, mode 0644, synced, re-read and renamed; the
same bytes give `unchanged`. Members are sorted by key and carry no time. [built] `src/central_receipt.rs`
`fn issue_with_console`, `fn write`

| Field | Type | Required | Values | Meaning | Bootstrap gate compares | Tag |
|---|---|---|---|---|---|---|
| `schema_version` | integer | yes | `1` | Form | yes | [built] `fn issue_with_console`; `src/bootstrap_state.rs` `fn central` |
| `mode` | string | yes | `central_form` | Receipt mode | selects the central branch when no manifest exists | [built] `fn issue_with_console`; `fn evaluate` |
| `status` | string | yes | `ready` | State | must be `ready` | [built] `fn evaluate` |
| `project_root` | string | yes | resolved target path | Root the receipt names | equals the resolved root | [built] `fn central` |
| `declaration` | object | yes | `{"path":"harness/project-hooks.json","sha256":<hex>}` | Declaration fact | digest equal and the live declaration serves the guard | [built] `fn central_facts_hold` |
| `policy` | object or null | yes | `{"path":"harness/project-policy.json","sha256":<hex>}`, null when absent | Policy fact | digest equal; null requires no policy entry; a missing member fails | [built] `fn central_facts_hold` |
| `plugin` | object or null | yes | `{"commit":<string>,"package_sha256":<string>}` from `<capability home>/active.json` (`commit`, `materialized_plugins.mir-lifecycle-hooks`); null without a console or record | Installed plugin release | no | [built] `fn issue_with_console` |
| `console` | object or null | yes | `{"executable":<path>,"sha256":<hex>}` | Account console | no | [built] `fn issue_with_console` |
| `observed` | object | yes | runtime name to plugin commit; only entries equal to the current commit are kept, for the same root | Runtimes seen with this commit | no | [built] `fn issue_with_console` |

The planner reads `plugin.commit` as channel revision; `post-edit-memory-sync` runs the live account console only when
`console.executable` names it. [built] `src/init_plan.rs` `fn plan_with_options`; `src/post_edit_memory_sync.rs`
`fn sync`. No reader uses `observed`. The runtime label (`claude` or `codex`) is the CLI whose plugin cache holds the
running program; a program elsewhere, and every program on Windows, records no runtime. [built]
`src/guard_record_facts.rs` `fn own_cli`

### 4.8 Guard digest index and the caller's extra index

Public index: `data/guard-digests.tsv`, embedded, 70 rows over 8 paths (`.claude/hooks/pre-tool-use.sh`,
`pre-commit-verification.sh`, `tdd-guard.sh`, four `_lib` files, `lib/code-path-config.py`). Row: `path<TAB>sha256` per
line. [built] `src/init_plan/guard_copy.rs` `const PUBLIC`; `data/guard-digests.tsv`;
`test guard_index_rows_are_sorted_unique_and_well_formed` (`tests/init_guard_digests.rs`)

Caller's extra index: `mir-init --guard-index <file>`, at most once. File rules: regular file, a link refused, at most
1,048,576 bytes, else usage error 2. Content rules: UTF-8, empty or ending in LF, every row `path<TAB>` 64 lowercase hex
digits, the path one the public index covers; duplicates and order are not checked. Any other content refuses the whole
plan `guard-index-invalid` on every route. [built] `src/mir_init.rs` `fn read_guard_index`;
`src/init_plan/guard_copy.rs` `fn extra_index`

Use: a guard script or helper whose bytes either index holds is deleted; a helper named by a caller that stays, or by a
kept helper, stays (`guard-helper-kept`); while the guard script goes any other helper refuses `copy-changed`. Callers:
the places the reference scan walks (except `tests`), files directly in `.claude/hooks`, `.claude/hooks/_lib` and `.claude/hooks/lib`,
non-sample `.git/hooks` files, `.husky` and `scripts` to depth 8, a top-level `Makefile`, and the three settings
documents as the plan leaves them. Reaching 2,000 listed files, a candidate over 1,048,576 bytes, an unreadable folder,
entry or file, or a candidate the search cannot follow (a link, a linked folder, `.git` as a file, a folder past the
depth bound of an executable walk) keeps every helper. [built] `src/init_plan/guard_copy.rs` `fn plan_delete`,
`fn plan_helpers`, `fn callers`, `const CALLERS`, `const SCRIPTS_DEPTH`, `const CALLER_LIMIT`. The helper pass and the
folder prunes also run when the guard is served and its script is absent; a helper neither index holds is then
the project's own and stays. On the Kit routes, a guard script that stays keeps every Kit helper copy it names, and in
turn each one a kept helper names. [built] `fn plan_copy`, `fn keep_sourced`; tests
`tests/init_guard_copy.rs` `helper_callers_searched_beyond_the_hook_folders`, `helpers_left_after_guard_delete_go_on_rerun`

The tool checks only the form and the covered path of the extra index, not where its rows come from. [built]
`fn extra_index`. The caller's extra index holds only bytes the caller itself shipped, never rows from backups of a
project's own guard. [planned]

### 4.9 Kit record `harness/project-agent-kit.json`

Writer: `mir-init apply` on the Kit routes (rewrite to form 5). Reader: the planner. At most 1,048,576 bytes; UTF-8;
must re-emit byte for byte with two-space indentation, else `format`; no duplicate key in the record, `provider`,
`common_harness`, `paths` or `commands`. Refusal detail values: `size`, `utf8`, `json`, `duplicate-key <scope>`,
`format`, `content <member>`, `version`. [built] `src/init_plan/kit_record.rs` `fn read`, `const MAX_RECORD_BYTES`;
`src/init_plan/convert.rs` `fn record_detail`

| Field | Type | Values | Meaning | Tag |
|---|---|---|---|---|
| `schema_version` | integer | `3` local, `4` central, `5` account (or partial when local hook members remain) | Form | [built] `fn read` |
| `provider.revision` | string | required for forms 3 and 4 and for a partial record that keeps its own wrapper; absent otherwise | Pinned provider revision | [built] `fn read` |
| `provider.console_delivery` | string | `account` for forms 5 and partial, `project` for a partial record with its own wrapper, absent for 3 and 4 | Where the console comes from | [built] `fn read` |
| `common_harness.delivery` | string | absent in form 3; `plugin` after either rewrite (account or partial) | Lifecycle delivery | [built] `fn check_partial`, `fn rewrite_hooks`, `fn rewrite_partial` |
| `common_harness.paths.lifecycle_sources` | array | the seven stock sources (form 3), `["harness/project-hooks.json"]` (account), the declaration and `harness/local-hooks.json` (partial) | Lifecycle inputs | [built] `fn rewrite_hooks`, `fn rewrite_partial` |
| `common_harness.paths.generated_hooks` | array | `.claude/settings.json`, `.codex/hooks.json`; removed in the account form | Rendered documents | [built] `fn rewrite_hooks` |
| `common_harness.commands.hook_render`, `hook_parity` | arrays | stock commands; with `--definition harness/local-hooks.json` in the partial form; removed in the account form | Renderer calls | [built] `fn rewrite_partial`, `fn rewrite_hooks` |

Other members are kept in place. [built] `struct Object`. Related writes on the Kit routes: the account wrapper
`scripts/mir.sh` (before the record), the declaration, `harness/local-hooks.json` (partial route, the legacy
definition's bytes), deletes of indexed copies and renderings, then, for a served guard, guard registration edits in a
rendered document the route keeps and guard and helper deletes, all after the declaration write, then prunes. [built]
`src/init_plan/convert.rs` `fn plan_kit_conversion`, `fn plan_partial_kit`, `fn plan_kit_guard`. On the opt-in route the planner writes `harness/project-hooks.json`
and, when absent, `.gitignore` with `.mir/`. [built] `fn plan_opt_in`

### 4.10 Plugin switch files

| File | Member written | Key | Value | Limits and refusals | Tag |
|---|---|---|---|---|---|
| `.claude/settings.json` | `enabledPlugins` object, members inserted after its opening brace, other bytes kept | `<plugin>@<marketplace name>` for every plugin of `.claude-plugin/marketplace.json` | `true` for the kind's plugins, else `false` | plan reader; not a JSON object, member not an object or edited bytes not proven: `kind-settings-unreadable`; `scripts/render-hook-configs.py` kept and a key to insert: `kind-settings-rendered` | [built] `src/init_plan/kind_claude.rs` `fn plan_switches`, `fn switches` |
| `.codex/config.toml` | appended `[plugins."<key>"]` tables, one blank line before each | same keys | `enabled = true` or `false` | plan reader; not UTF-8 or not TOML, or result does not parse: `kind-settings-invalid`; first line `# GENERATED FILE` (after a byte order mark) or a derivative generator script present, with a missing switch and no readable marked generator: `kind-settings-generated` | [built] `src/init_plan/kind_codex.rs` `fn plan_switches` |

A key already present is kept and listed `kind-skipped`. A derivative generator declares switch support with the whole
line `# mir:codex-plugin-switches=1`, allowing surrounding whitespace. The bounded plan reader must read the generator
without following links. With a missing Codex switch, the marked generator owns the entire config, even when it has
yet to create it. The plan leaves that path to the generator and lists it for regeneration after apply.

Switch writes are planned only when no declaration exists, when the Kit
conversion writes over the legacy definition, or with `--switch-plugins`; a missing `.claude` or `.codex` folder gets
`mkdir`, and its prune is dropped. [built] `src/init_plan/kind.rs` `fn plan_kind`; `kind_claude.rs`, `kind_codex.rs`
`fn plan_switches`. Where the conversion also changes `.claude/settings.json`: on the opt-in route (adoption shares it)
the document is written twice, first before the declaration with only the switches added (pre-image: the document's
digest), then after the declaration with the conversion's edit plus the switches (pre-image: the first write's
digest); on the stock Kit route the conversion's delete of the indexed rendering becomes one fresh switches-only write
before the declaration (pre-image: the delete's digest); on the Kit route keeping compact scripts a kept rendering that
already holds every switch key is left untouched. [built] `kind_claude.rs` `fn plan_switches`; tests
`composes_with_registration_removal`, `stock_kit_conversion_with_kind_writes_fresh_settings` in
`tests/init_kind_claude.rs` (the untouched rendering: traced, no test). The planner also reads `.claude/settings.json`, `.claude/settings.local.json` and
`.codex/hooks.json` for guard and job registrations. [built] `src/init_plan.rs` `fn local_guard_registrations`,
`fn duplicate_delivery`

### 4.11 Invocation log `.mir/runtime/hook-invocations.jsonl`

One JSON line per entry, appended by two kinds of writers. [built] `src/invocation_log.rs`; `tests/invocation_log.rs`

| Line | Writers | Form |
|---|---|---|
| hook call | the guard, the compact jobs, `project-hooks invocation-log` | `{"ts":"<UTC seconds>Z","kind":"hook","name":<string>,"exit_code":<int>,"duration_ms":<int>}`; the guard adds `"use":[...]` and then `"reason":"<id>"` where they apply |
| report | `mir problem` | `{"ts":"<UTC seconds>Z","kind":"problem","class":"<class>","text":"<sentence>"}` |

- `reason` stands in each line of the guard with exit code 2: one fixed word per rule, `[a-z0-9-]`, at most 40
  characters. The policy writes `rm-target`, `force-push`, `bypass-flag`, `history-rewrite`, `piped-install`,
  `admin-rights`, `codex-exec`, `bash-screening`, `pre-commit`, `deny-list`, `deny-list-pattern`,
  `deny-list-unreadable`, `path-external`, `path-secret`, `path-protected` (Git internal state), `path-inspection`,
  `safety-pattern`, `payload`, `tool-contract` and `plan-cursor`. Its refusal ends with a line on stderr that names
  `mir problem --last-refusal`. A refusal of the bootstrap gate is `bootstrap-gate`; it is written only where the
  declaration serves the guard and `.mir`, `.mir/runtime` and the log are no links. A refusal before the guard (the
  delegation check, an unreadable event) writes no line. [built] `src/pre_tool_use.rs` `fn block`, `fn run_for_project`
- `use` names the Mir functions of the call, each once, in order, at most eight: `mir:<subcommand>` for a Bash command
  that runs `mir` with a known subcommand, `skill:<name>` for a skill of a plugin `mir-*`, `mcp:<tool>` for a tool of
  `mir-mcp`. Without one the key is absent. [built] `src/mir_use.rs` `fn of_call`
- `mir problem --about <subject> "<sentence>"` writes the class `report:<subject>`; the subject is lower-cased and has 1
  to 60 of `a-z 0-9 . _ : -`. `mir problem --last-refusal "<why>"` writes `refusal:<reason>` with the newest `reason` in
  the last 256 KiB of the log, or of the older log when the log has none. Control characters and line breaks of the
  sentence become spaces, and it is cut to 300 characters. Status 0 recorded, 1 no project, no real `.mir`, a link on
  the way or no refusal, 2 usage. The project is `CLAUDE_PROJECT_DIR`, else the Git root. [built]
  `src/mir_cli/problem.rs` `fn record`
- No line holds a command, a path, an argument, a file name or a prompt. The sentence of a report is the only free text.
- A log of more than 4 MiB becomes `.mir/runtime/hook-invocations.1.jsonl` before the next line and replaces the older
  one. A line or a rename that fails changes no answer of a hook. [built] `fn append`, `fn start_anew`
- `create_dir_all` follows links for the guard's policy lines and direct jobs. `mir problem`, the bootstrap gate's line
  and plugin delivery of the compact jobs refuse a link at `.mir`, `.mir/runtime` or the file. [built] `fn path_error`;
  `src/project_hooks.rs` `fn plugin_write_path_error`
- Readers: a central job, outside this repository; `mir problem --last-refusal`; and the first lines of a session, which
  name the classes that the project itself reported at least twice in 14 days, with their count, at most five. The
  sentence of a report is never shown. [built] `fn repeated_problems`; `src/runtime_continuity.rs`

- Beside the log, `.mir/runtime/closing-check/<SHA-256 of the session>.json` holds what one session compares with:
  `{"head":<commit or null>,"start":<UTC seconds>,"dirty":{"<path>":"<size>:<time>"}}`. It is written whole, at most
  8 MiB, and never through a link at `.mir`, `.mir/runtime` or the folder. [built] `src/closing_check.rs` `fn store`,
  `fn state_file`, `fn drop_old`; `tests/closing_check.rs`

### 4.12 Request lines `harness/requests.jsonl`

An agent appends a line for a `never` or uncovered request; no code here reads or writes it. [built] `fn render`. The
shipped `references/project-settings.md` ("Request line") fixes one JSON object per line, UTF-8, LF, the file at most
64 KiB, a line removed once applied or declined. [built] The Harness fleet observer counts valid and
invalid lines in `native/mir-hooks/src/fleet_observe/measure/harness.rs` (`measure_requests`) [built].
Control-plane disposition of individual requests remains [planned].

| Member | Type | Allowed values | Meaning | Tag |
|---|---|---|---|---|
| `v` | integer | `1` | Record version | [built] project-settings.md |
| `id` | string | the date and a short slug, unique in the file | Request name | [built] project-settings.md |
| `kind` | string | `reduce`, `improve`, `extend` | Direction of the request | [built] project-settings.md |
| `want` | string | at most 500 characters | The person's words | [built] project-settings.md |
| `nearest` | string or null | a catalogue `id`, or `null` | Closest setting | [built] project-settings.md |
| `gap` | string | at most 300 characters | What the nearest setting does not do | [built] project-settings.md |

### 4.13 Files in the account home

| File | Reader | Limit and rules | Fields used | Tag |
|---|---|---|---|---|
| `.local/state/mir/capability-home` under the account home | `account_console::resolve` | `MIR_CAPABILITY_HOME`, when nonempty, replaces it; else every component of `.local/state/mir` a real directory, the record a regular file holding a path of at most 2047 bytes followed by exactly one LF, so at most 2048 bytes; the path absolute, no control byte, no empty, `.` or `..` component | the capability home path; the console is `active/plugins/mir-lifecycle-hooks/bin/mir` below it, a regular executable file under a real `bin` directory | [built] `src/account_console.rs` `fn resolve_with`, `fn valid_home` |
| `.local/state/mir/local-source.json` under the account home | capability manager, native-file readers | absent, or a regular file of the account that nobody else can write; `MIR_LOCAL_SOURCE`, when set, replaces the path; exactly `schema_version` 1 and `copies`, an object from `https://` addresses to absolute paths; an address with a final `/` covers everything below it | the machine's own repository and native files for a published address (ADR-80, amendment 2026-12-24) | [built] `src/mir_core/capabilities/native.rs` `fn local_copy_from`; `src/mir/core/capabilities/native.py` `local_copy` |
| `<capability home>/active.json` | receipt writer | regular file, at most 1,048,576 bytes, JSON | `commit`, `materialized_plugins.mir-lifecycle-hooks` | [built] `src/central_receipt.rs` `fn issue_with_console` |
| `.claude/projects/<slug>/memory/MEMORY.md` under the account home, then a differing `HOME` | `session-start` side job (Codex sessions only) | first home holding it decides; no link below the home; regular file; at most 8192 bytes shown, cut at a UTF-8 boundary, with a truncation line; nothing off Unix | whole text; the slug is the resolved root with every ASCII character outside `[A-Za-z0-9-]` turned into `-`, none for a non-ASCII root | [built] `src/session_start_memory.rs` `fn memory_block`, `fn slug`, `fn render` |

### 4.14 Plan output `mir-init plan --json`

One JSON object on one line, members in this order; `reason`, `route`, `revision`, `conversion` print `null` when
absent, `declared`, `policy`, `kind`, `renew` are left out; write payloads and pre-images are never printed; codes and note kinds
are in `flows-and-invariants.md`. [built] `src/init_plan.rs` `struct InitPlan`, `fn new`; `src/mir_init.rs` `fn run`

| Member | Type | Values | Tag |
|---|---|---|---|
| `schema` | string | `mir.init-plan@1` | [built] `fn new` |
| `case` | string | `empty`, `existing`, `adopted`, `blocked` | [built] `fn new` |
| `reason` | string or null | when blocked: `missing`, `not-a-directory`, `unreadable`, `malformed-marker`, `empty-inside-work-tree` | [built] `fn plan_with_options` |
| `git` | string | `root`, `inside`, `none` | [built] `fn git_state` |
| `route` | string or null | `new-project`, `restructure`, `update`; null when blocked | [built] `fn new` |
| `channels[]` | objects | `channel` (`adoption-manifest`, `adoption-receipt`, `central-receipt`, `greenfield-receipt`, `capability-lock`, `project-agent-kit`, `starter`), `marker` (path), `revision` (string or null), `relation` (`same`, `different`, `unknown`) | [built] `struct Channel`, `fn plan_with_options` |
| `managed[]` | objects | `path`, `state` (`declared`, `central`, `shipped`, `changed`), sorted by path | [built] `struct ManagedCopy`, `fn managed_state` |
| `declared` | object | `jobs[]` of `{job, served}` for the nine plugin jobs, `unknown[]` | [built] `src/plugin_declaration.rs` `struct PluginDeclaration` |
| `policy[]` | objects | `family`, `state` (`valid`, `invalid`, `unknown`) | [built] `src/init_plan/policy.rs` `struct PolicyLine` |
| `kind` | object | `id` (left out when none), `state` (`to-write`, `recorded`, `unreadable`), `defaults[]` of `{path, detail}`, `skipped[]`, `regenerate[]` of paths (lists left out when empty) | [built] `src/init_plan/kind.rs` `struct KindPlan` |
| `attention[]` | objects | `kind` (`duplicate-delivery`), `path`, `event` | [built] `struct Attention`, `fn duplicate_delivery` |
| `conversion` | object or null | `state` (`convertible`, `converted`, `refused`), `operations[]` of `{op, path, sha256}` (`op` `mkdir`, `write`, `delete`, `prune`; `sha256` left out for `mkdir` and `prune`), `refusals[]` of `{code, path, detail}` and `notes[]` of `{kind, path, line, detail}` (each optional member left out when absent); null when blocked | [built] `struct Conversion`, `struct ConversionOperation`, `struct Refusal`, `struct ConversionNote` |
| `renew` | object | only with `--renew`, never for the source repository: `digest` (64 lowercase hex, null unless `convertible`), and paths in `saves[]`, `changed[]`, `unlisted[]`, `unserved[]` | [built] `src/init_plan/renew.rs` `struct RenewReport` |

### 4.15 Guard failure record `pre-tool-guard/<host id>.json`

In folder `pre-tool-guard` under the state root `.local/state/mir` of the account home. Writers: the record writer
(`guard-launcher --mir-record-failure`, one request on stdin from the launcher after a supply failure) and the recheck
(`guard-launcher --mir-reprobe`, reprobe evidence). Readers: the recheck (open launcher rows of its scope) and the
session start, which names an open row of the installed release until a recheck of its latest failure has passed;
nothing calls `mark_exported`, and nothing issues the check of the host that closes a row. The scope's release is
the `commit` of the receipt, or `release_tag` and `source_commit` where an older installer wrote them. [built] `src/guard_record_facts.rs` `fn resolve`; `src/guard_record_writer.rs` `fn run`;
`src/guard_reprobe.rs` `fn select`; `src/guard_supply_state.rs` `fn record_failure_until`, `fn record_reprobe`

Rules: Unix only; folder owned by the account, mode 0700, no link; file regular, one link, owned, mode 0600; exclusive
lock with a bounded wait; staged as `<host id>.json.stage`, synced, renamed; at most 262,144 bytes, keys sorted,
pretty-printed, final LF; at most 32 scopes; unknown members refused. Token: ASCII letters, digits, `.`, `_`, `-`, first
a letter or digit, at most 96 bytes; digest: 64 lowercase hex; commit id: 40 or 64 lowercase hex. [built]
`src/guard_supply_state/storage.rs` `fn directory`, `fn check_file`, `fn save`, `fn encode`, `const LIMIT`;
`src/guard_supply_state.rs` `const SCHEMA`, `const MAX_SCOPES`, `struct Token`

| Object | Members | Tag |
|---|---|---|
| snapshot | `schema` (`mir.pre-tool-guard@1`), `evicted_revision`, `overflow` (latches when capacity stopped a write), `scopes[]` | [built] `struct Snapshot` |
| scope | `host_id`, `account_id`, `key`, `pins`, `latest_check` (`{outcome, utc_ms}` or null), `created_utc_ms`, `revision`, `exported`, `rows[]` | [built] `struct Scope`, `struct Check` |
| `key` | `cli` (`claude`, `codex`), `entry_class` (`clean-settings`), `release_id` (token) | [built] `struct ScopeKey` |
| `pins` | `target`, `cli_version` (tokens), `release_commit` (commit id), `expected_package`, `expected_native`, `registration` (digests), `marker_version` (`v1`) | [built] `struct Pins` |
| row | `class` (`failed_launch`, `hook_ineligible`, `missing_capability`, `plugin_unavailable`, `timeout`), `reason` (`failed_launch`, `hook_skipped`, `hook_untrusted`, `missing_capability`, `plugin_absent`, `plugin_wrong_digest`, `timeout`), `source` (`launcher`, `host_check`, `live_cli_witness`), `first_utc_ms`, `last_utc_ms`, `count`, `open`, `timing_ms`, `stage` (`package`, `registration`, `launch`, `handshake`, `capability`, `worker_exit`, `deadline`, or null), `os_error`, `observed_package`, `observed_native`, `observed_registration`, `observed_marker_version`, `revision`, `latest_reprobe` (`{source, probe}` or null), `closure` (probe or null) | [built] `struct Row`, `struct ReprobeReceipt` |
| probe | `host_id`, `account_id`, `key`, `pins`, `class`, `observation_revision`, `outcome` (`pass`, `fail`, `unknown`), `utc_ms`, `receipt_digest`, the four `observed_*` members | [built] `struct Probe` |

The writer's request: `state_root`, `account_uid`, `host_id`, `account_id`, `lock_wait_ms`, `key`, `pins`, `observation`
(`failure` as `{source, reason}`, `utc_ms`, `timing_ms`, `stage`, `os_error`, the four `observed_*` members, every one
present, `null` included), `budget_ms`; at most 64 KiB; the launcher sends at most 16 KiB and only the reasons
`failed_launch`, `missing_capability`, `timeout`. [built] `src/guard_record_writer.rs` `struct Request`,
`const REQUEST_CAP`, `const OBSERVATION_MEMBERS`; `src/guard_launcher.rs` `fn dispatch`, `const REQUEST_LIMIT`

## 5. Release contents

Release assets per target, from `tools/native_release.py` `BINARIES`: `handoff-packet`, `runtime-continuity`,
`bootstrap-gate`, `runtime-verify`, `executor-query`, `delegation-gate`, `project-hooks`, `mir-init`, `guard-launcher`
(plugin `mir-lifecycle-hooks`) and `mir-mcp` (plugin `mir-mcp`); `mir` only with `--cli-pin`, for the macOS and Linux targets.
Targets: two macOS, two Linux, one Windows. Asset name `<name>-<target>` (`.exe` on Windows), install path `bin/<name>`.
Not release assets: `run-python`, `run-python-launcher`, `runtime-manifest`, `adoption-install`, `user-runtime-install`.
[built] `tools/native_release.py` `BINARIES`, `TARGETS`, `fn filename`

Pinning needs a `native-<12 hex>` prerelease of the given commit, exactly the expected assets, one `SHA256-<target>.txt`
per target, one URL base, matching sizes and digests. [built] `fn pin_release`. With `--built OWNER/REPO` the files are
those this machine built for its own target, the pins name the address that their prerelease would have, and the pins
of the other targets stay. [built] `fn built_release`

The readiness check runs every `command` of a `skills-hooks` plugin's `hooks.json` under `/bin/sh` in a scratch install
with a synthetic event: one double-quoted executable under the plugin root, one `exec`, the warmup, then
`--mir-warmup 0`, `event 0` and the exact payload seen. `commandWindows` is not run or checked. [built]
`scripts/verify_release_readiness.py` `fn _hook_probe`, `fn _run_manifest_hook`, `fn _probe_hooks`. Its test stubs cover
`guard-launcher` (the warmup alone, then `PreToolUse` with a `PreToolUse` event) and the three side jobs (`session-start`
with a `SessionStart` event, `pre-merge-gate` with a `PreToolUse` event, `closing-check` with a `Stop` event). [built] the repository's top-level `tests/`
folder, `test_release_readiness.py` fixture `consumer_candidate`, test `test_consumer_contract_passes_candidate_manifests`

## 6. Where the material is silent or disagrees

- The guide says the bootstrap gate compares no digest; it compares the declaration and policy digests. [built]
  `src/bootstrap_state.rs` `fn central_facts_hold` against `docs/operations/mir-init.md` "Bootstrap receipt".
- The guide's reissue condition omits "recorded facts no longer hold", and its drift row says the memory sync may report
  a changed hash; the sync runs the live console with no digest check. [built] `src/pre_tool_use.rs`
  `fn issue_central_receipt`; `src/post_edit_memory_sync.rs` `fn sync`
- The shipped catalogue lists `session-start` and `pre-merge-gate` as served by default, and this tree's hooks file
  registers both; no release check compares served side jobs with registrations. [built] `src/settings_catalog.rs`
  `fn render`; section 3.3
- A Kit project's legacy definition is not a declaration, but guard selection and the double-guard check decide from
  the declaration the plan will leave, so a legacy definition the route writes over counts as none. [built]
  `src/init_plan.rs` `fn plan_with_options` (`replaced`)
- On the opt-in route `mkdir harness` and the declaration write come before the registration edits, so every applied
  prefix without a kind keeps a guard. [built] `src/init_plan/convert.rs` `fn plan_opt_in`. For the order with
  `--kind` see `flows-and-invariants.md` section 1.2.
