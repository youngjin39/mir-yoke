# Role mirror ownership

The generator owns role mirrors one file at a time. It leaves unrelated real
subdirectories untouched. Selection is validated before publication.

`.codex-sync/agent-receipts.json` records reprojection admission or an empty-string
refusal. It does not authorize deletion. `.codex-sync/role-ownership.json` is a
tracked version-1 cleanup grant with `schema`, `entries`, and per-target `source`,
`sha256`, `mode`, and `cleanup: "source-absent"` fields. Grants cover direct
`.codex/agents/*.toml` files rendered from selected direct `.claude/agents/*.md`
sources. Custom catalog sources remain renderable without cleanup grants.

Deletion requires a valid grant, the same source mapping in the old manifest,
source absence after complete selection validation, no preserve exclusion, and
matching live bytes and mode. Legacy, edited, foreign, and missing-manifest
orphans remain unchanged and are named. Markdown deletion has separate authority.
A successful publication or exact identity admission can issue a grant. A refusal
cannot. Interrupted or inconsistent evidence keeps a file rather than proving it.

`--check` uses the same plan and names owned removals by exact path. It exits 1
for owned drift and writes nothing inside the inspected project. The first write
adds both records. A project that has neither exits 0 while nothing else differs
and every live mirror that is not preserved equals its rendering. Reviewer-only
composition remains keep-only and issues no sync records. Preserved role and
sync subtrees remain untouched. External output must be fresh and empty.

The copied Python generator retains its portable write path. Selected native
routes do not fall back to Python mutation. The arbitrary-writer final interval
remains an inherited limit; no concurrent arbitrary-writer guarantee is added.
