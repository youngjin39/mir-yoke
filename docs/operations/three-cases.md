# Which case is my repository in, and what do I do

Mir Yoke knows three cases: a new project, a project with content, and a project that an earlier
Mir Yoke set up. Ask the program first. It reads the folder and writes nothing:

```bash
mir init guide <target>
```

It says which case the folder is in, what is there, what stops an update and what to do next, with
the commands for your folder. `mir init`
is the same program under the console that stands on PATH. `mir-init` itself is
`bin/mir-init` in the installed `mir-lifecycle-hooks` plugin, `bin\mir-init.exe` on Windows. If it is missing, do the [account install](new-machine-setup.md) first.

Three rules hold in every case:

- `apply` does exactly what `mir init plan <target>` lists. It works only at the root of a Git
  repository, and it never commits.
- Your brief, your rules and your code stay yours. `apply` writes no `CLAUDE.md` and no `AGENTS.md`.
- Commit your work before `apply`. Git is the way back.

## Case 1: a new project (`empty`)

**What you have.** An empty folder, with or without `.git`.

**What you run.** Decide first how much you want.

- *A full foundation*: a brief, one contract for both clients, memory, a reviewer, checks and a
  first commit. An agent writes it. Open an empty folder without `.git` with Claude Code or Codex and
  send [the prompt of the recipe](../../recipes/project-agent-kit/prompt.txt) with the purpose of
  your project. Do this before `apply`, because the
  [recipe](../../recipes/project-agent-kit/README.md) wants an empty folder. Then run the guide again.
- *Only the connection*: `git init <target>`, then `mir init apply <target>`.

**What is written.** `harness/project-hooks.json`, which says that the project takes its jobs from the
account, and `.gitignore` with the line `.mir/`. A local receipt goes to `.mir/`, which Git ignores.

**What stays yours.** Everything else. The connection alone gives the agent no brief and no rules.

**Check.** `mir init plan <target>` prints `conversion: converted`. Commit, and start a new session in
each client.

**Undo.** Delete the two files and `.mir/bootstrap-receipt.json`.

**Then an agent** writes the first `CLAUDE.md` and `AGENTS.md`, if you took only the connection.

## Case 2: a project with content (`existing`)

**What you have.** Files of your own and no record of Mir Yoke.

**What you run.** `mir init plan <target>`, read what it lists, then `mir init apply <target>`.
When the guide names something under "What stops it", solve it first, as in case 3.

**What is written.** The same two files as in case 1; an existing `.gitignore` is not changed. Where
the project holds unchanged copies of Mir scripts, `apply` also deletes those and their hook commands.

**What stays yours.** All instructions, skills, agents, commands, permission rules, MCP servers, own
hooks and the memory. To keep a whole job for the project, add `--except <job>` to `plan` and `apply`;
the [reference](mir-init.md#keeping-a-job-under-project-control) names the jobs.

**Check.** As in case 1. Your own hooks still run beside the shared ones.

**Undo.** Before a commit, `git restore .` in the project brings back changed and deleted files; then
delete the new files. After a commit, `git revert` it. Delete `.mir/bootstrap-receipt.json`, too.

**Then an agent** tidies what `apply` leaves alone. The guide marks what it can see with `decide`:

- rules that `CLAUDE.md`, `AGENTS.md` and the shared skills repeat;
- a `model` or an effort in the settings, which fixes the value for this project;
- a hook of your own that does the same as a job of the account;
- a missing `AGENTS.md` or `CLAUDE.md`, without which one client finds no instructions.

When work lies on several branches or work trees, bring it together first:
[preservation-first reconciliation](preservation-first-reconciliation.md).

## Case 3: a project from an earlier Mir Yoke (`adopted`)

**What you have.** A record of Mir Yoke and usually copies of its scripts in `.claude/hooks/` and
`scripts/`. An update removes the copies, because the account now delivers these jobs.

**What to expect.** The project usually changed some copies, and the plain plan refuses each of them. A refusal
writes nothing. The option `--renew` takes the changed copies out as well, after a backup. In a trial with copies
of the harness files of twelve real projects of an earlier release:

- two needed no renewal and one was renewed at once;
- nine first needed a repair of lines in their own scripts that name a Mir file: 45 lines in 18 files. One of
  them also has a generated hook file, whose source a person edits;
- after that all twelve said `conversion: converted`, and every own hook, permission rule and other setting was
  as before. The scripts of the projects were not run.

**What you run.** The guide names the lines and prints these commands for the project:

1. Commit. Then change each line that a `reference` names, even a comment, so that no script calls a file
   that goes. All such lines are listed at once.
2. `mir init plan <target> --renew` is the preview. It writes nothing. It lists every file, says in plain
   words what the project had changed, and ends with a value, `renew-plan:`.
3. The person who decides about the project agrees to that preview.
4. `mir init apply <target> --renew --renew-plan <sha256>` does exactly that and nothing when anything
   changed in between.

To keep a job, add `--except <job>` to each command; at least one of the nine plugin jobs must come from the
account. `--except pre-tool-use` keeps the project's own guard. A person should decide that, because the shared
guard then does not protect the project, and it gets no receipt.

**The other way, by hand.** The guide says it under each group: save what you need of a changed copy, delete it
and the commands that call it, then run `plan` and `apply` as in case 2, all in one go: a deleted job runs again
only after `apply`. In a project with `harness/project-agent-kit.json`, replace `scripts/mir.sh` with the
[wrapper of the account](../../recipes/project-agent-kit/central/scripts/mir.sh) instead of deleting it. To keep
its compact scripts, take [another route](mir-init.md#a-kit-project-that-keeps-its-compact-scripts).

**What is written.** The declaration, and in a project with that file also its new form and `scripts/mir.sh`. The
copies and their hook commands go. A renewal first copies each file that it deletes or rewrites to
`.mir/renewed/<UTC time>/`, which Git does not see.

**What stays yours.** The same as in case 2, and every job that you kept with `--except`.

**Check and undo.** As in case 2; the backup also holds the files as they were. If the project has
`config/bootstrap-adoption.json` and takes the shared guard, delete that file after the update and run
`mir init apply <target>` once more; it must print `receipt: issued`.

**Then an agent** does the same as in case 2 and reads the backup: what a changed file did for this project
alone goes into `harness/project-policy.json`, into a hook of the project's own, or nowhere. It also corrects
documents that still name the old copies; the `note:` lines of the plan say where.

## Afterwards

When nothing is left to do, a later release needs no step in the project: update the computer and
start a new session. When the folder is `blocked`, the guide says why.

After large work, 10 changed files or more, a session goes on once before its end and checks the changed files
against documents, memory and declared checks. It never blocks. A project sets its own number or turns it off in
[`harness/project-policy.json`](mir-init.md#a-projects-own-values).

The global settings of the computer are another matter: [the same settings on every computer](account-profile.md).

The [reference of `mir-init`](mir-init.md) explains every option, code and note.
