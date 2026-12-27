//! Console and library branches of cli/memory.py.
use super::argparse::{names, parent_help};
use super::context_sync::python_path;
use crate::mir_core::memory::{distill, fact_search, provenance, store, subject_search};
use std::{fmt, path::Path};
mod arguments;
mod doctor;
mod fact;

mod ranked;
mod vector;

pub(crate) const START: &str = "<!-- mir:generated:start -->";
const END: &str = "<!-- mir:generated:end -->";
const RENDER_USAGE: &str = concat!(
    "usage: mir memory render [-h] [--target {memory-map,lessons,all}]\n",
    "                         [--output-path OUTPUT_PATH] [--apply] [--db DB]\n",
    "                         [--exclude-path PREFIX]\n"
);
#[derive(Debug)]
struct DirectoryError(std::path::PathBuf);
impl fmt::Display for DirectoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = if cfg!(windows) {
            "[Errno 13] Permission denied"
        } else {
            "[Errno 21] Is a directory"
        };
        write!(
            f,
            "{message}: {}",
            crate::executor_execute::repr(self.0.to_str().unwrap_or_default())
        )
    }
}
impl std::error::Error for DirectoryError {}

pub fn render_memory_map_section(conn: &rusqlite::Connection) -> rusqlite::Result<String> {
    render_memory_map_without(conn, &[])
}
/// Leaves out each document whose recorded path starts with one of the prefixes.
fn render_memory_map_without(
    conn: &rusqlite::Connection,
    excluded: &[&str],
) -> rusqlite::Result<String> {
    let mut rows = distill::recall_ingested_index(conn)?;
    rows.retain(|row| !excluded.iter().any(|prefix| row.path.starts_with(prefix)));
    let mut lines = vec![
        "## Keyword \u{2192} File Index (DB projection)".to_owned(),
        String::new(),
        "| Keyword | File | Title |".to_owned(),
        "|---|---|---|".to_owned(),
    ];
    if rows.is_empty() {
        lines.push("| (no ingested documents) | \u{2014} | \u{2014} |".to_owned());
    }
    for row in rows {
        let kws = if row.keywords.is_empty() {
            "\u{2014}".to_owned()
        } else {
            row.keywords.join(", ")
        };
        let path = if row.path.is_empty() {
            &row.slug
        } else {
            &row.path
        };
        let title = if row.title.is_empty() {
            &row.slug
        } else {
            &row.title
        };
        lines.push(format!("| {kws} | {path} | {title} |"));
    }
    Ok(lines.join("\n"))
}
pub fn render_lessons_section(conn: &rusqlite::Connection) -> rusqlite::Result<String> {
    let lessons = distill::recall_lessons(conn)?;
    let mut lines = vec![
        "## Active Lessons (DB projection)".to_owned(),
        String::new(),
    ];
    if lessons.is_empty() {
        lines.push("- None recorded yet.".to_owned());
    }
    for lesson in lessons {
        let text = lesson
            .text
            .trim_matches(crate::executor_brief_authority::python_space);
        lines.push(format!("- **{}**: {text}", lesson.slug));
    }
    Ok(lines.join("\n"))
}
pub(crate) fn inject_markers(existing: &str, generated: &str) -> String {
    let block = format!("{START}\n{generated}\n{END}");
    if let (Some(start), Some(end)) = (existing.find(START), existing.find(END)) {
        return format!(
            "{}{block}{}",
            &existing[..start],
            &existing[end + END.len()..]
        );
    }
    let mut sep = if !existing.is_empty() && !existing.ends_with("\n\n") {
        "\n\n".to_owned()
    } else {
        "\n".to_owned()
    };
    if !existing.ends_with('\n') {
        sep.insert(0, '\n');
    }
    format!("{existing}{sep}{block}\n")
}
/// Direct render branch, with no discovery and no process output side effects.
pub fn render(
    conn: &rusqlite::Connection,
    target: &str,
    apply: bool,
    output: Option<&Path>,
) -> Result<Output, Error> {
    render_sections(conn, target, &[])
        .and_then(|body| {
            // Path.write_text writes in place: it keeps the mode bits and follows a symlink.
            publish(&body, output.filter(|_| apply), |path, text| {
                std::fs::write(path, text)
            })
        })
        .map_err(Error)
}
fn render_sections(
    conn: &rusqlite::Connection,
    target: &str,
    excluded: &[&str],
) -> Result<String, Box<dyn std::error::Error>> {
    let mut sections = Vec::new();
    if matches!(target, "memory-map" | "all") {
        sections.push(render_memory_map_without(conn, excluded)?);
    }
    if matches!(target, "lessons" | "all") {
        sections.push(render_lessons_section(conn)?);
    }
    Ok(sections.join("\n\n"))
}
/// The generated part of a document as the console writes it now, read without a change.
pub(crate) fn generated(db: &Path, target: &str, excluded: &[String]) -> Result<String, Error> {
    let excluded: Vec<_> = excluded.iter().map(String::as_str).collect();
    let read = |conn: &rusqlite::Connection| render_sections(conn, target, &excluded);
    let body = Caller::Console(&[])
        .with_db(db, false, read)
        .map_err(Error)?;
    Ok(format!("{START}\n{body}\n{END}"))
}
fn publish(
    body: &str,
    output: Option<&Path>,
    write: impl FnOnce(&Path, &str) -> std::io::Result<()>,
) -> Result<Output, Box<dyn std::error::Error>> {
    let Some(path) = output else {
        return Ok((0, format!("{START}\n{body}\n{END}\n").into_bytes(), vec![]));
    };
    let existing = if path.is_file() {
        // Path.read_text uses universal newlines.
        std::fs::read_to_string(path)?
            .replace("\r\n", "\n")
            .replace('\r', "\n")
    } else {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        String::new()
    };
    let updated = inject_markers(&existing, body);
    #[cfg(windows)]
    let updated = updated.replace('\n', "\r\n");
    write(path, &updated).map_err(|error| -> Box<dyn std::error::Error> {
        if path.is_dir() {
            Box::new(DirectoryError(path.to_owned()))
        } else {
            Box::new(error)
        }
    })?;
    Ok((
        0,
        format!("render applied \u{2192} {}\n", path.display()).into_bytes(),
        vec![],
    ))
}
/// The console's writer. The rename replaces the name `path` in one step: a link there is
/// replaced itself, and the file behind it stays as it was.
fn replace_file(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mode = match path.metadata() {
        Ok(old) if !old.is_file() => {
            return Err(std::io::Error::other(
                "the output path is not a regular file",
            ));
        }
        Ok(old) => {
            // A file that refused a write still does.
            std::fs::File::options().write(true).open(path)?;
            Some(old.permissions())
        }
        Err(_) => None,
    };
    // `tempfile_in` and its writer would put the random name into an error for people.
    let mut staged = tempfile::Builder::new().prefix(".mir-render-").make_in(
        path.parent().unwrap_or(Path::new("")),
        |new| {
            std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(new)
        },
    )?;
    staged.as_file_mut().write_all(text.as_bytes())?;
    if let Some(mode) = mode {
        staged.as_file().set_permissions(mode)?;
    }
    staged.persist(path)?;
    Ok(())
}
#[derive(Clone, Copy)]
enum RenderAction {
    Help,
    Target,
    Output,
    Apply,
    Db,
    Exclude,
}
const RENDER_OPTIONS: &[OptionSpec<RenderAction>] = &[
    OptionSpec {
        action: RenderAction::Help,
        name: "--help",
        metavar: None,
        help: "show this help message and exit",
    },
    OptionSpec {
        action: RenderAction::Target,
        name: "--target",
        metavar: Some("{memory-map,lessons,all}"),
        help: "which projection to render (default: all)",
    },
    OptionSpec {
        action: RenderAction::Output,
        name: "--output-path",
        metavar: Some("OUTPUT_PATH"),
        help: "target file path for --apply (default: none = stdout\n                        only)",
    },
    OptionSpec {
        action: RenderAction::Apply,
        name: "--apply",
        metavar: None,
        help: concat!(
            "write projection into the output file (default: dry-\n",
            "                        run stdout)"
        ),
    },
    OptionSpec {
        action: RenderAction::Db,
        name: "--db",
        metavar: Some("DB"),
        help: "",
    },
    OptionSpec {
        action: RenderAction::Exclude,
        name: "--exclude-path",
        metavar: Some("PREFIX"),
        help: "omit paths with this prefix from the map (repeatable)",
    },
];
fn render_main(
    argv: &[&str],
    explicit_db: &Path,
    root: &Path,
    caller: Caller,
) -> Result<Output, Error> {
    let fail = |message: String| {
        (
            2,
            vec![],
            format!("{RENDER_USAGE}mir memory render: error: {message}\n").into_bytes(),
        )
    };
    let (mut target, mut output, mut db, mut apply) = ("all", None, explicit_db, false);
    let mut excluded = Vec::new();
    let mut unknown = caller.unknown();
    let mut i = 1;
    let mut options = true;
    while let Some(&token) = argv.get(i) {
        i += 1;
        if options && token == "--" {
            unknown.push(token);
            options = false;
            continue;
        }
        if !options {
            unknown.push(token);
            continue;
        }
        let (name, explicit) = token
            .split_once('=')
            .map_or((token, None), |(n, v)| (n, Some(v)));
        let name = if name.starts_with("-h") {
            "--help"
        } else {
            name
        };
        let exact = RENDER_OPTIONS.iter().find(|o| o.name == name);
        let matches: Vec<_> = RENDER_OPTIONS
            .iter()
            .filter(|o| name.starts_with("--") && o.name.starts_with(name))
            .collect();
        let option = match (exact, matches.as_slice()) {
            (Some(o), _) => o,
            (None, [o]) => *o,
            (None, []) => {
                unknown.push(token);
                continue;
            }
            (None, _) => {
                return Ok(fail(format!(
                    "ambiguous option: {token} could match {}",
                    matches
                        .iter()
                        .map(|o| o.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        };
        let name = option.name;
        let value = if option.metavar.is_some() {
            match explicit {
                Some(v) => v,
                None => {
                    let Some(&v) = argv.get(i).filter(|v| !option_like(v)) else {
                        return Ok(fail(format!("argument {name}: expected one argument")));
                    };
                    i += 1;
                    v
                }
            }
        } else {
            if let Some(v) = explicit {
                let name = if name == "--help" { "-h/--help" } else { name };
                return Ok(fail(format!(
                    "argument {name}: ignored explicit argument {}",
                    crate::executor_execute::repr(v)
                )));
            }
            ""
        };
        match option.action {
            RenderAction::Help => {
                let mut text = format!("{RENDER_USAGE}\noptions:\n");
                for o in RENDER_OPTIONS {
                    let label = if let Some(m) = o.metavar {
                        format!("{} {m}", o.name)
                    } else if o.name == "--help" {
                        "-h, --help".to_owned()
                    } else {
                        o.name.to_owned()
                    };
                    if label.len() > 20 {
                        text.push_str(&format!("  {label}\n                        {}\n", o.help));
                    } else if o.help.is_empty() {
                        text.push_str(&format!("  {label}\n"));
                    } else {
                        text.push_str(&format!("  {label:22}{}\n", o.help));
                    }
                }
                return Ok((0, text.into_bytes(), vec![]));
            }
            RenderAction::Target => {
                if !matches!(value, "all" | "memory-map" | "lessons") {
                    return Ok(fail(format!(
                        "argument --target: invalid choice: {} \
                        (choose from memory-map, lessons, all)",
                        crate::executor_execute::repr(value)
                    )));
                }
                target = value;
            }
            RenderAction::Output => output = Some(Path::new(value)),
            RenderAction::Apply => apply = true,
            RenderAction::Db => db = Path::new(value),
            RenderAction::Exclude => excluded.push(value),
        }
    }
    if !unknown.is_empty() {
        return Ok(diagnostic(
            &format!("unrecognized arguments: {}", unknown.join(" ")),
            true,
        ));
    }
    // The project's own list, unless the call brings one.
    let own;
    if excluded.is_empty() {
        own = match super::check_docs::settings(root) {
            Ok(settings) => settings.memory_map_exclude,
            Err(reason) => return Ok(fail(reason)),
        };
        excluded.extend(own.iter().map(String::as_str));
    }
    let shown = python_path(db);
    let db = root.join(&shown);
    if !db.is_file() {
        return Ok((
            2,
            format!(
                "no memory.db at {} \u{2014} run `mir migrate up` first\n",
                shown.display()
            )
            .into_bytes(),
            vec![],
        ));
    }
    let output = output.filter(|_| apply).map(python_path);
    let resolved_output = output.as_ref().map(|p| root.join(p));
    if let Some(path) = &resolved_output
        && store::is_database_file(&db, path)
    {
        return Ok(fail(
            "argument --output-path: names the memory database or one of its files".into(),
        ));
    }
    let write: fn(&Path, &str) -> std::io::Result<()> = match caller {
        Caller::Console(_) => replace_file,
        Caller::Library => |path, text| std::fs::write(path, text),
    };
    let mut result = caller
        .with_db(&db, false, |conn| render_sections(conn, target, &excluded))
        .and_then(|body| publish(&body, resolved_output.as_deref(), write))
        .map_err(Error)?;
    if let Some(label) = output {
        result.1 = format!("render applied \u{2192} {}\n", label.display()).into_bytes();
    }
    Ok(result)
}

pub type Output = (i32, Vec<u8>, Vec<u8>);
#[derive(Debug)]
pub struct Error(Box<dyn std::error::Error>);
impl Error {
    /// Captured diagnostics emitted before a branch raised a reference exception.
    pub fn stderr(&self) -> &str {
        if self.0.downcast_ref::<GcFailure>().is_some() {
            GC_DOCTOR_WARNING
        } else {
            ""
        }
    }
    pub fn python_class(&self) -> &'static str {
        if let Some(e) = self.0.downcast_ref::<GcFailure>() {
            return e.0.python_class();
        }
        if self.0.downcast_ref::<DirectoryError>().is_some() {
            return if cfg!(windows) {
                "PermissionError"
            } else {
                "IsADirectoryError"
            };
        }
        let sql = self.0.downcast_ref::<rusqlite::Error>().or_else(|| {
            match self.0.downcast_ref::<distill::SearchError>() {
                Some(distill::SearchError::Sql(e)) => Some(e),
                Some(distill::SearchError::Sanitize(_)) | None => None,
            }
        });
        if sql.is_some() {
            return "OperationalError";
        }
        if let Some(store::Error::Sql(rusqlite::Error::SqliteFailure(e, _))) =
            self.0.downcast_ref::<store::Error>()
            && e.code == rusqlite::ErrorCode::NotADatabase
        {
            return "DatabaseError";
        }
        self.0
            .downcast_ref::<store::Error>()
            .map_or("RuntimeError", store::Error::python_class)
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}
const WARNING: &str = "sqlite-vec unavailable, FTS5-only mode: sqlite-vec package not installed: \
    import of sqlite_vec halted; None in sys.modules\n";
/// Every command with its line in the help. The console refuses all others before it
/// dispatches one, so a command that is missing here cannot run.
const COMMANDS: &[(&str, &str)] = &[
    ("insert", "store a fact: subject, predicate, object"),
    ("inspect", "show one fact and where it came from"),
    ("replace", "put a new value in the place of an active fact"),
    ("retire", "end facts with a reason"),
    (
        "query",
        "find facts by their words or the name of their subject",
    ),
    (
        "ingest-md",
        "store the front matter of a decision record as facts",
    ),
    (
        "render",
        "write the stored facts as Markdown (a dry run unless\nasked otherwise)",
    ),
    (
        "reconcile-missing",
        "end active facts whose source document no longer exists",
    ),
    ("doctor", "verify the required memory baseline"),
    ("gc", "expire facts whose valid_to date has passed"),
    (
        "backfill-vec",
        "store a vector for every fact that a query can show",
    ),
];
fn usage() -> String {
    let names = names(COMMANDS, ",");
    format!("usage: mir memory [-h]\n                  {{{names}}}\n                  ...\n")
}

/// Only the source files in reconcile-missing use --project-root.
/// Python's default_db_path() always uses the working directory here.
pub fn console(mut argv: &[&str]) -> Result<Output, Error> {
    let mut unknown = Vec::new();
    while let Some((&token, rest)) = argv.split_first() {
        if !option_like(token) {
            break;
        }
        argv = rest;
        if token == "--" {
            break;
        }
        let (name, value) = token
            .split_once('=')
            .map_or((token, None), |(k, v)| (k, Some(v)));
        if token.starts_with("-h") || (name.starts_with("--") && "--help".starts_with(name)) {
            if let Some(value) = value {
                return Ok(diagnostic(
                    &format!(
                        "argument -h/--help: ignored explicit argument {}",
                        crate::executor_execute::repr(value)
                    ),
                    true,
                ));
            }
            return Ok((0, (usage() + &parent_help(COMMANDS)).into_bytes(), vec![]));
        }
        unknown.push(token);
    }
    let Some(&action) = argv.first() else {
        return Ok(diagnostic(
            "the following arguments are required: action",
            true,
        ));
    };
    if COMMANDS.iter().all(|command| command.0 != action) {
        return Ok(diagnostic(
            &format!(
                "argument action: invalid choice: {} (choose from {})",
                crate::executor_execute::repr(action),
                names(COMMANDS, ", ")
            ),
            true,
        ));
    }
    if action == "backfill-vec" {
        return Ok(vector::backfill(argv, Caller::Console(&unknown)).unwrap_or_else(|out| out));
    }
    let root = std::env::current_dir().map_err(|e| Error(Box::new(e)))?;
    let db = root.join(".mir/memory.db");
    dispatch(
        argv,
        &db,
        &root,
        std::time::SystemTime::now,
        Caller::Console(&unknown),
    )
}

// argparse collects unknown parent options but reports them only after
// action-specific help and validation. Never reinterpret them as action flags.
#[derive(Clone, Copy)]
enum Caller<'a> {
    Console(&'a [&'a str]),
    // Historical library captures use the Python WAL connection and simulate
    // an unavailable vector loader. Console previews must preserve journal mode.
    Library,
}
impl<'a> Caller<'a> {
    fn unknown(self) -> Vec<&'a str> {
        match self {
            Self::Console(args) => args.to_vec(),
            Self::Library => Vec::new(),
        }
    }

    fn warning(self, legacy: &str) -> Vec<u8> {
        match self {
            Self::Library => legacy.as_bytes().to_vec(),
            Self::Console(_) => vec![],
        }
    }

    /// Runs `body` on the database, for the console under a lease. There a write runs it
    /// once; everything else is a read that changes nothing, and can run it twice.
    fn with_db<T>(
        self,
        path: &Path,
        write: bool,
        body: impl Fn(&rusqlite::Connection) -> Result<T, Box<dyn std::error::Error>>,
    ) -> Result<T, Box<dyn std::error::Error>> {
        if matches!(self, Self::Library) {
            return body(&store::connect(path, None)?.conn);
        }
        let (locks, run) = (store::lock_root(), |db: &store::Connection| {
            Ok(body(&db.conn))
        });
        // A fact can have a vector, and the table of vectors needs its extension.
        let options = store::ConnectOptions {
            timeout: None,
            vec_loading: store::VecLoading::Bundled,
        };
        if write {
            store::write(path, &locks, options, run)?
        } else {
            store::read(path, &locks, options, run)?
        }
    }

    /// The answer of a console writer that wrote nothing because the database is gone or
    /// has another ledger. Any other error stays one.
    fn refused(
        self,
        action: &str,
        [db, shown]: [&Path; 2],
        error: Box<dyn std::error::Error>,
    ) -> Result<Output, Error> {
        if matches!(self, Self::Console(_)) {
            if !db.is_file() {
                return Ok(missing(shown));
            }
            if let Some(store::Error::Snapshot(reason)) = error.downcast_ref() {
                let line = format!("memory {action} refused: {reason}\n");
                return Ok((2, line.into_bytes(), vec![]));
            }
        }
        Err(Error(error))
    }
}

pub(super) fn missing(shown: &Path) -> Output {
    let shown = shown.display();
    let line = format!("no memory.db at {shown} \u{2014} run `mir migrate up` first\n");
    (2, line.into_bytes(), vec![])
}

const QUERY_USAGE: &str = "usage: mir memory query [-h] [--limit LIMIT] [--history] [--db DB]
                        [--semantic | --hybrid]
                        keyword\n";
enum Action {
    Help,
    Limit,
    History,
    Db,
}
struct OptionSpec<A = Action> {
    action: A,
    name: &'static str,
    metavar: Option<&'static str>,
    help: &'static str,
}
const OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        action: Action::Help,
        name: "--help",
        metavar: None,
        help: "show this help message and exit",
    },
    OptionSpec {
        action: Action::Limit,
        name: "--limit",
        metavar: Some("LIMIT"),
        help: "1 to 1000 facts (default: 10)",
    },
    OptionSpec {
        action: Action::History,
        name: "--history",
        metavar: None,
        help: "include expired and superseded facts",
    },
    OptionSpec {
        action: Action::Db,
        name: "--db",
        metavar: Some("DB"),
        help: "",
    },
];
fn diagnostic(message: &str, parent: bool) -> Output {
    let (usage, prog) = if parent {
        (usage(), "mir memory")
    } else {
        (QUERY_USAGE.to_owned(), "mir memory query")
    };
    (
        2,
        vec![],
        format!("{usage}{prog}: error: {message}\n").into_bytes(),
    )
}
fn help() -> Output {
    let mut text = format!(
        "{QUERY_USAGE}\npositional arguments:\n  {:15}{}\n\noptions:\n",
        "keyword", "words of a fact, or the name of its subject"
    );
    for option in OPTIONS {
        let label = match option.metavar {
            Some(value) => format!("{} {value}", option.name),
            None if option.name == "--help" => "-h, --help".to_owned(),
            None => option.name.to_owned(),
        };
        if option.help.is_empty() {
            text.push_str(&format!("  {label}\n"));
        } else {
            text.push_str(&format!("  {label:15}{}\n", option.help));
        }
    }
    text.push_str(ranked::HELP);
    (0, text.into_bytes(), vec![])
}
fn option_like(token: &str) -> bool {
    super::context_sync::option_like_with(token, &[])
}
struct Query<'a> {
    keyword: &'a str,
    db: Option<&'a str>,
    limit: Option<i64>,
    history: bool,
    rank: Option<ranked::Rank>,
}
fn parse<'a>(argv: &[&'a str], caller: Caller) -> Result<Query<'a>, Output> {
    let (mut keyword, mut db, mut limit, mut history) = (None, None, Some(10), false);
    let mut unknown = caller.unknown();
    let mut options = true;
    let mut keyword_end = None;
    let mut rank = None;
    let mut i = usize::from(argv.first() == Some(&"query"));
    while let Some(&token) = argv.get(i) {
        i += 1;
        if options && token == "--" {
            if keyword_end.is_some_and(|end| end != i - 1) {
                unknown.push(token);
            }
            options = false;
            continue;
        }
        if options && option_like(token) {
            if let Some(next) = ranked::Rank::named(token, caller) {
                if rank.replace(next).is_some_and(|first| first != next) {
                    return Err(diagnostic(next.conflict(), false));
                }
                continue;
            }
            let (name, explicit) = token
                .split_once('=')
                .map_or((token, None), |(n, v)| (n, Some(v)));
            let name = if name.starts_with("-h") {
                "--help"
            } else {
                name
            };
            let exact = OPTIONS.iter().find(|o| o.name == name);
            let matches: Vec<_> = OPTIONS
                .iter()
                .filter(|o| name.starts_with("--") && o.name.starts_with(name))
                .collect();
            let option = match (exact, matches.as_slice()) {
                (Some(option), _) => option,
                (None, [option]) => *option,
                (None, []) => {
                    unknown.push(token);
                    continue;
                }
                (None, _) => {
                    return Err(diagnostic(
                        &format!(
                            "ambiguous option: {token} could match {}",
                            matches
                                .iter()
                                .map(|o| o.name)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        false,
                    ));
                }
            };
            let value = if option.metavar.is_some() {
                match explicit {
                    Some(value) => Some(value),
                    None => {
                        let Some(&value) = argv.get(i).filter(|v| !option_like(v)) else {
                            return Err(diagnostic(
                                &format!("argument {}: expected one argument", option.name),
                                false,
                            ));
                        };
                        i += 1;
                        Some(value)
                    }
                }
            } else {
                if let Some(value) = explicit {
                    return Err(diagnostic(
                        &format!(
                            "argument {}: ignored explicit argument {}",
                            if option.name == "--help" {
                                "-h/--help"
                            } else {
                                option.name
                            },
                            crate::executor_execute::repr(value)
                        ),
                        false,
                    ));
                }
                None
            };
            match option.action {
                Action::Help => return Err(help()),
                Action::History => history = true,
                Action::Db => db = value,
                Action::Limit => {
                    let value = value.unwrap_or_default();
                    let integer =
                        crate::executor_execute_parser::integer_text(value).ok_or_else(|| {
                            diagnostic(
                                &format!(
                                    "argument --limit: invalid int value: {}",
                                    crate::executor_execute::repr(value)
                                ),
                                false,
                            )
                        })?;
                    // argparse accepts arbitrary precision. SQLite binds an i64.
                    limit = integer.parse().ok();
                    if let (Caller::Console(_), Some(problem)) = (caller, arguments::limit(limit)) {
                        return Err(diagnostic(problem, false));
                    }
                }
            }
        } else if keyword.is_none() {
            keyword = Some(token);
            keyword_end = Some(i);
        } else {
            unknown.push(token);
        }
    }
    let keyword = keyword
        .ok_or_else(|| diagnostic("the following arguments are required: keyword", false))?;
    if !unknown.is_empty() {
        return Err(diagnostic(
            &format!("unrecognized arguments: {}", unknown.join(" ")),
            true,
        ));
    }
    if let (Caller::Console(_), Some(problem)) =
        (caller, arguments::refused([("keyword", keyword)]))
    {
        return Err(diagnostic(&problem, false));
    }
    Ok(Query {
        keyword,
        db,
        limit,
        history,
        rank,
    })
}

