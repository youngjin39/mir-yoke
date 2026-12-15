# Project-Specific Reviewer Contract

Create a repository specialization rather than duplicating a common provider skill.

## Canonical sources

- `.claude/skills/<project-slug>-code-review/SKILL.md`
- `.claude/agents/<project-slug>-code-reviewer.md`

The skill uses exactly the `name` and `description` frontmatter fields and records only
project-specific paths, risks, architecture references, and the `scripts/verify.sh` command. Keep it
concise and self-contained. The slug `<project-slug>-code-review` must be repository-unique.

The agent slug is `<project-slug>-code-reviewer`. It must be an evidence-first reviewer, not an
executor. Its Claude frontmatter includes the exact allowlist `tools: Read, Glob, Grep` plus
`disallowedTools: Write, Edit`. Optional `model` and `effort` fields belong to central
model-routing; no other extra fields are admitted. Do not grant Bash, Agent, Skill, MCP, browser, or external-service
tools. The main agent or Git hook runs lint, build, and test; the reviewer inspects their recorded
evidence and never fixes its own findings.

## Generated surfaces

A centrally composed account kit uses a repository-owned thin entry and the account
wrapper `scripts/mir.sh` to invoke the central generator. No repository Python renderer is
required. Its parity argv is exactly
`["scripts/mir.sh", "generate-derivatives", "--project-root", ".", "--composition", "--check"]`.
The tracked `config/mir-derivatives.json` binds `repository` to `project_slug` and selects
`{"only": "reviewer"}` for the skill/agent pair or `{"only": "reviewer-and-entrypoint"}`
for the triple with `CLAUDE.md` / `AGENTS.md` first.

The central agent starts with `# Generated from <source>` and
`# Source SHA-256: <hex of the raw source bytes>`, each followed by a newline, then exactly
`name`, `description`, `sandbox_mode = "read-only"`, and `developer_instructions`.
Routing fields never appear in the Codex TOML. The central skill is the canonical bytes
followed by `\n<!-- GENERATED from <source>; do not edit. -->\n`. The selected root is
`<!-- GENERATED from CLAUDE.md; do not edit. -->\n` followed by the canonical `CLAUDE.md`.
Generation is idempotent; parity must fail independently for every selected source and output.

Legacy kits retain a one-way Claude-to-Codex generator at
`scripts/generate_agent_derivatives.py`, owned by the target repository. It generates:

- `.agents/skills/<project-slug>-code-review/SKILL.md`; and
- `.codex/agents/<project-slug>-code-reviewer.toml`.

The Codex agent must contain `sandbox_mode = "read-only"`. Generated files name their canonical
Claude source and are never hand-edited. The generator provides a parity check mode, is idempotent,
checks both the skill and agent outputs, and fails when either generated surface is stale.

## Review behavior

The reviewer must:

1. read `PROJECT.md`, `HARNESS.md`, the requested change, and the bounded diff;
2. inspect affected callers, consumers, state, permissions, and generated surfaces;
3. cite verified file and line evidence for each finding;
4. classify findings by severity and separate blockers from optional improvements;
5. treat missing or failed verification as unevaluated, never as a pass; and
6. return `Sound` or `Changes requested` without modifying the repository.
