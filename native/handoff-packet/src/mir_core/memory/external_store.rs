//! The archive of the external memory: `mir context sync` and `mir memory ingest-md` index it for
//! full-text and vector search.
#![forbid(unsafe_code)]
use super::{
    approval::{Mismatch, Refusal, absolute_root},
    classifier::Classifier,
    distill::_parse_frontmatter,
    family::TEMPLATE,
};
use crate::{captures, digest::sha256, executor_development_packet::render, windows_path::shown};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
pub(crate) mod chunks;
mod own;
mod scope;
pub const DEFAULT_CHUNK_SIZE: i64 = 800;
pub const DEFAULT_CHUNK_OVERLAP: i64 = 100;
pub const DEFAULT_EMBED_DIM: usize = 1024;
pub const CURRENT_METADATA_VERSION: &str = "5";
/// The marker after a scan in which a document failed, and each stored document that the next
/// scan would not find by its hash is current. An older program reads it as no version, so it
/// refreshes everything, and the doctor as no evidence of a sync.
const INCOMPLETE_METADATA_VERSION: &str = "5 incomplete";
pub const ARCHIVE_METADATA_VERSION_PREFIX: &str = "schema_metadata_version:archive:";
pub const ARCHIVE_CONTENT_REINDEX_PREFIX: &str = "force_content_reindex:archive:";
/// The reviewed classifier that every later sync of the archive uses. Until a current
/// version marker is back, some documents can still follow the previous one.
pub const ARCHIVE_CLASSIFIER_PREFIX: &str = "classifier_id:archive:";
/// A sync registered another historical glob and has not refreshed every document yet.
pub const ARCHIVE_GLOB_CHANGED_PREFIX: &str = "historical_glob_changed:archive:";
pub const EMBEDDING_FINGERPRINT_KEY: &str = "external_embedding_fingerprint";
/// The kind of the error that ends the scan of an archive that another sync changed.
pub(crate) const ARCHIVE_CHANGED: &str = "ArchiveChanged";
/// Keeps the row of an equal value, so that a repeated run writes nothing.
const MARKER_UPSERT: &str = "INSERT INTO external_store_meta(key,value) VALUES (?,?)
     ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE value IS NOT excluded.value";
pub const SENTENCE_BOUNDARY: &str = r"(?<=[.!?\u3002!?])\s+";
pub const PARAGRAPH_BOUNDARY: &str = "\n\n";
pub const METADATA_ROOTS: &[&str] = &["docs", "tasks", ".ai-harness"];
pub const TASK_HISTORY_RE: &str = concat!(
    r"^tasks/(?:handoffs|sessions|dispatch|runner|archive)(?:/|$)",
    r"|^tasks/plan[-_]archive(?:[-/._]|$)"
);
pub const HISTORICAL_STATUSES: &[&str] = &[
    "superseded",
    "deprecated",
    "rejected",
    "archived",
    "historical",
];
pub const FIRST_HEADING_RE: &str = r"(?m)^\#\s+(.+)";
#[derive(Debug)]
pub struct HelperError {
    pub kind: &'static str,
    pub message: String,
}
impl std::fmt::Display for HelperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for HelperError {}
impl Serialize for Chunk {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("Chunk", 5)?;
        s.serialize_field("chunk_index", &self.chunk_index)?;
        s.serialize_field("text", &self.text)?;
        s.serialize_field("byte_start", &self.byte_start)?;
        s.serialize_field("byte_end", &self.byte_end)?;
        s.serialize_field("text_hash", &self.text_hash)?;
        s.end()
    }
}
fn regex_error(error: impl std::fmt::Display) -> HelperError {
    HelperError {
        kind: "error",
        message: error.to_string(),
    }
}
// Python str.strip includes the four ASCII information separators.
fn python_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}
type Result<T> = std::result::Result<T, HelperError>;
impl From<rusqlite::Error> for HelperError {
    fn from(e: rusqlite::Error) -> Self {
        let kind = if matches!(&e, rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::ConstraintViolation)
        {
            "IntegrityError"
        } else {
            "OperationalError"
        };
        Self {
            kind,
            message: e.to_string(),
        }
    }
}
impl From<super::store::Error> for HelperError {
    fn from(e: super::store::Error) -> Self {
        Self {
            kind: e.python_class(),
            message: e.to_string(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Registration {
    pub slug: String,
    pub root_path: String,
    pub mode: String,
    pub owner: String,
    pub glob_include: Vec<String>,
    pub glob_exclude: Vec<String>,
    pub historical_glob: Vec<String>,
    pub chunk_size: i64,
    pub chunk_overlap: i64,
}
fn joined(v: &[String]) -> Option<String> {
    (!v.is_empty()).then(|| v.join(","))
}

type PinnedArchive = (Registration, Option<crate::adoption_fs::Identity>);

#[derive(PartialEq)]
pub(crate) enum ArchivePlan {
    Project,
    Exact,
    Reviewed,
    Standalone,
}

pub(crate) struct ArchiveSet {
    pub(crate) project: PathBuf,
    pub(crate) plan: ArchivePlan,
    pub(crate) registrations: Vec<PinnedArchive>,
    pub(crate) source: String,
    pub(crate) previous_slug: Option<String>,
    pub(crate) review: Option<ReviewedIndex>,
}

/// What a review says about the index beyond the registrations.
#[derive(Clone)]
pub(crate) struct ReviewedIndex {
    /// Classifier id by archive slug.
    pub(crate) classifiers: BTreeMap<String, String>,
    /// The encoder of the chunk vectors that the store already holds.
    pub(crate) encoder: Option<String>,
    /// The fingerprint of the resolved configuration when it enables embedding.
    pub(crate) configured: Option<String>,
}

impl ReviewedIndex {
    fn encoder_mismatch(&self, c: &rusqlite::Connection) -> Result<bool> {
        let Some(vectors) = chunk_vectors(c)? else {
            return Ok(true);
        };
        if vectors == 0 {
            return Ok(self.encoder.is_some());
        }
        let recorded = meta(c, EMBEDDING_FINGERPRINT_KEY)?;
        let proven = match (&recorded, &self.encoder) {
            (Some(recorded), Some(named)) if recorded != named => return Ok(true),
            (Some(proven), _) | (None, Some(proven)) => proven,
            (None, None) => return Ok(true),
        };
        // Vector indexing trims the configured value too.
        Ok(self.configured.as_ref().is_some_and(|f| f.trim() != proven))
    }
}

/// `None` when the table exists and cannot be counted. A preflight reader has no
/// vec0 module, so it counts the shadow table that holds one row for each vector.
fn chunk_vectors(c: &rusqlite::Connection) -> Result<Option<i64>> {
    if !c.table_exists(None, "external_chunks_vec")? {
        return Ok(Some(0));
    }
    let count = |table| {
        c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
    };
    Ok(count("external_chunks_vec")
        .or_else(|_| count("external_chunks_vec_rowids"))
        .ok())
}

/// How the reason of a folder that was not listed begins.
pub(crate) const NOT_LISTED: &str = "not listed, so its documents stay as they are";
const LINK: &str = "symbolic links are not indexed";
const NOT_UTF8: &str = "not utf-8 (";
/// The reason, when no later sync can read this document either as long as it stays as it is.
fn without_text(rel: &str, error: &HelperError) -> Option<String> {
    let reason = error.message.strip_prefix(rel)?.strip_prefix(": ")?;
    (reason == LINK || reason.starts_with(NOT_UTF8)).then(|| reason.to_owned())
}

fn outdated(version: Option<String>) -> bool {
    version.is_none_or(|v| {
        int_ver(&Value::String(v)) < int_ver(&Value::String(CURRENT_METADATA_VERSION.into()))
    })
}

fn meta(c: &rusqlite::Connection, key: &str) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    Ok(c.query_row(
        "SELECT value FROM external_store_meta WHERE key=?",
        [key],
        |r| r.get(0),
    )
    .optional()?)
}

impl ArchiveSet {
    // Historical registrations can use an alias above the project. Never
    // resolve a component in the suffix under that project.
    fn stored_alias(&self, stored: &str) -> Option<String> {
        let path = Path::new(stored);
        if !path.is_absolute() {
            if self.plan != ArchivePlan::Project {
                return None;
            }
            // Older programs stored the folder as the configuration spells it.
            let root = absolute_root(&self.project, stored).ok()?;
            let root: PathBuf = Path::new(&root).components().collect();
            return root.into_os_string().into_string().ok();
        }
        // Standalone plans have no project boundary, even when the database
        // shares its parent with the archive. Keep the archive leaf as spelled.
        if self.plan == ArchivePlan::Standalone {
            return match crate::adoption_fs::resolve_ancestors(path) {
                std::borrow::Cow::Owned(real) => real.into_os_string().into_string().ok(),
                std::borrow::Cow::Borrowed(_) => None,
            };
        }
        if path.starts_with(&self.project) {
            return None;
        }
        let mut prefix = PathBuf::new();
        for part in path.components() {
            prefix.push(part);
            if prefix.file_name() == self.project.file_name()
                && crate::adoption_fs::resolve_ancestors(&prefix).as_ref() == self.project
            {
                return self
                    .project
                    .join(path.strip_prefix(prefix).ok()?)
                    .into_os_string()
                    .into_string()
                    .ok();
            }
        }
        None
    }

    fn same_root(&self, stored: &str, approved: &str) -> bool {
        if stored == approved {
            return true;
        }
        if self.plan != ArchivePlan::Reviewed {
            return false;
        }
        let project = &self.project;
        // Only historical relative spellings get this exception. Never follow
        // a link in a stored path or resolve it against the process directory.
        if Path::new(stored).is_absolute() {
            return false;
        }
        let Ok(path) = absolute_root(project, stored) else {
            return false;
        };
        let path = Path::new(&path);
        crate::adoption_fs::directory_identity(path).is_ok()
            && path.canonicalize().is_ok_and(|resolved| {
                resolved.starts_with(project)
                    && Path::new(approved)
                        .canonicalize()
                        .is_ok_and(|root| resolved == root)
            })
    }
}

impl ArchiveSet {
    pub(crate) fn mismatch(&self, c: &rusqlite::Connection) -> Result<Option<Mismatch>> {
        self.check(c, &mut Vec::new())
    }

    fn check(
        &self,
        c: &rusqlite::Connection,
        aliases: &mut Vec<(String, String)>,
    ) -> Result<Option<Mismatch>> {
        for (archive, id) in &self.registrations {
            let root = Path::new(&archive.root_path);
            if crate::adoption_fs::directory_identity(root).ok() != *id {
                return Ok(Some(Mismatch::new("root").at(&archive.slug)));
            }
            // B18 reports an absent directory as an empty scan. Only allow
            // that result when there are no indexed documents to lose.
            if (id.is_none() || std::fs::read_dir(root).is_err())
                && (self.plan != ArchivePlan::Project
                    || c.query_row(
                        "SELECT EXISTS(SELECT 1 FROM external_documents d
                     JOIN external_archives a ON a.id=d.archive_id WHERE a.slug=?)",
                        [&archive.slug],
                        |r| r.get::<_, bool>(0),
                    )?)
            {
                return Ok(Some(Mismatch::new("root").at(&archive.slug)));
            }
        }
        let mut query = c.prepare(
            "SELECT slug,root_path,mode,owner,glob_include,glob_exclude,historical_glob,
                    chunk_size,chunk_overlap,
                    EXISTS(SELECT 1 FROM external_documents d
                           WHERE d.archive_id=a.id AND d.source_slug NOT IN (?,?,?)) AS foreign_source,
                    EXISTS(SELECT 1 FROM external_documents d WHERE d.archive_id=a.id) AS has_docs
             FROM external_archives a ORDER BY id",
        )?;
        // A NULL inside NOT IN would also hide foreign sources. Repeat an admitted
        // value when the review supplies no previous identity.
        let previous = self.previous_slug.as_deref().unwrap_or(TEMPLATE);
        let mut rows = query.query([self.source.as_str(), TEMPLATE, previous])?;
        let mut seen = std::collections::BTreeSet::new();
        let owner = format!("family:{}", self.source);
        let template = format!("family:{TEMPLATE}");
        let previous_owner = format!("family:{previous}");
        while let Some(row) = rows.next()? {
            let slug: String = row.get(0)?;
            let mismatch = |check| Some(Mismatch::new(check).at(&slug));
            let identity_error = |target: &str| -> rusqlite::Result<Option<Mismatch>> {
                use rusqlite::types::ValueRef;
                let stored = row.get_ref(3)?;
                if stored != ValueRef::Null
                    && stored != ValueRef::from(target)
                    && stored != ValueRef::from(template.as_str())
                    && stored != ValueRef::from(previous_owner.as_str())
                {
                    return Ok(mismatch("family"));
                }
                if row.get::<_, bool>("foreign_source")? {
                    return Ok(mismatch("previous-name"));
                }
                Ok(None)
            };
            if self.plan == ArchivePlan::Standalone {
                // Standalone scans retain the library registration. New
                // documents must still belong to the same family.
                let path = row.get::<_, String>(1)?;
                let alias = self.stored_alias(&path);
                let root = Path::new(alias.as_deref().unwrap_or(&path));
                if let Some(reason) = identity_error(&owner)? {
                    return Ok(Some(reason));
                }
                if row.get::<_, bool>("has_docs")?
                    && (crate::adoption_fs::directory_identity(root).is_err()
                        || std::fs::read_dir(root).is_err())
                {
                    return Ok(mismatch("root"));
                }
                if let Some(physical) = alias {
                    aliases.push((slug, physical));
                }
                continue;
            }
            let Some((a, _)) = self.registrations.iter().find(|(a, _)| a.slug == slug) else {
                if self.plan == ArchivePlan::Project {
                    continue;
                }
                return Ok(mismatch("archive-slug"));
            };
            if !seen.insert(&a.slug) {
                return Ok(mismatch("archive-slug"));
            }
            if let Some(reason) = identity_error(&a.owner)? {
                return Ok(Some(reason));
            }
            let stored: String = row.get(1)?;
            let alias = self.stored_alias(&stored);
            if self.plan == ArchivePlan::Project && alias.as_ref() == Some(&a.root_path) {
                aliases.push((slug.clone(), a.root_path.clone()));
            }
            // Project edits flow through register_in's original reindex rules.
            // Compare exact plans before splitting or trimming stored globs.
            if self.plan == ArchivePlan::Project {
                continue;
            }
            if !self.same_root(alias.as_deref().unwrap_or(&stored), &a.root_path) {
                return Ok(mismatch("root"));
            }
            if row.get::<_, String>(2)? != a.mode {
                return Ok(mismatch("mode"));
            }
            for (column, patterns, check) in [
                (4, &a.glob_include, "glob-include"),
                (5, &a.glob_exclude, "glob-exclude"),
                (6, &a.historical_glob, "historical-glob"),
            ] {
                if row.get::<_, Option<String>>(column)? != joined(patterns) {
                    return Ok(mismatch(check));
                }
            }
            if row.get::<_, i64>(7)? != a.chunk_size {
                return Ok(mismatch("chunk-size"));
            }
            if row.get::<_, i64>(8)? != a.chunk_overlap {
                return Ok(mismatch("chunk-overlap"));
            }
        }
        let orphan: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM external_documents d
             LEFT JOIN external_archives a ON a.id=d.archive_id
             WHERE a.id IS NULL)",
            [],
            |r| r.get(0),
        )?;
        if orphan {
            return Ok(Some(Mismatch::new("archive-link")));
        }
        if let Some(review) = &self.review
            && review.encoder_mismatch(c)?
        {
            return Ok(Some(Mismatch::new("encoder")));
        }
        Ok(None)
    }
}

