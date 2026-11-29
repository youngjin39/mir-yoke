# Plan

## Active task: release v0.14.4 (Windows repairs, all five native targets)

Intent authority: the owner's release order of 2026-11-29, given through the
managing Mir Harness session (ADR-86).
Scope: release the Windows repairs of the validate lane, the two
`runtime-verify` fixes and the `mir_entry_e17` Windows capture; build and pin
the native artifacts for all five targets.

Order: version commit on `release/v0.14.4`; clean-clone readiness; branch push
and validate; native prerelease for five targets from the version commit; bind
commit (artifacts, CLI pin, lock source); readiness with the staged artifacts;
`main` fast-forward to the bind commit; tag after `main` validates; consumer
update and attestation per runtime on the Mac, then on a Windows client.

Open after this release: Linux client attestation, and whether the Windows
lane of validate becomes blocking.

The previous cursor (release v0.14.3) is in `tasks/change_log.md` under
"2026-11-29 - v0.14.4 release: superseded plan cursor (verbatim)".
