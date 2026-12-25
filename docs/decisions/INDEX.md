---
title: Decision Index
status: accepted
updated: 2026-12-25
---

# Decision Index

Mir Yoke is the Harness-managed central capability supply system for independently owned
repositories, and the supply of Mir Central. It is public, it is not an agent runtime, and it has
no standing authority over a repository that uses it.

## Current Authority

Where two records differ, the one that stands higher in this table applies. ADR-92 is the governing
decision for how the platform reaches a project.

| Record | What it decides |
|---|---|
| [ADR-92](adr-92-central-platform-account-delivery.md) — Deliver the Central Platform Through Account-Level Plugins | The central platform reaches a project through account plugins. A project opts in with a tracked declaration and holds no copy of the shared code. `mir-init` is the one entry command. |
| [ADR-91](adr-91-stdio-mcp-package-admission.md) — Admit the Read-Only Stdio MCP Package (`mir-mcp`) | `mir-mcp` is admitted as one package with five read-only stdio tools. |
| [ADR-90](adr-90-role-plugins-and-common-hooks.md) — Role Plugins and Common Hook Architecture | Common skills come from role plugins. `mir-lifecycle-hooks` carries the four common events and the project jobs that a project opts in to. |
| [ADR-89](adr-89-dual-runtime-capability-management.md) — Dual-Runtime Capability Management | One management contract covers Claude Code and Codex. Evidence from both is required. |
| [ADR-88](adr-88-active-plugin-component-admission.md) — Active Plugin Component Admission | An active plugin part needs its own package, validation of its exact shape, and a new approval when its bytes change. |
| [ADR-87](adr-87-deny-list-enforcement-recovery.md) — Deny-List Enforcement Recovery | The deny list is enforced by the guard, and a test asserts the reason of a refusal. |
| [ADR-86](adr-86-mir-harness-managed-repository-maintenance.md) — Mir Harness-Managed Repository Maintenance | Mir Harness manages Mir Yoke. Consumers keep their goals, data, policy, adapters and execution. |
| [ADR-85](adr-85-global-policy-inheritance-and-agent-contracts.md) — Global Policy Inheritance and Cross-Runtime Agent Contracts | Approval, permissions, models and delegation belong to the operator's global settings. The Main owns integration. |
| [ADR-83](adr-83-project-agent-kit-recipe-and-supported-surfaces.md) — Project Agent Kit Recipe and Supported Surfaces | The Project Agent Kit recipe creates a project-owned foundation in an empty directory, and gives its record form. |
| [ADR-79](adr-79-agent-guided-platform-scope.md) — Agent-Guided Platform Scope and Supported Bootstrap Boundary | macOS is the first platform. Linux, WSL and native Windows have their own homes and evidence. |
| [ADR-84](adr-84-harness-upgrade-guidance-and-runtime-hygiene.md) — Harness Upgrade Guidance and Runtime Hygiene | Context, memory and embedding rules of the console, and what generated runtime files leave to the operator. |
| [ADR-81](adr-81-minimal-starter-support-boundary.md) — Minimal Starter Support Boundary | `starter/` holds four Markdown files: the way without an install. |
| [ADR-80](adr-80-release-runtime-isolation-and-adopter-ownership.md) — Release Runtime Isolation and Adopter Ownership | A release runs isolated from the checkout. A delivery from the local commit is allowed. |
| [ADR-78](adr-78-public-template-identity-and-non-authority.md) — Mir Yoke Public Template Identity and Non-Authority | Mir Yoke is public, runs no service and has no authority over a repository that uses it. |
| [ADR-77](adr-77-existing-repository-bootstrap-adoption.md) — Preservation-First Existing-Repository Bootstrap Adoption | `mir bootstrap-adoption` checks an existing repository against its own manifest and writes only a local receipt. |
| [ADR-75](adr-75-global-plugin-migration-gate.md) — Global Plugin Migration Gate for Existing Repositories | A host is searched for skills of the same name before the first global activation. |
| [ADR-74](adr-74-portable-bootstrap-capability-sources-and-memory.md) — Portable Bootstrap, Capability Sources, and Required Memory | Capabilities have one source and a pinned commit. Memory is SQLite with FTS5, built from tracked Markdown. External storage is a choice of the host. |
| [ADR-73](adr-73-proportional-guidance-first-harness.md) — Proportional, Guidance-First Harness | Work is proportional and guidance comes first. A hard block needs deterministic evidence. |
| [ADR-69](adr-69-codex-exec-ban-mcp-only.md) — Raw Codex Exec Ban | Raw `codex exec` is prohibited in every delegated route. |

