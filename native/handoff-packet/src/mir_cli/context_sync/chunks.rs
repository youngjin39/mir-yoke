//! `sync --reindex-missing-vectors`, counted before it starts or done in parts.
use super::{Output, UNVERIFIED, older_schema_outcome, refused};
use crate::mir_core::memory::{
    approval::Mismatch,
    external_store::{ArchiveSet, ExternalStore, HelperError, chunks::Limits},
    store::{self, ledger},
};
use std::path::Path;

pub(super) const COMMAND: &str = "backfill-vectors";
/// An option of `sync`. Only the full name is known, so that every released spelling stays.
pub(super) const BATCH: &str = "--embed-batch-size";
const USAGE: &str = "usage: mir context backfill-vectors [-h] [--dry-run] [--limit N]\n                                    [--batch-size N] [--db DB]\n";
const HELP: &str = "\nembeds every document again that has a chunk without a vector\n\noptions:\n  -h, --help      show this help message and exit\n  --dry-run       count all that is missing; ask no service and write nothing\n  --limit N       documents to send in this run (default: all)\n  --batch-size N  texts in one request (default: a whole document)\n  --db DB\n";

pub(super) fn count(option: &str, value: &str) -> Result<usize, String> {
    let number = value.parse().ok().filter(|n| *n > 0);
    let value = crate::executor_execute::repr(value);
    let message = format!("argument {option}: {value} is not a whole number of at least 1");
    number.ok_or(message)
}

/// The limits, `--dry-run` and the value of `--db`, or the answer that ends the command.
pub(super) fn parse<'a>(argv: &[&'a str]) -> Result<(Limits, bool, Option<&'a str>), Output> {
    let usage = |error| {
        let error = format!("{USAGE}mir context {COMMAND}: error: {error}\n");
        (2, String::new(), error)
    };
    let (mut limits, mut dry_run, mut db) = (Limits::default(), false, None);
    let mut rest = argv.iter().copied();
    while let Some(token) = rest.next() {
        let split = token.split_once('=').map(|(a, b)| (a, Some(b)));
        let (name, value) = split.unwrap_or((token, None));
        let mut value = || value.or_else(|| rest.next()).unwrap_or_default();
        match name {
            "-h" | "--help" => return Err((0, format!("{USAGE}{HELP}"), String::new())),
            "--dry-run" if name == token => dry_run = true,
            "--db" => db = Some(value()),
            "--limit" => limits.documents = Some(count(name, value()).map_err(usage)?).into(),
            "--batch-size" => limits.texts = Some(count(name, value()).map_err(usage)?),
            _ => return Err(usage(format!("unrecognized arguments: {token}"))),
        }
    }
    Ok((limits, dry_run, db))
}

/// The answer of a dry run, or the one that ends it. The files are read after the lease on
/// the database has ended: a writer waits only a few seconds for it.
pub(super) fn plan(
    db: &Path,
    root: &Path,
    preflight: impl Fn(&rusqlite::Connection) -> Result<Result<ArchiveSet, Mismatch>, String>,
) -> Result<Output, Output> {
    let failed = |e: HelperError| (1, String::new(), format!("{}: {e}\n", e.kind));
    let stored = |c: &store::Connection| -> Result<Vec<_>, Output> {
        match ledger::check_schema(&c.conn) {
            Ok(true) => (),
            Ok(false) => return Err(older_schema_outcome(root, "017")),
            Err(_) => return Err((2, UNVERIFIED.into(), String::new())),
        }
        let set = preflight(&c.conn).map_err(|e| (1, String::new(), e + "\n"))?;
        let clock = String::new;
        let es = ExternalStore::for_reading(c, &clock).map_err(failed)?;
        let archives = set.map_err(refused)?.registrations.into_iter();
        archives
            .map(|(a, _)| Ok((es.stored_documents(&a.slug).map_err(failed)?, a)))
            .collect()
    };
    let options = store::ConnectOptions {
        timeout: None,
        vec_loading: store::VecLoading::Bundled,
    };
    let read = store::read(db, &store::lock_root(), options, |c| Ok(stored(c)));
    let mut out = String::new();
    for (documents, archive) in read.map_err(|e| failed(e.into()))?? {
        let (mut waiting, mut chunks, mut changed) = (0, 0, Vec::new());
        for (_, path, stored, missing) in documents {
            // A file that is gone or unreadable differs from the stored text as well.
            let file = ExternalStore::read_inside(&archive.root_path, &path);
            if !file.is_ok_and(|(_, hash, _)| hash == stored) {
                let line = format!("  [changed] {path}: run 'mir context sync' first\n");
                changed.push(line);
            } else if let Some(missing) = missing {
                waiting += 1;
                chunks += missing;
            }
        }
        let (slug, count) = (archive.slug, changed.len());
        out += &format!("{slug}: documents={waiting} chunks={chunks} changed={count}\n");
        out += &changed.concat();
    }
    if out.is_empty() {
        out += "no archives configured\n";
    }
    Ok((0, out, String::new()))
}
