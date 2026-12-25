# Native programs of Mir Yoke

This crate holds the hook programs, the console and `mir-init`. The MCP server is a crate of its own,
[`native/mir-mcp/`](../mir-mcp/README.md).

| Program | Work |
|---|---|
| `handoff-packet` | the common hooks PreToolUse, UserPromptSubmit and Stop |
| `runtime-continuity` | the common SessionStart context |
| `project-hooks` | the project jobs that a declaration turns on |
| `guard-launcher` | runs the project guard under a time limit |
| `delegation-gate` | admits or refuses a sub-agent call by the delegation mode |
| `mir-init` | plans, applies and reverses the declaration of a repository |
| `mir` | the console on macOS |
| `executor-query` | the commands of `mir executor` |
| `bootstrap-gate` | state of the bootstrap receipt |
| `runtime-verify` | attestation of the installed release |
| `runtime-manifest`, `adoption-install`, `user-runtime-install`, `run-python`, `run-python-launcher` | helpers of install and console; built here, not published as files of their own |

## When a program is missing

The capability manager checks the size and the SHA-256 of a program against
`.mir/capability-lock.json` before it places it. `MIR_CAPABILITY_NATIVE_ARTIFACTS=0` turns placement
off, and `MIR_NATIVE_HOOKS=0` turns the hook programs off. macOS and Linux start only `bin/<name>`.
Windows starts only `bin/<name>.exe`, through a small Python program that holds no event logic.

A common hook whose program is missing, invalid or turned off answers like this:

| Event | stdout | stderr | Exit |
| --- | --- | --- | --- |
| SessionStart / UserPromptSubmit | empty | empty | 0 |
| PreToolUse | empty | `mir-lifecycle-hooks: native handoff-packet unavailable for PreToolUse` plus newline | 0 |
| Stop | empty | `mir-lifecycle-hooks: native handoff-packet unavailable for Stop` plus newline | 0 |

No event falls back to Python, and no hook downloads a program. Recovery is the release before, with its
own approval.

## Build and test

Run Cargo from this folder:

```sh
export CARGO_HOME="$PWD/target/cargo-home" CARGO_TARGET_DIR="$PWD/target"
cargo fmt --check
cargo clippy --all-targets --offline --locked -- -D warnings
cargo test --offline --locked
cargo build --release --offline --locked
```

`rust-toolchain.toml` names the toolchain. Bundled SQLite needs a C compiler. The CI job
`native_handoff` builds and tests on macOS, Ubuntu and Windows with Python 3.14.

`tests/support_handoff.py` builds the hook for pytest, uses `CARGO_HOME` and `CARGO_TARGET_DIR`, and
lets Cargo fetch unless `MIR_HANDOFF_CARGO_OFFLINE=1` is set.

## Rules of the text

- Input is read up to a limit that counts decoded characters. Oversized, malformed and non-object
  input leaves the event undetermined and gives a warning. An internal error of PreToolUse is silent;
  one of UserPromptSubmit or Stop gives a warning.
- `patterns.rs` and `python_text.rs` hold the word classes and case rules of Python 3.14 with
  Unicode 16.0. Look-around uses `fancy-regex`, everything else `regex`. Backtracking stops at 64 Mi
  steps.
- Output is UTF-8, with CRLF on Windows and LF elsewhere. `.gitattributes` keeps the fixtures from
  being converted. The tests compare bytes and exit codes.
- Files under `tests/fixtures/` are records of the former Python programs. They are not edited to make
  a test pass.

## Hooks

UserPromptSubmit only detects a handoff in an ordinary prompt. A recipient packet gets the receipt
rules, an author prompt gets the owner context and the pins. The program computes the pins itself, with
read-only Git calls and a limit of five seconds, by the same check as `mir ontology mapping --handoff`.

Stop reads the bounded end of the transcript and the final message. It checks the packet fields, the
owner's authority, the map names, full pins, cited sources, the recipient, tool evidence of this turn
and claims about source output. At most two repairs are asked for per run.

`project-hooks session-start` renders the identity of the repository, its safety lines and the intent
advisory. It writes no project file. Instructions for an incomplete bootstrap have no limit; other
output ends after 10,239 bytes at a character boundary.

## `bootstrap-gate`

`bootstrap-gate <target>` answers for a receipt of `mir bootstrap-adoption`: `ready` with exit 0,
`invalid` with exit 1, or nothing with exit 64, and then the shell function decides. Shapes that it does
not know, provider checkouts and Windows end with 64. A linked evidence file is rejected.

`bootstrap-gate --capabilities` lists its protocols. `bootstrap-gate state --protocol 1 ROOT` prints one
JSON object:

```json
{"mode":"greenfield","schema":"mir.bootstrap-state@1","shell_exit":1,"state":"pending","supported":true}
```

`mode` is `provider`, `adoption` or `greenfield`. `state` is `template_maintainer`, `missing`, `pending`,
`restart_required`, `ready`, `invalid`, or the status text of another receipt. The exit code equals
`shell_exit`. An unsupported input gives exit 64 and the same object with `"supported":false`; that is a
refusal to judge, not a statement of readiness.

The receipt can name the program and its SHA-256:

```json
"native_evaluator": {"path": ".mir/bin/bootstrap-gate", "sha256": "<64 lowercase hex characters>"}
```

The caller compares the digest before each start. A missing pin or file, a link, a different digest or
unexpected output leads to the shell path. The pin finds stale or replaced bytes. It is no signature:
who rewrites both the receipt and the program defeats it, and a replacement between check and start
stays possible.

`mir bootstrap-adoption --apply` places the program of the lock and records the pin.
`--native-evaluator <path>` takes a local build; its digest is evidence of that build only. Windows gets
no evaluator.

## `executor-query`

It serves `mir executor`. The [executor guide](../../docs/operations/mir-executor-sync.md) has the
commands, the job registry and the limits. Exit 64 before the first effect asks the caller to use the
Python reference; a result after admission is final.

## Release

The release workflow publishes 57 files: ten programs for five targets (`mir-mcp` is one of them), `mir`
for the two macOS targets, and five checksum lists. See
[the release procedure](../../MIGRATION.md#published-native-files). A digest is not reused after signing
or packaging changed the bytes, and a build proves no installed host.
