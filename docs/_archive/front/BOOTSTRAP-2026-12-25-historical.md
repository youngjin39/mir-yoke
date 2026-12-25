# Bootstrap and Adoption Layers

Mir Yoke provides three separate entrypoints. None grants standing provider authority, and the
minimum compatibility path does not require a specification tree merely to begin.

Before forming a project, run the [new-machine global setup check](docs/operations/new-machine-setup.md).
Propose missing global setup and obtain confirmation before user-home writes; keep
optional host adoption separate from the chosen layer below.

## Inspect or apply account delivery

Since 0.15.0 the `mir-lifecycle-hooks` plugin ships `mir-init` as the release binary
`bin/mir-init`; a source build gives the same command. It has converted real repositories on
macOS. On Windows only the hosted test lane has run it.
`mir-init plan <target>` reports `empty`, `existing`, `adopted` or `blocked` and lists operations
or refusals without writing files. At a Git root, `mir-init apply <target>` opts an empty or existing
repository into account delivery or converts an adopted stock Project Agent Kit project to the
central form. See the [`mir-init` guide](docs/operations/mir-init.md) for write scope, refusals and retry.

## Existing repository: Minimal Starter

Use `starter/` as reference material. The active agent first records the target root, Git status,
existing instructions, purpose, stack, generated and protected paths, external boundaries, and real
verification commands. Preserve repository-owned files and merge only missing rules.

The Starter adoption is complete when the local contract describes the actual project, no
placeholder remains, every named path and command is real or explicitly absent, the selected check
passes, and the final diff contains only the accepted harness changes.

## Empty repository: Standard Project Agent Kit

For one explicit empty directory, use the short prompt in the root README. The active agent reads
[`recipes/project-agent-kit/`](recipes/project-agent-kit/) and creates a purpose-specific agent
foundation. The supported outcome includes:

- preserved project intent and a local harness contract;
- a bounded project-owned common harness and required SQLite+FTS5 memory baseline;
- Claude and Codex entrypoints;
- a repository-unique code-review skill and read-only reviewer;
- generated Claude-to-Codex parity;
- real lint, build, and test commands behind a tracked Git pre-commit hook; and
- one verified local initial commit with no remote or push.

The generated repository owns its durable memory sources and rebuildable local database. The agent
must not copy `src/mir/`, the installed `mir` package, or provider Git history into the target. It
does create the project-owned thin `scripts/mir.sh` wrapper that executes the exact observed
provider revision with runtime state confined below ignored `.mir/`. A host-global CLI installation
is not required to complete the standard Kit.

The agent stops at `READY_FOR_DEVELOPMENT_PLANNING`. The recipe does not authorize a development
plan, product feature, API, UI, deployment, remote, push, or release.

## Explicit automation: Optional installed CLI

Owners who need the retained v0.8 automation may install the v0.9 release as a copied `uv tool` and
invoke `mir` for one named local target. This is a separate opt-in path, not a Project Agent Kit
implementation detail. Installation alone authorizes nothing; state-changing commands require the
current user's explicit target and operation, and Git, credential, external-write, or protected
scope remains separately controlled.

The installed CLI exposes no active `yoke` composer. Superseded composition sources under
`reference-templates/advanced-composition/` are read-only design references and cannot be treated
as commands, payloads, or readiness requirements.

If an existing-repository adoption receipt becomes invalid, the active agent owns recovery. The
gate permits only a deterministic detached worktree for the manifest-pinned commit from the exact
official Mir Yoke `origin`, placed under the owner temporary directory with a commit-derived name.
Checkout hooks, fsmonitor, and global attributes are disabled for that operation, while effective
filter drivers, external attributes, replacement refs, lazy object fetching, force flags, alternate
targets, dirty adoption sources, and shell composition fail closed. The agent then runs
`bootstrap-adoption` from the clean checkout; the operator is not asked to prepare it manually.

## Optional native adoption evaluator

A passing `mir bootstrap-adoption --apply` may also install the verified host
`bootstrap-gate` artifact into `.mir/bin/bootstrap-gate`, atomically with mode 0755.
The local receipt's optional `native_evaluator` object records that relative `path`
and its `sha256`. The helper verifies that hash, which also fixes the version, before
using its adoption-ready verdict; a missing or invalid pin falls back to shell.
`MIR_NATIVE_HOOKS=0` forces shell evaluation. Greenfield and enforcement remain
shell operations. Unavailable artifacts and native Windows produce no pin and do
not prevent adoption. This adds no consumer authority to the provider.

Maintainer/test builds require the explicit
`mir bootstrap-adoption --apply --native-evaluator /path/to/bootstrap-gate` option.
The receipt hashes those local bytes; it does not claim they were published.
See [native delivery details](native/handoff-packet/README.md#delivery-and-release).

## Unsupported target state

Do not run the Project Agent Kit flow when the target contains files, is inside another Git
worktree, lacks required Git identity or toolchain, or contains a consequential unresolved product
decision. Use Starter comparison for an existing repository or return the exact blocker before
mutation.

Do not silently switch between these layers. Existing repositories use Starter comparison unless
the owner explicitly asks for a bounded CLI operation; empty repositories use the standard Project
Agent Kit unless the owner explicitly selects installed-CLI automation. Missing prerequisites are
reported before mutation.
