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
  add a synthetic test that asserts the reason of the refusal. A guard that reads shell text stops the
  direct forms that it names and lets text that it does not know pass.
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
4. Run the smallest test that can fail for your change. Before each commit and after each merge run the
   tests that read the whole repository (about a minute): `uv run pytest @tests/whole-tree.txt`. Before
   a pull request run `uv run ruff check` and `uv run pytest`. pytest does not run the Rust tests: after a
   change below `native/` run `cargo test --offline --locked` in the changed package.
5. Open a pull request that names the failure it prevents and the remaining risk.

## Rules for a change

These rules hold for people and for agents.

**Sources**

- Each fact has one source. What is derived from it is regenerated, and a second authoritative copy is a
  defect.
- When a document and the code disagree, the same change repairs the wrong side: the document, or the code
  where a decision in force states the rule.

**Code**

- Guard clauses and early returns come before nested conditions. Where branches stand for types or
  policies, use a lookup table, a dispatch or a type.
- A value that depends on the environment, a policy or the deployment stands in a named constant, in the
  configuration or in the Profile, never inside the logic.
- A module has one responsibility and a stated boundary. Split it before responsibilities mix.
- A change of state in several steps says where the transaction begins and ends, what is undone, and what
  a partial failure leaves behind.
- An error is handled, reported or passed on. It is never swallowed.
- A compatibility layer needs an actual user, and a new dependency needs a reason. A shared or lasting
  choice needs a decision record.
- What a change makes unused goes with it. Read a file or a branch that you do not know before you change
  or delete it.

**Checks**

- Use an existing check before you write a new one. A one-line or prose change needs no invented test.
- Keep the real exit status, also behind a pipe. A selection that collects no test proves nothing.
- A failed check that the change or the user requires blocks the claim that the work is complete, until it
  is repaired or the user waives it. Never hide it by skipping or emptying a hook.
- After a failure, look for the cause and change the approach before the next attempt. Resolve a real merge
  conflict on purpose; do not abort and repeat.
- Progress is the file, the hash or the ref that was asked for, not the activity of a transport or a model.
- `tasks/tdd.json` is the ledger for work that is broad, high-risk, restartable, delegated in slices or
  bound to a release. An entry names its target before the code changes, and the categories that apply:
  `unit`, `integration`, `e2e`, `browser`, `edge`, `architecture`, `availability`, `load`, `soak`,
  `security`, `compatibility`, `transaction_locking`. `not_applicable` needs a reason. A file that is no
  target is out of scope.

**Reports**

- State what you observed, then what you conclude from it. The length follows the question, but a warning,
  a finding, a decision boundary or a required next step is never cut.
- A fact that the user corrects stays corrected.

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
