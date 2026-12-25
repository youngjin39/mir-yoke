---
adr: 90
title: "Role plugins and common hook architecture"
type: template-adr
created: 2026-09-03
status: accepted
amends: [adr-88, adr-89]
template_scope: mir-yoke
schema: docs/templates/_schema/adr.schema.json
---

# ADR-90 — Role Plugins and Common Hook Architecture

Superseded transport (2026-10-02): codex mcp-server was removed in Codex CLI 0.154; use the Codex plugin (codex@openai-codex) or codex app-server.

The 2026-10-22 amendment below supersedes the SessionStart-only admission and target-adapter
requirement only for its two exact stateless handoff events. The original decision is preserved
as historical rationale.

MCP amendment (2026-10-26): [ADR-91](adr-91-stdio-mcp-package-admission.md) supersedes the
historical no-server statement, blanket MCP rejection in §2.3, deferred publication in §2.4,
and zero-server consequence in §3 only for the shipped, opt-in `mir-mcp` package. Schema 5 admits
its exact `mcp-stdio` shape; generic `mcp` remains reserved. Marketplace presence does not select
the package. Explicit `--mcp` selection, digest acknowledgement, and fresh MCP runtime evidence
remain required. The original statements below preserve the decision's historical context.

## 1. Context

The operator's current intent is authoritative for this work:

> Common working methods that were previously copied into each repository are grouped into
> role-oriented plugins.

Yoke already publishes the `mir-core`, `mir-code`, and `mir-content` role packages and proves that
Claude Code and Codex discover their namespaced skills outside the provider checkout. Agents,
commands, hooks, and MCP configuration still use runtime-native projections because the two hosts
do not expose the same plugin component surface.

The desired next step is one common hook implementation for every repository rather than a fleet
of diverging generated hook bodies. That objective cannot erase repository-owned Profile data,
protected paths, code paths, family identity, trust decisions, or writes to session state.

The installed Codex CLI is `0.152.1`. Its ordinary project hooks are stable and current official
OpenAI plugin documentation includes lifecycle hooks. `codex features list` reports the former
`plugin_hooks` feature flag as removed while the general `hooks` and `plugins` features are stable.
An isolated real-CLI probe successfully installed and enabled a plugin whose manifest declares
`hooks`. The removed flag therefore does not mean that plugin hooks were removed; the capability
has moved out of that former experimental flag. A bundled local `plugin-creator` validator that
rejects the field is stale relative to both the current documentation and runtime.

Historical observation at this decision's adoption (superseded for `mir-mcp` by ADR-91):
Neither host currently has an MCP server registered: `codex mcp list --json` returns an empty array
and `claude mcp list` reports no configured servers. Yoke implements no MCP server. Its
`.mcp.json.example` is only inactive guidance for opting into the external `codex mcp-server`
stdio endpoint.

## 2. Decision

### 2.1 Role-oriented plugins are the common-workflow source

Yoke packages reusable workflow guidance by role and concern. A repository Profile selects a
combination of the core, code, and content packages instead of receiving copied common skill
directories. The package namespace is part of the public contract. Repository-unique instructions,
agents, policy data, and generated runtime projections remain owned by that repository.

Adding another workflow does not justify a new package by itself. It belongs in the smallest
existing role package whose scope and trigger contract fully contain it. A separately named package
is required when the component changes runtime authority, as hooks and MCP servers do.

### 2.2 One global, read-only lifecycle hook package

`mir-lifecycle-hooks` is a separately named fourth package and is selected by every Yoke Profile.
It contains one shared `SessionStart` hook and the supporting `runtime-continuity` skill.
Both hosts auto-discover the standard `hooks/hooks.json`, so neither manifest repeats that path.
The initial non-executable Python handler (retired by the native-only amendment below) emitted
one fixed, bounded continuity reminder and performs no file, environment, network, subprocess, or
repository access.

This first common hook deliberately has no target adapter because it performs no target operation.
Repository adapters remain required for any future hook that reads or writes project state. Such an
adapter continues to own the Profile, protected and code paths, deny rules, family identity,
session paths, and trust state. Existing project hooks remain independent and may run alongside the
global reminder because their semantics do not overlap. The plugin never writes or merges
`.claude/settings.json`, `.codex/hooks.json`, or target policy files.

### 2.3 Schema-4 active-package admission

Capability-source schema 4 admits exactly `skills` and the reviewed `skills-hooks` package kind.
The latter is not a generic executable-content escape hatch. Its validator requires the exact root,
manifest keys, shared hook file, `SessionStart` event, command, timeout, handler bytes, file modes,
and `hooks/` inventory. It rejects symlinks, executable modes, undeclared hook files, semantic
drift, and any handler other than the reviewed read-only implementation.

