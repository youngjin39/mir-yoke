//! Console admission for context sync with configured oMLX embedding.
use super::argparse::{names, parent_help};
use crate::{
    executor_execute::repr,
    mir_core::{
        config::loader,
        memory::{
            approval::{self, Mismatch},
            backends::omlx_http,
            classifier::Classifier,
            external_store, family, store,
            store::ledger,
        },
    },
    windows_path::shown,
};
use std::path::{Path, PathBuf};
mod chunks;
const UNVERIFIED: &str = "archive sync refused: unverified memory.db schema\n";
/// Every command with its line in the help. The console refuses all others before it
/// dispatches one, so a command that is missing here cannot run.
const COMMANDS: &[(&str, &str)] = &[
    (
        "pull",
        "find passages of the documents and facts of the project",
    ),
    (
        "sync",
        "renew the search index after documents were added or changed",
    ),
    (chunks::COMMAND, "embed the chunks that have no vector"),
];
pub(super) fn usage() -> String {
    format!("usage: mir context [-h] {{{}}} ...\n", names(COMMANDS, ","))
}
const SYNC: &str = "usage: mir context sync [-h] [--reindex-missing-vectors] [--db DB]\n                        [--project-root PROJECT_ROOT] [--embed-batch-size N]\n                        [--scan-approval FILE]\n";
const OPTIONS: &[&str] = &[
    "--help",
    "--reindex-missing-vectors",
    "--db",
    "--project-root",
];
type Output = (i32, String, String);

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    root: PathBuf,
    database: PathBuf,
    slug: String,
    approval: approval::ScanApproval,
    #[serde(default, deserialize_with = "present")]
    previous_slug: Option<String>,
    /// The encoder of the chunk vectors that the store already holds.
    #[serde(default, deserialize_with = "present")]
    encoder: Option<String>,
}

// Only omission means no previous identity or encoder. An explicit null is invalid.
fn present<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    // Keep a present non-string distinct from omission so the grammar check
    // below can identify the invalid field without echoing its value.
    let value: serde_json::Value = serde::Deserialize::deserialize(de)?;
    Ok(Some(value.as_str().unwrap_or_default().to_owned()))
}

pub(super) struct ReviewedFamily {
    pub family: family::Family,
    pub previous_slug: Option<String>,
    pub index: external_store::ReviewedIndex,
}

fn reviewed_config(
    file: &Path,
    root: &Path,
    db: &Path,
    home: &Path,
) -> Result<(serde_json::Value, ReviewedFamily), Mismatch> {
    let config = root.join("harness_a.toml");
    for (path, check) in [(file, "review"), (config.as_path(), "archive-list")] {
        if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
            return Err(Mismatch::new(check));
        }
    }
    if store::admit(db).is_err() || !db.is_file() {
        return Err(Mismatch::new("database"));
    }
    let json = std::fs::read(file).map_err(|_| Mismatch::new("review"))?;
    let review: Review = serde_json::from_slice(&json).map_err(|_| Mismatch::new("review"))?;
    if review.root != root {
        return Err(Mismatch::new("root"));
    }
    if review.database != db.canonicalize().map_err(|_| Mismatch::new("database"))? {
        return Err(Mismatch::new("database"));
    }
    // Serde also accepts positional structs. Only a named field can authorize a rename.
    if let Some(previous) = &review.previous_slug
        && (!json.trim_ascii_start().starts_with(b"{")
            || previous == &review.slug
            || !family::valid_slug(previous))
    {
        return Err(Mismatch::new("previous-name"));
    }
    if review.encoder.as_deref().is_some_and(|encoder| {
        encoder.is_empty() || encoder.trim() != encoder || encoder.chars().any(char::is_control)
    }) {
        return Err(Mismatch::new("encoder"));
    }
    let admission =
        family::admit_resolved(root, &review.slug).map_err(|_| Mismatch::new("family"))?;
    let text = std::fs::read_to_string(config).map_err(|_| Mismatch::new("config"))?;
    let family = admission.verify().map_err(|_| Mismatch::new("family"))?;
    let plan = approval::approve_detailed(root, &family, Some(&text), &review.approval)?;
    if loader::resolve_memory_db(root, &plan.config, home).map_err(|_| Mismatch::new("database"))?
        != review.database
    {
        return Err(Mismatch::new("database"));
    }
    let mut cfg = plan.config.to_dict();
    let mut classifiers = std::collections::BTreeMap::new();
    for (i, item) in plan.archives().iter().enumerate() {
        let slug = &item.archive.slug;
        Classifier::new(root, item).map_err(|e| Mismatch::from(e).at(slug))?;
        classifiers.insert(slug.clone(), item.classifier_id.clone());
        cfg["memory"]["external_archives"][i]["root"] = item.archive.root.clone().into();
    }
    let embedding = &cfg["memory"]["embedding"];
    let configured = (embedding["enabled"] == true)
        .then(|| embedding["fingerprint"].as_str().unwrap_or_default().into());
    Ok((
        cfg,
        ReviewedFamily {
            family,
            previous_slug: review.previous_slug,
            index: external_store::ReviewedIndex {
                classifiers,
                encoder: review.encoder,
                configured,
            },
        },
    ))
}

