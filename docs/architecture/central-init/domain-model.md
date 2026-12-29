# Central init: domain model

This document names the things the central init path works with: the terms and the one meaning
each has here, the contexts that own a part of the model and what crosses between them, and the
entities (declaration, project policy, kind and kind record, receipt, guard registration, plan)
with their identity, life cycle and the invariants that hold for each one alone. It does not
describe binaries, file formats in full, sequences, refusal handling or tests by scenario, and it
does not hold the invariants that span two units: those are in the sibling documents.

State: Status text reconciled with the code on 2026-12-12 at `610a9c699c18437ca5d66ca7378d6146720dca1a`.

Reading order: this file first, then `components-and-data.md` (binaries, modules, files, field
tables, limits), then `flows-and-invariants.md` (sequences, states, refusal codes, notes, failure
direction, the cross-unit invariants `INV-nn` and the seams `SEAM-nn`), then `scenarios.md`
(behaviour scenarios `SC-nn` and their tests).

Conventions:

- Every normative statement carries a tag. `[built]` gives a code pointer that was read for this
  document; `[planned]` is decided but not in the code read; `[open]` is not decided, with who
  decides and the choices.
- Code pointers are relative to `native/handoff-packet/` unless they start with another top-level
  folder of this repository. `fn` names a function, `test` names a test.
- A test named without a file is in `src/plugin_declaration/tests.rs` (DM-01 to DM-02), `tests/repo_kind.rs`
  (DM-13 to DM-16), `tests/init_kind.rs` (DM-17 to DM-20), `tests/central_receipt_issue.rs`
  (DM-22, DM-26), `tests/bootstrap_central_mode.rs` (DM-25).
- Identifiers given here (`DM-nn`, `CTX-n`, `X-nn`) are stable and never renumbered.

## 1. Terms

### 1.1 Terms and their one meaning

