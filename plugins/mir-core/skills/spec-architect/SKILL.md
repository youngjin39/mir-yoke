---
name: spec-architect
description: "Build or audit spec/ YAML from requirements or code. Use design for unsettled intent."
---

# spec-architect

Turn stated requirements, or existing code, into an implementation blueprint that is complete and unambiguous. The
`spec/` YAML tree is the single source of truth and is written for agents; Markdown is derived only on request.
Completeness is shown by the counts of a four-layer lattice (00). A claim without counts is not permitted.

It writes no code, invents no requirement and does not guess the intent of a stakeholder. An unsettled direction
goes to the `design` skill first.

## Reference routing

Read only what is needed. Do not preload everything.

| Situation | File |
|---|---|
| Running the omission checks (L1 and L4 lattices, coverage report) | [`references/00-completeness.md`](references/00-completeness.md) |
| Requirement classification, refinement, modelling rules | [`references/01-methodology.md`](references/01-methodology.md) |
| Judging a requirement's implementability | [`references/02-ai-ready-gate.md`](references/02-ai-ready-gate.md) |
| MODE-R / MODE-S reverse recovery and comparison | [`references/03-reverse-recovery.md`](references/03-reverse-recovery.md) |
| Output tree, schemas, anchors, token budgets | [`references/04-artifacts.md`](references/04-artifacts.md) |
| Architecture views (runtime, data, crosscutting, ADR) and domain differences | [`references/05-views.md`](references/05-views.md) |
| A single sentence check was requested | 01 §5.2 only |

## A0 INTAKE — mode

State the mode and its basis in one line in the first response.

| Condition | Mode | Meaning |
|---|---|---|
| Only a query, an overview, or an impact question | MODE-Q (Query) | Read-only. See §Session entry and exit |
| Requirements only, no code | MODE-F (Forward) | Requirements to spec |
| Code only, no requirements document | MODE-R (Reverse) | Code to recovered spec |
| Both present | MODE-S (Sync) | Comparison and drift analysis |
| An existing spec plus new requirements | MODE-D (Delta) | Increment plus impact analysis |

**If a `spec/` tree already exists, do not regenerate it with MODE-F.** Handle it as an increment
under MODE-D or MODE-S and keep the existing ids. Renumbering makes code anchors point silently at
something else.

## Triage

| Size | Application |
|---|---|
| Tiny | Skip L1. Check only the axes the change touches, and report coverage for those axes |
| Normal | Full L1–L4, gates, graph update |
| Heavy | Normal plus reverse-recovery evidence binding, and independent review when the impact warrants it |

## A0 INTAKE — domain

`EMBEDDED`, `SERVICE`, `APP`, `DATA/ML`, `AI_SYSTEM`, `HYBRID` (two or more that matter) or `GENERIC`. State the basis from
the requirements or the code. When it cannot be determined, use `GENERIC` and apply no domain rules. What each domain
adds is in 05 §Domain differences.

## Pipeline

When identity, relation or status meaning affects the task, apply `mir-core:ontology` using the project-owned mapping.

Order matters where a step consumes an earlier output (L2 needs the use cases from F5; C4 binds the
modules from C2); otherwise run the steps the request needs. If only one step is
requested, run that step but reconstruct the prior output from the input first and then apply that
step's gate.

```
A0 INTAKE   Collect input; determine mode, domain, size; state the system boundary in one sentence
F0 INTENT   If intent is unsettled, settle it with the clarify-intent skill.
            If the input is settled (an approved design document, an existing spec, an explicit
            instruction), skip it and record that it was skipped.

MODE-F                          MODE-R
F1 Atomise                      R1 Static survey
F2 Classify                     R2 Boundary recovery
F3 Refine for clarity           R3 Function recovery
F4 Elicit omissions  <- L1+L3   R4 Quality and constraint recovery
F5 Model                        R5 Model reconstruction
F6 Scenario completeness <- L2  R6 Evidence binding

Convergence
C1 GATE      Judge the eight ARR items per requirement
C2 Views     module / runtime / deployment / data / concepts            (05)
C3 Design completeness <- L4                                            (00)
C4 Binding   requirement <-> UC <-> interface <-> module <-> acceptance <-> code and test anchors
C5 Output    spec/ tree plus index.yaml                                 (04)
C6 Tasks     tasks.yaml — units of implementation                       (04)
C7 Verify    Gates plus the four-layer coverage report; shortfalls to gaps.yaml   (00)
```

