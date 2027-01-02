# Central initialization: behaviour scenarios

This document lists the observable behaviour of `mir-init plan` and `mir-init apply`, of the central receipt, of the bootstrap gate and of the plugin jobs that read the central receipt, as scenarios `SC-nn` (Given / When / Then) with the tests that cover each: starting states of a repository, command options, run time and availability. It does not define terms, file formats, refusal codes or invariants; those are in the sibling documents. It records what the code does and what is decided; it designs nothing.

State: Status text reconciled with the code on 2026-12-12 at `610a9c699c18437ca5d66ca7378d6146720dca1a`.

Reading order: `domain-model.md` (terms), `components-and-data.md` (binaries, files, fields), `flows-and-invariants.md` (sequences, refusal codes, invariants, seams), then this file.

## Conventions

- Tests are under `native/handoff-packet/tests/`, source under `native/handoff-packet/src/`. "Tests: `file.rs`: a, b" names tests a and b of that file. "Pins today's outcome; changes with the repair" marks a test that asserts the behaviour a `[planned]` statement replaces.
- `[built]` on a Then line points at the tests listed under it; where no test covers it, the source file and function in parentheses are the pointer. `[planned]` is decided but not in the code read; a "Today" line says what the code does now. `[open]` is undecided; the line names who decides and the choices. Where the sources are silent the text says "not stated".
- "Carries:" names the invariants `INV-nn` and seams `SEAM-nn` of `flows-and-invariants.md` (section on invariants and the seam table) that the scenario exercises.
- "Converted" means a plan of the target without options reads `conversion: converted`.
- "Refused `<code>`" means: the plan lists no operation; `apply` prints `conversion: refused` and the `refusal:` lines on standard output, `mir-init: apply: conversion refused` on standard error, exits 1 and leaves the tree unchanged.
- "The central receipt" is `.mir/bootstrap-receipt.json` with mode `central_form`. "The bootstrap gate" is the reader that decides from the central receipt whether a session may change files; the code also calls it the receipt gate (`src/init_plan/receipt.rs`). "Launcher" alone means the `guard-launcher` binary.

## 1. Starting states for `plan` and `apply`

### SC-01 Empty Git root
- Given: a directory holding only `.git`. When: `mir-init apply <target>`, twice.
- Then: the plan lists `mkdir harness`, `write harness/project-hooks.json` (central bytes), `write .gitignore` (`.mir/`); apply prints one `applied:` line each, `conversion: converted`, the host line, `receipt: issued`, exit 0. The second run prints `conversion: converted` and `receipt: unchanged` and changes nothing. [built]
- Tests: `init_apply.rs`: empty_opt_in_and_second_run; `init_plan.rs`: empty_git_root; `mir_init_options.rs`: apply_prints_receipt_issued, second_apply_prints_receipt_unchanged. Carries: INV-02, INV-14, SEAM-25.

### SC-02 Target that is blocked or not a Git root
- Given: (a) an empty directory below another Git work tree; (b) a Kit tree whose `.mir/bootstrap-receipt.json` holds `{`; (c) a tree without its own `.git`. When: `plan`, `apply`.
- Then: (a) `case: blocked`, reason `empty-inside-work-tree`, `conversion` null, exit 3; (b) apply exit 3, `mir-init: apply: target is blocked (malformed-marker)`; (c) apply exit 1, `... is not the root of a Git work tree`. Nothing is written. [built]
- Tests: `init_plan.rs`: empty_inside_git_root; `init_apply.rs`: preconditions_and_usage_leave_the_tree_untouched.

### SC-03 Existing repository without any Mir file
- Given: a Git root with project files and a `.gitignore`. When: `apply`.
- Then: only the declaration (and `harness` when absent) and a missing `.gitignore` are written; other bytes stay. A `.gitignore` without a literal `.mir` line adds `note: ignore-missing .gitignore`; a handoff without both snapshot markers adds `note: handoff-snapshot ...`. [built]
- Tests: `init_apply.rs`: existing_opt_in_preserves_content, existing_harness_and_literal_ignore_lines, hand_written_handoff_snapshot_note. Carries: INV-18.

### SC-47 Repository with an adoption manifest or an adoption receipt
- Given: a Git root with `config/bootstrap-adoption.json`, an adoption receipt `.mir/bootstrap-receipt.json`, or both. When: `plan` (a plan that is not refused).
- Then: `note: receipt-missing config/bootstrap-adoption.json` for a manifest without a receipt; `note: receipt-not-ready .mir/bootstrap-receipt.json` for a receipt that is not `"status": "ready"`, cannot be read, or is a central receipt beside a manifest; `note: receipt-evidence <path>` for a planned write, delete or prune of a file the receipt pins; `note: receipt-stale <path>` for a ready adoption receipt whose manifest or evidence no longer matches (for `.claude/settings.json` a match of the hooks alone counts). A refused plan gets none; a central receipt without a manifest gets none; the planner runs no pinned evaluator. [built] (`src/init_plan/receipt.rs` `add_notes`)
- Then: while the manifest exists the central receipt is not issued (`adoption-manifest`). For a manifest without a receipt the guard stays gated `missing` (SC-37); with an adoption receipt the bootstrap gate reads that receipt in adoption mode. [built] (`src/bootstrap_state.rs` `evaluate`, `adoption`)
- Tests: `init_receipt_notes.rs`: manifest_without_receipt_notes_missing, unready_receipt_notes_not_ready, central_receipt_beside_manifest_is_not_ready, planned_settings_edit_notes_evidence, apply_then_final_plan_notes_stale, settings_preference_change_is_not_stale, refused_plan_has_no_receipt_note, central_receipt_gets_no_note, planner_starts_no_evaluator; `central_receipt_issue.rs`: manifest_present_not_issued. Carries: SEAM-12, INV-02, INV-18.

### SC-04 Stock Kit
- Given: the Kit template with record form 3 and an account console that resolves. When: `apply`, twice.
- Then: 15 operations: write the account wrapper `scripts/mir.sh`, the form 5 record and the central declaration; delete the shipped copies and both rendered registrations; prune emptied folders. Prose references print `note: reference <file>:<line>`; exit 0; the second run changes nothing. [built]
- Tests: `init_apply.rs`: stock_apply_and_second_run, kit_forms_plan_wrapper_and_record_writes_and_repeat_cleanly; `init_convert.rs`: stock_operations_and_output. Carries: INV-14, INV-15, SEAM-26.

### SC-05 Stock Kit with a changed piece, or without an account console
- Given: a stock Kit where the legacy definition, a lifecycle copy or a rendered registration differs from every shipped version; or no account console resolves. When: `plan`, `apply`.
- Then: refused `declaration-changed`, `copy-changed <path>`, `generated-changed <path>` (all reported, in table order) or `console-unavailable scripts/mir.sh`. A `.claude/settings.json` without the key `hooks` is no changed registration but the project's own: it stays, and a script may name it (INV-19). A line of it that names a deleted script prints `note: reference .claude/settings.json:<line>`. [built]
- Tests: `init_convert.rs`: refuses_each_changed_declaration_copy_and_rendering, refusals_are_aggregated_in_table_order, settings_that_register_no_hook_are_the_projects_own, own_settings_that_name_a_deleted_script_get_a_note, settings_with_a_hooks_key_or_of_another_form_are_still_refused; `init_apply.rs`: kit_without_console_refuses_plan_and_leaves_tree_unchanged, settings_without_a_hook_stay_and_the_project_gets_its_receipt. Carries: INV-19, SEAM-19, SEAM-27.

