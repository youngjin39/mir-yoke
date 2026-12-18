---
name: runtime-continuity
description: "Resume after lifecycle changes, check handoff authority or resolve requested project settings."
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

For opt-in hooks and release pins, read [event delivery](references/handoff-packet.md#events-runtime-evidence-and-budgets).
For native availability and recovery, read the [delivery contract](references/handoff-packet.md#delivery-boundary).
Review and acknowledge the fresh package tree. Recover by rolling back the source or version.