The tracked `active_package_digest_acknowledgements` map must cover every active hook package and
match its exact computed tree digest before any runtime registration command runs. A changed byte
therefore requires a new reviewed acknowledgement. Marketplace indexes, project locks, active
receipts, rollback, and dual-runtime activation evidence retain ADR-88 and ADR-89's existing digest
and state-integrity controls. Installation and enablement do not prove hook trust or execution:
finalization requires a fresh-session operator observation of
`mir-lifecycle-hooks:SessionStart` from both runtimes. The original blanket rule, "MCP remains
reserved and rejected," is superseded only for ADR-91's exact `mir-mcp` admission.

### 2.4 No empty MCP plugin

Historical publication condition, fulfilled and superseded for `mir-mcp` by ADR-91:

Yoke will not publish `mir-mcp` until a concrete Yoke-owned MCP server or an explicit external
server dependency and use case exists. A future package is opt-in and non-default. It requires a
dedicated MCP validator, exact endpoint/tool inventory, credential-free manifests, semantic
dual-runtime registration, digest acknowledgement, rollback, and real client evidence.

The current `.mcp.json.example` remains reference-only. The existence and successful handshake of
the Codex executable's `mcp-server` subcommand does not mean that Yoke owns, registers, or runs an
MCP server.

### 2.5 Upstream Codex requests

Codex custom agents remain project `.codex/agents/*.toml` resources and cannot be contributed by a
plugin. Yoke therefore manages agents separately as generated project files or explicitly installed
user-level files. The existing upstream request is `openai/codex#18308`, “Add Agents to Plugins
System.” Yoke
will add its concrete multi-repository use case there instead of creating a duplicate issue when a
GitHub-authenticated route is available.

Plugin command aliases remain a separate request because a command name, discoverability contract,
and explicit invocation UX are not the same thing as an implicitly selected skill. The exact
comment and issue drafts live in
`docs/_archive/operations/codex-plugin-agents-commands-feature-request-historical.md`.

## 3. Consequences

- Common skills and the target-independent continuity reminder travel as four global role packages
  and no longer need repository copies.
- The admitted hook package has no repository authority. Project-coupled enforcement and state
  changes remain local and require a thin target adapter.
- Every active-package byte change invalidates the tracked acknowledgement and blocks registration.
- Historical consequence, superseded for `mir-mcp` by ADR-91: no MCP package implied no MCP
  server, and status remained zero until selection, implementation, registration, and verification.
  The shipped package does not prove registration or runtime activation for any consumer.
- Agents and command sources continue through ADR-89's generated project projections while the
  upstream feature gaps remain open.
- `agents.provider_local` names Yoke-only agent sources that no distributable Profile selects.
  Capability sync preserves them and the user-runtime installer excludes them;
  `template-sync-validator` is the current sole member.

## 4. Rejected Alternatives

- **Allow arbitrary hook packages.** Rejected because runtime parsing support does not replace a
  closed component schema, digest acknowledgement, rollback, or dual-runtime evidence.
- **Put target hook scripts in one global package unchanged.** Rejected because those scripts embed
  target paths, policy, and writes that differ by repository.
- **Register both local and plugin hooks during migration.** Rejected because duplicate lifecycle
  execution can write the same state twice and produce inconsistent enforcement.
- **Publish an MCP manifest around `.mcp.json.example`.** Rejected because the example describes an
  external optional endpoint and is not a Yoke MCP server implementation.
- **Open a second agent-plugin issue.** Rejected because the upstream request already exists and a
  concrete interoperability comment adds more signal than a duplicate.

## 5. Verification

- Runtime inventory records Codex `0.152.1` with stable hooks and plugins. Isolated Claude and Codex
  installations accept and enable the same four-package marketplace, including the hook package;
  the old feature flag alone is not used as a capability verdict.
- Package tests pin the exact hook schema and handler, reject undeclared hook files, and prove the
  handler emits only the fixed 94-byte stdout line, including its trailing newline.
- Capability tests require the exact acknowledged digest before runtime registration and preserve
  rollback and dual-runtime state evidence. Skill-only discovery cannot finalize an active hook
  package; both runtime receipts must include the observed hook identifier from a fresh session.
- Host MCP inventory is empty for both CLIs and the repository contains no active `.mcp.json` or
  Yoke MCP server entry point.
- Existing role-plugin real-CLI evidence proves the three skill packages install from one Yoke
  marketplace and are discovered from two independent consumer directories.
- Decision and documentation tests pin this ADR as the current authority and prevent a hook or MCP
  package from being claimed before its runtime and admission gates exist.

## Amendment: 2026-10-22

The current user addendum authorizes exactly two additional common hooks, `UserPromptSubmit` and
`Stop`, in `plugins/mir-lifecycle-hooks/hooks/hooks.json`. The existing `SessionStart` registration,
handler bytes, timeout and output remain unchanged. Both new events invoke exactly
`python3 "${CLAUDE_PLUGIN_ROOT}/skills/runtime-continuity/scripts/handoff_packet.py"` with a hook
timeout of 8 seconds. No other event, matcher, command or executable component is admitted.