pub(crate) struct RegisteredArchive {
    pub(crate) id: i64,
    pub(crate) slug: String,
    /// The reviewed classifier, or the stored one on every other route.
    classifier_id: Option<String>,
    /// This registration withdrew a current version marker.
    was_current: bool,
}

pub(crate) enum RegistrationOutcome {
    Registered(Vec<RegisteredArchive>),
    Refused(Mismatch),
}

#[derive(Debug)]
pub struct ArchiveRow {
    pub id: i64,
    pub registration: Registration,
}
#[derive(Debug, Default)]
pub struct ScanResult {
    pub inserted: usize,
    pub deleted: usize,
    pub reindexed: usize,
    pub unchanged: usize,
    pub failed: Vec<(String, String)>,
    /// Files that hold no text for the index, with the reason.
    pub skipped: Vec<(String, String)>,
}
impl Serialize for ScanResult {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let mut value = serde_json::json!({"inserted":self.inserted,"deleted":self.deleted,
            "reindexed":self.reindexed,"unchanged":self.unchanged,"failed":self.failed});
        if !self.skipped.is_empty() {
            value["skipped"] = serde_json::json!(self.skipped);
        }
        value.serialize(serializer)
    }
}
pub type EmbedFn<'a> = dyn FnMut(&[String]) -> Result<Vec<Vec<f64>>> + 'a;
#[derive(Debug, Default)]
pub struct VectorReindexResult {
    pub indexed: i64,
    pub eligible: i64,
    pub reindexed: usize,
    pub unchanged: usize,
    pub failed: Vec<(String, String)>,
}
impl Serialize for VectorReindexResult {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serde_json::json!({"indexed":self.indexed,"eligible":self.eligible,
            "reindexed":self.reindexed,"unchanged":self.unchanged,"failed":self.failed})
        .serialize(serializer)
    }
}
pub fn ensure_external_vec_table(conn: &rusqlite::Connection, dim: usize) -> Result<()> {
    super::vector_index::ensure_vec_table(conn, dim, "external_chunks_vec").map_err(vector_error)
}
fn vector_error(e: super::vector_index::Error) -> HelperError {
    HelperError {
        kind: e.python_class(),
        message: e.to_string(),
    }
}
pub struct ExternalStore<'a> {
    pub connection: &'a super::store::Connection,
    clock: &'a dyn Fn() -> String,
    /// Set by `for_reading` when the database holds no vector table.
    no_vectors: Option<&'static str>,
    source: &'a str,
    staged: bool,
    direct: std::cell::RefCell<Vec<PinnedArchive>>,
    rules: ArchiveRules<'a>,
    pub(crate) limits: Option<&'a chunks::Limits>,
}
/// What a sync adds to the scan of one archive. A library scan keeps the defaults.
#[derive(Default)]
struct ArchiveRules<'a> {
    classifier: Option<Classifier<'a>>,
    /// The classifier id and the historical glob that the scan classifies with.
    registered: Option<(Option<&'a str>, Vec<String>)>,
    /// The registration withdrew a current version marker. The first scan then counts
    /// a document whose metadata is already right as unchanged.
    was_current: std::cell::Cell<bool>,
    /// A metadata-only refresh must not revive a document that an operator expired.
    keep_terminal: bool,
}
#[derive(Clone, Copy)]
enum Refresh {
    Changed,
    /// `every` rewrites each document. Without it a document whose metadata is
    /// already right counts as unchanged.
    Metadata {
        keep_terminal: bool,
        every: bool,
    },
    Content,
}
fn store_error(message: impl Into<String>) -> HelperError {
    HelperError {
        kind: "ExternalStoreError",
        message: message.into(),
    }
}
/// Why a document is left alone that another sync stored or removed since it was read. The
/// service can take seconds for its vectors, and nothing is locked meanwhile.
pub(crate) const CHANGED_MEANWHILE: &str =
    "another run changed it meanwhile; left for the next run";
/// One write transaction and the lease that covers it. The transaction ends first.
struct Write<'c> {
    tx: rusqlite::Transaction<'c>,
    _lease: Option<super::store::MemoryLease>,
}
impl Write<'_> {
    fn commit(self) -> rusqlite::Result<()> {
        self.tx.commit()
    }
}
impl<'c> std::ops::Deref for Write<'c> {
    type Target = rusqlite::Transaction<'c>;
    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}