| Term (used here) | Meaning | Code name | Tag |
|---|---|---|---|
| plugin job | One of the nine jobs the account plugin can run for a project: `pre-compact`, `post-compact`, `compact-resume`, `stop-audit`, `stop-failure-audit`, `prompt-submit`, `session-end`, `post-edit-check`, `post-edit-memory-sync`. | `PLUGIN_JOBS` in `src/plugin_declaration.rs` | [built] |
| side job | One of four jobs selected by the same declaration members but outside the nine: `pre-tool-use` (the guard), `session-start`, `pre-merge-gate`, `closing-check`. | `SIDE_JOBS` in `src/plugin_declaration.rs` | [built] |
| served | A job the declaration selects (in `jobs`, or `jobs` is `"all"`) and does not name in `except`. | `JobDelivery.served`, `fn serves`, `fn serves_side` in `src/plugin_declaration.rs` | [built] |
| exception | A job named in the declaration's `except` list, or given with `--except` before a declaration exists; the job is left to the project. | `except` member; the field `PlanOptions.except` in `src/init_plan.rs` | [built] |
| declaration | The file `harness/project-hooks.json` in schema 4 with `"delivery": "plugin"`: which jobs the account plugin serves for this project. | `PluginDeclaration` in `src/plugin_declaration.rs` | [built] |
| central declaration | The shipped declaration bytes that serve every job: `{"schema_version": 4, "delivery": "plugin", "jobs": "all", "except": []}`. | `CENTRAL` in `src/init_plan/convert.rs` (from `recipes/project-agent-kit/central/harness/project-hooks.json`) | [built] |
| delivery | How a job reaches a project. "Account delivery" means the account plugin runs it because the declaration serves it. | declaration member `delivery`; route name "opt-in" in `src/init_plan/convert.rs` `fn plan_opt_in` | [built] |
| project policy | The file `harness/project-policy.json`: per job family, values a central job uses instead of its defaults. | `fn read_family` in `src/project_policy.rs`; `FAMILIES` in `src/init_plan/policy.rs` | [built] |
| family | One top-level object of the project policy, read by one or two jobs (`stop_audit`, `prompt_submit`, `pre_compact`, `session_end`, `post_edit_check`, `post_edit_memory_sync`, `merge_gate`, `closing_check`) or by the delegation check and the executor (`delegation`), by `mir memory insert` (`memory_write`), by `mir loop` (`plan_cursor`), by `mir context pull` (`context_pull`) or by `mir check docs` and `mir memory render` (`documents`). | `FAMILIES` in `src/init_plan/policy.rs` | [built] |
| kind | A repository kind shipped as one file `config/repo-kinds/<id>.json`: the plugins it switches on, the jobs a new declaration leaves to the project, and three more members (section 3.3). | `RepoKind` in `src/repo_kind.rs` | [built] |
| kind record | The file `harness/project-kind.json` that records which kind a repository was set up as. | `RECORD`, `struct Record`, `fn recorded` in `src/init_plan/kind.rs` | [built] |
| plugin switch | One per-repository on or off entry for a shipped plugin: an `enabledPlugins` member `<plugin>@<marketplace>` in `.claude/settings.json`, and a `[plugins."<key>"]` table with `enabled` in `.codex/config.toml`. | `fn switches`, `fn plan_switches` in `src/init_plan/kind_claude.rs` and `src/init_plan/kind_codex.rs` | [built] |
| settings catalogue | The shipped list of every setting a repository can choose for the central jobs, with its class. File: `plugins/mir-lifecycle-hooks/skills/runtime-continuity/references/settings-catalog.json`. | `fn render` in `src/settings_catalog.rs`; test `shipped_catalog_matches_render` in `tests/settings_catalog.rs` | [built] |
| catalogue class | What an agent may do with a catalogue row: `apply` (write on request), `confirm` (show the exact line, write after a yes), `never` (record a request instead). A row that switches a check off is `confirm`; the guard exception and removing or downgrading a deny-list row are `never`. | `agent` member in `fn render`, `src/settings_catalog.rs` | [built] |
| request line | One JSON line in `harness/requests.jsonl` that records a `never` request or one the catalogue does not cover, for the calling control plane to answer. | `files.requests` in `fn render`, `src/settings_catalog.rs`; line format only in `references/project-settings.md`; see X-08 for the reader | [built] for the path and counting; [planned] for control-plane disposition |
| conversion | The ordered file operations that move one target to the central form, with their refusals and notes. | `Conversion` in `src/init_plan.rs` | [built] |
| route | Which conversion applies: opt-in (no Kit record), stock Kit conversion, or the Kit route that keeps the compact scripts. | `fn convert`, `fn plan_opt_in`, `fn plan_kit_conversion`, `fn plan_partial_kit` in `src/init_plan/convert.rs` | [built] |
| plan | The result of one planning run over one target: case, channels, managed copies, declaration view, policy lines, kind, attention entries and the conversion. Never stored. | `InitPlan`, `fn plan_with_options` in `src/init_plan.rs` | [built] |
| operation | One step of a conversion: `mkdir`, `write`, `delete` or `prune`, with a path and, where it applies, the digest of the new or present bytes. | `ConversionOperation` in `src/init_plan.rs` | [built] |
| refusal | A reason the conversion cannot run: a code, an optional path and an optional detail. Any refusal empties the operation list. | `Refusal` in `src/init_plan.rs` | [built] |
| attention entry | A finding about the current files that does not stop the plan: `kind`, `path`, `event` (today only `duplicate-delivery`). | `Attention`, `fn duplicate_delivery` in `src/init_plan.rs` | [built] |
| note | A finding attached to the conversion that leaves it eligible to run: `kind`, optional `path`, `line`, `detail`. | `ConversionNote` in `src/init_plan.rs` | [built] |
| receipt | The local file `.mir/bootstrap-receipt.json` that the bootstrap gate reads. Three forms exist: adoption, greenfield, and the central form. | `RECEIPT` in `src/init_plan.rs` and `src/central_receipt.rs` | [built] |
| central receipt | The receipt of a converted project, issued by one writer (its `mode` value is in section 3.4). | `fn issue_with_console` in `src/central_receipt.rs` | [built] |
| bootstrap gate | The check that reads the receipt before tool calls and blocks while the state is not `ready`. The code also calls it the receipt gate. | `fn evaluate`, `fn central` in `src/bootstrap_state.rs`; the name "receipt gate" in the comment of `fn add_notes`, `src/init_plan/receipt.rs` | [built] |
| guard | The `pre-tool-use` side job: checks commands and file writes against the deny-list. Run by the account plugin through the guard launcher, or by a project's own script. | `fn admit_root` in `src/plugin_pre_tool_entry.rs`; `GUARD` in `src/init_plan/registrations.rs` | [built] |
| local guard | The project's own script `.claude/hooks/pre-tool-use.sh` and the registrations that run it. | `GUARD_SCRIPT` in `src/init_plan.rs` | [built] |
| guard copy | A local guard script or one of its helpers whose bytes equal a version listed in a digest index, so the conversion may delete it. | `fn plan_delete`, `fn plan_helpers` in `src/init_plan/guard_copy.rs` | [built] |
| digest index | A `path<TAB>sha256` list of bytes this repository shipped. Four are built in: the public guard index `data/guard-digests.tsv`, the Kit index `data/kit-digests.tsv`, the adoption index `data/adoption-hook-digests.tsv` and the Kit renderings `data/kit-renderings.tsv`. | `PUBLIC` in `src/init_plan/guard_copy.rs`; `KIT_DIGESTS` in `src/init_plan.rs`; `ADOPTION_DIGESTS`, `RENDERINGS` in `src/init_plan/convert.rs` | [built] |
| the caller's extra index | A guard digest index the caller supplies with `--guard-index`: rows only for paths the public guard index covers. | `fn extra_index` in `src/init_plan/guard_copy.rs` | [built] |
| launcher | The `guard-launcher` binary: admits the project, then supervises the sibling guard worker for one event. | `fn supervise`, `fn run_cli` in `src/guard_launcher.rs` | [built] |
| registration | One entry in a hook document that runs a command on an event. | (no single type) `src/init_plan/registrations.rs` | [built] |
| plugin registration | A registration in the account plugin's `plugins/mir-lifecycle-hooks/hooks/hooks.json`. | that file | [built] |
| local registration | A registration in a project's own `.claude/settings.json`, `.claude/settings.local.json` or `.codex/hooks.json`. | `DELIVERY_SETTINGS` in `src/init_plan.rs` | [built] |
| published registration | A local registration of the guard in one of the command forms that an earlier shipped template wrote. | `fn published_guard_registered`, `CLAUDE_GUARD_COMMANDS`, `CODEX_GUARD_COMMANDS` in `src/init_plan/registrations.rs` | [built] |
| account console | The executable `mir` at `<capability home>/active/plugins/mir-lifecycle-hooks/bin/mir`. | `fn resolve`, `fn resolve_with` in `src/account_console.rs` | [built] |
| capability home | The account folder of the installed Mir release: a nonempty `MIR_CAPABILITY_HOME`, else the path recorded in `<account home>/.local/state/mir/capability-home`. It holds `active/` and the release record `active.json`. | `fn resolve_from_process`, `fn resolve_with` in `src/account_console.rs`; `active.json` read in `fn issue_with_console`, `src/central_receipt.rs` | [built] |
| wrapper | The project file `scripts/mir.sh` that starts a console. Stock form: pinned to a revision; account form: runs the account console. | `STOCK_WRAPPER`, `ACCOUNT_WRAPPER` in `src/init_plan/convert.rs` | [built] |
| Kit record | The file `harness/project-agent-kit.json` of a Project Agent Kit project. Forms by `schema_version`: 3 local, 4 central, 5 account, and 5 partial (the project keeps its compact scripts). | `KitRecord`, `Form` in `src/init_plan/kit_record.rs` | [built] |
| runtime | The CLI a session runs in, `claude` or `codex`, as recorded in the receipt's `observed` member. | `runtime` argument of `fn issue_with_console`, `src/central_receipt.rs`; set in `src/project_hooks.rs` (session-start branch) | [built] |

