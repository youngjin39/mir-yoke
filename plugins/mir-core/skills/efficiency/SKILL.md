---
name: efficiency
description: "Audit context costs, per-turn instruction load or repository AI readiness."
---

# Efficiency

Use structured reports for Claude Code and Codex usage, not a dashboard implementation.
For AI readiness, report strengths, gaps and evidence without inventing numerical scores.

When asked to evaluate local instructions, measure against this baseline on permitted surfaces.

Terse-output baseline: use no sycophantic openers or closers; do not restate the request;
lead with the result or answer; offer no unsolicited suggestions beyond the task.
Expand when ambiguity, safety, verification or operational risk needs it.
Preserve exact commands, paths and identifiers.

Inspired by drona23/claude-token-efficient at 0d30a6d.

## Workflow
1. Keep the audit read-only and define the time range, repositories, and evidence sources before collecting data.
2. Measure repeated instruction load, oversized startup context, duplicate tool calls, avoidable file reads, and rework caused by missing repository structure.
3. For AI-readiness, qualitatively review instruction discoverability, modular boundaries, verification entry points, durable state, security boundaries, documentation freshness, and cross-runtime parity.
4. Distinguish observed counts from estimates. State the formula and confidence for every cost or savings estimate.
5. Rank actions by expected saved effort divided by implementation risk, and preserve exact commands, paths, identifiers, and safety warnings.

For on-demand instruction-change comparisons, read [per-turn input inventory and always, conditional or historical placement](references/instruction-change-evaluation.md).

For real cache-miss evidence, use [manual prompt-cache diagnosis](references/observed-cache-misses.md).
