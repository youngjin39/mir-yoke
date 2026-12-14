# Plan

## Active task: release v0.15.0 (central platform)

Mir Harness decision D-103 records the owner's release order under ADR-86.
This release covers plugin delivery of the guard and project hooks, mir-init
planning and conversion, central receipts, guard supply records and notices,
and knowledge facts in the plan.

Prepare and review the source commit first. Build native artifacts from that
commit for all five targets. Bind the artifacts, CLI pin and lock source in
the next commit, then verify release readiness against the staged artifacts.

The previous release and mir-init cursors are in `tasks/change_log.md` under
"2026-12-15 - v0.15.0 release: superseded plan cursor (verbatim)".
