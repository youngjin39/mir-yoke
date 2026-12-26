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
    replaced(&replaced(captured, &QUERY), &INSERT)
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
