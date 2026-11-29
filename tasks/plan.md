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
