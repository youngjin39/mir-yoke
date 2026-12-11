---
name: runtime-continuity
description: Keep work continuous after a runtime lifecycle transition without assuming repository-specific authority. Use when resuming a session, reconciling compacted context, or deciding what must be revalidated before continuing. Also use when a person asks for a harness behaviour in this repository.
---

# Runtime Continuity

Re-establish the current task from the repository-owned cursor and active evidence before acting.

Use the [default work method](references/default-work-method.md) steps that help the task; its finish check always applies.

Keep repository policy, paths, state, and write authority owned by the target repository. The four common handlers provide bounded continuity context and handoff checks without granting authority or writing files.

When a person asks for a harness behaviour here, follow [project settings](references/project-settings.md):
match it in `references/settings-catalog.json`, then apply it, confirm it, or append one
request line to `harness/requests.jsonl`.

The [mechanical handoff packet](references/handoff-packet.md) uses the common
UserPromptSubmit/PreToolUse/Stop hooks without adapters or persisted state. It supplies
pins and owner boundaries only on narrowly detected agent handoff requests, and checks
final packets from the explicit transcript tail. PreToolUse guards commands and file
writes during narrowly detected handoff turns under owner prohibitions. SessionStart
uses the native continuity reminder.
Missing native events, transcript evidence or retry flags are coverage gaps;
offline fixture checks do not prove live runtime delivery or activation.

The twelve opt-in project entries (`PreCompact`, `PostCompact`, two on `SessionStart`, one with
`^compact$`, `Stop`, `StopFailure`, `UserPromptSubmit`, `SessionEnd`, two on `PostToolUse` and
two on `PreToolUse`, one with `^Bash$`) are silent
without a valid plugin-form declaration in `harness/project-hooks.json`. For an opted-in
repository, they read and write its handoff file, logs and memory index as their jobs require.
The published binary pins predate plugin delivery. A release must rebind them before these
entries can deliver events. Live delivery and hook-trust behavior in either CLI remain unobserved.

Lifecycle event logic runs only in admitted native binaries. The Windows launcher
still requires Python. Missing or disabled native availability is silent for
common SessionStart/UserPromptSubmit and reports PreToolUse and Stop unavailability
with bounded stderr diagnostics and exit 0. See the
[delivery contract](references/handoff-packet.md#delivery-boundary). Review and
acknowledge the fresh package tree; recovery uses source/version rollback.
