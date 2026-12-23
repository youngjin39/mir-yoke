---
title: Global Policy Inheritance and Cross-Runtime Agent Contracts
type: template-adr
created: 2026-08-29
status: accepted
amends: [adr-09, adr-84]
amended_by: [adr-88, adr-89]
schema: docs/templates/_schema/adr.schema.json
---

# ADR-85 — Global Policy Inheritance and Cross-Runtime Agent Contracts

## 1. Context

Mir Yoke is a public template, not an operator policy bundle. Its generated project Codex
configuration nevertheless selects an approval policy, native-agent concurrency and depth, and
native collaboration enablement. Project configuration has higher precedence than user-global
configuration, so those generated values can override an operator's evaluated fleet policy.

The maintainer agent sources also retain one deprecated native-tool loading sequence and fixed
thread/depth assumptions. Read-only Codex sandbox generation partly depends on agent slugs instead
of source metadata. Existing repositories may additionally keep local skill registry entries after
the same common skills move to plugin delivery.

## 2. Decision

### 2.1 Operator-owned global policy

Generated project Codex configuration will not select `approval_policy`, a root `[agents]` table,
or `features.multi_agent`. Approval, permissions, native collaboration enablement, default
sub-agent model and effort, context inheritance, concurrency, and lifecycle limits belong to the
operator-owned global policy or another higher authority selected by the operator. Mir Yoke keeps
only project-owned options such as hook activation and project documentation limits.

### 2.2 Runtime-neutral agent contracts

Maintainer agents will use the supported MCP or native collaboration operations exposed by the
current host. They will not prescribe a deferred tool lookup, a named legacy tool bundle, a fixed
spawn/wait/close sequence, or repository-owned thread and depth constants. Category routing is
resolved through `scripts/mir.sh policy resolve --category <category>` and explicit fields are
passed when the active policy requires them.

Read-only behavior is authored in agent frontmatter. The generator maps
`disallowedTools: Write, Edit` to a read-only Codex sandbox and does not infer permissions from an
agent slug. An authorized edit request for a read-only advisor is returned to the control-plane
main rather than executed by that advisor.

### 2.3 Cross-runtime model boundary

Claude model frontmatter and Codex custom-agent pins are separate runtime surfaces. This decision
does not remove the maintainer pack's Claude `model:` fields or make the Claude agent schema more
permissive. Generated Codex custom agents remain unpinned by omitting `model` and
`model_reasoning_effort`, so active global routing can apply unless a separately evaluated Codex
exception is intentionally authored.

### 2.4 Externally supplied skills

Mir Yoke continues to publish common role skills through three skills-only namespaced plugins.
ADR-90 separately admits the exact read-only lifecycle hook package; ADR-88 still requires a
separately named and reviewed package for any other hook or MCP supply.
Existing repository
registries that still describe those skills as local must mark them `external` with an `external`
source path, or remove the entries when their schema discovers runtime capabilities directly.
Maintainers must not recreate raw local skill directories merely to satisfy an obsolete registry.

## 3. Source and generation boundaries

- Author agent behavior in `.claude/agents/*.md`.
- Author Codex generation in `scripts/generate_codex_derivatives.sh`.
- Generate `AGENTS.md`, `.codex/`, and `.codex-sync/manifest.json`; do not hand-edit them.
- Keep Starter and Project Agent Kit payloads unchanged.
- Reconcile `.mir/capability-lock.json` only against a committed source revision because the lock
  proves Git object content, not uncommitted worktree bytes.

## 4. Consequences

- User-global or managed Codex policy is no longer shadowed by the public template.
- Native agent contracts remain valid across hosts with different collaboration operations.
- Read-only enforcement is reviewable at the canonical source instead of hidden in slug logic.
- Claude-specific routing can be evaluated independently without weakening Codex global routing.
- Legacy skill registries receive an explicit migration path without duplicating plugin bodies.

## 5. Out of scope

- Selecting global model routes, concurrency values, approval behavior, or permission profiles.
- Removing Claude model pins or changing the agent frontmatter schema and loader.
- Reintroducing local copies of common plugin skills.
- Updating the Starter, Project Agent Kit, consumer repositories, tags, or releases.

## 6. Verification

- Generated root Codex configuration omits approval and native-agent routing defaults.
- Generated Codex custom-agent TOML files omit model pins.
- Generated orchestrator and executor contracts contain no deprecated native-tool sequence or
  hard-coded thread/depth values.
- A slug alone cannot produce a read-only sandbox, while read-only frontmatter does.
- Bootstrap validation accepts a project Codex configuration without `approval_policy`.
- Decision authority, asset classification, external-skill integration, link integrity, generated
  parity, capability lock, and focused tests pass within their stated authority boundary.


## Amendment 2026-09-23 — Codex transport (owner decision A1)

Codex CLI 0.154.0 removed `codex mcp-server`. By owner decision A1 on 2026-09-23 (Discord, recorded in the Mir Harness run `claude-orchestration-codex-execution-restore-2026-09-23`; applied here by owner instruction of the same day), Claude-main delegates to Codex through the user-scope official Codex plugin (`codex@openai-codex`: `codex:codex-rescue` or `/codex:rescue`, passing `--model`/`--effort` from the central routing policy), and `tools/mir_executor` dispatches through `codex app-server`. Where this record names MCP as the Claude-to-Codex or `mir_executor` transport, read that transport. The raw `codex exec` ban and every other decision in this record are unchanged.

## Amendment (2026-12-02): Direct Claude-to-Codex launch

Claude Main starts Codex directly from the shell tool with
`node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...`.
The native gate denies the Claude launcher agent before modes and the escape. Only
the exact string `allowed` at `delegation.claude_sub_agent_codex_launch` in the
selected policy document makes the call follow the ordinary mode and escape rules.

## Amendment (2026-12-23): The mode is a global setting

The deployed `config/model-routing.lock.json` and `config/sub-agent-policy.json` no longer set the
delegation mode or the launch permission. The mode comes from the family `delegation` of the
project's `harness/project-policy.json`, else from the account file, else it is `unrestricted`.
Only the account file can hold `allowed` for the launcher agent. The rule is in
[Where the delegation mode is set](../operations/mir-executor-sync.md#where-the-delegation-mode-is-set).

The same file supplies every other shared value: models, efforts, routes and limits. The `policy` of
the lock is a copy that counts only without a valid account file; `routes`, `claude` and
`agent_criteria` of the lock stay the project's own. A release carries the defaults, and the first
session after an install writes them: [Global settings](../operations/mir-init.md#global-settings).