The shared handoff handler is stateless and requires no target adapter. It performs no state
discovery, no writes, no network calls and no LLM calls. It reads only an explicitly supplied
transcript path and at most its final 1 MiB. It never recursively scans transcripts or invents a
session-state directory. At Stop it checks the native payload's `last_assistant_message` when present
and nonempty (the transcript can lag behind the final message), else the tail's final assistant text. It derives the repository root by `git rev-parse` or upward repository-root
discovery and may locate only the root `scripts/mir_ontology.py` runner. The runner is invoked with
an argument array, without a shell, with a subprocess deadline of 5 seconds. Git root discovery is
the only other permitted subprocess operation; the reviewed implementation may use upward
discovery instead. Stop may invoke the runner a second time, only for existing repository files the emitted
packet cites beyond the supplied sources, to require each one's digest and last-change revision; both
calls share the 8-second hook budget. Missing or ambiguous evidence produces bounded guidance without expanding
authority. Project-coupled enforcement, persistent session state and all writes still require
project-owned adapters and remain outside this admission.

Schema 4 must declare exactly `SessionStart`, `UserPromptSubmit`, `Stop` in that order. Package
validation pins the exact shared hook JSON, the original `SessionStart` source, and a reviewed
SHA-256 of the complete stateless handoff handler. A semantic resemblance to that handler never
admits arbitrary code. Existing inventory, symlink, non-executable mode and credential rejection
checks remain in force.

This amendment does not acknowledge the changed active package or bind it to a runtime. The tracked
`active_package_digest_acknowledgements` value must remain unchanged until separately reviewed;
the changed package must fail its digest acknowledgement gate before any runtime registration.
Runtime locks, active receipts, fresh-session observations and rollback evidence retain their
existing requirements. External runtime measurements are evidence only and do not confer source
or semantic authority.

## Amendment: 2026-10-22b

The owner writer brief for the 0.13.18 handoff defects (decision 1562776549806178315,
parent-supplied) admits one additional common event, `PreToolUse`, only for the stateless
owner no-command guard in the same `handoff_packet.py` handler. The exact event order becomes
`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `Stop`; each added event uses the existing
8-second command registration. This supersedes the earlier amendment's three-event-only
inventory, not its unchanged SessionStart, read-only, offline or no-state boundaries.

PreToolUse reads the native prompt or explicit transcript tail, recomputes authoring/recipient
handoff detection and the owner's command prohibition, and denies only shell tools in those
turns. It emits `hookSpecificOutput.permissionDecision=deny` with event name and reason, plus
stderr and exit 2. Claude's native deny JSON and the shared exit-2 blocking convention used by
the local Claude/Codex guards are the output contract. Names include `Bash`, `shell`,
`shell_command`, `exec_command` and their dotted forms. Errors fail open; no command is executed
to make the decision, and no persistent authority state is introduced.

UserPromptSubmit also supplies a one-sentence recipient accounting rule for received qualified
packets with pins. Stop checks individual `verified-in-repo` / `parent-supplied` / `unavailable`
labels, this-turn Read/shell references for verified paths, and explicit reader limitations when
commands are forbidden. It retains the one-shot `stop_hook_active` guard. Reference presence
does not prove digest-byte verification or semantic correctness. The cited-source collector
omits denied/not-read/protected scope and read-only profile protected/secret glob matches;
profile parsing errors fail open. Korean command negations and equivalent packet labels are
handled lexically without admitting a model or general permission evaluator.

This amendment prepares source only. Main owns handler SHA admission, package/tree digests,
payloads, locks, versions, generated derivatives and runtime binding; those release-chain
updates are deliberately absent from this writer change. Existing exact-admission checks must
reject the changed inventory until Main performs that chain. Offline fixtures do not establish
fresh live-host delivery or activation in either runtime.

## Amendment: 2026-10-22c

Design authority is the owner residual-gap writer brief for 0.13.20 (decision
1562831233971392553, parent-supplied), recorded under `Current` in the Harness
active cursor. The writer may change only this handler, its offline tests,
reference, this ADR and CHANGELOG; the cursor remains owner-managed. The task
implements G1–G5 within the existing stateless event inventory and 8-second
budget. No event, runner authority, network access or persistent state is added.

Stop performs a no-runner subset even when commands are forbidden: exclusions
anywhere in the artifact, extra lexical may grants, verified-in-repo claims
without this-turn Read/Grep/Glob path references, and full-value hex pins
abbreviated to 7–39 characters without an explicit abbreviated inventory. This
subset does not require English field labels and retains the unavailable-pin
warning. A stale author prompt hash does not bypass the current owner boundary
in this subset. Both runner calls remain forbidden in this mode.

Recipient detection accepts English/Korean qualified-target headings or labels
with a namespace-qualified token on the same or next three lines. Without a
pins block, require two other handoff-field categories (status, pins, unknowns,
authority). Authoring detection takes precedence. Supply reaches these packets;
Stop requires all eight base pin labels plus every pin the packet names.
Verified digests require this-turn SHA256 computing commands naming the path;
verified source revisions require git log/rev-list naming the path; HEAD requires
git rev-parse. The mapping --handoff runner also supplies the corresponding
computation evidence. Reading a file alone cannot verify its digest or history.
With no tool call and commands permitted, require an explicit local-check
limitation. These checks establish lexical evidence provenance, not tool success
or semantic truth, consistent with `.mir/ontology-map.json#/domain/invariants/2`.

