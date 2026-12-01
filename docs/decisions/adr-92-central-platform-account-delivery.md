---
adr: 92
title: "Deliver the central platform through account-level plugins"
type: template-adr
created: 2026-12-01
status: proposed
amends: [adr-74, adr-75, adr-76, adr-77, adr-78, adr-79, adr-83, adr-86, adr-88, adr-89, adr-90, adr-91]
template_scope: mir-yoke
schema: docs/templates/_schema/adr.schema.json
---

# ADR-92 — Deliver the Central Platform Through Account-Level Plugins

## 1. Context

Existing adoption forms carry project-local hook scripts, generated hook registrations, a renderer,
and a provider revision. Some forms also place a native hook binary in the project. Changes to
those copies require a step in each adopting repository. The host registry records enrolled
consumers and their revisions, and the planner can read the markers of a named checkout. Those
records do not give the platform a complete inventory of which revisions all adopters use [E1].

The account already provides a shared layer for role skills, four common hook events, and the
optional read-only MCP package. Updating an account plugin changes what repositories on that host
use when their next session loads it, without writing into each repository [E2].

The owner directs Mir Yoke to supply the shared capabilities and Mir Harness to manage their
delivery. Projects use the capabilities and retain their own policy. One entry command must serve
an empty repository, a repository with content, and a repository that adopted an earlier Yoke
form. Each repository restructures once. Later updates to account-delivered capabilities require
no step in that repository.

## 2. Decision Drivers

- Give all three starting points one entry command.
- Make a host update sufficient for account-delivered capabilities.
- Keep repository authorizations, local policy, and executable-byte review explicit.

## 3. Considered Alternatives — HARD

| Alternative | Disposition |
|---|---|
| Account plugins with a tracked project declaration | Chosen for shared delivery and explicit project opt-in. |
| Retain project-local copies and update each repository | Retained for earlier forms during migration. |
| Enable project-event writes by default | Rejected because an account installation cannot express a project's consent. |

## 4. Decision

1. **Account delivery.** Shared hooks, skills, and MCP tools reach a project through the host's
   account-level plugins. A restructured project carries no copy of those capabilities, no
   generated registration for the events the plugin serves, and no copy of a hook binary.
2. **Project declaration.** A project opts in through the tracked `harness/project-hooks.json`
   declaration `{"schema_version": 4, "delivery": "plugin", "jobs": "all", "except": []}`, which
   the gate reads without starting a process and accepts only in a real `harness` directory as
   a regular file of at most 65,536 bytes, with a symbolic link at either path treated as no opt-in.
   The gate reads the file system and does not ask Git whether the file is tracked; keeping it
   tracked is the project's convention, so a repository that carries the file opts itself in.
   The `jobs` field accepts `"all"` or an array of job names. A job name is the argument to
   `project-hooks plugin <job>`. The gate ignores unknown job names, rejects duplicate names
   within `jobs` and within `except`, and excludes any job named in `except` even if `jobs`
   selects it. Structural changes require a new `schema_version` [E3].
3. **Silence where nobody asked.** Without a valid declaration for the job, the plugin handler
   exits 0 with no output and no filesystem effect [E3]. The registration must exit 0 silently
   when the native binary is absent, disabled, or older than the plugin form, with a current
   POSIX stderr gap for the older pin documented in verification [E4].
4. **Project events.** The first family is `PreCompact`, `PostCompact`, and `SessionStart` with the
   `^compact$` matcher. The registrations in `plugins/mir-lifecycle-hooks/hooks/hooks.json`
   invoke `project-hooks plugin <job>` with `pre-compact`, `post-compact`, and `compact-resume`,
   respectively. The jobs read and update the opted-in repository's handoff and record local
   telemetry, subject to the write-path check below [E4, E5]. Add each further family
   separately with a replay test against the script it replaces.
5. **Required observations stay four.** The four common events in `config/capability-sources.json`
   remain the host attestation requirements for the lifecycle plugin. Project events are opt-in
   and add no required observation [E6].
6. **One entry, three cases.** `mir-init plan` classifies a target as empty, existing, or adopted
   and writes nothing. `mir-init apply` converts a stock project or opts an empty or existing
   repository in by writing the declaration [E7]. Restructure each
   repository once under an instruction from its owner that names it, with no standing write
   authority for Mir Yoke.
7. **The measure.** After restructuring, a Yoke release changes no tracked byte in the project
   for account-delivered capabilities. The project's console wrapper and its pinned provider
   revision remain until the account can deliver a native console, which is not built [E1].