/// An empty DB fallback lets live actions resolve their own defaults.
/// Parsing (including help/errors) precedes DB access.
pub fn main(argv: &[&str], explicit_db: &Path) -> Result<Output, Error> {
    if matches!(
        argv.first(),
        Some(&"insert" | &"ingest-md" | &"render" | &"gc" | &"doctor" | &"reconcile-missing")
    ) {
        return main_with_clock(
            argv,
            explicit_db,
            &std::env::current_dir().map_err(|e| Error(Box::new(e)))?,
            std::time::SystemTime::now,
        );
    }
    query_main(argv, explicit_db, Caller::Library)
}

fn query_main(argv: &[&str], explicit_db: &Path, caller: Caller) -> Result<Output, Error> {
    let Query {
        keyword,
        db,
        limit,
        history,
        rank,
    } = match parse(argv, caller) {
        Ok(query) => query,
        Err(output) => return Ok(output),
    };
    let path = python_path(db.map_or(explicit_db, Path::new));
    let db = path.display();
    if !path.is_file() {
        return Ok((
            2,
            format!("no memory.db at {db} \u{2014} run `mir migrate up` first\n").into_bytes(),
            vec![],
        ));
    }
    let Some(limit) = limit else {
        return Ok((
            1,
            vec![],
            b"OverflowError: Python int too large to convert to SQLite INTEGER\n".to_vec(),
        ));
    };
    if let Some(rank) = rank {
        let search = ranked::Search {
            keyword,
            limit,
            history,
            rank,
        };
        return Ok(search.run(&path).unwrap_or_else(|out| out));
    }
    let run = |conn: &rusqlite::Connection| -> Result<Output, Box<dyn std::error::Error>> {
        let ids = subject_search::matching(conn, keyword, limit, history, distill::FactScope::All)?;
        let mut out = fact_search::lines(conn, &ids, history)?;
        if ids.is_empty() {
            out = format!(
                "no matches for {}\n",
                crate::executor_execute::repr(keyword)
            );
        }
        Ok((0, out.into_bytes(), caller.warning(WARNING)))
    };
    caller.with_db(&path, false, run).map_err(Error)
}

