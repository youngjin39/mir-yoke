# Contributing to Mir Yoke

Mir Yoke is the public supply of Mir Central: `mir-init`, account plugins, the `mir` console and
`mir-mcp`. A change here reaches a project only through a release that the owner of a computer
installs. Mir Harness manages the repository and its releases
([ADR-86](docs/decisions/adr-86-mir-harness-managed-repository-maintenance.md)).

## Useful contributions

- **A repository that `mir-init` handles wrongly.** Add the smallest fixture that shows it, and the
  test that fails without the change.
- **A skill.** Author it in `plugins/<plugin>/skills/<name>/SKILL.md`. It must load from its own
  package and must not need the console or a file of this repository.
- **A repository kind.** A kind is one data file in `config/repo-kinds/`.
- **A narrow safety rule.** Name the exact destructive or credential-bearing form that it stops, and
  add a synthetic test that asserts the reason of the refusal.
- **A platform finding.** State the system, the version and what you observed.

## Out of scope

- Search for repositories, automatic writes into one, rollout or drift enforcement.
- Product code or templates for one stack.
- Secrets, private paths, private project names and identifiers of chat messages. The repository is
  public, and its archive is, too.
- A claim about a running system without its evidence.
- A check that passes because a tool is missing or a command was skipped.

## Workflow

1. Branch from `main`.
2. Change the canonical source, then regenerate what is derived from it: `AGENTS.md` and `.codex/`
   with `bash scripts/generate_codex_derivatives.sh`, the file inventory with
   `uv run python -m tools.template_assets --write-adopter-payload`.
3. Write new programs in Rust. A Python file outside `tests/` needs an entry in
   `config/python-allowlist.json`.
4. Run the smallest test that can fail for your change, then `uv run ruff check` and `uv run pytest`.
5. Open a pull request that names the failure it prevents and the remaining risk.

## Releases

A release is either published or delivered locally. A published release has a tag; the workflow
validates the repository and publishes a GitHub release. A computer that holds this repository can
also install from its local commit
([ADR-80](docs/decisions/adr-80-release-runtime-isolation-and-adopter-ownership.md)). Both name an
exact commit and pin each binary by size and SHA-256. The steps are in the
[migration guide](MIGRATION.md#release-procedure). A version stands for one commit: the workflow leaves
an existing GitHub release as it is, and a further change gets a new version.

The repository follows Semantic Versioning. A change that breaks a plugin, a command, a file form or
a generated file needs a decision and a note in the migration guide.

Contributions are licensed under the MIT License.