### 1.2 Two words for one thing

| Words found | Where | Word these documents use |
|---|---|---|
| "account delivery", "opt-in", "the account-delivery opt-in" | guide `docs/operations/mir-init.md`; `fn plan_opt_in` | opt-in route |
| "a Kit project that keeps its compact scripts", "partial Kit", form 5 partial | guide; `Form::Partial`, `fn plan_partial_kit` | partial Kit route |
| "receipt gate", "bootstrap gate" | comment of `fn add_notes`, `src/init_plan/receipt.rs`; `src/bootstrap_state.rs` | bootstrap gate |
| "console", "account console" | guide; `src/account_console.rs` | account console (and "wrapper" for `scripts/mir.sh`) |
| "kind-default", "defaults" | plan text; `KindPlan.defaults` | kind defaults |
| "the caller's extra index", "extra guard index", `--guard-index` file | guide; doc comment of `PlanOptions.extra_index`, `src/init_plan.rs`; `fn extra_index` | the caller's extra index |

### 1.3 One word for several things

| Word | Meanings found | Rule in these documents |
|---|---|---|
| central | the central declaration bytes; Kit record form 4 (`Form::Central`); the central receipt; the managed state `central`; "central jobs" (the jobs the plugin serves) | Always qualified: "central declaration", "Kit form 4", "central receipt", "managed state `central`". |
| kind | repository kind; `kind` member of an attention entry, a note and a catalogue row (`job`, `side-job`, `policy`, `deny-list`); `kind` of a request line (`reduce`, `improve`, `extend`) | "kind" alone means repository kind; the members are named with code font. |
| unknown | in the declaration view, `unknown` holds every name outside the nine plugin jobs, so side-job names such as `pre-tool-use` appear there and print as `declared-unknown:` ([built] `fn parse`, `src/plugin_declaration.rs`; `fn render_text`, `src/init_plan.rs`); the guide says unknown names have no effect on delivery, which is false for side-job names | "unknown name" means a name that is neither a plugin job nor a side job. |
| published | published versions of the guard script (public guard index); published guard registration forms; the plugin's own registrations | "published version" for bytes, "published registration" for command forms, "plugin registration" for the hooks file. |
| state | conversion state (`convertible`, `converted`, `refused`); managed state; kind state (`to-write`, `recorded`, `unreadable`); receipt `status`; bootstrap gate state (`missing`, `invalid`, `ready`, others) | Always qualified by its owner. |
| gate | bootstrap gate; pre-merge gate (side job); the stop review gate (`MIR_REVIEW_GATE`) | Always qualified. |
| launcher | the `guard-launcher` binary; the Windows hook launcher `hooks/windows_hook.py` that every `commandWindows` entry calls | "launcher" alone means `guard-launcher`; the other is "Windows hook launcher". |
| delivery | declaration member `delivery` (`plugin`); Kit record `common_harness.delivery`; `provider.console_delivery` (`account`, `project`); "duplicate delivery" | Qualified by the member name. |
| runtime | the session CLI (`claude`, `codex`); the folder `.mir/runtime/`; the plugin skill `runtime-continuity` | "runtime" alone means the session CLI. |
| attention note | Not a code name. The code has two types: the attention entry (about current files, `Attention`) and the note (attached to the conversion, `ConversionNote`), both in `src/init_plan.rs`. | The two are kept apart. |

### 1.4 Fixed terms for all four documents

| Use | Never | Meaning |
|---|---|---|
| launcher | (for anything else) | the `guard-launcher` binary |
| the Windows hook launcher | "the launcher", "Windows launcher" | the Python file `windows_hook.py` that every `commandWindows` entry calls |
| the caller's extra index | "extra guard index" | the guard digest index the calling control plane supplies with `--guard-index` |
| the central receipt | other names | the receipt of a converted project; the mode value `central_form` is named only where the `mode` field is described |
| the bootstrap gate | "receipt gate" | the check that reads the receipt; the code also calls it the receipt gate (`src/init_plan/receipt.rs`) |

## 2. Contexts

### 2.1 Contexts and what each owns

| Id | Context | Owns | Lives in |
|---|---|---|---|
| CTX-1 | supply | the plugins and their hooks files, the binaries, the kind files, the settings catalogue, the digest indexes, the central declaration and the account wrapper | this repository and its releases |
| CTX-2 | account | the capability home, the release record `active.json`, the account console, the installed plugins at account scope | one host account |
| CTX-3 | consumer repository | the declaration, the project policy, the kind record, the plugin switches, the Kit record and wrapper when present, the local registrations, the receipt, the request lines | one Git work tree |
| CTX-4 | calling control plane | the caller's extra index, the choice of kind for each repository, the answer to request lines | outside this repository |

### 2.2 What crosses between them

