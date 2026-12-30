---
adr: 92
title: "Deliver the central platform through account-level plugins"
type: template-adr
created: 2026-12-01
status: accepted
amends: [adr-74, adr-75, adr-76, adr-77, adr-78, adr-79, adr-83, adr-86, adr-88, adr-89, adr-90, adr-91]
template_scope: mir-yoke
schema: docs/templates/_schema/adr.schema.json
---

# ADR-92 — Deliver the Central Platform Through Account-Level Plugins

## 1. Context

Earlier adoption forms carry project-local hook scripts, generated hook registrations, a renderer,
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
form. Each participating repository restructures once. Later updates to account-delivered capabilities require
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

1. **Account delivery.** Init, plugins and MCP connect projects to the same harness code and
   version. Account plugins supply shared hooks, skills and MCP tools in Claude Code and Codex.
   Projects keep settings and local exceptions. They need no copy of the shared binaries or
   duplicate registration for jobs the plugin serves.
2. **Project declaration.** A project opts in through the tracked `harness/project-hooks.json`
   declaration `{"schema_version": 4, "delivery": "plugin", "jobs": "all", "except": []}`, which
   the gate reads without starting a process and accepts only in a real `harness` directory as
   a regular file of at most 65,536 bytes, with a symbolic link at either path treated as no opt-in.
   The gate reads the file system and does not ask Git whether the file is tracked; keeping it
   tracked is the project's convention, so a repository that carries the file opts itself in.
   The `jobs` field accepts `"all"` or an array of job names. It covers the nine lifecycle
   jobs and the four additional jobs in clause 4. The gate ignores unknown job names,
   rejects duplicate names within `jobs` and within `except`, and excludes any job named in `except` even if `jobs`
   selects it. Structural changes require a new `schema_version` [E3].
3. **Silence where nobody asked.** Without a valid declaration selecting a lifecycle job,
   its handler exits 0 with no output and no filesystem effect [E3]. A malformed declaration
   can produce a merge gate diagnostic. Launcher failures have separate rules [E4, E8, E12].
4. **Project events.** The first family is `PreCompact`, `PostCompact`, and `SessionStart` with the
   `^compact$` matcher. The registrations in `plugins/mir-lifecycle-hooks/hooks/hooks.json`
   invoke `project-hooks plugin <job>` with `pre-compact`, `post-compact`, and `compact-resume`,
   respectively. The jobs read and update the opted-in repository's handoff and record local
   telemetry, subject to the write-path check below [E4, E5]. The plugin also registers
   `stop-audit`, `stop-failure-audit` (Claude Code only), `prompt-submit`, `session-end`,
   `post-edit-check`, and `post-edit-memory-sync`. The same declaration selects four more
   jobs, `session-start`, `pre-merge-gate`, `closing-check` and the `pre-tool-use` guard. Add each further
   family separately with a replay test against the script it replaces.
   `closing-check` replaces no script. At `Stop` it lets a session go on once after 10 or more changed
   files, so that documents, memory and checks are compared with them. The number of files decides and
   never the words of a prompt. A project, then the account, can set the number, ask for a notice only
   or switch it off ([ADR-73](adr-73-proportional-guidance-first-harness.md): guidance, no gate).
5. **Required observations stay four.** The four common events in `config/capability-sources.json`
   remain the host attestation requirements for the lifecycle plugin. Project events are opt-in
   and add no required observation [E6].
6. **One entry, three cases.** `mir-init plan` classifies a target as empty, existing, or adopted
   and writes nothing. At a Git root, `mir-init apply` opts an empty or existing repository
   in by writing the declaration. It converts a stock Kit project and uses
   the same opt-in path for adopters without a Kit record. Both commands accept
   `--except <job>` to keep selected jobs local. Stock Kit conversion requires all nine
   lifecycle jobs. A separate Kit route keeps the three compact scripts. An unclassifiable
   target is blocked. For a refused conversion, the plan lists reasons without operations
   and apply exits 1 [E7].
   Restructure each repository once under an instruction from its owner that names it, with no
   standing write authority for Mir Yoke. Mir Harness stays outside conversion as the control
   plane. Mir Yoke awaits a separate design for the supply repository.
