<!-- GENERATED FILE: edit config/project-hooks.json or scripts/generate_codex_derivatives.sh and regenerate. -->

# Codex runtime

`.codex/hooks.json` is generated from `config/project-hooks.json`. The same definition renders
Claude and Codex registrations, while runtime-specific events and timeout limits remain explicit.

## Trust boundary

Project-local Codex configuration loads only after the project is trusted. Non-managed hooks also
require review of their current hash before they run. Use `/hooks` to inspect sources and trust or
disable each hook. Until both trust steps are complete, hook-based safety and continuity behavior is
inactive; repository instructions and explicit verification remain authoritative.

## Permission boundary

The generated root configuration does not select `approval_policy`.
It does not select `sandbox_mode`, `sandbox_workspace_write`, `default_permissions`, or agent routing defaults.
Operator-owned user or managed configuration remains authoritative for approval, permissions,
default sub-agent models and effort, concurrency, and native collaboration enablement.
Write-capable generated agents inherit that selection; mechanically read-only reviewers retain
`sandbox_mode = "read-only"`.

## Maintained events

`PreToolUse`, `PermissionRequest`, `PostToolUse`, `SessionStart`, `PreCompact`,
`PostCompact`, `Stop`, `SessionEnd`, and `UserPromptSubmit` are generated for Codex.
Maintainer `SessionEnd` uses Codex's three-second limit. `UserPromptSubmit` emits the same
advisory search-candidate hint as Claude; it never runs retrieval or blocks a prompt.
`StopFailure` remains Claude-only because Codex has no such event. ADR-84 section 2.5 holds the
rule that `UserPromptSubmit` runs in both CLIs. The compact-only Project Agent Kit
template intentionally ships only its compact lifecycle.

## Wire format

Shared adapters parse `tool_name` and `tool_input`. Current Codex `apply_patch` sends the
unified patch in `tool_input.command`; maintained adapters accept that field first and retain older
`input`, `patch`, and `content` fallbacks for compatible runtimes.

Regenerate with `scripts/generate_codex_derivatives.sh`. Do not edit generated Codex files directly.
