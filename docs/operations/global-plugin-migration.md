---
title: Account Plugins - Inventory, Activation, Approval, Rollback
keywords: [plugin, capability, collision, activation, approval, rollback]
created: 2026-08-07
updated: 2026-12-30
---

# Account plugins: inventory, activation, approval, rollback

The account plugins are user-wide. Every repository that the same account opens sees them. This guide
is for the person who installs or renews them on a computer that already has repositories. It carries
out ADR-75, ADR-88, ADR-89 and ADR-91, and gives no permission to write, delete, commit or push in
another repository.

| Package | Content | Approval of its bytes |
| --- | --- | --- |
| `mir-core`, `mir-code`, `mir-content` | skills | with the release |
| `mir-lifecycle-hooks` | the four common hooks, the project jobs, `mir-init` and the console | yes, for each release |
| `mir-mcp` | five read-only tools over stdio | yes, for each release |

Most accounts do not need this guide: [one command](new-machine-setup.md#one-command) installs, renews and takes back
everything on macOS, Linux, WSL and Windows, without a checkout and without Python. The steps here are for an account whose
packages a repository of its own manages. They need uv and a reviewed checkout, and were run on macOS only. Use one way for
an account, not both.

## 1. Establish the host inventory

Start from a list of the repositories that this account opens. Read each one; the command changes
nothing, and the repository needs no Mir file:

```bash
mir capability status --project-root /absolute/repository --json
```

On a computer without an installed `mir` the same command runs from the checkout, as
`uv run --project /absolute/path/to/mir-yoke mir capability status ...`.

Record every path under `collisions`, and note uncommitted changes in `.claude/skills` or
`.agents/skills`. A repository that is missing from the list is an open risk. Activate nothing before
every root was read. The check compares names, not contents: a folder with the same name is not proof
that it can go.

## 2. Resolve each collision locally

Choose one outcome in the repository concerned, through its own agent and rules:

| Outcome | When | Result there |
| --- | --- | --- |
| `adopt_global` | The skill is common work that the plugin should own. | A copy that can be restored is kept. Both runtime copies go through the repository's own generator. The registry marks the skill `external` or drops it. No old reference is left. |
| `rename_local` | The skill has behavior of this repository. | It gets a name of its own, the instructions and generators follow, and its smallest check passes. |
| `local_authority_exception` | The repository is the source, or cannot be settled safely now. | The provider stays off for this computer, and the reason is recorded. Nobody calls the computer or the repository ready. |

Read `status` again until `collisions` is empty for every root. Do not put a raw skill back because an
old check of a repository expects its path; correct the registry of that repository.

## 3. Activate one pinned provider

`<root>` is one clean repository that carries the capability configuration.

### Approve the exact bytes

The hook package and the MCP package run code in every session, so a person approves their bytes. The
only source of the approval is the local file `<root>/config/capability-acknowledgements.local.json`,
which Git ignores:

```json
{"active_package_digest_acknowledgements": {"mir-lifecycle-hooks": "<64 hex>", "mir-mcp": "<64 hex>"}}
```

Review the checkout of the new release first. Then compute the digest of the package:

```sh
uv run --no-sync mir capability digest /absolute/reviewed-yoke/plugins/mir-lifecycle-hooks
```

Write the full value into the file by hand. The same command with `plugins/mir-mcp` gives the other
one. A changed byte ends an approval. A missing file approves nothing, and a malformed one stops the
command. An approval in a `capability-sources.json` never counts, whoever wrote it, and no command
of the console writes or renews the file. The [one command](new-machine-setup.md#one-command) writes it
into its own folder after the yes to a plan that shows both digests, with a record of that yes beside it.

### Install

```bash
uv run mir capability check --project-root /absolute/root --json
uv run mir capability sync --project-root /absolute/root --apply --json
```

`check` reads the remote source and writes nothing. `sync --apply` pins the exact commit, places one
release in the capability home, registers `<root>`, copies the selected Claude Code commands into it
and installs the plugins at user scope through both CLIs. `update --apply` renews an install. A
project-owned file with other bytes stops it.

- A repository holds no registration of a `mir-yoke` plugin at project or local scope. Remove an old
  one only after the user-wide plugin is active, or the project entry wins.
- Codex counts as installed when `config.toml` in its home names the marketplace and the plugins and
  the cached trees match the lock. The marketplace folder alone is no evidence.
- Both CLIs are required. Stop when one of them cannot give install evidence.
- `--capability-home` and `MIR_CAPABILITY_HOME` choose the home. A successful apply writes the place to
  `.local/state/mir/capability-home` in the account home, and `account_pointer.status` says `published`,
  `unchanged` or `skipped` with a reason. `mir-init` and the wrapper of a project find the console
  through it.
- Old files that are still in use stay as `.active.stale-*`, and a later apply removes them. When the
  answer says `"previous_capability_cleanup": "blocked"`, look at `.active.previous` before the next
  apply.
- When a project's row in Claude Code points to another install path than the user row, the update
  moves it. A project that cannot be reached is reported and left as it is.

### The MCP package

`sync --mcp --apply` selects `mir-mcp`, `sync --no-mcp --apply` takes the selection back, and without
the option the selection of the lock stays. The registration is for the whole account, and the choice of
one enrolled repository keeps it active for all. No settings of a project are merged.

## 4. Restart and prove activation

Start new sessions of Claude Code and Codex. Review the trust prompt for the hooks. Look at the catalog
that the session itself shows, and at the continuity line at its start. Then record what you saw, inside
each session, with every skill that is present:

```bash
uv run mir capability attest --project-root /absolute/root \
  --runtime codex-cli-desktop \
  --observed-skill mir-core:design --observed-skill mir-core:spec-architect \
  --observed-hook mir-lifecycle-hooks:SessionStart \
  --apply --json
```

In Claude Code the runtime is `claude-code`. The command takes the session ID from the CLI, and nobody
types one. An observation is never derived from files or from a plugin list. When both records exist:

```bash
uv run mir capability finalize --project-root /absolute/root --apply --after-restart --json
uv run mir capability status --project-root /absolute/root --json
```

Ready means: each CLI shows one enabled plugin for each selected name, Claude Code at user scope, the
installed trees match the lock, both records name all skills and the hook, and `<root>` has no raw skill
with a common name.

After a kill or a power failure the folder `.apply.lock` stays in the capability home. Every later command then
says `busy` or `another capability apply is active`. When no installer runs, remove that folder. When
`.active.previous` is there, too, look at both trees before you go on. The
[one command](new-machine-setup.md#one-command) clears its own home by itself.

### Evidence for `mir-mcp`

Pass `--mcp-evidence /absolute/receipt.json` to `attest`, from a session outside the Mir Yoke checkout.
The object has the key `mir-mcp` with these fields:

| Field | Observation |
| --- | --- |
| `installed_sha256`, `server` | digest of the installed tree, and `mir-mcp` |
| `client`, `client_version`, `session_id`, `session_cwd` | runtime, its version, the exported session ID, the absolute folder of the session |
| `platform`, `interpreter` | `macos`, `linux`, `wsl` or `windows`; `{executable,version}` with an absolute path and Python 3.11 or newer |
| `backend` | `{kind:"python"}`, or `{kind:"native",target:"<host-triple>",artifact_sha256:"<sha256>"}`. A native value must match the lock, `bin/native-artifacts.json` and the bytes. It says which program ran, not which one is there. |
| `launcher` | What the installed `.mcp.claude.json` or `.mcp.codex.json` declares, with `env` and the full paths. After an install that pinned the program of the system the command is `<installed-root>/bin/mir-mcp`. Without such a program, Claude Code: `{command:"python3",args:["-I","-B","-u","<installed-root>/mir_mcp.py"],env:{}}`. Codex: `{command:"python3",args:["-I","-B","-u","./mir_mcp.py"],cwd:"<installed-root>",env:{}}`. |
| `protocol_version` | `2026-07-28` or `2025-11-25` |
| `tools` | ordered `{name,raw_name}` for `ontology_validate`, `ontology_lookup`, `ontology_impact`, `handoff_pins`, `relations_query` |
| `safe_calls` | the same five names, each `{arguments,result_sha256,is_error:false,ok:true}` from one bounded successful call; `ok` comes from the structured result |
| `tools_list` | `{sha256,bytes,tokens,tokenizer,initial_tokens,after_call_tokens,deferred_loading}` for the serialized list: at most 16,384 bytes and 6,000 tokens. `deferred_loading` is `observed` or `eager`. |

Both records must agree on the digest and the size of the tool list. Tests of the source do not replace
this evidence.

## 5. When a hook program is missing

The hooks are native programs, and none falls back to Python. What each hook answers when its program
is missing, invalid or turned off with `MIR_NATIVE_HOOKS=0` is in the
[native guide](../../native/handoff-packet/README.md#when-a-program-is-missing).

## 6. Rollback

When the proof fails, leave the receipt incomplete. Turn off or remove the plugins with the CLIs that
installed them, and check that they are not listed as enabled. Only then put a raw skill back, if it is
needed. A plugin and a raw skill of the same name are never active together. Keep the lock, the receipts
and the output of the commands until the failure is understood.

A rollback to the release before uses the approval that its receipt stored for those bytes. It gives no
approval for other bytes.