7. **The measure.** After restructuring, a Yoke release changes no tracked byte in the project
   for account-delivered capabilities. On macOS, the lifecycle plugin delivers the native
   `mir` console as `bin/mir`. A successful capability apply publishes a lookup record for the
   capability home when the effective user home matches the account home and the console is
   present. The converted Kit's `scripts/mir.sh` uses `MIR_CAPABILITY_HOME` or that record to
   find the console and returns 127 when it cannot resolve it. Conversion requires a resolvable
   console before replacing the wrapper. Kit record form 5 declares
   `provider.console_delivery` as `account` and omits the provider revision [E9].
   Mir Harness's `mir fleet view` compares the commit in each central receipt with the active
   host commit. Conversion alone does not establish a common release across projects [E10].
8. **Review of executable bytes once per release.** A person reviews the exact executable bytes
   and approves the release before it runs. Mir Harness applies the approved release to each
   host. Restructured projects use the account-delivered capabilities from that release.
   Validation, rollback, and renewed approval when executable bytes change remain required by
   ADR-88 and ADR-91. The release approval replaces renewal in each enrolled consumer for
   account-delivered capabilities. Approval is manual. Each CLI still enforces its trust rules.
   In the one-command installation on a Mac the yes to its plan is this approval for the
   account ([ADR-88](adr-88-active-plugin-component-admission.md), amendment of 2026-12-30).
9. **Systems.** macOS comes first. Native Windows is a target after macOS stabilizes.
   Linux retains its existing compatibility scope [E8].
10. **MCP tools.** An account-registered MCP package makes its tools available across the host
    wherever enabled under the ordinary rules for an MCP server. A project declaration
    places no per-call restriction on those tools [E2].
11. **Implementation language.** New platform code uses Rust by default.
12. **Repository kinds and settings.** A kind supplies defaults. Project choices take precedence.
    The five kinds are app development, document work, consultation, code-and-content pipeline
    and operations runtime. Add a kind as data. All five enable `mir-mcp`. Consultation has
    no default policy. With `--kind`, init records `harness/project-kind.json` and plans plugin
    switches for both CLIs, preserving existing choices. For existing projects, record the kind
    first and check switch changes one repository at a time [E11].
    A project's agent uses the settings catalogue and `harness/project-policy.json` for local
    choices. It asks before disabling a check and records unsupported requests, guard exceptions
    and requests to weaken the deny-list in `harness/requests.jsonl` for central review.
13. **Conversion and guard.** Bring projects to the shared jobs first. When the plugin serves
    the guard, conversion removes recognized older guard copies and their registrations.
    Mir Harness supplies its private copy index at run time through `--guard-index`. Private
    versions stay out of Yoke [E7]. A project's own guard requires an explicit migration.
    The approved migrations replaced those scripts with the central guard and rows in
    `.ai-harness/deny-list.yaml` for protected paths and refused commands. Document finer
    shell checks that rows cannot express and obtain authority before dropping protection.
    The guard allows Claude's Write and Edit in its automatic memory directory and session
    scratchpad. If the guard worker fails, the launcher attempts to record the failure
    in account state and lets the call proceed unless delegation was refused [E12].
14. **Bootstrap evidence.** Conversion includes bootstrap. After conversion, `apply` attempts
    to issue a local `central_form` receipt in `.mir/bootstrap-receipt.json`. Only `apply` can
    replace an adoption receipt after its manifest is retired. Check the receipt result separately
    because refusal to issue it does not change the conversion exit status. The guard can issue
    a missing central receipt or repair a stale one before the bootstrap check. Session start
    refreshes it and records the runtime when both jobs are selected [E10].
