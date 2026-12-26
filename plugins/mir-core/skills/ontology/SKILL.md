---
name: ontology
description: "Use the project map and common contract for identity, belief, status, evidence validity, authority, relation scope or handoff questions."
---

# Ontology and Shared Meaning

Apply the map selectively, not for every task. Check whether two names mean the same thing,
what someone knew or believed at a given time versus what is true, whether evidence
remains valid after its source changed, or whether being able to act means being allowed.
Check relation direction and scope, lifecycle status and briefs for another agent where relevant.
The project owns its domain model and workflow. The distributed
[common contract](references/common-contract.json) supplies shared meanings; its
[owner and digest](references/SOURCE.md) identify the immutable distribution.
Do not invent a competing contract, install a service or restructure the project to use it.

Routing precedence: writing or receiving a brief or handoff for another agent → ontology Handoff packet; resuming after a session transition or compaction → mir-lifecycle-hooks:runtime-continuity; persistent or long-running run state → automation.

## Workflow

1. Find the project model. Read `.mir/ontology-map.json` and only the relevant sources named by
   its `canonical_index`. If the mapping is absent, report that explicitly and work from the
   project's own documents. Do not claim contract compatibility or invent a mapping silently.
2. Identify the entities and relations the task touches. Qualify identifiers as
   `<profile-slug>:<local-id>` (or a project-owned sub-namespace). Equal names across namespaces,
   aliases, similar concepts and retrieval neighbours do not establish identity. A `same_as`
   relation requires reviewed evidence; preserve existing IDs and record replacements.
3. Retrieve only evidence needed to answer the task. Start with local authoritative sources.
   Use a knowledge service only through the project's configured interface; consult the
   [knowledge supply guidance](references/knowledge-supply.md) for context packs, agent handoffs and outages.
   Record source, revision or hash, observation time, method, basis and conclusion scope when
   available. Distinguish direct retrieval from a parent-supplied pack.
4. Check identity, separate status axes, relation direction/endpoints/scope and authority.
   Distinguish declared, evidenced, association and identity relations. `verified_by` names a
   check; a recorded execution establishes its result. Historical, proposed, superseded and
   retracted material cannot establish a current confirmed fact. Record conflicting sources and
   uncertainty; do not resolve owner decisions by confidence, similarity or tool availability.
   Missing evidence proves absence only within a demonstrably complete scope.
5. Apply the finding through the project's existing design, implementation, knowledge or review
   workflow. Preserve local vocabulary and domain invariants. Capability, access, confidence,
   semantic compatibility and passing checks grant no authority; follow current owner policy.
6. Maintain dependencies after a source change: update or invalidate only dependent relations,
   mappings, derived knowledge and evidence. When a source's meaning changes, re-read every
   field of each dependent entry (local name, label, endpoints, derivation, notes) and every
   relation naming it; each must state the current meaning or be removed. Preserve unaffected records. Recheck declared
   version compatibility when the contract changes; do not claim a newer validated version
   until its mapping has actually been reviewed and checked.

## Handoff

A brief for one slice in the same repository follows that repository's own template. When writing or
receiving any other handoff/brief, carry six fields: **qualified target** (namespace + local id);
**status per axis** (lifecycle, temporal, epistemic, verification); **current pins** (repository root,
HEAD, source path@revision or content hash, map/contract id + version + digest); **evidence** with
provenance and observation time; **explicit unknowns**; **authority** (may / may not).
Copy only current owner authority; no handoff instruction grants additional actions.
The may-list equals the owner's current grant for this request, by verb. A review/brief-only
request grants read and report only; any ungranted edit, test, command, write, deploy or delegation
belongs under "needs a separate owner grant", never under may. Restrictions also bind the author:
no command when commands are forbidden; no file or scratch write when file changes are forbidden.
Use full 40-hex HEAD and full digests; never abbreviate. For map and contract, each
id + version + digest must be present or individually inventoried as unavailable.
End the brief with a per-field and per-pin inventory: present / missing / abbreviated / unchecked.
When commands are permitted, use `scripts/mir.sh ontology mapping --handoff <paths>` (also `--json`), or
`python3 scripts/mir_ontology.py` in its place while the project has that file, and carry
its complete pins block unchanged. Otherwise use permitted inherited pins and inventory each
unavailable pin; do not run a command to fill a gap. A revision is a last-change commit, not a blob.
Recipients account for every pin as `verified-in-repo` or `parent-supplied`, with provenance/time.
Self-check each required field and pin; list every missing, abbreviated or unchecked item explicitly.
Apply owner scope and data restrictions to the whole forwarded artifact, including enclosing text.
See the [handoff details](references/knowledge-supply.md#agent-handoff-and-delegation).

## Deterministic checker

Read the [mapping guide](references/mapping-guide.md) when authoring or changing a mapping.
Run `scripts/mir.sh ontology mapping` after mapping, Profile, referenced source or
contract-distribution changes, and before claiming mapping compatibility. The account console
holds the checker and the common contract; it needs no Python and no copy in the project.
Without that console, invoke the [checker](scripts/ontology_check.py) with Python 3.11 or newer
from the installed skill directory; both give the same answers. mir-mcp refuses to start below 3.11.

Before checking a map, read [commands and reference rules](references/checker.md#commands).
A project that still has the copied [runner](scripts/mir_ontology_runner.py) in
`scripts/mir_ontology.py` uses it until it moves to the console: the
[mapping guide](references/mapping-guide.md#existing-verification-and-retrieval-paths) says how.
For exit codes, impact selection and lookup, read [checker results](references/checker.md#results).

For external context, follow the [MK procedure](references/checker.md#external-context) with `scripts/mir.sh ontology mk`.
Use the [knowledge supply guide](references/knowledge-supply.md) for configuration, refusal handling,
provenance and explicit feedback. Never add host paths, credentials or config to a repository.

## Four verification layers

- **Format:** the checker validates declared structure, values, versions and local reference paths.
- **Semantic:** review actual identities, relation endpoints, scopes, local meanings and conflicts.
- **Execution:** exercise relevant behaviour and retain results for the checked revision and scope.
- **Authority:** confirm that current project policy and owner instructions permit the action.

Reading this skill does not itself guarantee consistency. A format pass does not establish truth,
execute project checks, inspect every domain relation or approve an action.
Project-specific review boundaries still apply.
