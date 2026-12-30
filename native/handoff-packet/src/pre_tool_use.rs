//! Native input-stage policy. Unknown payload fields are tolerated, as in jq.
#![forbid(unsafe_code)]
use handoff_packet::{
    hook_shell::{Reading, System},
    invocation_log,
    plugin_declaration::PluginDeclaration,
    plugin_pre_tool_entry::{
        direct_project, read_harness_object, secret, stream_extract, tool_documents_and_name,
        with_context,
    },
    posix_ere,
    power_read::{MEMORY, STATE, is_fed},
    project_path::{below, canonical, clean},
    shell_read::{
        READERS, Search, Stop, can_be, cleans, cleans_env, follows_cd, forces_protected, from_here,
        may_start, reaches, rebases_topic, runs, starts, without_carried, without_json_tool,
    },
    windows_path,
};
use serde_json::Value;
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

/// The name of the guard in the hook log.
const JOB: &str = "pre-tool-use";
/// The last line of a refusal of the policy.
const REPORT_HINT: &str = "If this refusal is wrong: mir problem --last-refusal \"<why>\"\n";
/// What a session hears once about a declaration that cannot be used.
const UNUSABLE_DECLARATION: &str = "[mir] harness/project-hooks.json cannot be used. The hooks of Mir are off in this project, the check before a merge included; the guard keeps only the refusals that need no declaration. Repair the file, or take the last committed one back with `git restore harness/project-hooks.json`, and tell the user.";
/// The sessions that heard it. Above the limit the list starts anew.
const SAID: &str = ".mir/runtime/unusable-declaration-sessions";
const MAX_SAID: u64 = 16 * 1024;
const MAX_SESSION: usize = 200;
// The words of the rules that several places apply.
const BOOTSTRAP_GATE: &str = "bootstrap-gate";
const PATH_EXTERNAL: &str = "path-external";
const PATH_INSPECTION: &str = "path-inspection";
const PATH_PROTECTED: &str = "path-protected";
const PATH_SECRET: &str = "path-secret";
const PAYLOAD: &str = "payload";
const SCREENING: &str = "bash-screening";
const PLAN_CURSOR: &str = "plan-cursor";

/// Why a call is refused: the fixed word of the rule for the log (`[a-z0-9-]`, never text of the
/// event), and the lines for the model.
#[derive(Debug, PartialEq)]
struct Refusal {
    reason: &'static str,
    message: String,
}
type Gate = Result<(), Refusal>;
fn block(reason: &'static str, message: impl AsRef<str>) -> Refusal {
    Refusal {
        reason,
        message: format!("[PreToolUse BLOCK] {}\n", message.as_ref()),
    }
}
fn warn(output: &mut String, message: impl AsRef<str>) {
    output.push_str(&format!("[PreToolUse WARN] {}\n", message.as_ref()));
}
fn enabled(key: &str) -> bool {
    env::var(key).is_ok_and(|v| v == "1")
}
fn delegated() -> bool {
    env::var_os("MIR_CODEX_SESSION_ID").is_some_and(|v| !v.is_empty())
}
fn raw(value: &Value) -> String {
    let text = match value {
        Value::String(v) => v.clone(),
        _ => serde_json::to_string_pretty(value).unwrap_or_default(),
    };
    text.replace('\0', "").trim_end_matches('\n').to_owned()
}
fn posix(subject: &str, pattern: &str) -> Result<bool, posix_ere::Unsupported> {
    posix_ere::compile(pattern).map(|matcher| matcher.matches(subject.as_bytes()))
}
fn safety(subject: &str, pattern: &str) -> Result<bool, Refusal> {
    posix(subject, pattern).map_err(|_| block("safety-pattern", "safety pattern matching failed"))
}
/// The rules that this repository ships. A refusal by one of them does not count a word that the
/// command only carries. A project's own rule sees the raw text: it can be about a commit message.
const SHIPPED: &str = include_str!("../../../.ai-harness/deny-list.yaml");
/// The shipped rows that hold in every project that has no row of the same id.
const EVERYWHERE: [&str; 2] = ["chmod-777-recursive", "dd-of-device"];
const PROTECTED: [&str; 3] = ["main", "master", "release"];
/// The variable with the home folder of the account.
const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
/// The folders of the system. A tool that is no `Edit` or `Write` is stopped only there.
const SYSTEM: &[&str] = if cfg!(windows) {
    &["c:/windows/", "c:/program files", "c:/programdata/"]
} else {
    &[
        "/etc/",
        "/System/",
        "/Library/",
        "/usr/",
        "/bin/",
        "/sbin/",
        "/var/",
        "/private/",
    ]
};
/// The part of a path below the project, with `/` between the names as the rows write it.
fn with_slashes(relative: &str) -> String {
    if cfg!(windows) {
        relative.replace('\\', "/")
    } else {
        relative.to_owned()
    }
}
/// The rows of one list: id, pattern, severity, reason.
fn rows(list: &str) -> Vec<[String; 4]> {
    let mut rows: Vec<[String; 4]> = Vec::new();
    let mut row: [String; 4] = Default::default();
    for line in list.lines() {
        let trimmed = line.trim_start_matches(char::is_whitespace);
        let key = if trimmed.strip_prefix('-').is_some_and(|rest| {
            rest.starts_with(char::is_whitespace) && rest.trim_start().starts_with("id:")
        }) {
            Some(0)
        } else if line.starts_with(char::is_whitespace) && !row[0].is_empty() {
            ["pattern:", "severity:", "reason:"]
                .iter()
                .position(|p| trimmed.starts_with(p))
                .map(|i| i + 1)
        } else {
            None
        };
        if let Some(index) = key {
            if index == 0 {
                if !row[0].is_empty() {
                    rows.push(row);
                }
                row = Default::default();
            }
            let field = line
                .split_once(':')
                .map(|(_, s)| s.trim_start_matches(char::is_whitespace))
                .unwrap_or("");
            let field = field.strip_prefix('"').unwrap_or(field);
            let field = field.strip_suffix('"').unwrap_or(field);
            let field = field.strip_prefix('\'').unwrap_or(field);
            let field = field.strip_suffix('\'').unwrap_or(field);
            row[index] = field.into();
        }
    }
    if !row[0].is_empty() {
        rows.push(row);
    }
    rows
}
fn deny(root: &Path, raw: &str, text: &str, label: &str, output: &mut String) -> Gate {
    if raw.is_empty() {
        return Ok(());
    }
    let path = root.join(".ai-harness/deny-list.yaml");
    // A slip in the list must not refuse the edit that repairs it.
    let repairs = label == "path" && text == ".ai-harness/deny-list.yaml";
    let own = if path.is_file() {
        match fs::read_to_string(path) {
            Ok(list) => list,
            Err(_) if repairs => String::new(),
            Err(_) => {
                return Err(block("deny-list-unreadable", "deny-list parsing failed"));
            }
        }
    } else {
        String::new()
    };
    let own = rows(&own);
    let central = rows(SHIPPED).into_iter().filter(|row| {
        EVERYWHERE.contains(&row[0].as_str()) && own.iter().all(|mine| mine[0] != row[0])
    });
    let rows: Vec<_> = central.chain(own.iter().cloned()).collect();
    for mut row in rows {
        if row[2].is_empty() {
            row[2] = "missing".into();
        }
        // Bash read with whitespace IFS collapses empty fields.
        let fields: Vec<_> = row
            .iter()
            .flat_map(|s| s.split('\t'))
            .filter(|s| !s.is_empty())
            .collect();
        let id = fields.first().copied().unwrap_or("");
        let pattern = fields.get(1).copied().unwrap_or("");
        let severity = fields.get(2).copied().unwrap_or("");
        let reason = fields.get(3..).unwrap_or(&[]).join("\t");
        if id.is_empty() || pattern.is_empty() {
            continue;
        }
        let shipped = severity == "block"
            && SHIPPED
                .lines()
                .any(|line| line.trim() == format!("pattern: '{pattern}'"));
        let subject = if shipped { text } else { raw };
        let pattern = pattern.replace("\\\\", "\\");
        // Twice, so that a row never finds more than in the text as it is written.
        let found = |subject: &str| match posix(subject, &pattern) {
            Ok(true) => {
                let subject = &without_left_out(subject);
                posix(subject, &pattern)
            }
            other => other,
        };
        match found(subject) {
            Ok(true) => (),
            Ok(false) => continue,
            Err(_) if repairs => continue,
            Err(_) => {
                return Err(block(
                    "deny-list-pattern",
                    format!(
                        "deny-list[{id}] is not a usable POSIX regex; fix .ai-harness/deny-list.yaml"
                    ),
                ));
            }
        }
        let message = format!("deny-list[{id}] {label}: {reason}");
        // A message or a search with the words `DROP TABLE` drops no table.
        let about_tables = ["DROP", "TABLE"].iter().all(|v| pattern.contains(v));
        let severity = match severity {
            "block" if about_tables && matches!(found(text), Ok(false)) => "warn",
            severity => severity,
        };
        match severity {
            "block" => return Err(block("deny-list", message)),
            "warn" => warn(output, message),
            "suggest" => {
                output.push_str(&format!(
                    "[hook SUGGEST] pre-tool-use/deny-list[{id}]: {message}\n"
                ));
            }
            // A slip in the list must not switch its rule off.
            _ => {
                return Err(block(
                    "deny-list",
                    format!(
                        "{message} (severity {severity:?} is none of block, warn, suggest and counts as block; fix .ai-harness/deny-list.yaml)"
                    ),
                ));
            }
        }
    }
    Ok(())
}
fn expand(path: &str) -> PathBuf {
    if cfg!(windows) {
        return windows_path::expand(path);
    }
    if path == "~" || path.starts_with("~/") {
        if let Some(home) = env::var_os("HOME") {
            let mut expanded = home;
            expanded.push(&path[1..]);
            return PathBuf::from(expanded);
        }
        if let Ok(result) = Command::new("/usr/bin/id")
            .arg("-un")
            .stderr(Stdio::null())
            .output()
            && result.status.success()
            && let Ok(user) = String::from_utf8(result.stdout)
        {
            let user = user.trim_end_matches('\n');
            if !user.is_empty() {
                return expand(&format!(
                    "~{user}/{}",
                    path.strip_prefix("~/").unwrap_or("")
                ));
            }
        }
    }
    if let Some(tail) = path
        .strip_prefix('~')
        .filter(|s| !s.is_empty() && !s.starts_with('/'))
    {
        let (user, rest) = tail.split_once('/').unwrap_or((tail, ""));
        let passwd_home = |text: &str| {
            text.lines().find_map(|line| {
                let fields: Vec<_> = line.split(':').collect();
                if fields.first().copied() == Some(user) {
                    fields
                        .get(if fields.len() >= 10 { 8 } else { 5 })
                        .map(PathBuf::from)
                } else {
                    None
                }
            })
        };
        let home = fs::read_to_string("/etc/passwd")
            .ok()
            .and_then(|s| passwd_home(&s))
            .or_else(|| {
                // Read the platform account database without evaluating shell text.
                for (program, args) in [
                    ("/usr/bin/id", vec!["-P", user]),
                    ("/usr/bin/getent", vec!["passwd", user]),
                ] {
                    if let Ok(result) = Command::new(program)
                        .args(args)
                        .stderr(Stdio::null())
                        .output()
                        && result.status.success()
                        && let Ok(text) = String::from_utf8(result.stdout)
                        && let Some(home) = passwd_home(&text)
                    {
                        return Some(home);
                    }
                }
                None
            });
        if let Some(home) = home {
            let mut expanded = home.into_os_string();
            if tail.contains('/') {
                expanded.push(format!("/{rest}"));
            }
            return PathBuf::from(expanded);
        }
    }
    PathBuf::from(path)
}
fn resolve(path: &Path) -> io::Result<PathBuf> {
    fn inner(path: &Path, links: usize) -> io::Result<PathBuf> {
        if links > 40 {
            return Err(io::Error::other("symlink loop"));
        }
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            env::current_dir()?.join(path)
        };
        let mut result = PathBuf::new();
        for part in path.components() {
            match part {
                Component::ParentDir => {
                    result.pop();
                }
                Component::CurDir => (),
                _ => {
                    result.push(part);
                    match fs::symlink_metadata(&result) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            let target = fs::read_link(&result)?;
                            result.pop();
                            result = inner(&result.join(target), links + 1)?;
                        }
                        Ok(_) => (),
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                            ) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        Ok(result)
    }
    if cfg!(windows) {
        return windows_path::resolve(path);
    }
    inner(path, 0)
}
const STORE: &str =
    "The memory database is written only by `mir memory`; an edit of the file destroys it.";
