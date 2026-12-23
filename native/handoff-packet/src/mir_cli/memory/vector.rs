//! `memory backfill-vec`: a vector for every fact that a plain query can show.
use super::{Caller, Error, Output, missing, option_like, python_path};
use crate::executor_execute::repr;
use crate::mir_cli::{argparse, context::python_k, context_sync};
use crate::mir_core::config::loader;
use crate::mir_core::memory::fact_vectors::{Plan, validate};
use crate::mir_core::memory::store;
use std::path::{Path, PathBuf};

const OPTIONS: &[&str] = &["--help", "--dry-run", "--limit", "--batch-size", "--db"];
const USAGE: &str = "usage: mir memory backfill-vec [-h] [--dry-run] [--limit LIMIT]
                               [--batch-size BATCH_SIZE] [--db DB]\n";
const HELP: &str = "
Stores a vector for every fact that `mir memory query` can show.
--dry-run only counts, --limit caps the facts (default: all),
--batch-size is the number of facts in one request (default: 64).\n";
type Values<'a> = std::collections::BTreeMap<&'static str, &'a str>;

fn fail(message: String) -> Output {
    let text = format!("{USAGE}mir memory backfill-vec: error: {message}\n");
    (2, vec![], text.into())
}
fn parse<'a>(argv: &[&'a str], caller: Caller<'a>) -> Result<Values<'a>, Output> {
    let (mut unknown, mut values) = (caller.unknown(), Values::new());
    let mut argv = argv[1..].iter().copied().peekable();
    while let Some(token) = argv.next() {
        let name = argparse::resolve(token, OPTIONS).map_err(fail)?;
        let explicit = token.split_once('=').map(|(_, value)| value);
        let value = match name.unwrap_or_default() {
            "--help" if explicit.is_none() => {
                return Err((0, format!("{USAGE}{HELP}").into(), vec![]));
            }
            "--dry-run" if explicit.is_none() => "",
            "--dry-run" | "--help" | "" => {
                unknown.push(token);
                continue;
            }
            name => explicit
                .or_else(|| argv.next_if(|next| !option_like(next)))
                .ok_or_else(|| fail(format!("argument {name}: expected one argument")))?,
        };
        values.extend(name.map(|name| (name, value)));
    }
    if unknown.is_empty() {
        return Ok(values);
    }
    let message = format!("unrecognized arguments: {}", unknown.join(" "));
    Err(super::diagnostic(&message, true))
}
fn number(values: &Values, name: &str, default: i64, least: i64) -> Result<i64, Output> {
    let Some(value) = values.get(name) else {
        return Ok(default);
    };
    let number = python_k(value).flatten().filter(|n| *n >= least);
    number.ok_or_else(|| {
        fail(format!(
            "argument {name}: invalid int value: {}",
            repr(value)
        ))
    })
}

/// The embedding settings of the project that owns `db`, or the line with which
/// `context sync` refuses its configuration.
pub(super) fn embedding(db: &Path, cwd: &Path) -> Result<serde_json::Value, Output> {
    let db = cwd.join(db);
    let root = db
        .ancestors()
        .nth(1 + usize::from(db.ends_with(".mir/memory.db")));
    let home = std::env::var_os("HOME").map_or_else(|| cwd.to_owned(), PathBuf::from);
    match loader::load_config(root, &home, cwd) {
        Ok(config) => Ok(config.to_dict()["memory"]["embedding"].take()),
        Err(e) if e.class == "ValueError" => Err((1, vec![], format!("ValueError: {e}\n").into())),
        Err(e) => Err((
            2,
            format!("invalid memory configuration: {e}\n").into(),
            vec![],
        )),
    }
}
/// The vector that the service gives for one text, or why there is none.
pub(super) fn encode(settings: &serde_json::Value, text: &str) -> Result<Option<Vec<f64>>, String> {
    let mut service = context_sync::backend(settings).map_err(|e| e.to_string())?;
    let vectors = service.encode(&[text.into()]).map_err(|e| e.message)?;
    validate(&vectors, 1).map_err(|e| e.to_string())?;
    Ok(vectors.into_iter().next())
}
pub(super) const LOADED: store::ConnectOptions = store::ConnectOptions {
    timeout: None,
    vec_loading: store::VecLoading::Bundled,
};
pub(super) fn failed(error: Error) -> Output {
    let text = format!("{}: {error}\n", error.python_class());
    (1, vec![], text.into())
}

pub(super) fn backfill(argv: &[&str], caller: Caller) -> Result<Output, Output> {
    let values = parse(argv, caller)?;
    let limit = number(&values, "--limit", -1, i64::MIN)?;
    let size = number(&values, "--batch-size", 64, 1)? as usize;
    let cwd = std::env::current_dir().map_err(|e| failed(Error(e.into())))?;
    let default = cwd.join(".mir/memory.db");
    let db = &python_path(values.get("--db").map_or(&default, Path::new));
    if !db.is_file() {
        return Err(missing(db));
    }
    let settings = embedding(db, &cwd)?;
    if settings["enabled"] != true {
        let line = "error: memory backfill-vec requires memory.embedding.enabled=true\n";
        return Err((2, vec![], line.into()));
    }
    let encoder = settings["fingerprint"].as_str().unwrap_or_default().trim();
    let read = |c: &store::Connection| Ok(Plan::new(&c.conn, encoder, limit)?);
    let mut plan =
        store::read(db, &store::lock_root(), LOADED, read).map_err(|e| failed(Error(e.into())))?;
    let (total, mut dry_run, mut result) = (plan.missing.len(), "True", Ok(()));
    if !values.contains_key("--dry-run") {
        (dry_run, result) = ("False", run(&mut plan, db, &settings, size));
    }
    let line = plan.counts.line(total, dry_run);
    // The batches before a failure are committed, so their counts are the answer.
    match result.map_err(|e| caller.refused("backfill-vec", [db, db], e)) {
        Ok(()) => Ok((0, line.into(), vec![])),
        Err(refused) => refused.map_err(|e| (1, line.into(), failed(e).2)),
    }
}

/// The service answers for a batch before its write takes the lease.
fn run(
    plan: &mut Plan,
    db: &Path,
    settings: &serde_json::Value,
    size: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let write = |plan: &mut Plan, batch: &[_], vectors: &[_]| {
        let store = |c: &store::Connection| Ok(plan.store(&c.conn, batch, vectors));
        store::write(db, &store::lock_root(), LOADED, store)?
    };
    let missing = std::mem::take(&mut plan.missing);
    let planned = std::mem::take(&mut plan.counts);
    if missing.is_empty() {
        return match planned.removed {
            0 => Ok(()),
            _ => write(plan, &[], &[]),
        };
    }
    let service = context_sync::backend(settings);
    let mut service = service.map_err(|e| format!("embedding backend unavailable: {e}"))?;
    for batch in missing.chunks(size) {
        let texts: Vec<_> = batch.iter().map(|(_, text)| text.clone()).collect();
        let vectors = service.encode(&texts).map_err(|e| e.message)?;
        validate(&vectors, texts.len())?;
        write(plan, batch, &vectors)?;
    }
    Ok(())
}