15. **One shared capability home.** Concurrent projects must not receive conflicts or false
    change warnings from another project's work. Retain converted registry rows behind the
    active commit without verifying or using them. Build the registration union from current
    inventory. Each project catches up through its own lock [E6].
    Automatic recovery requires proof that the writer died on the same machine and boot,
    using its PID and start token, and a durable journal written before each effect. Restore
    a verified complete old or new state without owner action only with that proof. Otherwise
    keep the state `interrupted`. This recovery rule is decided but not implemented.
16. **Delegation.** Main decides when to delegate. The single `force_codex` setting governs
    the backend when enabled. Claude Main then calls Codex directly and cannot use Claude
    sub-agents.

### Relation to earlier records

| Record | Stays | Replaced or narrowed on acceptance |
|---|---|---|
| [ADR-74](adr-74-portable-bootstrap-capability-sources-and-memory.md) | Provider and consumer roles, including account-delivered common skills. | The per-consumer project lock and explicit update for account-delivered capabilities in a restructured repository. |
| [ADR-75](adr-75-global-plugin-migration-gate.md) | Host collision inventory, a first-activation canary, and new-session readiness evidence. [ADR-89](adr-89-dual-runtime-capability-management.md) requires evidence from both runtimes. | ADR-75's per-repository registration and promotion for the legacy migration path give way to one restructuring and subsequent host updates. |
| [ADR-77](adr-77-existing-repository-bootstrap-adoption.md) | The planner continues to read adoption receipts as evidence of earlier adoption. | The existing-repository entry moves from `mir bootstrap-adoption` to `mir-init` for the platform form. ADR-77's native evaluator is an optional addition to the legacy apply path. |
| [ADR-78](adr-78-public-template-identity-and-non-authority.md), [ADR-86](adr-86-mir-harness-managed-repository-maintenance.md) | Independent ownership and explicit authority for a write in a named repository. Mir Harness coordinates authorized delivery. | ADR-78's assessment and receipt path for an existing repository gains a platform restructuring route with explicit authority. Use without reconstruction stays available. ADR-86's existing-interface boundary expands to account delivery for shared capabilities. |
| [ADR-79](adr-79-agent-guided-platform-scope.md) | Separate WSL and native Windows runtime homes and evidence. | The guidance-only native Windows boundary for platform automation. Native Windows becomes a target, with readiness subject to verification. |
| [ADR-83](adr-83-project-agent-kit-recipe-and-supported-surfaces.md) | The Kit's purpose, project-owned data and checks, and the earlier Kit form for repositories yet to restructure. | Converted form 5 Kit projects use the account console wrapper and record its delivery without a provider revision. For account-served events, restructuring replaces project-generated wiring, narrows the existing-repository reconstruction exclusion, and preserves parity generation for project-specific sources. |
| [ADR-88](adr-88-active-plugin-component-admission.md), [ADR-91](adr-91-stdio-mcp-package-admission.md) | Review and approval of exact bytes, validation, rollback, and renewed approval when bytes change. ADR-91 also places acknowledgement in host-local consumer state. | ADR-90 narrows ADR-88's target-relative write restriction for the specified opt-in only. One approval covers the release, which Mir Harness applies per host (clause 8). |
| [ADR-89](adr-89-dual-runtime-capability-management.md) | User-scoped plugin registration and a host-active provider union. | Per-project copy and lock rules for selected agent and command sources continue where those sources remain project-local. Repository settings may select account plugins in both CLIs. Project-local integration gives way to account registration for the specified events, and a restructured repository needs no pending local update to receive account-delivered capabilities. |
| [ADR-90](adr-90-role-plugins-and-common-hooks.md) | The four common events, their bounded handlers and budgets, and the required-observation list. | The hook file may register the opted-in project jobs in addition to the common four. The adapter rule for project writes narrows only for repositories that opt into the corresponding jobs. |

