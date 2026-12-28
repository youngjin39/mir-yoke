---
name: repo-maintenance
description: "Inspect a project on request (project inspection, checkup or health check): the 22-item maintenance audit with Anthropic's prompt-audit and harness-audit. Also rechecks an earlier inspection."
---

# Repository Maintenance

## Bounds
- Read, review and status requests stay read-only. A fix request authorizes in-scope edits and relevant checks only.
- Commit, push, tag, release, protected paths, secrets and memory-store writes follow the repository's
  own authority rules. Use only documented commands for memory and generated files.
- Move stale or duplicate material verbatim to the repository's log or archive and leave a pointer.
  Never delete a rule, decision or lesson.
- Relaxing a constraint means removing duplication, dead checks or gates for removed features. It never weakens a safety guard.
- Parity repairs may add non-blocking context or logging, or remove leftovers. Never add restrictions, recreate owner-removed hooks, or block previously allowed behavior.
- A change that contradicts an accepted decision record or recorded owner intent is listed for the owner, not applied.
- Use a concept (fleet registry, bootstrap receipt, memory store, provider lock) only when the repository declares it.

## Checklist
Mark each item done, no change needed (with evidence), or skipped (with a reason).
1. Consistency: profile, declared paths and commands match reality; docs match code; references resolve; generator parity holds.
2. Operating base: scripts, configs and hooks of removed features; dead entries.
3. Documents: plans, checklists and decision records state current facts. History is not rewritten.
4. Archiving: stale explanations, detailed history and duplicates move to the log or archive.
5. Context: always-loaded files stay minimal, procedures load on demand, one cursor is active.
6. Database, memory and relation graph: integrity, size, stale or source-less records and broken relations, repaired
   through documented commands. Diagnose from a stable snapshot that includes the WAL of open connections.
7. Harness: excessive, duplicated or dead constraints are relaxed; both clients agree, within Bounds.
8. Skills and agents: unused or duplicate capabilities, stale model or tool names, broken frontmatter.
9. Instruction docs: CLAUDE.md and AGENTS.md stay within size limits and carry the same rules for both runtimes.
10. Rules and lessons: each rule has one home, and lessons live in the declared place. Apply the
    [improvement loop](references/improvement-loop.md).
11. Architecture: the overview matches the actual layout and lists no removed components.
12. Flag rules that force delegation or assign sub-agents. Preserve the central default model and effort, `force_codex` and the block on Claude sub-agents where configured.
13. Continuity: one cursor, one resume pointer, one status projection and one evidence log.
14. Work context: one retrieval query returns relevant anchors, when retrieval is supported.
15. Token efficiency: size of session-start and hook output, always-loaded files, oversized routine reads.
16. Test health: the whole suite runs by default, stays hermetic, holds under load, and new regression tests fail without
    their fix. Run the declared improvement measurement when there is one.
17. Code, security, dependencies: real defects, exposed secrets, vulnerable or outdated dependencies, licenses.
18. Integrity evidence: locks, ledgers, receipts, audit chains and baselines are renewed through their documented commands after edits. Never fabricate provenance.
19. Runtime behavior: hooks fire, plugins and skills load, tool servers connect, CLI versions match. Static documentation is not proof.
20. Open decisions: every pending owner decision is listed once, with both sides and what it blocks. List improvement
    items past their due date; in a decision register every line cites its source.
21. Main-runtime parity: either Claude CLI or Codex CLI is Main and recognizes the same current rules, memory, design records, hooks, workflows and user intent. Run the [parity probes](references/runtime-parity.md).
22. Agent, Loop, Graph and Ontology engineering: judge each axis against what the repository declares and uses, with a
    verdict, evidence and the smallest useful improvement, or the reason for none. Add no unused machinery.

## Anthropic audits
In Claude Code, an inspection of a project also runs the bundled skill `claude-api` twice: with the
argument `prompt-audit` for items 8, 9 and 12, then with `harness-audit` for item 7. Follow each guide as
the installed version states it; its patterns change with the models.
- Both end in findings with file and line and a proposed diff. Apply that diff only on a separate fix request.
- Bounds hold for them: protected and private paths stay closed, and session transcripts are read only
  when the owner names them. A finding against a recorded decision goes to the owner with both sides.
- `harness-audit` ends early when no code calls Claude; report that as its verdict.
- On a repeated inspection, say which earlier findings are repaired, declined or still open.
- A client without this skill, such as Codex, reports both audits as not run and names Claude Code as the
  place to run them. Never rebuild them from memory.

## Workflow
1. Read the repository's contract and profile. Record the request in its cursor only when the request authorizes writes.
2. Start from a clean or snapshotted worktree, so that changes can be attributed.
3. Run the checklist and the Anthropic audits. `mir-core:governance` and `mir-core:verify` hold the
   procedures for single items, and so do `mir-code:testing` and `mir-code:code-review` where the project has them switched
   on; elsewhere use the project's own checks. Handle each of several repositories under its own contract.
4. Verify with the repository's documented tests and gates, and re-run them yourself before you accept delegated work.
5. Report each of the twenty-two items and each Anthropic audit, then changed files, sizes of the instruction docs
   before and after, checks with pass and fail counts, fail-first evidence, integrity evidence to renew, owner decisions and residual risks.

Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan). The order of remedies in the improvement loop.
