//! Which documents lack chunk vectors, and how much of their repair one run does.
use super::{ExternalStore, Result};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};

/// The texts of one request where no option says it.
pub(super) const REQUEST: usize = 32;
/// How the line begins that `Limits::notice` gives.
pub(crate) const BARE: &str = "[degraded] documents without vectors: ";

/// What one run may ask of the embedding service: the texts of one request, and the
/// documents of a repair in all its archives together.
#[derive(Default)]
pub(crate) struct Limits {
    pub(crate) texts: Option<usize>,
    pub(crate) documents: Cell<Option<usize>>,
    pub(crate) bare: RefCell<Vec<Bare>>,
}

/// A document whose new text this run stored without a vector for each chunk.
pub(crate) struct Bare {
    name: String,
    /// The vectors that no chunk has any more.
    lost: usize,
    /// Every chunk of the old text had a vector.
    was_complete: bool,
}
impl Bare {
    /// `had` is the number of chunks and of vectors before. A text without a chunk needs no
    /// vector.
    pub(super) fn of(name: &str, had: (usize, usize), vectors: &[Option<Vec<u8>>]) -> Option<Self> {
        let kept = vectors.iter().flatten().count();
        (kept < vectors.len()).then(|| Self {
            name: name.into(),
            lost: had.1.saturating_sub(kept),
            was_complete: had.1 > 0 && had.0 == had.1,
        })
    }
}
impl Limits {
    /// Counts one document that goes to the service and gives the texts of one request.
    pub(super) fn send(&self) -> Option<usize> {
        self.documents.set(self.documents.get().map(|n| n - 1));
        self.texts
    }

    /// One line about `bare`, or nothing. Without `enabled` a document counts only when this
    /// run took a vector from it or left its first hole.
    pub(crate) fn notice(&self, enabled: bool) -> String {
        let bare = self.bare.borrow();
        let counts = |b: &&Bare| enabled || b.lost > 0 || b.was_complete;
        let bare: Vec<_> = bare.iter().filter(counts).collect();
        let lost: usize = bare.iter().map(|b| b.lost).sum();
        let mut names: Vec<_> = bare.iter().take(5).map(|b| b.name.as_str()).collect();
        names.extend((bare.len() > 5).then_some("..."));
        let needs = [" (needs memory.embedding.enabled=true)", ""][usize::from(enabled)];
        let (count, names) = (bare.len(), names.join(", "));
        let line = format!(
            "{BARE}{count} ({names}); stored vectors removed: {lost}; repair: mir context backfill-vectors{needs}\n"
        );
        if count > 0 { line } else { String::new() }
    }
}

/// Id, path and hash of a document at its last sync. The number is there if it needs a
/// repair: its chunks without a vector, or 0 if only its mark as complete is missing.
pub(crate) type StoredDocument = (i64, String, String, Option<i64>);

impl ExternalStore<'_> {
    /// The vectors of a document, each under the hash of its text.
    pub(super) fn stored_vectors(&self, doc: i64) -> Result<BTreeMap<String, Vec<u8>>> {
        // The order of the join is fixed: the vector table finds one row at a time.
        let mut query = self.connection.conn.prepare(
            "SELECT c.text_hash,v.embedding FROM external_chunks c
             CROSS JOIN external_chunks_vec v ON v.rowid=c.id WHERE c.document_id=?",
        )?;
        let rows = query.query_map([doc], |r| r.try_into())?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn stored_documents(&self, archive: &str) -> Result<Vec<StoredDocument>> {
        let vectors = match self.vector_absence() {
            // The list of its rows: a look into the vector table itself is slow for each chunk.
            None => "external_chunks_vec_rowids",
            Some(_) => "(SELECT NULL AS rowid)",
        };
        let mut query = self.connection.conn.prepare(&format!(
            "SELECT d.id,d.relative_path,d.file_hash,CASE WHEN COUNT(c.id)>COUNT(v.rowid)
             OR COUNT(c.id)>0 AND d.vec_indexed_at IS NULL THEN COUNT(c.id)-COUNT(v.rowid) END
             FROM external_archives a JOIN external_documents d ON d.archive_id=a.id
             LEFT JOIN external_chunks c ON c.document_id=d.id LEFT JOIN {vectors} v
             ON v.rowid=c.id WHERE a.slug=? GROUP BY d.id ORDER BY d.relative_path"
        ))?;
        let rows = query.query_map([archive], |r| r.try_into())?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
