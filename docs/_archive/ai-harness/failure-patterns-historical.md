# Failure patterns

Recurring AI mistakes the harness was built to prevent. Add new entries when the same shape of error fires twice in this repo.

## Confident output without evidence
**Shape**: agent produces a plausible-looking summary that conflicts with the actual code or test result.
**Trigger**: question whose answer requires reading >3 files, agent skips the read.
**Mitigation**: gate "what is the current state" answers behind an actual `Read` / `Bash` call. The harness's session-start hook supplies only repository context; plan, lessons and everything else, the agent must fetch.

## Cascading "fix" beyond scope
**Shape**: bug fix turns into a refactor that touches twelve files.
**Trigger**: agent notices unrelated issues while working in a file.
**Mitigation**: surgical-change rule + ledger `targets` list. If a file is not in `targets`, it is not in scope. New issues become new ledger entries.

## Silent error swallow
**Shape**: `try/except: pass` or empty catch block.
**Trigger**: agent wants the test to pass quickly.
**Mitigation**: `development-ai-rules.md`, "Do not silently swallow errors"; no hook checks it.

## TDD-after-the-fact
**Shape**: agent writes the implementation, then writes tests that pass against it without reading the spec.
**Trigger**: agent skipped the planning step.
**Mitigation**: a composite TDD ledger, where the repository uses one, is written before the code. No hook blocks the edit, and the quality of the entry is on the planner.

## Hook bypass
**Shape**: `git commit --no-verify`, or rewriting the hook to no-op.
**Trigger**: hook block is treated as a hassle, not a signal.
**Mitigation**: deny-list pattern blocks `--no-verify`. Hook script reviews are part of code review.

## Unrecorded override
**Shape**: agent flips Claude/Codex roles without writing the override into `tasks/plan.md`.
**Trigger**: one CLI is unavailable, agent silently switches.
**Mitigation**: `override_requires_record` in `.mir/repo-profile.toml` asks for a recorded override. Reviewers must look for the line.

## Invalidated session resume
**Shape**: new session starts work on a stale plan because the snapshot was never updated.
**Trigger**: agent ended the previous session without running the closeout.
**Mitigation**: SessionEnd hook drops a stub snapshot. The closeout discipline is on the human.

## Format mismatch in ledger
**Shape**: ledger entry has 5 of the 12 categories, missing 7 silently.
**Trigger**: agent copies an existing entry and edits the parts it cares about.
**Mitigation**: name the categories that apply; schema in `.ai-harness/tdd-matrix.md`.

## Renderer overwrites manual fix
**Shape**: agent edits a generated file (`.codex/hooks.json`, `.claude/settings.json`) directly. Next compile run wipes it.
**Trigger**: the renderer is hidden behind a tool; agent does not realize the file is generated.
**Mitigation**: GENERATED notice at the top of every renderer-emitted file + entry in `.ai-harness/failure-patterns.md`.

## Transport progress is not artifact progress
Measure progress by the requested artifact (file, hash, ref), not by transport activity.

## Shell-text guards stay narrow
Shell-text guards block only explicit direct forms; unknown syntax passes.
