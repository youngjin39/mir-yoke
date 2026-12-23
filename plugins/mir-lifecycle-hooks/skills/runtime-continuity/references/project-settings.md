# Project settings

Use this when a person asks for a harness behaviour in this repository ("I want X here").
The catalogue `references/settings-catalog.json` of this skill ships with the installed plugin
release. It lists each setting, its values and default, the file that holds it (`files`) and
its class (`agent`). Plugins and skills are installed at account scope. Which plugins are on
in this repository follows its kind and is written by `mir-init`; it is not a catalogue row.

| Class | What you do |
|---|---|
| `apply` | Write the change the person asked for. |
| `confirm` | Show the exact line, and write it only after the person says yes. |
| `never` | Do not write it. Append one request line and tell the person. |

A setting that switches a check off is `confirm`. The guard exception and removing or
downgrading a deny-list row are `never`.

`apply` without a catalogue row: `plan_cursor.section` in `harness/project-policy.json`, the section of `tasks/plan.md`
that `mir loop` reads. It is `first` (default) or `first_open`, the first one with an open step.

## Steps

1. Match the request to catalogue `id`s. Read each row's effect, values and default.
2. For `apply` and `confirm`, edit only the file that `files` names, in this repository, and
   show the line before and after. Edit an existing declaration directly. After an `except`
   change, tell the person to re-run `mir-init plan` to check for duplicate delivery. Check a
   new deny-list `pattern` as a POSIX ERE first: a bad pattern blocks every guarded call.
3. For no match, or for `never`, append one request line and tell the person what you
   recorded. Do not write a local hook, script, skill or copy of a central job instead.
4. Work only in this repository's files and send no messages. If a guard refuses the write,
   report it to the person.

## Request line

`harness/requests.jsonl` holds one JSON object per line: UTF-8, LF line endings, at most 64 KiB.

```json
{"v":1,"id":"2026-12-11-weekly-audit-summary","kind":"extend","want":"a weekly summary of stop-audit findings","nearest":"job:stop-audit","gap":"stop-audit reports one session at a time"}
```

- `v`: the record version, `1`.
- `id`: the date and a short slug, unique in the file.
- `kind`: `reduce`, `improve` or `extend`.
- `want`: the person's words, at most 500 characters.
- `nearest`: the closest catalogue `id`, or `null`.
- `gap`: what the nearest setting does not do, at most 300 characters.
- `by`: `agent` for a problem that you met yourself. Leave it out for a person's request.

Commit the file in this repository's usual flow. The control plane reads it and answers with
a prompt to this repository or a later plugin release. Remove a line once it is applied or declined.

## A problem that you met yourself

You may also record a problem that you met while working here, without being asked: a central
hook that blocked wrongly, a rule that nobody needs, or a failure that repeats. Append one
request line with `"by":"agent"`. In that line, `want` is the change that would remove the
problem and `gap` is what happened, in one sentence.

- Write one line per problem. Read the file first and never use an `id` twice.
- Write no secret, no file content and no command output.
- This is optional. It does not delay the task and is no reason to work around a check.
