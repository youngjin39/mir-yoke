---
title: Global Policy Inheritance and Cross-Runtime Agent Contracts
type: template-adr
created: 2026-08-29
updated: 2026-12-25
status: accepted
amends: [adr-84]
supersedes: [adr-09, adr-60, adr-61, adr-65]
amended_by: [adr-88, adr-89]
schema: docs/templates/_schema/adr.schema.json
---

# ADR-85 — Global Policy Inheritance and Cross-Runtime Agent Contracts

## 1. Context

Project configuration has a higher precedence than the configuration of the account. A value that a
generated project file sets therefore hides the value that the operator chose for all projects.
Claude Code and Codex also expose different operations for the same agent work.

## 2. Decision

### 2.1 Operator-owned global policy

Approval, permissions, native collaboration, the default model and effort of sub-agents, context
inheritance, concurrency and lifecycle limits belong to the operator-owned global policy or to a
higher authority that the operator selects. Generated project configuration for Codex sets no
`approval_policy`, no root table `[agents]` and no `features.multi_agent`.

One policy covers both CLIs. The account file supplies the shared values: delegation mode, models,
efforts, routes and limits. A release carries the defaults, and the first session after an install
writes them ([Global settings](../operations/mir-init.md#global-settings)).

A project sets its own mode in the family `delegation` of `harness/project-policy.json`. Without one
the account file decides, and without that the mode is `unrestricted`
([Where the delegation mode is set](../operations/mir-executor-sync.md#where-the-delegation-mode-is-set)).
Of `config/model-routing.lock.json`, the parts `routes`, `claude` and `agent_criteria` are the
project's own; its `policy` counts only without a valid account file.

### 2.2 The Main owns the work

The CLI that the user opened is the Main. It owns the scope, the plan, the integration, the commits,
the judgment of the checks and the last word to the user.

- The Main decides whether work is delegated
  ([ADR-73](adr-73-proportional-guidance-first-harness.md)). Routing rules hold for delegated work
  only. A route that is not available makes that route unavailable, not the task.
- Delegated changes that need isolation run in a linked worktree that the Main makes
  ([A task for Codex](../operations/mir-executor-sync.md#a-task-for-codex)). `mir executor` refuses a
  Codex run in the main worktree.
- The Main accepts a result on the changed paths and the output of the checks, not on the report.
- A delegated agent does not write `tasks/plan.md`. The guard refuses it.

Messages of the guard and of the executor cite these rules as "ADR-60 R5" and "ADR-60 section 16 D3".

### 2.3 Agent contracts

- `execution_backend` in the frontmatter of `.claude/agents/<name>.md` names the runtime that runs the
  agent, `claude` or `codex`. No other place decides it for that agent.
- Contracts name what the agent does, not the tool sequence of one host. They prescribe no deferred
  tool lookup, no spawn and wait sequence and no thread or depth number.
- `mir policy resolve --category <category>` resolves a route.
- Read-only is written in the frontmatter. The generator turns `disallowedTools: Write, Edit` into a
  read-only Codex sandbox and never infers it from a name. A read-only agent hands an authorized edit
  back to the Main.
- Claude model frontmatter and Codex pins are separate. Generated Codex agents carry no `model` and no
  `model_reasoning_effort`, so the account's routing applies.

### 2.4 Codex transport

`mir executor` works through `codex app-server`. The ban on raw `codex exec`
([ADR-69](adr-69-codex-exec-ban-mcp-only.md)) holds on every route.

A Claude Main starts Codex from its shell tool:

```bash
node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...
```

No Claude sub-agent starts Codex. The gate refuses it before it looks at the mode and at the escape.
Only the exact text `allowed` at `delegation.claude_sub_agent_codex_launch` in the account file makes the
call follow the ordinary rules. No project file can grant it.

### 2.5 Skills that come from outside

Common skills come from the role plugins ([ADR-90](adr-90-role-plugins-and-common-hooks.md)). A project
registry marks them `external` or leaves them out. Nobody recreates a local copy to satisfy a registry.

## 3. Source and generation boundaries

- Agent behavior is written in `.claude/agents/*.md`, Codex generation in
  `scripts/generate_codex_derivatives.sh`.
- `AGENTS.md`, `.codex/` and `.codex-sync/manifest.json` are generated and not edited by hand.
- `.mir/capability-lock.json` is compared with a committed revision only, because it proves the content
  of Git objects.

## 4. Consequences

- A project no operator prepared still follows the operator's policy.
- Agent contracts stay valid on hosts with different collaboration operations.
- A reader finds the read-only rule in the source and not in the logic of a generator.

## 5. Out of scope

Values of routes, concurrency, approval and permission profiles, and the frontmatter schema of Claude
agents.

## 6. Verification

`tests/test_codex_derivation_script.py` holds the generated configuration and agents. The tests of the
native crate hold the gate, the guard and the refusal of a run in the main worktree
(`native/handoff-packet/tests/delegation_gate.rs`).

Earlier wording: [the text before 2026-12-25](../_archive/decisions/adr-85-global-policy-inheritance-and-agent-contracts-2026-12-25-historical.md).
