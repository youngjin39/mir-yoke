---
title: Portable Bootstrap, Capability Sources, and Required Memory
status: accepted
date: 2026-08-06
updated: 2026-12-25
amended_by: [adr-79, adr-83, adr-84, adr-88, adr-89, adr-92]
---

# ADR-74 — Portable Bootstrap, Capability Sources, and Required Memory

[ADR-92](adr-92-central-platform-account-delivery.md) decides how a project gets the shared
capabilities. This record holds four rules beneath it: where a capability comes from, what memory a
project keeps, what `mir bootstrap` has to prove, and how a host uses an external volume.

## Decision

### 1. One provider for each capability

Common skills come from namespaced plugins of this repository
([ADR-90](adr-90-role-plugins-and-common-hooks.md)). Claude Code and Codex load the same files. A
repository keeps no copy of a common skill in `.claude/skills` or `.agents/skills`, and its own skills
have names of their own.

A manifest or a marketplace entry is no evidence of an installation. Each CLI proves discovery and
activation for itself.

### 2. Provenance

- `config/capability-sources.json` names the trusted source, the branch for updates and the packages and
  commands that may come from it. `.mir/capability-lock.json` holds the exact commit and the digests.
- One version of a plugin is active for an account.
- `mir capability status` and `check` change nothing. `sync --apply` installs the locked commit.
  `update` shows a candidate, and only `update --apply` accepts it.
- Git runs without a shell. URLs with credentials, absolute paths, traversal, links, submodules and
  content outside the declared list are refused.
- [ADR-88](adr-88-active-plugin-component-admission.md) decides which packages may bring code that runs.

### 3. Memory

A project that is built with the Project Agent Kit or with `mir bootstrap` has working memory: a SQLite
database with FTS5 in its own `.mir/`. It works without a model, a vector extension or a network. The
central declaration and the Starter do not require it.

- **Source of truth.** Tracked Markdown is the durable memory. The database is a local index that a new
  computer builds again. A shared database on a network is not part of this.
- **Readiness.** Memory is ready when the integrity check, the schema, FTS5 and a query for a known
  passage pass. An empty archive is no evidence.
- **Borders.** A database path outside the repository and an archive link that leaves its root are refused
  before a read or a write.
- **Vectors.** `vector_mode` is `off` by default. With `optional` a vector failure is reported and text
  search answers. With `required` it stops the command.

### 4. `mir bootstrap`

`mir bootstrap` turns a copy of this repository into a project, through `setup.sh` on macOS, Linux or
WSL. It is an older way that acts only when somebody calls it. [BOOTSTRAP](../../BOOTSTRAP.md) says what
to use instead.

- The first phase asks for a profile, a purpose and a stack. It installs or checks the pinned provider
  and ends with `restart_required`. It removes no file.
- The second phase runs in a new session. It writes the ready receipt last, after it has proved memory,
  plugins, project files, hooks, policy, provenance and a specification without open gaps.
- Until that receipt is ready, the gate refuses ordinary changes in the repository. It lets the setup, the
  memory checks and the work on the specification pass.
- Unchanged provider files move into a recovery folder that Git ignores, under a journal. Changed files
  are never overwritten, and a failure puts every moved file back. After an interruption the next run
  first completes or undoes the interrupted one.
- An existing repository never runs this step ([ADR-77](adr-77-existing-repository-bootstrap-adoption.md)).

### 5. External storage

An external volume is a choice of the host, never a path in a tracked file. The repository and its
`.venv` stay on that volume, and one storage root on the same file system holds the uv cache, the Python
installations, the tool environments and the capability home. `setup.sh` refuses a storage root inside
the project and a path with `..` before it creates a folder. Bootstrap refuses two different file
systems. Credentials and login state stay in the user home. No tracked file and no shared plugin depends
on a link.

## Rejected alternatives

- Links in a home folder as delivery: they can point to the wrong checkout.
- Copies of common skills in each repository: they drift.
- Activation of the newest commit without review.
- Memory with vectors only: it needs models that are not available everywhere.

Earlier wording: [the text before 2026-12-25](../_archive/decisions/adr-74-portable-bootstrap-capability-sources-and-memory-2026-12-25-historical.md).