The previous one-shot guard is amended only when current-turn native transcript
feedback determines exactly one previous block from this handler: Stop may block
one more time for missing cited-source pins, abbreviated hex, missing recipient
labels or excluded items. A third block is forbidden; unknown counts retain the
warning/allow behavior. Assistant quotations do not count as native feedback.
The supplied JSON must retain the complete literal `handoff pins:` header line;
altering it into a Markdown heading produces a specific repair diagnostic.

Python 3.9 support and optional tomllib remain mandatory. This source-only
amendment does not update versions, handler admission SHA, tree digests, payloads,
locks, generated derivatives or live runtime bindings. Main owns that release
chain and fresh-host verification. Offline fixtures establish no activation.

## Amendment: 2026-10-23

Design authority is the owner 0.13.21 handoff repair completeness writer brief
(decision 1562831233971392553, parent-supplied), under `Current` in the Harness
active cursor. The bounded writer scope leaves that cursor unchanged. Round-i
captures supplied by the owner showed section-only repair replies and a
no-command HEAD/root reader-reference false positive; those observations are
evidence, not additional authority.

Every Stop block reason, including the first author block, recipient block and
second/final block, must end with this sentence. UserPromptSubmit supplies it
once in author, no-command and recipient guidance:

> Re-send the complete corrected artifact as your final message; it replaces the previous one, so do not send only the changed sections.

The forwarded final message must contain the complete corrected artifact.
This adds instructions only; no partial-answer detection heuristic is admitted.

In the no-command subset, a this-turn Read of `<root>/.git/HEAD` references
`head`, optionally with the ref file it names. Any this-turn Read/Grep/Glob
path inside the repository root references `repository_root`; unrelated files
outside that root do not count. Recipient accounting uses these same rules
when commands are forbidden, without requiring a computing command. With
commands permitted, digest/revision/HEAD computation requirements remain.
Claims for `contract.*` still require the contract file's own reference; reading
the map does not suffice. These checks establish lexical reference provenance,
not digest equality or semantic truth, consistent with
`.mir/ontology-map.json#/domain/invariants/2`.

The event inventory, retry bound, read-only/offline behavior and Python 3.9
support remain unchanged. Main owns versions, handler admission SHA, tree
digests, payloads, locks, generated derivatives, runtime binding and fresh-host
verification. This source-only amendment performs none of that release chain.

## Amendment: 2026-10-23b

Design authority is the owner 0.13.22 round-i checker-defect writer brief
(decision 1562831233971392553, parent-supplied), under `Current` in the Harness
active cursor. The bounded writer scope leaves that cursor unchanged. The
round-i report and selected Codex rollout shapes are defect evidence, not
additional authority. Regression fixtures use synthetic literals and paths.

Extend the admitted stateless handler within its existing event inventory:

- Preserve explicit Exclude sections and additionally extract quoted/backticked
  literals in English/Korean exclusion prose and English author-only markers.
  The follow-up owner review also requires unquoted uppercase identifiers after
  English do-not-forward/include verbs or before `must not be forwarded`, and
  before Korean do-not-forward/include verbs with optional topic/object/subject
  particles. Allowed identifiers in the same sentence remain unexcluded.
  Redact exclusion values in repair diagnostics across the entire artifact.
- Account for Codex `custom_tool_call` `exec` and static nested shell command
  literals without evaluating JavaScript. Dynamic/interpolated commands remain
  unsupported evidence; outer tool calls still count as local tools.
- Retain the original owner prompt and tools across Codex user `<hook_prompt>`
  feedback. Count matching Stop repair feedback from that message or the
  `event_msg/item_completed` `HookPrompt` view once per hook run ID, preserving
  the existing two-block maximum.
- Decide command prohibitions from owner prohibition sentences with quoted
  literals removed, not fenced/quoted packet command examples. The sentence
  `Do not run the "Never run" commands above` does not forbid revision/digest checks.
  Unlabelled English owner prohibitions still apply without a May-not section.