| Id | Artifact | Direction | Who may write it | Reader in this repository | Tag |
|---|---|---|---|---|---|
| X-01 | kind files, central declaration, account wrapper, digest indexes | CTX-1 into the `mir-init` binary (embedded at build) | this repository only | `src/repo_kind.rs` (`FILES` from `build.rs`), `src/init_plan/convert.rs`, `src/init_plan/guard_copy.rs` | [built] |
| X-02 | plugins, binaries and hooks files | CTX-1 to CTX-2 (installed release) | the account's capability sync; not `mir-init` | `src/account_console.rs` reads the installed console | [built] for the reader; the sync writer is not described in the material read |
| X-03 | kind files in the capability home | CTX-1 to CTX-2, read by CTX-4 | the release | none in this repository | [built] When the release declares `repo_kinds` in `config/capability-sources.json`, `_apply` in `src/mir/core/capabilities/manager.py` stages the regular JSON files at `active/config/repo-kinds/`. A release without the key places no kind folder. [open] GAP-053: verify the folder at the install step. |
| X-04 | declaration, kind record, plugin switches, `.gitignore`, Kit record form 5, account wrapper | CTX-1 to CTX-3 through `mir-init apply` | `mir-init apply`, only into absent files or over pre-images it proved (for the declaration see section 3.1) | `src/init_plan/apply.rs` `fn apply_conversion` | [built] |
| X-05 | release facts: plugin commit, package digest, account console path and digest | CTX-2 to CTX-3 (copied into the receipt) | the one receipt writer | `fn issue_with_console`, `src/central_receipt.rs` | [built] |
| X-06 | declaration and project policy | CTX-3 to the plugin jobs running from CTX-2 | the repository (person or agent within the catalogue classes); `mir-init` writes the declaration only when absent or over a legacy Kit definition the Kit digest index lists, never rewrites a valid declaration, and never writes a policy | `fn read_harness_object`, `src/plugin_pre_tool_entry.rs` | [built] |
| X-07 | settings catalogue | CTX-2 (installed skill) to an agent in CTX-3 | this repository | `fn render`, `src/settings_catalog.rs` | [built] |
| X-08 | request lines `harness/requests.jsonl` | CTX-3 to CTX-4 | an agent in the repository, by the steps in `references/project-settings.md` | none in this repository | [built] The Harness fleet observer counts valid and invalid lines (`native/mir-hooks/src/fleet_observe/measure/harness.rs`, `measure_requests`). [planned] The control plane answers individual requests. |
| X-09 | the caller's extra index | CTX-4 to `mir-init` (file given with `--guard-index`) | CTX-4 | `fn extra_index`, `src/init_plan/guard_copy.rs`; `fn read_guard_index`, `src/mir_init.rs` | [built] |
| X-10 | kind choice and provider revision | CTX-4 to `mir-init` (`--kind`, `--provider-revision`) | CTX-4 or a person | `fn run`, `src/mir_init.rs` | [built] |
| X-11 | kind record and receipt, read only | CTX-3 to CTX-4 | not written by CTX-4 | none in this repository | [built] Harness compares the recorded kind with its registry (`native/mir-hooks/src/mir_core/fleet/repo_checks/agents.rs`, `repo_kinds`). [removed] Its audit of the central-form receipt left with the old adoption report. |

The order and checks of each crossing at run time are in `flows-and-invariants.md`; the file
formats are in `components-and-data.md`.

## 3. Entities

### 3.1 Declaration

- Identity: the path `harness/project-hooks.json` under the project root. [built] `DECLARATION`
  in `src/init_plan.rs`.
- Created by `mir-init apply` when no file is at that path (opt-in route and stock Kit route), or,
  on the Kit routes, over a legacy Kit definition whose bytes the Kit digest index lists, with
  that file's digest as the pre-image. Other bytes that are no valid declaration refuse
  `declaration-changed`; the partial Kit route also refuses a missing file. A valid declaration is
  never rewritten. [built] `fn convert`, `fn plan_opt_in`, `fn plan_partial_kit`,
  `src/init_plan/convert.rs`. Bytes: the central declaration, or `"jobs": "all"` with the given
  exceptions in a fixed order, plugin jobs first, then side jobs. [built]
  `fn render_plugin_declaration`, `src/plugin_declaration.rs`; test
  `render_appends_side_exceptions_in_fixed_order` in `src/plugin_declaration/tests.rs`.
- Changed by the repository: `mir-init` never rewrites an existing declaration; a different
  `--except` set is refused `except-differs`. [built] guide section "Keeping a job under project
  control" and `fn convert`, `src/init_plan/convert.rs`. An agent changes `except` only as a
  `confirm` row, and never excepts the guard. [built] `fn render`, `src/settings_catalog.rs`.
- Removed: no path in this repository removes a declaration. The material is silent on how a
  project leaves the central form.
- Life cycle as readers see it: absent; valid and equal to the central declaration (managed state
  `central`); valid with other bytes (`declared`); present but not valid. [built]
  `fn plan_with_options`, `fn managed_state`, `src/init_plan.rs`.

