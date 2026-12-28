# Boundary: Claude+Codex Harness Template

Allowed:
- work on the shared sources: plugins, native programs, the console, `mir-init`, recipes, the Starter
  and the guides
- template CLAUDE.md/AGENTS.md structural improvements
- updates of .ai-harness/ (the deny list) and of the rules for a change in CONTRIBUTING.md when standards
  change
- session-start.sh template updates with local validation
- .mir-preserve.toml and repo-profile.toml placeholder maintenance
- code review and TDD for native/, src/, scripts/, tools/, tests/
- architecture and design review for harness components

Special review before any change of a file that carries the version:
- `VERSION` holds a single semver line and nothing else
- `CHANGELOG.md` keeps the Keep a Changelog format, with one heading `## [X.Y.Z]` for each version
- `MIGRATION.md`: the section of a published version keeps its text; the section of the coming version
  and the release procedure change with the work

Blocked:
- adding project-specific implementation code (template stays generic)
- adding project-specific docs outside of harness reference material
- removing a document in force without a newer text; a replaced one moves to docs/_archive/ with a
  ledger row
- making family-specific profile values permanent (they must remain placeholder/example)
- discovering, scanning, or mutating another repository without a current user instruction naming
  that single target and scope
- fleet rollout, hash-conformance, direct deployment, or notification behavior
- modifying .ai-harness/ (the deny list) or the rules for a change in CONTRIBUTING.md without a design
  phase
- deleting ADR files (supersede and archive); a deletion from the archive needs a list that the owner
  approved
- a broad or high-risk change of hook behavior without a TDD ledger entry
