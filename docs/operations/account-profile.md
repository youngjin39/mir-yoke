# The same global settings on every computer

`mir-init account` brings the global settings of Claude Code and Codex to another computer:
instructions, policies, settings, plugins, commands, own hooks, permission rules and models. The values
live in a **profile folder**, which its owner keeps in a private repository. Mir Yoke holds only the
program, the format and an example with neutral values,
[`templates/account-profile/`](../../templates/account-profile/).

The program carries no secret and no sign-in, starts neither client, installs no plugin and opens no
network connection. It writes only below `~/.claude`, `~/.codex`, `~/.mir` and its own state folder
`~/.local/state/mir`.

It was tried on macOS with throwaway home folders. The parts for Linux and Windows are tested there as
plans for these systems. Its tests also pass on a Windows machine of GitHub, with throwaway folders. Nobody has
applied a profile to a real account on Linux, WSL or Windows.

## Use it

```bash
mir-init account plan '<profile>'                       # writes nothing, ends with a digest
mir-init account apply '<profile>' --plan '<digest>'    # writes exactly that plan
mir-init account restore                                # lists the way back of the last apply
mir-init account restore --apply                        # goes that way
```

The console has the same command as `mir init account`. On a Mac `bash install.sh profile '<profile>'` of the
[release](new-machine-setup.md#one-command) shows the plan, asks and applies it in one go. A profile that switches on
`mir-mcp@mir-yoke` needs that package installed; by hand that is `mir capability sync --mcp --apply`.

Show the output of `plan` to the owner of the computer and wait for a yes before `apply`. `apply` makes
the plan again and refuses when the profile, an option or a file changed since then.

| Option of `plan` and `apply` | Meaning |
| --- | --- |
| `--host <name>` | This computer is the host `<name>` of the profile. A name that the profile does not know is refused. Pass it every time: without it the parts for that host go away again, and the plan says so. |
| `--value <name>=<text>` | The value of a placeholder, stronger than the profile. It is not stored, so pass it every time. |
| `--take <id>` | Replace this one unit, although a person wrote it, or remove one that is `left`. Can be repeated. |
| `--unlisted` | Only for `plan`: also list [what the profile misses](#keep-the-profile-true). |
| `--json` | One JSON object in place of the text. |

The home folders are those of the account: `CLAUDE_CONFIG_DIR` or `.claude`, `CODEX_HOME` or `.codex`, and
`.mir`. `HOME` is not read. The plan prints the folders first; read them, because an agent session can run
with another `CLAUDE_CONFIG_DIR`. For a trial, `--home <folder>` puts all of them, and the state folder,
below another folder. `--claude-home`, `--codex-home`, `--mir-home` and `--state-home` name them one by
one; without `--home` all four are needed.

Exit codes: 0 done, 1 a write failed and was undone, 2 a wrong call, 3 something was refused or, in a
restore, kept.

## What happens to settings that exist

A unit is a whole file, or one key of a settings file. What a person wrote stays, what is missing is added,
and what this program wrote and nobody changed since is renewed.

| State | Meaning | `apply` |
| --- | --- | --- |
| `add` | It is missing. | writes it |
| `renew` | It is exactly what the last apply wrote, and the profile has something newer. | writes it |
| `change` | A hook runs the same command, but with another matcher or time limit. | puts the profile's form in its place, also when a person wrote it |
| `yours` | It is there and different. | keeps it, except with `--take <id>` |
| `same` | It is equal. | writes nothing |
| `left` | An earlier apply wrote it and the profile no longer names it. | keeps it; `--take <id>` removes it |
| `skipped` | It is for another system or host. | writes nothing |
| `refused` | A link, unreadable, read-only, larger than 1 MiB or no valid document. | keeps it, applies the rest and ends with 3 |

- **Something that was equal before the first apply** was not written by this program. When the profile
  changes it later, it is `yours` once; `--take` hands it over.
- **Something that a person deleted** is missing, so it is added again. The plan says that it was removed.
- **Lists of `permissions`** get their missing entries at the end, and own entries stay. The same holds for
  each list that a settings entry names under `lists`. Every other list is one value, because a command line
  or an order must not be mixed.
- **Hooks** are compared by event, matcher and command. A missing one is added in a group of its own, and none
  is doubled. One with the same command that differs only in its matcher or time limit is `change`: the form of
  the profile replaces it, the other hooks of its group keep their matcher, and `restore` brings the old form
  back. When the same command stands there for several other matchers, nobody knows which one is meant: the new
  one is added, and the plan says so. A hook that differs in another detail is `yours` or `renew`. When the
  profile gives a hook a new command, the old hook is `left` and **both run** until it is removed. The plan shows
  the two lines together and names the exact `--take` that removes the old one in the same apply.
- **A `left` unit** is removed only with `--take`. In a list and in the hooks of an event the id ends in
  `#left<number>`, its place on the computer. A file is named by its home and path, such as
  `claude/policies/old.md`. A group, map, list or settings file that this program made goes with its last content;
  one of a person stays, also when it is empty, and so does a folder. A unit that was changed since the apply belongs
  to a person, and `--take` refuses it. It also refuses something in a TOML file that has a comment of a person.
- **A forgotten `--host`** makes no leftovers: what the host of an earlier apply still needs is `skipped`, stays, and
  cannot be taken.
- **The text of a settings file** keeps its order, comments, line ends and unknown keys. The result is read
  again before it is written and must mean what was planned.
- **The mode** of a file that exists stays. A `mode` in the profile is part of the unit.

No output shows a value, neither of the computer nor of the profile: a settings file can hold a secret. To see
a difference, open the two files.

## The way back

`apply` first writes `~/.local/state/mir/account-profile/backups/<UTC time>/`, closed to other accounts, with
a list of every file that it will write and either its former bytes or the note that it was missing. When a
write fails, the files before it are put back at once.

`restore` takes the last apply, or the backup that you name. It puts former files back, removes the ones that
were missing, and removes folders that the apply made and that are empty. A file that was changed since stays,
is listed as `changed since`, and goes back only with `--take <id>`. The id is that of the file or of the
settings entry without a key. A restore makes a backup, too. To go back more than one apply, restore the last
one first and then name the one before it.

The receipt `~/.local/state/mir/account-profile/receipt.json` holds a digest of each unit that was written.
Backups hold whole settings files. Nothing deletes them; do so by hand when you no longer need them.

## The profile folder

`profile.toml` names everything. An unknown key, a path that leaves the folder, a link, a file above 1 MiB and a
repeated id are refused.

```toml
schema = "mir.account-profile@1"

[[file]]
id = "claude-instructions"      # letters, digits, `.`, `_`, `-`; --take uses it
source = "files/CLAUDE.md"      # in the profile folder, UTF-8 text
to = "claude"                   # claude, codex or mir
path = "CLAUDE.md"              # below that home folder, always with /
systems = ["macos", "linux"]    # optional; without it on every system
hosts = ["workstation"]         # optional; only with --host workstation
mode = "0755"                   # optional: 0600, 0640, 0644, 0700, 0750, 0755
expand = true                   # optional: replace placeholders
host_sections = { "## Workstation" = ["workstation"] }

[[settings]]
id = "claude-settings"          # also systems and hosts, as above
source = "settings/claude.json"
to = "claude"
path = "settings.json"          # .json or .toml, like its sources
lists = ["sandbox.excludedCommands"]
[settings.system]
windows = "settings/claude.windows.json"
[settings.host]
workstation = "settings/claude.workstation.json"

[values]
language = "English"
[values.windows]
shell = "pwsh"
[host.workstation.values]
language = "French"

[[manual]]
id = "sign-in"
text = "Sign in to both clients."
systems = ["macos"]

[[not_carried]]
what = "trusted folders"
reason = "trust is given on the computer that it is for"
covers = ["claude-settings:hooks.Stop"]   # optional; see "Keep the profile true"
```

- **`host_sections`** leaves out a Markdown section, from its heading to the next one of the same or a higher
  level, except on the named hosts. The heading must stand in the file exactly once.
- **Variants** lie over the common file: first the system, then the host. Maps go down to their keys;
  everything else, also a list, is replaced. A variant cannot take a key away, so put into the common file only
  what holds everywhere.
- **Placeholders** are written `{{name}}`, in a file with `expand` and in every text of a settings file, but
  not in the name of a key. The host wins over the system, and the system over the common value. `{{home}}`,
  `{{claude_home}}` and `{{codex_home}}` are built in. One without a value is refused by name.
- **`settings.json` of Claude Code and `config.toml` of Codex** must be `[[settings]]`, never `[[file]]`.
- **Trust is not carried.** A Codex `config.toml` with `projects` or `hooks` is refused, and the program does
  not touch these tables on the computer. Own hooks of Codex go into `hooks.json`.
- **Plugins** are settings: `enabledPlugins` and `extraKnownMarketplaces` of Claude Code, `[plugins]` and
  `[marketplaces]` of Codex. The commands that install them are a `[[manual]]` step.
- **MCP servers of Claude Code** are in a file that also holds the sign-in, and that file is refused. Make the
  `claude mcp add` commands a `[[manual]]` step.

### Credentials

The whole folder is read, also files that nothing names. It is refused when it holds

- a file name such as `.credentials.json`, `auth.json`, `*.env`, `*.pem` or `*.key`;
- a key that ends in token, secret, password, api key, authorization or a similar word and has a value of its
  own. A placeholder may stand there when its value comes only from `--value`, and so may `${NAME}`, which the
  client reads from its environment;
- a text with a known form: a private key, a key of a common service, a webhook address, an address with a
  password.

The refusal names the file and the key or the line, never the value. This is a net for mistakes. It does not
prove that a profile is clean, so read what you commit, and keep the repository private.

## Linux, WSL and Windows

| System | What differs |
| --- | --- |
| Linux | A Linux user has homes of its own. Put what is only right on macOS, such as programs in a hook, into a variant or behind `systems`. |
| WSL | It counts as `linux`, with its own homes, receipt and backups. It shares nothing with Windows. |
| Windows | The home is that of `USERPROFILE`. There are no modes. The built-in placeholders use `/`, which Windows reads and which no shell or JSON text changes. A hook that is a POSIX script needs a Windows form or `systems = ["macos", "linux"]`. |

A text file with CRLF counts as equal to one with LF and keeps CRLF when it is renewed. A new file gets LF.

## Build a first profile

1. Make a private repository and copy `templates/account-profile/` into it.
2. Copy the instructions, policies, commands and hooks of the first computer into `files/`, and name each one.
   Replace the home folder in them by `{{home}}` or `{{claude_home}}` and set `expand`.
3. Write `settings/` anew from the keys that you want everywhere. Do not copy a settings file as it is: it can
   hold secrets, trust and paths of one computer.
4. Move what one computer needs into `hosts`, `host_sections` or a host variant, and what one system needs into
   a system variant.
5. Name under `[[manual]]` what a person does alone, and under `[[not_carried]]` what stays, with the reason.
6. Plan it for an empty folder, then for the first computer:

   ```bash
   mir-init account plan '<profile>' --home '<an empty folder>'
   mir-init account plan '<profile>' --host '<name>'
   ```

   On the first computer nearly everything should be `same`. Each `yours` is a difference between your profile
   and the settings that you really use.
7. Add `--unlisted` to the second plan. It lists what this computer has and the profile does not name, so nothing is
   forgotten. Take each line into the profile, or name it under `[[not_carried]]` with the reason.
8. Commit the profile. On the other computer, clone it and go on with [Use it](#use-it).

## Keep the profile true

Settings change on the first computer, and the profile does not notice. Run this there from time to time:

```bash
mir-init account plan '<profile>' --host '<name>' --unlisted
```

`yours` shows what differs from the profile. `unlisted` shows what stands on the computer and in no unit for it:

| Id | What it is |
| --- | --- |
| `claude-settings:env.EDITOR` | A key of a settings file that the profile names. |
| `claude-settings:permissions.allow` | A list that is merged by entry, with the number of entries that the profile lacks. |
| `claude-settings:hooks.Stop#note.sh` | A hook, by its event and the file name of its script. Without a script it ends at the event. |
| `claude/policies/old.md` | Another file in a folder that gets a whole file from the profile. Folders inside it are not searched. |

It never shows a value or a command. It does not search the home folders themselves, because they hold sign-ins
and sessions, nor the tables `projects` and `hooks` of a Codex `config.toml`, which hold trust. It is no unit:
nothing can be taken, and the digest and the exit code stay the same.

What is known and stays on the computer goes into `covers` of a `[[not_carried]]` entry, so that it does not show
again; the plan then only gives the number. An id covers itself and everything below it, in whole parts:
`claude-settings`, `claude-settings:hooks` and `claude/policies` are ids, too, and `claude/pol` covers nothing. An
id that matches nothing on this computer is no error.