8. **Review of executable bytes: once per release, at the account.** A person reviews the exact
   executable bytes of a release before they run on a host and approves that release once for
   the host. Every restructured project on the host then uses it. Validation, rollback, and a
   renewed approval decision when bytes change stay as required by ADR-88 and ADR-91. Their
   renewal in each enrolled consumer is replaced by the release decision for account-delivered
   capabilities.
9. **Systems.** macOS is built first. Native Windows is a platform target built after the macOS
   form is complete. Linux stays a compatibility target with no new work. This change has no
   native Windows execution evidence, and the launcher change has POSIX test coverage for the
   Windows path pending Windows CI [E8].
10. **MCP tools.** The tools of an account-registered MCP package are visible in every
    repository of the host. A project declaration does not restrict a tool call [E2].

### Relation to earlier records

| Record | Stays | Replaced or narrowed on acceptance |
|---|---|---|
| [ADR-74](adr-74-portable-bootstrap-capability-sources-and-memory.md) | Provider and consumer roles, including account-delivered common skills. | The per-consumer project lock and explicit update for account-delivered capabilities in a restructured repository. |
| [ADR-75](adr-75-global-plugin-migration-gate.md), [ADR-76](adr-76-codex-required-plugin-activation.md) | Host collision inventory, a first-activation canary, and new-session readiness evidence. ADR-76 distinguishes required Codex evidence from advisory Claude evidence in that policy. | ADR-75's per-repository registration and promotion for the legacy migration path give way to one restructuring and subsequent host updates. |
| [ADR-77](adr-77-existing-repository-bootstrap-adoption.md) | The planner continues to read adoption receipts as evidence of earlier adoption. | The existing-repository entry moves from `mir bootstrap-adoption` to `mir-init` for the platform form. ADR-77's native evaluator is an optional addition to the legacy apply path. |
| [ADR-78](adr-78-public-template-identity-and-non-authority.md), [ADR-86](adr-86-mir-harness-managed-repository-maintenance.md) | Independent ownership and explicit authority for a write in a named repository. Mir Harness coordinates authorized delivery. | ADR-78's assessment and receipt path for an existing repository gains a platform restructuring route with explicit authority. Use without reconstruction stays available. ADR-86's existing-interface boundary expands to account delivery for shared capabilities. |
| [ADR-79](adr-79-agent-guided-platform-scope.md) | Separate WSL and native Windows runtime homes and evidence. | The guidance-only native Windows boundary for platform automation. Native Windows becomes a target, with readiness subject to verification. |
| [ADR-83](adr-83-project-agent-kit-recipe-and-supported-surfaces.md) | The Kit's purpose, project-owned data and checks, and the earlier Kit form for repositories yet to restructure. | The exact-revision console wrapper remains until account delivery of a native console. For account-served events, restructuring replaces project-generated wiring, narrows the existing-repository reconstruction exclusion, and preserves parity generation for project-specific sources. |
| [ADR-88](adr-88-active-plugin-component-admission.md), [ADR-91](adr-91-stdio-mcp-package-admission.md) | Review and approval of exact bytes, validation, rollback, and renewed approval when bytes change. ADR-91 also places acknowledgement in host-local consumer state. | ADR-90 narrows ADR-88's target-relative write restriction for the specified opt-in only. The renewal in each enrolled consumer is replaced by one approval of a release per host (clause 8). |
| [ADR-89](adr-89-dual-runtime-capability-management.md) | User-scoped plugin registration and a host-active provider union. | Per-project copy and lock rules for selected agent and command sources continue where those sources remain project-local. Project-local integration gives way to account registration for the specified events, and a restructured repository needs no pending local update to receive account-delivered capabilities. |
| [ADR-90](adr-90-role-plugins-and-common-hooks.md) | The four common events, their bounded handlers and budgets, and the required-observation list. | The hook file may register the three project entries in addition to the common four. The adapter rule for handoff and telemetry writes narrows only for repositories that opt into those project events. |

## 5. Rejected Alternatives — HARD

- Per-repository copies for account-delivered events require repeated reconciliation and can drift.
- Default writes into every repository would bypass the project's tracked opt-in.

## 6. Positive Consequences

One host update replaces one update step per repository for capabilities delivered by the account.
Each repository continues to own its content, data, and policy.

## 7. Negative Consequences — HARD

A tracked declaration opts the repository in on every host that has a plugin serving the selected
events. The handler must be safe with untrusted project content. The gate checks the declaration's
shape and rejects links at `harness` and at the declaration [E3]. Before dispatch,
`plugin_write_path_error` checks the six persistent write paths without following links:

