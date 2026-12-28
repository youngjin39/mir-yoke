//! Facts by meaning: the nearest usable vectors, alone or merged with the text search.
use super::{
    fact_vectors, fact_vectors::ELIGIBLE, provenance::AUTOMATIC, vector_index::pack_vector,
};
use rusqlite::{Connection, Result, params};

/// Why this store has no vector that `encoder` can be compared with.
pub(crate) fn unusable(c: &Connection, encoder: &str) -> Result<Option<&'static str>> {
    let any = "SELECT EXISTS(SELECT 1 FROM facts f JOIN facts_vec v ON v.rowid=f.id WHERE ";
    let any = || c.query_row(&format!("{any}{ELIGIBLE})"), [], |r| r.get::<_, bool>(0));
    if !c.table_exists(None, "facts_vec")? || !any()? {
        return Ok(Some("no fact has a vector, run 'mir memory backfill-vec'"));
    }
    let own = fact_vectors::recorded(c)?.as_deref() == Some(encoder);
    Ok((!own).then_some(
        "the vectors are from an unknown or another encoder, run 'mir memory backfill-vec'",
    ))
}

/// Measures every eligible fact, so that a retired one takes no place. Ties go by id.
pub(crate) fn nearest(c: &Connection, vector: &[f64], limit: i64) -> Result<Vec<i64>> {
    // The table keeps 1,024 vectors in one block of 4 MB, and the join goes through it for
    // every fact. The default page cache of 2 MB would read it from the disk each time.
    c.pragma_update(None, "cache_size", -8192)?;
    c.prepare(&format!(
        "SELECT f.id FROM facts f JOIN facts_vec v ON v.rowid=f.id WHERE {ELIGIBLE}
         ORDER BY vec_distance_l2(v.embedding,?), f.id LIMIT ?"
    ))?
    .query_map(params![pack_vector(vector), limit], |r| r.get(0))?
    .collect()
}

/// Reciprocal rank fusion with k = 60. Equal scores keep the order of arrival, text first.
pub(crate) fn merge(text: &[i64], vectors: &[i64]) -> Vec<i64> {
    let mut scores: Vec<(i64, f64)> = Vec::new();
    for ids in [text, vectors] {
        for (rank, id) in ids.iter().enumerate() {
            let score = 1.0 / (61.0 + rank as f64);
            match scores.iter_mut().find(|(known, _)| known == id) {
                Some((_, sum)) => *sum += score,
                None => scores.push((*id, score)),
            }
        }
    }
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    scores.into_iter().map(|(id, _)| id).collect()
}

/// The lines of plain `memory query`. A fact about another thing shows the name of that thing, a
/// fact without either shows `None`, and an automatic one its method.
pub(crate) fn lines(c: &Connection, ids: &[i64], history: bool) -> Result<String> {
    let mut fact = c.prepare(&format!(
        "SELECT f.status,f.predicate,COALESCE(f.object_literal,o.slug,o.canonical_name),{AUTOMATIC},
            COALESCE(s.slug,s.canonical_name,'unknown-subject')
         FROM facts f LEFT JOIN entities s ON s.id=f.subject_entity_id
         LEFT JOIN entities o ON o.id=f.object_entity_id WHERE f.id=?"
    ))?;
    let line = |id: &i64| {
        fact.query_row([id], |r| {
            let none = || "None".to_owned();
            let text = |i| Ok::<_, rusqlite::Error>(r.get::<_, Option<_>>(i)?.unwrap_or_else(none));
            let status = match r.get::<_, Option<String>>(0)?.filter(|s| !s.is_empty()) {
                _ if !history => String::new(),
                status => format!("[{}]  ", status.as_deref().unwrap_or("unknown")),
            };
            let method = r.get::<_, Option<String>>(3)?;
            let method = method.map_or_else(String::new, |method| format!("[{method}]  "));
            let (subject, predicate, object) = (text(4)?, text(1)?, text(2)?);
            Ok(format!(
                "  #{id}  {status}{method}{subject}  {predicate}  {object}\n"
            ))
        })
    };
    ids.iter().map(line).collect()
}