| Step | Rule |
|---|---|
| F1 | Split sentences carrying several meanings. Conjunctions and multiple verbs are the signal. An atom is one verifiable statement. Preserve the original; keep the refined form in a separate field |
| F2 / F3 | 01 §5.1 / §5.2 |
| F4 | 00 §L1 (missing functionality itself) plus 01 §6.1 (the nine quality characteristics) |
| F5 | 01 §5.3, §5.4, §5.6, §5.7 |
| F6 | 00 §L2 then 01 §5.5 (seven axes) plus 01 §6.2–6.3 (QA scenarios, constraints) |
| R1–R6 | 03 in full |
| MODE-S | 03 §MODE-S in detail (comparison) plus `@spec` anchor drift |
| MODE-D | 04 §Impact analysis (reverse graph traversal) |

## Lattice and readiness

Each layer catches a different kind of omission: L1 missing features, L2 missing paths of a use case (seven axes,
01 §5.5), L3 quality (ISO/IEC 25010:2023, 01 §6.1), L4 holes in the blueprint. The rules are in
[00](references/00-completeness.md).

The lattice produces **questions, not requirements**. Derive an answer from existing requirements, code or concepts
before you ask. Every cell closes as `filled`, `derived` with its basis, `na` with a reason, or `tbd` with a question.

A requirement is `status: ready` only when all eight items of [02](references/02-ai-ready-gate.md) hold; otherwise
`incomplete` or `blocked`. Report both results as counts, for example "ready 23 / incomplete 5 / blocked 2".

## Output rules (summary; full text in 04)

- The default output is a `spec/` tree. **All relations live in `spec/graph.yaml`; node files carry
  attributes only.** Never write the same relation in two places.
- Fixed anchor ids: `FEAT-` `FR-` `QR-` `IR-` `CR-` `UC-` `IF-` `IT-` `MOD-` `RC-` `DS-` `ADR-`
  `CN-` `SR-` `TASK-` `CHK-` `GAP-` `CONFLICT-`, zero-padded to three digits. **Never reuse or
  reassign an id.**
- The relation vocabulary is fixed (04 §Graph). No ad-hoc additions; extend it through an ADR.
- Leave `@spec <id>` comments in code and tests so the graph reaches the code. Injecting anchors
  modifies code, so do it only after the user approves.
- Tell the user in one line where the output was placed.

## Session entry and exit

A new session reads `spec/STATE.md`, then `spec/index.yaml` and `spec/views/features.md`, then the shards and graph
edges of its target feature; the order and what to do when the budget runs out are in 04 §Session lifecycle. A
session that changed features, requirements or code updates `graph.yaml`, the affected projections and `STATE.md`,
in that order. One that changed nothing writes nothing. MODE-Q queries are answered by graph traversal (04 §Impact analysis).

## Verification gates

Apply the gates of the steps that this run performed. Record every shortfall in `gaps.yaml` as `GAP-nn` and tell the user.
Readiness and completeness judgments are advisory to Main and the owner.
Only deterministic required checks and explicit owner decisions block implementation.
After three consecutive failures, stop the spec-repair loop and return the additional information needed.
This stop does not veto implementation the owner has already authorized.

