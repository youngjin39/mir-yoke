# global-rules/

Baseline coding rules extracted so they can live in your **global** agent config, shared across
every repository you work in — not just this project.

- `CLAUDE.global.md` — merge into `~/.claude/CLAUDE.md` (Claude Code, global).
- `AGENTS.global.md` — merge into `~/.codex/AGENTS.md` (Codex CLI, global).

For OS-specific paths, settings, user-scope plugins, MCP parity and fresh-session
verification, use the [new-machine global setup guide](../docs/operations/new-machine-setup.md).
Show the merged changes, back up existing files and obtain confirmation before writing.

## Why

Claude Code and Codex CLI each merge a **global** rules file with the **project-local** one. This
project's `CLAUDE.md` / `AGENTS.md` are self-sufficient for the harness. These global-baseline
files are optional: they carry universal coding discipline (think before coding, simplicity first,
surgical changes, goal-driven execution, remote-channel etiquette) that you likely want on EVERY
repo. One section is no universal rule: "Main and Sub-agent Delegation" needs a computer with Mir,
because it names the account file `~/.mir/model-routing/sub-agent-policy.json`, `mir settings`, files of a
Mir project and the Codex plugin. Leave that section out elsewhere.

## Use

```bash
# review, then merge into your global config (do not blindly overwrite an existing global file):
cat global-rules/CLAUDE.global.md   # -> merge relevant sections into ~/.claude/CLAUDE.md
cat global-rules/AGENTS.global.md   # -> merge relevant sections into ~/.codex/AGENTS.md
```

Keep the two in sync — they are mirrors of the same rules for the two CLIs.