fn refused(reason: Mismatch) -> Output {
    let (code, out) = super::context::refused(reason);
    (code, out, String::new())
}

// A normal ledger read of a closed WAL database can leave a new empty WAL and
// SHM. Only SQLite can safely retire them, under its own last-connection lock.
fn closed_database(db: &Path) -> Option<store::SnapshotFileState> {
    let db = db.canonicalize().ok()?;
    let mut shm = db.as_os_str().to_owned();
    shm.push("-shm");
    let state = store::immutable_snapshot_state(&db).ok()?;
    if state["wal"].is_some() || state["journal"].is_some() || Path::new(&shm).try_exists().ok()? {
        return None;
    }
    state["database"]
}

fn notice_reader(
    db: &Path,
    closed: Option<store::SnapshotFileState>,
) -> rusqlite::Result<rusqlite::Connection> {
    use rusqlite::{Connection, OpenFlags};
    let new_empty_wal = closed.is_some_and(|before| {
        db.canonicalize()
            .ok()
            .and_then(|path| store::immutable_snapshot_state(&path).ok())
            .is_some_and(|state| {
                state["database"].as_ref() == Some(&before)
                    && state["journal"].is_none()
                    && state["wal"].as_ref().is_some_and(|wal| wal.size() == 0)
            })
    });
    if new_empty_wal {
        // No CREATE, journal-mode pragma or DDL. Allow normal SQLite close on
        // this verified file, with SQL writes disabled before the first read.
        let reader = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        reader.pragma_update(None, "query_only", true)?;
        return Ok(reader);
    }
    Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
}
fn diag(sync: bool, message: &str) -> Output {
    (
        2,
        String::new(),
        format!(
            "{}mir context{}: error: {message}\n",
            if sync { SYNC.to_owned() } else { usage() },
            if sync { " sync" } else { "" }
        ),
    )
}
fn invalid(action: &str) -> Output {
    let (action, names) = (repr(action), names(COMMANDS, ", "));
    let message = format!("argument action: invalid choice: {action} (choose from {names})");
    diag(false, &message)
}
fn help(sync: bool) -> Output {
    let text = if sync {
        SYNC.to_owned()
            + "\noptions:\n  -h, --help            show this help message and exit\n  --reindex-missing-vectors\n                        explicitly backfill missing vector rows; never falls\n                        back to FTS-only\n  --db DB\n  --project-root PROJECT_ROOT\n  --embed-batch-size N  texts in one request (default: 32)\n  --scan-approval FILE  apply a reviewed archive plan\n"
    } else {
        usage() + &parent_help(COMMANDS)
    };
    (0, text, String::new())
}
pub(super) fn python_path(raw: &Path) -> PathBuf {
    let normalized: PathBuf = raw
        .components()
        .filter(|c| *c != std::path::Component::CurDir)
        .collect();
    let bytes = raw.as_os_str().as_encoded_bytes();
    if bytes.starts_with(b"//") && !bytes.starts_with(b"///") {
        let mut spelling = std::ffi::OsString::from("/");
        spelling.push(normalized);
        return PathBuf::from(spelling);
    }
    if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    }
}
pub(super) fn option_like(s: &str) -> bool {
    option_like_with(s, OPTIONS)
}
pub(super) fn option_like_with(s: &str, options: &[&str]) -> bool {
    // CPython argparse: ^-\d+$|^-\d*\.\d+$ (including its final-newline anchor).
    let negative = s.strip_suffix('\n').unwrap_or(s);
    let negative = negative.strip_prefix('-').is_some_and(|n| {
        let digits = |v: &str| {
            !v.is_empty()
                && v.chars().all(|c| {
                    // The pinned Python 3.12 regex uses Unicode 15, not 16.
                    crate::python_decimal::decimal_digit(c).is_some()
                        && !matches!(c as u32, 0x10d40..=0x10d49 | 0x116d0..=0x116e3
                                | 0x11bf0..=0x11bf9 | 0x16130..=0x16139 | 0x16d70..=0x16d79
                                | 0x1ccf0..=0x1ccf9 | 0x1e5f1..=0x1e5fa)
                })
        };
        digits(n)
            || n.split_once('.')
                .is_some_and(|(a, b)| (a.is_empty() || digits(a)) && digits(b))
    });
    // Known options and prefixes precede the space fallback in _parse_optional.
    let name = s.split_once('=').map_or(s, |(name, _)| name);
    let known = s.starts_with("-h")
        || options
            .iter()
            .any(|o| name.starts_with("--") && o.starts_with(name));
    s.len() > 1 && s.starts_with('-') && (known || (!negative && !s.contains(' ')))
}
/// A project that carries its own Mir owns the database: migrating it would stop that
/// Mir, so the sync is skipped. Anywhere else migrating is the repair and the exit fails.
fn older_schema_outcome(root: &Path, older: &str) -> Output {
    let latest = store::latest_schema_version().unwrap_or_default();
    if root.join("src/mir/core/engine/memory/migrations").is_dir() {
        return (
            0,
            format!(
                "archive sync skipped: memory.db schema {older} is older than this Mir \
                 ({latest}); the project carries its own Mir, database left untouched\n"
            ),
            String::new(),
        );
    }
    (
        2,
        format!(
            "memory.db schema {older} is older than this Mir ({latest}) — run 'mir migrate up' first\n"
        ),
        String::new(),
    )
}
pub fn console(argv: &[&str], path: impl Fn(&Path) -> PathBuf) -> Output {
    console_parent(argv, path, &[])
}
fn console_parent(
    argv: &[&str],
    path: impl Fn(&Path) -> PathBuf,
    parent_unknown: &[&str],
) -> Output {
    let Some(&action) = argv.first() else {
        return diag(false, "the following arguments are required: action");
    };
    let known = |token: &str| COMMANDS.iter().any(|command| command.0 == token);
    if !known(action) && !option_like(action) {
        return invalid(action);
    }
    let mut sync = false;
    if action == "pull" {
        return match super::context::console_parent(argv, Path::new("/"), &path, parent_unknown) {
            Ok((code, out, err)) => (
                code,
                String::from_utf8_lossy(&out).into(),
                String::from_utf8_lossy(&err).into(),
            ),
            Err(e) => {
                let e = match e.downcast::<rusqlite::Error>() {
                    Ok(e) => store::Error::Sql(*e).into(),
                    Err(e) => e,
                };
                let message = if let Some(error) = e.downcast_ref::<store::Error>() {
                    format!("{}: {error}\n", error.python_class())
                } else {
                    format!("{e}\n")
                };
                (1, String::new(), message)
            }
        };
    }
    let (mut db, mut root, mut reindex) = (None, None, false);
    let mut review = None;
    let (mut unknown, mut i) = (parent_unknown.to_vec(), 0);
    let (mut limits, mut dry_run) = (external_store::chunks::Limits::default(), false);
    if action == chunks::COMMAND {
        (limits, dry_run, db) = match chunks::parse(&argv[1..]) {
            Ok(parsed) => parsed,
            Err(answer) => return answer,
        };
        (sync, reindex, i) = (true, true, argv.len());
    }
    while let Some(&token) = argv.get(i) {
        i += 1;
        if !sync && i > 1 && known(token) {
            return console_parent(&argv[i - 1..], path, &unknown);
        }
        if !sync && token == "sync" {
            sync = true;
            continue;
        }
        if token == "--"
            && !sync
            && let Some(next) = argv.get(i)
        {
            return invalid(next);
        }
        if token == "--" {
            unknown.extend_from_slice(&argv[i - 1..]);
            break;
        }
        if token.starts_with("-h") && !token.starts_with("--") {
            if let Some(value) = short_help_error(token) {
                return diag(
                    sync,
                    &format!(
                        "argument -h/--help: ignored explicit argument {}",
                        repr(value)
                    ),
                );
            }
            return help(sync);
        }
        let (name, explicit) = token
            .split_once('=')
            .map_or((token, None), |(a, b)| (a, Some(b)));
        let name = if name == "-h" { "--help" } else { name };
        let matches: Vec<_> = OPTIONS
            .iter()
            .filter(|o| {
                (sync || **o == "--help")
                    && (**o == name || (name.starts_with("--") && o.starts_with(name)))
            })
            .collect();
        let option = match matches.as_slice() {
            [] if sync && ["--scan-approval", chunks::BATCH].contains(&name) => name,
            [o] if sync || **o == "--help" => **o,
            [] | [_] => {
                if !sync && !option_like(token) {
                    return invalid(token);
                }
                unknown.push(token);
                continue;
            }
            _ => {
                return diag(
                    sync,
                    &format!(
                        "ambiguous option: {name} could match {}",
                        matches.iter().map(|s| **s).collect::<Vec<_>>().join(", ")
                    ),
                );
            }
        };
        if ["--help", "--reindex-missing-vectors"].contains(&option) {
            if let Some(v) = explicit {
                let label = if option == "--help" {
                    "-h/--help"
                } else {
                    option
                };
                return diag(
                    sync,
                    &format!("argument {label}: ignored explicit argument {}", repr(v)),
                );
            }
            if option == "--help" {
                return help(sync);
            }
            reindex = true;
            continue;
        }
        let value = if let Some(v) = explicit {
            v
        } else {
            let Some(&v) = argv.get(i).filter(|v| !option_like(v)) else {
                return diag(sync, &format!("argument {option}: expected one argument"));
            };
            i += 1;
            v
        };
        if option == "--scan-approval" {
            if review.replace(value).is_some() {
                return refused(Mismatch::new("review"));
            }
        } else if option == chunks::BATCH {
            limits.texts = match chunks::count(option, value) {
                Ok(texts) => Some(texts),
                Err(message) => return diag(sync, &message),
            };
        } else if option == "--db" {
            db = Some(value);
        } else {
            root = Some(value);
        }
    }
    if !unknown.is_empty() {
        return diag(
            false,
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    if !sync {
        return diag(false, "the following arguments are required: action");
    }
    let result = (|| -> Result<Output, String> {
        let needs_cwd = db.is_none()
            || root.map_or_else(
                || db.is_some_and(|p| Path::new(p).is_relative()),
                |p| Path::new(p).is_relative(),
            );
        let cwd = if needs_cwd {
            std::env::current_dir().map_err(|e| cwd_error(e).trim_end_matches('\n').to_owned())?
        } else {
            PathBuf::from("/")
        };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| cwd.clone());
        let explicit_db = db.is_some() && root.is_none();
        let db = db
            .map(|s| python_path(&path(Path::new(s))))
            .unwrap_or_else(|| cwd.join(".mir/memory.db"));
        let parent = db.parent().unwrap_or(Path::new("."));
        // Resolve the parent once for both admission and root inference. Keep
        // the database leaf as supplied, including a linked memory.db.
        let parent = if parent.file_name().is_some_and(|n| n == ".mir") {
            // The project's own spelling names its root. A linked .mir must
            // reach the Profile check, which refuses it.
            parent.to_path_buf()
        } else {
            loader::resolve_path(
                &cwd,
                &crate::executor_text::os_text(parent.as_os_str()),
                &home,
            )
            // An unresolvable parent keeps the lexical spelling, so the root
            // resolver and the missing-database refusal below decide as before.
            .unwrap_or_else(|_| parent.to_path_buf())
        };
        let inferred = if db.file_name().is_some_and(|n| n == "memory.db")
            && parent.file_name().is_some_and(|n| n == ".mir")
        {
            parent.parent().unwrap_or(Path::new("."))
        } else {
            parent.as_path()
        };
        let root = root
            .map(|s| path(Path::new(if s.is_empty() { "." } else { s })))
            .unwrap_or_else(|| inferred.to_owned());
        let root = loader::resolve_path(
            &cwd,
            &crate::executor_text::os_text(cwd.join(root).as_os_str()),
            &home,
        )
        .map_err(|e| format!("OSError: {e}"))?;
        let missing = || {
            let shown = shown(crate::executor_text::os_text(db.as_os_str()));
            let line = format!("no memory.db at {shown} — run 'mir migrate up' first\n");
            (2, line, String::new())
        };
        if !db.is_file() {
            return Ok(missing());
        }
        let (cfg, family) = if let Some(file) = review {
            match reviewed_config(&path(Path::new(file)), &root, &db, &home) {
                Ok((cfg, family)) => (cfg, Some(family)),
                Err(reason) => return Ok(refused(reason)),
            }
        } else {
            match loader::load_config(Some(&root), &home, &cwd) {
                Ok(c) => (c.to_dict(), None),
                Err(e) if e.class == "ValueError" => {
                    return Ok((1, String::new(), format!("ValueError: {e}\n")));
                }
                Err(e) => {
                    return Ok((
                        2,
                        format!("invalid memory configuration: {e}\n"),
                        String::new(),
                    ));
                }
            }
        };
        let limited = action == chunks::COMMAND || limits.texts.is_some();
        if limited && cfg["memory"]["embedding"]["enabled"] != true {
            return Ok((2, super::context::DISABLED.into(), String::new()));
        }
        let preflight = |reader: &rusqlite::Connection| -> Result<_, String> {
            use super::context::SyncRoute;
            let route = family
                .as_ref()
                .map_or(SyncRoute::Daily, SyncRoute::Reviewed);
            let mut set = super::context::archive_set(&cfg, &root, &home, route)
                .map_err(|e| format!("{}: {e}", e.kind))?;
            // The standalone library --db route has no project manifest.
            // An explicit empty project list must not select stored paths.
            if explicit_db
                && family.is_none()
                && parent.file_name().is_none_or(|n| n != ".mir")
                && matches!(root.join("harness_a.toml").try_exists(), Ok(false))
                && set.registrations.is_empty()
            {
                set.plan = external_store::ArchivePlan::Standalone;
            }
            match set
                .mismatch(reader)
                .map_err(|e| format!("{}: {e}", e.kind))?
            {
                Some(reason) => Ok(Err(reason)),
                None => Ok(Ok(set)),
            }
        };
        if dry_run {
            return Ok(chunks::plan(&db, &root, preflight).unwrap_or_else(|refusal| refusal));
        }
        // The path was admitted as it is written; from here on it is only opened.
        let db = store::own_name(&db).map_err(|e| format!("{}: {e}", e.python_class()))?;
        // A normal read can create WAL sidecars even on a closed database.
        // This preview can veto a scan, never admit a schema or ignore a live WAL.
        let preview = match store::connect_read_only(&db) {
            Ok(reader)
                if reader
                    .conn
                    .prepare("SELECT historical_glob FROM external_archives LIMIT 0")
                    .is_ok() =>
            {
                match preflight(&reader.conn)? {
                    Ok(set) => Some(set),
                    Err(reason) => return Ok(refused(reason)),
                }
            }
            _ => None,
        };
        let closed = preview
            .as_ref()
            .filter(|set| {
                set.plan == external_store::ArchivePlan::Project && set.registrations.is_empty()
            })
            .and_then(|_| closed_database(&db));
        let verified = match ledger::inspect(&db) {
            Ok(ledger::Schema::Current(verified)) => verified,
            Ok(ledger::Schema::Legacy017) => return Ok(older_schema_outcome(&root, "017")),
            Err(store::Error::Snapshot(_)) => {
                return Ok((2, UNVERIFIED.into(), String::new()));
            }
            Err(e) => return Err(format!("{}: {e}", e.python_class())),
        };
        let read_only = || {
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|e| format!("OperationalError: {e}"))
        };
        let set = if let Some(set) = preview {
            set
        } else {
            match preflight(&read_only()?)? {
                Ok(set) => set,
                Err(reason) => return Ok(refused(reason)),
            }
        };
        // A populated registry is evidence for a notice, never a fallback plan.
        // Count through a live reader before writer configuration or vector DDL.
        if set.plan == external_store::ArchivePlan::Project
            && set.registrations.is_empty()
            && let Some(notice) = notice_reader(&db, closed)
                .and_then(|reader| super::context::unconfigured(&reader))
                .map_err(|e| format!("OperationalError: {e}"))?
        {
            return Ok((0, notice, String::new()));
        }
        let conn = match verified.connect_sync(&store::lock_root()) {
            Ok(conn) => conn,
            Err(_) if !db.is_file() => return Ok(missing()),
            Err(e) => return Err(format!("{}: {e}", e.python_class())),
        };
        let stderr = if conn.vec_available {
            String::new()
        } else {
            format!(
                "sqlite-vec unavailable, FTS5-only mode: {}\n",
                conn.vec_reason
            )
        };
        let clock = crate::executor_execute::utc_now;
        let mut es = external_store::ExternalStore::for_sync(&conn, &clock);
        es.limits = Some(&limits);
        let emb = &cfg["memory"]["embedding"];
        let instance = std::cell::RefCell::new(
            None::<omlx_http::OmlxHttpBackend<super::embedding_http::HttpTransport>>,
        );
        let mut encode = |texts: &[String]| {
            instance
                .borrow_mut()
                .as_mut()
                .ok_or_else(|| external_store::HelperError {
                    kind: "RuntimeError",
                    message: "embedding provider unavailable".into(),
                })?
                .encode(texts)
                .map_err(|e| external_store::HelperError {
                    kind: "RuntimeError",
                    message: e.message,
                })
        };
        let result = super::context::sync_set(&es, &cfg, &set, reindex, || {
            if emb["enabled"] == true {
                *instance.borrow_mut() = Some(backend(emb)?);
                Ok(Some(&mut encode))
            } else {
                Ok(None)
            }
        });
        drop(es);
        // The close folds the WAL into the database, so it is a write like the others.
        // Everything is committed: without a lease the connection closes as it always did.
        let last = (!conn.lease_refused()).then(|| conn.write_lease());
        drop(conn);
        drop(last);
        let bare = limits.notice(emb["enabled"] == true);
        match result {
            Ok((code, out)) => Ok((code, out + &bare, stderr)),
            Err(e) => Ok((1, bare, format!("{stderr}{}: {e}\n", e.kind))),
        }
    })();
    result.unwrap_or_else(|e| (1, String::new(), format!("{e}\n")))
}

