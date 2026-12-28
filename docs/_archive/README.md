# Archive

This tree holds texts and programs that govern nothing any more. The rest of the repository says what is
in force. A session does not carry out a procedure that it finds here.

## Folders

| Folder | Content |
|---|---|
| `decisions/` | replaced and merged decision records, and the longer former texts of records in force |
| `harness-engineering/`, `history/`, `governance/` | documents of the phases and of the centralization period |
| `front/`, `operations/`, `architecture/`, `native/` | former texts of the front documents and guides |
| `patterns/`, `examples/`, `reference-templates/`, `bluebricks/`, `templates/` | patterns, examples and schemas that nothing reads |
| `ai-harness/` | old rule texts for sessions; the deny list stayed in `.ai-harness/` |
| `tasks/` | finished work records |
| `scripts/`, `config/` | programs and settings without a user |
| `skills/` | skills and reference pages that left the plugins when the common skills were shortened, under their former paths |
| `before-mir-central/` | programs, tests and the old specification that left while Mir Yoke became the builder of Mir Central, under their former paths |

## Rules

- **Ledger.** [INDEX.md](INDEX.md) has one row for each move, and rows are only added. A row can name a
  folder. "(former body)" means that the file at the original path lives on with a new text.
- **Names.** A document gets `-historical` at the end of its name. The former text of a document that
  lives on also gets the date of the change. Programs, settings and folders that moved as a whole keep
  their names.
- **Bytes.** An archived file keeps its content, so its links can point to places that have moved. The
  ledger says where a path went.
- **Private text.** `<message id>` or `<id>` stands in place of a message number, and `a private project` or
  `<project>` in place of the name of a private project. This is the one change that an archived file gets.
- **No pointer stays behind.** The ledger and the [decision index](../decisions/INDEX.md) lead from an old
  name to its place.
- **Deletion.** A file leaves this tree only by a list that the owner approved. A row with `deleted` as its
  destination names a file or a folder that is gone; the Git history holds it.
- **Status.** A decision keeps the status that it had: `superseded` when a later decision replaced it,
  `archived` when it ended without a successor. A record that was merged can still say `accepted`. The
  decision index has the last word.
- **Requirement numbers.** `before-mir-central/spec/` holds the specification of August 2026; ADR-83
  replaced it. A comment such as `@spec CR-001` in code or a test names an entry of it. Such a number is
  never given to anything else.
- **Delivery.** `config/template-assets.json` classifies this tree as `historical`. No install and no
  project receives it.

A new document never starts here.

## Centralization decisions

Mir Yoke once carried fleet concepts that are not part of its product (ADR-78). Their records are
history, not operating instructions, release gates or permission grants:

- ADR-26: rollout and share pipeline
- ADR-27: back-propagation
- ADR-48: central fleet management and direct apply
- ADR-52: fleet administration and writes across repositories
- ADR-54: fleet parity manifest anchored to the template

The phase and application documents under `harness-engineering/` belong to the same period. Git
history is the source for removed programs.
