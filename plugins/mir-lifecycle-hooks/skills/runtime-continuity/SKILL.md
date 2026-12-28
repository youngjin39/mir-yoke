---
name: runtime-continuity
description: "Resume work after a compaction or restart, answer the handoff check of the hooks, or set up in a project a behaviour of the harness that a person asks for, such as a hook or a reminder."
---

# Runtime Continuity

- **Resuming.** Re-establish the task from the repository's own cursor and current evidence before you act. Policy,
  paths, state and write authority stay with the repository; a hook adds context, never permission. After a
  compaction a session gets the first 8,192 bytes of the handoff: keep that file below 8,000, the present state on top.
- **Method.** Use the steps of the [default work method](references/default-work-method.md) that help the task; its
  finish check always applies.
- **A harness behaviour that a person asks for.** Follow [project settings](references/project-settings.md): match it
  in `references/settings-catalog.json`, then apply it, confirm it, or append one request line to
  `harness/requests.jsonl`.
- **A handoff to or from another agent.** The common hooks supply pins and check the text; read
  [the handoff packet](references/handoff-packet.md) when they speak up, or for
  [what a missing program means](references/handoff-packet.md#delivery-boundary).