/// Explicit root and clock keep the port isolated from process-global cwd changes.
pub fn main_with_clock(
    argv: &[&str],
    explicit_db: &Path,
    root: &Path,
    clock: impl Fn() -> std::time::SystemTime,
) -> Result<Output, Error> {
    dispatch(argv, explicit_db, root, clock, Caller::Library)
}

fn dispatch(
    argv: &[&str],
    explicit_db: &Path,
    root: &Path,
    clock: impl Fn() -> std::time::SystemTime,
    caller: Caller,
) -> Result<Output, Error> {
    if let Some(output) = fact::main(argv, [explicit_db, root], &clock, caller) {
        return output;
    }
    if argv.first() == Some(&"query") {
        return query_main(argv, explicit_db, caller);
    }
    if matches!(argv.first(), Some(&"gc" | &"doctor" | &"reconcile-missing")) {
        return check_main(argv, explicit_db, root, clock, caller);
    }
    if argv.first() == Some(&"render") {
        return render_main(argv, explicit_db, root, caller);
    }
    let insert = argv.first() == Some(&"insert");
    let action = if insert { "insert" } else { "ingest-md" };
    // Frozen cases pin what the library answers, so only the console knows the two options.
    let origin = insert && matches!(caller, Caller::Console(_));
    let usage = if origin {
        "usage: mir memory insert [-h] --subject SUBJECT --predicate PREDICATE --object\n\
         \x20                        OBJ [--consent {ephemeral,persistent}]\n\
         \x20                        [--method {authored,extracted,measured,inferred,imported}]\n\
         \x20                        [--source SOURCE] [--db DB]\n"
    } else if insert {
        "usage: mir memory insert [-h] --subject SUBJECT --predicate PREDICATE --object\n\
         \x20                        OBJ [--consent {ephemeral,persistent}] [--db DB]\n"
    } else {
        "usage: mir memory ingest-md [-h] [--db DB] [--whitelist WHITELIST] path\n"
    };
    let fail = |message: String| {
        (
            2,
            vec![],
            format!("{usage}mir memory {action}: error: {message}\n").into_bytes(),
        )
    };
    let names: &[&str] = if insert {
        &[
            "--help",
            "--subject",
            "--predicate",
            "--object",
            "--consent",
            "--db",
            "--method",
            "--source",
        ]
    } else {
        &["--help", "--db", "--whitelist"]
    };
    let mut fields = std::collections::BTreeMap::new();
    let mut globs = Vec::new();
    let mut path = None;
    let mut unknown = caller.unknown();
    let mut i = 1;
    let mut options = true;
    while let Some(&token) = argv.get(i) {
        i += 1;
        if options && token == "--" {
            if insert {
                unknown.push(token);
            }
            options = false;
            continue;
        }
        if options && option_like(token) {
            let (name, explicit) = token
                .split_once('=')
                .map_or((token, None), |(k, v)| (k, Some(v)));
            let name = if name == "-h" || (insert && name.starts_with("-h")) {
                "--help"
            } else {
                name
            };
            let matches: Vec<_> = names
                .iter()
                .filter(|n| **n == name || (name.starts_with("--") && n.starts_with(name)))
                .filter(|n| {
                    arguments::allows(n, name) && (origin || !arguments::ORIGIN.contains(n))
                })
                .collect();
            let name = match matches.as_slice() {
                [name] => **name,
                [] => {
                    unknown.push(token);
                    continue;
                }
                _ => {
                    return Ok(fail(format!(
                        "ambiguous option: {name} could match {}",
                        matches.iter().map(|s| **s).collect::<Vec<_>>().join(", ")
                    )));
                }
            };
            if name == "--help" {
                if let Some(value) = explicit {
                    return Ok(fail(format!(
                        "argument -h/--help: ignored explicit argument {}",
                        crate::executor_execute::repr(value)
                    )));
                }
                let text = if origin {
                    "\noptions:\n  -h, --help            show this help message and exit\n\
                     \x20 --subject SUBJECT     whom or what the fact is about, a short name\n\
                     \x20 --predicate PREDICATE\n\
                     \x20                       what is said of it, for example uses_database\n\
                     \x20 --object OBJ          the value or the sentence\n\
                     \x20 --consent {ephemeral,persistent}\n\
                     \x20 --method {authored,extracted,measured,inferred,imported}\n\
                     \x20                       how the fact was reached\n\
                     \x20 --source SOURCE       where it comes from; only with --method\n  --db DB\n"
                } else if insert {
                    "\noptions:\n  -h, --help            show this help message and exit\n\
                     \x20 --subject SUBJECT\n  --predicate PREDICATE\n  --object OBJ\n\
                     \x20 --consent {ephemeral,persistent}\n  --db DB\n"
                } else {
                    "\npositional arguments:\n\
                     \x20 path                  path to a whitelisted markdown file\n\n\
                     options:\n  -h, --help            show this help message and exit\n\
                     \x20 --db DB\n  --whitelist WHITELIST\n\
                     \x20                       override default fnmatch glob (default:\n\
                     \x20                       docs/decisions/adr-*.md)\n"
                };
                return Ok((0, format!("{usage}{text}").into_bytes(), vec![]));
            }
            let value = match explicit {
                Some(value) => value,
                None => {
                    let Some(&value) = argv.get(i).filter(|v| !option_like(v)) else {
                        return Ok(fail(format!("argument {name}: expected one argument")));
                    };
                    i += 1;
                    value
                }
            };
            if name == "--consent" && !matches!(value, "ephemeral" | "persistent") {
                return Ok(fail(format!(
                    "argument --consent: invalid choice: {} \
                    (choose from ephemeral, persistent)",
                    crate::executor_execute::repr(value)
                )));
            }
            if name == "--whitelist" {
                globs.push(value);
            } else {
                fields.insert(name, value);
            }
        } else if !insert && path.is_none() {
            path = Some(token);
        } else {
            unknown.push(token);
        }
    }
    let required: Vec<_> = if insert {
        ["--subject", "--predicate", "--object"]
            .into_iter()
            .filter(|k| !fields.contains_key(k))
            .collect()
    } else if path.is_none() {
        vec!["path"]
    } else {
        vec![]
    };
    if !required.is_empty() {
        return Ok(fail(format!(
            "the following arguments are required: {}",
            required.join(", ")
        )));
    }
    if !unknown.is_empty() {
        let message = format!("unrecognized arguments: {}", unknown.join(" "));
        return Ok(diagnostic(&message, true));
    }
    if insert && matches!(caller, Caller::Console(_)) {
        if let Some(problem) =
            arguments::refused(fields.iter().map(|(name, value)| (*name, *value)))
        {
            return Ok(fail(problem));
        }
        match fact::check_insert(root, &fields) {
            Ok(None) => (),
            Ok(Some(problem)) => return Ok(fail(problem)),
            Err(refused) => return Ok(refused),
        }
    }
    let consent = fields.get("--consent").copied().unwrap_or("ephemeral");
    let origin = match arguments::origin(&fields) {
        Ok(origin) => origin,
        Err(problem) => return Ok(fail(problem)),
    };
    let default_db;
    let fallback = if !insert && explicit_db.as_os_str().is_empty() {
        default_db = root.join(".mir/memory.db");
        &default_db
    } else {
        explicit_db
    };
    let db = fields.get("--db").map_or(fallback, Path::new);
    let normalized = insert.then(|| python_path(db));
    let db = normalized.as_deref().unwrap_or(db);
    if !db.is_file() {
        return Ok(missing(db));
    }
    if globs.is_empty() {
        globs.extend_from_slice(distill::DEFAULT_WHITELIST);
    }
    let run = |conn: &rusqlite::Connection| -> Result<Output, Box<dyn std::error::Error>> {
        if insert {
            let mut triple = distill::Triple::new(
                fields["--subject"],
                fields["--predicate"],
                fields["--object"],
            );
            if let Some((method, source)) = origin {
                let source = provenance::record(conn, method, source, consent, clock())?;
                triple.source_content_id = Some(source);
            }
            let id = distill::insert_triple(conn, &triple, consent, &clock)?;
            conn.execute_batch("COMMIT")?;
            return Ok((0, format!("fact id={id}\n").into_bytes(), vec![]));
        }
        let source = root.join(path.unwrap_or_default());
        let result = match distill::ingest_markdown_file(&source, conn, root, &globs, &clock) {
            Ok(result) => result,
            Err(distill::WriteError::Relation(e)) => {
                return Ok((2, vec![], format!("error: {e}\n").into_bytes()));
            }
            Err(e) => return Err(Box::new(e)),
        };
        let hash = &result.file_hash[..result.file_hash.len().min(12)];
        let text = if result.no_op {
            format!(
                "no_op[{}]: hash={}\u{2026}\n",
                result.no_op_reason,
                if hash.is_empty() { "n/a" } else { hash }
            )
        } else {
            format!(
                "ingested: facts+={} superseded={} links+={} hash={hash}\u{2026}\n",
                result.facts_inserted, result.facts_superseded, result.fact_links_added
            )
        };
        Ok((0, text.into_bytes(), vec![]))
    };
    caller
        .with_db(db, true, run)
        .or_else(|e| caller.refused(action, [db, db], e))
}