## 5. Rejected Alternatives — HARD

- Per-repository copies for account-delivered events require repeated reconciliation and can drift.
- Default writes into every repository would bypass the project's tracked opt-in.

## 6. Positive Consequences

One host update replaces one update step per repository for capabilities delivered by the account.
Each repository continues to own its content, data, and policy.

## 7. Negative Consequences — HARD

A tracked declaration opts the repository in on every host that has a plugin serving the selected
events. The handler must be safe with untrusted project content. The gate checks the declaration's
shape and rejects links at `harness` and at the declaration [E3]. Before the compaction and
session-end handlers write, `plugin_write_path_error` checks six paths without following links:

- `tasks` and `tasks/handoffs`
- `tasks/handoffs/session-handoff-LATEST.md`
- `.mir` and `.mir/runtime`
- `.mir/runtime/hook-invocations.jsonl`

A link or wrong path type produces one stderr line, exits 0, and leaves the filesystem untouched.
The check covers path types at dispatch time. The handlers still consume repository file content
without a general content safety check, and paths can be replaced after the check [E5].

## 8. Out-of-Scope — HARD

Standing authority to edit consumer repositories is outside this record. Mir Harness ADR-96
covers fleet observation, release application and owner directives.

### Not decided

- How a converted repository can except the guard while retaining valid bootstrap evidence.
  Init accepts a guard exception, but the receipt writer returns `guard-excepted` and an
  existing central receipt no longer passes the bootstrap check [E10].
- Whether to add a central knowledge system or automate release approval. Automatic trust of
  supplied functions remains a goal. Each CLI determines its own trust requirements.

### Not yet verified or delivered

- The formal release and native Windows delivery and attestation remain open [E8].
- Concurrent use without false warnings and fleet-wide release alignment remain unverified.
  Automatic recovery of interrupted updates is outstanding. Failure records cover the guard
  only [E12].

## 9. Verification

The macOS account installation passed attestation in Claude Code and Codex. Both sessions
returned responses from all five MCP tools with the native backend. The four required hook
observations do not establish live execution of every optional job [E2, E6].

- **E1.** The [Kit recipe](../../recipes/project-agent-kit/README.md) specifies the earlier pinned wrapper,
  renderer, hook scripts, and output registrations. [Project hook supply](../_archive/operations/project-hooks-supply-historical.md)
  described optional project-local native placement. [The capability manager](../../src/mir/core/capabilities/manager.py)
  records enrolled consumer revisions and distinguishes pending local updates.
  [The init guide](../operations/mir-init.md) describes the planner's checkout-local view.
- **E2.** [The capability source](../../config/capability-sources.json) lists the role plugins,
  lifecycle inventory, and stdio MCP tools. [ADR-89](adr-89-dual-runtime-capability-management.md)
  describes host-wide discovery on a new session. [ADR-91](adr-91-stdio-mcp-package-admission.md)
  specifies account-wide visibility of the selected read-only tools, served through
  [the stdio server](../../plugins/mir-mcp/mir_mcp.py).
- **E3.** [The native gate](../../native/handoff-packet/src/project_hooks.rs) resolves and checks
  the [declaration](../../native/handoff-packet/src/plugin_declaration.rs) before dispatch. [The plugin fixtures](../../native/handoff-packet/tests/project_hooks_plugin.rs)
  cover silence, shape and size, symlinks, job selection, and unknown job names.
- **E4.** [The hook registrations](../../plugins/mir-lifecycle-hooks/hooks/hooks.json) define the
  launch paths. [The native source](../../native/handoff-packet/src/project_hooks.rs) includes
  `mir-project-hooks-plugin-v2` in `capabilities`. [The native pins](../../.mir/capability-lock.json)
  name a `project-hooks` binary for macOS and Linux on two processor families each and for
  Windows x64.
  For an older binary's unknown-subcommand error, the POSIX registration normalizes the exit
  status to 0 and can forward stderr. The Windows launcher replaces that diagnostic
  with an unavailable message for PreToolUse and Stop and stays silent for other events.