### SC-06 Kit that keeps its compact scripts
- Given: a form 3 Kit with project variants of the compact scripts and a wrapper rendered with the record's revision. When: `apply` with `--except` for exactly the three compact jobs.
- Then: four writes in order: `harness/local-hooks.json` (the legacy definition bytes), the wrapper, the partial record, the declaration excepting the three jobs; only these paths change; later plans read converted with or without the options. At a resumed run another exception set is refused `declaration-jobs`. An earlier shipped renderer stays; a plan with `--renew` replaces it with the present one and leaves the registrations to the project's `hook_render`; a `renew:` line of the preview and the result says that it is due and that own entries must be saved first. [built]
- Tests: `init_renew.rs`: an_earlier_renderer_that_a_kit_project_keeps_is_replaced_only_by_a_renewal, a_renewal_that_replaces_the_renderer_says_that_hook_render_is_due; `init_apply.rs`: kit_partial_apply_changes_planned_paths_only_and_rerun_reads_converted, kit_partial_resume_requires_the_compact_exceptions; `init_side_except.rs`: partial_kit_writes_compact_and_side_exceptions. Carries: INV-06, INV-14, SEAM-26, SEAM-28.

### SC-07 Kit whose own guard is registered, guard not excepted
- Given: a Kit on either route (stock, or keeping its compact scripts) whose `.claude/hooks/pre-tool-use.sh`, in neither guard index (a published copy is the SC-48 Kit line), is registered in `.claude/settings.json`, `.claude/settings.local.json` or `.codex/hooks.json`. When: `plan` without `--except pre-tool-use`.
- Then: refused `double-pre-tool-guard`, naming each registration and the declaration path, before anything is written, because the declaration the conversion writes serves the guard (a legacy definition the route writes over counts as no declaration); `apply` prints `conversion: refused` and the two refusal lines and exits 1 with the tree unchanged. On the stock route a hand-edited `.claude/settings.json` with `hooks` or `.codex/hooks.json` is also refused `generated-changed` (SC-05). [built] (`src/init_plan.rs` `plan_with_options`; `src/init_plan/convert.rs` `plan_kit_guard`)
- Tests: `init_side_except.rs`: stock_route_with_own_registered_guard_refuses_before_writing, partial_route_guard_served_by_the_written_declaration, stock_route_cli_guard_exception_keeps_guard_and_helpers (its control with the guard registered in the local settings, refused). Carries: INV-07.

### SC-08 Kit whose own guard is registered, guard excepted on the command line
- Given: a stock Kit with an own guard that sources shipped helpers, registered in `.claude/settings.local.json`. When: `plan`, `apply` with `--except pre-tool-use`.
- Then: the declaration excepts `pre-tool-use`; nothing under `.claude/hooks` is deleted or pruned; guard, helpers and local settings keep their bytes; later plans read converted. [built]
- Tests: `init_side_except.rs`: stock_route_cli_guard_exception_keeps_guard_and_helpers. Carries: INV-07.

### SC-09 Repository without a Kit holding a guard copy
- Given: a Git root with `.claude/hooks/pre-tool-use.sh` registered under `PreToolUse` in `.claude/settings.json` or `.codex/hooks.json`. When: `plan`, `apply`.
- Then: a copy whose bytes the public guard index holds is deleted with its registrations in those two documents, and the re-plan reads converted. A changed copy, or any own guard registered as a `command` action with any matcher or spelling, is refused `double-pre-tool-guard`; a `prompt` action does not count. An unprovable registration form is refused `registration-unproved`; an unparsable document naming the guard `registration-unreadable`. [built]
- Tests: `init_guard_copy.rs`: shipped_guard_removed_with_registrations, oldest_public_guard_removed, changed_guard_still_double_refused, unproved_guard_form_refuses_all; `init_side_detect.rs`: unpublished_guard_counted_when_served, prompt_type_action_not_counted. Carries: INV-07, SEAM-17.

### SC-48 Published guard copy that the plan cannot remove
- Given: (a) a published copy registered only in `.claude/settings.local.json`, or called from a kept hook script such as `.claude/hooks/sample-check.sh`; (b) a registration of a served job (the guard included) in a settings document marked as a generator's output (`generated_by`, or a `GENERATED FILE` description or comment). When: `plan`.
- Then: (a) refused `reference <path>:<line>`, nothing removed; (b) refused `registration-generated <path>` together with `duplicate-delivery <path> Stop` for the stop-audit registration the two tests use; for a guard registration the plan also carries `double-pre-tool-guard` (traced in `src/init_plan.rs` `plan_with_options`, no test); once the job is removed from the generator's source and the generator has run, the plan converts and never writes the marked document. [built] (`src/init_plan/convert.rs` `plan_adoption_registrations`)
- Tests: `init_guard_copy.rs`: local_settings_guard_reference_refuses; `init_apply.rs`: adoption_refuses_to_edit_generated_documents, adoption_refuses_a_registration_in_a_generated_source_document, adoption_manual_generated_route_never_writes_the_generated_document (these three use the shipped stop-audit registration, not the guard). Carries: INV-07.
- Then (Kit routes): a Kit on either route holding a published guard copy gets the same copy delete, after the declaration write, and the same retain path as the opt-in route; a copy the route deletes while `.claude/settings.local.json` still registers it is refused `reference`. A guard script that stays keeps every Kit helper copy it names, and in turn each one a kept helper names, with `guard-helper-kept`. [built] (`src/init_plan/convert.rs` `plan_kit_guard`; `src/init_plan/guard_copy.rs` `keep_sourced`) Tests: `init_side_except.rs`: stock_route_with_own_registered_guard_refuses_before_writing, partial_route_guard_served_by_the_written_declaration, stock_route_cli_guard_exception_keeps_guard_and_helpers.
- Known limit, not changed: a registration through an alias whose command does not name the script path as a word or as a path suffix is not recognised (`src/init_plan.rs` `names_script`).

### SC-10 Guard registration whose script is absent; linked local settings
- Given: (a) a registration of the guard script while the script is missing, guard served; (b) the guard served or excepted, its script present, and `.claude/settings.local.json` a link (or too large, or unreadable). When: `plan`.
- Then: (a) the registration is removed from `.claude/settings.json` or `.codex/hooks.json` when the editor proves the removal in a document that is no generator output; an unproved form, or one in `.claude/settings.local.json` (never edited), stays and the plan converts; (b) refused `registration-unreadable .claude/settings.local.json`, whatever the file names; the same refusal with the guard excepted, where a registration behind the link would stay unseen while the guard's helpers are removed. [built] (`src/init_plan/convert.rs` `remove_registrations`; `src/init_plan.rs` `plan_with_options`)
- Tests: `init_guard_copy.rs`: absent_guard_registration_removed_when_served, linked_local_settings_refused_when_guard_served; `init_apply.rs`: adoption_converts_both_documents_and_only_shipped_copies, adoption_resumes_after_every_operation_prefix (their fixture registers a guard whose script is absent and expects the registration removed). Carries: INV-07.