// The vector loader is deliberately unavailable in this isolated library slice.
use crate::executor_policy_query::ascii_json_text;
const GC_DOCTOR_WARNING: &str = "sqlite-vec unavailable, FTS5-only mode: fixture unavailable\n";
#[derive(Debug)]
struct GcFailure(store::Error);
impl fmt::Display for GcFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for GcFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}
#[derive(Clone, Copy)]
enum CheckAction {
    DryRun,
    Help,
    Apply,
    Json,
    Db,
    Root,
}
const GC_OPTIONS: &[OptionSpec<CheckAction>] = &[
    OptionSpec {
        action: CheckAction::Help,
        name: "--help",
        metavar: None,
        help: "show this help message and exit",
    },
    OptionSpec {
        action: CheckAction::Apply,
        name: "--apply",
        metavar: None,
        help: "apply expiry updates (default: dry-run)",
    },
    OptionSpec {
        action: CheckAction::Json,
        name: "--json",
        metavar: None,
        help: "emit machine-readable counts",
    },
    OptionSpec {
        action: CheckAction::Db,
        name: "--db",
        metavar: Some("DB"),
        help: "",
    },
];
const DOCTOR_OPTIONS: &[OptionSpec<CheckAction>] = &[
    OptionSpec {
        action: CheckAction::Help,
        name: "--help",
        metavar: None,
        help: "show this help message and exit",
    },
    OptionSpec {
        action: CheckAction::Root,
        name: "--project-root",
        metavar: Some("PROJECT_ROOT"),
        help: "repository root containing harness_a.toml (default:\n                        cwd)",
    },
    OptionSpec {
        action: CheckAction::Json,
        name: "--json",
        metavar: None,
        help: "emit machine-readable evidence",
    },
];
const RECONCILE_OPTIONS: &[OptionSpec<CheckAction>] = &[
    OptionSpec {
        action: CheckAction::Help,
        name: "--help",
        metavar: None,
        help: "show this help message and exit",
    },
    OptionSpec {
        action: CheckAction::Root,
        name: "--project-root",
        metavar: Some("PROJECT_ROOT"),
        help: "project root for relative path resolution (default:\n                        cwd)",
    },
    OptionSpec {
        action: CheckAction::DryRun,
        name: "--dry-run",
        metavar: None,
        help: "report count without writing any rows",
    },
    OptionSpec {
        action: CheckAction::Db,
        name: "--db",
        metavar: Some("DB"),
        help: "",
    },
];
fn check_main(
    argv: &[&str],
    db: &Path,
    root: &Path,
    clock: impl Fn() -> std::time::SystemTime,
    caller: Caller,
) -> Result<Output, Error> {
    let gc = argv.first() == Some(&"gc");
    let reconcile = argv.first() == Some(&"reconcile-missing");
    let mut dry_run = false;
    let (specs, usage, action) = if gc {
        (
            GC_OPTIONS,
            "usage: mir memory gc [-h] [--apply] [--json] [--db DB]\n",
            "gc",
        )
    } else if reconcile {
        (
            RECONCILE_OPTIONS,
            concat!(
                "usage: mir memory reconcile-missing [-h] [--project-root PROJECT_ROOT]\n",
                "                                    [--dry-run] [--db DB]\n"
            ),
            "reconcile-missing",
        )
    } else {
        (
            DOCTOR_OPTIONS,
            "usage: mir memory doctor [-h] [--project-root PROJECT_ROOT] [--json]\n",
            "doctor",
        )
    };
    let fail = |s| {
        (
            2,
            vec![],
            format!("{usage}mir memory {action}: error: {s}\n").into_bytes(),
        )
    };
    let cwd = root;
    let (mut db, mut project, mut apply, mut as_json) = (db, None, false, false);
    let (mut i, mut options) = (1, true);
    let mut unknown = caller.unknown();
    while let Some(&token) = argv.get(i) {
        i += 1;
        if options && token == "--" {
            if gc || reconcile {
                unknown.push(token);
            }
            options = false;
            continue;
        }
        let (name, explicit) = token
            .split_once('=')
            .map_or((token, None), |(k, v)| (k, Some(v)));
        let name = if name == "-h" || ((gc || reconcile) && name.starts_with("-h")) {
            "--help"
        } else {
            name
        };
        let exact = specs.iter().find(|s| options && s.name == name);
        let matches: Vec<_> = specs
            .iter()
            .filter(|s| options && name.starts_with("--") && s.name.starts_with(name))
            .collect();
        let spec = match (exact, matches.as_slice()) {
            (Some(s), _) => s,
            (None, [s]) => *s,
            (None, []) => {
                unknown.push(token);
                continue;
            }
            _ => {
                return Ok(fail(format!(
                    "ambiguous option: {token} could match {}",
                    matches
                        .iter()
                        .map(|s| s.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        };
        let name = if gc || reconcile { spec.name } else { name };
        let value = if spec.metavar.is_some() {
            match explicit {
                Some(v) => v,
                None => {
                    let Some(&v) = argv.get(i).filter(|v| !option_like(v)) else {
                        return Ok(fail(format!("argument {name}: expected one argument")));
                    };
                    i += 1;
                    v
                }
            }
        } else {
            if let Some(v) = explicit {
                let label = if name == "--help" { "-h/--help" } else { name };
                return Ok(fail(format!(
                    "argument {label}: ignored explicit argument {}",
                    crate::executor_execute::repr(v)
                )));
            }
            ""
        };
        match spec.action {
            CheckAction::Help => {
                let mut text = format!("{usage}\noptions:\n");
                for s in specs {
                    let label = match s.metavar {
                        Some(v) => format!("{} {v}", s.name),
                        None if s.name == "--help" => "-h, --help".into(),
                        None => s.name.into(),
                    };
                    if s.help.is_empty() {
                        text.push_str(&format!("  {label}\n"));
                    } else if gc {
                        text.push_str(&format!("  {label:12}{}\n", s.help));
                    } else if label.len() > 22 {
                        text.push_str(&format!("  {label}\n                        {}\n", s.help));
                    } else {
                        text.push_str(&format!("  {label:22}{}\n", s.help));
                    }
                }
                return Ok((0, text.into_bytes(), vec![]));
            }
            CheckAction::DryRun => dry_run = true,
            CheckAction::Apply => apply = true,
            CheckAction::Json => as_json = true,
            CheckAction::Db => db = Path::new(value),
            CheckAction::Root => project = Some(value),
        }
    }
    if !unknown.is_empty() {
        return Ok(diagnostic(
            &format!("unrecognized arguments: {}", unknown.join(" ")),
            true,
        ));
    }
    if !gc && !reconcile {
        // Python Path(...).resolve(strict=False) against the working directory.
        let root =
            std::path::absolute(cwd.join(project.unwrap_or(""))).map_err(|e| Error(Box::new(e)))?;
        let root = crate::supply::resolve(&root)
            .map_err(|e| Error(Box::new(std::io::Error::other(format!("{e:?}")))))?;
        return doctor_main(&root, as_json, clock, caller);
    }
    let shown = python_path(db);
    let db = &cwd.join(&shown);
    if !db.is_file() {
        return Ok(missing(&shown));
    }
    let failed = |write, e| {
        if write {
            return caller.refused(action, [db, &shown], e);
        }
        Err(Error(e))
    };
    if reconcile {
        let project = project.map(Path::new);
        let count = caller.with_db(db, !dry_run, |conn| {
            Ok(distill::reconcile_missing_source(
                conn, project, cwd, dry_run, &clock,
            )?)
        });
        let count = match count {
            Ok(count) => count,
            Err(e) => return failed(!dry_run, e),
        };
        let prefix = if dry_run {
            "dry_run: would_expire"
        } else {
            "expired"
        };
        // The frozen CLI disables the optional vector loader's logger.
        return Ok((0, format!("{prefix}={count}\n").into_bytes(), vec![]));
    }
    let result = caller.with_db(db, apply, |conn| {
        crate::mir_core::audit_log::AuditLog::with_clock(conn, &clock)
            .gc_scan(!apply)
            .map_err(|e| match caller {
                Caller::Library => GcFailure(e).into(),
                Caller::Console(_) => e.into(),
            })
    });
    let result = match result {
        Ok(result) => result,
        Err(e) => return failed(apply, e),
    };
    let text = if as_json {
        let mut payload = result.clone();
        payload["applied"] = serde_json::json!(apply);
        format!("{}\n", ascii_json_text(&payload.to_string()))
    } else {
        format!(
            "{}{} kept_active={}\n",
            if apply {
                "expired="
            } else {
                "dry_run: would_expire="
            },
            result["expired"],
            result["kept_active"]
        )
    };
    Ok((0, text.into_bytes(), caller.warning(GC_DOCTOR_WARNING)))
}
fn doctor_main(
    root: &Path,
    as_json: bool,
    clock: impl Fn() -> std::time::SystemTime,
    caller: Caller,
) -> Result<Output, Error> {
    // Only a database that opened gives the warning, and it gives it once.
    let warning = std::cell::RefCell::new(String::new());
    let console = matches!(caller, Caller::Console(_));
    let (code, report) = doctor(root, None, root, clock, console, |path, inspect| {
        let run = |db: &store::Connection| {
            *warning.borrow_mut() = match (caller, db.vec_reason()) {
                (Caller::Library, _) => GC_DOCTOR_WARNING.into(),
                (_, None) => String::new(),
                (_, Some(reason)) => {
                    format!("sqlite-vec unavailable, FTS5-only mode: {reason}\n")
                }
            };
            Ok(inspect(db))
        };
        match caller {
            Caller::Console(_) => {
                let options = store::ConnectOptions {
                    timeout: None,
                    vec_loading: store::VecLoading::Bundled,
                };
                store::read(path, &store::lock_root(), options, run)
            }
            Caller::Library => run(&store::connect(path, None)?),
        }
    })?;
    let errors = report["errors"].as_array().into_iter().flatten();
    let text = if as_json {
        format!("{}\n", ascii_json_text(&report.to_string()))
    } else {
        let mut text = format!(
            "memory doctor: {}\n",
            report["status"].as_str().unwrap_or("")
        );
        for error in errors {
            text.push_str(&format!("  [not-ready] {}\n", error.as_str().unwrap_or("")));
        }
        if report["status"] == "ready" {
            for (label, value) in [
                ("db", &report["memory"]["db_path"]),
                ("schema", &report["memory"]["schema_version"]),
                ("archives", &report["memory"]["archives_registered"]),
                ("vector", &report["vector"]["status"]),
            ] {
                text.push_str(&format!(
                    "  {label}: {}\n",
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned)
                ));
            }
        }
        if let Some(index) = report["vector"]["fact_index"].as_str()
            && index != "ready"
        {
            text.push_str(&format!("  facts: {index}\n"));
        }
        let chunks = report["vector"]["chunks_missing_vectors"].as_i64();
        if let Some(missing) = chunks.filter(|missing| *missing > 0) {
            text.push_str(&format!(
                "  chunks: {missing} have no vector, run 'mir context backfill-vectors'\n"
            ));
        }
        text
    };
    Ok((code, text.into_bytes(), warning.into_inner().into_bytes()))
}

/// Library doctor boundary; reports the configured DB while inspecting a staged copy.
pub fn run_doctor(
    root: &Path,
    db_override: Option<&Path>,
    home: &Path,
    clock: impl Fn() -> std::time::SystemTime,
    mut connect: impl FnMut(&Path) -> Result<store::Connection, store::Error>,
) -> Result<(i32, serde_json::Value), Error> {
    doctor(root, db_override, home, clock, false, |db, inspect| {
        Ok(inspect(&connect(db)?))
    })
}

/// The report and its errors after one inspection of the database.
type Findings = (serde_json::Value, Vec<String>);

/// `read` runs the inspection. Each run starts from the same report, so a second run
/// replaces the first.
fn doctor(
    root: &Path,
    db_override: Option<&Path>,
    home: &Path,
    clock: impl Fn() -> std::time::SystemTime,
    vectors: bool,
    read: impl FnOnce(&Path, &dyn Fn(&store::Connection) -> Findings) -> Result<Findings, store::Error>,
) -> Result<(i32, serde_json::Value), Error> {
    use crate::mir_core::config::loader;
    use serde_json::json;
    let mut report = json!({"status":"not_ready","errors":[],"memory":{
        "required":true,"backend":"unknown","db_path":".mir/memory.db",
        "integrity":"not_checked","schema_version":null,
        "latest_schema_version":store::latest_schema_version(),"fts5":"not_checked",
        "round_trip":"not_checked","archives_configured":0,"archives_registered":0,
        "archives_synced":0},"vector":{"mode":"off","sqlite_vec":"not_checked",
        "embedding":"disabled","status":"off"}});
    let mut errors = Vec::<String>::new();
    let mut code = 1;
    let failure = |e: &dyn fmt::Display| format!("memory doctor operational failure: {e}");
    type Configured = Option<(std::path::PathBuf, serde_json::Value)>;
    let mut configure = || -> Result<Configured, Box<dyn std::error::Error>> {
        if !root.is_dir() {
            code = 2;
            errors.push(format!(
                "project root is not a directory: {}",
                crate::supply::plain(root.to_owned()).display()
            ));
            return Ok(None);
        }
        if !root.join("harness_a.toml").is_file() {
            code = 2;
            errors.push("active harness_a.toml is missing".into());
            return Ok(None);
        }
        let cfg = match loader::load_config(Some(root), home, root) {
            Ok(c) => c,
            Err(e) => {
                code = 2;
                errors.push(e.to_string());
                return Ok(None);
            }
        };
        let config = cfg.to_dict();
        let memory = &config["memory"];
        let archives = memory["external_archives"]
            .as_array()
            .ok_or_else(|| std::io::Error::other("invalid archive configuration"))?;
        report["memory"]["required"] = memory["required"].clone();
        report["memory"]["backend"] = memory["backend"].clone();
        report["memory"]["archives_configured"] = json!(archives.len());
        report["vector"]["mode"] = memory["vector_mode"].clone();
        if memory["enabled"] != true || memory["required"] != true {
            errors.push("portable baseline requires memory enabled=true and required=true".into());
        }
        if archives.is_empty() {
            errors.push("at least one external archive must be configured".into());
        }
        for archive in archives {
            let path = loader::resolve_path(root, archive["root"].as_str().unwrap_or(""), home)?;
            if !path.is_dir() {
                errors.push(format!(
                    "configured archive root is missing: {} ({})",
                    crate::executor_execute::repr(archive["slug"].as_str().unwrap_or("")),
                    crate::supply::plain(path.clone()).display()
                ));
            }
        }
        let configured_db = loader::resolve_memory_db(root, &cfg, home)?;
        let display_db = crate::supply::plain(configured_db.clone());
        let display_root = crate::supply::plain(root.to_owned());
        report["memory"]["db_path"] = json!(
            display_db
                .strip_prefix(&display_root)
                .unwrap_or(&display_db)
                .to_str()
                .ok_or_else(|| std::io::Error::other("non-UTF-8 DB path"))?
                .replace('\\', "/")
        );
        let db = db_override.unwrap_or(&configured_db);
        if !db.is_file() {
            errors.push(format!(
                "memory database is missing: {}",
                crate::supply::plain(db.to_owned()).display()
            ));
            return Ok(None);
        }
        Ok(Some((db.to_owned(), config)))
    };
    let inspect = |connection: &store::Connection,
                   config: &serde_json::Value,
                   service: Option<&doctor::Service>,
                   report: &mut serde_json::Value,
                   errors: &mut Vec<String>|
     -> Result<(), Box<dyn std::error::Error>> {
        let conn = &connection.conn;
        let memory = &config["memory"];
        let archives = memory["external_archives"]
            .as_array()
            .ok_or_else(|| std::io::Error::other("invalid archive configuration"))?;
        report["vector"]["sqlite_vec"] = json!(if connection.vec_available {
            "available"
        } else {
            "unavailable"
        });
        let integrity: Vec<String> = conn
            .prepare("PRAGMA integrity_check")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        report["memory"]["integrity"] = json!(integrity.join(", "));
        if integrity != ["ok"] {
            errors.push(format!(
                "SQLite integrity_check failed: {}",
                integrity.join(", ")
            ));
        }
        let version = store::schema_version(conn)?;
        let latest = store::latest_schema_version();
        report["memory"]["schema_version"] = json!(version);
        if version != latest {
            let repr = |v: &Option<String>| {
                v.as_deref()
                    .map_or("None".into(), crate::executor_execute::repr)
            };
            errors.push(format!(
                "schema version {} is not latest {}",
                repr(&version),
                repr(&latest)
            ));
        }
        let objects: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type IN ('table','view')")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let missing: Vec<_> = [
            "entities",
            "external_archives",
            "external_chunks",
            "external_chunks_fts",
            "external_documents",
            "external_store_meta",
            "facts",
            "facts_fts",
            "schema_migrations",
        ]
        .into_iter()
        .filter(|s| !objects.iter().any(|o| o == s))
        .collect();
        if missing.is_empty() {
            report["memory"]["fts5"] = json!("ok");
            // The probe writes, so it works on a copy in memory.
            let probe = || -> Result<(), Box<dyn std::error::Error>> {
                use rusqlite::backup::{Backup, StepResult};
                let mut copy = rusqlite::Connection::open_in_memory()?;
                if Backup::new(conn, &mut copy)?.step(-1)? != StepResult::Done {
                    return Err(std::io::Error::other("database is locked").into());
                }
                let conn = &copy;
                let triple = distill::Triple::new(
                    "mir-memory-doctor",
                    "doctor_probe",
                    "mirdoctor00000000000000000000000000000000",
                );
                distill::insert_triple(conn, &triple, "ephemeral", &clock)?;
                if distill::fts_search(
                    conn,
                    &triple.object_literal,
                    1,
                    false,
                    distill::FactScope::All,
                )?
                .is_empty()
                {
                    return Err(
                        std::io::Error::other("inserted fact was not returned by FTS5").into(),
                    );
                }
                Ok(())
            };
            match probe() {
                Ok(()) => report["memory"]["round_trip"] = json!("ok"),
                Err(e) => {
                    report["memory"]["round_trip"] = json!("failed");
                    errors.push(format!("rollback-only FTS5 probe failed: {e}"));
                }
            }
        } else {
            errors.push(format!(
                "required memory tables are missing: {}",
                missing.join(", ")
            ));
        }
        let registered: Vec<(i64, String, String, Option<String>)> = conn
            .prepare("SELECT id,slug,root_path,last_scanned_at FROM external_archives")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        report["memory"]["archives_registered"] = json!(registered.len());
        if registered.is_empty() {
            errors.push("no external archives are registered".into());
        }
        let mut synced = 0;
        for archive in archives {
            let slug = archive["slug"].as_str().unwrap_or("");
            let quoted = crate::executor_execute::repr(slug);
            let Some(row) = registered.iter().find(|r| r.1 == slug) else {
                errors.push(format!("configured archive is not registered: {quoted}"));
                continue;
            };
            let expected =
                loader::resolve_path(root, archive["root"].as_str().unwrap_or(""), home)?;
            let actual = loader::resolve_path(root, &row.2, home)?;
            if actual != expected {
                errors.push(format!(
                    "archive root drift for {quoted}: {} != {}",
                    crate::supply::plain(actual.clone()).display(),
                    crate::supply::plain(expected.clone()).display()
                ));
            }
            let current: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM external_store_meta
                WHERE key=? AND value=?)",
                rusqlite::params![
                    format!("schema_metadata_version:archive:{}", row.0),
                    crate::mir_core::memory::external_store::CURRENT_METADATA_VERSION
                ],
                |r| r.get(0),
            )?;
            if row.3.is_none() || !current {
                errors.push(format!(
                    "archive has no successful current sync evidence: {quoted}"
                ));
            } else {
                synced += 1;
            }
        }
        report["memory"]["archives_synced"] = json!(synced);
        let documents: i64 =
            conn.query_row("SELECT COUNT(*) FROM external_documents", [], |r| r.get(0))?;
        let chunks: i64 =
            conn.query_row("SELECT COUNT(*) FROM external_chunks", [], |r| r.get(0))?;
        report["memory"]["documents_indexed"] = json!(documents);
        report["memory"]["chunks_indexed"] = json!(chunks);
        report["memory"]["archive_fts_probe"] = json!("not_checked");
        if documents < 1 || chunks < 1 {
            errors.push("archive sync produced no searchable documents/chunks".into());
        } else {
            let probe = || -> Result<(), Box<dyn std::error::Error>> {
                let mut samples = conn.prepare(
                    "SELECT a.root_path,d.relative_path,
                    c.byte_start,c.byte_end FROM external_chunks c
                    JOIN external_documents d ON d.id=c.document_id
                    JOIN external_archives a ON a.id=d.archive_id ORDER BY c.id",
                )?;
                let mut rows = samples.query([])?;
                let token_pattern = regex::Regex::new(r"[A-Za-z0-9_\u00C0-\uFFFF]+")?;
                let mut token = None;
                while let Some(row) = rows.next()? {
                    let path: String = row.get(0)?;
                    let relative: String = row.get(1)?;
                    let start = usize::try_from(row.get::<_, i64>(2)?)?;
                    let end = usize::try_from(row.get::<_, i64>(3)?)?;
                    // An older program stored the folder as a path of the project.
                    let file = root.join(&path).join(relative);
                    let bytes = std::fs::read(&file).map_err(|e| {
                        std::io::Error::other(
                            crate::executor_brief_profile::python_os_error_message(
                                &e,
                                &crate::supply::plain(file.clone()),
                            ),
                        )
                    })?;
                    let snippet =
                        std::str::from_utf8(&bytes[start.min(bytes.len())..end.min(bytes.len())])?;
                    if let Some(found) = token_pattern
                        .find_iter(snippet)
                        .find(|m| m.as_str().chars().count() >= 6)
                    {
                        token = Some(found.as_str().to_owned());
                        break;
                    }
                }
                let token = token.ok_or_else(|| {
                    std::io::Error::other("indexed archive contains no stable probe token")
                })?;
                let query = distill::sanitize_fts_query(&token)
                    .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
                let found: bool = conn.query_row(
                    "SELECT EXISTS(SELECT c.id
                    FROM external_chunks_fts f JOIN external_chunks c ON c.id=f.rowid
                    WHERE external_chunks_fts MATCH ? LIMIT 1)",
                    [query],
                    |r| r.get(0),
                )?;
                if !found {
                    return Err(std::io::Error::other(
                        "indexed archive token was not returned by FTS5",
                    )
                    .into());
                }
                Ok(())
            };
            match probe() {
                Ok(()) => report["memory"]["archive_fts_probe"] = json!("ok"),
                Err(e) => {
                    report["memory"]["archive_fts_probe"] = json!("failed");
                    errors.push(format!("archive FTS5 probe failed: {e}"));
                }
            }
        }
        if let Some(service) = service {
            doctor::check(connection, memory, service, &mut report["vector"], errors)?;
        } else if memory["vector_mode"] != "off" {
            report["vector"]["status"] = json!("unavailable");
        }
        Ok(())
    };
    match configure() {
        Ok(Some((db, config))) => {
            let service = vectors.then(|| doctor::ask(&config["memory"]));
            let service = service.as_ref();
            let found = read(&db, &|connection| {
                let (mut report, mut errors) = (report.clone(), errors.clone());
                if let Err(e) = inspect(connection, &config, service, &mut report, &mut errors) {
                    errors.push(failure(&e));
                }
                (report, errors)
            });
            match found {
                Ok(found) => (report, errors) = found,
                Err(e) => errors.push(failure(&e)),
            }
        }
        Ok(None) => (),
        Err(e) => errors.push(failure(&e)),
    }
    if errors.is_empty() {
        code = 0;
        report["status"] = json!("ready");
    }
    report["errors"] = json!(errors);
    Ok((code, report))
}

