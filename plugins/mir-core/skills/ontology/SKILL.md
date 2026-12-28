---
name: ontology
description: "Check what a term, identity, status, relation or piece of evidence means with the project map and common contract, or write or receive a handoff that goes to another repository. Not for a brief inside one repository."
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
   [knowledge supply guidance](references/knowledge-supply.md) for context packs and outages.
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

A brief for one slice in the same repository follows that repository's own template. Any other handoff or brief
carries six fields:

1. **Qualified target:** namespace and local id.
2. **Status per axis:** lifecycle, temporal, epistemic, verification. What an actor knew or believed at a time stays
   apart from what is true.
3. **Current pins:** repository root, full 40-hex HEAD, source path with revision or content hash, and map and
   contract each with id, version and full digest. Never abbreviate, and never invent a missing value.
4. **Evidence:** claim, source, observation time, method, and whether it was retrieved directly or inherited.
5. **Explicit unknowns:** missing pins, conflicting or unavailable evidence, open meanings.
6. **Authority:** may and may not.

- The may-list equals the owner's current grant for this request, by verb. A request for a review or a brief grants read
  and report only. Every other edit, test, command, write, deploy or delegation goes under "needs a separate owner
  grant". What the parent may do, the child may not do for that reason alone.
- Restrictions bind the author too: no command when commands are forbidden, no scratch file when file changes are
  forbidden. Then use inherited pins and list each gap; run nothing to fill it.
- Excluded data stays out of the whole forwarded text, including headings, quotes and enclosing text.
- When commands are permitted, use `mir ontology mapping --handoff <paths>` (also `--json`), or
  `python3 scripts/mir_ontology.py` in its place while the project has that file, and carry its complete pins
  block unchanged. A `revision` there is the last-change commit and `sha256` covers the file bytes; neither is a blob ID.
- Name each task source that you left out as unknown. An inherited pin stays unchecked until somebody checks it.
- End with an inventory: each field and status axis as present, missing, abbreviated or unchecked, and each pin as
  parent-supplied, verified-in-repo, unavailable, missing, abbreviated or unchecked.
- The recipient marks every pin `verified-in-repo`, with source and time of its own check, `parent-supplied` or `unavailable`. When HEAD,
  a source, the map or the contract changed, it checks the affected claims again.

## Deterministic checker

Read the [mapping guide](references/mapping-guide.md) when authoring or changing a mapping.
Run `mir ontology mapping` after mapping, Profile, referenced source or
contract-distribution changes, and before claiming mapping compatibility. `mir` is the account console:
it holds the checker and the common contract, and needs no Python and no copy in the project. A project of the
Project Agent Kit starts the same console with `scripts/mir.sh`. The server `mir-mcp` offers the same work
as the tools `ontology_validate`, `ontology_lookup`, `ontology_impact` and `handoff_pins`.
Without the console, invoke the [checker](scripts/ontology_check.py) with Python 3.11 or newer
from the installed skill directory; both give the same answers.

Before checking a map, read [commands and reference rules](references/checker.md#commands).
A project that still has the copied [runner](scripts/mir_ontology_runner.py) in
`scripts/mir_ontology.py` uses it until it moves to the console: the
[mapping guide](references/mapping-guide.md#existing-verification-and-retrieval-paths) says how.
For exit codes, impact selection and lookup, read [checker results](references/checker.md#results).

For external context, follow the [MK procedure](references/checker.md#external-context) with `mir ontology mk`.
Use the [knowledge supply guide](references/knowledge-supply.md) for configuration, refusal handling,
provenance and explicit feedback. Never add host paths, credentials or config to a repository.

## What a pass means

The checker validates format: declared structure, values, versions and local paths. It does not show that a relation
is true, that a check was executed or that an action is allowed. Review identities, endpoints, scopes and local
meanings yourself, run the relevant checks, and ask the owner's policy for permission.