pub(super) fn cwd_error(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        "FileNotFoundError: [Errno 2] No such file or directory\n".into()
    } else {
        format!("OSError: {e}\n")
    }
}

pub(super) fn short_help_error(token: &str) -> Option<&str> {
    let tail = token.strip_prefix('-')?.trim_start_matches('h');
    tail.strip_prefix('=')
        .or_else(|| tail.starts_with('-').then_some(tail))
}

type Client = omlx_http::OmlxHttpBackend<super::embedding_http::HttpTransport>;

/// The client of the embedding service, or why there is none, without a secret of an address.
pub(super) fn backend(emb: &serde_json::Value) -> Result<Client, external_store::HelperError> {
    client(emb).map_err(|mut e| {
        e.message = omlx_http::without_secrets(&e.message);
        e
    })
}

fn client(emb: &serde_json::Value) -> Result<Client, external_store::HelperError> {
    let error = |kind, message| external_store::HelperError { kind, message };
    let url = emb["base_url"].as_str().unwrap_or_default();
    // A `/` in a password puts a piece of it where the host and the port are read.
    let invalid = |address: &str, name: &str, part: &str| {
        let part = if address.contains('@') {
            String::new()
        } else {
            format!(": {}", repr(part))
        };
        error("InvalidURL", format!("Invalid {name}{part}"))
    };
    if url.chars().count() > 65536 {
        return Err(error("InvalidURL", "URL too long".into()));
    }
    if let Some((position, c)) = url.chars().enumerate().find(|(_, c)| c.is_ascii_control()) {
        return Err(error(
            "InvalidURL",
            format!(
                "Invalid non-printable ASCII character in URL, {} at position {position}.",
                repr(&c.to_string())
            ),
        ));
    }
    let authority = url
        .split_once("://")
        .map(|(_, s)| s.split(['/', '?', '#']).next().unwrap_or_default());
    if let Some(authority) = authority {
        let host = authority.rsplit('@').next().unwrap_or_default();
        let hostname = host.split(':').next().unwrap_or_default();
        let parts: Vec<_> = hostname.split('.').collect();
        if parts.len() == 4
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            && hostname.parse::<std::net::Ipv4Addr>().is_err()
        {
            return Err(invalid(url, "IPv4 address", hostname));
        }
        if host.starts_with('[')
            && let Some((address, _)) = host.split_once(']')
        {
            let (ip, scope) = address[1..].split_once('%').unwrap_or((&address[1..], ""));
            if ip.parse::<std::net::Ipv6Addr>().is_err()
                || (address.contains('%') && (scope.is_empty() || scope.contains('%')))
            {
                return Err(invalid(url, "IPv6 address", &format!("{address}]")));
            }
        }
        if let Some((_, port)) = host.rsplit_once(':').filter(|_| !host.ends_with(']'))
            && !port.is_empty()
            && super::context::python_k(port).is_none()
        {
            return Err(invalid(url, "port", port));
        }
    }
    let key = std::env::var_os(emb["api_key_env"].as_str().unwrap_or_default()).unwrap_or_default();
    let mut header: Vec<u32> = emb["auth_scheme"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .map(u32::from)
        .collect();
    header.push(32);
    header.extend(crate::executor_text::os_points(&key));
    if !key.is_empty()
        && let Some(position) = header.iter().position(|c| *c > 127)
    {
        let end = position
            + header
                .iter()
                .skip(position)
                .take_while(|c| **c > 127)
                .count();
        let detail = if end == position + 1 {
            // Without the character, for it belongs to the key.
            format!("character in position {position}")
        } else {
            format!("characters in position {position}-{}", end - 1)
        };
        return Err(error(
            "UnicodeEncodeError",
            format!("'ascii' codec can't encode {detail}: ordinal not in range(128)"),
        ));
    }
    if let Some(file) = std::env::var_os("SSL_CERT_FILE").filter(|s| !s.is_empty()) {
        let pem = std::fs::read(file).map_err(|e| {
            let text = crate::executor_brief_profile::python_os_error_message(&e, Path::new(""));
            error("OSError", text.strip_suffix(": ''").unwrap_or(&text).into())
        })?;
        // Bounded trust-file admission for the cited no-certificate input.
        // TLS and malformed certificate payloads remain outside this transport.
        if ![
            b"-----BEGIN CERTIFICATE-----".as_slice(),
            b"-----BEGIN TRUSTED CERTIFICATE-----",
            b"-----BEGIN X509 CRL-----",
        ]
        .iter()
        .any(|marker| pem.windows(marker.len()).any(|w| w == *marker))
        {
            return Err(error(
                "SSLError",
                "[X509: NO_CERTIFICATE_OR_CRL_FOUND] no certificate or crl found (_ssl.c:4106)"
                    .into(),
            ));
        }
    }
    // httpx constructs environment proxy mounts before NO_PROXY selection.
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        let proxy = std::env::var(name).unwrap_or_default();
        if proxy.is_empty() {
            continue;
        }
        if name == "ALL_PROXY" && proxy.starts_with("ftp://") {
            return Err(error(
                "ValueError",
                format!("Unknown scheme for proxy URL URL({})", repr(&proxy)),
            ));
        }
        let authority = proxy
            .split("://")
            .nth(1)
            .unwrap_or(&proxy)
            .split('/')
            .next()
            .and_then(|authority| authority.rsplit('@').next())
            .unwrap_or("");
        if let Some((_, port)) = authority.rsplit_once(':')
            && name != "ALL_PROXY"
            && !authority.ends_with(']')
            && !port.is_empty()
            && super::context::python_k(port).is_none()
        {
            return Err(invalid(&proxy, "port", port));
        }
    }
    // Last, so that the file is read only for a connection that nothing else refuses.
    let stored = if key.is_empty() {
        super::embedding_key::read(emb)?
    } else {
        None
    };
    Ok(omlx_http::from_config(
        omlx_http::BackendCfg {
            base_url: emb["base_url"].as_str().unwrap_or_default().into(),
            model: emb["model"].as_str().unwrap_or_default().into(),
            dim: emb["dim"].as_i64().unwrap_or_default(),
            timeout_sec: emb["timeout_sec"].as_i64().unwrap_or_default(),
            norm_tolerance: emb["norm_tolerance"].as_f64().unwrap_or_default(),
            api_key_env: emb["api_key_env"].as_str().unwrap_or_default().into(),
            auth_scheme: emb["auth_scheme"].as_str().unwrap_or_default().into(),
        },
        |name| stored.unwrap_or_else(|| std::env::var(name).unwrap_or_default()),
        super::embedding_http::HttpTransport {
            unbounded_timeout: emb["timeout_sec"].as_i64().is_none(),
            ..Default::default()
        },
    ))
}
