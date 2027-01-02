# Project Agent Kit Recipe

This is a supported agent-guided recipe, not a consumer payload or executable installer. It turns
one project-purpose prompt into a repository-owned Claude and Codex working contract that is ready
for later development planning. Mir Yoke is read-only reference material throughout the flow.

## What it adds to `mir-init`

`mir-init apply` is the ordinary way into Mir Central. In an empty Git root it writes the
declaration `harness/project-hooks.json` and an ignore file, and nothing else. This recipe is for an
agent that should also write what only an agent can: the project's brief, one contract for both CLIs,
a reviewer, memory, real checks and a verified first commit. `mir-init` reads the record
`harness/project-agent-kit.json` that the recipe leaves.

Use this recipe only for one explicit empty target directory. For a repository with content, use
`mir-init apply`, or without an install the preservation-first [`starter/`](../../starter/). The recipe
does not copy Mir Yoke's Git history, mutate Mir Yoke, or discover other repositories.

The record has these forms:

| Form | Use |
|---|---|
| 5 | Written by `mir-init apply` for a converted project. The console comes from the account, and the record names no revision. A project that keeps its compact scripts also has the renderer commands for `harness/local-hooks.json` in it, and with a `scripts/mir.sh` of its own the delivery `project` and the revision. |
| 4 | [Central delivery](#central-delivery-second-form): the project writes the declaration, and the account plugin runs the hook jobs. Use this one on a computer with the account install. |
| 3 | The project holds its own compaction scripts, renderer and generated hook files. Use it only without the account install; `mir-init apply` converts it later. |

Below, "the first form" is form 3 and "the central form" is form 4.

Before forming the project, run the [setup check](../../docs/operations/new-machine-setup.md) of the
computer. Propose a missing account layer with backups and a merged plan, and get separate agreement
before a home folder is written. Those writes are outside this recipe's target-only authority, and
the recipe does not depend on them.

## Required input

Open the empty directory with Claude Code or Codex and send [the prompt](prompt.txt). Replace the
bracketed first line with concrete project purpose and goals, or include that material elsewhere in
the same request; the bracketed placeholder in `prompt.txt` cannot remain. If that material is absent from both the request and target, stop before
writing and ask for it. Derive observable success conditions, users, non-goals, and constraints from
that material. If the product stack is absent, select the smallest conventional stack that can
satisfy the stated purpose and record the choice as an assumption. Stop before mutation when a
consequential product decision cannot be derived or the required toolchain is unavailable.

Record the exact Mir Yoke URL and observed release tag or commit in
`docs/harness-bootstrap.md`. This is provenance only; the target does not track template drift.

## Central delivery (second form)

Copy the [plugin declaration](central/harness/project-hooks.json) to `harness/project-hooks.json`
and use `schema_version` 4 in `harness/project-agent-kit.json`. Retain `scripts/mir.sh` and its
exact pinned revision, `harness_a.toml`, `scripts/memory-sync.sh`, the ignored local
`.mir/memory.db`, `.githooks/pre-commit`, and the canonical handoff. Before the first commit,
run the record's `memory_init`, `memory_sync`, `memory_doctor`, then `context_pull`.

Omit the three compact scripts (`pre-compact.sh`, `post-compact.sh`, and `compact-resume.sh`),
the two helpers (`invocation_log.sh` and `run-python.sh`), the renderer
(`scripts/render-hook-configs.py`), and both generated hook files
(`.claude/settings.json` and `.codex/hooks.json`).

The account plugin `mir-lifecycle-hooks` registers the project jobs, among them the three
compaction jobs, the write guard, the session start, the pre-merge gate and the closing check.
The plugin serves each job only if a valid plugin-form declaration in
`harness/project-hooks.json` enables it and the host's `project-hooks capabilities` output
contains `mir-project-hooks-plugin-v2`.
`mir-init apply` converts a stock project. See the [init guide](../../docs/operations/mir-init.md#applying-the-conversion).
The release observer and verifier accept a target created in this form. They do not observe a
converted target (a second commit after `mir-init apply`) or the delivery of the compact events
to the plugin by a CLI.

## Phase 1 — Preflight

Before writing:

1. resolve and report the absolute target root;
2. prove that the target is empty and is not inside an existing Git worktree;
3. inspect the selected runtime, package manager, linter, builder, and test runner;
4. run `git config --get user.name` and `git config --get user.email` and stop if either is empty;
5. inspect protected paths, credential boundaries, and external systems named by the project; and
6. snapshot the read-only Mir Yoke revision and the target's empty state.

Never invent a Git identity, change global Git configuration, read credentials, configure a remote,
or push. Do not install a global dependency or allow a package manager, compiler, linter, builder,
or test runner to write a cache or home outside the target. Use a preinstalled dependency-free
foundation or redirect every such path to a target-local ignored directory; stop if neither is
possible.

## Phase 2 — Project-owned foundation

Create only the foundation needed to make the future planning session reliable:

- `PROJECT.md` — purpose, goals, users, success conditions, non-goals, selected stack, assumptions,
  and open product decisions;
- `HARNESS.md` — repository outcome, authority, protected and generated paths, work style, and the
  real verification entrypoint;
- `CLAUDE.md` and `AGENTS.md` — thin runtime entrypoints to the same `HARNESS.md` contract;
- a project-specific `README.md`, not the Mir Yoke adoption guide;
- a minimal `.gitignore` for the selected target-local cache and build outputs;
- `docs/harness-bootstrap.md` — source provenance, generated surfaces, selected checks, and
  unresolved assumptions;
- `harness/project-agent-kit.json` — an instance of
  [`project-agent-kit.schema.json`](project-agent-kit.schema.json) recording the exact purpose and
  rendered-prompt hashes, observed provider revision, project slug, toolchain manifest, lockfile,
  domain-neutral compile probe, smoke test, a unique `context_probe` token taken from the purpose,
  canonical/generated reviewer paths, common harness
  paths and commands, and verification argv used by the observer;
- the bounded common harness adapted from `templates/common-harness/`: `harness_a.toml`, the
  canonical handoff, a project-owned thin memory-sync wrapper, and `scripts/mir.sh` rendered with
  the exact observed Mir Yoke revision. In the first form, also copy the canonical
  `harness/project-hooks.json`, its portable renderer and Python launcher, and the project-owned
  PreCompact, PostCompact, and SessionStart(source=compact) scripts; and
- the smallest toolchain manifest, lockfile, domain-neutral compile target, and smoke test needed
  for real lint, build, and test commands.

Generated `HARNESS.md` must name
`scripts/mir.sh context pull "<task query>" --db .mir/memory.db --project-root .` for tasks where a
past decision or memory could change the answer. The query must describe the actual task and must not
reuse `intent.context_probe`, which exists only to prove bootstrap retrieval. It must also state in
one line where models and efforts come from: the project's own `routes` in a deployed
`config/model-routing.lock.json`, which the project must never edit, then the account file
([Global settings](../../docs/operations/mir-init.md#global-settings)), and without it the copy in that
lock. `scripts/mir.sh policy resolve` reads them in this order.

The target must never copy `src/mir/`, `tools/`, or `plugins/`. `scripts/mir.sh` invokes the exact
external provider revision and confines its home, caches, tools, Python installs, and temporary
files below ignored `.mir/runtime/`. Add `.mir/` to `.gitignore`; `.mir/memory.db` is a local index,
never a tracked source of truth.

Before the first commit in the first form, run the exact `common_harness.commands` in manifest order:
`hook_render`, `hook_parity`, `memory_init`, `memory_sync`, `memory_doctor`, then `context_pull`.
In the first form, the hook renderer must produce both `.claude/settings.json` and
`.codex/hooks.json` from the one canonical definition. Rendered commands must resolve the project
root, including when the runtime starts a hook from a nested working directory or a
path containing spaces.
In both forms, Doctor must report ready and the pull must use `intent.context_probe` to recover
the full project purpose from the indexed `PROJECT.md`, `HARNESS.md`, `docs/`, and `tasks/`
archive. Delete the database once, rerun the same commands, and prove the same ready state so the
ignored database is rehydratable from tracked sources.

Do not create a development plan, API, UI, domain model, product feature, credential, deployment,
remote, or release configuration. Every placeholder must be resolved before verification.

## Phase 3 — Project-specific reviewer

Follow [`reviewer.md`](reviewer.md). Create one repository-unique code-review skill and one
read-only reviewer agent. Keep Claude sources canonical, generate the Codex surfaces, and provide an
idempotent reviewer parity check. In the first form, hook registrations are a separate dual-runtime
generated surface: edit `harness/project-hooks.json`, run `hook_render`, and prove `hook_parity`;
never hand-edit the generated hook JSON. Common Mir plugin skills remain optional host
capabilities; do not copy or shadow their common slugs.

## Phase 4 — Verification and Git boundary

Follow [`verification.md`](verification.md). Create `scripts/verify.sh` with real, fail-fast
`lint`, `build`, and `test` steps. Create the tracked `.githooks/pre-commit`, set its executable bit,
invoke `scripts/memory-sync.sh` before the project checks, and configure `core.hooksPath=.githooks`
after Git initialization. The hook records a successful
direct run as `direct:0` and the automatic initial commit invocation as `commit:0` in
`.git/project-agent-kit-pre-commit.log`; no other marker is valid.

After the pre-Git `scripts/verify.sh` check passes:

1. run `git init -b main` in the exact target root;
2. configure only the repository-local hook path;
3. run `PROJECT_AGENT_KIT_HOOK_PHASE=direct .githooks/pre-commit`;
4. stage only the Project Agent Kit foundation;
5. inspect the staged diff;
6. commit with `chore(harness): bootstrap project agent kit`; and
7. prove that `main` has exactly one commit, the worktree is clean, and no remote exists.

The commit must invoke the real pre-commit hook. Never bypass signing or hooks. A configured signing
policy or missing author identity that prevents the commit is a visible blocker, not permission to
weaken Git policy.

## Completion

Report the target root, Mir Yoke revision, created surfaces, exact verification and common-harness
commands with exit status, memory rehydration result, initial commit hash, assumptions, and open
product decisions. Finish with
`READY_FOR_DEVELOPMENT_PLANNING` only when every required gate passed. Product planning and
implementation begin in a later user request.
