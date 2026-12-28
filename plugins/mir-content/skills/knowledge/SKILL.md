---
name: knowledge
description: "Ingest or lint repository knowledge and answer from cited notes, memory or prior decisions."
---

# Knowledge

When identity, relation or status meaning affects the task, apply `mir-core:ontology` using the project-owned mapping.

1. Locate the repository-owned or explicitly configured knowledge destination, schema, ownership,
   and write authority. If none exists, propose a local artifact or ask for a destination; do not
   assume a shared service.
2. Record source identity, retrieval date, authority, scope, and licensing or privacy constraints.
3. Separate source facts, interpretation, decisions, and open questions. Preserve citations or
   durable references for every reusable claim.
   When answering from repository memory or notes, search the memory with
   `mir context pull "<question>"` or `mir memory query <words>`, and cite the exact supporting record. If
   evidence contradicts the question's premise, state the contradiction; never substitute
   a near-match record, and keep conflicting records as an explicit unknown.
   For a learned lesson or memory note, default to no write. A positive note requires evidence
   that directly supports the claim or contradicts its premise. Near-matches and insufficient
   evidence are never positive evidence: omit them or retain them only as an explicitly labeled
   caution. Every note is written by hand and with write authority; add no learning loop.
   `mir memory insert` stores how a fact was reached: give an extracted, inferred or imported one
   `--method` and `--source`. Answers then mark it, and it never replaces what somebody stated.
4. Normalize concepts and aliases against the selected taxonomy before creating a node or page.
5. Link each new item to owners, related concepts, superseded claims, and downstream consumers; mark
   intentional orphans explicitly.
6. Lint for contradictory active claims, expired facts, missing provenance, broken links,
   duplicates, and taxonomy gaps.
7. Write only to the user-authorized destination and report what changed and remains uncertain.

For declared relations of a known anchor, or for writing explicit typed relations into a Mir memory, use
`mir-core:selective-relations`.

Inspired by xiaowu0162/LongMemEval-V2 at 2cc8c54. Ideas only; wording is original.
