//! The hits of the paths that a search names come first. They can rank far behind the
//! others, so they get a list of candidates of their own.
use crate::mir_core::memory::vector_index::{Error, pack_vector};
use std::collections::BTreeSet;

/// Of the candidates in the order of their rank: the first `most`, and the first `most` of
/// the own ones.
pub(super) fn keep<T>(
    ranked: impl Iterator<Item = (i64, T)>,
    own: &BTreeSet<i64>,
    most: usize,
) -> Vec<(i64, T)> {
    let (mut all, mut mine) = (0, 0);
    ranked
        .filter(|(id, _)| {
            let is_own = own.contains(id);
            let kept = all < most || is_own && mine < most;
            all += 1;
            mine += usize::from(is_own);
            kept
        })
        .collect()
}

/// The `most` nearest of the own chunks with their distances. The table looks at no others,
/// so a few chunks among many are found, too.
pub(super) fn nearest(
    conn: &rusqlite::Connection,
    query: &[f64],
    own: &BTreeSet<i64>,
    most: usize,
) -> Result<Vec<(i64, f64)>, Error> {
    // sqlite-vec takes at most 4,096.
    let most = most.min(own.len()).min(4096) as i64;
    let ids = serde_json::json!(own).to_string();
    let mut stmt = conn.prepare(
        "SELECT rowid,distance FROM external_chunks_vec WHERE embedding MATCH ? AND k=?
         AND rowid IN (SELECT value FROM json_each(?)) ORDER BY distance",
    )?;
    let rows = stmt.query_map((pack_vector(query), most, ids), |r| r.try_into())?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