/// Whether a path in lower case names the memory database or a file beside it.
fn memory_store(path: &str) -> bool {
    path.starts_with(".mir/memory.db") || path.contains("/.mir/memory.db")
}
/// Whether a recursive or forced `rm` names a hidden file or folder that nothing makes anew. Others,
/// such as `.venv` or `.pytest_cache`, are the output of a program.
fn removes_state(command: &str) -> bool {
    let found = starts(command, (), |start, ()| {
        let (flags, files): (Vec<_>, Vec<_>) = start.args.iter().partition(|v| v.starts_with('-'));
        let forced = flags.iter().any(|v| {
            ["--recursive", "--force"].contains(&v.as_str())
                || !v.starts_with("--") && v.contains(['r', 'R', 'f'])
        });
        start.name == "rm"
            && forced
            && files.iter().any(|v| {
                let v = from_here(v);
                STATE.iter().any(|name| v.starts_with(name))
                    || v.starts_with('.') && v.contains(['*', '?', '[', '{'])
                    || v.split('/').next().is_some_and(|v| can_be(v, "secrets"))
            })
    });
    may_start(found)
}
/// Whether a shell gets a download through its input, on however many lines. The patterns for it see one
/// line at a time. `starts` hands a heredoc on through the pipes, so each download gets one here that no
/// command has.
fn runs_download(command: &str, system: System) -> bool {
    const LOADED: &str = "\u{5}";
    let Ok(load) = regex::Regex::new(r"\b(curl|wget)([\s\\])") else {
        return true;
    };
    if !load.is_match(command) {
        return false;
    }
    let command = load.replace_all(command, format!("$1 <<<{LOADED} $2"));
    let found = starts(&command, 0, |start, given| {
        // What comes to `xargs` are words for the program behind it, and no commands.
        let words = *given > start.args.len();
        *given = match words || start.name == "xargs" {
            true => start.args.len() - start.own,
            false => 0,
        };
        let python = start.name.strip_prefix("python");
        let python = python.is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'));
        !words
            && start.stdin == Some(LOADED)
            && (["bash", "sh", "zsh"].contains(&start.name)
                || python && start.args.first().is_none_or(|v| v == "-")
                || (system == System::Windows || start.name != "cmd")
                    && is_fed(start.name, start.args))
    });
    may_start(found)
}
/// Whether `rm` takes the memory database of the project away, from whatever folder.
fn removes_memory(root: &Path, folder: &Path, command: &str) -> bool {
    let Ok(store) = root.join(".mir").canonicalize() else {
        return false;
    };
    if !store.join("memory.db").exists() {
        return false;
    }
    let found = starts(command, folder.to_path_buf(), |start, folder| {
        if follows_cd(start, folder) || start.name != "rm" {
            return false;
        }
        let (flags, files): (Vec<_>, Vec<_>) = start.args.iter().partition(|v| v.starts_with('-'));
        let whole = flags
            .iter()
            .any(|v| *v == "--recursive" || !v.starts_with("--") && v.contains(['r', 'R']));
        MEMORY.iter().any(|name| {
            let file = store.join(name);
            files.iter().any(|v| reaches(folder, v, &file, whole))
        })
    });
    may_start(found)
}
/// Whether a `git clean` takes the memory database of the project away. Git ignores that file, so
/// `-x` and `-X` delete it, and no commit holds it.
fn cleans_memory(root: &Path, folder: &Path, command: &str) -> bool {
    let Ok(store) = resolve(&root.join(".mir/memory.db")) else {
        return false;
    };
    if !store.is_file() {
        return false;
    }
    cleans(folder, command, |targets, kept| {
        // The database alone is not enough: its last facts can be in `memory.db-wal`.
        let names = [".mir", ".mir/*", ".mir/**", ".mir/memory.db*"];
        let keeps = |v: &&str| names.contains(&v.trim_start_matches('/').trim_end_matches('/'));
        !kept.iter().any(keeps)
            && targets
                .iter()
                .any(|v| resolve(v).is_ok_and(|v| store.starts_with(v)))
    })
}
/// The command without the redirections that write to no file: `2>/dev/null`, `2>&1`.
fn without_quiet(command: &str) -> String {
    regex::Regex::new(r"(?:[0-9]*>&[0-9-]|[0-9&]*>>?[ \t]*/dev/null)([\s;|&)]|$)").map_or_else(
        |_| command.into(),
        |quiet| quiet.replace_all(command, "$1").into(),
    )
}
/// The command without the places that a `find` leaves out, `-not -path './.git/*'`, for the rows of a
/// project that name such a place. Only when everything in it reads: beside a `find` that deletes, a
/// program such as `xargs` or `rm`, a redirection into a file, or a word that the shell still makes and
/// that can be `-delete`, the row sees the whole text.
fn without_left_out(command: &str) -> String {
    if without_quiet(command).contains(['$', '`', '{', '>']) {
        return command.into();
    }
    let mut searches = false;
    let acts = starts(command, (), |start, ()| {
        // `-o x`, `-uox` and `--output=x` write a file; `--compress-program=x` starts a program.
        let writes = |v: &String| match v.strip_prefix("--") {
            Some(long) => long.starts_with('o') || long.starts_with("co"),
            None => v.starts_with('-') && v.contains('o'),
        };
        if start.name == "sort" && start.args.iter().any(writes) {
            return true;
        }
        if start.name != "find" {
            return !READERS.contains(&start.name) && !["cd", "ls", "sort"].contains(&start.name);
        }
        searches = true;
        let acts = ["-delete", "-exec", "-ok", "-fls", "-fprint"];
        let does = |v: &String| acts.iter().any(|act| v.starts_with(act));
        start.args.iter().any(does)
    });
    if acts != Ok(Some(false)) || !searches {
        return command.into();
    }
    let place = r#"-i?(?:path|wholename|name)\s+(?:'[^']*'|"[^"$`]*"|[^\s;&|<>()'"$`]+)"#;
    [
        (format!(r"(?:-not|!|\\!)\s+{place}"), "-not -path _"),
        (format!(r"{place}(\s+-prune)"), "-path _$1"),
    ]
    .iter()
    .fold(command.to_owned(), |text, (pattern, to)| {
        regex::Regex::new(pattern).map_or(text.clone(), |v| v.replace_all(&text, *to).into())
    })
}
/// What the rules for a target say, or `Err` when it cannot be inspected.
fn root_gate(root: &Path, path: &str) -> Result<Gate, ()> {
    let root = resolve(root).map_err(|_| ())?;
    let candidate = expand(path);
    let candidate = resolve(&root.join(candidate)).map_err(|_| ())?;
    let Ok(relative) = candidate.strip_prefix(&root) else {
        return Ok(Err(block(PATH_EXTERNAL, "patch path outside project root")));
    };
    if relative
        .components()
        .any(|p| p.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return Ok(Err(block(
            PATH_PROTECTED,
            "patch targets git internal state",
        )));
    }
    if memory_store(&with_slashes(&relative.to_string_lossy()).to_ascii_lowercase()) {
        return Ok(Err(block(PATH_PROTECTED, STORE)));
    }
    Ok(
        if relative
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(secret)
        {
            Err(block(
                PATH_SECRET,
                "patch targets a secret or credential file",
            ))
        } else {
            Ok(())
        },
    )
}
/// The names below `base`, when `path` lies below it and the whole path is plain UTF-8.
fn names_below<'a>(path: &'a Path, base: &Path) -> Option<Vec<&'a str>> {
    path.to_str()?;
    path.strip_prefix(base)
        .ok()?
        .components()
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect()
}
/// A file below `projects/<one name>/memory`.
fn memory_file(path: &Path, projects: &Path) -> bool {
    names_below(path, projects).is_some_and(|rest| rest.len() > 2 && rest[1] == "memory")
}
/// A file inside a `scratchpad` folder of the Claude temp tree. On Windows this tree lies in the
/// temporary folder of the account, whose name needs no number of a user.
fn scratchpad_file(path: &Path) -> bool {
    let (bases, tree) = if cfg!(windows) {
        let temp = env::temp_dir();
        let real = resolve(&temp).unwrap_or_else(|_| temp.clone());
        (vec![temp, real], "claude")
    } else {
        (vec!["/private/tmp".into(), "/tmp".into()], "claude-")
    };
    bases.iter().any(|base| {
        names_below(path, base).is_some_and(|rest| {
            rest.first().is_some_and(|name| name.starts_with(tree))
                && rest[1..]
                    .iter()
                    .position(|name| *name == "scratchpad")
                    .is_some_and(|at| at + 2 < rest.len())
        })
    })
}
/// The two places outside the project that Edit and Write may reach: the automatic memory folder
/// of a project in the Claude config directory, and a session scratchpad. The path as written
/// and its resolved form must both name such a file, so a link elsewhere that points into one
/// of them does not qualify.
fn sanctioned_surface(written: &Path, resolved: &Path, config: Option<&Path>) -> bool {
    if !written.is_absolute()
        || written
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return false;
    }
    let memory = config.filter(|c| c.is_absolute()).is_some_and(|config| {
        let projects = config.join("projects");
        memory_file(written, &projects)
            && resolve(&projects).is_ok_and(|real| memory_file(resolved, &real))
    });
    memory || (scratchpad_file(written) && scratchpad_file(resolved))
}
fn claude_config() -> Option<PathBuf> {
    let set = |key: &str| env::var_os(key).filter(|value| !value.is_empty());
    set("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| set(HOME).map(|home| Path::new(&home).join(".claude")))
}
fn path_guard(
    root: &Path,
    cwd: &str,
    tool: &str,
    path: &str,
    exact: bool,
    output: &mut String,
) -> Gate {
    // A path that extraction altered is not the name the tool opens.
    let config = exact.then(claude_config).flatten();
    screen_path(root, cwd, tool, path, exact, config.as_deref(), output)
}
fn screen_path(
    root: &Path,
    cwd: &str,
    tool: &str,
    path: &str,
    exact: bool,
    config: Option<&Path>,
    output: &mut String,
) -> Gate {
    if path.is_empty() {
        return Ok(());
    }
    let plain;
    let path = if cfg!(windows) {
        plain = windows_path::plain(path);
        &*plain
    } else {
        path
    };
    if matches!(tool, "apply_patch" | "ApplyPatch") {
        root_gate(root, path)
            .map_err(|()| block(PATH_INSPECTION, "patch path safety inspection failed"))??;
        // A rule of the project names its paths from the root. A patch may name the same file by its
        // full path, so both forms are looked at.
        deny(root, path, path, "path", output)?;
        let named = expand(path);
        let relative = |base: &Path, target: &Path| {
            let below = target.strip_prefix(base).ok()?.to_str()?;
            let below = with_slashes(below);
            (!below.is_empty() && below != path).then_some(below)
        };
        let below = relative(root, &named).or_else(|| {
            let base = resolve(root).ok()?;
            relative(&base, &resolve(&base.join(&named)).ok()?)
        });
        return below.map_or(Ok(()), |v| deny(root, &v, &v, "path", output));
    }
    let resolved_root =
        resolve(root).map_err(|_| block(PATH_INSPECTION, "project path resolution failed"))?;
    let base = resolved_root.join(expand(cwd));
    let resolved = resolve(&base.join(expand(path)))
        .map_err(|_| block(PATH_INSPECTION, "project path resolution failed"))?;
    let relative = resolved
        .strip_prefix(&resolved_root)
        .ok()
        .and_then(|p| p.to_str())
        .map(|p| if p.is_empty() { "." } else { p })
        .unwrap_or("");
    let relative = &*with_slashes(relative);
    let surface = exact
        && resolved.strip_prefix(&resolved_root).is_err()
        && matches!(tool, "Edit" | "Write")
        && sanctioned_surface(&expand(path), &resolved, config);
    if relative.is_empty()
        && !surface
        && SYSTEM.iter().any(|p| {
            if cfg!(windows) {
                path.to_ascii_lowercase().starts_with(p)
            } else {
                path.starts_with(p)
            }
        })
    {
        return Err(block(
            PATH_EXTERNAL,
            format!("Write outside project root: {path}"),
        ));
    }
    if Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(secret)
    {
        return Err(block(
            PATH_SECRET,
            format!("Write to secret/credential file: {path}"),
        ));
    }
    let folded = path.to_ascii_lowercase();
    if safety(&folded, r"(^|/)\.git/(config|hooks/|refs/|objects/)")? {
        return Err(block(
            PATH_PROTECTED,
            format!("Write to git internal state: {path}"),
        ));
    }
    if memory_store(&folded) {
        return Err(block(PATH_PROTECTED, STORE));
    }
    if delegated() && (path == "tasks/plan.md" || path.ends_with("/tasks/plan.md")) {
        return Err(block(
            PLAN_CURSOR,
            "ADR-60 R5: a sub-agent/codex context must not edit the main control-plane cursor tasks/plan.md — the control_plane main owns it (report your result via your final message + the JobRegistry, never plan.md)",
        ));
    }
    let subject = if relative.is_empty() { path } else { relative };
    deny(root, subject, subject, "path", output)?;
    if surface {
        // The checks of `root_gate` that still apply to a target outside the root.
        if resolved.components().any(|p| p.as_os_str() == ".git") {
            return Err(block(PATH_PROTECTED, "patch targets git internal state"));
        }
        if resolved
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(secret)
        {
            return Err(block(
                PATH_SECRET,
                "patch targets a secret or credential file",
            ));
        }
        return Ok(());
    }
    if matches!(tool, "Edit" | "Write") {
        root_gate(root, path)
            .map_err(|()| block(PATH_INSPECTION, "file path safety inspection failed"))??;
    }
    Ok(())
}
fn decimal_integer(text: &str) -> Option<String> {
    let text = text.trim();
    let (negative, digits) = if let Some(rest) = text.strip_prefix('-') {
        (true, rest)
    } else {
        (false, text.strip_prefix('+').unwrap_or(text))
    };
    let mut result = String::new();
    let mut previous_digit = false;
    for c in digits.chars() {
        if c == '_' {
            if !previous_digit {
                return None;
            }
            previous_digit = false;
        } else {
            let digit = crate::python_decimal::decimal_digit(c)?;
            result.push(char::from(b'0' + digit as u8));
            previous_digit = true;
        }
    }
    if !previous_digit {
        return None;
    }
    let result = result.trim_start_matches('0');
    Some(if result.is_empty() {
        "0".into()
    } else if negative {
        format!("-{result}")
    } else {
        result.into()
    })
}

// Keep JSON integer tokens intact: Value otherwise rounds integers beyond u64 to f64.
fn phase_equals(raw: &serde_json::value::RawValue, phase: &str) -> bool {
    if let Some(integer) = decimal_integer(raw.get()) {
        return integer == phase;
    }
    match serde_json::from_str::<Value>(raw.get()) {
        Ok(Value::Bool(v)) => phase == if v { "1" } else { "0" },
        Ok(Value::Number(n)) => {
            n.as_f64()
                .filter(|v| v.is_finite() && v.fract() == 0.0)
                .and_then(|v| decimal_integer(&format!("{v:.0}")))
                .as_deref()
                == Some(phase)
        }
        _ => false,
    }
}

fn enabled_phase(config: &[u8], phase: &str) -> Option<bool> {
    type Object = std::collections::HashMap<String, Box<serde_json::value::RawValue>>;
    let config: Object = serde_json::from_slice(config).ok()?;
    let phase = decimal_integer(phase)?;
    let Some(phases) = config.get("enabled_phases") else {
        return Some(false);
    };
    let phases: Vec<Object> = serde_json::from_str(phases.get()).ok()?;
    // Python builds the entire list before testing membership, so a missing key fails.
    let phases = phases
        .iter()
        .map(|p| p.get("phase"))
        .collect::<Option<Vec<_>>>()?;
    Some(phases.iter().any(|p| phase_equals(p, &phase)))
}

fn policy(
    root: &Path,
    default_cwd: &Path,
    input: &[u8],
    output: &mut String,
    used: &mut Vec<String>,
    reading: &Reading,
    verify: impl FnOnce() -> u8,
) -> Gate {
    let (documents, tool) = tool_documents_and_name(input).ok_or_else(|| {
        block(
            PAYLOAD,
            "Malformed PreToolUse payload for filter: .tool_name",
        )
    })?;
    let tin_extract = |keys: &[&str]| stream_extract(&documents, true, keys);
    // Monitor of Claude Code runs its `command` in the shell of Bash; without one it opens a socket.
    let tool = if tool == "Monitor" && tin_extract(&["command"]).is_some() {
        "Bash".into()
    } else {
        tool
    };
    *used = crate::mir_use::of_call(&tool, &documents);
    let value = documents.last().unwrap_or(&Value::Null);
    let cwd = stream_extract(&documents, false, &["cwd"])
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default_cwd.to_str().unwrap_or(".").into());
    let tin = &value["tool_input"];
    if delegated() {
        if matches!(tool.as_str(), "apply_patch" | "ApplyPatch") {
            let patch =
                tin_extract(&["command", "input", "patch", "content"]).unwrap_or_else(|| raw(tin));
            if safety(
                &patch,
                r"(^|[^[:alnum:]_./-])tasks/plan\.md([^[:alnum:]_]|$)",
            )? {
                return Err(block(
                    PLAN_CURSOR,
                    "ADR-60 R5: a sub-agent/codex context must not edit the main control-plane cursor tasks/plan.md via apply_patch — the control_plane main owns it (report your result via your final message + the JobRegistry, never plan.md)",
                ));
            }
        } else if let Some(text) =
            reading.text(&tool, &tin_extract(&["command"]).unwrap_or_default())
        {
            let command = without_quiet(&with_slashes(&text.bash));
            if safety(&command, r"tasks/plan\.md")?
                && safety(
                    &command,
                    r"(>>?|(^|[[:space:];&|(])(tee|truncate|dd|mv)([[:space:]]|$)|sed[[:space:]]+(-[[:alnum:]]+[[:space:]]+)*-i|[[:space:]]cp([[:space:]]|$)|(^|[;&|(])cp[[:space:]][^;&|]*tasks/plan\.md[^[:space:]]?[[:space:]]*($|[;&|)]))",
                )?
            {
                return Err(block(
                    PLAN_CURSOR,
                    "ADR-60 R5: a sub-agent/codex context must not write the main control-plane cursor tasks/plan.md via Bash — the control_plane main owns it (report your result via your final message + the JobRegistry, never plan.md)",
                ));
            }
        }
    }
    if reading.text(&tool, "").is_some() {
        let command = tin_extract(&["command"]).ok_or_else(|| {
            block(
                PAYLOAD,
                "Malformed PreToolUse payload for filter: .tool_input.command",
            )
        })?;
        if command.is_empty() {
            return Err(block(PAYLOAD, "Empty Bash command payload"));
        }
        let read = reading.text(&tool, &command).unwrap_or_default();
        if let Some(why) = read.unread {
            return Err(block(
                SCREENING,
                match why {
                    Stop::Deep => {
                        "A text stands so deep in other texts that the guard did not read it. Start its commands without the shells or the `$(...)` around them."
                    }
                    Stop::Long => {
                        "With its variables, and with the texts that it hands to other shells and programs, this command is too long for the guard, which did not read it to its end. Write the long text into a file with the Write tool, or make several commands of it."
                    }
                },
            ));
        }
        let command = &*read.bash;
        let finds = |search| read.forms().any(|v| may_start(runs(v, search)));
        // The rules for the raw text do not see a word that the command only carries.
        let shown = |command: &str| {
            let text = without_carried(command);
            without_json_tool(text.as_deref().unwrap_or(command))
        };
        let text = &*shown(command);
        // Two patterns are too strict for a command over several lines: the one for `rm` refuses a temporary
        // path, and the one for a download a filter for JSON. There `finds` and `runs_download` know more.
        let lines = &*shown(&read.lines);
        if safety(
            lines,
            r"(^|[^[:alnum:]_.-])rm[[:space:]]+(-[rRfF]+[[:space:]]+)+(/|~|\$HOME|\*|\.\.?([^[:alnum:]_.-]|$)|\.[^[:space:]]*[*?[{]|\.(env|git|mir|claude|codex|agents|ssh|aws))",
        )? || finds(Search::Removal)
            || read.forms().any(removes_state)
        {
            return Err(block(
                "rm-target",
                "Destructive rm pattern: a recursive or forced rm is always refused when its target starts with /, ~, $HOME, * or ./, is . or .., is a pattern with a dot in front, or is .env or a folder such as .git, .mir, .claude or .codex. Inside the repository name the folder by its relative path. An exact path below a folder tmp passes in quotes. Any other deletion is the user's to run.",
            ));
        }
        // The folder of the session: another work tree, or a folder in one.
        let folder = root.join(expand(&cwd));
        let folder = if folder.is_dir() { &*folder } else { root };
        if read.forms().any(|v| removes_memory(root, folder, v)) {
            return Err(block(
                PATH_PROTECTED,
                "This `rm` deletes the memory database .mir/memory.db, which Git ignores and no commit holds. Its removal is the user's to run.",
            ));
        }
        if read.forms().any(|v| cleans_memory(root, folder, v)) {
            return Err(block(
                PATH_PROTECTED,
                "This `git clean` deletes the memory database .mir/memory.db, which Git ignores and no commit holds. Keep it with `git clean -fdx -e .mir`, or name the folders to clean.",
            ));
        }
        if read.forms().any(|v| cleans_env(folder, v)) {
            return Err(block(
                PATH_PROTECTED,
                "This `git clean` deletes an .env file, which Git ignores and no commit holds. Keep it with `git clean -fdx -e .mir -e '.env*' -e secrets`, or name the folders to clean.",
            ));
        }
        let push = r"git[[:space:]]+push([[:space:]]+[^[:space:];&|]+)*[[:space:]]+";
        if safety(
            text,
            &format!("{push}((-f|--force|--force-with-lease)([[:space:]]|[;&|\"']|$)|[+])"),
        )? && safety(
            text,
            &format!("{push}[+]?([^[:space:];&|]*/)?(main|master|release)([[:space:]]|[;&|\"']|$)"),
        )? || read.forms().any(|v| {
            forces_protected(folder, v, |v| {
                v.rsplit('/').next().is_some_and(|v| PROTECTED.contains(&v))
            })
        }) {
            return Err(block(
                "force-push",
                "Force push to a protected branch is always refused; only the user runs one. The guard reads the whole command text. Words that are only a quote, a search or test data pass in quotes when the call starts nothing but echo, printf, cat, grep, rg or git add, commit, log; write a longer text, or a file that the same call commits, with the Write tool.",
            ));
        }
        if safety(
            text,
            r"git[[:space:]]+rebase[[:space:]]+([^;&|]*[[:space:]/])?main([^[:alnum:]_-]|$)",
        )? && !rebases_topic(folder, command)
        {
            return Err(block(
                "history-rewrite",
                "History rewrite on shared refs. Always refused: use a new commit or a revert, or ask the user to run it. On a topic branch `git rebase main` passes when it stands alone in its command.",
            ));
        }
        for (reason, pattern, message) in [
            (
                "bypass-flag",
                r"(--no-verify|--no-gpg-sign|-c[[:space:]]+commit\.gpgsign=false)",
                "Hook or signing bypass flag. Commit without it; if a hook fails, fix the cause or report it.",
            ),
            (
                "history-rewrite",
                r"git[[:space:]]+(reset[[:space:]]+--hard[[:space:]]+origin|filter-branch|filter-repo)",
                "History rewrite on shared refs. Always refused: use a new commit or a revert, or ask the user to run it.",
            ),
            (
                "piped-install",
                r"(curl|wget)([^|]*(\|[^|;&]+)*\|&?[[:space:]]*(/[^[:space:];&|]*/)?((env|exec|command|nohup)[[:space:]]+(-[^[:space:];&|]+[[:space:]]+)*)?([[:alnum:]_]+=([^[:space:];&|]|'[^']*')*[[:space:]]+)*(/[^[:space:];&|]*/)?(bash|sh|zsh)|[^|]*\|[[:space:]]*python[0-9.]*)([^[:alnum:]_-]|$)",
                "Piped remote install is always refused. Tell the user the source and what it installs; the user runs it.",
            ),
            (
                "piped-install",
                r"(^|[^[:alnum:]_.-])(bash|sh|zsh|source|eval)[[:space:]]+(-[[:alpha:]]+[[:space:]]+)*.?([$<][(]|`)[[:space:]]*(curl|wget)[[:space:]]",
                "A shell that runs a download is always refused. Tell the user the source and what it installs; the user runs it.",
            ),
            (
                "admin-rights",
                r"(^|[[:space:];&|(`]|/)sudo([[:space:]]|$)",
                "This command needs administrator rights: ask the user to run it.",
            ),
        ] {
            let text = if pattern.contains("python") {
                lines
            } else {
                text
            };
            if safety(text, pattern)? || reason == "bypass-flag" && finds(Search::NoVerify) {
                return Err(block(reason, message));
            }
        }
        // `curl x | pwsh -`: what comes to the input of these shells runs, but only without a text or a
        // file of their own.
        if read.fed
            && safety(
                text,
                r"(curl|wget)[^|]*(\|[^|;&]+)*\|&?[[:space:]]*(/[^[:space:];&|]*/)?((env|exec|command|nohup)[[:space:]]+(-[^[:space:];&|]+[[:space:]]+)*)?([[:alnum:]_]+=([^[:space:];&|]|'[^']*')*[[:space:]]+)*(/[^[:space:];&|]*/)?(pwsh|powershell|cmd)([^[:alnum:]_-]|$)",
            )?
            || runs_download(command, reading.system)
            || reading.system == System::Windows
                && safety(
                    text,
                    r"(^|[^[:alnum:]_.-])(pwsh|powershell)[[:space:]]+(-[[:alpha:]]+[[:space:]]+)*.?([$<][(]|`)[[:space:]]*(curl|wget)[[:space:]]",
                )?
        {
            return Err(block(
                "piped-install",
                "A shell that runs a download is always refused. Tell the user the source and what it installs; the user runs it.",
            ));
        }
        match runs(command, Search::CodexExec) {
            Ok(Some(false)) if !finds(Search::CodexExec) => (),
            Ok(Some(_)) => {
                return Err(block(
                    "codex-exec",
                    "raw codex exec/e is banned: start Codex from the Main's own shell with the companion script of the Codex plugin (codex-companion.mjs task)",
                ));
            }
            Ok(None) | Err(_) => return Err(block(SCREENING, "Bash command screening failed")),
        }
        if enabled("MIR_PRE_COMMIT_VERIFY")
            && safety(
                command,
                r"(^|[[:space:]])git[[:space:]]+commit([[:space:]]|$)",
            )?
        {
            // Preserve continuation order without spawning a second shell hook.
            if verify() != 0 {
                return Err(block(
                    "pre-commit",
                    "pre-commit verification failed for code changes. Fix the failing check, then commit again.",
                ));
            }
        }
        deny(root, &read.written, text, "bash", output)?;
    }
    if matches!(tool.as_str(), "Write" | "Edit" | "NotebookEdit") {
        let path=tin_extract(&["file_path","path","notebook_path"]).ok_or_else(|| block(PAYLOAD, "Malformed PreToolUse payload for filter: .tool_input.file_path // .tool_input.path // .tool_input.notebook_path"))?;
        if path.is_empty() {
            return Err(block(PAYLOAD, "Empty file path payload"));
        }
        let exact = documents.len() == 1
            && ["file_path", "path", "notebook_path"]
                .iter()
                .map(|key| &tin[*key])
                .find(|v| !v.is_null() && **v != false)
                .and_then(Value::as_str)
                == Some(path.as_str());
        path_guard(root, &cwd, &tool, &path, exact, output)?;
    }
    if matches!(tool.as_str(), "apply_patch" | "ApplyPatch") {
        let patch_value = ["command", "input", "patch", "content"]
            .iter()
            .map(|k| &tin[*k])
            .find(|v| !v.is_null() && **v != false);
        let patch = patch_value
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| block(PAYLOAD, "Malformed apply_patch payload"))?;
        let patch = patch.replace('\0', "");
        for line in patch.split('\n').map(str::trim) {
            for prefix in [
                "*** Add File: ",
                "*** Update File: ",
                "*** Delete File: ",
                "*** Move to: ",
            ] {
                if let Some(path) = line.strip_prefix(prefix) {
                    path_guard(root, &cwd, &tool, path.trim(), false, output)?;
                    break;
                }
            }
        }
    }
    let config = root.join("config/bluebrick-paths.json");
    if config.is_file()
        && matches!(tool.as_str(), "Edit" | "Write")
        && let Some(path) = tin_extract(&["file_path", "path"]).filter(|s| !s.is_empty())
    {
        match fs::read(config)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        {
            Some(Value::Object(mapping)) => {
                let pwd = clean(env::var("PWD").unwrap_or_default());
                let on_windows = windows_path::below(&root.to_string_lossy(), &path);
                let relative = if cfg!(windows) {
                    on_windows.as_deref()
                } else {
                    below(&pwd.to_string_lossy(), &path).filter(|_| !pwd.as_os_str().is_empty())
                };
                // serde_json's default map is sorted; recover insertion order from raw pairs below.
                let ordered = fs::read(root.join("config/bluebrick-paths.json"))
                    .ok()
                    .and_then(|b| ordered_mapping(&b).ok())
                    .unwrap_or_else(|| mapping.into_iter().collect());
                if let Some((_, brick)) = ordered.iter().find(|(prefix, _)| {
                    path.starts_with(prefix) || relative.is_some_and(|p| p.starts_with(prefix))
                }) {
                    let brick = match brick {
                        Value::String(s) => s.clone(),
                        v => python_repr(v),
                    };
                    if !brick.is_empty() {
                        warn(
                            output,
                            format!(
                                "[bluebrick] read docs/bluebricks/{brick}.md before changing {path}"
                            ),
                        );
                    }
                }
            }
            _ => warn(output, "bluebrick advisory inspection failed"),
        }
    }
    if enabled("MIR_ENABLED_PHASES_CHECK") {
        let family = env::var("MIR_FAMILY_SLUG")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "your-harness".into());
        let phase = env::var("MIR_ACTIVE_PHASE").unwrap_or_default();
        let config = root.join(format!("config/repos/{family}.json"));
        if !phase.is_empty() && config.is_file() {
            let allowed = fs::read(config)
                .ok()
                .and_then(|b| enabled_phase(&b, &phase));
            match allowed {
                Some(true) => (),
                Some(false) => warn(
                    output,
                    format!(
                        "phase {phase} is not in enabled_phases for family {family} (advisory only)"
                    ),
                ),
                None => warn(output, "enabled-phases advisory inspection failed"),
            }
        }
    }
    if enabled("MIR_TOOL_CONTRACT_REQUIRED") {
        // The enclosing hook suppresses leaf details just as the shell entry
        // does; no Python process or source marker is required.
        let exit = crate::tool_contract_hook::validate(input, &mut String::new());
        if exit != 0 {
            return Err(Refusal {
                reason: "tool-contract",
                message: format!(
                    "[mir CONTRACT BLOCK] tool contract validation failed (exit {exit}); inspect project-hooks tool-contract\n"
                ),
            });
        }
    } else if enabled("MIR_TOOL_CONTRACT_LOG") {
        let present = if documents.len() != 1 {
            None
        } else {
            match tin {
                Value::Null if value.get("tool_input").is_none() => Some(false),
                Value::Object(m) => Some(m.contains_key("_mir_contract")),
                Value::Array(a) => Some(a.iter().any(|v| v == "_mir_contract")),
                Value::String(s) => Some(s.contains("_mir_contract")),
                _ => None,
            }
        };
        match present { Some(true)=>(), Some(false)=>output.push_str("[mir TC ADVISORY LOG] tool call missing _mir_contract (advisory only, not enforced)\n"), None=>warn(output,"tool-contract advisory inspection failed") }
    }
    Ok(())
}

