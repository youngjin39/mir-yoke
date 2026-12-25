# Begin with Mir Yoke

There is one way for a computer and one for a project. A computer gets one install, and a project
gets one declaration. Nothing here grants Mir Yoke authority over a repository: each command acts on
the target that you name.

## Inspect or apply account delivery

1. Install the account layer once per computer with the
   [setup guide](docs/operations/new-machine-setup.md). Show the plan and the backups first, and wait
   for the agreement of the owner before you write to a home folder.
2. Run `mir-init plan <target>`. It writes nothing and names the case: `empty`, `existing`,
   `adopted` or `blocked`.
3. Run `mir-init apply <target>` with the same options at the target's Git root. An empty or existing
   repository gets the declaration. A stock Project Agent Kit project is converted.
4. Start a new session in each CLI and check that the jobs run.

`mir-init` is `bin/mir-init` in the installed `mir-lifecycle-hooks` plugin; a source build gives the
same command. The [`mir-init` guide](docs/operations/mir-init.md) lists every operation, refusal and
check.

## Existing repository: Minimal Starter

This is the way without an install. Use `starter/` as reference material. The agent first records the
target's root, Git status, instructions, purpose, stack, generated and protected paths, external
boundaries and real checks. It keeps the files that the repository owns and merges only the rules
that are missing.

The work is complete when the contract describes the actual project, no placeholder remains, every
named path and command exists, the selected check passes, and the diff holds only the accepted
changes.

## Empty repository: Standard Project Agent Kit

For one empty folder, an agent can follow the
[Project Agent Kit recipe](recipes/project-agent-kit/README.md) to create a full foundation: the
project's brief, one contract for both CLIs, memory, a read-only reviewer, real lint, build and test
commands behind a Git hook, and one verified first commit without a remote. The recipe ends with
`READY_FOR_DEVELOPMENT_PLANNING`. It authorizes no product plan, feature, deployment or push.

`mir-init` does the smaller part of this for an empty Git root: it connects the project to the
account delivery and writes nothing else.

## Explicit automation: Optional installed CLI

The console `mir` also holds the older bootstrap commands. They act only on a named target.

- `mir bootstrap` builds a repository from a copy of this one, through `setup.sh` on macOS, Linux or
  WSL. The central form does not need it.
- `mir bootstrap-adoption` checks an existing repository against its own tracked manifest
  `config/bootstrap-adoption.json` and writes only the local receipt, with `--apply`.

A receipt that `mir-init apply` issued needs neither command: the guard and the session start renew it
([Bootstrap receipt](docs/operations/mir-init.md#bootstrap-receipt)).

### Recovery of an adoption receipt

When the receipt of an adopted repository becomes invalid, the active agent repairs it. The gate then
permits one detached worktree of the commit that the manifest names, from the official `origin` of
Mir Yoke, in the temporary folder of the owner, with a name derived from the commit. Checkout hooks,
fsmonitor and global attributes are off for that command. Filter drivers, external attributes,
replacement refs, lazy fetches, force flags, other targets, a dirty source and compound shell
commands are refused. The agent then runs `mir bootstrap-adoption` from that checkout.

### Native evaluator

A passing `mir bootstrap-adoption --apply` can install the verified program
`.mir/bin/bootstrap-gate`. The receipt records its path and SHA-256 under `native_evaluator`, and the
helper trusts its verdict only while the hash matches. Without a pin the shell evaluates.
`MIR_NATIVE_HOOKS=0` forces the shell. Native Windows gets no pin.

`mir bootstrap-adoption --apply --native-evaluator /path/to/bootstrap-gate` takes a local build. The
receipt then holds the hash of those bytes and does not claim that they were published. See the
[delivery details](native/handoff-packet/README.md#delivery-and-release).

## When to stop

Return the exact reason before a write when the target lies inside another Git worktree, when the Git
identity or the toolchain is missing, or when a consequential decision is open. Do not switch from
one way to another without saying so.
