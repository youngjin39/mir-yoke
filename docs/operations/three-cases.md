# Which case is my repository in, and what do I do

Mir Yoke knows three cases: a new project, a project with content, and a project that an earlier
Mir Yoke set up. Ask the program first. It reads the folder and writes nothing:

```bash
mir-init guide <target>
```

It says which case the folder is in, what is there, what stops an update and what to do next, with
the commands for your folder. `mir-init` is `bin/mir-init` in the installed `mir-lifecycle-hooks`
plugin. If it is missing, do the [account install](new-machine-setup.md) first.

Three rules hold in every case:

- `apply` does exactly what `mir-init plan <target>` lists. It works only at the root of a Git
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
- *Only the connection*: `git init <target>`, then `mir-init apply <target>`.

**What is written.** `harness/project-hooks.json`, which says that the project takes its jobs from the
account, and `.gitignore` with the line `.mir/`. A local receipt goes to `.mir/`, which Git ignores.

**What stays yours.** Everything else. The connection alone gives the agent no brief and no rules.

**Check.** `mir-init plan <target>` prints `conversion: converted`. Commit, and start a new session in
each client.

**Undo.** Delete the two files and `.mir/bootstrap-receipt.json`.

**Then an agent** writes the first `CLAUDE.md` and `AGENTS.md`, if you took only the connection.

## Case 2: a project with content (`existing`)

**What you have.** Files of your own and no record of Mir Yoke.

**What you run.** `mir-init plan <target>`, read what it lists, then `mir-init apply <target>`.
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

**What to expect.** In a trial with the harness files of twelve real projects of an earlier release,
three could be updated at once or with `--except pre-tool-use`. Nine were refused, because the project
had changed its Mir copies. A refusal writes nothing. `mir-init` cannot know whether a change matters, so
it asks you.

**What you run.** The commands of case 2. When the guide lists something under "What stops it", solve
that first and run the guide again. There is no option that overwrites changed copies. By hand:

1. Compare each named copy with the version that came with Mir Yoke, for example in the Git history of
   the project. Save what you need of the change.
2. Without the file `harness/project-agent-kit.json`, choose for each job:
   - *Take the shared version.* Delete the script, and delete the commands that call it in
     `.claude/settings.json`, `.claude/settings.local.json` and `.codex/hooks.json`.
   - *Keep yours.* Add `--except <job>`; at least one of the nine plugin jobs must come from the account.
     `--except pre-tool-use` keeps the project's own guard. A person should decide that, because
     the shared guard then does not protect the project, and it gets no receipt.
3. With that file, delete the changed copy. Replace `scripts/mir.sh` with the
   [wrapper of the account](../../recipes/project-agent-kit/central/scripts/mir.sh) instead of deleting
   it; that works only where the account has the `mir` console. To keep your own compact scripts, or your
   own `scripts/mir.sh` with them, take
   [another route](mir-init.md#a-kit-project-that-keeps-its-compact-scripts).
4. Change each line that a `reference` names, even a comment, so that no script calls a file that goes.

Do these steps and `apply` in one go: a deleted job runs again only after `apply`.

**What is written.** The declaration, and in a project with that file also its new form and the new
`scripts/mir.sh`. The copies and their hook commands go. `mir-init plan` lists every file.

**What stays yours.** The same as in case 2, and every job that you kept with `--except`.

**Check and undo.** As in case 2. If the project has `config/bootstrap-adoption.json` and takes the shared
guard, delete that file after the update and run `apply` once more; it must print `receipt: issued`.

**Then an agent** does the same as in case 2, and corrects documents that still name the old copies; the
`note:` lines of the plan say where.

## Afterwards

When nothing is left to do, a later release needs no step in the project: update the computer and
start a new session. When the folder is `blocked`, the guide says why. The
[reference of `mir-init`](mir-init.md) explains every option, code and note.
