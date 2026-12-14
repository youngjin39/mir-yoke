---
title: Global Plugin Migration for Existing Repositories
keywords: [plugin, capability, migration, collision, rollback]
created: 2026-08-07
---

# Global Plugin Migration for Existing Repositories

Use this runbook before the first Mir global-plugin activation on a user account that already has
repositories with `.claude/skills` or `.agents/skills`. It implements ADR-75. It never authorizes a
cross-repository write, deletion, commit, or push.

The published packages group common work by role (`mir-core`, `mir-code`, and `mir-content`). Do not
copy their common skill bodies back into repositories. ADR-90's `mir-lifecycle-hooks` is the fourth
package and contains four common handlers and a supporting skill. The four common events remain
the required host observations. Other repository-coupled hooks remain local. ADR-91 adds the separate, opt-in `mir-mcp` stdio package.
Marketplace availability does not select it; none of the default Profiles includes it. Its owner
acknowledgement and live B4 evidence remain separate gates.

Use the [central Kit form](../../recipes/project-agent-kit/README.md#central-delivery-second-form)
for account delivery of the nine project jobs through `harness/project-hooks.json` on a host
with `mir-project-hooks-plugin-v2`. Do not register the same job locally and through the declaration.
The published `project-hooks` pins predate plugin delivery and must be rebound in a release.
Live delivery of the nine project jobs and hook-trust behavior in either CLI remain unobserved.

This runbook describes the primary macOS host flow. Linux and WSL are separate compatibility lanes
with separate user homes and receipts. Native Windows must not execute these commands as a claimed
ready-state installation; use `docs/operations/windows-wsl-reference-adaptation.md` so the target's
AI agent can select and adapt the required structure without changing the macOS provider.

## 1. Establish the host inventory

Start from an operator-owned registry of repositories that may be opened by the same Claude or
Codex user. For every root, run the Yoke CLI environment's read-only check:

```bash
uv run --project /absolute/path/to/mir-yoke mir capability status \
  --project-root /absolute/repository --json
```

This command may inspect a global-only repository that has no Yoke configuration, capability lock,
or copied provider files. It reports host provider health separately from consumer enrollment, which
is `not-enrolled` until the repository owner explicitly applies local integration. Read-only status
does not calculate a project-tree change diff; its `change_evidence` records that this observation is
not applicable to a read-only operation. An explicitly supplied malformed `--config` still fails
closed. A consumer's own `mir` command need not expose the Yoke capability subcommand.

Record all paths in `collisions`. Also record whether `.claude/skills` or `.agents/skills` has
uncommitted changes. Do not activate a provider until every active root has been inspected. A
repository that is absent from the inventory is an unresolved host risk.

The collision check is intentionally slug-based. Do not automate a content comparison and infer
that a matching directory is safe to delete.

## 2. Resolve each collision locally

Choose exactly one disposition in the affected repository:

| Disposition | Use when | Required local outcome |
| --- | --- | --- |
| `adopt_global` | The raw skill is common capability that the pinned plugin should own. | Preserve a recoverable baseline, remove both runtime mirrors through the repository's canonical generation path, mark legacy registry entries `external`/`external` or remove them when runtime discovery is authoritative, and prove no stale references remain. |
| `rename_local` | The raw skill contains repository-specific behavior that must remain. | Rename it to a repository-unique slug, update instructions/agents/generators, regenerate mirrors, and run the repository's smallest skill checks. |
| `local_authority_exception` | The repository is the authoritative source or cannot yet be reconciled safely. | Keep the provider disabled for the host. Record the blocker; do not claim the repository or host ready. |

Perform this work through each repository's own agent and authority contract. Re-run `status` until
`collisions` is empty for every root and all selected skill surfaces are clean.

Do not restore `.claude/skills/<slug>` or `.agents/skills/<slug>` merely because a legacy registry
verifier still expects a local path. Update the repository's canonical agent-management registry
so plugin-supplied skills use `status: external` and `source_path: external`, or remove those rows
when the registry schema treats runtime discovery as authoritative. Regenerate derivatives and run
the repository-local verifier, such as `uv run python scripts/verify_repo_agent_management.py`,
before claiming the migration complete.

## 3. Activate one pinned provider

Select one clean canary repository whose profile represents the intended plugin pack:

```bash
uv run mir capability check --project-root /absolute/canary --json
uv run mir capability sync --project-root /absolute/canary --apply --json
```

`check` is remote but read-only. `sync --apply` pins the exact Git commit, materializes one provider
under `MIR_CAPABILITY_HOME`, registers the canary, and installs the selected plugins through the
supported host CLIs at user scope. Consumer repositories must contain no project- or local-scope
`mir-yoke` plugin registration and no `enabledPlugins` or `extraKnownMarketplaces` override for
these packages. Remove such legacy entries only after confirming the user-scope provider is active;
otherwise a project entry can override central activation. Schema-4 sync also copies the selected
Claude agent and command sources into the canary, records their digests, and regenerates Codex
agents. A differing project-owned file
blocks overwrite; Codex command intent comes from the mapped plugin skill rather than a copied
command file. Codex installation evidence is valid only when the `mir-yoke` marketplace and
enabled plugin entries persist in `CODEX_HOME/config.toml` and the installed cache trees match the
lock. The marketplace source tree alone is not installation evidence. Stop if a runtime listed in
`policy.activation_required_runtimes` cannot provide installation evidence. The current policy
requires both Claude and Codex.

Explicit `--capability-home` and `MIR_CAPABILITY_HOME` remain authoritative. If neither is present
in a bridge session with a temporary `HOME`, the manager may recover the external provider only
from a local `mir-yoke` Codex marketplace whose source and active receipt agree on the configured
Git source and materialized root. Persist the storage environment on hosts without that receipt.

On successful apply, the manager publishes the capability home to the account's
`.local/state/mir/capability-home` when the effective user home matches the account home and
the active tree contains the executable console. Apply reports `account_pointer.status` as
`published`, `unchanged`, or `skipped` with a `reason` token.

## 4. Restart and prove activation

Start new Claude and Codex sessions. Review the hook trust prompt, inspect each runtime-provided
catalog rather than the provider files, and attest every selected namespaced skill. Repeat
`--observed-skill` for each name actually present,
for example:

```bash
uv run mir capability attest --project-root /absolute/canary \
  --runtime codex-cli-desktop \
  --observed-skill mir-core:design --observed-skill mir-core:spec-architect \
  --observed-hook mir-lifecycle-hooks:SessionStart \
  --apply --json
```

Claude operators run the same command from a restarted Claude session with
`--runtime claude-code`; both receipts are required under the current policy. Each command
requires its current runtime to export the session ID and has no operator-supplied session-ID
override. Skills and hooks are operator observations: do not derive them from files or from
`plugin list`. Record `mir-lifecycle-hooks:SessionStart` only after the current hook definition was
reviewed, trusted, and its fixed continuity output was observed in that restarted runtime. Install
and enable state alone cannot satisfy this gate.

After the required Codex attestation succeeds, run:

```bash
uv run mir capability finalize --project-root /absolute/canary \
  --apply --after-restart --json
uv run mir capability status --project-root /absolute/canary --json
```

Ready means every runtime named by `policy.activation_required_runtimes` exposes exactly one
enabled plugin per selected name, Claude reports that copy at `scope: user`, every required installed
tree matches the lock digest, the required runtime has complete skill and hook discovery receipts,
and the canary has no standalone collisions.
Register each additional clean repository with `sync --apply`; the one-version consumer registry
refuses a divergent digest.

### Optional MCP admission and receipts

Only `mir-mcp` at `plugins/mir-mcp` is admitted as `mcp-stdio`. Generic `mcp` stays reserved.
Before selecting it, the owner must review its computed tree SHA256 and record that exact value
in the consumer's host-local, git-ignored
`<consumer-root>/config/capability-acknowledgements.local.json`, shaped
`{"active_package_digest_acknowledgements": {"mir-mcp": "<64-hex digest>"}}`. This file is the
only source of approval, also with `--config`; a missing file approves nothing and a malformed
one fails closed. `active_package_digest_acknowledgements` in any `capability-sources.json`
(tracked, provider, bundled or `--config`) never counts: older configurations that carry it
still load, and a missing-approval error names any such entry and asks to move it into the
local file. Keep the local file out of Git so a clone or adopter starts with no approval.
Any changed byte invalidates an existing acknowledgement. Status reports local drift; it does
not claim that a previously running process has stopped.

To renew approval, first review the exact candidate checkout and compute its package digest
from a Yoke CLI environment:

```sh
uv run --no-sync python -c 'from pathlib import Path; from mir.core.capabilities.manager import _tree_digest; print(_tree_digest(Path("/absolute/reviewed-yoke/plugins/mir-mcp")))'
```

Manually set the local file's entry above to that full 64-character digest, then run
`mir capability update --mcp --apply --project-root /absolute/consumer-root` (include
`--config /absolute/consumer-owned-config.json` when applicable). For first selection, use
`mir capability sync --mcp --apply` from the consumer root. Approval must precede the update;
a provider update that changes both bytes and its own approval fails until this local edit.
No sync, update or rollback writes or renews the local file.
After a committed apply, busy previous files are retained in `.active.stale-*` and JSON reports
`previous_capability_cleanup: "deferred"`; later applies retry directory cleanup without following
symlinks. If moving the remainder also fails, JSON reports `"blocked"` and `.active.previous`
remains for operator inspection before the next apply.

After user registration succeeds, capability update runs
`claude plugin update <plugin>@mir-yoke --scope project --json` in each project whose
Claude row points to a different install path from the single user row. An unreachable
project is reported and its row stays intact. A persistent mismatch fails verification.
Rollback repeats registration against the restored marketplace to move the rows back.

The active receipt's `consumer_digest_acknowledgements` preserves the prior state's approval for
rollback. Rollback checks it against the restored inventory and bytes before re-registration;
it does not renew approval for a different digest. A receipt written before 0.13.35 holds only
`mcp_digest_acknowledgements`; rollback still reads it and takes the hook approval from the
current consumer's local file, never from a configuration.

Hook updates follow the same rule (ADR-91 amendment, 2026-10-27). Only the consumer's local
acknowledgement file approves `mir-lifecycle-hooks`; a value in any `capability-sources.json`
does not count, and a consumer without that file cannot select the hook package. A provider
update that changes the hook bytes fails closed with a message naming the local file and
`active_package_digest_acknowledgements.mir-lifecycle-hooks`. To renew it, review the
candidate checkout and compute the hook package digest:

```sh
uv run --no-sync python -c 'from pathlib import Path; from mir.core.capabilities.manager import _tree_digest; print(_tree_digest(Path("/absolute/reviewed-yoke/plugins/mir-lifecycle-hooks")))'
```

Set `active_package_digest_acknowledgements["mir-lifecycle-hooks"]` in the local file to that
full digest, then run `mir capability update --apply --project-root /absolute/consumer-root`
(add `--mcp` when `mir-mcp` is selected, and `--config` when applicable). A repository whose
own tracked `config/capability-sources.json` is its configuration, such as a Yoke checkout,
also approves only through its git-ignored local file; the tracked value is `{}`.

The lifecycle event implementations are native-only; the Python event sources have
been retired. Admission verifies lock-pinned native bytes. POSIX launches only
`bin/<name>` and Windows only `bin/<name>.exe`; the Windows launch-only Python
shim still requires an interpreter. The repository pin runner may also require Python.
Missing, invalid or unlaunchable artifacts and `MIR_NATIVE_HOOKS=0` leave common SessionStart
and UserPromptSubmit silent with exit 0. PreToolUse returns empty stdout, the bounded
stderr line `mir-lifecycle-hooks: native handoff-packet unavailable for PreToolUse`
and exit 0. Stop returns empty stdout, the same diagnostic with `Stop` in place of
`PreToolUse`, and exit 0. Diagnostics end with a newline. Native internal exceptions
retain their existing fail-open handling. Approve the fresh package tree before
updating; recover through source/version rollback with the applicable acknowledgement,
never an automatic Python event fallback. These lifecycle rules do not change the
optional MCP backend selection and interpreter observations below.

Use `sync --mcp --apply` to select it explicitly and `sync --no-mcp --apply` to remove that
consumer's selection. Omitting either option retains its lock selection. A peer consumer's
selection keeps the host registration active. Selection is host-wide at user scope, so sessions
in other repositories can see these tools. No consumer runtime settings or policy are merged.
macOS, Linux, WSL and native Windows each require independent runtime evidence.

From each fresh runtime session outside the provider checkout, pass `attest --mcp-evidence
/absolute/receipt.json` alongside the observed skills/hooks. The JSON object must be keyed by
`mir-mcp`; each observation has these fields:

| Field | Required observation |
| --- | --- |
| `installed_sha256`, `server` | Exact installed tree digest and `mir-mcp`. |
| `client`, `client_version`, `session_id`, `session_cwd` | Runtime key, observed version, current exported session ID, absolute session working directory outside the provider. |
| `platform`, `interpreter` | `macos`, `linux`, `wsl` or `windows`; `{executable,version}` for an absolute Python path and Python 3.11+. |
| `backend` | Observe the process backend explicitly: `{kind:"python"}` for the Python reference, or `{kind:"native",target:"<host-triple>",artifact_sha256:"<sha256>"}` for the native executable. Native observations must match the lock pin, installed `bin/native-artifacts.json`, and executable bytes. |
| `launcher` | Claude: `{command:"python3",args:["-I","-B","-u","<installed-root>/mir_mcp.py"],env:{}}`. Codex: `{command:"python3",args:["-I","-B","-u","./mir_mcp.py"],cwd:"<installed-root>",env:{}}`, where `cwd` is the absolute installed root that Codex resolves from the declared `cwd:"."`. |
| `protocol_version` | Observed `2026-07-28` or `2025-11-25`. |
| `tools` | Ordered `{name,raw_name}` entries for `ontology_validate`, `ontology_lookup`, `ontology_impact`, `handoff_pins`, `relations_query`; preserve raw host-prefixed names. |
| `safe_calls` | Exactly those five names, each with `{arguments,result_sha256,is_error:false,ok:true}` from a bounded successful call. Copy `ok` from the structured result; an MCP `isError` response is not successful. Arguments must satisfy that tool's closed input schema, including required fields, types and bounds, and the absolute `target_root`. |
| `tools_list` | `{sha256,bytes,tokens,tokenizer,initial_tokens,after_call_tokens,deferred_loading}` for the complete deterministically serialized tool-list result. Bytes must be at most 16384 and tokens at most 6000; record the accounting method and both measured loads. |

`deferred_loading` is `observed` or `eager`; recording eager loading does not claim deferred
loading or savings. Missing counters cannot pass B4 evidence. Both runtime receipts must agree
on the serialized tool-list SHA256 and byte count. These are operator observations, not values
inferred from manifests or skill discovery. Finalization revalidates installed bytes, the complete
materialized inventory, acknowledgement, both receipts and schema parity. Source tests alone
do not establish B4 or runtime readiness.

The attestor observes which backend actually ran; neither artifact presence nor a native pin proves
execution. Receipt validation checks that observation against installed integrity, but cannot prove
process execution. The launcher declarations remain `python3 -I -B -u .../mir_mcp.py` for both
backends. Record `kind:"python"` when the launcher uses the Python reference, including fallback.

## 5. Optional user-level agents and commands

When the operator wants the reviewed common agents available from every working directory without
editing consumer repositories, use the separate user-runtime installer. Supply both runtime homes
explicitly because bridge sessions may not share one `HOME`:

On POSIX, first [build and pin `user-runtime-install` in the provider checkout](new-machine-setup.md#3-install-user-scope-capabilities-in-both-clis).
The launcher requires that checkout's `.mir/bin/user-runtime-install` and its
path/SHA-256 JSON pin; missing or incompatible bytes fail with status 3. Rebuild
and repin to repair them. Windows retains the Python implementation pending the
shared Windows filesystem layer (owner decision 1571132453584638016).

```bash
python3 scripts/install_user_runtime_agents.py \
  --claude-home /absolute/claude-config-root \
  --codex-home /absolute/codex-home
```

Review the dry-run JSON, then repeat with `--apply`. The installer copies only the union of tracked
Profile selections, refuses symlinked paths and unmanaged divergence, removes only unchanged files
that its prior receipt still owns, and records source and target SHA-256 values. Claude receives
agents and commands; Codex receives generated agents and uses the installed plugin skills for
command intent. Yoke-only allowlist entries stay local, and project-local files take precedence.
The capability source records those repository-only agents under `agents.provider_local`, so a
provider update preserves them without adding them to the user-runtime union.

## 6. Rollback

If runtime proof fails, keep the project receipt incomplete. Disable or uninstall the Mir plugins
with the same host runtime managers that installed them, and verify they no longer appear enabled.
Only then restore an archived raw skill copy if needed. Never leave a provider and a same-name raw
skill active together. Preserve `.mir/capability-lock.json`, the provider receipts, and command
output as diagnostic evidence until the failure is understood.
