# Set up a computer

A computer gets one install for each account that works on it. After that, a project joins with
[`mir-init`](mir-init.md), and an update of the computer reaches every project from the next session
on. Cloning Mir Yoke installs nothing. A home folder is written only after its owner agreed to a
concrete plan. The home configuration of another person is never copied. An owner with several computers can
keep their global settings in a [profile](account-profile.md) and bring them to each one.

## One command

```bash
curl -fsSLO https://github.com/youngjin39/mir-yoke/releases/latest/download/install.sh
bash install.sh
```

For macOS, for Linux on arm64 or x86-64, WSL included, and for [Windows](#on-windows), where the second line is another
one. It needs Git (on a Mac `xcode-select --install`, on Windows Git for Windows), Claude
Code and Codex, signed in, and on Linux curl. It needs no checkout of Mir Yoke and no Python, uv or Rust, because every
program of a release is built. The script covers sections 2 and 3; go on with sections 4 to 7.

| Step | What happens |
| --- | --- |
| Download | `SHA256SUMS` and one archive of the same release. A damaged, incomplete or other archive ends the run, and nothing is written. |
| Plan | What is there now, the commit, the packages, the digests of the two that run code, and every place that is written. |
| Yes | You type `yes`. Without a terminal the run ends with status 3 and a value; the same command with `--agreed <value>` does exactly that plan. Your yes approves the two packages that run code, with these digests: no other step does that here. The script writes the digests for the console, and a record of the approval (which plan, which digests, when, typed or with `--agreed`) into `~/.local/share/mir-yoke/account/config/capability-approval.local.json`, with the text of the plan beside it. |
| Installation | The [capability manager](global-plugin-migration.md) of the console does it, takes everything back when it fails or is stopped with Ctrl-C until the console has finished, and checks both clients. A second Ctrl-C while the first is worked off can leave a client without a package; the same command repairs it. The script adds the five commands, keeps those that you changed, and links `~/.local/bin/mir`. |
| Way back | `bash install.sh back` takes away what was installed. The script of the release before goes back to that release. |

- Everything lies in `~/.local/share/mir-yoke`, or the packages in the folder that `MIR_CAPABILITY_HOME` names. Copies
  of `settings.json` and `config.toml` as they were, and the five commands of the release before, lie in its folder `backups`.
- One run at a time changes an account. A second one, `back` too, changes nothing, and says since when the other one works.
- After a kill or a power failure run the same command again: it says so in the plan and starts afresh. In the first five minutes it asks you
  to wait, because it cannot see whether the console still works.
- When a first installation fails, the last line says whether something is left, for example plugins that a client did not give back. The same
  command clears that and goes on, and `back` clears it as well.
- An account that got its packages in another way is refused. Renew it that way, or let the release
  [take its place](#in-place-of-an-earlier-mir-yoke).
- `bash install.sh profile <folder>` runs `plan` and `apply` of `mir init account` for a [profile](account-profile.md), with
  the same options and the same question.
- The skills are there from the next session on. The hooks run after you looked at them and trusted them in each client.
- An update that changes the hooks needs that again in Codex, on every system. Until then a new session of Codex
  [refuses every tool call](mir-init.md#when-codex-cannot-run-the-guard).

### In place of an earlier Mir Yoke

An account can have Mir Yoke from `mir capability sync` of an earlier version, or from a checkout that both clients name as
a marketplace. The script leaves it alone until you say `--replace`:

```bash
bash install.sh --replace
```

| Step | What happens |
| --- | --- |
| Plan | It names what stands there: the packages of each client with their version, the folder that they come from, its commit, and the projects that are enrolled there. |
| Yes | The old packages and their marketplace leave both clients, and the new ones come. Nothing is deleted or changed in the folder of the earlier installation, and no project is written. |
| A failure or Ctrl-C | The earlier installation comes back into both clients. What a client does not take back is named. |
| A kill or a power failure, at any step | The same command goes on, and `back` gives the earlier installation back. When `back` finds no installation of this script, the earlier one is in force already. |
| `bash install.sh back`, also after later updates | The packages, the marketplace and the record of the console are as they were before. The files of your projects stay as you have them now. |

- Close both clients first. Open a new session in each one afterwards, and trust the new hooks there. Until then Codex
  [refuses every tool call](mir-init.md#when-codex-cannot-run-the-guard), in every folder, and a session of it that stayed open can do so to its end.
  An open session of Claude Code refuses nothing, but its guard can be off until you start it again.
- After `back` Codex asks for the earlier hooks again if you had trusted the new ones, because it keeps one approval for each hook. Until you
  give it, these hooks do not run; those of 0.15.0 refuse nothing meanwhile. That is from the source of Codex 0.180.0; nobody has seen it in a session.
- Keep the earlier folder as long as you want the way back. When it is gone, the plan of `back` says that nothing comes back. When each client had a
  folder of its own, only the client whose folder is gone stays empty. A package that the folder does not have any more is named.
- After the replacement the `mir capability` of the earlier version refuses and changes nothing, because the clients hold other packages. After `back` it works again.
- An earlier checkout that has moved to another commit gives that version back, and `back` says so. Codex installs a
  package switched on: one that was off before is named, so that you can switch it off again.
- A package that Claude Code holds for one project alone (`--scope project` or `local`) leaves with the marketplace. The plan names it, and `back`
  installs it there again. When that project is gone, `back` names it and ends. The settings of the project are kept around each command of Claude
  Code that can change them, so what you or an open session writes into them in those seconds is lost: close both clients first.
  When a run is killed there and you change such a file before the next run, yours stays and the copy is named.
- A project that is not converted yet goes on with the hooks that it has of its own. The new packages see that and leave its jobs to it.
  `mir init guide <folder>` says what it needs, so you can [convert](mir-init.md) one project after the other.

### On Linux

- The programs need glibc 2.34 or newer: Ubuntu 22.04, Debian 12, RHEL 9 and what is newer. An older system, or one
  with musl such as Alpine, gets `the programs of <release> do not start on this system`, and nothing is written.
- Ubuntu puts `~/.local/bin` on the PATH at the next login, when that folder exists.
- Ubuntu gives new folders to the group of the account, too. The memory store takes such a folder only when the local
  account files show that nobody else is in that group and the folder has no access list. In any other folder that
  others can write, `mir memory` works as on a Mac: it reads and writes, but without its lock, so two writers do not see
  each other. Only `mir migrate up --existing-only --lock-root` refuses it.
- With a Git before 2.45, as Ubuntu 22.04 and 24.04 have it, one command cannot run in a project that is not set up yet:
  the bootstrap gate lets `git worktree add` pass only with `--no-lazy-fetch`, which such a Git does not know. A project that
  still registers `.claude/hooks/_lib/bootstrap-gate.sh` needs Git 2.45 for that whole gate.
- A file that you write by hand gets mode 0664 there. `mir` refuses such a `~/.local/state/mir/local-source.json`, the
  [record of local copies](../decisions/adr-80-release-runtime-isolation-and-adopter-ownership.md): give it mode 0644 with
  `chmod g-w`.

### In WSL

It is a Linux with homes of its own: install Git, both clients and Mir Yoke inside it, and nothing there changes Windows.

- WSL puts the programs of Windows on the PATH. The script refuses a `claude` or `codex` below `/mnt/<drive>`, because
  that client keeps its plugins in the home on Windows.
- Keep projects in the Linux file system. Below `/mnt/<drive>` every file can look open to everybody, and the memory store
  works there without its lock: two commands that write at the same time do not see each other.
- Without systemd there can be no `/etc/machine-id`. Then a failure of the guard leaves no record.

This part follows from the code. Nobody has tried it in WSL.

### On Windows

The same script runs in the Bash of Git for Windows, which the hooks of Claude Code need, too. In PowerShell:

```powershell
curl.exe -fsSLO https://github.com/youngjin39/mir-yoke/releases/latest/download/install.sh
& "$env:ProgramFiles\Git\bin\bash.exe" install.sh
```

| Git was installed | Its `bash.exe` |
| --- | --- |
| for the computer | `C:\Program Files\Git\bin\bash.exe` |
| for the account | `%LOCALAPPDATA%\Programs\Git\bin\bash.exe` |
| elsewhere | `(Get-Command git).Source` in PowerShell names `<Git>\cmd\git.exe`; the file is `<Git>\bin\bash.exe` |

- `C:\Windows\System32\bash.exe`, which a plain `bash` can start, is WSL: there the script installs for that Linux. The first
  line of the plan names the system and the home. So write the whole path of Git's `bash.exe`, for `--replace` and `back`, too:
  `& "$env:ProgramFiles\Git\bin\bash.exe" install.sh --replace`. The commands that the script shows have it already.
- The Codex hooks of a project of an earlier version call `bash`, and on such a computer that is WSL. An installation of the account does not
  change that; the conversion of the project does, because the hooks of the packages need no `bash` in Codex.
- The policy for PowerShell scripts does not matter, because no `.ps1` file runs.
- In place of the link in `~/.local/bin` the folder of the programs comes at the end of the PATH of your account. So `mir` is found in every new
  window, and so are the other programs that the plan names. When another `mir` is found first, the script names it. A PATH that would be longer than
  8,191 characters, or has an unusual kind, stays as it is, and the script shows the folder to add by hand.
- An update and `back` work while a program of Mir Yoke runs. Its file goes with a later update, or the script tells you which folder to delete.
  When something else cannot be removed, `back` names it and stops. Close what uses it and run `back` again: it finds the rest.
- When you close the window while the script works, the installation is cut off. Run the same command again.
- `mir bootstrap` refuses on Windows. [Connect a project](#7-the-first-project) with `mir init` instead.
- The [record of local copies](../decisions/adr-80-release-runtime-isolation-and-adopter-ownership.md) names files on the disk
  in place of a download. On macOS and Linux `mir` refuses one that belongs to somebody else or that others can write. On
  Windows nobody checks that. What it names is still compared with the pinned digests before it is used.
- The programs are not signed. Windows can ask before it starts them, and a company can forbid them.

### What was tried

On macOS: a release in a folder (`--from <folder>`), throwaway homes and stand-ins for both clients. On Ubuntu 24.04
(arm64): the same, and a release built there with the real Claude Code 2.1.358 and Codex 0.180.0, without a sign-in: plan,
installation, update and `back`, with what `plugin list` of both says after each. The programs started with the glibc of
Ubuntu 22.04. On x86-64 the tests with stand-ins ran, on a machine of GitHub; the release build checks which glibc
its programs need. Not tried on Linux: WSL, and a session of a signed-in client.

The published release 0.19.0 was downloaded, installed for the account and taken back with the lines of the README on machines of GitHub: macOS
on both processors, Ubuntu 22.04 (x86-64), Ubuntu 24.04 (arm64) and Windows, with the real clients, not signed in.

On Windows (x64) these tests ran on a machine of GitHub, with throwaway homes, stand-ins for both clients and `--trial`,
which leaves the PATH of the account alone and needs a USERPROFILE of its own there: plan, installation, update, `back`,
Ctrl-C, and a program that runs meanwhile. In the run of 2026-12-30 (commit `9ae667c8`) 33 tests passed, 16 for the other systems were skipped
and none failed. Among the 33 is the one that compares the whole home before and after. Some of the 16 have no twin for Windows, so nobody has seen
these there: an update that is stopped (a first installation was), a stop or a full disk while the five commands are written, a failed installation
whose way back fails, too, a `cmp` that is missing or fails, and programs that do not start. The tests for two runs at once, for what a failed installation
leaves and for a `back` that cannot remove everything are younger than that run.
The replacement of an earlier installation ran there on 2027-01-01 (commit `27753a65`) with the real Claude Code 2.1.358 and Codex 0.180.0. The
manager of 0.15.0 had put its packages into both. The plan, a failure in the middle with the way back, the replacement, the hooks of both versions as the
clients start them, and `back` passed. Of a checkout as the marketplace only the replacement and `back` were tried. It was a throwaway home
with `--trial` and a release in a folder.
On one real PC the published release 0.19.0 took the place of an earlier installation for the account itself on 2027-01-02, and projects of an earlier
Mir were converted with `mir init`. The hooks of both clients ran there by hand, as the clients start them. Not seen: a session of a signed-in client, and
what Windows says to a downloaded program without a signature when a person starts it from the desktop.
The MCP server itself answered there in tests; a test that also installs it as a program had not run there when this was written.

## 1. Look at the system

| System | Needed | What to expect |
| --- | --- | --- |
| macOS | Git, Claude Code, and Codex with plugin support | The first platform: releases are built, installed and proven here. |
| Linux | The same and curl, for the Linux user | A lane of its own, with its own homes, caches, trust and receipts. |
| WSL | As on Linux, inside WSL | [Another Linux](#in-wsl). It never uses the homes of Windows. |
| Windows | Git for Windows, Claude Code and Codex for Windows | [The same script](#on-windows), without WSL. |

Python 3.12 or newer, uv and Rust are needed only for the [commands by hand](#3-install-user-scope-capabilities-in-both-clis)
in section 3. Those were run on macOS alone.

Get the tools from their official installers and sign in to each one itself. Copy no credential into
Mir Yoke.

| What | macOS, Linux, WSL | Windows |
| --- | --- | --- |
| Instructions of Claude Code | `~/.claude/CLAUDE.md` | `$HOME\.claude\CLAUDE.md` |
| Settings of Claude Code | `~/.claude/settings.json` | `$HOME\.claude\settings.json` |
| Instructions of Codex | `~/.codex/AGENTS.md` | `$HOME\.codex\AGENTS.md` |
| Settings and MCP of Codex | `~/.codex/config.toml` | `$HOME\.codex\config.toml` |
| MCP of Claude Code | in its user configuration, written by its command line, not in `settings.json` | the same |

Look for `CLAUDE_CONFIG_DIR` and `CODEX_HOME` before you choose a path. Ask the owner for the reviewed
commit or tag of Mir Yoke, the homes, the place for caches, the selection of plugins and any MCP
binding. Do not infer them from another computer.

## 2. Show the plan, back up, get agreement

Before any install, registration or write, show the owner:

| Planned change | What must be shown |
| --- | --- |
| Tools, marketplace, plugins | The exact source commit, the packages, the scope and the targets. List existing providers and raw skills of the same name first. |
| Global instructions, settings, MCP | The values in force and the merged difference. Unrelated rules, policies and bindings stay. |
| Backup and way back | A local place for a copy of each file that exists and of each registration that a CLI manages. Secrets stay out of transcripts and repositories. A missing file is recorded as missing. |
| Commands for Claude Code | The files and the receipt that are written, apart from changes in a project. |

Write only after the owner agreed to this plan, and make the backups first. Stop at a collision or a
conflicting policy. When a check fails, restore only the approved changes that it concerns and keep the
evidence. For global instructions and settings, `mir-init account plan` makes this plan from the owner's own
[profile](account-profile.md), and `apply` makes the backup and gives the way back. The release brings
`mir-init`, so use it after section 3. A computer that already has repositories needs the
[inventory](global-plugin-migration.md#1-establish-the-host-inventory) before the first plugin.

## 3. Install user-scope capabilities in both CLIs

The [one command](#one-command) does this section. The steps below are for an account that a repository of its own
manages, on macOS, Linux or WSL. They start from a reviewed checkout of Mir Yoke at a fixed commit. On Windows use the
one command.

The capability manager pins the release, checks every program against
[the lock](../../.mir/capability-lock.json), places it in the capability home, and registers the
plugins at user scope in both CLIs. `<root>` is one repository that carries a capability configuration
and is approved for this. `sync` also writes the lock and the commands into that repository. An empty folder
is refused: `<root>` holds every path of `required_project_paths` in
[capability-sources.json](../../config/capability-sources.json), and its derivative script runs in `sync --apply`.
A copy of Mir Yoke can be `<root>` when its `.mir/capability-lock.json` is moved away first, because that is
the lock of the source and not of an installation. Its script needs Rust and, once,
`cargo fetch --locked` in `native/handoff-packet`.

Write the [approval of the exact bytes](global-plugin-migration.md#approve-the-exact-bytes) before the first
`sync`; without it the preview is refused, too.

```bash
uv run mir capability status --project-root '<root>' --json
uv run mir capability sync --project-root '<root>' --json
# after the review, the backups and the agreement:
uv run mir capability sync --project-root '<root>' --apply --json
```

The plugins can also be registered straight from the checkout, with the commands of the two CLIs. This
gives the skills. It gives no hook jobs and no `mir-init`, because the checkout holds no programs, and
it makes no receipt. Do not replace a managed install with it.

```bash
claude plugin marketplace add '<checkout>' --scope user
claude plugin install mir-core@mir-yoke --scope user
codex plugin marketplace add '<checkout>' --json
codex plugin add mir-core@mir-yoke --json
```

`mir-code` is for code, `mir-content` for knowledge and writing.
[capability-sources.json](../../config/capability-sources.json) has the selections. Do not copy a
common skill into `.claude/skills` or `.agents/skills`.

The lifecycle plugin registers its hooks itself. Do not paste them into settings. A project takes the
project jobs with its declaration. Do not register the same job locally and through the declaration.

### Commands for Claude Code

The one command brings them. Without it `scripts/install_user_runtime_agents.py` installs the common commands.
Mir Yoke has no common roles: a project owns its roles. On macOS, Linux and WSL, build the installer with Rust in a
clean checkout first and pin its bytes. The launcher ends with status 3 when the bytes differ from the pin, and
the installer refuses a checkout with changes, such as the lock that `sync` wrote.

```bash
(cd native/handoff-packet && cargo build --locked --release --bin user-runtime-install)
mkdir -p .mir/bin
cp native/handoff-packet/target/release/user-runtime-install .mir/bin/user-runtime-install
python3 - <<'PY'
import hashlib, json
from pathlib import Path
binary = Path('.mir/bin/user-runtime-install')
binary.with_suffix('.json').write_text(json.dumps({
    'path': binary.as_posix(), 'sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
}) + '\n')
PY
python3 scripts/install_user_runtime_agents.py \
  --claude-home "$HOME/.claude" --codex-home "$HOME/.codex"
```

The last command writes nothing and prints JSON. Repeat it with `--apply` after the review and the
backup. It refuses links and files that somebody else changed, removes only unchanged files that its
own receipt names, and keeps the rest. Codex reaches the same work through the skills.

## 4. Merge global rules and settings

An owner who has a [profile](account-profile.md) applies it here, with the plan shown and agreed first. What
stands on the computer stays, and what is missing is added. Without a profile, merge by hand:

| File or setting | What to do |
| --- | --- |
| `global-rules/CLAUDE.global.md` and `global-rules/AGENTS.global.md` | Optional. Review them and merge what fits into the instructions of each CLI, with the same intent in both ([guide](../../global-rules/README.md)). |
| Claude Code `enabledPlugins`, `extraKnownMarketplaces`; Codex `[marketplaces]`, `[plugins]` | Written by the install. Do not repeat them in a template of this repository. A profile may name them: an equal value stays as it is. |
| Codex `[features] hooks = true` | Merge this one key when the CLI needs it. Review and trust the plugin hooks in a fresh session. A switched-on feature is no proof that a hook ran. |
| Claude Code `hooks`, hook files of Codex | Do not copy a plugin hook into them. |
| `~/.mir/model-routing/sub-agent-policy.json` | Write nothing by hand. The first session of a declared project writes the defaults of the release when the file is missing. Name the file in the plan of section 2. A file that a person or the control plane wrote stays ([Global settings](mir-init.md#global-settings)). |
| Model, effort, approvals, permissions, sandbox, language, interface, storage | The owner's choice. This repository carries no maintainer value; the owner's own [profile](account-profile.md) carries the owner's values. Weaken no policy to pass the setup. |

## 5. MCP servers

Mir Yoke has one MCP server: the package `mir-mcp` with five read-only tools over stdio. It is chosen
apart from the other plugins and needs its own approval
([guide](global-plugin-migration.md#the-mcp-package)). Its registration is for the whole account; a
repository kind says for which projects the tools are on.

Every other server is the owner's choice. **Both CLIs must reach the same bindings.** Record the name,
the transport, the endpoint or the command, the names of the environment variables, the tools and the
way to sign in. The owner supplies the values. Credentials stay in the credential store of the CLI,
never in a repository or a transcript.

```bash
claude mcp add --scope user --transport http '<name>' '<url>'
codex mcp add '<name>' --url '<url>'
```

For a stdio server both CLIs take the same command after `--`:
`claude mcp add --scope user <name> -- <command> <args...>` and
`codex mcp add <name> -- <command> <args...>`.

The Memory Keeper is an optional supply of knowledge on the same computer, and Mir Yoke does not ship
it. Its file is `~/.mir/knowledge-supply.json`, or the one that `MIR_KNOWLEDGE_SUPPLY_CONFIG` names:

```json
{"memory_keeper":{"command":["<server>","<argument>"],"cwd":"<folder>","timeout_sec":30}}
```

Keep the file out of Git. The client starts and ends the server itself. Its answers are evidence, not
authority, and work goes on without them. See
[knowledge supply](../../plugins/mir-core/skills/ontology/references/knowledge-supply.md).

## 6. Restart and check

Open a fresh session of each CLI.

| Check in both CLIs | What counts |
| --- | --- |
| Instructions | The session knows the merged global rule and tells it from a project rule. |
| Plugins and skills | One enabled copy of each selected package, in Claude Code at user scope, and the session itself lists the skills. Files and a plugin list prove no discovery. |
| Hooks | The hook definition was reviewed and trusted, and the continuity line of `mir-lifecycle-hooks` was seen at the start of the session. |
| MCP, when chosen | The bindings are equal, both CLIs connect, and one approved read-only call answers. |

```bash
claude plugin list --json
codex plugin list --json
claude mcp list
codex mcp list --json
```

After the steps by hand of section 3, record the observations, too:
[Restart and prove activation](global-plugin-migration.md#4-restart-and-prove-activation).

## 7. The first project

It is the same on every system. In the folder of the project:

```bash
mir init guide .
```

It writes nothing, says which of [the three cases](three-cases.md) the folder is and what stops it, and prints the next
commands. On Windows any shell will do. A project needs no `setup.sh`, no `setup.ps1` and no `mir bootstrap`: those belong
to the older way, and on Windows they only refuse. Where no `mir` is on PATH, the program is `bin/mir-init`, on Windows
`bin\mir-init.exe`, in `active/plugins/mir-lifecycle-hooks/` below the capability home.

What a project meets on Windows says the [Windows guide](windows-wsl-reference-adaptation.md).

## For an agent that forms a project

- Find the system and read the target's contract before you change anything.
- Check instructions, settings, plugins, skills, hooks and MCP in both CLIs. Say what is missing.
- When the account layer is wanted and missing, propose the steps above with their difference and
  backups. Never install into a home folder silently.
- When the owner declines, say so and go on with the project under its own requirements.
