//! The vectors of facts: which facts get one, whose encoder made them, and their storage.
use super::{external_store::DEFAULT_EMBED_DIM as DIM, vector_index as vi};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};

/// Plain `memory query` without `--history` can show the fact `f`, and it has a text.
pub(crate) const ELIGIBLE: &str = "f.status='active' AND f.object_literal IS NOT NULL";
/// The encoder of the vectors in `facts_vec`. The chunk fingerprint says nothing about them.
const ENCODER: &str = "facts_embedding_fingerprint";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Default)]
pub(crate) struct Counts {
    embedded: usize,
    /// Facts that changed, or got a vector from another run, while the service worked.
    skipped: usize,
    /// Vectors of an unknown or another encoder.
    replaced: usize,
    /// Other vectors whose fact is not eligible any more.
    pub(crate) removed: usize,
}
impl Counts {
    pub(crate) fn line(&self, total: usize, dry_run: &str) -> String {
        let (embedded, skipped) = (self.embedded, self.skipped);
        let (replaced, removed) = (self.replaced, self.removed);
        format!(
            "embedded={embedded} skipped={skipped} total={total} dry_run={dry_run} \
             replaced={replaced} removed={removed}\n"
        )
    }
}
/// What a backfill has to do, and later what it has done.
pub(crate) struct Plan<'a> {
    encoder: &'a str,
    recorded: Option<String>,
    pub(crate) missing: Vec<(i64, String)>,
    pub(crate) counts: Counts,
}

pub(crate) fn recorded(c: &Connection) -> rusqlite::Result<Option<String>> {
    let sql = "SELECT value FROM external_store_meta WHERE key=?";
    c.query_row(sql, [ENCODER], |r| r.get(0)).optional()
}
fn stale() -> String {
    format!("facts_vec WHERE rowid NOT IN (SELECT f.id FROM facts f WHERE {ELIGIBLE})")
}
/// The service has to give one usable vector for each text.
pub(crate) fn validate(vectors: &[Vec<f64>], texts: usize) -> Result<()> {
    if vectors.len() != texts {
        let got = vectors.len();
        return Err(format!("the service returned {got} vectors for {texts} texts").into());
    }
    vectors
        .iter()
        .try_for_each(|v| Ok(vi::validate_embedding(v, DIM)?))
}

impl<'a> Plan<'a> {
    /// A negative `limit` is none, as in `memory query`.
    pub(crate) fn new(c: &Connection, encoder: &'a str, limit: i64) -> rusqlite::Result<Self> {
        let (recorded, table) = (recorded(c)?, c.table_exists(None, "facts_vec")?);
        let own = table && recorded.as_deref() == Some(encoder);
        let without = ["", "AND f.id NOT IN (SELECT rowid FROM facts_vec)"][usize::from(own)];
        let missing = c
            .prepare(&format!(
                "SELECT f.id,f.object_literal FROM facts f
                 WHERE {ELIGIBLE} {without} ORDER BY f.id LIMIT ?"
            ))?
            .query_map([limit], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let count = |of: &str| {
            let sql = format!("SELECT count(*) FROM {of}");
            c.query_row(&sql, [], |r| Ok(r.get::<_, i64>(0)? as usize))
        };
        let mut counts = Counts::default();
        if table && !own && !missing.is_empty() {
            counts.replaced = count("facts_vec")?;
        } else if table {
            counts.removed = count(&stale())?;
        }
        Ok(Self {
            encoder,
            recorded,
            missing,
            counts,
        })
    }

    /// One transaction for one batch and its valid vectors. It decides on what the store
    /// holds now: the service took its time, and another run can have been faster.
    pub(crate) fn store(
        &mut self,
        c: &Connection,
        batch: &[(i64, String)],
        vectors: &[Vec<f64>],
    ) -> Result<()> {
        let tx = Transaction::new_unchecked(c, TransactionBehavior::Immediate)?;
        let (now, mut recorded) = (crate::executor_execute::utc_now(), recorded(&tx)?);
        let (own, mut counts) = (recorded.as_deref() == Some(self.encoder), self.counts);
        if !own && recorded != self.recorded {
            return Err("another run changed the encoder of the fact vectors".into());
        }
        vi::ensure_vec_table(&tx, DIM, "facts_vec")?;
        if !own && !batch.is_empty() {
            counts.replaced += tx.execute("DELETE FROM facts_vec", [])?;
            let sql = "INSERT OR REPLACE INTO external_store_meta(key,value) VALUES (?,?)";
            tx.execute(sql, [ENCODER, self.encoder])?;
            recorded = Some(self.encoder.into());
        }
        counts.removed += tx.execute(&format!("DELETE FROM {}", stale()), [])?;
        tx.execute(
            "UPDATE facts SET vec_indexed_at=NULL WHERE vec_indexed_at IS NOT NULL
             AND id NOT IN (SELECT rowid FROM facts_vec)",
            [],
        )?;
        let stamp = format!(
            "UPDATE facts AS f SET vec_indexed_at=? WHERE f.id=? AND f.object_literal=?
             AND {ELIGIBLE} AND NOT EXISTS (SELECT 1 FROM facts_vec WHERE rowid=f.id)"
        );
        for ((id, text), vector) in batch.iter().zip(vectors) {
            if tx.execute(&stamp, params![now, id, text])? == 1 {
                vi::upsert_vector(&tx, *id, vector, DIM, "facts_vec")?;
                counts.embedded += 1;
            } else {
                counts.skipped += 1;
            }
        }
        tx.commit()?;
        (self.recorded, self.counts) = (recorded, counts);
        Ok(())
    }
}
