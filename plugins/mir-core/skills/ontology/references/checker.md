# Ontology checker and external context

## Commands

With the account console `mir`:

```sh
mir ontology mapping
mir ontology mapping --json
mir ontology impact --git-diff HEAD --strict
mir ontology lookup "current artifact identity" --limit 3
```

The console takes the project around the current folder and the contract of its release;
`--repo` and `--contract` name others. The repository that supplies the contract is checked
against its own file. Without the console, run the installed checker from the project root; put the folder of
this skill into the first line:

```sh
skill="/absolute/path/of/the/ontology/skill"
python3 "$skill"/scripts/ontology_check.py contract
python3 "$skill"/scripts/ontology_check.py mapping --repo .
python3 "$skill"/scripts/ontology_check.py mapping --repo . --json
python3 "$skill"/scripts/ontology_check.py impact --repo . --git-diff HEAD --strict
python3 "$skill"/scripts/ontology_check.py lookup --repo . "current artifact identity" --limit 3
```

The default contract is the sibling `references/common-contract.json`; `--contract PATH`
selects another owner-provided distribution explicitly. The checker reads files and writes nothing.
Prefer `path#symbol` refs: every anchor must resolve to a declaration, test name, heading or key.
Use line refs only for content without a symbol. Mapping preserves 1.x line compatibility with an
informational count; strict Git impact rejects line refs into changed files and requires re-anchoring.

## Results

Each text finding is `ERROR|WARN <json-pointer>: message`, followed by counts and versions.
JSON reports `ok`, `errors`, `warnings`, `contract_version` and `mapping_version`; findings carry
`pointer` and `message`. Exit 0 means no errors (warnings may remain), 1 means invalid records,
and 2 means a usage or IO problem. An E10 version mismatch is an error; a differing optional
contract hash is a warning. Report warnings and scope rather than presenting them as resolved.

For mappings validated against 1.1.0 or newer, common relation entries require `from`/`to`
common concept IDs (arrays or `"*"`) permitted by the contract's endpoints. Legacy 1.0.0 mappings
retain their endpoint behavior. This is structural validation; review actual domain meaning too.

Wire `impact` into the repository's existing verify path after edits: review affected entries,
run the selected **checks to run** using the repository's own runner, repair **stale refs**, then
run `mapping` when prompted to **re-validate**. `--paths path ...` selects explicit changes;
`--git-diff [BASE]` defaults to `HEAD` and includes staged and unstaged changes. It never executes
checks or scans the repository tree. Normal selection exits 0; `--strict` exits 1 for stale refs
or invalid mappings; usage/IO failures exit 2. `--json` provides bounded machine-readable reports.
Covered error-case checks are selected when their file changes or their ref shares a source path
with an affected entry. An affected `domain.invariants` entry also selects its optional declared
`check`; duplicate refs collapse. Affected invariants without a check appear under
`undeclared_check_links` (text: **undeclared check links**). Selection never infers missing test
links or proves executed verification (E04).

`lookup` supplies up to three term-matching questions, concepts and domain entries with evidence
refs and the declared contract id/version. Use `--limit N` to change the bound or `--json` for
scripts. It reads the map without dumping it and requires no Harness CLI.

## External context

```sh
mir ontology mk query "bounded question" --k 3 --soft
```

Without the console, from the project root: `python3 <folder of this skill>/scripts/mk_query.py --repo . --soft query "bounded question" --k 3`.

It reads host-local configuration, initializes an on-demand MCP stdio child, calls
`federation_serve`, prints the ContextPack JSON, then terminates and reaps the child. No resident
server or database access is needed in the consumer. `--soft` makes unavailable or empty supply
exit 0 so local work remains independent (E09); otherwise those outcomes exit 2.