| ID | Judgement |
|---|---|
| G-1 | Every requirement is classified into one of the four types. Zero unclassified |
| G-2 | Zero forbidden words in **output fields** such as refined statements and acceptance criteria. The preserved original (`origin`) is out of scope |
| G-3 | External entity set = actor set minus {Timer, Gateway}. Gateway and Timer are out-of-scope actors |
| G-4 | Every input and output item in a flow of events exists in the external interface items. An unused item is not a violation; record an `n/a` reason |
| G-5 | Every use case has exactly one basic scenario |
| G-6 | Every use case shows all seven axes applied (including `n/a` plus a reason) |
| G-7 | Every scenario records preconditions, postconditions, and the behaviour when they do not hold |
| G-8 | All nine ISO 25010:2023 characteristics judged (required, or `n/a` plus a reason) |
| G-9 | Every quality requirement's response measure is quantified and carries a unit |
| G-10 | Every use case is allocated to at least one module |
| G-11 | No cycle in the module dependency graph (MODE-R may record one as `ISSUE`) |
| G-12 | Every requirement belongs to at least one feature (`has_req`). Zero orphaned requirements |
| G-13 | The AI-Ready gate result is reported with summary counts |
| G-14 | In MODE-R, every recovered item carries `evidence` and `confidence` |
| G-15 | `index.yaml` matches the actual shard list and counts |
| G-16 | Every structural constraint has a `checks.yaml` entry whose `command` is not `[TBD]`. If it is, record it in `gaps.yaml` |
| G-17 | Where an allocated module has code (MODE-R/S/D), assess `@spec` bindings; report missing bindings without changing implementability readiness. Injection needs separate user approval |
| G-18 | Four-layer coverage is reported as counts, and every `tbd` cell is recorded in `gaps.yaml` |
| G-19 | Requirement conflicts are resolved by authority level or exposed as a `CONFLICT-` node |
| G-20 | Graph integrity: zero undefined references, zero orphaned **body** nodes, zero missing mandatory edges (04 §Body and attachment) |
| G-21 | `STATE.md` and `views/features.md` match a fresh projection of the graph |
| G-22 | No relation fields in node files. Relations exist only in `graph.yaml` |

## Failure handling

| Situation | Action |
|---|---|
| Read failure | Report the failing path verbatim and separate that area as `unrecovered`. Do not fill it by guessing |
| Insufficient information | `[TBD: needs confirmation - <what>]` plus `status: incomplete`. Record the id in `gaps.yaml` |
| Conflict | Do not settle either side. Mark it `DRIFT` and ask |
| Gate failure | Expose every `GAP-nn` |
| Mode undeterminable | Ask once what kind of input this is. In a remote channel, ask with a numbered list |
| Output tree bloating | When a 04 §Token budget limit is exceeded, split the shard. Do not grow the file |

## Guardrails

- X-1 Never invent a requirement, figure, stakeholder, or interface name. Leave what is unsettled as
  `[TBD: needs confirmation - <what>]` and expose it in the output.
- X-2 In MODE-R, never create a requirement that the code does not confirm.
- X-3 During the requirements stage, do not state design decisions such as modules, components,
  classes, or database schemas.
- X-4 Preserve the user's original text and put the refined form in a separate field.
- X-5 Never report a gate failure as PASS, or completion before the files were created.
- X-6 A context model shows no internal components, no bidirectional arrows and no undirected associations. A use
  case is a unit of the user, not of the developer.
- X-12 Keep agent-host paths, session details and tool- or platform-specific syntax out of the output, except evidence
  paths relative to the target repository (MODE-R `file:line`) and verification commands in their fields.
- X-13 Never copy the same fact into two files. Reference by id. Relations go only in `graph.yaml`.
- X-15 Never reuse or renumber an id that has already been assigned.
- X-16 Never edit a projection directly (`STATE.md`, `views/*`, derived Markdown); fix the graph and regenerate.
- X-17 The `clarify-intent` skill owns the questions to the owner, the `design` skill the state of each decision.
- Send no output to another repository, a remote channel or a service without approval. Code changes only by a
  separate, user-approved request for `@spec` anchors.

For approved specifications, use the [advisory issue-drafting recipe](references/approved-spec-to-issues.md).
