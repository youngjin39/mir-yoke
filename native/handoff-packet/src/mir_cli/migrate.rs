//! Argparse-compatible migrate CLI, library only; no live dispatch.
use super::memory::Output;
use crate::{executor_execute::repr, mir_core::memory::store};
use std::path::{Path, PathBuf};

const TOP: &str = "usage: mir migrate [-h] {up,status} ...\n";
// Same option-table pattern as mir_cli::relations.
type Options = &'static [(&'static str, Option<&'static str>)];
const OPTIONS: Options = &[("--help", None), ("--db", Some("DB"))];
// The controlled upgrade has its own name and table, so that `up` alone still
// parses, abbreviates and refuses exactly as released.
const EXISTING_ONLY: &str = "up --existing-only";
const EXISTING_ONLY_OPTIONS: Options = &[
    ("--help", None),
    ("--db", Some("DB")),
    ("--existing-only", None),
    ("--lock-root", Some("DIR")),
];
fn usage(action: &str) -> String {
    match action {
        "" => TOP.into(),
        EXISTING_ONLY => format!("usage: mir migrate {action} --lock-root DIR [-h] [--db DB]\n"),
        _ => format!("usage: mir migrate {action} [-h] [--db DB]\n"),
    }
}
fn diag(action: &str, message: &str) -> Output {
    let prog = format!(" {action}").trim_end().to_owned();
    (
        2,
        vec![],
        format!("{}mir migrate{prog}: error: {message}\n", usage(action)).into_bytes(),
    )
}
fn help(action: &str) -> Output {
    let body = if action.is_empty() {
        concat!(
            "\npositional arguments:\n  {up,status}\n",
            "    up         apply pending SQL migrations\n",
            "    status     show current schema version\n\noptions:\n",
            "  -h, --help   show this help message and exit\n",
        )
    } else if action == EXISTING_ONLY {
        concat!(
            "\noptions:\n  -h, --help       show this help message and exit\n  --db DB\n",
            "  --existing-only  upgrade an existing database at exactly 017, or confirm 018\n",
            "  --lock-root DIR  absolute lock directory that every reader and writer shares\n",
        )
    } else {
        "\noptions:\n  -h, --help  show this help message and exit\n  --db DB\n"
    };
    (0, (usage(action) + body).into_bytes(), vec![])
}
/// An admission failure carries no path and no row content.
fn refused(error: store::Error) -> Output {
    use std::io::ErrorKind::{InvalidData, NotFound, TimedOut};
    let reason = match error {
        store::Error::Io(e) => match e.kind() {
            NotFound => "the database or the lock directory does not exist".into(),
            TimedOut => "another process holds the memory lock".into(),
            InvalidData => concat!(
                "the database or the lock directory is not a plain trusted path, ",
                "or it changed"
            )
            .into(),
            kind => kind.to_string(),
        },
        e => plain(e).to_string(),
    };
    (
        2,
        vec![],
        format!("mir migrate {EXISTING_ONLY}: refused, no migration applied: {reason}\n")
            .into_bytes(),
    )
}
/// Python exposes SQLite's message without rusqlite's SQL/offset annotation.
fn plain(error: store::Error) -> store::Error {
    match error {
        store::Error::Sql(rusqlite::Error::SqlInputError { error, msg, .. }) => {
            store::Error::Sql(rusqlite::Error::SqliteFailure(error, Some(msg)))
        }
        other => other,
    }
}
fn option_like(s: &str, options: Options) -> bool {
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
            .any(|o| name.starts_with("--") && o.0.starts_with(name));
    s.len() > 1 && s.starts_with('-') && (known || (!negative && !s.contains(' ')))
}
/// `cwd` supplies default_db_path's only ambient input: cwd/.mir/memory.db.
/// `connect` supplies store.connect, including extension availability/reason.
/// Python exceptions reach `failure` unchanged; Output uses exit 1 for that boundary.
/// Both commands intentionally use the reference's writable connection here; the
/// installed console reads `status` through `read_status`.
pub fn main(
    argv: &[&str],
    cwd: &Path,
    connect: impl FnOnce(&Path) -> Result<store::Connection, store::Error>,
    failure: impl FnOnce(store::Error),
) -> Output {
    main_with_cwd(argv, || Ok(cwd.to_owned()), connect, failure)
}
/// Resolve cwd only for the default DB, after argparse's help/refusal paths.
pub fn main_with_cwd(
    argv: &[&str],
    cwd: impl FnOnce() -> Result<PathBuf, store::Error>,
    connect: impl FnOnce(&Path) -> Result<store::Connection, store::Error>,
    failure: impl FnOnce(store::Error),
) -> Output {
    run(argv, cwd, connect, None, failure)
}
type Admit<'a> = &'a dyn Fn(&Path, &Path) -> Result<store::ExistingDatabase, store::Error>;
/// Standard error and the answer of one connection.
type Answer = (Vec<u8>, Result<String, store::Error>);
type Report<'a> = &'a dyn Fn(&store::Connection) -> Answer;
type Read<'a> = &'a dyn Fn(&Path, Report<'_>) -> Result<Option<Answer>, store::Error>;
/// The read behind an installed `status`. Without a database it creates none and gives no
/// answer.
pub fn read_status(path: &Path, report: Report<'_>) -> Result<Option<Answer>, store::Error> {
    use rusqlite::ffi::{Error, SQLITE_CANTOPEN};
    match path.metadata() {
        Ok(file) if file.is_file() => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        _ => {
            let text = Some("unable to open database file".into());
            let error = rusqlite::Error::SqliteFailure(Error::new(SQLITE_CANTOPEN), text);
            return Err(error.into());
        }
    }
    let options = store::ConnectOptions {
        timeout: None,
        vec_loading: store::VecLoading::Bundled,
    };
    store::read(path, &store::lock_root(), options, |c| Ok(Some(report(c))))
}
/// The installed console. It adds `up --existing-only --lock-root DIR`, which gets its
/// database from `admit(db, lock_root)`, and gives `status` to `read`. Neither uses
/// `connect`, the creating connector.
pub fn console(
    argv: &[&str],
    cwd: impl FnOnce() -> Result<PathBuf, store::Error>,
    connect: impl FnOnce(&Path) -> Result<store::Connection, store::Error>,
    admit: Admit<'_>,
    read: Read<'_>,
    failure: impl FnOnce(store::Error),
) -> Output {
    run(argv, cwd, connect, Some((admit, read)), failure)
}
fn run(
    argv: &[&str],
    cwd: impl FnOnce() -> Result<PathBuf, store::Error>,
    connect: impl FnOnce(&Path) -> Result<store::Connection, store::Error>,
    installed: Option<(Admit<'_>, Read<'_>)>,
    failure: impl FnOnce(store::Error),
) -> Output {
    let Some(&action) = argv.first() else {
        return diag("", "the following arguments are required: action");
    };
    if let Some((name, value)) = action.split_once('=')
        && (name == "-h" || (name.starts_with("--") && "--help".starts_with(name)))
    {
        return diag(
            "",
            &format!(
                "argument -h/--help: ignored explicit argument {}",
                repr(value)
            ),
        );
    }
    if action.starts_with("-h") && !action.starts_with("-h=") || action == "--help" {
        return help("");
    }
    if !matches!(action, "up" | "status") {
        return diag(
            "",
            &format!(
                "argument action: invalid choice: {} (choose from up, status)",
                repr(action)
            ),
        );
    }
    let read = installed.map(|(_, read)| read);
    let read = read.filter(|_| action == "status");
    let admit = installed.map(|(admit, _)| admit).filter(|_| {
        let mut options = argv.iter().take_while(|a| **a != "--");
        action == "up" && options.any(|a| *a == "--existing-only")
    });
    let (action, table) = if admit.is_some() {
        (EXISTING_ONLY, EXISTING_ONLY_OPTIONS)
    } else {
        (action, OPTIONS)
    };
    let (mut db, mut lock_root) = (None, None);
    let (mut unknown, mut options) = (vec![], true);
    let mut i = 1;
    while let Some(&token) = argv.get(i) {
        i += 1;
        if !options || !option_like(token, table) {
            unknown.push(token);
            continue;
        }
        if token == "--" {
            options = false;
            unknown.push(token);
            continue;
        }
        // argparse processes a concatenated short help option before its tail.
        if token.starts_with("-h") && !token.starts_with("-h=") {
            return help(action);
        }
        let (name, explicit) = token
            .split_once('=')
            .map_or((token, None), |(a, b)| (a, Some(b)));
        let name = if name == "-h" { "--help" } else { name };
        let exact = table.iter().find(|o| o.0 == name);
        let matches = table
            .iter()
            .filter(|o| name.starts_with("--") && o.0.starts_with(name))
            .collect::<Vec<_>>();
        let option = match (exact, matches.as_slice()) {
            (Some(o), _) => o,
            (None, [o]) => *o,
            (None, []) => {
                unknown.push(token);
                continue;
            }
            (None, _) => {
                return diag(
                    action,
                    &format!(
                        "ambiguous option: {name} could match {}",
                        matches.iter().map(|o| o.0).collect::<Vec<_>>().join(", ")
                    ),
                );
            }
        };
        if option.1.is_none() {
            let help_option = option.0 == "--help";
            if let Some(v) = explicit {
                let name = if help_option { "-h/--help" } else { option.0 };
                return diag(
                    action,
                    &format!("argument {name}: ignored explicit argument {}", repr(v)),
                );
            }
            if help_option {
                return help(action);
            }
            continue;
        }
        let value = Some(if let Some(v) = explicit {
            v
        } else {
            let Some(&v) = argv.get(i).filter(|v| !option_like(v, table)) else {
                return diag(
                    action,
                    &format!("argument {}: expected one argument", option.0),
                );
            };
            i += 1;
            v
        });
        if option.0 == "--db" {
            db = value;
        } else {
            lock_root = value;
        }
    }
    if admit.is_some() && lock_root.is_none() {
        return diag(action, "the following arguments are required: --lock-root");
    }
    if !unknown.is_empty() {
        return diag(
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    let report = |c: &store::Connection| -> Answer {
        let mut stderr = vec![];
        if !c.vec_available {
            stderr =
                format!("sqlite-vec unavailable, FTS5-only mode: {}\n", c.vec_reason).into_bytes();
        }
        (stderr, versions(c, action != "status"))
    };
    let mut admitting = false;
    let mut refusal = None;
    let result = (|| -> Result<Answer, store::Error> {
        let default;
        let path = if let Some(s) = db {
            Path::new(if s.is_empty() { "." } else { s })
        } else {
            default = cwd()?.join(".mir/memory.db");
            &default
        };
        if let Some(read) = read {
            let answer = read(path, &report)?;
            return Ok(answer.unwrap_or_else(|| {
                refusal = Some(super::memory::missing(path));
                (vec![], Ok(String::new()))
            }));
        }
        // Declared first: the connection closes, and removes its sidecars, under the lease.
        let admitted;
        let c = if let (Some(admit), Some(root)) = (admit, lock_root) {
            admitting = true;
            admitted = admit(path, Path::new(root))?;
            let c = admitted.connect(store::VecLoading::Bundled)?;
            admitting = false;
            c
        } else {
            connect(path)?
        };
        if action != "status"
            && let Some(line) = other_program(&c.conn)
        {
            refusal = Some((2, vec![], line.into_bytes()));
            return Ok((vec![], Ok(String::new())));
        }
        Ok(report(&c))
    })();
    if let Some(refusal) = refusal {
        return refusal;
    }
    let (stderr, error) = match result {
        Ok((stderr, Ok(stdout))) => return (0, stdout.into_bytes(), stderr),
        Ok((stderr, Err(e))) => (stderr, e),
        Err(e) if admitting => return refused(e),
        Err(e) => (vec![], e),
    };
    failure(plain(error));
    (1, vec![], stderr)
}
/// Mir Harness and Mir Yoke each have a migration 018 of their own, so the highest version does not
/// say whose store this is; its name does. `None` when the names agree or there is none to compare.
fn other_program(conn: &rusqlite::Connection) -> Option<String> {
    let own = store::migrations().pop()?;
    let sql = "SELECT name FROM schema_migrations WHERE version = ?1";
    let name: String = conn.query_row(sql, [&own.version], |row| row.get(0)).ok()?;
    (name != own.name).then(|| {
        format!(
            "migration refused, nothing applied: migration {} of this memory DB is {name}, of this \
             program {}; the other Mir program (Mir Harness or Mir Yoke) made it\n",
            own.version, own.name
        )
    })
}
/// The lines of one command. Only `up` writes.
fn versions(c: &store::Connection, up: bool) -> Result<String, store::Error> {
    let mut stdout = String::new();
    if up {
        let applied = store::apply_migrations(&c.conn)?;
        stdout = if applied.is_empty() {
            "already up to date\n".into()
        } else {
            format!("applied {}: {}\n", applied.len(), applied.join(", "))
        };
    }
    let version = store::schema_version(&c.conn)?;
    let version = version
        .as_deref()
        .unwrap_or(if up { "None" } else { "(none)" });
    stdout.push_str(&format!("schema_version: {version}\n"));
    if up {
        stdout.push_str(&format!(
            "sqlite-vec: {}\n",
            if c.vec_available { "ok" } else { "unavailable" }
        ));
    }
    Ok(stdout)
}
