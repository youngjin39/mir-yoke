//! Named exemption for the captures of the Python reference that stay as they are: it has
//! none of the commands and options that came later, so its `mir memory` and `mir context`
//! texts do not name them. `current` gives the text of the console and leaves all else.
use serde_json::Value;

const LATER: [(&str, &str); 10] = [
    (
        "{insert,query,ingest-md,render,reconcile-missing,doctor,gc}",
        "{insert,inspect,replace,retire,query,ingest-md,render,reconcile-missing,doctor,gc,backfill-vec}",
    ),
    (
        "    insert              insert a minimal triple\n",
        "    insert              insert a minimal triple
    inspect             show one fact and where it came from
    replace             put a new value in the place of an active fact
    retire              end facts with a reason\n",
    ),
    (
        "    gc                  expire facts whose valid_to date has passed\n",
        "    gc                  expire facts whose valid_to date has passed
    backfill-vec        store a vector for every fact that a query can show\n",
    ),
    (
        "usage: mir memory query [-h] [--limit LIMIT] [--history] [--db DB] keyword\n",
        "usage: mir memory query [-h] [--limit LIMIT] [--history] [--db DB]
                        [--semantic | --hybrid]
                        keyword\n",
    ),
    (
        "  --history      include expired and superseded facts\n  --db DB\n",
        "  --history      include expired and superseded facts\n  --db DB
  --semantic     search the stored vectors
  --hybrid       merge the text search with the stored vectors\n",
    ),
    (
        "usage: mir context [-h] {pull,sync} ...\n",
        "usage: mir context [-h] {pull,sync,backfill-vectors} ...\n",
    ),
    (
        "(choose from pull, sync)",
        "(choose from pull, sync, backfill-vectors)",
    ),
    (
        "  {pull,sync}
    pull       ADR-53 D2: hybrid context retrieval
    sync       ADR-53 D2: scan all configured archives\n
options:
  -h, --help   show this help message and exit\n",
        "  {pull,sync,backfill-vectors}
    pull                ADR-53 D2: hybrid context retrieval
    sync                ADR-53 D2: scan all configured archives
    backfill-vectors    embed the chunks that have no vector\n
options:
  -h, --help            show this help message and exit\n",
    ),
    (
        "usage: mir context sync [-h] [--reindex-missing-vectors] [--db DB]
                        [--project-root PROJECT_ROOT]\n",
        "usage: mir context sync [-h] [--reindex-missing-vectors] [--db DB]
                        [--project-root PROJECT_ROOT] [--embed-batch-size N]
                        [--scan-approval FILE]\n",
    ),
    (
        "back to FTS-only\n  --db DB\n  --project-root PROJECT_ROOT\n",
        "back to FTS-only\n  --db DB\n  --project-root PROJECT_ROOT
  --embed-batch-size N  texts in one request (default: 32)
  --scan-approval FILE  apply a reviewed archive plan\n",
    ),
];

/// What the commands are for, in place of the numbers of old decisions. The captures of the
/// console itself were made before 2026-12-27 and need these too.
const PLAIN: [(&str, &str); 14] = [
    (
        "    pull                ADR-53 D2: hybrid context retrieval
    sync                ADR-53 D2: scan all configured archives\n",
        "    pull                find passages of the documents and facts of the project
    sync                renew the search index after documents were added or changed\n",
    ),
    (
        "usage: mir relations [-h] {query,bundle} ...

positional arguments:
  {query,bundle}\n",
        "usage: mir relations [-h] {query,bundle} ...

Reads the relations that a project declares in spec/graph.yaml or stores as facts.
A line of the graph: - [REQ-LOGIN, implemented_in, src/login.py], below `edges:`.

positional arguments:
  {query,bundle}
    query         one question about one anchor
    bundle        several questions about several anchors\n",
    ),
    (
        "positional arguments:
  anchor\n",
        "positional arguments:
  anchor                an id or file path that the graph names, such as REQ-LOGIN\n",
    ),
    (
        "positional arguments:
  anchors\n",
        "positional arguments:
  anchors               an id or file path that the graph names, such as REQ-LOGIN\n",
    ),
    (
        "  --purpose {implementation,impact,verification,dependencies}
  --root ROOT\n",
        "  --purpose {implementation,impact,verification,dependencies}
                        where it is implemented, what a change of it affects,
                        what verifies it, or what it depends on
  --root ROOT\n",
    ),
    (
        "    insert              insert a minimal triple\n",
        "    insert              store a fact: subject, predicate, object\n",
    ),
    (
        "FTS5 keyword search\n",
        "find facts by their words or the name of their subject\n",
    ),
    (
        "ADR-05 S1: ingest a whitelisted markdown file\n                        frontmatter\n",
        "store the front matter of a decision record as facts\n",
    ),
    (
        "P50-B: project DB contents into markdown (dry-run by\n                        default)\n",
        "write the stored facts as Markdown (a dry run unless\n                        asked otherwise)\n",
    ),
    (
        "B2-FOLLOWUP: expire active facts whose source doc no\n                        longer exists\n",
        "end active facts whose source document no longer exists\n",
    ),
    (
        "  query                 search query\n",
        "  query                 a question or words of the text that you look for\n",
    ),
    (
        "  --path TARGET_PATHS   repository-relative task target (repeatable)\n",
        "  --path TARGET_PATHS   what belongs to this path of the project; without a
                        Profile the rest comes after it (repeatable)\n",
    ),
    (
        "  --subject SUBJECT\n  --predicate PREDICATE\n  --object OBJ
  --consent {ephemeral,persistent}
  --method {authored,extracted,measured,inferred,imported}\n  --source SOURCE\n",
        "  --subject SUBJECT     whom or what the fact is about, a short name
  --predicate PREDICATE
                        what is said of it, for example uses_database
  --object OBJ          the value or the sentence
  --consent {ephemeral,persistent}
  --method {authored,extracted,measured,inferred,imported}
                        how the fact was reached
  --source SOURCE       where it comes from; only with --method\n",
    ),
    (
        "  --fact-id FACT_ID\n  --db DB\n",
        "  --fact-id FACT_ID  the number that a search shows; also as the only argument\n  --db DB\n",
    ),
];