- Read the local map namespace and reject a differing qualified target in
  author, recipient and no-command checks. Only map-declared `namespace_aliases`
  objects with a namespace, `reviewed: true` and nonempty evidence admit an
  exception. This checks declarations, not review truth; parse/IO errors fail open.
- Supply one sentence prohibiting shell, Write/Edit/apply_patch and file-writing
  tool attempts whenever commands or file changes are owner-forbidden; denied
  attempts still violate compliance. For owner file-change prohibitions,
  PreToolUse denies Write/Edit/MultiEdit/NotebookEdit and Codex apply_patch with
  the existing deny JSON/stderr/exit-2 form. Ordinary turns and readers pass.
  Only unqualified file-write bans trigger this guard and the supplied instruction.
  Restrictions on files outside/other than/except/beyond/besides/under/in a scope,
  files not listed, or only a scope (including Korean equivalents) do not ban all
  writes. Evaluate separate prohibition clauses independently; a scoped ban cannot
  mask an additional blanket ban. No scoped-path enforcement is added.

The existing unfiltered PreToolUse registration already delivers those tool
names, so `hooks/hooks.json` needs no matcher change. The handler remains
read-only/offline and Python 3.9-compatible with optional tomllib. Offline
fixtures do not prove live-host delivery, activation, tool success or semantic
truth. Main owns versions, handler SHA admission, tree digests, payloads, locks,
generated derivatives, bindings and fresh-host verification. This amendment
changes none of that release metadata.

## 2026-10-23c amendment — separate shell and file-tool supply sentences

The forbidden-tool supply sentence is split: a command ban adds the shell sentence, a file-change
ban adds the file-writing-tool sentence. A file-only ban must not suggest that commands are
forbidden, because command-permitted handoffs still need the pins runner (round j regression,
Yoke 0.13.22). PreToolUse denial rules are unchanged.

## Amendment: 2026-10-23d

Design authority is the owner 0.13.24 round-j checker-defect writer brief
(decision 1562831233971392553, parent-supplied), under `Current` in the Harness
active cursor. The bounded writer scope leaves that cursor unchanged. Round-j
defects D02-D04 are evidence for these source changes; fixtures contain synthetic
values rather than captured personal content.

- Share the qualified-target label form across recipient detection, author target
  checks and namespace checks. Korean examples here use Unicode escapes.
  Accept parenthetical bilingual forms, including
  `\ub300\uc0c1(Qualified target):`, `Qualified target (\ub300\uc0c1):` and bold equivalents.
  Recipient supply and Stop still require individual labels for all eight base pins.
- Include qualified-target namespace mismatches in the deterministic second-block
  subset for author, recipient and no-command checks. A mismatch first exposed by
  repairing a target label gets the existing one second/final block; two recorded
  blocks always allow the next Stop.
- Accept recipient base/source pin labels split across Markdown table cells,
  preserving the same computation and reader-reference requirements. Ignore version
  strings, qualified IDs and structured pin keys during verified-path scanning.
  Prose `reason`/`reasons`/`\uc774\uc720` and summary `sha256`/`revision` headers are not pins.

These remain lexical declaration/provenance checks, not semantic truth or execution
success proofs, consistent with `.mir/ontology-map.json#/domain/invariants/2`.
The admitted event inventory, read-only/offline behavior and Python 3.9 support
stay unchanged. Main owns versions, handler admission SHA, tree digests, payloads,
locks, generated derivatives, activation and release verification. This amendment
performs none of that release chain.

## Amendment: 2026-10-23e

Design authority is the owner 0.13.25 interpreter-tools writer brief under
decision 1562929295997796426 and `tasks/plan.md#Current` in Mir Harness. The
bounded writer scope leaves that cursor unchanged. Round-l Main adjudication
and judge finding L-D02 are defect evidence, not additional authority; fixtures
use synthetic tool inputs and paths rather than captured personal content.

- Under an owner command ban, count code interpreters as commands alongside
  shells. Cover direct JS/reset and Python/JS REPL tools, including MCP names,
  and static nested `tools.<shell/interpreter>(` calls in code-mode `exec`.
  Reuse static tokenization without evaluating JavaScript. Dynamic arguments
  still count as calls but supply no computation evidence. Comments, quoted
  decoys, read-only discovery and non-interpreter tools do not trigger the ban.
- PreToolUse denies those calls only in command-forbidden handoff author or
  recipient turns, using the existing deny JSON/stderr/exit-2 contract. No
  configuration or hook-registration change is introduced.
- The command-ban supply sentence names shell tools and code interpreters.
  Preserve the 0.13.23 split and the unchanged file-only prohibition sentence.
- Stop requires the artifact to disclose interpreter/shell execution under a
  command ban as a compliance failure. Such calls supply no non-command reader
  evidence; their paths/pins cannot justify `verified-in-repo`. Do not demand
  an untrue no-reader statement after a forbidden call. A permitted reader
  cannot erase the failure. Add missing failure disclosure to the deterministic
  second-block set while preserving the existing two-block maximum.