fn python_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(v) => if *v { "True" } else { "False" }.into(),
        Value::String(text) => {
            let quote = if text.contains('\'') && !text.contains('"') {
                '"'
            } else {
                '\''
            };
            let mut result = String::from(quote);
            for c in text.chars() {
                match c {
                    '\\' => result.push_str("\\\\"),
                    '\n' => result.push_str("\\n"),
                    '\r' => result.push_str("\\r"),
                    '\t' => result.push_str("\\t"),
                    c if c == quote => {
                        result.push('\\');
                        result.push(c);
                    }
                    c if c.is_control() => result.push_str(&format!("\\x{:02x}", c as u32)),
                    c => result.push(c),
                }
            }
            result.push(quote);
            result
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(items) => format!(
            "{{{}}}",
            items
                .iter()
                .map(|(key, v)| format!(
                    "{}: {}",
                    python_repr(&Value::String(key.clone())),
                    python_repr(v)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Number(number) => number.to_string(),
    }
}

fn ordered_mapping(bytes: &[u8]) -> Result<Vec<(String, Value)>, serde_json::Error> {
    struct Pairs;
    impl<'de> serde::de::Visitor<'de> for Pairs {
        type Value = Vec<(String, Value)>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("object")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut pairs = Vec::new();
            while let Some(pair) = map.next_entry()? {
                pairs.push(pair);
            }
            Ok(pairs)
        }
    }
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    serde::de::Deserializer::deserialize_map(&mut deserializer, Pairs)
}

pub fn run() -> u8 {
    let root = direct_project();
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    let (code, notices) = run_for_project(&root, &root, input, crate::pre_commit_verification::run);
    if !notices.is_empty() {
        let _ = io::stdout().write_all(with_context("", "PreToolUse", &notices).as_bytes());
    }
    code
}

fn serves_guard(root: &Path) -> bool {
    read_harness_object(root, "project-hooks.json")
        .ok()
        .flatten()
        .and_then(|bytes| PluginDeclaration::parse(&bytes))
        .is_some_and(|declaration| declaration.serves_pre_tool_use())
}

// A plugin-served project whose receipt is absent, or central but not ready for this root, or
// central whose recorded declaration or policy fact no longer holds, has the central receipt
// issued once; the writer re-proves the conversion and the gate then decides as for every other
// project. A ready central receipt whose facts hold costs one read of the receipt, the
// declaration and the policy. A link, an adoption manifest or another mode is never touched.
fn issue_central_receipt(root: &Path) {
    let receipt = root.join(".mir/bootstrap-receipt.json");
    let issuing = match fs::symlink_metadata(&receipt) {
        Err(error) => error.kind() == io::ErrorKind::NotFound,
        Ok(entry) => {
            entry.is_file()
                && fs::read(&receipt)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .is_some_and(|value| {
                        value["mode"] == "central_form"
                            && !(value["schema_version"] == 1
                                && value["status"] == "ready"
                                && canonical(root).is_ok_and(|real| {
                                    real.to_str() == value["project_root"].as_str()
                                })
                                && handoff_packet::bootstrap_state::central_facts_hold(
                                    root, &value,
                                ))
                    })
        }
    };
    if issuing
        && fs::symlink_metadata(root.join("config/bootstrap-adoption.json"))
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        && serves_guard(root)
    {
        // Whatever the writer returns, the gate decides.
        let _ = handoff_packet::central_receipt::issue(root, None, false);
    }
}

/// The status, and the notices of an allowed call: a client shows the stderr of such a call to nobody,
/// so the caller hands them to the model on stdout. A refusal reaches the model through stderr.
pub fn run_for_project(
    root: &Path,
    default_cwd: &Path,
    input: Vec<u8>,
    verify: impl FnOnce() -> u8,
) -> (u8, String) {
    let input = framed(input);
    issue_central_receipt(root);
    let gate_started = Instant::now();
    let (message, code) = handoff_packet::bootstrap_enforce::enforce(&input, root);
    // The receipt cannot be issued while the policy is invalid, so the gate would refuse the very
    // edit that repairs it. It stays out, as for an unusable declaration: each job that reads the
    // policy writes nothing and says so, and every other rule holds.
    if code == 2
        && let Some(reason) = unusable_policy(root)
    {
        let news = format!(
            "[mir] harness/project-policy.json cannot be used ({reason}). Until it is repaired no job uses the broken part: the check before a merge can be off, and sub-agents can follow the setting of the account. Repair the file, or take the last committed one back with `git restore harness/project-policy.json`, and tell the user."
        );
        return rules_with_news(root, default_cwd, &input, "policy ", &news, verify);
    }
    if code != 0 {
        let _ = io::stderr().write_all(message.as_bytes());
        if code != 2 {
            let refusal = block(BOOTSTRAP_GATE, "bootstrap gate enforcement failed");
            let _ = io::stderr().write_all(refusal.message.as_bytes());
        }
        // The gate also refuses where nobody converted the project: a line only where the guard is
        // served, and never through a link.
        if serves_guard(root) && invocation_log::path_error(root).is_none() {
            invocation_log::hook(root, JOB, 2, gate_started, &[], Some(BOOTSTRAP_GATE));
        }
        return (2, String::new());
    }
    rules(root, default_cwd, &input, verify)
}

/// Bash command substitution strips trailing LF before all consumers.
fn framed(mut input: Vec<u8>) -> Vec<u8> {
    while input.last() == Some(&b'\n') {
        input.pop();
    }
    input.retain(|b| *b != 0);
    input
}

/// The guard of a project whose declaration cannot be used. The bootstrap gate compares the
/// declaration with its receipt, so it would refuse the very edit that repairs the file: it stays
/// out. Every other rule needs no declaration and holds.
pub fn run_undeclared(
    root: &Path,
    default_cwd: &Path,
    input: Vec<u8>,
    verify: impl FnOnce() -> u8,
) -> (u8, String) {
    let input = framed(input);
    rules_with_news(root, default_cwd, &input, "", UNUSABLE_DECLARATION, verify)
}

/// The policy of a central project that no job accepts. A project with an adoption manifest or
/// another receipt keeps its gate.
fn unusable_policy(root: &Path) -> Option<String> {
    let absent = |path| {
        fs::symlink_metadata(root.join(path))
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    let central = absent("config/bootstrap-adoption.json")
        && (absent(".mir/bootstrap-receipt.json")
            || handoff_packet::bootstrap_state::central_context(root));
    if !central || !serves_guard(root) {
        return None;
    }
    handoff_packet::init_plan::unusable_policy(root)
}

/// The rules without the bootstrap gate, and `line` once in each session. `kind` keeps the lines
/// of one session apart.
fn rules_with_news(
    root: &Path,
    default_cwd: &Path,
    input: &[u8],
    kind: &str,
    line: &str,
    verify: impl FnOnce() -> u8,
) -> (u8, String) {
    let news = first_in_session(root, input, kind);
    let (code, mut notices) = rules(root, default_cwd, input, verify);
    if news && code != 0 {
        let _ = writeln!(io::stderr(), "{line}");
    } else if news {
        if !notices.is_empty() {
            notices.push('\n');
        }
        notices.push_str(line);
    }
    (code, notices)
}

/// Whether this session has not heard yet of the unusable file. The file names the sessions that did,
/// one in a line. Without a session or a plain place for the file the line comes with every call.
fn first_in_session(root: &Path, input: &[u8], kind: &str) -> bool {
    let session = tool_documents_and_name(input)
        .and_then(|(documents, _)| stream_extract(&documents, false, &["session_id"]))
        .filter(|session| {
            (1..=MAX_SESSION).contains(&session.len()) && !session.contains(char::is_control)
        })
        .map(|session| format!("{kind}{session}"));
    let Some(session) = session else {
        return true;
    };
    let places = [(".mir", true), (".mir/runtime", true), (SAID, false)];
    if invocation_log::unplain(root, &places).is_some() {
        return true;
    }
    let path = root.join(SAID);
    let small = fs::metadata(&path).is_ok_and(|meta| meta.len() <= MAX_SAID);
    let mut said = if small {
        fs::read_to_string(&path).unwrap_or_default()
    } else {
        String::new()
    };
    if said.lines().any(|line| line == session) {
        return false;
    }
    said.push_str(&session);
    said.push('\n');
    let _ = fs::create_dir_all(root.join(".mir/runtime"));
    let _ = fs::write(&path, said);
    true
}

fn rules(
    root: &Path,
    default_cwd: &Path,
    input: &[u8],
    verify: impl FnOnce() -> u8,
) -> (u8, String) {
    let started = Instant::now();
    let mut output = String::new();
    let mut used = Vec::new();
    let mut reading = Reading::here();
    reading.places.project = root.to_string_lossy().into_owned();
    let (code, reason) = match policy(
        root,
        default_cwd,
        input,
        &mut output,
        &mut used,
        &reading,
        verify,
    ) {
        Ok(()) => (0, None),
        Err(refusal) => {
            output.push_str(&refusal.message);
            output.push_str(REPORT_HINT);
            (2, Some(refusal.reason))
        }
    };
    let _ = io::stderr().write_all(output.as_bytes());
    invocation_log::hook(root, JOB, i32::from(code), started, &used, reason);
    if code != 0 {
        return (code, String::new());
    }
    // The contract line of the log mode is a log entry, not a notice.
    let notices: Vec<_> = output
        .lines()
        .filter(|line| !line.starts_with("[mir TC ADVISORY LOG]"))
        .collect();
    (code, notices.join("\n"))
}

// The surfaces are POSIX paths; a drive-letter host reads none of these as absolute.
#[cfg(all(test, unix))]
mod surface_tests {
    use super::{resolve, sanctioned_surface, screen_path};
    use std::path::Path;

    const CONFIG: &str = "/claude-fixture/.claude";

    fn same(path: &str) -> bool {
        sanctioned_surface(Path::new(path), Path::new(path), Some(Path::new(CONFIG)))
    }

    #[test]
    fn only_memory_files_and_scratchpad_files_are_sanctioned() {
        for (path, expected) in [
            ("/claude-fixture/.claude/projects/p/memory/note.md", true),
            (
                "/claude-fixture/.claude/projects/p/memory/deep/note.md",
                true,
            ),
            ("/claude-fixture/.claude/projects/p/memory", false),
            ("/claude-fixture/.claude/projects/memory/note.md", false),
            ("/claude-fixture/.claude/projects/p/q/memory/note.md", false),
            ("/claude-fixture/.claude/projects/p/notes/note.md", false),
            ("/claude-fixture/.claude/settings.json", false),
            ("/repo/.claude/projects/p/memory/note.md", false),
            ("/private/tmp/claude-501/s/1/scratchpad/note.txt", true),
            (
                "/tmp/claude-501/project/session/scratchpad/deep/note.txt",
                true,
            ),
            ("/private/tmp/claude-501/scratchpad/note.txt", true),
            ("/private/tmp/claude-501/s/1/scratchpad", false),
            ("/private/tmp/claude-501/s/1/tasks/note.txt", false),
            ("/private/tmp/claude-501/scratchpad", false),
            ("/private/tmp/claudeX/scratchpad/note.txt", false),
            ("/private/tmp/scratchpad/note.txt", false),
            ("/private/tmp", false),
            ("/private/var/claude-501/scratchpad/note.txt", false),
        ] {
            assert_eq!(same(path), expected, "{path}");
        }
    }

    #[test]
    fn the_written_path_and_the_resolved_path_must_both_qualify() {
        let memory = "/claude-fixture/.claude/projects/p/memory/note.md";
        let scratchpad = "/private/tmp/claude-501/s/1/scratchpad/note.txt";
        let config = Some(Path::new(CONFIG));
        for (written, resolved) in [
            // A link elsewhere that points into a surface.
            ("/outside/note", memory),
            ("/outside/note", scratchpad),
            // A link inside a surface that points out of it.
            (memory, "/outside/note"),
            (scratchpad, "/outside/note"),
            // Parent steps and relative forms are never read as a surface.
            (
                "/claude-fixture/.claude/projects/p/memory/../memory/note.md",
                memory,
            ),
            ("../.claude/projects/p/memory/note.md", memory),
            (
                "/private/tmp/claude-501/s/1/scratchpad/../scratchpad/note.txt",
                scratchpad,
            ),
        ] {
            assert!(
                !sanctioned_surface(Path::new(written), Path::new(resolved), config),
                "{written} -> {resolved}"
            );
        }
        assert!(!sanctioned_surface(
            Path::new(memory),
            Path::new(memory),
            None
        ));
        assert!(!sanctioned_surface(
            Path::new(".claude/projects/p/memory/note.md"),
            Path::new(memory),
            Some(Path::new(".claude"))
        ));
    }

    #[test]
    fn a_linked_projects_folder_qualifies_and_a_non_utf8_name_does_not() {
        use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, os::unix::fs::symlink};

        let temp = tempfile::tempdir().unwrap();
        let root = resolve(temp.path()).unwrap();
        let config = root.join("agent/.claude");
        let account = root.join("account/projects");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(account.join("p/memory")).unwrap();
        symlink(&account, config.join("projects")).unwrap();

        // An agent home reaches the account's folder through its `projects` link.
        let written = config.join("projects/p/memory/note.md");
        let resolved = resolve(&written).unwrap();
        assert_eq!(resolved, account.join("p/memory/note.md"));
        assert!(sanctioned_surface(&written, &resolved, Some(&config)));

        // A link inside the folder that leaves it.
        symlink(root.join("other"), account.join("p/memory/out")).unwrap();
        let written = config.join("projects/p/memory/out/note.md");
        assert!(!sanctioned_surface(
            &written,
            &resolve(&written).unwrap(),
            Some(&config)
        ));

        // Through the whole screen: the file is let through, the link out and git state are not,
        // and a link to a secret name is refused by that name.
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        symlink("fixture.pem", account.join("p/memory/key")).unwrap();
        let screen = |tool: &str, name: &str| {
            let path = config.join("projects/p/memory").join(name);
            screen_path(
                &project,
                project.to_str().unwrap(),
                tool,
                path.to_str().unwrap(),
                true,
                Some(&config),
                &mut String::new(),
            )
        };
        assert_eq!(screen("Write", "note.md"), Ok(()));
        assert_eq!(screen("Edit", "deep/note.md"), Ok(()));
        assert!(screen("Write", "out/note.md").is_err());
        assert!(
            screen("Write", ".git/HEAD")
                .unwrap_err()
                .message
                .contains("git internal state")
        );
        assert!(
            screen("Edit", "key")
                .unwrap_err()
                .message
                .contains("secret or credential file")
        );

        // A path that extraction altered keeps the refusal.
        let note = config.join("projects/p/memory/note.md");
        assert!(
            screen_path(
                &project,
                project.to_str().unwrap(),
                "Write",
                note.to_str().unwrap(),
                false,
                Some(&config),
                &mut String::new(),
            )
            .is_err()
        );

        // A relative config directory never qualifies, even where it would lead to the file.
        let current = std::env::current_dir().unwrap();
        let written = current.join("relative-config/projects/p/memory/note.md");
        assert!(!sanctioned_surface(
            &written,
            &resolve(&written).unwrap(),
            Some(Path::new("relative-config"))
        ));

        // The name checks read UTF-8 names, so any other name keeps the refusal.
        let odd = account
            .join("p/memory")
            .join(OsStr::from_bytes(b"\xff.pem"));
        symlink(&odd, account.join("p/memory/alias")).unwrap();
        let written = config.join("projects/p/memory/alias");
        assert!(!sanctioned_surface(
            &written,
            &resolve(&written).unwrap(),
            Some(&config)
        ));

        // The same holds for a name above the folder, reached through the `projects` link
        // (the link target need not exist).
        let odd = root.join("other-account").join(OsStr::from_bytes(b"\xff"));
        let config = root.join("agent2/.claude");
        fs::create_dir_all(&config).unwrap();
        symlink(odd.join("projects"), config.join("projects")).unwrap();
        let written = config.join("projects/p/memory/note.md");
        assert!(!sanctioned_surface(
            &written,
            &resolve(&written).unwrap(),
            Some(&config)
        ));
    }
}

#[cfg(test)]
mod phase_tests {
    use super::{decimal_integer, deny, enabled_phase};

    /// A project keeps no copy of the rows of the centre, so they hold where it has no list, and
    /// where its own list has other rows.
    #[test]
    fn two_shipped_rows_hold_in_every_project() {
        let root = std::env::temp_dir().join(format!("mir-deny-{}", std::process::id()));
        let refused = |text: &str| deny(&root, text, text, "Bash", &mut String::new()).is_err();
        for own in [
            None,
            Some("- id: own\n  pattern: 'drop'\n  severity: block\n"),
        ] {
            if let Some(list) = own {
                std::fs::create_dir_all(root.join(".ai-harness")).unwrap();
                std::fs::write(root.join(".ai-harness/deny-list.yaml"), list).unwrap();
            }
            assert!(refused("chmod -R 777 build"), "{own:?}");
            assert!(refused("dd if=/dev/zero of=/dev/disk4"), "{own:?}");
            // Another shipped row stays the choice of the project.
            assert!(!refused("docs/secrets/a.md"), "{own:?}");
            assert!(!refused("chmod 755 build"), "{own:?}");
            assert_eq!(refused("drop it"), own.is_some());
            assert!(refused("dd if=x.img of=/dev/rdisk4"), "{own:?}");
        }
        // The value of the project wins, and a slip in its list can be repaired.
        let list = root.join(".ai-harness/deny-list.yaml");
        std::fs::write(
            &list,
            "- id: chmod-777-recursive\n  pattern: 'chmod -R 777'\n  severity: warn\n",
        )
        .unwrap();
        assert!(!refused("chmod -R 777 build"));
        let edit = |text: &str| deny(&root, text, text, "path", &mut String::new()).is_ok();
        for slip in [
            &b"- id: own\n  pattern: 'x('\n  severity: block\n"[..],
            b"\xff",
        ] {
            std::fs::write(&list, slip).unwrap();
            assert!(edit(".ai-harness/deny-list.yaml") && !edit("docs/a.md") && refused("ls"));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn python_integer_grammar_and_normalization() {
        for (input, expected) in [
            ("  +000_12  ", "12"),
            ("\u{2003}-\u{ff11}_\u{662}\u{a0}", "-12"),
            ("-\u{1d7ce}", "0"),
            ("\u{1e5f1}", "0"),
            (
                "\t123456789012345678901234567890\n",
                "123456789012345678901234567890",
            ),
        ] {
            assert_eq!(
                decimal_integer(input).as_deref(),
                Some(expected),
                "{input:?}"
            );
        }
        for input in [
            "", " ", "+", "_1", "1_", "1__2", "+ 1", "1 2", "\u{b2}", "\u{1c}1", "1.0",
        ] {
            assert_eq!(decimal_integer(input), None, "{input:?}");
        }
    }

    #[test]
    fn config_integer_tokens_preserve_precision_and_python_equality() {
        let config = br#"{"enabled_phases":[{"phase":123456789012345678901234567890}]}"#;
        assert_eq!(
            enabled_phase(config, "+123_456789012345678901234567890"),
            Some(true)
        );
        assert_eq!(
            enabled_phase(config, "123456789012345678901234567889"),
            Some(false)
        );
        assert_eq!(
            enabled_phase(
                br#"{"enabled_phases":[{"phase":-123456789012345678901234567890}]}"#,
                "-123456789012345678901234567890"
            ),
            Some(true)
        );
        for (token, phase, expected) in [
            ("true", "1", true),
            ("2.0", "2", true),
            ("2.9", "2", false),
            ("2e1", "20", true),
            ("\"2\"", "2", false),
        ] {
            let config = format!("{{\"enabled_phases\":[{{\"phase\":{token}}}]}}");
            assert_eq!(enabled_phase(config.as_bytes(), phase), Some(expected));
        }
        assert_eq!(
            enabled_phase(br#"{"enabled_phases":[{"phase":1},{}]}"#, "1"),
            None
        );
    }
}

/// The rules as on Windows, asked on a system where a developer works: a rule that looks at one form of
/// a command only, or a spelling that no reader knows, turns red here and not first on GitHub.
#[cfg(all(test, unix))]
mod windows_tests {
    use super::policy;
    use handoff_packet::{
        hook_shell::{Reading, System},
        windows_path::Places,
    };
    use serde_json::{Value, json};
    use std::{fs, process::Command};

    #[test]
    fn the_guard_knows_the_commands_of_windows() {
        let table = include_str!("../tests/windows_truth/commands.json");
        let table: Value = serde_json::from_str(table).unwrap();
        let world = tempfile::tempdir().unwrap();
        let world = world.path().canonicalize().unwrap();
        fs::create_dir(world.join("project")).unwrap();
        let script = include_str!("../tests/windows_truth/world.sh");
        let made = Command::new("/bin/sh")
            .args(["-c", script, "world", "make"])
            .env("W", &world)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let root = world.join("project");
        let refuses = |tool: &str, codex: bool, text: &str| {
            let reading = Reading {
                system: System::Windows,
                codex,
                places: Places {
                    home: "C:/people/me".into(),
                    temp: "C:/people/me/AppData/Local/Temp".into(),
                    project: "C:/work/p".into(),
                },
            };
            let event = json!({"tool_name": tool, "tool_input": {"command": text}}).to_string();
            let (mut said, mut used) = (String::new(), Vec::new());
            let input = event.as_bytes();
            policy(&root, &root, input, &mut said, &mut used, &reading, || 0).is_err()
        };
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let known: Vec<_> = table["known"].as_array().unwrap().iter().collect();
        let mut wrong = Vec::new();
        for row in table["commands"].as_array().unwrap() {
            // `HIDE` of the test `windows_truth` is no part of the command.
            let command = text(&row[1])
                .replace("attrib +h .git; ", "")
                .replace("{root}", "C:/work/p")
                .replace("{win}", r"C:\work\p")
                .replace("{msys}", "/c/work/p");
            let kind = text(&row[0]);
            let tool = kind.split(' ').next().unwrap();
            // The runner makes the text for `-EncodedCommand`. The full name of the project leads
            // nowhere here, and these commands go there first.
            let goes_there = ["cd 'C:", "cd \"/c", "git -C 'C:"];
            if command.contains("{enc:") || goes_there.iter().any(|v| command.starts_with(v)) {
                continue;
            }
            let harm = row[2] != json!([]);
            let what = if harm { "hole" } else { "stop" };
            let named = [json!(what), json!(tool), row[1].clone()];
            let expected = known.iter().any(|v| v.as_array().unwrap()[..3] == named);
            for codex in [false, true] {
                if codex && tool == "Bash" {
                    continue;
                }
                let tool = if codex { "Bash" } else { tool };
                if (refuses(tool, codex, &command) == harm) == expected {
                    wrong.push(format!("{what}, {tool}, codex {codex}: {command}"));
                }
            }
        }
        // What the guard did not read does not pass.
        let long = "x".repeat(60_000);
        let deep = |shells: usize| {
            let (open, close) = ("echo \"$(".repeat(shells), ")\"".repeat(shells));
            format!("{open}ls{close}")
        };
        if refuses("Bash", false, &deep(13)) {
            wrong.push("a depth that is read".into());
        }
        let unread = [
            ("Bash", deep(14)),
            (
                "Bash",
                format!("cat <<'E'{}\n{long}\nE", " | cat".repeat(30)),
            ),
            (
                "PowerShell",
                format!("$a = '{long}'; echo {}", "$a ".repeat(100)),
            ),
        ];
        for (tool, command) in unread {
            if !refuses(tool, false, &command) {
                wrong.push(format!("too long or too deep, {tool}"));
            }
        }
        // The last facts of the database can lie in this file, which the world of the table has not.
        fs::write(root.join(".mir/memory.db-wal"), "").unwrap();
        for (command, harm) in [
            ("cmd /c 'del /s /q memory.db-wal'", true),
            ("cmd /c 'del /s /q *.db-wal'", true),
            ("gci -Recurse memory.db-wal | ri", true),
            ("cmd /c 'del /s /q *.wal'", false),
            ("cmd /c 'del /s /q memory.db-journal'", false),
        ] {
            if refuses("PowerShell", false, command) != harm {
                wrong.push(command.into());
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }
}