### SC-11 Helper files that other scripts still call
- Given: the guard is served and deleted (SC-09), with indexed helpers present. When: `plan`.
- Then: a helper named by a caller that stays is kept with `note: guard-helper-kept <helper> <referrer>`. Callers: the places the job-reference scan walks (`.githooks`, top-level `scripts`, top-level Markdown files, `docs` to depth 2, skill files, `.claude/agents`), files directly in `.claude/hooks`, `.claude/hooks/_lib` and `.claude/hooks/lib`, files in `.git/hooks` except `.sample` files, `.husky` and `scripts` to depth 8, a top-level `Makefile`, the two generated settings documents and `.claude/settings.local.json` as the plan leaves them, and another kept helper. When the walk reaches 2,000 files, meets a candidate over 1 MiB, cannot read a folder, an entry or a file, or meets what it cannot follow (a link, a linked folder, `.git` as a file, a folder past the depth bound of an executable walk, an unexpected folder in the hook folder), every helper is kept with that path as referrer (test `helper_callers_that_cannot_be_followed_keep_every_helper`, written, not run). Helpers named only by deleted files go; while the guard script goes, a changed helper nobody names is refused `copy-changed <helper> pre-tool-use`; once the script is gone such a helper is the project's own and stays. Emptied folders are pruned inner first. [built] (`src/init_plan/guard_copy.rs` `CALLERS`, `callers`, `plan_helpers`)
- Tests: `init_guard_copy.rs`: helper_named_in_githooks_kept, helper_sourced_by_kept_session_start_kept_with_note, helper_fixpoint_follows_deleted_referrers, helper_registered_in_settings_kept_with_note, helper_named_only_by_removed_guard_registration_deleted, changed_unreferenced_helper_refused, unreferenced_helpers_deleted_and_lib_pruned, lib_folder_pruned_when_emptied, helper_callers_searched_beyond_the_hook_folders, helpers_left_after_guard_delete_go_on_rerun. Carries: INV-07.
- Then (other routes): a retained regular file in `.githooks/` or `scripts/` naming removed Kit tooling is refused `reference <file>:<line>`; on opt-in a served script that `.claude/settings.local.json` still calls is refused `reference` (and `duplicate-delivery` without a declaration). [built]
- Tests: `init_convert.rs`: refuses_git_hook_reference, refuses_script_reference; `init_apply.rs`: adoption_keeps_a_script_that_local_settings_still_call, adoption_checks_dependencies_of_kept_hooks.

### SC-12 A declaration is already present
- Given: `harness/project-hooks.json` with (a) `"jobs": "all"`, with or without exceptions; (b) a names list with unknown names; (c) a hand-written `pre-tool-use` exception beside a published guard; (d) bytes that are no valid declaration. When: `plan`, `apply`.
- Then: (a) the declaration keeps its bytes, only missing files are written; (b) text lists `declared: <job> served|not-served` for the nine jobs, then `declared-unknown:` names, and the plan reads converted; (c) guard, registration and hook tree stay; (d) refused `declaration-changed`. [built]
- Tests: `init_apply.rs`: declared_opt_in_apply_preserves_the_declaration, refuses_other_declaration_bytes, former_schema_three_declaration_is_refused_without_writes; `mir_init.rs`: declared_jobs_and_unknown_names_follow_managed_copies; `init_guard_copy.rs`: declaration_except_keeps_guard.

### SC-13 Hand-written guard exception whose kept registrations deliver a served job
- Given: a declaration excepting `pre-tool-use`; the kept settings document also registers a job the declaration serves (for example the shipped stop-audit registration). When: `plan`.
- Then: refused `duplicate-delivery <path> <event>`, as for the same exception given by `--except`; the check uses the declaration the plan writes, else the existing one. [built] (`src/init_plan.rs` `refuse_kept_duplicates`)
- Tests: `init_side_except.rs`: declared_guard_exception_refuses_kept_duplicates. Carries: INV-07.

### SC-14 Already converted
- Given: a repository converted by an earlier `apply`. When: `apply` again.
- Then: `conversion: converted`, `receipt: unchanged` (or `issued` when none yet), exit 0, no file changes. [built]
- Tests: `init_apply.rs`: stock_apply_and_second_run; `mir_init_options.rs`: second_apply_prints_receipt_unchanged. Carries: INV-14.

### SC-15 Apply interrupted after each step
- Given: the tree an apply leaves after a prefix of its planned operations. When: the same `plan`, then the same `apply`.
- Then: the plan lists exactly the remaining suffix; apply ends with the tree of an uninterrupted run. [built] for these routes, each test as described:

