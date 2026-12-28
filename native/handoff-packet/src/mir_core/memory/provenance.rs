//! How a fact was reached, and the rule that an automatic fact never ends a stated one.
//! The method and the reference stand in the metadata of the content item that the fact
//! points at. The words are those of the common ontology contract.
use super::{distill, sanitize};
use crate::mir_core::audit_log::now_iso;
use rusqlite::{Connection, Result, params};
use std::time::SystemTime;

pub const METHODS: [&str; 5] = ["authored", "extracted", "measured", "inferred", "imported"];

/// By these methods nobody stated the fact and nothing measured it.
pub fn is_automatic(method: &str) -> bool {
    matches!(method, "extracted" | "inferred" | "imported")
}

macro_rules! method {
    () => {
        "(SELECT CASE json_valid(CAST(c.metadata_json AS TEXT))
            WHEN 1 THEN json_extract(CAST(c.metadata_json AS TEXT), '$.method') END
          FROM content_items c WHERE c.id = f.created_from
            AND c.source NOT IN ('self_ingest_md', 'native_memory_md'))"
    };
}

/// The method of the fact `f` as an SQL expression, else NULL. A Markdown file states its
/// facts whatever its metadata holds.
pub(crate) const METHOD: &str = method!();

/// The same, but only the method of an automatic fact.
pub(crate) const AUTOMATIC: &str = concat!(
    "(SELECT method FROM (SELECT ",
    method!(),
    " AS method) WHERE method IN ('extracted', 'inferred', 'imported'))"
);

/// The rule: which of `facts` a fact must leave active. Every writer that ends the facts of
/// others asks here first. A stated fact ends any other.
pub fn protected(conn: &Connection, automatic: bool, facts: &[i64]) -> Result<Vec<i64>> {
    let mut stated = Vec::new();
    for id in facts.iter().filter(|_| automatic) {
        if !fact_is_automatic(conn, *id)? {
            stated.push(*id);
        }
    }
    Ok(stated)
}

/// An unknown fact is none.
pub fn fact_is_automatic(conn: &Connection, id: i64) -> Result<bool> {
    let sql = format!("SELECT count(*) FROM facts f WHERE f.id = ? AND {AUTOMATIC} IS NOT NULL");
    conn.query_row(&sql, [id], |r| r.get(0))
}

/// Stores how the next fact was reached and returns the content item for it to point at.
/// The row holds no text, so nothing can take it for a document. It opens a transaction
/// where there is none, and the caller commits it together with the fact.
pub fn record(
    conn: &Connection,
    method: &str,
    source_ref: Option<&str>,
    consent: &str,
    now: SystemTime,
) -> std::result::Result<i64, distill::WriteError> {
    let source_ref = source_ref.map(|text| sanitize::sanitize(text, Some(consent)));
    let source_ref = source_ref
        .transpose()
        .map_err(distill::WriteError::Helper)?;
    // As in the other rows: this order of keys, and blanks after the delimiters.
    let [method, source_ref] = [Some(method), source_ref.as_deref()].map(|v| serde_json::json!(v));
    let metadata = format!("{{\"method\": {method}, \"source_ref\": {source_ref}}}");
    let now = now_iso(now)?;
    distill::begin_write(conn)?;
    conn.execute(
        "INSERT INTO content_items(source,occurred_at,ingested_at,metadata_json)
         VALUES ('fact_provenance',?,?,?)",
        params![now, now, metadata],
    )?;
    Ok(conn.last_insert_rowid())
}