| Id | Invariant (this entity alone) | Tag |
|---|---|---|
| DM-01 | A valid declaration is at most 65,536 bytes, starts with `{` after whitespace, has exactly the members `schema_version` (4), `delivery` (`"plugin"`), `jobs` (`"all"` or a list of unique names) and `except` (a list of unique names). | [built] `fn parse`, `src/plugin_declaration.rs`; test `rejects_invalid_declaration_bytes` |
| DM-02 | `except` wins over `jobs`: a job is served only when selected and not excepted. The same rule selects the four side jobs. | [built] `fn parse`; test `exceptions_win_and_unknown_names_keep_first_occurrence_order` |
| DM-03 | A declaration that cannot be used (DM-06 says when) serves no job: every plugin job and side job stays silent for that project, except the one line of DM-06 and the guard. The guard keeps every rule that needs no declaration, which is all but the bootstrap gate, and says so once in each session. Without the gate the file can be repaired from the session. An absent declaration serves nothing and says nothing. | [built] `fn declared`, `fn admit_root`, `src/plugin_pre_tool_entry.rs`; `fn run_undeclared`, `src/pre_tool_use.rs`; tests `an_unusable_declaration_leaves_the_rules_that_need_none`, `a_session_hears_once_of_an_unusable_declaration` |
| DM-04 | Names that are neither plugin jobs nor side jobs change no delivery. | [built] `fn parse` |
| DM-05 | `--except` accepts only plugin and side job names, each once, and never all nine plugin jobs. | [built] `fn run`, `src/mir_init.rs` |
| DM-06 | A declaration that exists but cannot be used (cannot be read, not a readable JSON object, or a JSON object with a `delivery` member that fails the parse) gives one line on standard error, `[merge-gate] the gate did not run: <root>/harness/project-hooks.json cannot be used`, from the plugin pre-merge gate and only that job; its exit status stays 0 and stdin and the policy stay unread. An absent declaration, one that does not serve the job, and a readable JSON object without `delivery` (a legacy hook definition) stay silent. A project whose declaration carries `delivery` with an older schema version sees the line on every Bash call; one holding the legacy definition sees nothing. | [built] `fn main` (`plugin pre-merge-gate` branch), `src/project_hooks.rs`; test `plugin_pre_merge_unusable_declaration_one_line_gate_not_run` in `tests/project_hooks_plugin_pre_merge.rs` |

The pre-merge gate does not block on an unusable declaration: the guard tells the session that the
check before a merge is off. For the other plugin jobs an unusable declaration is the same as none (DM-03).

### 3.2 Project policy

- Identity: the path `harness/project-policy.json`. [built] `POLICY` in `src/init_plan/policy.rs`.
- Created and changed by the repository, by a person or by an agent within the catalogue
  classes. `mir-init` writes no policy file. [built] `fn check_policy`, `src/init_plan/policy.rs`
  reads only; no operation in `src/init_plan/` targets the path.
- A kind's `policy` member is written as a new policy file only when the file is absent; this
  write is held back while every shipped kind has an empty policy. [planned] The code marks the
  place for it in `fn plan_kind`, `src/init_plan/kind.rs`. [built]
- Removed by the repository. Absence means every job uses its defaults. [built]
  `Family::Absent` in `src/project_policy.rs`.
- States per family: absent, valid, invalid; plus, for the plan, unknown family. States of the
  whole file: absent, readable, unreadable or invalid envelope. [built] `fn read_family`,
  `src/project_policy.rs`; `fn check`, `src/init_plan/policy.rs`.

| Id | Invariant (this entity alone) | Tag |
|---|---|---|
| DM-07 | The file is read under the project root only, as a regular file of at most 65,536 bytes, with no link at `harness` or at the file, starting with `{`. A link counts as present even when it points nowhere. | [built] `fn read_harness_object`, `src/plugin_pre_tool_entry.rs` |
| DM-08 | The envelope is valid only with `schema_version` equal to the integer 1, no duplicate key, and every other member an object. | [built] `fn read_family`; test `checks_the_whole_envelope_before_selecting_a_family` in `src/project_policy.rs` |
| DM-09 | Each job validates only its own family; inside it an unknown key, a duplicate key or a value outside the allowed set makes the family invalid, so an older binary declines instead of undoing a restriction. | [built] `fn read_family`; test `only_the_selected_family_is_closed_and_validated` |
| DM-10 | With an invalid family the job writes nothing and declines visibly. An invalid `delegation` family is named in one line and the account-wide mode applies. | [built] `src/stop_audit.rs` (policy message), `src/checkpoint.rs`, `src/pre_merge_gate.rs`; `fn delegation`, `src/delegation_policy.rs` |
| DM-11 | The planner's family table and the settings catalogue list the same 21 keys with the same values. | [built] test `catalog_policy_values_are_accepted_and_others_refused` in `src/settings_catalog.rs`; test `catalog_policy_equals_plan_table` in `tests/settings_catalog.rs` |
| DM-12 | The planner refuses with `policy-invalid` a `pre_compact.recovery_file` that, after ASCII lowercase folding and compared by path components, is the hook invocation log `.mir/runtime/hook-invocations.jsonl`, lies under it, or is a folder that holds it (`.mir`, `.mir/runtime`); a sibling such as `.mir/runtime/recovery.md` is accepted. It also refuses a path with a `.git` component and one that begins with `.mir/memory.db`. The job accepts these values when it reads the policy and refuses only when it writes. | [built] `fn recovery_conflict`, `src/project_policy.rs`; `fn pre_compact`, `src/init_plan/policy.rs`; tests `recovery_file_on_the_invocation_log_refused` and `recovery_file_in_the_repository_or_on_the_memory_refused` in `tests/init_policy.rs` |

### 3.3 Kind and kind record

The shipped kind:

- Identity: the `id` member, equal to the file stem, matching `^[a-z][a-z0-9-]{1,31}$`. A new
  kind is a new file; no code changes. [built] `fn validate`, `src/repo_kind.rs`; test
  `sixth_kind_file_needs_no_code_change` in `tests/repo_kind.rs`.
- Five kinds ship: `app`, `consultation`, `documents`, `operations`, `pipeline`. All switch on
  `mir-core`, `mir-lifecycle-hooks` and `mir-mcp`; `app` and `operations` add `mir-code`,
  `consultation` and `documents` add `mir-content`, `pipeline` adds both. None leaves a job to
  the project, none turns an MCP tool off, every policy is empty. [built] `config/repo-kinds/*.json`.
- A file that fails validation is dropped from the kind list. [built] `fn all`, `src/repo_kind.rs`.

