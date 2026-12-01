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
Scope: the account plugin serves three compact events for repositories that
opt in through `harness/project-hooks.json`. The central Kit form and proposed ADR-92
are in this branch. The standalone `mir-init plan` and `mir-init apply` cover empty,
existing and adopted targets. The guide is `docs/operations/mir-init.md`.
The declaration selects by job: `{"schema_version": 4, "delivery": "plugin", "jobs": "all",
"except": []}`; `mir-init` writes exactly these bytes and refuses any other declaration,
a valid one with a job excepted included. `mir-init` is in the native release inventory as a
binary of `mir-lifecycle-hooks`. The macOS pins of the nine binaries and of the console are bound
to prerelease `native-16acac3ad930`; the other targets keep the pins of v0.14.5 and have no
`mir-init` pin.
The recorded boundaries that this touches are listed in proposed ADR-92 and wait
for the owner. A changed file under `templates/common-harness/` needs its new digest
appended to `native/handoff-packet/data/kit-digests.tsv`, and a changed rendering of the
stock hook files to `data/kit-renderings.tsv`; tests check both.

Open: rebind the native pins, observe live delivery and hook trust in both CLIs,
verify on Windows CI. The release observer accepts a target created in the central form and
does not observe a converted target (a second commit after `mir-init apply`).
No push, tag or release without the owner's order.