- `tasks` and `tasks/handoffs`
- `tasks/handoffs/session-handoff-LATEST.md`
- `.mir` and `.mir/runtime`
- `.mir/runtime/hook-invocations.jsonl`

A link or wrong path type produces one stderr line, exits 0, and leaves the filesystem untouched.
The check covers path types at dispatch time. The handlers still consume repository file content
without a general content safety check, and paths can be replaced after the check [E5].

## 8. Out-of-Scope — HARD

Standing authority to edit consumer repositories and build-out of the native console are
outside this record.

### Not decided

- The requirements for each CLI's hook-trust prompt after a plugin hook file or bundled binary
  changes are unverified for this change. The maintainers of each CLI determine its trust
  requirements.
- Mir Harness verifies live delivery of all three events in both CLIs. Live delivery has not been
  observed. The pinned `project-hooks` build predates the plugin form, so the registrations cannot
  deliver project events until the native pins are rebound in a release [E4].

## 9. Verification

The source defines the registry and launcher behavior below. The fixtures give offline coverage
and do not establish live delivery or native Windows readiness.

- **E1.** The [Kit recipe](../../recipes/project-agent-kit/README.md) specifies the pinned wrapper,
  renderer, hook scripts, and output registrations. [Project hook supply](../operations/project-hooks-supply.md)
  describes optional project-local native placement. [The capability manager](../../src/mir/core/capabilities/manager.py)
  records enrolled consumer revisions and distinguishes pending local updates.
  [The init guide](../operations/mir-init.md) describes the planner's checkout-local view.
- **E2.** [The capability source](../../config/capability-sources.json) lists the role plugins,
  lifecycle inventory, and stdio MCP tools. [ADR-89](adr-89-dual-runtime-capability-management.md)
  describes host-wide discovery on a new session. [ADR-91](adr-91-stdio-mcp-package-admission.md)
  specifies account-wide visibility of the selected read-only tools, whose implementation is in
  [the stdio server](../../plugins/mir-mcp/mir_mcp.py).
- **E3.** [The native gate](../../native/handoff-packet/src/project_hooks.rs) resolves and checks
  the declaration before handler dispatch. [The plugin fixtures](../../native/handoff-packet/tests/project_hooks_plugin.rs)
  cover silence, shape and size, symlinks, event selection, and unknown event names.
- **E4.** [The hook registrations](../../plugins/mir-lifecycle-hooks/hooks/hooks.json) and
  [the Windows launcher](../../plugins/mir-lifecycle-hooks/hooks/windows_hook.py) define the
  launch paths. [The native source](../../native/handoff-packet/src/project_hooks.rs) includes
  `mir-project-hooks-plugin-v1` in `capabilities`. [The native pins](../../.mir/capability-lock.json)
  point to an older build whose source returns 64 with an unknown-subcommand diagnostic for
  `plugin <event>`. The Windows launcher discards that diagnostic. The POSIX command normalizes
  the exit status to 0 and currently passes that stderr line through.
- **E5.** [The native dispatcher](../../native/handoff-packet/src/project_hooks.rs) checks the
  six paths. [The checkpoint](../../native/handoff-packet/src/checkpoint.rs) refreshes the handoff
  on `PreCompact` and appends telemetry. [The snapshot reader](../../native/handoff-packet/src/compact_snapshot.rs)
  supplies `PostCompact` and compact resume with handoff content, and the dispatcher logs
  `PostCompact` and nonempty resume output. [The plugin fixtures](../../native/handoff-packet/tests/project_hooks_plugin.rs)
  cover refusals and parity with the direct handlers.
- **E6.** [The capability source](../../config/capability-sources.json) lists the four common
  observations. [The capability manager](../../src/mir/core/capabilities/manager.py) computes
  the missing observations from that list.
- **E7.** [The init guide](../operations/mir-init.md) documents the three cases and the blocked
  result for an unclassifiable target. [The init command](../../native/handoff-packet/src/mir_init.rs)
  routes `plan` to [the read-only planner](../../native/handoff-packet/src/init_plan.rs) and
  `apply` to the conversion executor.
- **E8.** [The Windows launcher tests](../../tests/test_lifecycle_windows_launcher.py) include
  POSIX fixtures for dispatch and stream forwarding. Native Windows behavior for these events
  remains for CI.

## 10. References

- The relation table links the earlier decision records.
- [ADR-90's proposed companion amendment](adr-90-role-plugins-and-common-hooks.md#amendment-2026-12-01--project-events-for-repositories-that-opt-in-proposed-with-adr-92)
  records the opt-in boundary for project state.