#[cfg(all(test, windows))]
mod display_tests {
    use super::*;

    #[test]
    fn wt_core_a_h_relative_db_display() {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::supply::plain(tmp.path().canonicalize().unwrap());
        std::fs::create_dir(root.join(".mir")).unwrap();
        std::fs::create_dir(root.join("docs")).unwrap();
        std::fs::write(
            root.join("harness_a.toml"),
            "[memory]\nenabled=true\nrequired=true\nbackend=\"sqlite_fts5\"\n\
             db_path=\".mir/db\"\nvector_mode=\"off\"\n[memory.embedding]\n\
             enabled=false\nrequired=false\n[[memory.external_archives]]\n\
             slug=\"docs\"\nroot=\"docs\"\n",
        )
        .unwrap();
        // resolve_memory_db canonicalises the existing parent to a verbatim path.
        // Python 6b8796fa memory.py:363-367,432 uses relative_to(root).as_posix().
        let (code, report) = run_doctor(&root, None, &root, std::time::SystemTime::now, |_| {
            panic!("missing synthetic DB must return before connecting")
        })
        .unwrap();
        assert_eq!(code, 1);
        assert!(
            report["errors"][0]
                .as_str()
                .unwrap()
                .starts_with("memory database is missing:")
        );
        assert_eq!(report["memory"]["db_path"], ".mir/db");
        assert!(!root.join(".mir/db").exists());
    }

    #[test]
    fn wt_core_a_g_missing_root_display() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("missing");
        let (_, report) = run_doctor(&root, None, &root, std::time::SystemTime::now, |_| {
            panic!("missing root must return before connecting")
        })
        .unwrap();
        assert_eq!(
            report["errors"],
            serde_json::json!([format!(
                "project root is not a directory: {}",
                crate::supply::plain(root).display()
            )])
        );
    }
}
