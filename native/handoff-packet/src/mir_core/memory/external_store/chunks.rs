//! Which documents lack chunk vectors, and how much of their repair one run does.
use super::{ExternalStore, Result};
use std::cell::Cell;

/// What one run may ask of the embedding service: the texts of one request, and the
/// documents of a repair in all its archives together.
#[derive(Default)]
pub(crate) struct Limits {
    pub(crate) texts: Option<usize>,
    pub(crate) documents: Cell<Option<usize>>,
}
impl Limits {
    /// Counts one document that goes to the service and gives the texts of one request.
    pub(super) fn send(&self) -> Option<usize> {
        self.documents.set(self.documents.get().map(|n| n - 1));
        self.texts
    }
}

/// Id, path and hash of a document at its last sync. The number is there if it needs a
/// repair: its chunks without a vector, or 0 if only its mark as complete is missing.
pub(crate) type StoredDocument = (i64, String, String, Option<i64>);

impl ExternalStore<'_> {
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