| Id | Invariant (shipped kind) | Tag |
|---|---|---|
| DM-13 | Members are exactly `schema_version` (1), `id`, `label`, `capability_profile`, `plugins`, `mcp_tools_off`, `except`, `policy`. | [built] `RepoKind` (`deny_unknown_fields`), `src/repo_kind.rs`; test `unknown_member_refused` |
| DM-14 | `plugins` is sorted, unique, drawn from the shipped marketplace, and includes `mir-lifecycle-hooks`. | [built] `fn validate`; tests `unknown_plugin_refused`, `lifecycle_hooks_required` |
| DM-15 | `except` holds unique plugin job names, never `pre-tool-use`, and never all nine. | [built] `fn validate`; test `except_all_or_guard_refused` |
| DM-16 | `capability_profile` is one of the four capability packs; `mcp_tools_off` holds unique names of the five shipped MCP tools; every `policy` member is an object that passes the planner's family table. | [built] `fn validate`, `fn policy_allowed`; test `policy_member_must_be_object` |

What reads `label`, `capability_profile` and `mcp_tools_off`: nothing in the init path reads them
[built] (no reader outside `src/repo_kind.rs`). The calling control plane compares
`capability_profile` with its own record of the repository [planned]. `mcp_tools_off` is written
to both CLIs only after a live check establishes the per-tool keys [planned]; the per-tool MCP
key is [open]: decided by the live checks, then the maintainers.

The kind record:

- Identity: the path `harness/project-kind.json`; bytes `{"schema_version":1,"kind":"<id>"}` and
  a final LF. [built] `fn plan_kind`, `src/init_plan/kind.rs`.
- Created by `mir-init apply --kind <id>` when absent, before the declaration in the operation
  order. Never rewritten by the tool; changed by hand. [built] `fn plan_kind`; test
  `kind_never_overwrites_existing_files` in `tests/init_kind.rs`.
- Removed: no path in this repository removes it.
- States: `to-write` (absent), `recorded` (valid), `unreadable` (present, not that form).
  [built] `fn recorded`, `fn plan_kind`.

| Id | Invariant (kind record) | Tag |
|---|---|---|
| DM-17 | A recorded kind that differs from `--kind` refuses the conversion with `kind-differs`. | [built] `fn plan_kind`; test `kind_differs_refuses` |
| DM-18 | An unreadable record is never rewritten. With `--kind` it refuses `kind-record-unreadable` when any write beyond the record-only step would be planned. | [built] `fn plan_kind`; tests `unreadable_record_is_a_note`, `unreadable_record_refuses_writes_beyond_record` |
| DM-19 | A repository that already holds a declaration receives only the record; its other files are kept unless `--switch-plugins` asks for the switches. | [built] `fn plan_kind`; test `existing_declaration_records_kind_only` |
| DM-20 | The kind's `except` list applies only to a new declaration, and an explicit `--except` replaces it as a whole. | [built] `fn except`, `src/init_plan/kind.rs`; test `explicit_except_replaces_kind_except` |
| DM-21 | Nothing reads the kind record while a session runs. | [built] (no reader outside `src/init_plan/kind.rs`) |

The record reader accepts any nonempty `[a-z0-9-]` name, wider than a kind id, so a record naming
a kind this release does not ship reads `recorded` [built] `fn recorded`. The material does not
say whether that is intended.

### 3.4 Central receipt

- Identity: the path `.mir/bootstrap-receipt.json` with `"mode": "central_form"`, naming one
  `project_root` (the resolved target). [built] `fn issue_with_console`, `src/central_receipt.rs`.
- Created and changed by one writer, called from three places: `mir-init apply` after a
  converted plan (the only caller that may replace an adoption receipt whose manifest is gone),
  the guard before the bootstrap gate on every tool call, and the `session-start` side job when
  the declaration serves both it and the guard (the only caller that records a runtime). [built]
  `fn receipt` in `src/mir_init.rs`; `fn issue_central_receipt` in `src/pre_tool_use.rs`; the
  session-start branch in `src/project_hooks.rs`.
- The writer refuses with a reason and writes nothing when: `.mir` is a link (`linked-mir`); an
  adoption manifest entry exists (`adoption-manifest`); the plan without options for this host's
  console is not `converted` (`not-converted`); the declaration does not serve the guard
  (`guard-excepted`); another receipt is kept (`foreign-receipt`). [built] `fn issue_with_console`;
  tests in `tests/central_receipt_issue.rs` (`manifest_present_not_issued`,
  `guard_excepted_not_issued`, `not_converted_not_issued`, `greenfield_receipt_kept`,
  `linked_mir_not_issued`).
- Removed: no path in this repository removes it.
- Life cycle for the gate: absent (`missing`); present and holding (`ready`); present and not
  holding (`invalid`). The guard reissues a central receipt that is absent, not ready for this
  root, or whose recorded facts no longer hold. [built] `fn evaluate`, `fn central`,
  `fn central_facts_hold`, `src/bootstrap_state.rs`; `fn issue_central_receipt`,
  `src/pre_tool_use.rs`.

