# Plan

## Active task: release v0.15.1 (Mir Yoke central delivery)

Mir Harness decision D-104 records the owner's order to finish the remaining
conversions. This patch keeps hook sources during conversion, switches Mir
Yoke to central delivery and fixes test isolation. It also ships the changes
from the unchanged v0.15.0 tag whose GitHub Release was never published.

Prepare and review the source commit first. Build native artifacts from that
commit for all five targets. Bind the artifacts, CLI pin and lock source in
the next commit, then verify release readiness against the staged artifacts.

The previous release cursor is in `tasks/change_log.md` under
"2026-12-15 - v0.15.1 release: superseded plan cursor (verbatim)".