impl<'a> ExternalStore<'a> {
    pub fn search(
        &self,
        query: &str,
        k: i64,
        scopes: &[String],
        history: bool,
        embed: Option<&mut EmbedFn<'_>>,
        fingerprint: Option<&str>,
    ) -> std::result::Result<Vec<SearchHit>, Box<dyn std::error::Error>> {
        let question = Question {
            query,
            k,
            scopes,
            own: &[],
            history,
            project: Path::new(""),
        };
        self.search_for(&question, embed, fingerprint)
    }
    pub(crate) fn search_for(
        &self,
        question: &Question<'_>,
        embed: Option<&mut EmbedFn<'_>>,
        fingerprint: Option<&str>,
    ) -> std::result::Result<Vec<SearchHit>, Box<dyn std::error::Error>> {
        let embed = if self.vector_absence().is_none() {
            embed
        } else {
            None
        };
        if embed.is_some() {
            self.validate_encoder_fingerprint(fingerprint)?;
        }
        search_ranked(&self.connection.conn, question, embed)
    }
    pub fn new(
        connection: &'a super::store::Connection,
        clock: &'a dyn Fn() -> String,
    ) -> Result<Self> {
        if connection.vec_available {
            ensure_external_vec_table(&connection.conn, DEFAULT_EMBED_DIM)?;
        }
        Ok(Self::for_sync(connection, clock))
    }
    /// For a connection that must not write: `new` creates a missing vector table,
    /// this handle answers without vectors and says so in `vector_absence`.
    pub fn for_reading(
        connection: &'a super::store::Connection,
        clock: &'a dyn Fn() -> String,
    ) -> Result<Self> {
        // Only a virtual table has no root page. An ordinary one cannot answer a query.
        let present: bool = connection.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema
             WHERE type='table' AND name='external_chunks_vec' AND rootpage=0)",
            [],
            |r| r.get(0),
        )?;
        Ok(Self {
            no_vectors: (!present).then_some("no external_chunks_vec virtual table"),
            ..Self::for_sync(connection, clock)
        })
    }
    /// Why this handle answers without vectors, if it does.
    pub fn vector_absence(&self) -> Option<&str> {
        self.connection.vec_reason().or(self.no_vectors)
    }
    pub(crate) fn for_sync(
        connection: &'a super::store::Connection,
        clock: &'a dyn Fn() -> String,
    ) -> Self {
        Self {
            connection,
            clock,
            no_vectors: None,
            source: TEMPLATE,
            staged: false,
            direct: Default::default(),
            rules: Default::default(),
            limits: None,
        }
    }
    pub(crate) fn for_bootstrap(mut self) -> Self {
        self.staged = true;
        self
    }
    pub(crate) fn for_source<'s>(&'s self, source: &'s str) -> ExternalStore<'s> {
        ExternalStore {
            source,
            staged: self.staged,
            no_vectors: self.no_vectors,
            limits: self.limits,
            ..ExternalStore::for_sync(self.connection, self.clock)
        }
    }
    pub(crate) fn for_archive<'s>(
        &'s self,
        set: &'s ArchiveSet,
        row: &'s RegisteredArchive,
    ) -> Result<ExternalStore<'s>> {
        let mut db = self.for_source(&set.source);
        // `register` has no place to record a changed glob, so a library list keeps
        // the library rule and computes every status anew. A staged bootstrap does so
        // too, because its released bytes have no such record.
        db.rules.keep_terminal = set.plan != ArchivePlan::Exact && !self.staged;
        db.rules.was_current.set(row.was_current);
        let a = self.fetch_archive(row.id)?.registration;
        if let Some(id) = &row.classifier_id {
            let classifier =
                Classifier::for_archive(&set.project, id, &a.root_path, &a.historical_glob);
            db.rules.classifier = Some(classifier.map_err(|refusal| {
                store_error(match refusal {
                    Refusal::Classifier => {
                        format!("unknown classifier {}", crate::executor_execute::repr(id))
                    }
                    _ => "invalid historical glob".into(),
                })
            })?);
        }
        db.rules.registered = Some((row.classifier_id.as_deref(), a.historical_glob));
        Ok(db)
    }
    fn write(&self) -> Result<Write<'_>> {
        let _lease = self.connection.write_lease()?;
        let tx = rusqlite::Transaction::new_unchecked(
            &self.connection.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        Ok(Write { tx, _lease })
    }
    /// The rest of a scan has no lease to wait for, or no archive that it knows.
    fn ends_scan(&self, e: &HelperError) -> bool {
        e.kind == ARCHIVE_CHANGED || self.connection.lease_refused()
    }
    /// Every write of a scan starts here. Another sync can register a classifier or a
    /// historical glob at any time, so compare them under the write lock.
    fn begin(&self, archive: i64) -> Result<Write<'_>> {
        let tx = self.write()?;
        if let Some((id, globs)) = &self.rules.registered {
            let stored: Option<String> = tx.query_row(
                "SELECT historical_glob FROM external_archives WHERE id=?",
                [archive],
                |r| r.get(0),
            )?;
            if meta(&tx, &format!("{ARCHIVE_CLASSIFIER_PREFIX}{archive}"))?.as_deref() != *id
                || compile_globs(stored.as_deref()) != *globs
            {
                return Err(HelperError {
                    kind: ARCHIVE_CHANGED,
                    message: "another sync changed the classifier or the historical glob".into(),
                });
            }
        }
        Ok(tx)
    }
    /// Only explicit registrations made through this handle can supply a
    /// library caller's omitted list. Never reconstruct it from stored rows.
    pub(crate) fn direct_registrations(&self) -> Vec<PinnedArchive> {
        self.direct.borrow().clone()
    }
    pub(crate) fn register_all(&self, set: &ArchiveSet) -> Result<RegistrationOutcome> {
        let tx = self.write()?;
        let mut aliases = Vec::new();
        if let Some(reason) = set.check(&tx, &mut aliases)? {
            return Ok(RegistrationOutcome::Refused(reason));
        }
        // Without an archive the table stays away: a program that has no sqlite-vec
        // cannot copy a store that holds it.
        let any = !set.registrations.is_empty()
            || tx.query_row("SELECT EXISTS(SELECT 1 FROM external_archives)", [], |r| {
                r.get(0)
            })?;
        if self.connection.vec_available && any {
            ensure_external_vec_table(&tx, DEFAULT_EMBED_DIM)?;
        }
        if let Some(encoder) = set.review.as_ref().and_then(|r| r.encoder.as_ref()) {
            tx.execute(
                "INSERT OR IGNORE INTO external_store_meta(key,value) VALUES (?,?)",
                [EMBEDDING_FINGERPRINT_KEY, encoder],
            )?;
        }
        let stored: BTreeMap<String, (i64, String)> = tx
            .prepare(
                "SELECT a.slug,a.id,m.value FROM external_archives a
                 JOIN external_store_meta m ON m.key=? || CAST(a.id AS TEXT)",
            )?
            .query_map([ARCHIVE_CLASSIFIER_PREFIX], |r| {
                Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        // `for_archive` refuses these archives. Do not touch their rows here either.
        let refused = |slug: &str| {
            set.review.is_none()
                && stored
                    .get(slug)
                    .is_some_and(|(_, id)| !Classifier::known(id))
        };
        for (slug, root) in aliases.into_iter().filter(|(slug, _)| !refused(slug)) {
            tx.execute(
                "UPDATE external_archives SET root_path=? WHERE slug=?",
                [root, slug],
            )?;
        }
        let mut rows: Vec<(i64, String)> = Vec::new();
        let mut were_current = std::collections::BTreeSet::new();
        if set.plan == ArchivePlan::Standalone {
            rows = tx
                .prepare("SELECT id,slug FROM external_archives ORDER BY id")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (id, _) in rows.iter().filter(|(_, slug)| !refused(slug)) {
                tx.execute(
                    "UPDATE external_archives SET owner=?1 WHERE id=?2 AND owner IS NOT ?1",
                    rusqlite::params![format!("family:{}", set.source), id],
                )?;
            }
        }
        for (archive, _) in &set.registrations {
            if refused(&archive.slug) {
                rows.push((stored[&archive.slug].0, archive.slug.clone()));
                continue;
            }
            // Under the same write lock the reviewed paths have just matched.
            // Normalize spelling before register_in detects actual content moves.
            if set.plan == ArchivePlan::Reviewed {
                tx.execute(
                    "UPDATE external_archives SET root_path=?1 WHERE slug=?2 AND root_path IS NOT ?1",
                    rusqlite::params![archive.root_path, archive.slug],
                )?;
            }
            // Register deletes the version marker after a changed glob, and so does a
            // failed scan. Only this row tells them apart. A negative rowid leaves the
            // rowids of the lasting markers as they would be without it.
            if !self.staged {
                tx.execute(
                    "INSERT OR IGNORE INTO external_store_meta(rowid,key,value)
                     SELECT -id,?1 || CAST(id AS TEXT),'1' FROM external_archives
                     WHERE slug=?2 AND historical_glob IS NOT ?3",
                    rusqlite::params![
                        ARCHIVE_GLOB_CHANGED_PREFIX,
                        archive.slug,
                        joined(&archive.historical_glob)
                    ],
                )?;
            }
            let id = self.register_in(&tx, archive)?;
            if let Some(review) = &set.review
                && let Some(approved) = review.classifiers.get(&archive.slug)
                && tx.execute(
                    MARKER_UPSERT,
                    [&format!("{ARCHIVE_CLASSIFIER_PREFIX}{id}"), approved],
                )? > 0
            {
                // No document follows the new id yet. The next successful scan of any
                // route brings the version marker back.
                let key = format!("{ARCHIVE_METADATA_VERSION_PREFIX}{id}");
                if !outdated(meta(&tx, &key)?) {
                    were_current.insert(id);
                }
                tx.execute("DELETE FROM external_store_meta WHERE key=?", [&key])?;
            }
            rows.push((id, archive.slug.clone()));
        }
        // The whole selected set passed matches under BEGIN IMMEDIATE. Repair sources
        // even when hashes and metadata versions would skip every document below.
        for (id, _) in rows.iter().filter(|(_, slug)| !refused(slug)) {
            tx.execute(
                "UPDATE external_documents SET source_slug=?1
                 WHERE archive_id=?2 AND source_slug IS NOT ?1",
                rusqlite::params![set.source, id],
            )?;
        }
        tx.commit()?;
        rows.sort_by_key(|row| row.0);
        let rows = rows.into_iter().map(|(id, slug)| RegisteredArchive {
            id,
            classifier_id: match &set.review {
                Some(review) => review.classifiers.get(&slug).cloned(),
                None => stored.get(&slug).map(|(_, id)| id.clone()),
            },
            was_current: were_current.contains(&id),
            slug,
        });
        Ok(RegistrationOutcome::Registered(rows.collect()))
    }
    pub fn register(&self, a: &Registration) -> Result<i64> {
        let physical;
        let a = if let std::borrow::Cow::Owned(path) =
            crate::adoption_fs::resolve_ancestors(Path::new(&a.root_path))
        {
            physical = Registration {
                root_path: path
                    .into_os_string()
                    .into_string()
                    .map_err(|_| store_error("archive path is not UTF-8"))?,
                ..a.clone()
            };
            &physical
        } else {
            a
        };
        let tx = self.connection.conn.unchecked_transaction()?;
        let id = self.register_in(&tx, a)?;
        tx.commit()?;
        let mut direct = self.direct.borrow_mut();
        direct.retain(|(prior, _)| prior.slug != a.slug);
        if let Ok(id) = crate::adoption_fs::directory_identity(Path::new(&a.root_path)) {
            direct.push((a.clone(), Some(id)));
        }
        Ok(id)
    }
    fn register_in(&self, tx: &rusqlite::Transaction<'_>, a: &Registration) -> Result<i64> {
        use rusqlite::{OptionalExtension, params};
        if !["indexed", "immutable"].contains(&a.mode.as_str()) {
            return Err(HelperError {
                kind: "ValueError",
                message: format!("invalid mode {}", crate::executor_execute::repr(&a.mode)),
            });
        }
        let (inc, exc, hist) = (
            joined(&a.glob_include),
            joined(&a.glob_exclude),
            joined(&a.historical_glob),
        );
        let prior = tx.query_row(
            "SELECT root_path,glob_include,glob_exclude,historical_glob,chunk_size,chunk_overlap,
                    id,mode IS ?2 AND owner IS ?3
             FROM external_archives WHERE slug=?1", params![a.slug, a.mode, a.owner], |r| Ok((
                r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)?, r.get::<_, i64>(5)?,
                r.get::<_,i64>(6)?,r.get::<_,bool>(7)?))).optional()?;
        let content_changed = prior.as_ref().is_some_and(|p| {
            p.0 != a.root_path
                || p.1 != inc
                || p.2 != exc
                || p.4 != a.chunk_size
                || p.5 != a.chunk_overlap
        });
        if let Some(p) = &prior
            && !content_changed
            && p.3 == hist
            && p.7
        {
            return Ok(p.6);
        }
        let id: i64 = tx.query_row(
            "INSERT INTO external_archives
             (slug,root_path,mode,glob_include,glob_exclude,historical_glob,
              chunk_size,chunk_overlap,owner,created_at) VALUES (?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(slug) DO UPDATE SET root_path=excluded.root_path,mode=excluded.mode,
             glob_include=excluded.glob_include,glob_exclude=excluded.glob_exclude,
             historical_glob=excluded.historical_glob,chunk_size=excluded.chunk_size,
             chunk_overlap=excluded.chunk_overlap RETURNING id",
            params![
                a.slug,
                a.root_path,
                a.mode,
                inc,
                exc,
                hist,
                a.chunk_size,
                a.chunk_overlap,
                a.owner,
                (self.clock)()
            ],
            |r| r.get(0),
        )?;
        if let Some(p) = prior {
            tx.execute(
                "UPDATE external_archives SET owner=?1 WHERE id=?2 AND owner IS NOT ?1",
                params![a.owner, id],
            )?;
            if content_changed {
                tx.execute(
                    "INSERT OR REPLACE INTO external_store_meta(key,value) VALUES (?,'1')",
                    [format!("{ARCHIVE_CONTENT_REINDEX_PREFIX}{id}")],
                )?;
            }
            if content_changed || p.3 != hist {
                tx.execute(
                    "DELETE FROM external_store_meta WHERE key=?",
                    [format!("{ARCHIVE_METADATA_VERSION_PREFIX}{id}")],
                )?;
            }
        }
        Ok(id)
    }
    pub fn fetch_archive(&self, id: i64) -> Result<ArchiveRow> {
        use rusqlite::OptionalExtension;
        self.connection
            .conn
            .query_row(
                "SELECT slug,root_path,mode,glob_include,glob_exclude,historical_glob,
             chunk_size,chunk_overlap,owner FROM external_archives WHERE id=?",
                [id],
                |r| {
                    Ok(ArchiveRow {
                        id,
                        registration: Registration {
                            slug: r.get(0)?,
                            root_path: r.get(1)?,
                            mode: r.get(2)?,
                            glob_include: compile_globs(r.get::<_, Option<String>>(3)?.as_deref()),
                            glob_exclude: compile_globs(r.get::<_, Option<String>>(4)?.as_deref()),
                            historical_glob: compile_globs(
                                r.get::<_, Option<String>>(5)?.as_deref(),
                            ),
                            chunk_size: r.get(6)?,
                            chunk_overlap: r.get(7)?,
                            owner: r.get(8)?,
                        },
                    })
                },
            )
            .optional()?
            .ok_or_else(|| store_error(format!("archive_id {id} not found")))
    }
    pub fn read_file(&self, archive: &ArchiveRow, rel: &str) -> Result<(String, String, usize)> {
        Self::read_inside(&archive.registration.root_path, rel)
    }
    /// The text, hash and size of a file that lies inside its archive, for a scan and
    /// for a hit of a search.
    pub(crate) fn read_inside(root: &str, rel: &str) -> Result<(String, String, usize)> {
        let mut authored = PathBuf::from(root);
        if !authored.is_absolute() {
            authored = std::env::current_dir().map_err(regex_error)?.join(authored);
        }
        let root = crate::supply::resolve(&authored).map_err(|e| store_error(format!("{e:?}")))?;
        let path = root.join(rel);
        if path.is_symlink() {
            return Err(store_error(format!("{rel}: {LINK}")));
        }
        let resolved = crate::supply::resolve(&path).map_err(|e| store_error(format!("{e:?}")))?;
        if !resolved.starts_with(&root) {
            return Err(store_error(format!(
                "{rel}: resolved path escapes archive root"
            )));
        }
        let display_path = resolved
            .to_str()
            .ok_or_else(|| store_error("archive path is not UTF-8"))?
            .to_owned();
        let data = std::fs::read(&resolved).map_err(|e| HelperError {
            kind: if e.kind() == std::io::ErrorKind::NotFound {
                "FileNotFoundError"
            } else {
                "OSError"
            },
            message: if e.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "[Errno 2] No such file or directory: {}",
                    crate::executor_execute::repr(&shown(&display_path))
                )
            } else {
                e.to_string()
            },
        })?;
        let text = std::str::from_utf8(&data).map_err(|e| {
            let i = e.valid_up_to();
            let reason = if e.error_len().is_none() {
                "unexpected end of data"
            } else if (0xc2..=0xf4).contains(&data[i]) {
                "invalid continuation byte"
            } else {
                "invalid start byte"
            };
            store_error(format!(
                "{rel}: {NOT_UTF8}'utf-8' codec can't decode byte 0x{:02x} \
                in position {i}: {reason})",
                data[i]
            ))
        })?;
        Ok((text.into(), sha256(&data), data.len()))
    }
    fn document_metadata(&self, a: &ArchiveRow, rel: &str, text: &str) -> Result<Vec<Value>> {
        if let Some(classifier) = &self.rules.classifier {
            let c = classifier.classify(rel, text)?;
            return Ok(vec![
                serde_json::json!(self.source),
                serde_json::json!(c.category),
                serde_json::json!(c.layer),
                serde_json::json!(c.status),
                serde_json::json!(c.title),
                serde_json::json!(c.frontmatter_json),
            ]);
        }
        let logical = logical_metadata_path(&a.registration.root_path, rel);
        let category = derive_doc_category(&logical);
        let layer = derive_layer(&logical);
        let (title, fm) = extract_title_and_frontmatter(text);
        let front: Value = fm
            .as_deref()
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or(Value::Null);
        let field = |key: &str| python_strip(front[key].as_str().unwrap_or("")).to_lowercase();
        let historical = category == Some("archive")
            || HISTORICAL_STATUSES.contains(&field("status").as_str())
            || field("source") == "mirrored-summary"
            || matches_regex_any(
                &logical,
                &compile_pattern_set(&a.registration.historical_glob)?,
            )?;
        Ok(vec![
            serde_json::json!(self.source),
            serde_json::json!(category),
            serde_json::json!(layer),
            serde_json::json!(if historical { "expired" } else { "active" }),
            serde_json::json!(title),
            serde_json::json!(fm),
        ])
    }
    fn metadata_params(values: &[Value]) -> Vec<Option<&str>> {
        values.iter().map(Value::as_str).collect()
    }
    pub fn index_file(&self, a: &ArchiveRow, rel: &str) -> Result<i64> {
        self.index_file_with_vectors(a, rel, None, None)
    }
    pub fn index_file_with_vectors(
        &self,
        a: &ArchiveRow,
        rel: &str,
        embed_fn: Option<&mut EmbedFn<'_>>,
        batch_size: Option<usize>,
    ) -> Result<i64> {
        use rusqlite::params;
        let (text, hash, len) = self.read_file(a, rel)?;
        let chunks = chunk_text(
            &text,
            a.registration.chunk_size,
            a.registration.chunk_overlap,
        )?;
        let values = self.document_metadata(a, rel, &text)?;
        let m = Self::metadata_params(&values);
        let (vectors, complete) = self.vectors(None, &chunks, embed_fn, batch_size)?;
        let tx = self.begin(a.id)?;
        tx.execute(
            "INSERT INTO external_documents
            (archive_id,relative_path,file_hash,byte_len,vec_indexed_at,source_slug,
             doc_category,layer,status,title,frontmatter_json) VALUES (?,?,?,?,?,?,?,?,?,?,?)",
            params![
                a.id,
                rel,
                hash,
                len as i64,
                complete.then(|| (self.clock)()),
                m[0],
                m[1],
                m[2],
                m[3],
                m[4],
                m[5]
            ],
        )?;
        let id = tx.last_insert_rowid();
        self.insert_chunks(id, &chunks, &vectors)?;
        tx.commit()?;
        Ok(id)
    }
    /// The packed vector of each chunk, and whether the document is complete with them. A
    /// text that the stored document `doc` has already keeps its vector: one encoder made all
    /// vectors of the table. Only the other texts go to the service, which can take seconds,
    /// so this comes before the lease and the transaction.
    fn vectors(
        &self,
        doc: Option<i64>,
        chunks: &[Chunk],
        embed_fn: Option<&mut EmbedFn<'_>>,
        batch_size: Option<usize>,
    ) -> Result<(Vec<Option<Vec<u8>>>, bool)> {
        if !self.connection.vec_available {
            return Ok((vec![None; chunks.len()], false));
        }
        let stored = doc.map_or_else(|| Ok(BTreeMap::new()), |doc| self.stored_vectors(doc))?;
        let kept = |ch: &Chunk| stored.get(&ch.text_hash).cloned();
        let mut vectors: Vec<_> = chunks.iter().map(kept).collect();
        let Some(encode) = embed_fn else {
            let complete = !chunks.is_empty() && vectors.iter().all(Option::is_some);
            return Ok((vectors, complete));
        };
        let new = chunks.iter().zip(&vectors).filter(|(_, v)| v.is_none());
        let texts: Vec<_> = new.map(|(ch, _)| ch.text.clone()).collect();
        let mut embeddings = Vec::new();
        // Without a new text there is no request, and nothing counts for the limits.
        if !texts.is_empty() {
            let batch_size = batch_size.or(self.limits.and_then(chunks::Limits::send));
            let size = batch_size.filter(|n| *n > 0).unwrap_or(chunks::REQUEST);
            for batch in texts.chunks(size) {
                embeddings.extend(encode(batch)?);
            }
        }
        if embeddings.len() != texts.len() {
            return Err(store_error(format!(
                "embed_fn returned {} vectors for {} chunks",
                embeddings.len(),
                texts.len()
            )));
        }
        let holes = vectors.iter_mut().filter(|v| v.is_none());
        for (hole, vector) in holes.zip(&embeddings) {
            super::vector_index::validate_embedding(vector, DEFAULT_EMBED_DIM)
                .map_err(vector_error)?;
            *hole = Some(super::vector_index::pack_vector(vector));
        }
        Ok((vectors, true))
    }
    fn insert_chunks(&self, doc: i64, chunks: &[Chunk], vectors: &[Option<Vec<u8>>]) -> Result<()> {
        use rusqlite::params;
        let c = &self.connection.conn;
        for (ch, vector) in chunks.iter().zip(vectors) {
            c.execute(
                "INSERT INTO external_chunks
                (document_id,chunk_index,byte_start,byte_end,text_hash) VALUES (?,?,?,?,?)",
                params![
                    doc,
                    ch.chunk_index as i64,
                    ch.byte_start as i64,
                    ch.byte_end as i64,
                    ch.text_hash
                ],
            )?;
            let id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO external_chunks_fts(rowid,content) VALUES (?,?)",
                params![id, ch.text],
            )?;
            if let Some(vector) = vector {
                c.execute(
                    "INSERT INTO external_chunks_vec(rowid,embedding) VALUES (?,?)",
                    params![id, vector],
                )?;
            }
        }
        Ok(())
    }
    /// The vectors that went with it: 0 or 1.
    fn delete_chunk_rowid(&self, id: i64) -> Result<usize> {
        let c = &self.connection.conn;
        c.execute("DELETE FROM external_chunks_fts WHERE rowid=?", [id])?;
        if !self.connection.vec_available {
            return Ok(0);
        }
        Ok(c.execute("DELETE FROM external_chunks_vec WHERE rowid=?", [id])?)
    }
    /// How many chunks and how many vectors the document had.
    fn delete_document_chunks(&self, doc: i64) -> Result<(usize, usize)> {
        let c = &self.connection.conn;
        let ids = c
            .prepare("SELECT id FROM external_chunks WHERE document_id=?")?
            .query_map([doc], |r| r.get::<_, i64>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let (chunks, mut vectors) = (ids.len(), 0);
        for id in ids {
            vectors += self.delete_chunk_rowid(id)?;
        }
        Ok((chunks, vectors))
    }
    pub fn cascade_delete_document(&self, archive: i64, rel: &str) -> Result<()> {
        use rusqlite::{OptionalExtension, params};
        let tx = self.begin(archive)?;
        let doc = tx
            .query_row(
                "SELECT id FROM external_documents WHERE archive_id=? AND relative_path=?",
                params![archive, rel],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        if let Some(doc) = doc {
            self.delete_document_chunks(doc)?;
            tx.execute("DELETE FROM external_documents WHERE id=?", [doc])?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn reindex_if_changed(
        &self,
        a: &ArchiveRow,
        rel: &str,
        forced: bool,
        force_content: bool,
    ) -> Result<bool> {
        let refresh = if force_content {
            Refresh::Content
        } else if forced {
            Refresh::Metadata {
                keep_terminal: false,
                every: true,
            }
        } else {
            Refresh::Changed
        };
        self.reindex_with_vectors(a, rel, refresh, None, None)
    }
    /// Id and hash of the stored document.
    fn stored_document(&self, a: &ArchiveRow, rel: &str) -> Result<Option<(i64, String)>> {
        use rusqlite::OptionalExtension;
        let row = self.connection.conn.query_row(
            "SELECT id,file_hash FROM external_documents WHERE archive_id=? AND relative_path=?",
            rusqlite::params![a.id, rel],
            |r| Ok((r.get(0)?, r.get(1)?)),
        );
        Ok(row.optional()?)
    }
    fn reindex_with_vectors(
        &self,
        a: &ArchiveRow,
        rel: &str,
        refresh: Refresh,
        embed_fn: Option<&mut EmbedFn<'_>>,
        batch_size: Option<usize>,
    ) -> Result<bool> {
        use rusqlite::params;
        let (text, hash, len) = self.read_file(a, rel)?;
        let Some((doc, old_hash)) = self.stored_document(a, rel)? else {
            self.index_file_with_vectors(a, rel, embed_fn, None)?;
            return Ok(true);
        };
        if old_hash == hash && matches!(refresh, Refresh::Changed) {
            return Ok(false);
        }
        let values = self.document_metadata(a, rel, &text)?;
        let m = Self::metadata_params(&values);
        let metadata_only = match refresh {
            Refresh::Metadata {
                keep_terminal,
                every,
            } if old_hash == hash => Some((keep_terminal, every)),
            _ => None,
        };
        let chunks = if metadata_only.is_some() {
            vec![]
        } else {
            chunk_text(
                &text,
                a.registration.chunk_size,
                a.registration.chunk_overlap,
            )?
        };
        let (vectors, complete) = self.vectors(Some(doc), &chunks, embed_fn, batch_size)?;
        let tx = self.begin(a.id)?;
        let now = self.stored_document(a, rel)?;
        if !now.is_some_and(|(id, stored)| id == doc && (stored == old_hash || stored == hash)) {
            return Err(store_error(CHANGED_MEANWHILE));
        }
        tx.execute(
            "UPDATE external_documents SET source_slug=?1 WHERE id=?2 AND source_slug IS NOT ?1",
            params![m[0], doc],
        )?;
        let (mut written, mut bare) = (true, None);
        if let Some((keep_terminal, every)) = metadata_only {
            // Every classifier gives `expired` to the category `archive`, so in there it
            // is no operator's mark. No classifier gives `archived`.
            let rows = tx.execute(
                "UPDATE external_documents SET doc_category=n.c,layer=n.l,status=n.s,title=n.t,
                frontmatter_json=n.f FROM (SELECT ?1 c,?2 l,CASE WHEN ?6 AND (status='archived'
                OR status='expired' AND doc_category IS NOT 'archive')
                THEN status ELSE ?3 END s,?4 t,?5 f
                FROM external_documents WHERE id=?7) n
                WHERE id=?7 AND (?8 OR (doc_category,layer,status,title,frontmatter_json)
                IS NOT (n.c,n.l,n.s,n.t,n.f))",
                params![m[1], m[2], m[3], m[4], m[5], keep_terminal, doc, every],
            )?;
            written = rows > 0;
        } else {
            let had = self.delete_document_chunks(doc)?;
            bare = chunks::Bare::of(rel, had, &vectors);
            tx.execute("DELETE FROM external_chunks WHERE document_id=?", [doc])?;
            tx.execute(
                "UPDATE external_documents SET file_hash=?,byte_len=?,vec_indexed_at=?,
                doc_category=?,layer=?,status=?,title=?,frontmatter_json=?
                WHERE id=?",
                params![
                    hash,
                    len as i64,
                    complete.then(|| (self.clock)()),
                    m[1],
                    m[2],
                    m[3],
                    m[4],
                    m[5],
                    doc
                ],
            )?;
            self.insert_chunks(doc, &chunks, &vectors)?;
        }
        tx.commit()?;
        if let Some(limits) = self.limits {
            limits.bare.borrow_mut().extend(bare);
        }
        Ok(written)
    }
    pub fn vector_coverage(&self, archive: i64) -> Result<(i64, i64)> {
        let eligible = self.connection.conn.query_row(
            "SELECT COUNT(*) FROM external_chunks c
            JOIN external_documents d ON d.id=c.document_id WHERE d.archive_id=?",
            [archive],
            |r| r.get(0),
        )?;
        let indexed = if self.vector_absence().is_none() {
            self.connection.conn.query_row(
                "SELECT COUNT(*) FROM external_chunks_vec v
                JOIN external_chunks c ON c.id=v.rowid
                JOIN external_documents d ON d.id=c.document_id WHERE d.archive_id=?",
                [archive],
                |r| r.get(0),
            )?
        } else {
            0
        };
        Ok((indexed, eligible))
    }
    pub fn ensure_encoder_fingerprint(&self, fingerprint: Option<&str>) -> Result<()> {
        let requested = fingerprint.unwrap_or("").trim();
        if requested.is_empty() {
            return Err(store_error(
                "vector indexing requires an encoder fingerprint",
            ));
        }
        let stored = self.meta(EMBEDDING_FINGERPRINT_KEY)?;
        let count: i64 = self.connection.conn.query_row(
            "SELECT COUNT(*) FROM external_chunks_vec",
            [],
            |r| r.get(0),
        )?;
        if stored.as_deref() == Some(requested) {
            return Ok(());
        }
        if count > 0 {
            self.validate_encoder_fingerprint(Some(requested))?;
        }
        let _lease = self.connection.write_lease()?;
        self.connection.conn.execute(
            "INSERT OR REPLACE INTO external_store_meta(key,value) VALUES (?,?)",
            [EMBEDDING_FINGERPRINT_KEY, requested],
        )?;
        Ok(())
    }
    pub fn validate_encoder_fingerprint(&self, fingerprint: Option<&str>) -> Result<()> {
        let count: i64 = self.connection.conn.query_row(
            "SELECT COUNT(*) FROM external_chunks_vec",
            [],
            |r| r.get(0),
        )?;
        if count == 0 {
            return Ok(());
        }
        let requested = fingerprint.unwrap_or("").trim();
        if requested.is_empty() {
            return Err(store_error(
                "vector retrieval requires an encoder fingerprint",
            ));
        }
        let stored = self.meta(EMBEDDING_FINGERPRINT_KEY)?;
        if stored.is_none() {
            return Err(store_error(
                "existing vectors have no recorded encoder fingerprint; \
                build a fresh or versioned index",
            ));
        }
        if stored.as_deref() != Some(requested) {
            return Err(store_error(
                "encoder fingerprint differs from the active vector index; \
                build a fresh or versioned index",
            ));
        }
        Ok(())
    }
    pub fn replace_document_vectors(
        &self,
        archive: &ArchiveRow,
        doc: i64,
        rel: &str,
        expected_hash: &str,
        embed_fn: &mut EmbedFn<'_>,
    ) -> Result<()> {
        let changed =
            || store_error("source changed; run 'mir context sync' before vector backfill");
        let (text, hash, _) = self.read_file(archive, rel)?;
        if hash != expected_hash {
            return Err(changed());
        }
        let chunks = chunk_text(
            &text,
            archive.registration.chunk_size,
            archive.registration.chunk_overlap,
        )?;
        let (vectors, _) = self.vectors(Some(doc), &chunks, Some(embed_fn), None)?;
        let _lease = self.connection.write_lease()?;
        let tx = self.connection.conn.unchecked_transaction()?;
        self.delete_document_chunks(doc)?;
        tx.execute("DELETE FROM external_chunks WHERE document_id=?", [doc])?;
        self.insert_chunks(doc, &chunks, &vectors)?;
        // Another sync may have stored a newer text meanwhile. Under its hash no later
        // sync would ever replace the chunks of this one.
        let rows = tx.execute(
            "UPDATE external_documents SET vec_indexed_at=? WHERE id=? AND file_hash=?",
            rusqlite::params![(self.clock)(), doc, hash],
        )?;
        if rows == 0 {
            return Err(changed());
        }
        tx.commit()?;
        Ok(())
    }
    pub fn reindex_missing_vectors(
        &self,
        archive_id: i64,
        embed_fn: Option<&mut EmbedFn<'_>>,
        fingerprint: &str,
    ) -> Result<VectorReindexResult> {
        let encode = embed_fn
            .ok_or_else(|| store_error("missing-vector reindex requires an embedding function"))?;
        if !self.connection.vec_available {
            return Err(store_error("missing-vector reindex requires sqlite-vec"));
        }
        let archive = self.fetch_archive(archive_id)?;
        self.ensure_encoder_fingerprint(Some(fingerprint))?;
        let mut result = VectorReindexResult::default();
        for (doc, rel, hash, missing) in self.stored_documents(&archive.registration.slug)? {
            if missing.is_none() {
                result.unchanged += 1;
                continue;
            }
            // A changed file is not sent and so does not use up the limit of every run.
            if self.limits.is_some_and(|l| l.documents.get() == Some(0)) {
                continue;
            }
            match self.replace_document_vectors(&archive, doc, &rel, &hash, encode) {
                Ok(()) => result.reindexed += 1,
                Err(e) if self.ends_scan(&e) => return Err(e),
                Err(e) => result.failed.push((rel, e.message)),
            }
        }
        (result.indexed, result.eligible) = self.vector_coverage(archive_id)?;
        Ok(result)
    }
    fn drop_document(&self, archive: i64, rel: &str, result: &mut ScanResult) -> Result<()> {
        match self.cascade_delete_document(archive, rel) {
            Ok(()) => result.deleted += 1,
            Err(e) if self.ends_scan(&e) => return Err(e),
            Err(e) => result.failed.push((rel.into(), format!("delete: {e}"))),
        }
        Ok(())
    }
    pub fn scan(&self, id: i64, embed_fn: Option<&mut EmbedFn<'_>>) -> Result<ScanResult> {
        self.scan_with_vectors(id, embed_fn, None, None)
    }
    pub fn scan_with_vectors(
        &self,
        id: i64,
        mut embed_fn: Option<&mut EmbedFn<'_>>,
        fingerprint: Option<&str>,
        batch_size: Option<usize>,
    ) -> Result<ScanResult> {
        use std::collections::BTreeSet;
        let archive = self.fetch_archive(id)?;
        if embed_fn.is_some() && self.connection.vec_available {
            self.ensure_encoder_fingerprint(fingerprint)?;
        }
        let a = &archive.registration;
        let mut unread = Vec::new();
        let root = Path::new(&a.root_path);
        let fs: BTreeSet<_> = walk_archive(root, &a.glob_include, &a.glob_exclude, &mut unread)?
            .into_iter()
            .collect();
        let c = &self.connection.conn;
        let stored: BTreeSet<String> = c
            .prepare("SELECT relative_path FROM external_documents WHERE archive_id=?")?
            .query_map([id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        let meta = format!("{ARCHIVE_METADATA_VERSION_PREFIX}{id}");
        let content = format!("{ARCHIVE_CONTENT_REINDEX_PREFIX}{id}");
        let glob_changed = format!("{ARCHIVE_GLOB_CHANGED_PREFIX}{id}");
        let version = self.meta("schema_metadata_version")?;
        let was_current = self.rules.was_current.take();
        let refresh = if self.meta(&content)?.is_some() {
            Refresh::Content
        } else if self.meta(&meta)?.as_deref() == Some(INCOMPLETE_METADATA_VERSION) {
            Refresh::Changed
        } else if outdated(self.meta(&meta)?) {
            Refresh::Metadata {
                keep_terminal: self.rules.keep_terminal && self.meta(&glob_changed)?.is_none(),
                every: !was_current,
            }
        } else {
            Refresh::Changed
        };
        let mut result = ScanResult::default();
        for rel in stored.difference(&fs) {
            if unread
                .iter()
                .any(|(folder, _)| Path::new(rel).starts_with(folder))
            {
                continue;
            }
            self.drop_document(id, rel, &mut result)?;
        }
        let not_deleted = result.failed.len();
        for rel in fs.difference(&stored) {
            match self.index_file_with_vectors(
                &archive,
                rel,
                embed_fn.as_mut().map(|f| &mut **f as &mut EmbedFn<'_>),
                batch_size,
            ) {
                Ok(_) => result.inserted += 1,
                Err(e) if self.ends_scan(&e) => return Err(e),
                Err(e) => {
                    if let Some(reason) = without_text(rel, &e) {
                        result.skipped.push((rel.clone(), reason));
                        continue;
                    }
                    let reason = match self.stored_document(&archive, rel)? {
                        // The table takes a path once, so the other one is first.
                        Some(_) => CHANGED_MEANWHILE.into(),
                        None => e.to_string(),
                    };
                    result
                        .failed
                        .push((rel.clone(), format!("insert: {reason}")));
                }
            }
        }
        let not_inserted = result.failed.len() - not_deleted;
        for rel in fs.intersection(&stored) {
            match self.reindex_with_vectors(
                &archive,
                rel,
                refresh,
                embed_fn.as_mut().map(|f| &mut **f as &mut EmbedFn<'_>),
                batch_size,
            ) {
                Ok(true) => result.reindexed += 1,
                Ok(false) => result.unchanged += 1,
                Err(e) if self.ends_scan(&e) => return Err(e),
                Err(e) => match without_text(rel, &e) {
                    Some(reason) => {
                        self.drop_document(id, rel, &mut result)?;
                        result.skipped.push((rel.clone(), reason));
                    }
                    None => result.failed.push((rel.clone(), format!("reindex: {e}"))),
                },
            }
        }
        for (folder, reason) in unread {
            let folder = if folder.is_empty() {
                ".".into()
            } else {
                folder
            };
            result
                .failed
                .push((folder, format!("{NOT_LISTED}: {reason}")));
        }
        let tx = self.begin(id)?;
        // Bootstrap publishes a physical SQLite snapshot. REPLACE assigns the
        // released marker rowids. Live scans preserve unchanged markers.
        let marker_sql = if self.staged {
            "INSERT OR REPLACE INTO external_store_meta(key,value) VALUES (?,?)"
        } else {
            MARKER_UPSERT
        };
        // A document that was not inserted has no row, and in a scan for changes a document that
        // failed still has its old hash. The next scan finds both without the others.
        let refreshed = result.failed.len() == not_inserted || matches!(refresh, Refresh::Changed);
        if refreshed {
            let version = if result.failed.is_empty() {
                CURRENT_METADATA_VERSION
            } else {
                INCOMPLETE_METADATA_VERSION
            };
            tx.execute(
                "DELETE FROM external_store_meta WHERE key=?",
                [&glob_changed],
            )?;
            tx.execute(marker_sql, [&meta, version])?;
            tx.execute("DELETE FROM external_store_meta WHERE key=?", [&content])?;
        } else {
            tx.execute("DELETE FROM external_store_meta WHERE key=?", [&meta])?;
        }
        super::distill::link_documents(&tx, None)?;
        let versions = tx
            .prepare(
                "SELECT m.value FROM external_archives a
            LEFT JOIN external_store_meta m ON m.key=? || CAST(a.id AS TEXT)",
            )?
            .query_map([ARCHIVE_METADATA_VERSION_PREFIX], |r| {
                r.get::<_, Option<String>>(0)
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let current = int_ver(&Value::String(CURRENT_METADATA_VERSION.into()));
        let all_current = !versions.is_empty()
            && versions.iter().all(|v| {
                v.as_ref()
                    .is_some_and(|v| int_ver(&Value::String(v.clone())) >= current)
            });
        let global = if all_current {
            CURRENT_METADATA_VERSION.into()
        } else {
            int_ver(&Value::String(version.unwrap_or_default()))
                .min((current - 1).max(0))
                .to_string()
        };
        tx.execute(marker_sql, ["schema_metadata_version", &global])?;
        // A repeat scan with identical content and markers must not churn the clock.
        let changed = self.staged
            || result.inserted + result.reindexed + result.deleted > 0
            || !result.failed.is_empty();
        tx.execute(
            "UPDATE external_archives SET last_scanned_at=? WHERE id=? AND (last_scanned_at IS NULL OR ?)",
            rusqlite::params![(self.clock)(), id, changed],
        )?;
        tx.commit()?;
        Ok(result)
    }
    fn meta(&self, key: &str) -> Result<Option<String>> {
        meta(&self.connection.conn, key)
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Chunk {
    pub chunk_index: usize,
    pub text: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub text_hash: String,
}
pub fn chunk_text(raw: &str, size: i64, overlap: i64) -> Result<Vec<Chunk>> {
    if size <= 0 || overlap < 0 || overlap >= size {
        return Err(HelperError {
            kind: "ValueError",
            message: format!("invalid chunk params size={size} overlap={overlap}"),
        });
    }
    let (size, overlap) = (size as usize, overlap as usize);
    let mut offsets: Vec<_> = raw.char_indices().map(|(i, _)| i).collect();
    offsets.push(raw.len());
    let total = offsets.len() - 1;
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < total {
        let mut end = start.saturating_add(size).min(total);
        if end < total {
            let window = &raw[offsets[start]..offsets[end]];
            let paragraph = window
                .rfind(PARAGRAPH_BOUNDARY)
                .map(|i| window[..i].chars().count());
            if let Some(p) = paragraph.filter(|p| *p > overlap) {
                end = start + p + PARAGRAPH_BOUNDARY.len();
            } else if let Some(m) = captures(SENTENCE_BOUNDARY, window, false)
                .map_err(|e| regex_error(format!("{e:?}")))?
                .last()
            {
                let count = window[..m.end].chars().count();
                if count > overlap {
                    end = start + count;
                }
            }
        }
        let text = &raw[offsets[start]..offsets[end]];
        chunks.push(Chunk {
            chunk_index: chunks.len(),
            text: text.into(),
            byte_start: offsets[start],
            byte_end: offsets[end],
            text_hash: sha256(text.as_bytes()),
        });
        if end >= total {
            break;
        }
        start = end.saturating_sub(overlap);
    }
    Ok(chunks)
}
pub fn compile_globs(spec: Option<&str>) -> Vec<String> {
    spec.unwrap_or_default()
        .split(',')
        .map(python_strip)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
pub fn matches_any(rel: &str, patterns: &[String]) -> Result<bool> {
    for p in patterns {
        // fnmatch normalizes case and path separators on Windows.
        let (p, rel) = if cfg!(windows) {
            (
                p.replace('/', "\\").to_lowercase(),
                rel.replace('/', "\\").to_lowercase(),
            )
        } else {
            (p.clone(), rel.to_owned())
        };
        if crate::executor_verifier::matches(&p, &rel).map_err(regex_error)? {
            return Ok(true);
        }
    }
    Ok(false)
}
pub fn logical_metadata_path(archive_root: &str, rel: &str) -> String {
    if METADATA_ROOTS
        .iter()
        .any(|r| rel == *r || rel.starts_with(&format!("{r}/")))
    {
        return rel.into();
    }
    let name = Path::new(archive_root)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if METADATA_ROOTS.contains(&name) {
        if rel.is_empty() {
            name.into()
        } else {
            format!("{name}/{rel}")
        }
    } else {
        rel.into()
    }
}
pub fn is_history_path(rel: &str) -> bool {
    rel.contains("/_archive/")
        || rel.starts_with("docs/_archive/")
        || rel.starts_with("_archive/")
        || captures(&TASK_HISTORY_RE.replace('$', r"(?:\n)?\z"), rel, false)
            .is_ok_and(|m| !m.is_empty())
}
pub fn is_within_path_scope(rel: &str, scope: &str) -> Result<bool> {
    let normalized = python_strip(scope).replace('\\', "/");
    let mut normalized = normalized.as_str();
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest;
    }
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.split('/').any(|p| p == "..")
    {
        return Ok(false);
    }
    if normalized.contains(['*', '?', '[']) {
        return matches_any(rel, &[normalized.into()]);
    }
    let base = normalized.trim_end_matches('/');
    Ok(rel == base || rel.starts_with(&format!("{base}/")))
}
pub fn derive_doc_category(rel: &str) -> Option<&'static str> {
    if is_history_path(rel) {
        return Some("archive");
    }
    [
        ("docs/decisions/", "decision"),
        (".ai-harness/", "harness-rule"),
        ("tasks/", "task"),
        ("docs/", "doc"),
    ]
    .into_iter()
    .find_map(|(prefix, value)| rel.starts_with(prefix).then_some(value))
}
pub fn derive_layer(rel: &str) -> Option<&'static str> {
    if is_history_path(rel) {
        return Some("episodic");
    }
    [
        ("docs/", "semantic"),
        (".ai-harness/", "procedural"),
        ("tasks/", "working"),
    ]
    .into_iter()
    .find_map(|(prefix, value)| rel.starts_with(prefix).then_some(value))
}
pub fn glob_to_regex(pattern: &str) -> Result<String> {
    let mut out = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '*' && chars.peek() == Some(&'*') {
            chars.next();
            if chars.peek() == Some(&'/') {
                chars.next();
                out.push_str("(?:.*/)?");
            } else {
                out.push_str(".*");
            }
        } else {
            match c {
                '*' => out.push_str("[^/]*"),
                '?' => out.push_str("[^/]"),
                '.' | '+' | '^' | '$' | '(' | ')' | '{' | '}' | '|' | '\\' => {
                    out.push('\\');
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
    }
    out.push('$');
    // Compile now, like re.compile; retain Python's diagnostic for an unclosed class.
    if let Err(error) = captures(&archive_regex(&out), "", false) {
        if let Some(i) = out.find('[').filter(|i| !out[*i..].contains(']')) {
            return Err(regex_error(format!(
                "unterminated character set at position {i}"
            )));
        }
        return Err(regex_error(format!("{error:?}")));
    }
    Ok(out)
}
// Python reads `[`, `&&` and `~~` inside a class as literals; Rust nests or combines sets.
fn python_regex_to_rust(re: &str) -> String {
    let chars: Vec<_> = re.chars().collect();
    let (mut out, mut i, mut class) = (String::new(), 0, false);
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if c == '\\' {
            out.push(c);
            out.extend(chars.get(i));
            i += 1;
        } else if !class && c == '[' {
            class = true;
            out.push(c);
            if chars.get(i) == Some(&'^') {
                out.push('^');
                i += 1;
            }
            if chars.get(i) == Some(&']') {
                out.push_str("\\]");
                i += 1;
            }
        } else if class && c == ']' {
            class = false;
            out.push(c);
        } else {
            if matches!(c, '[' | '&' | '~') && class {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

// Preserve Python pattern text in records, adapting only the compiled matcher.
fn archive_regex(pattern: &str) -> String {
    let body = python_regex_to_rust(pattern.strip_suffix('$').unwrap_or(pattern));
    format!("{body}(?:\n)?\\z")
}

pub fn compile_pattern_set(patterns: &[String]) -> Result<Vec<String>> {
    patterns.iter().map(|p| glob_to_regex(p)).collect()
}
pub fn matches_regex_any(rel: &str, compiled: &[String]) -> Result<bool> {
    for p in compiled {
        if captures(&archive_regex(p), rel, false)
            .map_err(|e| regex_error(format!("{e:?}")))?
            .iter()
            .any(|m| m.start == 0)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
/// What lies below `folder`, without following links. A folder that does not give its whole
/// content goes to `unread`; one that is gone meanwhile is no error.
fn rglob(folder: &Path, out: &mut Vec<PathBuf>, unread: &mut Vec<(PathBuf, String)>) {
    let listed = (|| {
        let entries = std::fs::read_dir(folder)?.collect::<std::io::Result<Vec<_>>>()?;
        // Without the right to search the folder it still lists names, but no file is found.
        if let Some(entry) = entries.first() {
            entry.path().symlink_metadata()?;
        }
        Ok::<_, std::io::Error>(entries)
    })();
    let entries = match listed {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            unread.push((folder.into(), e.to_string()));
            return;
        }
    };
    out.extend(entries.iter().map(|e| e.path()));
    for entry in entries {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            rglob(&entry.path(), out, unread);
        }
    }
}
/// Whether the globs can name a document below `folder`.
fn may_hold(folder: &str, include: &[String], exclude: &[String]) -> Result<bool> {
    let reaches = |glob: &String| {
        let mut parts = glob.split('/').peekable();
        for name in folder.split('/') {
            let part = parts.next().unwrap_or_default();
            if part.contains("**") {
                return true;
            }
            // The last part names the document itself.
            if parts.peek().is_none() || !part.contains(['*', '?', '[']) && part != name {
                return false;
            }
        }
        true
    };
    if folder.is_empty() {
        return Ok(true);
    }
    let deep = format!("{folder}/_/_");
    Ok((include.is_empty() || include.iter().any(reaches))
        && !matches_regex_any(&deep, &compile_pattern_set(exclude)?)?)
}
/// The documents of an archive. `unread` gets each folder that can hold some and was not
/// listed, relative to the root, with the reason.
pub fn walk_archive(
    root: &Path,
    include: &[String],
    exclude: &[String],
    unread: &mut Vec<(String, String)>,
) -> Result<Vec<String>> {
    let mut folders = Vec::new();
    let found = walk_archive_with(root, include, exclude, |root| {
        let mut paths = Vec::new();
        rglob(root, &mut paths, &mut folders);
        for (folder, _) in &mut folders {
            *folder = folder.strip_prefix(root).unwrap_or(folder).into();
        }
        Ok(paths)
    })?;
    for (folder, reason) in folders {
        let parts: Vec<_> = folder.iter().map(|part| part.to_string_lossy()).collect();
        let folder = parts.join("/");
        if may_hold(&folder, include, exclude)? {
            unread.push((folder, reason));
        }
    }
    Ok(found)
}
/// Inject the Path.rglob listing boundary, preserving its supplied order.
pub fn walk_archive_with(
    root: &Path,
    include: &[String],
    exclude: &[String],
    listing: impl FnOnce(&Path) -> std::io::Result<Vec<PathBuf>>,
) -> Result<Vec<String>> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let root = root.canonicalize().map_err(regex_error)?;
    let inc = compile_pattern_set(include)?;
    let exc = compile_pattern_set(exclude)?;
    let mut out = Vec::new();
    for path in listing(&root).map_err(regex_error)? {
        if !path.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(&root)
            .map_err(regex_error)?
            .to_str()
            .ok_or_else(|| regex_error("archive path is not UTF-8"))?
            .split(std::path::MAIN_SEPARATOR)
            .collect::<Vec<_>>()
            .join("/");
        if !inc.is_empty() && !matches_regex_any(&rel, &inc)? {
            continue;
        }
        if !exc.is_empty() && matches_regex_any(&rel, &exc)? {
            continue;
        }
        out.push(rel);
    }
    Ok(out)
}
pub fn int_ver(value: &Value) -> i64 {
    match value {
        Value::Bool(b) => i64::from(*b),
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(-1),
        Value::String(s) => {
            // Python int accepts Unicode decimal digits and single intervening underscores.
            let mut normalized = String::new();
            for c in s.trim().chars() {
                let digit = captures(r"^\d$", &c.to_string(), false).is_ok_and(|m| !m.is_empty());
                if digit {
                    let mut zero = c as u32;
                    while char::from_u32(zero.saturating_sub(1)).is_some_and(|p| {
                        captures(r"^\d$", &p.to_string(), false).is_ok_and(|m| !m.is_empty())
                    }) {
                        zero -= 1;
                    }
                    normalized.push(char::from(b'0' + ((c as u32 - zero) % 10) as u8));
                } else {
                    normalized.push(c);
                }
            }
            let bytes = normalized.as_bytes();
            if bytes.iter().enumerate().any(|(i, b)| {
                *b == b'_'
                    && (i == 0
                        || i + 1 == bytes.len()
                        || !bytes[i - 1].is_ascii_digit()
                        || !bytes[i + 1].is_ascii_digit())
            }) {
                return -1;
            }
            normalized.replace('_', "").parse().unwrap_or(-1)
        }
        _ => -1,
    }
}
pub fn extract_title_and_frontmatter(text: &str) -> (Option<String>, Option<String>) {
    let Ok(fm) = _parse_frontmatter(text) else {
        return (None, None);
    };
    // Render each ordered field with the existing Python JSON text helper.
    let encoded = (!fm.is_empty()).then(|| {
        format!(
            "{{{}}}",
            fm.iter()
                .map(|(k, v)| format!("{}: {}", render(&Value::String(k.clone())), render(v)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    let title = fm
        .iter()
        .find(|(k, _)| k == "title")
        .and_then(|(_, v)| v.as_str())
        .map(python_strip)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            captures(FIRST_HEADING_RE, text, false)
                .ok()?
                .first()?
                .groups
                .get(1)?
                .as_deref()
                .map(python_strip)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    (title, encoded)
}
pub fn doc_created_ordinal(frontmatter: Option<&str>) -> i64 {
    doc_created_value(frontmatter.and_then(|s| crate::python_json::parse(s).ok()))
}
fn doc_created_value(fm: Option<crate::python_json::Value>) -> i64 {
    fn ordinal(s: &str) -> Option<i64> {
        let s: String = s.chars().take(10).collect();
        if !s.is_ascii() {
            return None;
        }
        let b = s.as_bytes();
        let digits = |part: &[u8]| -> Option<i64> {
            if part.is_empty() || !part.iter().all(u8::is_ascii_digit) {
                return None;
            }
            std::str::from_utf8(part).ok()?.parse().ok()
        };
        let year = digits(b.get(..4)?)?;
        if !(1..=9999).contains(&year) {
            return None;
        }
        let before = |y: i64| {
            let n = y - 1;
            365 * n + n / 4 - n / 100 + n / 400
        };
        let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
        let rest = &s[4..];
        let week_form = rest
            .strip_prefix("-W")
            .map(|r| (true, r))
            .or_else(|| rest.strip_prefix('W').map(|r| (false, r)));
        if let Some((dashed, r)) = week_form {
            let week = digits(r.as_bytes().get(..2)?)?;
            let day = match (dashed, r.as_bytes().get(2..)?) {
                (_, []) => 1,
                (true, [b'-', d]) | (false, [d]) => digits(&[*d])?,
                _ => return None,
            };
            let jan4 = before(year) + 4;
            let max = if (before(year) % 7 == 3) || (before(year) % 7 == 2 && leap(year)) {
                53
            } else {
                52
            };
            if !(1..=max).contains(&week) || !(1..=7).contains(&day) {
                return None;
            }
            return Some(jan4 - (jan4 - 1) % 7 + (week - 1) * 7 + day - 1);
        }
        let (month, day) = if b.len() == 10 && b[4] == b'-' && b[7] == b'-' {
            (digits(&b[5..7])?, digits(&b[8..10])?)
        } else if b.len() == 8 {
            (digits(&b[4..6])?, digits(&b[6..8])?)
        } else {
            return None;
        };
        let mut months = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        months[1] += i64::from(leap(year));
        if !(1..=12).contains(&month) || !(1..=months[month as usize - 1]).contains(&day) {
            return None;
        }
        Some(before(year) + months[..month as usize - 1].iter().sum::<i64>() + day)
    }
    let Some(fm) = fm else {
        return 0;
    };
    let Some(created) = fm.get("created") else {
        return 0;
    };
    if !created.truthy() {
        return 0;
    }
    let text: String = created.py_str().chars().take(10).collect();
    ordinal(&text).unwrap_or(0)
}

/// Metadata-only search result; callers reread snippets from the archive.
#[derive(Debug)]
pub struct SearchHit {
    pub archive_slug: String,
    pub relative_path: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub score: f64,
    pub status: String,
    pub root: String,
    pub file_hash: String,
}
/// What a search looks for. The hits in one of the `own` paths come first.
pub(crate) struct Question<'a> {
    pub(crate) query: &'a str,
    pub(crate) k: i64,
    /// Only documents in one of these paths, or all if there is none.
    pub(crate) scopes: &'a [String],
    pub(crate) own: &'a [String],
    pub(crate) history: bool,
    /// The folder that the paths start from.
    pub(crate) project: &'a Path,
}
pub fn search_fts(
    conn: &rusqlite::Connection,
    query: &str,
    k: i64,
    scopes: &[String],
    history: bool,
) -> std::result::Result<Vec<SearchHit>, Box<dyn std::error::Error>> {
    let question = Question {
        query,
        k,
        scopes,
        own: &[],
        history,
        project: Path::new(""),
    };
    search_ranked(conn, &question, None)
}
fn search_ranked(
    conn: &rusqlite::Connection,
    question: &Question<'_>,
    embed: Option<&mut EmbedFn<'_>>,
) -> std::result::Result<Vec<SearchHit>, Box<dyn std::error::Error>> {
    use std::collections::{BTreeMap, BTreeSet};
    let &Question {
        query,
        k,
        scopes,
        own: own_paths,
        history,
        project,
    } = question;
    if k <= 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT c.id, a.slug, a.root_path, d.relative_path, c.byte_start, c.byte_end,
         d.status, d.file_hash
         FROM external_chunks c
         JOIN external_documents d ON d.id=c.document_id
         JOIN external_archives a ON a.id=d.archive_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            SearchHit {
                archive_slug: r.get(1)?,
                root: r.get(2)?,
                relative_path: r.get(3)?,
                byte_start: r.get::<_, i64>(4)? as usize,
                byte_end: r.get::<_, i64>(5)? as usize,
                status: r.get(6)?,
                file_hash: r.get(7)?,
                score: 0.0,
            },
        ))
    })?;
    let (mut candidates, mut own) = (BTreeMap::new(), BTreeSet::new());
    for row in rows {
        let (id, hit) = row?;
        let logical = logical_metadata_path(&hit.root, &hit.relative_path);
        if !history && (hit.status != "active" || is_history_path(&logical)) {
            continue;
        }
        // A path may also start in the folder of the archive.
        let named = scope::repository_path(project, &hit.root, &hit.relative_path);
        let inside = |path: &String| -> Result<bool> {
            Ok(is_within_path_scope(&logical, path)? || is_within_path_scope(&named, path)?)
        };
        if !scopes.is_empty() {
            let mut allowed = false;
            for scope in scopes {
                allowed |= inside(scope)?;
            }
            if !allowed {
                continue;
            }
        }
        let is_own = |path: &String| inside(path).unwrap_or(false);
        if own_paths.iter().any(is_own) {
            own.insert(id);
        }
        candidates.insert(id, (hit, 0));
    }
    if candidates.is_empty() && (!history || !scopes.is_empty()) {
        return Ok(Vec::new());
    }
    let target = k.saturating_mul(3) as usize;
    let mut vectors = Vec::new();
    if let Some(encode) = embed {
        let encoded = encode(&[query.into()])?;
        if encoded.len() != 1 {
            return Err(Box::new(HelperError {
                kind: "ValueError",
                message: if encoded.is_empty() {
                    "not enough values to unpack (expected 1, got 0)"
                } else {
                    "too many values to unpack (expected 1)"
                }
                .into(),
            }));
        }
        super::vector_index::validate_embedding(&encoded[0], DEFAULT_EMBED_DIM)?;
        let total = conn.query_row("SELECT COUNT(*) FROM external_chunks", [], |r| {
            r.get::<_, i64>(0)
        })? as usize;
        let mut limit = target.min(total);
        while limit > 0 {
            let rows =
                super::vector_index::knn(conn, &encoded[0], limit as i64, "external_chunks_vec")?;
            let count = rows.len();
            vectors = rows
                .into_iter()
                .filter(|(id, _)| candidates.contains_key(id))
                .collect();
            if vectors.len() >= target.min(candidates.len()) || count < limit || limit >= total {
                break;
            }
            limit = total.min((limit + 1).max(limit * 2));
        }
        vectors.truncate(target);
        if !own.is_empty() {
            let nearest = own::nearest(conn, &encoded[0], &own, target)?;
            let listed: BTreeSet<_> = vectors.iter().map(|(id, _)| *id).collect();
            vectors.extend(nearest.into_iter().filter(|(id, _)| !listed.contains(id)));
        }
        vectors.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    }
    let safe = super::question::Question::new(query, super::distill::tokens).any();
    let mut stmt = conn.prepare(
        "SELECT rowid, rank FROM external_chunks_fts
        WHERE external_chunks_fts MATCH ? ORDER BY rank, rowid ASC",
    )?;
    let fts = stmt
        .query_map([safe], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let fts = fts
        .into_iter()
        .filter(|(id, _)| candidates.contains_key(id));
    for ranked in [vectors, own::keep(fts, &own, target)] {
        let (mut previous, mut tie) = (None, 0);
        for (position, (id, rank)) in ranked.into_iter().enumerate() {
            if previous != Some(rank) {
                tie = position;
                previous = Some(rank);
            }
            if let Some((hit, _)) = candidates.get_mut(&id) {
                hit.score += 1.0 / (60.0 + tie as f64);
            }
        }
    }
    let mut candidates = candidates
        .into_iter()
        .filter(|(_, (hit, _))| hit.score > 0.0)
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    // Read ranking metadata only for scored rows, as in the reference.
    let mut metadata = conn.prepare("SELECT d.frontmatter_json FROM external_chunks c JOIN external_documents d ON d.id=c.document_id WHERE c.id=?")?;
    for (id, (_, created)) in &mut candidates {
        let raw = metadata.query_row([*id], |r| r.get::<_, rusqlite::types::Value>(0))?;
        let fm = match raw {
            rusqlite::types::Value::Text(s) => crate::python_json::parse(&s).ok(),
            rusqlite::types::Value::Blob(b) => {
                crate::mir_cli::bootstrap_adoption::json_bytes_codepoints(&b)
                    .ok()
                    .and_then(|points| crate::python_json::parse_codepoints(points).ok())
            }
            _ => None,
        };
        *created = doc_created_value(fm);
    }
    candidates.sort_by(|a, b| {
        own.contains(&b.0)
            .cmp(&own.contains(&a.0))
            .then(b.1.0.score.total_cmp(&a.1.0.score))
            .then(b.1.1.cmp(&a.1.1))
            .then(a.0.cmp(&b.0))
    });
    candidates.truncate(k as usize);
    Ok(candidates.into_iter().map(|(_, (hit, _))| hit).collect())
}

#[test]
fn a_source_handle_keeps_the_stated_absence() {
    use super::store::{ConnectOptions, VecLoading, connect};
    let options = ConnectOptions {
        timeout: None,
        vec_loading: VecLoading::Bundled,
    };
    let folder = tempfile::tempdir().unwrap();
    let connection = connect(&folder.path().join("memory.db"), options).unwrap();
    let store = ExternalStore::for_reading(&connection, &String::new).unwrap();
    assert!(store.vector_absence().is_some());
    let source = store.for_source("another source");
    assert_eq!(source.vector_absence(), store.vector_absence());
}
