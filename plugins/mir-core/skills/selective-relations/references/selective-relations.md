# The portable reader

| Question | Purpose | Meaning |
| --- | --- | --- |
| Where is this requirement implemented? | `implementation` | Implementation locators |
| Which checks substantiate it? | `verification` | Verification locators |
| What does this component depend on? | `dependencies` | Forward `depends_on` relations |
| Which declared consumers could be affected? | `impact` | Downstream relations, only on explicit request |

```yaml
# spec/graph.yaml
edges:
  - [REQ-LOGIN, realized_by, MOD-AUTH]
  - [MOD-AUTH, implemented_in, src/auth/login.py]
  - [REQ-LOGIN, verified_by, tests/test_login.py]
  - [MOD-AUTH, depends_on, MOD-TOKEN]
  - [MOD-TOKEN, implemented_in, src/auth/token_store.py]
```

```bash
"$MIR_SRR_PROVIDER" relations query REQ-LOGIN --purpose implementation --root "$MIR_SRR_ROOT"
"$MIR_SRR_PROVIDER" relations bundle REQ-LOGIN --purpose implementation --purpose verification --root "$MIR_SRR_ROOT"
"$MIR_SRR_PROVIDER" relations query MOD-AUTH --purpose dependencies --root "$MIR_SRR_ROOT" --depth 1
"$MIR_SRR_PROVIDER" relations query REQ-LOGIN --purpose implementation --root "$MIR_SRR_ROOT" --graph relations/declared.yaml
```

- **Source.** The reader takes `spec/graph.yaml` below the explicit root, or a repository-relative `--graph`. It
  checks that locators stay below the root, refuses protected paths, and writes nothing.
- **Depth.** Without `--depth` it is 1 for `dependencies` and 3 for the others, also inside a bundle. An explicit
  value applies to every requested purpose.
- **Size.** The default is 16 edges and 6000 bytes; the ceilings are depth 4, 64 edges and 16000 bytes.
- **Time.** The graph is read as it stands. The reader does not filter superseded, proposed or time-scoped
  facts. Use an approved current view for a claim about now, and a native adapter for history. Keep the graph
  path, hash and edge locator with a conclusion.
- **Fallback.** Without a graph, `query` reports an error, and a bundle that qualifies returns `route=search`: a hint, no
  search was done. Joins over several anchors and graph-wide discovery also need ordinary search.

## Which relations are worth keeping

Only on a task that maintains them. Keep a relation when it answers a question that comes back, has a type and
direction, and points at an authoritative source with an owner who updates it. Do not turn `mentions` or `imports`
into `depends_on`, and do not store links between everything that looks alike. A model that extracts a relation
proposes a candidate with its source span, and similarity only suggests where to look; neither is a fact until the
repository's own rule has checked it. When a source changes, disappears or is superseded, its relations stay out of
current answers until they are checked again. Use the repository's existing writer and schema.
