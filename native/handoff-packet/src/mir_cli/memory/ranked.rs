//! `memory query --semantic` and `--hybrid`: facts by vector, alone or merged with the text.
use super::vector::{LOADED, embedding, failed};
use super::{Caller, Error, Output};
use crate::mir_cli::context_sync;
use crate::mir_core::memory::{fact_search, fact_vectors::validate, store};
use std::path::Path;

pub(super) const HELP: &str = "  --semantic     search the stored vectors
  --hybrid       merge the text search with the stored vectors\n";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Rank {
    Semantic,
    Hybrid,
}
impl Rank {
    /// Only the console knows these, and only by their full names: frozen cases pin what
    /// the library and an abbreviation answer.
    pub(super) fn named(token: &str, caller: Caller) -> Option<Self> {
        match (caller, token) {
            (Caller::Console(_), "--semantic") => Some(Self::Semantic),
            (Caller::Console(_), "--hybrid") => Some(Self::Hybrid),
            _ => None,
        }
    }
    pub(super) fn conflict(self) -> &'static str {
        match self {
            Self::Semantic => "argument --semantic: not allowed with argument --hybrid",
            Self::Hybrid => "argument --hybrid: not allowed with argument --semantic",
        }
    }
}
pub(super) struct Search<'a> {
    pub(super) keyword: &'a str,
    pub(super) limit: Option<i64>,
    pub(super) history: bool,
    pub(super) rank: Rank,
}
/// The vector of the keyword, `None` before the service was asked, or why there is none.
type Vector = Result<Option<Vec<f64>>, String>;

impl Search<'_> {
    pub(super) fn run(&self, db: &Path) -> Result<Output, Output> {
        let limit = self.limit.ok_or_else(|| {
            let line = "OverflowError: Python int too large to convert to SQLite INTEGER\n";
            (1, vec![], line.into())
        })?;
        let cwd = std::env::current_dir().map_err(|e| failed(Error(e.into())))?;
        let settings = embedding(db, &cwd)?;
        let encoder = settings["fingerprint"].as_str().unwrap_or_default().trim();
        let read = |vector: &Vector| {
            store::read(db, &store::lock_root(), LOADED, |c| {
                Ok(self.answer(&c.conn, limit, encoder, vector))
            })
            .unwrap_or_else(|e| Err(e.into()))
            .map_err(|e| failed(Error(e)))
        };
        let off = settings["enabled"] != true;
        let off = off.then(|| "memory.embedding.enabled is not true".to_owned());
        if let Some(output) = read(&off.map_or(Ok(None), Err))? {
            return Ok(output);
        }
        // The service can be slow, so it works between two reads and not inside one.
        let vector = context_sync::backend(&settings)
            .map_err(|e| e.to_string())
            .and_then(|mut service| {
                let vectors = service
                    .encode(&[self.keyword.into()])
                    .map_err(|e| e.message)?;
                validate(&vectors, 1).map_err(|e| e.to_string())?;
                Ok(vectors.into_iter().next())
            });
        read(&vector)?.ok_or_else(|| failed(Error("the query vector was not used".into())))
    }

    /// `None` asks for the vector: this store has some to compare it with. An error of the
    /// database is always an error here, never a reason to go on without vectors.
    fn answer(
        &self,
        c: &rusqlite::Connection,
        limit: i64,
        encoder: &str,
        vector: &Vector,
    ) -> Result<Option<Output>, Box<dyn std::error::Error>> {
        let vector = match vector {
            Err(reason) => Err(reason.as_str()),
            Ok(vector) => match (fact_search::unusable(c, encoder)?, vector) {
                (Some(reason), _) => Err(reason),
                (None, Some(vector)) => Ok(vector),
                (None, None) => return Ok(None),
            },
        };
        let reason = vector.as_ref().err();
        let notice = reason.map(|reason| format!("vector search unavailable: {reason}\n"));
        let notice = notice.unwrap_or_default().into_bytes();
        let mut ids = match (self.rank, vector) {
            (Rank::Semantic, Err(_)) => return Ok(Some((1, vec![], notice))),
            (Rank::Semantic, Ok(vector)) => fact_search::nearest(c, vector, limit)?,
            (Rank::Hybrid, vector) => {
                let text = fact_search::matching(c, self.keyword, limit, self.history)?;
                // Ten vectors whatever the limit is, as in the reference.
                let vectors = vector.map_or(Ok(vec![]), |v| fact_search::nearest(c, v, 10))?;
                fact_search::merge(&text, &vectors)
            }
        };
        ids.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        let mut out = fact_search::lines(c, &ids, self.history)?;
        if ids.is_empty() {
            let keyword = crate::executor_execute::repr(self.keyword);
            out = format!("no matches for {keyword}\n");
        }
        Ok(Some((0, out.into(), notice)))
    }
}
