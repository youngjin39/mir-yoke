# Plan

## Active task: release v0.18.0 (generated config and README fidelity)

The owner authorized the Mir Yoke minor release for generated config and README
fidelity, extended-role sections refusal and the common main role wording.

Prepare the source changes first. Build native artifacts from the source commit,
then bind native artifacts, the CLI pin, lock source commit and agent digests
separately. This source change updates versions, managed plugin and marketplace
digests, release notes and the adopter payload. Codex derivatives remain unchanged.

| Request | Required evidence |
| --- | --- |
| Version metadata | Exact package versions and test pins match 0.18.0 |
| Managed trees | Changed plugin and marketplace digests match; bind-owned entries stay unchanged |
| Release notes | Entries follow the release commits; historical text stays intact |
| Verification | Required native checks, selected Python tests, cache count and Ruff results |
| Adopter payload | Regenerated last; report any untracked job record |

The previous cursor is preserved verbatim in `tasks/change_log.md` under
"2026-12-17 - v0.18.0 release: superseded plan cursor (verbatim)".
The capability-lock agent digest check remains red until the bind.
Behaviour scenarios are not applicable to this metadata and documentation change.
