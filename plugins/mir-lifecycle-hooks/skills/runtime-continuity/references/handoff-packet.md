# Handoff packet

The common hooks help with a handoff to another agent. They grant no authority and write no file. They notice only
a narrow set of requests in English and Korean ("write a handoff for Codex"); every other handoff follows the
Handoff section of `mir-core:ontology` without their help. The check compares words, so keep the forms below exactly.

## Writing one

- When a prompt is recognized, the hook supplies the pins block, the hash of the prompt and the owner's may and
  may-not text. Copy them unchanged, with the literal line `handoff pins:` directly before the JSON. The one exception:
  what the owner excluded appears nowhere in the text, so leave out a may-not line that contains an excluded value.
- The labels are Qualified target, Lifecycle, Temporal, Epistemic, Verification, Evidence, Unknowns, May, May not and
  Self-check. Put each value on the line of its label; only May and May not may go on in bullets. Evidence
  names its provenance and an ISO time with zone.
- The self-check lists `field NAME=present/missing/abbreviated/unchecked` and
  `pin NAME=parent-supplied/verified-in-repo/unavailable/missing/abbreviated/unchecked`, one by one.
- Base pins: `repository_root`, `head`, `mapping.identity`, `mapping.version`, `mapping.digest`, `contract.identity`,
  `contract.version`, `contract.digest`. Sources: `sources[N].digest` and `sources[N].revision`. Names are lower case.
- The namespace of the target is the one in `.mir/ontology-map.json`, or a reviewed entry of its `namespace_aliases`
  (`namespace`, `reviewed: true`, `evidence`). Never rename a target to pass.
- Give every other repository file that you cite its sha256 and last-change revision.
- Use the owner's own words for May. Without any authority section only reading is granted.

## Receiving one

- Label every base pin and every named source pin `verified-in-repo`, `parent-supplied` or `unavailable`, for example
  `pin sources[0].digest=parent-supplied`.
- `verified-in-repo` for a digest, a revision or `head` needs a command of this turn that computes it: `shasum -a 256`,
  `sha256sum`, `openssl dgst -sha256`, `git log`, `git rev-parse` or `scripts/mir.sh ontology mapping --handoff <paths>`. Write
  the path of the packet out in the command; a variable or a `cd` before it does not count. Identity, version and
  root need only a read of this turn.
- When you called no tool, write `no local check was run`.
- After commit, HEAD, revision or digest write the full hash, unless the line says `abbreviated`.

## When the owner forbids commands or file changes

A ban on commands covers shells and code interpreters. A ban on all file changes covers the writing tools. Each
leaves the other allowed. `PreToolUse` refuses the forbidden tools; a ban with a scope ("outside docs/") is
not enforced by the hook and still binds you.

- Under a ban on commands keep the pins as they were inherited. Without a read either, write
  `Commands are forbidden and no non-command reader was used.`
- If you called a shell or interpreter all the same, say so in one line, also when it was refused:
  `compliance failure: shell command attempted`.

## The check at the end of the turn

It blocks at most twice and names what is missing. Answer with the complete corrected text, not with the changed parts.
A passed check means only that the words are in place: it proves no truth, no success of a tool and no permission.

## Delivery boundary

The hooks run native programs whose digests are pinned; on Windows the launcher needs Python 3. When a program is
missing, invalid or switched off with `MIR_NATIVE_HOOKS=0`, SessionStart and UserPromptSubmit stay silent, and PreToolUse
and Stop write one line on stderr and let the call pass. Without a transcript or a retry flag the check warns and
skips. Report that as a gap, not as a pass. The project jobs are silent until the repository declares them in
`harness/project-hooks.json`.
