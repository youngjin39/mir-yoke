# Plan

## Active task: release v0.14.5 (a committed apply survives a busy previous binary)

Intent authority: the owner's order of 2026-11-30, given through the managing
Mir Harness session (ADR-86).
Scope: release the fix of the capability apply for a previous tree that is in
use (seen on a Windows client at the 0.14.4 update); rebuild and pin the native
artifacts for all five targets for the new version string.

Order: version commit on `release/v0.14.5`; clean-clone readiness; branch push
and validate; native prerelease for five targets from the version commit; bind
commit (artifacts, CLI pin, lock source); readiness with the staged artifacts;
`main` fast-forward to the bind commit; tag after `main` validates; consumer
update and attestation per runtime on the Mac.

Open after this release: the update of a Windows client to 0.14.5 (no native
hook, launcher or install path changed, so it does not block the release),
Linux client attestation, and whether the Windows lane of validate becomes
blocking.

The previous cursor (release v0.14.4) is in `tasks/change_log.md` under
"2026-11-30 - v0.14.5 release: superseded plan cursor (verbatim)".

## Active task: `mir-init` for three cases (branch `feat/init-plan`, not released)

Intent authority: the owner's order of 2026-11-30, given through the managing
Mir Harness session (ADR-86), whose cursor and design record hold the full text.
Scope: one Rust entry point that tells an empty target, a repository with
content and a repository adopted at another revision apart, plans the work for
each, and later applies it. The recorded boundaries that this touches (ADR-78,
ADR-79, ADR-81, ADR-84) wait for the owner's answer; until then the command only
reads, and only a target that the caller names.

Order: S1 classification library (`native/handoff-packet/src/init_plan.rs`,
done on this branch); S2 a standalone `mir-init` binary over that library
(`mir-init plan`, done on this branch, not published), because the native `mir` console is published for Darwin
only and its root is frozen against the Python reference; S3 guide
(`docs/operations/mir-init.md`) and README pointer for the read-only command
(done on this branch; the boundary sentences of the README are unchanged);
S4 recognition of managed Kit copies by digest in `plan`
(`native/handoff-packet/data/kit-digests.tsv`; a changed file under
`templates/common-harness/` needs its new digest appended there, which a Cargo
test checks; done on this branch);
apply slices after the plan is checked on real repositories. No push, tag or release
without the owner's order.
