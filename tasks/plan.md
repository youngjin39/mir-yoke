# Plan

## Active task: supplier native self-generation

The current writer brief owns this bounded supplier cutover.
Implement the reviewed `sections` composition record, candidate-native supplier
entry, portable adopter compatibility, sync readers, tests, CI wiring and
classification. Preserve every tracked derivative byte. Keep release pins,
tags and generated Codex files unchanged. The earlier design's other slices
are outside this task. The previous release cursor remains below as evidence.

Request matrix and acceptance evidence:

| Scenario | Required outcome | Evidence |
| --- | --- | --- |
| Damaged supplier record | Refuse through both public entries without writes | `test_supplier_entry_uses_candidate_composition` |
| Supplier drift check | Exit 1, report the changed file, preserve filesystem state | `test_supplier_check_reports_drift_without_writing` |
| Candidate source changes | Rebuild the source checkout, never select an installed console | `test_supplier_rebuilds_changed_candidate_source` |
| Stale owned output | Remove stale files only in a disposable checkout | `test_supplier_cleans_stale_owned_files_in_place` |
| Invalid staging directory | Refuse nonempty output without changing it | `test_supplier_refuses_nonempty_output_without_writing` |
| Supplier output | Match the independent Python oracle and tracked derivatives | Native parity test and sync verifier |
| Portable adopters | Retain existing legacy behavior and bootstrap contracts | Generator, capability and greenfield regression suites |
| Candidate CI | Require self-check and live parity; retain Windows legacy tests | Focused workflow contract |
| Publication boundary | Classify the record as removable maintainer tooling | Classification test and refreshed adopter payload |

Fail-first evidence and final validation belong in `tasks/change_log.md`.

## Previous task: release v0.16.0 (central derivative composition)

The owner authorized the Mir Harness generator integration release. This minor
release adds opt-in `mir generate-derivatives --composition` and central reviewer
support in the Project Agent Kit recipe, schema and evidence tooling.

Prepare and review the source commit first. Build native artifacts from that
commit for all five targets. Bind the artifacts, CLI pin and lock source in
the next commit, then verify release readiness against the staged artifacts.

The previous release cursor is in `tasks/change_log.md` under
"2026-12-16 - v0.16.0 release: superseded plan cursor (verbatim)".

### Central derivative release candidate (after v0.16.0, not released)

Local commits on top of v0.16.0 collect the renderer corrections that the
remaining consumers need before they can use `mir generate-derivatives
--composition`. The first three: generated Claude hook settings of a recognized
project-hook renderer count as their own destination preimage, so a supplier
checkout can generate and check in place; MCP server `cwd` is projected into
the Codex table; and no empty `.codex/agents` folder is created when no agent
renders. Further renderer items follow before the candidate is rehearsed and a
release is requested. Release pins stay unchanged until that release.
