# Plan

## Active task: release v0.16.0 (central derivative composition)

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