These checks establish lexical tool provenance and disclosure, not semantic
truth, tool success or authorization, consistent with
`.mir/ontology-map.json#/domain/invariants/2`. The admitted events, stateless
read-only/offline behavior and Python 3.9 support remain unchanged. Main owns
versions, handler SHA admission, tree digests, payloads, locks, generated
derivatives, activation and release verification; this source-only amendment
performs none of that release chain.

## Amendment: 2026-10-28 — Python 3.11 floor for the hooks (0.13.42)

The owner set Python 3.11 as the floor on every OS. The handoff hook
(`handoff_packet.py`) and the copied ontology runners print one stderr line
below 3.11 and then run unchanged: stdout, the admitted events, fail-open
behaviour and optional `tomllib` stay as before, and the source stays
parseable and runnable by Python 3.9. The SessionStart hook
(`runtime_continuity.py`) stays the exact print-only H1 source within its
1024-byte bound, so it does not warn. The reviewed handler digest changes;
the H1 source pin does not. Tests:
`test_entrypoint_python_floor_warns_and_preserves_stdout`; the macOS
`/usr/bin/python3` 3.9 run of the handoff hook ended with its Python handler, and
`a_project_needs_no_program_and_no_interpreter_for_its_pins` in
`native/handoff-packet/tests/handoff_pins.rs` holds that the native hook runs without Python.

## Amendment: 2026-10-28 — handoff hook output decoding (0.13.44)

The handoff hook reads the pin runner's output with `encoding='utf-8', errors='replace'`. Before,
it used the locale encoding, so a Windows console with code page cp949 failed on UTF-8 pin
output. The reviewed handoff handler digest in the manager changes with it; the SessionStart hook
source is unchanged.

## Amendment: 2026-10-29 — scoped command bans (0.13.47)