/// The help of `mir policy` was its usage alone, which a wrong call still gets as an error.
const POLICY: &str =
    "usage: mir policy resolve --category CATEGORY [--repo-root PATH] [--format json|text]\n";
const POLICY_HELP: &str = "
Shows the model and the effort of the central routing for one kind of task.

  CATEGORY  narrow, unit, exploration, implementation, complex_logic, edge, architecture,
            security or final_review, a name below `routes` in the project's lock, or default;
            any other name is an error\n";

/// What the help of `mir memory query` says since it finds names and refuses limits.
const QUERY: [(&str, &str); 2] = [
    (
        "positional arguments:\n  keyword\n",
        "positional arguments:\n  keyword        words of a fact, or the name of its subject\n",
    ),
    (
        "  --limit LIMIT\n  --history      include",
        "  --limit LIMIT  1 to 1000 facts (default: 10)\n  --history      include",
    ),
];

/// What `mir memory insert` says since it takes the method of a fact and its source.
const INSERT: [(&str, &str); 2] = [
    (
        "                         OBJ [--consent {ephemeral,persistent}] [--db DB]\n",
        "                         OBJ [--consent {ephemeral,persistent}]
                         [--method {authored,extracted,measured,inferred,imported}]
                         [--source SOURCE] [--db DB]\n",
    ),
    (
        "  --object OBJ\n  --consent {ephemeral,persistent}\n  --db DB\n",
        "  --object OBJ\n  --consent {ephemeral,persistent}
  --method {authored,extracted,measured,inferred,imported}
  --source SOURCE\n  --db DB\n",
    ),
];

pub fn text(captured: &str) -> String {
    memory(&replaced(captured, &LATER))
}

/// For the captures that have all of `LATER` already.
pub fn memory(captured: &str) -> String {
    replaced(&replaced(&replaced(captured, &QUERY), &INSERT), &PLAIN)
}

/// The standard output that the console captured before its help used plain words.
#[allow(dead_code)]
pub fn stdout(captured: &str) -> String {
    if captured == POLICY {
        return format!("{POLICY}{POLICY_HELP}");
    }
    plain(captured)
}

/// The standard error, where a question without a declared relation got no advice before.
#[allow(dead_code)]
pub fn stderr(captured: &str) -> String {
    const ADVICE: [(&str, &str); 2] = [
        (
            "relations: unknown anchor\n",
            "relations: unknown anchor
relations: no declared relation names it; use the ordinary search\n",
        ),
        (
            "relations: anchor unavailable endpoint\n",
            "relations: anchor unavailable endpoint
relations: the project has no such file\n",
        ),
    ];
    replaced(captured, &ADVICE)
}

#[allow(dead_code)]
pub fn plain(captured: &str) -> String {
    replaced(captured, &PLAIN)
}

/// Each capture has the line ends of its platform.
fn replaced(captured: &str, pairs: &[(&str, &str)]) -> String {
    let mut text = captured.to_owned();
    for (old, new) in pairs {
        text = text.replace(old, new);
        text = text.replace(&old.replace('\n', "\r\n"), &new.replace('\n', "\r\n"));
    }
    text
}

// Each integration test includes only the helpers it needs.
#[allow(dead_code)]
pub fn current(captured: &Value) -> Value {
    match captured {
        Value::String(captured) => text(captured).into(),
        Value::Array(items) => items.iter().map(current).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (name.clone(), current(value)))
            .collect(),
        other => other.clone(),
    }
}