- **E5.** [The native dispatcher](../../native/handoff-packet/src/project_hooks.rs) checks the
  six paths for compaction and session end. [The checkpoint](../../native/handoff-packet/src/checkpoint.rs)
  refreshes the handoff on `PreCompact` and appends telemetry. [The snapshot reader](../../native/handoff-packet/src/compact_snapshot.rs)
  supplies `PostCompact` and compact resume with handoff content, and the dispatcher logs
  `PostCompact` and nonempty resume output. [The plugin fixtures](../../native/handoff-packet/tests/project_hooks_plugin.rs)
  cover refusals and parity with the direct handlers.
- **E6.** [The capability source](../../config/capability-sources.json) lists the four common
  observations. [The capability manager](../../src/mir/core/capabilities/manager.py) computes
  the missing observations from that list and manages the shared registry and peer detachment.
- **E7.** [The init guide](../operations/mir-init.md) documents the three cases and the blocked
  result for an unclassifiable target. [The init command](../../native/handoff-packet/src/mir_init.rs)
  routes `plan` to [the read-only planner](../../native/handoff-packet/src/init_plan.rs) and
  `apply` to the executor for the [conversion routes](../../native/handoff-packet/src/init_plan/convert.rs).
  [Guard copies](../operations/mir-init.md#guard-copies) describes both indexes.
- **E8.** [The hook commands](../../native/handoff-packet/tests/plugin_hook_commands.rs) are started on Windows as
  each client does it, and [the guard](../../native/handoff-packet/tests/windows_truth.rs) is asked there about
  commands that really ran. Both run on [a machine of GitHub](../../.github/workflows/windows.yml); a session of a
  client on Windows remains open.
- **E9.** [The native pins](../../.mir/capability-lock.json) bind the macOS console to the
  lifecycle plugin. [The migration guide](../operations/global-plugin-migration.md#3-activate-one-pinned-provider)
  describes publication of the account lookup record. [The account wrapper](../../recipes/project-agent-kit/central/scripts/mir.sh)
  reads the capability home, and [the Kit verification guide](../../recipes/project-agent-kit/verification.md#lifecycle-checks-for-the-central-form)
  documents the converted form 5 record.
- **E10.** [The receipt writer](../../native/handoff-packet/src/central_receipt.rs) records
  the root, declaration and policy digests, available plugin and console facts and observed
  runtimes. [The bootstrap gate](../../native/handoff-packet/src/bootstrap_state.rs) validates
  local evidence. [Receipt drift](../operations/mir-init.md#bootstrap-receipt) explains why a
  ready receipt can still name an older release. The planner exposes the central receipt channel.
- **E11.** [Kind files](../../config/repo-kinds/) supply defaults for
  [init](../operations/mir-init.md#repository-kinds). The
  [settings catalogue](../../plugins/mir-lifecycle-hooks/skills/runtime-continuity/references/settings-catalog.json)
  distinguishes direct changes, changes requiring confirmation and requests.
- **E12.** [The guard](../../native/handoff-packet/src/pre_tool_use.rs) checks tool calls.
  [The launcher](../../native/handoff-packet/src/guard_launcher.rs) relays a verdict. If it
  cannot obtain one, it lets the call continue, preserving a separate delegation refusal.
  [The account writer](../../native/handoff-packet/src/guard_record_writer.rs) attempts to
  record the reason and occurrence count by CLI, entry class and release. Missing account
  facts, an unavailable writer or an expired budget can leave no record. Conversion does
  not check that the launcher is installed before removing a recognized guard [E7].

## 10. References

- The relation table links the earlier decision records.
- [ADR-90](adr-90-role-plugins-and-common-hooks.md#24-project-jobs-for-repositories-that-opt-in)
  records the opt-in boundary for project state.