| Id | Invariant (this entity alone) | Tag |
|---|---|---|
| DM-22 | Members are `schema_version` 1, `mode`, `status` (`ready` only), `project_root`, `declaration` (path and digest), `policy` (path and digest, or `null`), `plugin` (`commit`, `package_sha256`, or `null`), `console` (`executable`, `sha256`, or `null`), `observed` (runtime to plugin commit). No member carries a time, so equal facts give equal bytes. | [built] `fn issue_with_console`; test `second_issue_keeps_bytes_and_mtime` |
| DM-23 | The gate reads a central receipt as ready only when it names this real root, `.mir` is no link, the live declaration serves the guard and has the recorded digest, and the live policy has the recorded digest, or the receipt records `null` and no policy entry exists. | [built] `fn central`, `fn central_facts_hold`; tests `central_digest_drift_invalid`, `central_guard_excepted_declaration_invalid`, `central_receipt_without_facts_invalid` in `tests/bootstrap_central_mode.rs` |
| DM-24 | The gate does not compare `plugin` or `console`: a release update never blocks a repository. | [built] `fn central_facts_hold` |
| DM-25 | A central receipt beside an adoption manifest is read as adoption and is invalid. | [built] `fn evaluate`; test `central_with_manifest_is_adoption_invalid` |
| DM-26 | `observed` keeps only entries that name the current plugin commit for the same root. | [built] `fn issue_with_console`; test `runtime_recorded_and_stale_observed_dropped` |
| DM-27 | The receipt is replaced by rename after a re-read; a concurrent writer between that re-read and the rename can lose an `observed` entry. | [built] `fn write`, `src/central_receipt.rs` (comment) |
| DM-28 | The post-edit memory sync runs the account console that resolves now, and only when the receipt's `console.executable` names that same path. | [built] `src/post_edit_memory_sync.rs` (console branch) |

`observed` and `plugin.package_sha256` have no reader in this repository [built] (only
`src/central_receipt.rs` and the plan's channel line read the receipt's plugin commit). The
session-start job takes the runtime from the plugin cache that holds its program, and records
none for a program elsewhere [built] (`src/guard_record_facts.rs` `fn own_cli`).

### 3.5 Guard registration

- Identity: a local registration is one hook entry in a delivery settings document
  (`.claude/settings.json`, `.claude/settings.local.json`, `.codex/hooks.json`) on `PreToolUse` or
  `PermissionRequest`, with a `command` action that names `.claude/hooks/pre-tool-use.sh`, in any
  matcher and any spelling. [built] `fn local_guard_registrations`, `fn guard_registered_on`,
  `src/init_plan.rs`. A plugin registration is the `PreToolUse` entry in the plugin hooks file
  that runs `bin/guard-launcher PreToolUse`. [built]
  `plugins/mir-lifecycle-hooks/hooks/hooks.json`.
- Created: local registrations by earlier templates, the Kit renderer or the project; the plugin
  registration by a release of this repository.
- Removed by the conversion: on every route, when the declaration after conversion serves the
  guard and the guard script is a guard copy, its registrations in `.claude/settings.json` and
  `.codex/hooks.json` (those the route keeps) are removed with the script, after the declaration
  write; once the script is gone, they are removed when the editor proves the removal in a
  document that is no generator output. `.claude/settings.local.json` is never edited. [built]
  `fn plan_opt_in`, `fn plan_kit_guard`, `fn remove_registrations`, `src/init_plan/convert.rs`;
  `src/init_plan/guard_copy.rs`.
- Kept: when the guard is excepted, the local registrations and everything under
  `.claude/hooks/` stay. [built] `fn retain_guard_registrations`, `src/init_plan.rs`.
- Life cycle in a plan: present and served by the declaration after conversion, with a script
  that is no guard copy: the plan refuses `double-pre-tool-guard`; present and excepted: kept;
  removed with a guard copy; present on an event the plugin's guard does not serve: the plan
  refuses `guard-event-unserved`. [built] `fn plan_with_options`, `src/init_plan.rs`.

| Id | Invariant (this entity alone) | Tag |
|---|---|---|
| DM-29 | A local registration that runs through `git rev-parse` counts only in a Git root. | [built] `fn guard_registered_on`, `src/init_plan.rs` |
| DM-30 | The plugin registration runs the launcher only after a warm-up call succeeds; statuses 64, 126 and 127 end in an allow (exit 0). | [built] `plugins/mir-lifecycle-hooks/hooks/hooks.json` (`PreToolUse` command) |
| DM-31 | The launcher acts only for a project whose declaration serves the guard. | [built] `fn admit_root`, `src/plugin_pre_tool_entry.rs`; `fn admit_current_project` used in `src/guard_launcher.rs` |
| DM-32 | Kit projects collect their local guard registrations from the declaration the conversion will leave (a legacy definition the route writes over counts as none), so both Kit routes refuse or keep them as the opt-in route does. | [built] `fn plan_with_options` (`replaced`), `src/init_plan.rs`; `fn plan_kit_guard`, `src/init_plan/convert.rs`; tests `stock_route_with_own_registered_guard_refuses_before_writing`, `partial_route_guard_served_by_the_written_declaration` in `tests/init_side_except.rs` |
| DM-33 | When the guard is served, registrations of a guard script that is absent are removed too, where the editor proves the removal in a document that is no generator output. With the guard served or excepted and its script present, a `.claude/settings.local.json` that is a link, too large or unreadable refuses `registration-unreadable`, whatever it names. | [built] `fn remove_registrations`, `src/init_plan/convert.rs`; `fn plan_with_options`, `src/init_plan.rs`; tests `absent_guard_registration_removed_when_served`, `linked_local_settings_refused_when_guard_served` in `tests/init_guard_copy.rs` |
| DM-34 | A local registration on an event the plugin does not serve (today `PermissionRequest`) is not removed; the plan refuses `guard-event-unserved` at that document, with the event as detail; the guide names `--except pre-tool-use` as a way out. | [built] `fn plan_with_options`, `fn unserved_guard_registrations`, `src/init_plan.rs`; `GUARD_SERVED_EVENTS`, `src/init_plan/registrations.rs`; test `guard_on_unserved_event_refused` in `tests/init_guard_copy.rs` |
| DM-35 | When the guard is excepted, by option or by the existing declaration, kept registrations must not deliver a job the declaration serves (the one the plan writes, else the existing one). | [built] `fn refuse_kept_duplicates`, `src/init_plan.rs`; test `declared_guard_exception_refuses_kept_duplicates` in `tests/init_side_except.rs` |
| DM-36 | A registration through an alias whose command does not name the script path as a word or as a path suffix cannot be recognised. | [built] known limit, `fn guard_registered_on`, `fn names_script` |