| Route | Tests |
|---|---|
| Stock Kit | `init_apply.rs`: every_prefix_resumes_with_the_remaining_suffix (every prefix, suffix and final tree); `init_convert.rs`: interrupted_conversion_lists_only_remaining_operations (one prefix) |
| Opt-in | `init_apply.rs`: every_opt_in_prefix_resumes_with_the_remaining_suffix |
| Opt-in removing shipped job scripts | `init_apply.rs`: adoption_resumes_after_every_operation_prefix (removes the absent guard script's registration, SC-10) |
| Kit keeping compact scripts | `init_apply.rs`: kit_partial_apply_resumes_from_each_interrupted_prefix; `init_side_except.rs`: partial_kit_writes_compact_and_side_exceptions |
| Stock Kit with `--kind` | `init_kind_claude.rs`: every_prefix_of_kit_kind_plan_converges_on_rerun (asserts the final tree after the rerun, not the remaining suffix) |
| Opt-in with `--kind` | `init_kind.rs`: apply_resumes_after_record_write_prefix (one stop, after the switch writes, on an empty root); `init_kind_claude.rs`: every_prefix_of_guard_kind_plan_keeps_a_guard_and_converges (every prefix of a guard-copy plan; asserts the final tree, not the remaining suffix) |

- Then (guard route, without a kind): `mkdir harness` and the declaration write come before the registration edits and the deletes, so every prefix leaves the local guard with its registrations or a serving declaration; the helper pass and the folder prunes also run when the guard is served and its script is absent, so a rerun after any prefix removes what remains and only then reads converted. [built] (`src/init_plan/convert.rs` `plan_opt_in`; `src/init_plan/guard_copy.rs` `plan_copy`)
- Tests: `init_guard_copy.rs`: guard_route_without_kind_keeps_a_guard_at_every_prefix, helpers_left_after_guard_delete_go_on_rerun; `init_apply.rs`: adoption_converts_both_documents_and_only_shipped_copies (order). With a kind the order is SC-46. Carries: INV-04, INV-05, INV-06, INV-07.

### SC-16 An operation fails, or a file changed after planning
- Given: (a) a delete the file system refuses; (b) a planned path changed between plan and apply; (c) all operations done but a new reference added. When: `apply`.
- Then: (a) `applied:` lines, one `failed:` line, `remaining:` lines, one standard error line, exit 1; a rerun completes; (b) in a plan with operations other than writes, the run stops at that operation (digest changed, a link, a non-empty prune, a changed pre-image) and keeps earlier operations; a plan made only of writes is proved whole before its first write, so a stale pre-image leaves nothing applied and prints `mir-init: apply: <path>: write pre-image changed`; the one exception to proving every write against the disk is a write whose path an earlier write of the same plan writes (the opt-in kind route's second settings write): it is accepted only when the earlier write's new-bytes digest equals the later write's declared pre-image, else refused with the same message and nothing applied, while the earlier write is still proven against the disk; (c) `final plan is not converted`, exit 1. [built] (`src/init_plan/apply.rs` `apply_conversion`)
- Tests: `init_apply.rs`: stops_at_failed_delete_and_resumes, rechecks_delete_bytes, rechecks_delete_leaf_link, rechecks_delete_parent_link, rechecks_prune_emptiness, stale_opt_in_write_refuses_changed_preimage, kit_partial_apply_refuses_stale_preimage_without_writes, reports_when_fresh_plan_is_not_converted; `init_kind_claude.rs`: writes_only_kind_plan_applies_chained_settings_write, writes_only_kind_plan_refused_when_document_changed; unit test `src/init_plan/kind_claude.rs` chained_write_with_other_preimage_refused_before_any_write (test limits: SEAM-14). Carries: INV-15, SEAM-14, SEAM-25.

### SC-17 Guard registered on an event the plugin does not serve
- Given: a published guard copy registered under `PreToolUse` and `PermissionRequest`. When: `plan`.
- Then: the plan removes neither the `PermissionRequest` registration nor the copy; it is refused `guard-event-unserved <path> PermissionRequest` at the document that holds that registration and writes nothing; the guide names moving or removing that registration, or `--except pre-tool-use`, as the way out. A changed copy registered there is also refused `double-pre-tool-guard`. [built] (`src/init_plan.rs` `plan_with_options`, `unserved_guard_registrations`)
- Tests: `init_guard_copy.rs`: guard_on_unserved_event_refused. Carries: INV-08.
- [open] Whether the plugin should serve `PermissionRequest`: the owner decides (serve it, or keep refusing).

### SC-18 Project policy file
- Given: `harness/project-policy.json` (a) valid in every family; (b) valid with an unknown family; (c) invalid in one family; (d) invalid as a whole (other `schema_version`, duplicate family, not an object, over 65,536 bytes, a link, or `harness` a link). When: `plan`, `apply`.
- Then: (a) `policy: <family> valid` per family in fixed order, convertible; (b) `unknown` listed, not refused; (c) refused `policy-invalid ... <family>: <reason>`; (d) refused `policy-invalid` with the reason alone and no `policy:` lines. [built]
- Tests: `init_policy.rs`: valid_families_in_fixed_order, unknown_family_listed_not_refused, invalid_family_refuses_and_clears_operations, envelope_errors_refuse_without_family_lines, plan_reasons_match_job_declines. Carries: INV-12, SEAM-07, SEAM-08.

### SC-19 Policy valid for the planner but refused at run time
- Given: `pre_compact` with `handoff` `preserve` and a `recovery_file` that, after ASCII lowercase folding and compared by path components, is the hook invocation log `.mir/runtime/hook-invocations.jsonl`, lies under it, or is a folder that holds it (`.mir`, `.mir/runtime`); or one with a `.git` component or that begins with `.mir/memory.db`. When: `plan`.
- Then: refused `policy-invalid` with `pre_compact: recovery_file conflicts with the invocation log`, or `pre_compact: recovery_file is in the repository or on the memory`; a sibling such as `.mir/runtime/recovery.md` is accepted. [built] The job itself accepts these values when it reads the policy and refuses only when it writes: it prints `[PreCompact] ERROR: Failed to write recovery state.` and keeps the file there. [built]
- Tests: `init_policy.rs`: recovery_file_on_the_invocation_log_refused, recovery_file_in_the_repository_or_on_the_memory_refused; `project_policy_compact.rs`: recovery_cannot_replace_the_invocation_log, recovery_replaces_only_a_file_that_it_wrote (job side). Carries: INV-12.
- [open] The Windows-only path cases: decided by a check on Windows.

## 2. Options

### SC-20 `--except` with plugin and side jobs
- Given: a Git root without a declaration. When: `apply --except <job>`, repeated, mixing plugin and side jobs.
- Then: a schema 4 declaration with `"jobs": "all"` and the exceptions, plugin jobs first, then side jobs in fixed order; a kept local registration of an excepted job stays; each excepted side job prints `note: side-job-local harness/project-hooks.json <job>`. An unknown or repeated name, or all nine plugin jobs, is a usage error: exit 2, nothing written. [built]
- Tests: `init_apply.rs`: except_pre_compact_keeps_the_local_registration_and_applies_the_plan; `init_side_except.rs`: cli_accepts_side_job_exceptions, opt_in_writes_side_exceptions_and_replans_converted, side_job_label_only_when_named; `mir_init.rs`: except_rejects_an_unknown_job, except_rejects_a_repeated_job, except_rejects_all_nine_jobs. Carries: INV-14.

### SC-21 `--except` against an existing declaration or a pending Kit
- Given: (a) a declaration whose excepted set differs from `--except`; (b) a stock Kit with operations pending. When: `plan` or `apply` with `--except`.
- Then: (a) refused `except-differs`, also when only a side job differs; (b) refused `declaration-jobs` for a plugin job; a list of side jobs only is accepted and written into the declaration. [built]
- Tests: `init_apply.rs`: except_differs_adds_to_refusals_and_preserves_present_declarations, kit_with_pending_operations_refuses_except; `init_side_except.rs`: except_differs_flags_side_job_still_served, stock_kit_accepts_side_only_exceptions.

### SC-22 `--except pre-tool-use` beside a published guard
- Given: a published guard copy and its registration; the same document (a) also registers the shipped stop-audit job, (b) does not. When: `plan --except pre-tool-use`.
- Then: (a) refused `duplicate-delivery .claude/settings.json Stop`; (b) convertible, guard and document keep their bytes. [built]
- Tests: `init_side_except.rs`: cli_guard_exception_keeps_published_guard, cli_guard_exception_without_served_registration_converts; `init_guard_copy.rs`: cli_except_keeps_guard. Carries: INV-07.

### SC-23 `--keep-wrapper`
- Given: a Kit keeping its compact scripts whose `scripts/mir.sh` is its own. When: `plan` with the three compact exceptions, with and without `--keep-wrapper`.
- Then: with it, three writes and no wrapper write, `note: wrapper-kept scripts/mir.sh`, no console needed, and the record alone keeps the choice afterwards; without it, refused `copy-changed scripts/mir.sh`; on the stock Kit route, on opt-in, or with a record already naming the account console, refused `console-differs`. [built]
- Tests: `init_convert.rs`: kit_partial_plan_keeps_project_wrapper_when_confirmed, kit_partial_plan_refuses_project_wrapper_without_option, kit_project_wrapper_reads_converted_after_operations, kit_keep_wrapper_refused_outside_partial_route.

### SC-24 `--guard-index <file>` (the caller's extra index)
- Given: a Git root with a guard copy that only the caller's extra index lists, registered for Claude Code. When: `plan` or `apply` with `--guard-index` as below. Then: [built] as listed. Carries: INV-16, SEAM-17, SEAM-18.

| File given | Result | Tests |
|---|---|---|
| valid rows, one for the copy | copy deleted with its registration; receipt issued | `mir_init_options.rs`: guard_index_file_removes_listed_copy; `init_guard_copy.rs`: extra_index_version_removed, helper_matched_only_by_extra_index_deleted |
| missing, a folder, over 1 MiB | exit 2, `mir-init: --guard-index: <file>: not a regular file of at most 1 MiB` and usage | `mir_init_options.rs`: guard_index_missing_or_directory_is_usage_error |
| a link to a valid file | exit 2, the same line; the copy stays | `mir_init_options.rs`: guard_index_link_is_usage_error |
| malformed rows, or a row for a path the public index does not cover | refused `guard-index-invalid` | `mir_init_options.rs`: guard_index_malformed_refuses_plan; `init_guard_copy.rs`: extra_index_malformed_refused, extra_index_other_path_refused |
| given twice | exit 2, usage | `mir_init_options.rs`: guard_index_repeated_is_usage_error |
| none, copy in no index | refused `double-pre-tool-guard` | `init_guard_copy.rs`: without_extra_index_private_version_double_refused |

### SC-25 `--kind <id>` for each shipped kind, no declaration yet
- Given: a Git root without a declaration. When: `apply --kind <id>` for each kind below.
- Then: `mkdir harness`, write `harness/project-kind.json`, `mkdir .claude`, write `.claude/settings.json` (`enabledPlugins`), `mkdir .codex`, write `.codex/config.toml` (`[plugins."<key>"]` tables), then the declaration and `.gitignore`. Both files name every plugin of the shipped marketplace, `true` exactly for the kind's plugins. No shipped kind excepts a job, so the declaration is the central one; `--except` replaces a kind's list as a whole; no policy file is written. [built]

| Kind | Switched on besides `mir-core`, `mir-lifecycle-hooks`, `mir-mcp` |
|---|---|
| `app`, `operations` | `mir-code` |
| `consultation`, `documents` | `mir-content` |
| `pipeline` | `mir-code`, `mir-content` |

- Tests: `init_kind.rs`: declaration_gets_kind_excepts_when_absent, explicit_except_replaces_kind_except; `init_kind_codex.rs`: both_cli_lists_equal_kind_plugins; `init_kind_claude.rs`: settings_file_created_when_absent; `repo_kind.rs`: every_shipped_kind_validates. Carries: SEAM-15, INV-11.

### SC-26 `--kind` with a declaration, another recorded kind, or a bad id
- Given: (a) a declaration and no kind record; (b) a record naming another kind; (c) an unknown id; (d) `--kind` given twice. When: `plan` / `apply --kind app`.
- Then: (a) only the record is written, with `kind-skipped: harness/project-hooks.json exists` and one `kind-skipped` per settings file present; (b) refused `kind-differs`, while the recorded kind and no kind are not refused; (c) exit 2, `mir-init: unknown kind '<id>' (known: ...)`; (d) exit 2, usage. Existing files are never overwritten. [built]
- Tests: `init_kind.rs`: existing_declaration_records_kind_only, kind_differs_refuses, unknown_kind_lists_known, kind_never_overwrites_existing_files, later_plan_shows_recorded_kind; `mir_init_options.rs`: without_switch_plugins_declared_repository_is_record_only. Carries: SEAM-13, INV-11.

### SC-27 `--kind` rerun after a partial apply
- Given: an apply with `--kind` stopped after a prefix (opt-in, or a stock Kit whose rendered settings file becomes the switch file). When: the same command again.
- Then: the rerun finds its kind recorded, plans what is missing and ends with the tree of an uninterrupted run; the kind's settings write stands before the declaration write, and on opt-in, where the conversion edits that document, the conversion's own edit is a second write after it (SC-46). [built]
- Tests: `init_kind.rs`: apply_resumes_after_record_write_prefix (one stop after the switch writes, on an empty root: record kept, rerun plans the declaration and `.gitignore`); `init_kind_claude.rs`: every_prefix_of_kit_kind_plan_converges_on_rerun (every prefix; asserts the final tree, not the remaining suffix), stock_kit_conversion_with_kind_writes_fresh_settings (operation order), every_prefix_of_guard_kind_plan_keeps_a_guard_and_converges (opt-in, every prefix). Carries: INV-06, INV-19, SEAM-14.
- Then (rerun without `--kind` after only the record was written): the plan shows the recorded kind and plans none of its defaults; switches then need `--kind` with `--switch-plugins`. Known limit, not changed. [built] (`src/init_plan.rs` `plan_with_options`: kind defaults only for a given kind.) Tests: none.

### SC-46 Opt-in repository with a published guard copy, `--kind`, apply interrupted after each step
(Numbered after SC-45 because it was added later.)
- Given: a Git root with no Kit record and no declaration, holding a published guard copy (its bytes in the public guard index or the caller's extra index) registered in a hand-written `.claude/settings.json`; converted with `--kind <id>`; the apply stops after a prefix. When: the same command again.
- Then: two settings operations: first, before the declaration write, the current document with only the kind's switches added, with the document's digest as pre-image; second, after the declaration write, the conversion's registration edit with the switches inserted, with the first operation's digest as pre-image (these bytes equal the editor's result on the first write's bytes: flows-and-invariants, section 1.2). At every prefix the local guard script with its registration or the serving declaration remains, and a rerun after any prefix ends with the tree of an uninterrupted run, switches present. The `.codex/hooks.json` edit keeps the place the conversion gave it (SC-15). [built] (`src/init_plan/kind_claude.rs` `plan_switches`, `src/init_plan/kind.rs` `plan_kind`)
- Why only this route: on the stock Kit route the conversion only deletes an indexed rendering, which registers no guard, and the kind keeps one fresh switches-only write; a hand-edited file with `hooks` is refused `generated-changed`, and one without registers no guard; on the Kit route keeping compact scripts the renderer stays, so a switch insert is refused `kind-settings-rendered`, and a kept rendering that already holds every switch key is left untouched with the conversion's edit after the declaration (traced in `plan_switches`, no test); a declared repository with `--kind --switch-plugins` already has a serving declaration, so no gap arises. A copy in no index is refused `double-pre-tool-guard` (SC-09).
- Tests: `init_kind_claude.rs`: every_prefix_of_guard_kind_plan_keeps_a_guard_and_converges, composes_with_registration_removal (opt-in tree with the shipped stop-audit registration: two writes around the declaration, final bytes equal to the editor's result plus the switches). Test limit: no test applies the editor to the first write's bytes; the prefix test checks it only on its one tree. Carries: INV-04, INV-05, INV-06, SEAM-14.

### SC-28 `--switch-plugins`
- Given: (a) a converted repository with the central declaration; (b) the same, without `--kind`; (c) a hand-written `.claude/settings.json` with other members and some switch keys. When: `apply --kind app --switch-plugins`.
- Then: (a) the record and both switch files are written; a second run is unchanged; (b) exit 2, `mir-init: --switch-plugins needs --kind`; (c) only absent keys are inserted, an existing key keeps its value (`kind-skipped: <file> enabledPlugins.<key> exists`), every other byte (tabs, CRLF, number spelling, no final newline) stays. [built]
- Tests: `mir_init_options.rs`: switch_plugins_writes_switches_on_declared_repository, switch_plugins_without_kind_is_usage_error; `init_kind_claude.rs`: existing_entry_kept, other_members_keep_their_bytes (these two run the same insertion pass with `--kind` on a repository without a declaration). Tests for (c) with `--switch-plugins` on a declared repository: none. Carries: INV-11.

### SC-29 Settings files the kind cannot edit
- Given: (a) `scripts/render-hook-configs.py` that the plan keeps; (b) a `.claude/settings.json` that is no JSON object, has a non-object `enabledPlugins`, a byte order mark, invalid UTF-8 or duplicate `enabledPlugins` keys; (c) a `.codex/config.toml` that is not TOML or whose `plugins` is no table; (d) a generated `.codex/config.toml` (first line `# GENERATED FILE`, also behind a byte order mark) or a generator script entry, a dangling link included. When: `plan --kind <id>`.
- Then: (a) refused `kind-settings-rendered`, only when a switch would be inserted; (b) refused `kind-settings-unreadable`; (c) refused `kind-settings-invalid`; (d) without a generator that declares switch support, refused `kind-settings-generated` and nothing written for either CLI, unless every switch key is already present (then only skipped). A conversion already refused gains no kind refusal or line. [built]
- Tests: `init_kind_claude.rs`: renderer_present_refuses, renderer_kept_by_partial_kit_still_refuses, renderer_present_without_new_switch_is_not_refused, unreadable_settings_refused, refused_conversion_gains_no_claude_line; `init_kind_codex.rs`: invalid_toml_refused, generated_config_refused, generator_copy_refused, generator_link_refused, byte_order_mark_before_header_refused, generated_config_with_every_switch_only_skipped. Carries: INV-11.

### SC-30 Unreadable kind record
- Given: `harness/project-kind.json` that is not JSON, an array, another schema version, has an extra member, an invalid id, is a folder or a link. When: `plan`, `plan --kind app`, `apply --kind app [--switch-plugins]`.
- Then: every plan prints `kind: unreadable`; the record is never rewritten. With a declaration and no `--switch-plugins` (the record-only step) nothing is refused or written. Where writes beyond the record would be planned (no declaration, or `--switch-plugins`), refused `kind-record-unreadable harness/project-kind.json`. [built]
- Tests: `init_kind.rs`: unreadable_record_is_a_note, unreadable_record_refuses_writes_beyond_record. Carries: SEAM-13.

### SC-50 Repository-owned generator carries the Codex switches
- Given: a kind switch is missing from a generated `.codex/config.toml`, or that file does not exist yet, and a derivative generator declares support with the whole line `# mir:codex-plugin-switches=1`. When: `plan --kind <id>`, then `apply --kind <id>`.
- Then: the plan writes the Claude switches and the absent kind record, leaves Codex config bytes or absence as they were, and prints `kind-regenerate: .codex/config.toml` once (`kind.regenerate` in JSON). The operator reruns the generator after apply. Leading and trailing whitespace around the marker is accepted. A substring, a link or a generator the bounded plan reader cannot read does not declare support. If every Codex switch already exists, the plan only lists the Codex skips. If Claude refuses, the conversion is refused and there is no regeneration notice. [built]
- Tests: `init_kind_codex.rs`: marked_generator_defers_existing_config, marked_generator_defers_missing_config, generator_marker_must_be_a_whole_line, marked_generator_link_refused, oversized_marked_generator_refused, marked_generator_with_every_switch_only_skipped, marked_generator_after_claude_refusal_has_no_notice. Carries: INV-11.

## 3. Run time

### SC-31 Guard call in a repository without a usable declaration
- Given: no Git root, or a declaration that is absent, unreadable, invalid, of an old schema, linked, oversized, or does not serve `pre-tool-use`. When: the plugin guard entry (`project-hooks plugin pre-tool-use`, or the launcher) runs.
- Then: exit 0, no output, no worker started; the launcher leaves standard input unread. [built]
- Tests: `project_hooks_plugin_pre_tool_use.rs`: plugin_pre_tool_use_is_silent_without_admission; `guard_launcher.rs`: supervisor_unadmitted_starts_no_worker, guard_launcher_warmup_silent_unadmitted. Carries: INV-17, SEAM-01, SEAM-02.

### SC-32 First guard call in a converted repository
- Given: a converted Git root (central declaration, `.mir/` ignored), no central receipt, an account release record and console. When: a Read, Write or Bash call through the direct or plugin entry.
- Then: the central receipt is issued silently (both entries write the same bytes) and the call passes, exit 0; a policy block still applies (a write to a credential file exits 2). [built]
- Tests: `plugin_guard_bootstrap_layer.rs`: converted_project_issues_and_passes, direct_and_plugin_issue_same_bytes, layerless_project_keeps_policy_block. Carries: INV-02, INV-03, SEAM-05.

### SC-33 Ready central receipt whose facts hold
- Given: a central receipt for this root whose declaration and policy digests equal the files. When: guard calls after the account release changed its commit.
- Then: the central receipt keeps its bytes and modification time; the bootstrap gate reads ready. Plugin commit, package and console are not compared. [built]
- Tests: `plugin_guard_bootstrap_layer.rs`: ready_receipt_call_does_not_rewrite; `bootstrap_central_mode.rs`: central_ready_receipt_passes. Carries: INV-01, INV-03.

### SC-34 Declaration or policy changed after the central receipt
- Given: a ready central receipt; then the declaration is rewritten (still serving the guard), or the policy file is added, changed or removed. When: (a) the bootstrap gate is read without a guard call; (b) a guard call runs.
- Then: (a) state `invalid`, mode `central_form`; enforce exits 2 with `central_form: conversion incomplete; run mir-init plan <root>, then mir-init apply <root>, outside this session`; (b) the guard reissues the central receipt with the new digests and the call passes; the bootstrap gate then reads ready. [built]
- Tests: `bootstrap_central_mode.rs`: central_digest_drift_invalid; `plugin_guard_bootstrap_layer.rs`: converted_edit_reissued_and_ready, policy_drift_invalid_until_guard_reissues. Carries: INV-01, INV-03, SEAM-06, SEAM-09.

### SC-35 Guard excepted after the central receipt was issued
- Given: a ready central receipt; the declaration then excepts `pre-tool-use`. When: a direct guard call.
- Then: blocked, exit 2, with the conversion hint; the central receipt is not rewritten. A central receipt whose digest matches a declaration excepting the guard is invalid as well. [built]
- Tests: `plugin_guard_bootstrap_layer.rs`: guard_excepted_after_issuing_direct_entry_invalid; `bootstrap_central_mode.rs`: central_guard_excepted_declaration_invalid. Carries: INV-01, SEAM-05, SEAM-06.

### SC-36 Central receipt that is a link, partial, foreign or for another root
- Given: (a) the receipt path is a link to a valid central receipt elsewhere; (b) a dangling link; (c) a four-field central receipt without declaration and policy facts; (d) a central receipt naming another root; (e) a declaration that does not parse; (f) `.mir` is a link; (g) an adoption manifest beside a central receipt; (h) a central receipt with `status` `pending`.
- When (bootstrap gate read, no guard call): (c) to (f) read `invalid` with the conversion hint; (g) reads as an invalid adoption receipt, without the conversion commands; (h) reads `pending` with the hint. [built]
- Tests: `bootstrap_central_mode.rs`: central_receipt_without_facts_invalid, central_other_root_invalid, central_without_declaration_invalid, central_duplicate_key_declaration_invalid, central_linked_mir_invalid, central_with_manifest_is_adoption_invalid, central_pending_blocks_with_mir_init_hint.
- When (guard call): (a) blocked with the generic invalid line that names `setup.sh`, not the conversion hint, the link untouched; (b) gated `missing`, the link untouched. [built] Tests: `plugin_guard_bootstrap_layer.rs`: linked_valid_central_receipt_invalid, dangling_receipt_link_still_gated.
- When (guard call), continued: (c), (d) and (h) are reissued by the guard and the call passes, provided the repository is converted, the declaration serves the guard, no adoption manifest exists and `.mir` is no link, as in SC-34(b) and SC-39; (e) blocks on the direct entry, while the plugin entry exits 0 silently (SC-31); (f) and (g) stay invalid: (g) is never passed to the writer, because the guard's own check stops at the manifest first; (f) reaches the writer, which refuses `linked-mir`, only when the receipt is also not ready or a fact fails, otherwise only the bootstrap gate reads invalid. [built] (`src/pre_tool_use.rs` `issue_central_receipt`, `src/central_receipt.rs` `issue_with_console`) Tests: none.
- Carries: INV-01, INV-03, SEAM-10.

### SC-37 Guard excepted from the start; repository not converted
- Given: (a) a converted repository whose declaration excepts the guard; (b) a serving declaration while the plan still has a write; (c) an adoption manifest without receipt; (d) an adoption receipt whose manifest is gone; (e) a receipt `{"status":"pending"}` without a mode. When: guard calls.
- Then: (a) the direct entry is gated `missing`, no central receipt is issued, the plugin entry passes silently; (b), (c) gated `missing`, no central receipt; (d) blocked as invalid, the receipt kept; (e) gated `pending`, the receipt kept. [built]
- Tests: `plugin_guard_bootstrap_layer.rs`: excepted_guard_direct_entry_still_gated, unconverted_serving_project_gated_missing, manifest_without_receipt_still_gated, guard_keeps_orphaned_adoption_receipt, pending_receipt_still_gated. Carries: INV-02, INV-03.

### SC-38 Repository leaves "converted" while declaration and policy are unchanged
- Given: a ready central receipt; then the `.mir/` line is removed from `.gitignore`. When: the bootstrap gate is read; a session start runs.
- Then: the bootstrap gate still reads ready, since it compares only the recorded facts and does not re-plan [built] (`src/bootstrap_state.rs` `central`, `central_facts_hold`); the session start prints `[mir] central receipt not refreshed: not-converted` and keeps the central receipt [built].
- Tests: `project_hooks_plugin_session_start.rs`: session_start_not_converted_one_line (session start part); bootstrap gate part: none. Carries: INV-01.

### SC-39 Central receipt issue by `apply` and by the writer
- Given: a converted repository with, in turn: an adoption manifest; a guard exception; a plan that is not converted; a greenfield receipt; an adoption receipt without manifest; a central receipt of another root; `.mir` a link; no account console. When: `apply`, or the writer.
- Then: `receipt: not issued (<reason>)` with `adoption-manifest`, `guard-excepted`, `not-converted`, `foreign-receipt` or `linked-mir`, exit status unchanged; the orphaned adoption receipt is replaced only by `apply`; another root's central receipt is replaced with empty `observed`; without a console `plugin` and `console` are null. [built]
- Tests: `central_receipt_issue.rs`: manifest_present_not_issued, guard_excepted_not_issued, not_converted_not_issued, greenfield_receipt_kept, orphaned_adoption_receipt_replaced_only_when_asked, other_root_receipt_reissued, linked_mir_not_issued, no_console_records_nulls; `mir_init_options.rs`: apply_with_guard_excepted_prints_not_issued, apply_exit_code_ignores_receipt_refusal. Carries: INV-02, SEAM-05.

### SC-40 Session start in each runtime
- Given: a converted repository whose declaration serves `session-start` and the guard. When: `project-hooks plugin session-start` runs from the plugin cache of the Claude home, then from the one of the Codex home.
- Then: the central receipt is issued or refreshed and `observed` gains `claude`, then `codex`, with the plugin commit; an unchanged central receipt keeps inode and time; after a declaration edit only the declaration fact changes. In a Codex session the project memory index is printed as a block; in a Claude session, and for a program in neither cache, nothing is printed, and the latter adds nothing to `observed`. Exit 0, no program started. [built]
- Tests: `project_hooks_plugin_session_start.rs`: the_place_of_the_program_names_the_client, a_variable_does_not_make_a_codex_session, session_start_records_runtime, session_start_unchanged_keeps_mtime, session_start_refreshes_after_declaration_edit; `src/session_start_memory/tests.rs`: codex_flag_and_served_declaration_print_exactly_the_block. Carries: SEAM-04, INV-13.
- Nothing reads `observed`. [built]
- Then (registration): the plugin hooks file registers `plugin session-start` as the second command of the first `SessionStart` group, timeout 30, with a Windows command. [built] Tests: `plugin_side_job_registration.rs`: registers_session_start_side_job_once, registered_side_jobs_pass_the_stub_arguments, registered_side_jobs_absent_binary_never_block.

### SC-49 Project's own session-start or pre-merge gate registration beside the served job
- Given: (a) `.codex/hooks.json` holds a `SessionStart` group whose matcher is not `^compact$` while `session-start` is served (by the declaration, or by the central declaration a project without one would receive) and the plan keeps that document; (b) a project's own pre-merge gate registration while `pre-merge-gate` is served. When: `plan`, `apply`.
- Then: (a) `note: own-session-start .codex/hooks.json`, also printed by apply; none for a compact-only group, for a Claude Code settings document, when `session-start` is excepted or not selected, or on a Kit route over a legacy definition [built] (`src/init_plan.rs` `plan_with_options`); (b) `note: own-pre-merge-gate <path>` for each settings document the plan keeps whose `PreToolUse` names `.claude/hooks/pre-merge-gate.sh`, none when the job is excepted or on a Kit route over a legacy definition [built] (`src/init_plan.rs` `own_pre_merge_gate`, `plan_with_options`).
- Tests: `init_side_detect.rs`: codex_session_start_noted_when_served, compact_only_or_claude_session_start_not_noted, session_start_note_absent_when_excepted; `init_apply.rs`: adoption_converts_both_documents_and_only_shipped_copies (the note in apply's output); `init_side_detect.rs`: own_pre_merge_gate_noted_when_served for (b). Carries: SEAM-04, SEAM-20.

Each note identifies a local registration that duplicates a job selected for plugin delivery.
The project may remove the duplicate once it verifies delivery of that plugin job on the host.
The note reports the plan's selection and provides no evidence that the plugin is installed.

### SC-41 Session start not served, or refused
- Given: a declaration excepting `session-start` or the guard, an invalid declaration, none, or a kept adoption receipt. When: `project-hooks plugin session-start`.
- Then: silent exit 0, nothing written; with a foreign receipt one line `[mir] central receipt not refreshed: foreign-receipt`, exit 0. [built]
- Tests: `project_hooks_plugin_session_start.rs`: session_start_excepted_writes_nothing, excepted_job_silent, invalid_declaration_silent_exit0, undeclared_project_silent_exit0, session_start_keeps_orphaned_adoption_receipt. Carries: SEAM-03, SEAM-04.

### SC-42 Pre-merge gate
- Given: (a) a declaration serving `pre-merge-gate`, policy `merge_gate.mode` `pr_gate`; (b) mode `off` or no policy; (c) no declaration, or one that excepts or does not select the job; (d) a declaration file that exists but cannot be used. When: `project-hooks plugin pre-merge-gate` on a Bash merge command.
- Then: (a) blocks exactly like the direct job, at the admitted root; (b) exit 0, input unread; (c) silent exit 0; (d) the file cannot be read (a link at the file or at `harness`, a folder, over 65,536 bytes, a wrong first byte), its bytes are not a readable JSON object (not UTF-8, truncated), or it is a JSON object with a `delivery` member that fails the declaration parse (another schema version): one standard error line `[merge-gate] the gate did not run: <root>/harness/project-hooks.json cannot be used`, exit 0, stdin and policy unread. Only this job prints the line; a project whose declaration carries `delivery` with an older schema version sees it on every Bash call. A readable JSON object without `delivery` (the shipped legacy hook definition, or a minimal object) is no declaration: silent exit 0, as (c). [built] (`src/project_hooks.rs` `main`)
- In (d) the guard still refuses by the rules that need no declaration, and each session hears once that the hooks are off and how to repair the file. [built] (`src/pre_tool_use.rs` `run_undeclared`; test `a_session_hears_once_of_an_unusable_declaration`)
- Then (registration): the plugin hooks file registers `plugin pre-merge-gate` on `PreToolUse` in its own group with matcher `^(Bash|PowerShell)$`, timeout 90, with a Windows command. [built] Tests: `plugin_side_job_registration.rs`: registers_pre_merge_gate_for_the_two_shells_only, registered_pre_merge_gate_relays_status_2, registered_side_jobs_absent_binary_never_block.
- Tests: `project_hooks_plugin_pre_merge.rs`: plugin_pre_merge_served_blocks_restricted_string_like_direct, plugin_pre_merge_served_consistency_failure_blocks_like_direct, plugin_pre_merge_served_mode_off_exits_zero_unread, plugin_pre_merge_undeclared_project_is_silent_and_reads_nothing, plugin_pre_merge_uses_admitted_root, plugin_pre_merge_unserved_project_is_silent (c, and the objects without `delivery`); plugin_pre_merge_unusable_declaration_one_line_gate_not_run, plugin_pre_merge_line_only_for_an_unusable_declaration (d). Carries: SEAM-04, INV-13, INV-17.

### SC-43 Memory sync and the account console
- Given: a central receipt whose `console` names an executable and its digest; `harness_a.toml` present. When: `project-hooks post-edit-memory-sync` after an edit of a durable file.
- Then: (a) the recorded path equals the account console resolved now: the live console runs `context sync --db <project>/.mir/memory.db`, also after a release replaced it (the recorded digest is not the proof); (b) the central receipt names another path: `[mir-memory] durable edit was not indexed: external Mir CLI is unavailable`, exit 1, nothing run; (c) no account console resolves: the same line, exit 1; (d) a `cli` member wins and keeps its digest check (`... hash changed`, exit 1). [built]
- Tests: `post_edit_memory_sync.rs`: central_console_runs_context_sync, central_console_update_runs_live_console, central_console_other_path_unavailable, central_console_without_account_console_unavailable, cli_wins_over_console, cli_hash_change_still_warns. Carries: INV-10, SEAM-11, SEAM-27.

## 4. Availability

### SC-44 Launcher binary missing or not runnable
- Given: a converted repository; the plugin's `bin/guard-launcher` is missing, not executable, a link, fails its `--mir-warmup` probe, or `MIR_NATIVE_HOOKS=0`. When: a tool call reaches the plugin's `PreToolUse` registration of the launcher.
- Then (today): the registered command skips the launcher and exits 0 without a line, so the call is allowed and the central guard does not run; exit statuses 64, 126 and 127 of a started launcher are treated the same way [built] (`plugins/mir-lifecycle-hooks/hooks/hooks.json`, the `guard-launcher PreToolUse` command). The start of a session says that `guard-launcher` does not start, on every system [built] (`src/guard_start.rs` `session_notice`). Tests: `plugin_guard_registration.rs`: registered_guard_absent_linked_disabled_pass, registered_guard_relays_status_2.
- [open] What happens when the launcher cannot run: the owner decides; the choices, in this order: (1) the conversion refuses when the launcher is not placed, and afterwards the wrapper allows with one visible line; (2) the wrapper blocks when the launcher cannot run, with the rebuild command reachable; (3) the wrapper allows silently, as today, and records only what it can.
- Fact: nothing in the conversion checks that the launcher is in place before a local guard registration is removed. [built] (`src/init_plan.rs` `plan_with_options`)
- [open] The hook timeout is 8 s against a launcher budget of 7.5 s: measured at the live check. Carries: INV-09.

### SC-45 Windows
- Defined today: the launcher runs the worker in a Job Object with the budget of the Unix one; when the worker does not answer, the call is allowed and says that nothing checked it [built] (`src/guard_launcher/threaded.rs`). The bootstrap state is judged there as on Unix, with the paths of Windows [built] (`src/bootstrap_state.rs` `evaluate`), and the gate holds [built] (`src/pre_tool_use.rs` `run_for_project`). Every registration carries a `commandWindows` that starts the program itself [built] (`hooks.json`). A command is read as Bash or as PowerShell by client and tool [built] (`src/hook_shell.rs`, `src/power_read.rs`). Tests: `tests/windows_truth.rs`, `tests/guard_windows.rs`, `tests/plugin_hook_commands.rs`, run by `.github/workflows/windows.yml`.
- Not defined: behaviour in a session of a client on Windows, and the Windows-only `recovery_file` path cases [open], decided by a check on Windows. Carries: SEAM-22.