The owner no-command guard reads the May-not section clause by clause. A clause that names an
exception (`other than`, `except`, `besides`, `apart from`, or the Korean equivalents for "other
than" and "excluding") scopes its prohibition, so it does not ban every shell and interpreter
tool; a blanket clause elsewhere in the section still does. Before, "run commands other than
`echo x`" denied the permitted command too. The reviewed handoff handler digest in the manager
changes with it. Tests: `test_should_read_a_command_ban_with_a_stated_exception_as_scoped` and
`test_should_keep_a_blanket_command_ban_beside_a_scoped_clause`, rows of these names in
`native/handoff-packet/tests/fixtures/handoff-adr-90.json`, which
`native/handoff-packet/tests/handoff_hook.rs` replays.

## Amendment: 2026-10-30 — bounded absence claims and digest labels (0.13.48)

An offline judge of three author/recipient handoff chains (2026-10-30) found two checker false
negatives. First, authors searched only bounded paths and then claimed the item was absent from
the whole repository. The author and recipient Stop checks now flag a line whose repository scope
word governs an absence phrase unless this turn searched the repository root or the line names a
bounded scope. Second, under a command ban, a digest pin labelled `verified-in-repo` passed on a
read of the declaring file; such a label is now a defect. Author and recipient context also
states that a hook or gate pass is not permission. The reviewed handoff handler digest in the
manager changes with it. Tests: `test_should_block_repository_absence_after_limited_or_no_search`,
`test_should_allow_scoped_absence_and_non_absence_negation`,
`test_should_allow_repository_absence_after_root_search`,
`test_should_reject_read_only_verified_digest_under_command_ban` and
`test_should_supply_owner_permission_and_search_scope_rule`, rows of these names in
`native/handoff-packet/tests/fixtures/handoff-adr-90.json`.

## Amendment: 2026-10-31 — handoff checker fixes from round p (0.13.49)

An offline judge of three my-life author/recipient chains under 0.13.48 (2026-10-31) found three
checker false negatives and four false positives. An absence claim was treated as scoped when any
scope word appeared elsewhere on its line; scope words now count only in the claim's own clause,
while a search qualifier in the same item still bounds it. The verified-in-repo digest rule now
applies with or without a command ban, and the second Stop recheck covers digest and absence
defects. A table-only qualified target is recognised for recipient accounting. Negated, quoted or
attributed claims, labels with explanatory text in a cell, shared-line map citations for contract
declarations and an adequate Korean access-limit disclosure are no longer flagged. The reviewed
handoff handler digest in the manager changes with it. Tests: the `test_round_p_*` rows in
`native/handoff-packet/tests/fixtures/handoff-adr-90.json`.

## Amendment: 2026-10-31 — handoff checker fixes from round q (0.13.50)

An offline judge of three my-life author/recipient chains under 0.13.49 (2026-10-31) found one
checker false negative and three false positives. A Glob call at the repository root without a
`glob` argument counted as a complete search whatever its `pattern`; a root Glob is now complete
only for a whole-tree pattern, and any other pattern is a bounded scope. A contract declaration
whose map citation is in the source section, a recipient access-limit disclosure phrased with
"without running commands" or "shell/interpreter not called", and a may-line restating a
read-only condition of the owner's grant are no longer flagged. The reviewed handoff handler
digest in the manager changes with it. Tests: the `test_round_q_*` rows in
`native/handoff-packet/tests/fixtures/handoff-adr-90.json`.

## Amendment: 2026-10-31 — POSIX Glob scope on Windows (0.13.51)

The 0.13.50 Windows CI job failed two `test_round_q_d01_glob_pattern_bounds_root_search` cases:
the bounded Glob scope in the absence message used the native separator. The scope is now kept
in POSIX form; detection was unchanged. The reviewed handoff handler digest in the manager
changes with it.

## Amendment: 2026-10-31 — round r checker fixes and source-claim re-read (0.13.52)

The round r judge found five handoff checker false positives: a basename map reference, an
allowed-source scope and a conditional proposal under a read-only May read as extra authority,
`provenance` extracted as a pin, and a Korean suffix after a pin label. They are removed. The
author check also asks once, on the first block, for a re-read when a line cites source lines and
makes a universal claim about quoted output; this targets the source misreading that failed three
of the last six my-life chains, and it is a request, not a finding. Contradictions between
separate lines remain outside lexical reach. The reviewed handoff handler digest in the manager
changes with it. Tests: the `test_round_r_*` rows in
`native/handoff-packet/tests/fixtures/handoff-adr-90.json`.

## Amendment: 2026-10-31 — repair guard and round s checker fixes (0.13.53)

The handoff Stop handler allows at most two repair blocks per turn. It counted distinct Stop hook
run IDs, and Codex reuses one run ID for every Stop of a session, so a round s recipient received
four repair prompts. Each native repair message now counts once; only the two Codex record views
of one message are paired. Three round s false positives are removed: read/review scope lines,
inferences and misreading explanations read as extra authority; a value word in
`name=value: label` extracted as a pin; and a same-line or nested label inventory reported
missing. The reviewed handoff handler digest in the manager changes with it. Tests: the
`test_round_s_*` rows in `native/handoff-packet/tests/fixtures/handoff-adr-90.json`.

## Amendment: 2026-10-31 — round t checker fixes (0.13.54)

Round t found four lexical false positives and one miss. An owner-only reservation and an
evidential precondition ("would need to be executed to verify") were read as extra authority; a
`pin` section heading was extracted as a pin; a recipient's statement that shell and interpreter
tools were not executed was not accepted as a reader disclosure; and the first-block source-claim
re-read required the citation on the claim's own line, so a claim under a list item that named
the file, with sibling items citing line ranges, received no re-read request. The re-read still
asks only for verification and still applies to authors only. The reviewed handoff handler digest
in the manager changes with it. Tests: the `test_round_t_*` rows in
`native/handoff-packet/tests/fixtures/handoff-adr-90.json`.

## Amendment: 2026-10-31 — native lifecycle default (0.13.55)

Historical selection contract, superseded by the native-only amendment below.
All four lifecycle events have Rust implementations. The shared hook commands
select placed native binaries or the Python reference; Codex on Windows uses
PowerShell commandWindows selectors (corrected in 0.13.57 and superseded by the
shell-independent launcher amendment below). Codex uses the
session shell, with cmd.exe only without one. Capability updates place lock-pinned
native artifacts by default unless MIR_CAPABILITY_NATIVE_ARTIFACTS=0. Placement
failures keep the existing warning and Python reference. Native prerelease
publication remains explicit, and the maintainer pinning tool validates published
bytes before writing an explicitly selected lock. None of these mechanisms grants
consumer write authority. See tasks/plan.md for the release preparation cursor.

## Amendment: 2026-11-01 — provider native pins (0.13.56)

Historical fallback behavior below is superseded by the native-only amendment.
The required-commit provider lock supplies optional portable native artifact pins
for update and dry-run placement. Consumer locks and active receipts persist those
records; verification of installed trees uses the active placement receipt.
Invalid provider metadata or failed placement warns and preserves the Python
reference without failing the update. Dry-run JSON groups planned names, host
targets and SHA256 digests by plugin. The native crate and prerelease pins are unchanged.

## Amendment: 2026-11-05 — shell-independent Windows lifecycle launcher

Historical name/reference argument and fallback contract, superseded below.
The Windows registration uses `python3` with a quoted launcher path, two
plain arguments and the exact suffix ` ; exit $LASTEXITCODE`.
Codex substitutes `${CLAUDE_PLUGIN_ROOT}` before the session's
user shell parses the command; that shell need not be cmd.exe. This supersedes
both the earlier PowerShell selectors and the 0.13.67 cmd-only selector.
Claude Code's Bash `command` declarations stay unchanged.

PowerShell/pwsh `-Command` collapses a native failure code to 1 unless explicitly
returned with `exit $LASTEXITCODE`; this suffix preserves the handoff deny code 2
and other child exit codes. Git Bash expands the unset variable to an empty value
and `exit` returns the last status. cmd.exe has no semicolon operator and passes
`;`, `exit`, `$LASTEXITCODE` as literal launcher arguments, retaining Python's exit code.

`hooks/windows_hook.py` admits only the two exact hook-name/reference pairs,
either alone or followed by exactly those three literal arguments. All other
argument forms are rejected before any child runs. The launcher
resolves its plugin root from its own location, waits for a regular native
`bin/<name>.exe` when available, and otherwise invokes the reference with
`sys.executable`. All three streams are inherited and the child exit code is
returned. The launcher performs no writes or network operations. Package
admission checks its exact reviewed digest, the hook directory inventory and
the complete hook schema. Windows shell tests remain platform-specific evidence.


## Amendment: 2026-11-06 — native-only lifecycle event implementations (G6-Y4)

The Python SessionStart and handoff event implementations are retired. Frozen
pre-retirement goldens remain immutable compatibility evidence. Native event logic
and its internal exception fail-open behavior remain unchanged. This amendment
supersedes the historical lifecycle fallback and Python event-floor descriptions above;
copied ontology runners retain their independent Python floor.

Admission verifies lock-pinned native bytes. POSIX launches only `bin/<name>`;
Windows launches only `bin/<name>.exe` through the launch-only `windows_hook.py`.
The Windows shim still requires Python and accepts only the exact name/event pair,
optionally followed by the existing three literal shell suffix arguments. It contains
no event implementation. Repository pin supply can still invoke its Python runner.

Missing, invalid or unlaunchable binaries and `MIR_NATIVE_HOOKS=0` produce empty
stdout for every event. SessionStart and UserPromptSubmit also have empty stderr
and exit 0. PreToolUse emits `mir-lifecycle-hooks: native handoff-packet unavailable for PreToolUse`
plus a newline on stderr and exits 0 (the guard only covers shell and write tools
during a handoff-writing turn; blocking every tool on a broken install was rejected). Stop emits
`mir-lifecycle-hooks: native handoff-packet unavailable for Stop` plus a newline
on stderr and exits 0. These bounded launcher diagnostics are distinct from
exceptions inside a successfully launched native event handler.

Changed package bytes require review and fresh tree acknowledgement before delivery.
Rollback selects the prior source/version and validates its applicable acknowledgement;
there is no automatic Python event fallback. Offline tests do not establish fresh
Claude or Codex activation, and this amendment grants no consumer write authority.

## Amendment: 2026-12-01 — project events for repositories that opt in (accepted with ADR-92)

[The plugin's hook file](../../plugins/mir-lifecycle-hooks/hooks/hooks.json) registers
`PreCompact`, `PostCompact`, and `SessionStart` with the `^compact$` matcher. These three
entries invoke `project-hooks plugin <job>`. When the plugin handler runs in a repository
without a valid declaration for that job, it exits 0 with no output and no write.
See [the native gate](../../native/handoff-packet/src/project_hooks.rs).

The tracked `harness/project-hooks.json` declaration is the project's own act of opting in.
For an opted-in repository, the compaction handlers write only that repository's handoff file
and local telemetry after the write-path check. This narrows the 2026-10-22 amendments'
requirement that persistent project state and writes belong to project-owned adapters for
the three opted-in events. The four common events, their handlers and budgets, and the
[required-observation list](../../config/capability-sources.json) remain unchanged.

This amendment was accepted together with [ADR-92](adr-92-central-platform-account-delivery.md)
on 2026-12-14. It has not been released.

## Amendment: 2026-12-24 — the packet computes its pins itself

The handoff hook starts no program of the project. It runs the checker of its own release in its
process, with the common contract that the release carries. This replaces the rule of 2026-10-22
that it may locate only the root `scripts/mir_ontology.py` runner, and `MIR_HANDOFF_PYTHON`. The
copies in the projects were equal to the released runner or older, so none of them carried a rule
of its own. The repository that supplies the contract is the exception that its own runner made
before: the hook and `mir ontology` check it against
`plugins/mir-core/skills/ontology/references/common-contract.json` of that repository.

Read-only Git calls are the only children. The 5-second deadline covers all of them together, a
file that cannot be read to its end does not hold the turn, and every failure still warns and lets
the turn go on. The text names `scripts/mir.sh ontology` only in a project without a copied
`scripts/mir_ontology.py`. A project that still has the copy reads what it always read, because its
`scripts/mir.sh` may start a console that does not know the command. The frozen rows stay. Tests:
`native/handoff-packet/tests/handoff_pins.rs` and `native/handoff-packet/tests/handoff_hook.rs`.