Open for this entity: whether the plugin also serves the guard on `PermissionRequest` ([open]
owner; choices: the plugin registers it, or the local registration stays); what happens when
the launcher cannot run ([open] owner; choices, in this order: the conversion refuses when the
launcher is not placed, and afterwards the wrapper allows with one visible line; the wrapper
blocks when the launcher cannot run, with the rebuild command reachable; the wrapper allows
silently, as today, and records only what it can); the guard's 8-second hook timeout against the launcher's 7.5-second budget ([open] live
check). The order of removal against the declaration write is in `flows-and-invariants.md`.

### 3.6 Plan

- Identity: none stored. A plan is a function of the target's bytes, the options (`except`,
  `kind`, `extra_index`, `keep_wrapper`, `switch_plugins`), the provider revision and whether
  this host resolves an account console. [built] `PlanOptions`, `fn plan_with_options`,
  `src/init_plan.rs`; `fn run`, `src/mir_init.rs`.
- Created by `mir-init plan` (printed) and by `mir-init apply`, the receipt writer and apply's
  final check (in memory). Never written to disk. [built] `fn run`, `src/mir_init.rs`;
  `fn apply_conversion`, `src/init_plan/apply.rs`; `fn issue_with_console`.
- Case: `empty`, `existing`, `adopted` or `blocked`, with route `new-project`, `restructure`,
  `update` or none. [built] `fn new`, `src/init_plan.rs`.
- Conversion states: `convertible`, `converted`, `refused`; a blocked plan has no conversion.
  [built] `Conversion`, `fn plan_with_options`.

| Id | Invariant (this entity alone) | Tag |
|---|---|---|
| DM-37 | Planning writes nothing and starts no process. | [built] `fn run` (plan branch only prints), `src/mir_init.rs`; `fn plan_with_options` |
| DM-38 | A refused conversion has an empty operation list and reports every refusal found. | [built] `fn plan_with_options`, `fn refuse_kept_duplicates`, `src/init_plan.rs`; `fn plan_kind`; test `invalid_family_refuses_and_clears_operations` in `tests/init_policy.rs` |
| DM-39 | Each `write` carries the digest of its new bytes; each `delete` the digest of the present bytes; `mkdir` and `prune` carry none. | [built] `ConversionOperation`; `fn write`, `src/init_plan/kind.rs`; guide section "Conversion to the central form" |
| DM-40 | Only a `convertible` plan is applied, in the listed order; apply stops at the first failure and keeps the completed prefix, except that a plan of writes only is proved whole before its first write. | [built] `fn apply_conversion`, `src/init_plan/apply.rs` |
| DM-41 | Apply succeeds only when a fresh plan afterwards reads `converted`. | [built] `fn apply_conversion` |
| DM-42 | Write payloads are not part of the JSON plan. | [built] `#[serde(skip)]` on `bytes` and `preimage`, `ConversionOperation` |

Apply's final check plans with no options and no console (`fn plan_conversion`), while the
receipt writer plans with this host's console (`fn plan_conversion_for_host`) [built]
`src/init_plan/apply.rs`, `src/central_receipt.rs`. Which of the two is the reference for
"converted" is not stated in the material; see `flows-and-invariants.md`.

## 4. Where the material is silent or disagrees

| Topic | Finding | Sources |
|---|---|---|
| Receipt digests | The guide says the gate compares no digest and that editing the declaration or the policy never locks a session; the code compares both digests and requires the guard to be served (DM-23), and the guard reissues on drift. The guide's drift table and its sentence on when the guard issues follow the older rule. | guide section "Bootstrap receipt"; `fn central_facts_hold`, `src/bootstrap_state.rs` |
| Console of the memory sync | The guide says the sync runs the console the receipt names; the code runs the live account console, which must equal the recorded path (DM-28). | guide section "Bootstrap receipt"; `src/post_edit_memory_sync.rs` |
| Unreadable kind record | The guide lists no `kind-record-unreadable` refusal; the code has it (DM-18). | guide section "Repository kinds"; `fn plan_kind` |
| Side-job registrations | The guide says the plugin hooks file registers none of the side jobs; in this tree it registers all three: the guard (`guard-launcher` on `PreToolUse`), `plugin session-start` and `plugin pre-merge-gate` [built]. A release must not describe a side job as served unless its hooks file registers it [planned]; no script checks it today [built]. | guide section "A Kit project that keeps its compact scripts"; `plugins/mir-lifecycle-hooks/hooks/hooks.json` |
| `unknown` names | Side-job names are listed as unknown (section 1.3). | `fn parse`, `src/plugin_declaration.rs` |
| Plugin switches in repositories | The 2026-12-12 amendment to ADR-89 section 2.2 keeps installation user-scoped and authorizes repository-level switches. `mir-init --kind` can write the Claude and Codex switches [built]. | ADR-89 section 2.2 amendment; `src/init_plan/kind_claude.rs`, `src/init_plan/kind_codex.rs` |
| Kind members without a reader | `label`, `capability_profile` and `mcp_tools_off` are validated and read by nothing in the init path (section 3.3). | `src/repo_kind.rs` |
| Leaving the central form | No path removes a declaration, kind record or central receipt; the material does not describe leaving. | whole init path |
| Writer of the account release | The material read does not describe what writes `active.json` and the capability home. | `src/central_receipt.rs`, `src/account_console.rs` |
| Windows | The account console does not resolve off Unix, so no central receipt names a console there, and the launcher does nothing off Unix; Windows behaviour is [open], settled by a check on Windows. | `fn resolve`, `src/account_console.rs`; `fn supervise`, `src/guard_launcher.rs` |