A reader who wants the system as a whole starts with the
[central init architecture](../architecture/central-init/) and the
[`mir-init` guide](../operations/mir-init.md).

## Historical Decisions

These records govern nothing. Their text is in [`docs/_archive/decisions/`](../_archive/README.md).
"Mir Harness ADR" is a number of the Mir Harness repository; the same number in this repository is
another record.

| Record | Status | In its place |
|---|---|---|
| [ADR-05](../_archive/decisions/adr-05-mir-self-llmwiki-historical.md), [pointer](adr-05-mir-self-llmwiki.md) | superseded | Mir Harness ADR-50 |
| [ADR-06](../_archive/decisions/adr-06-stall-detection-2026-05-11-historical.md), [pointer](adr-06-stall-detection-2026-05-11.md) | superseded | Mir Harness ADR-59, with Mir Harness ADR-72 and ADR-73 |
| [ADR-07](../_archive/decisions/adr-07-review-gate-2026-05-11-historical.md), [pointer](adr-07-review-gate-2026-05-11.md) | superseded | Mir Harness ADR-73 |
| [ADR-08](../_archive/decisions/adr-08-agent-routing-2026-05-12-historical.md), [pointer](adr-08-agent-routing-2026-05-12.md) | rejected | never adopted |
| [ADR-09](../_archive/decisions/adr-09-execution-backend-frontmatter-historical.md) | merged | ADR-85 |
| [ADR-10](../_archive/decisions/adr-10-fleet-governance-advisory-2026-05-18-historical.md), [pointer](adr-10-fleet-governance-advisory-2026-05-18.md) | archived | no successor named |
| [ADR-12](../_archive/decisions/adr-12-prompt-cache-reshape-lane-2026-05-19-historical.md), [pointer](adr-12-prompt-cache-reshape-lane-2026-05-19.md) | superseded | Mir Harness ADR-74 |
| [ADR-15](../_archive/decisions/adr-15-catalog-multi-agent-skill-historical.md) | archived | role plugins, ADR-90 |
| [ADR-16](../_archive/decisions/adr-16-specialist-deployment-2026-05-21-historical.md), [pointer](adr-16-specialist-deployment-2026-05-21.md) | superseded | Mir Harness ADR-76 |
| [ADR-17](../_archive/decisions/adr-17-orchestrator-context-routing-2026-05-21-historical.md) | archived | ADR-85 |
| [ADR-18](../_archive/decisions/adr-18-orchestrator-runtime-guard-historical.md) | archived | ADR-85 |
| [ADR-19](../_archive/decisions/adr-19-workflow-preset-json-encoding-2026-05-22-historical.md) | deferred | never built |
| [ADR-20](../_archive/decisions/adr-20-per-family-execution-backend-schema-2026-05-22-historical.md) | deferred | never built |
| [ADR-23](../_archive/decisions/adr-23-active-family-dogfooding-exception-2026-05-23-historical.md), [pointer](adr-23-active-family-dogfooding-exception-2026-05-23.md) | superseded | Mir Harness ADR-41, itself superseded by Mir Harness ADR-76 |
| [ADR-25](../_archive/decisions/adr-25-fleet-catalog-2026-05-23-historical.md), [pointer](adr-25-fleet-catalog-2026-05-23.md) | archived | no successor named |
| [ADR-26](../_archive/decisions/adr-26-rollout-share-pipeline-2026-05-23-historical.md), [pointer](adr-26-rollout-share-pipeline-2026-05-23.md) | superseded | Mir Harness ADR-76 |
| [ADR-27](../_archive/decisions/adr-27-back-propagation-2026-05-23-historical.md), [pointer](adr-27-back-propagation-2026-05-23.md) | superseded | Mir Harness ADR-76 |
| [ADR-33](../_archive/decisions/adr-33-design-complete-gate-hook-2026-05-23-historical.md), [pointer](adr-33-design-complete-gate-hook-2026-05-23.md) | archived | no successor named |
| [ADR-40](../_archive/decisions/adr-40-mir-template-maintainer-charter-2026-05-23-historical.md), [pointer](adr-40-mir-template-maintainer-charter-2026-05-23.md) | superseded | Mir Harness ADR-76 |
| [ADR-41](../_archive/decisions/adr-41-verify-self-stop-hook-2026-05-23-historical.md), [pointer](adr-41-verify-self-stop-hook-2026-05-23.md) | superseded | Mir Harness ADR-76 |
| [ADR-42](../_archive/decisions/adr-42-verify-template-applied-state-2026-05-23-historical.md), [pointer](adr-42-verify-template-applied-state-2026-05-23.md) | superseded | Mir Harness ADR-76 |
| [ADR-43](../_archive/decisions/adr-43-fleet-phase-4-rollout-deferral-2026-05-24-historical.md), [pointer](adr-43-fleet-phase-4-rollout-deferral-2026-05-24.md) | superseded | Mir Harness ADR-44 |
| [ADR-47](../_archive/decisions/adr-47-orchestration-dispatch-brief-and-tiered-gates-2026-05-28-historical.md) | archived | ADR-73 |
| [ADR-48](../_archive/decisions/adr-48-central-fleet-management-and-direct-apply-2026-05-28-historical.md), [pointer](adr-48-central-fleet-management-and-direct-apply-2026-05-28.md) | archived | ADR-86 |
| [ADR-49](../_archive/decisions/adr-49-opus-4-8-alignment-and-model-tier-routing-2026-05-30-historical.md), [pointer](adr-49-opus-4-8-alignment-and-model-tier-routing-2026-05-30.md) | superseded | Mir Harness ADR-88 |
| [ADR-50](../_archive/decisions/adr-50-memory-db-canonical-md-projection-2026-05-31-historical.md) | archived | ADR-74 |
| [ADR-51](../_archive/decisions/adr-51-harness-self-consistency-verification-2026-06-04-historical.md) | archived | `mir check docs` |
| [ADR-52](../_archive/decisions/adr-52-fleet-admin-elevation-and-cross-repo-write-model-2026-06-05-historical.md), [pointer](adr-52-fleet-admin-elevation-and-cross-repo-write-model-2026-06-05.md) | superseded | Mir Harness ADR-76 |
| [ADR-53](../_archive/decisions/adr-53-context-assembly-current-only-retrieval-2026-06-05-historical.md) | archived | ADR-84 |
| [ADR-54](../_archive/decisions/adr-54-template-anchored-fleet-parity-manifest-2026-06-06-historical.md), [pointer](adr-54-template-anchored-fleet-parity-manifest-2026-06-06.md) | archived | no successor named |
| [ADR-55](../_archive/decisions/adr-55-native-memory-db-projection-2026-06-08-historical.md) | archived | ADR-74 |
| [ADR-56](../_archive/decisions/adr-56-symmetric-main-parity-historical.md) | archived | ADR-85 |
| [ADR-57](../_archive/decisions/adr-57-callgraph-mcp-borrow-scaffold-historical.md) | archived | never built |
| [ADR-58](../_archive/decisions/adr-58-ouroboros-borrow-adoption-historical.md) | archived | adopted parts are in the plugins |
| [ADR-59](../_archive/decisions/adr-59-agent-execution-monitoring-historical.md) | merged | ADR-73 |
| [ADR-60](../_archive/decisions/adr-60-claude-orchestrator-codex-subagent-execution-historical.md) | merged | ADR-85 |
| [ADR-61](../_archive/decisions/adr-61-cli-agnostic-meta-harness-historical.md) | merged | ADR-85 |
| [ADR-65](../_archive/decisions/adr-65-sub-agent-routing-sandbox-historical.md) | merged | ADR-85 |
| [ADR-72](../_archive/decisions/adr-72-dispatch-resilience-historical.md) | merged | ADR-73 |
| [ADR-76](../_archive/decisions/adr-76-codex-required-plugin-activation-historical.md) | superseded | ADR-89 |
| [ADR-82](../_archive/decisions/adr-82-product-planes-capability-packs-and-composition-historical.md) | superseded | ADR-83 |

Thirteen numbers held no rule: ADR-01, ADR-02, ADR-03, ADR-04, ADR-11, ADR-13, ADR-14, ADR-21, ADR-22, ADR-39, ADR-44, ADR-45 and ADR-46.
Their files are: [ADR-01](adr-01-external-store.md), [ADR-02](adr-02-skill-preserve-manifest.md), [ADR-03](adr-03-phase-gate-policy.md), [ADR-04](adr-04-claude-md-preserve.md), [ADR-11](adr-11-fleet-inventory-catalog-axis-extension-2026-05-19.md), [ADR-13](adr-13-harness-generator-bootstrap-2026-05-19.md), [ADR-14](adr-14-sqlite-memory-python-native-2026-05-19.md), [ADR-21](adr-21-family-type-schema-2026-05-23.md), [ADR-22](adr-22-sealed-family-policy-2026-05-23.md), [ADR-39](adr-39-template-applied-state-charter-2026-05-23.md), [ADR-44](adr-44-13-state-sm-migration-2026-05-24.md), [ADR-45](adr-45-error-taxonomy-unification-2026-05-24.md), [ADR-46](adr-46-phase-4-enforce-flip-rollout-2026-05-24.md).
Other numbers have no record here.
