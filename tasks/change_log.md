# Change log

One entry for each finished task: what changed, and the evidence. Newest first. Entries up to 2026-12-17
are in [the archived log](../docs/_archive/tasks/change-log-2026-12-25-historical.md). What users notice
stands in [CHANGELOG.md](../CHANGELOG.md).

## 2026-12-25 - Only documents in force stand outside the archive

- The specification of August 2026, the six old rule texts of `.ai-harness/` and
  `template_protected_paths.yaml` are in `docs/_archive/`. Rules that only they stated are in ADR-74,
  `ARCHITECTURE.md`, `CONTRIBUTING.md` ("Rules for a change", "Releases"), `CLAUDE.md`, `tasks/plan.md` and
  `.mir/boundary.md`.
- 119 files are deleted by a list that the owner approved: 108 pointers and 11 empty or leftover files. The
  ledger of the archive names them.
- Neutral words stand in the archive in place of message numbers and of the names of private projects.
- Evidence: the message of each commit names its checks.

## 2026-12-25 - The texts that sessions receive

- Skills, hook texts, `mir-mcp` descriptions, drafts for new projects and the instruction files of this
  repository say what the programs do and leave the choice of method to the model.
- A warning of the write guard and a finding of the check after an edit reach the model as context. No
  pattern, denial or approval rule changed.
- `CONTRIBUTING.md` holds one rule for each of two incidents of 2026-07-13: progress is the requested
  artifact, and a guard on shell text stays narrow. Their records follow, word for word.
- Evidence: the message of each commit names its checks.

### 2026-07-13 - Transport progress is not artifact progress; preservation must be deterministic

#### Failure
Two backup dispatch waves emitted transport activity but produced no usable backup artifact. States such as `created` and `codex_completed` described delivery or model lifecycle, not a verified file, ref, index/worktree snapshot, or evidence package. Retrying the same model lane consumed time without improving recoverability.

#### Why It Happened
The progress signal measured the transport and model process instead of the requested artifact. Preservation was also assigned to a generative lane even though its acceptance criteria were deterministic: exact Git objects, binary diffs, file metadata, hashes, and a replayed restore.

#### Rule
Measure progress only through artifact fingerprints: expected file existence and hash, safety ref or bundle identity, index/worktree status, manifest counts and hashes, and completed verification evidence. A live transport with no changed artifact fingerprint is `STALL`; a completed transport without the required artifact is `EVIDENCE_MISSING`. Stop same-shape model retries. Route preservation to deterministic machinery that creates a Git bundle, staged and unstaged `--binary --full-index` patches, an untracked-file manifest/archive containing path, type, mode, size, and SHA-256, and disposable restore proof. `REDISPATCH` only after decomposing the failed task into a materially smaller or different lane. Use `ESCALATE_HUMAN` when no deterministic lane is available.

#### Scope
Backup and restore gates, dirty-worktree reconciliation, delegated dispatch monitoring, artifact-producing automation, and session closeout.

#### Failure Class
EVIDENCE_MISSING

#### Recommended Action
REDISPATCH

### 2026-07-13 - Shell-text guards must stay narrow and non-authoritative

#### Failure
A scanner expansion blocked harmless shell text while trying to classify every possible invocation form.

#### Why It Happened
Shell text alone is not a reliable process-spawn model.

#### Rule
Shell-text guards must remain narrow and non-authoritative. Block only the explicit,
direct command forms they are intended to catch; unknown syntax is allowed rather than
blocked solely because it cannot be classified. MCP/native routing policy, not a shell
text scanner, is the authoritative boundary.

#### Scope
Shell-command policy hooks and other guards that distinguish executable argv from comments or data.

## 2026-12-25 - Mir Yoke reads as the supply of Mir Central

- Front documents, guides and decisions describe account delivery, `mir-init` and the declaration as the
  ordinary way. The Starter is the way without an install, and the Project Agent Kit the way to a full
  foundation.
- `docs/decisions/INDEX.md` names the records in force first. Records that hold the same rule are merged,
  and long ones are shortened.
- Finished work, replaced decisions and unused programs are in `docs/_archive/`, with one row each in
  `docs/_archive/INDEX.md`.
- No byte changed that a delivery installs.
- Evidence: the message of each commit names its checks.
