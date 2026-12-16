# Plan

## Active task: release v0.17.0 (composition record extensions)

The owner authorized the Mir Yoke minor release for composition record
extensions, all-or-nothing in-place publication, supplier self-generation
through the native composition generator and seven common role body revisions.

Prepare and review the source changes first. Build native artifacts from the
source commit, then bind the native artifacts, CLI pin, lock source commit and
agent digests separately. The source commit changes versions, managed
digests, release notes and this cursor; Codex derivatives are unchanged.

| Request | Required evidence |
| --- | --- |
| Version metadata | Exact package versions and test pins match 0.17.0 |
| Managed trees | Changed plugin and marketplace digests match; bind-owned entries stay unchanged |
| Release notes | Each entry follows the five release commits; historical text stays intact |
| Verification | Required native checks, selected Python tests, cache count and Ruff results |
| Adopter payload | Regenerated after all source changes; report any untracked job record |

The previous cursors are preserved verbatim in `tasks/change_log.md` under
"2026-12-17 - v0.17.0 release: superseded plan cursor (verbatim)".
The capability-lock agent digest check is expected to remain red until the bind.
