//! `mir ontology`: the check of a project's map of terms, and the pins of a handoff packet.
mod memory_keeper;

use crate::{
    plugin_scripts::{
        mk_query,
        ontology_check::{self, Context, GitOutput, GitRunner, Output},
        ontology_runner::take_soft,
    },
    readonly_index, supply,
};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const MAP: &str = ".mir/ontology-map.json";
/// The common contract of this release.
const CONTRACT: &[u8] =
    include_bytes!("../../../plugins/mir-core/skills/ontology/references/common-contract.json");
/// Where the repository that supplies the contract keeps it. Its own file counts there.
const SUPPLIED: &str = "plugins/mir-core/skills/ontology/references/common-contract.json";
/// How long a check that is over its time may take to end its Git process.
const GRACE: Duration = Duration::from_millis(250);

/// Every command with its arguments and its line in the help.
const COMMANDS: [(&str, &str, &str); 5] = [
    (
        "mapping",
        "[--handoff [PATH ...]] [--json]",
        "check the map; --handoff adds the pins of the named files",
    ),
    (
        "impact",
        "(--git-diff [BASE] | --paths PATH ...) [--strict] [--json]",
        "name the entries and checks that a change touches; runs none of them",
    ),
    (
        "lookup",
        "QUESTION [--limit N] [--json]",
        "show the entries of the map that fit a question",
    ),
    (
        "mk",
        "query QUESTION [--namespaces NAMESPACE ...] [--k N] [--soft]",
        "ask the Memory Keeper of this account; --soft goes on without it",
    ),
    (
        "mk",
        "feedback NODE {used,confirmed,contradicted,acted_on} [--soft]",
        "tell the Memory Keeper what an answer was worth",
    ),
];

fn help() -> String {
    let mut text = String::from(
        "usage: mir ontology <command> [options]\n\
         Checks and reads the project's map of terms (.mir/ontology-map.json). Nothing is written.\n\n",
    );
    for (name, arguments, about) in COMMANDS {
        text += &format!("  {name} {arguments}\n        {about}\n");
    }
    text + "\nmapping, impact and lookup also take:\n\
            \x20 --contract FILE   the common contract; without it the one of this release\n\
            \x20 --repo DIR        the project; without it the one around the current folder\n\n\
            exit codes: 0 in order, 1 findings (impact: only with --strict), \
            2 wrong arguments or a file that cannot be read\n"
}

/// Names the console where the checker and the client name their Python programs.
fn refused(command: &str, stderr: &str) -> String {
    let (_, message) = stderr.split_once(" error: ").unwrap_or(("", stderr));
    let mut usage = String::new();
    for (name, arguments, _) in COMMANDS {
        if name == command {
            usage += &format!("usage: mir ontology {name} {arguments}\n");
        }
    }
    if usage.is_empty() {
        return format!(
            "usage: mir ontology {{mapping,impact,lookup,mk}} ...\nmir ontology: error: {message}"
        );
    }
    format!("{usage}mir ontology {command}: error: {message}")
}

/// Git of this host. No call outlives its own time or the time of the whole check.
struct HostGit(Option<Instant>);

impl HostGit {
    fn answer(
        &self,
        timeout: u64,
        run: impl FnOnce(Instant) -> io::Result<Option<std::process::Output>>,
    ) -> ontology_check::Result<GitOutput> {
        let own = Instant::now() + Duration::from_secs(timeout);
        let output = run(self.0.map_or(own, |end| own.min(end)))
            .map_err(|e| ontology_check::error("OSError", e.to_string()))?
            .ok_or_else(|| {
                let message = format!("Command 'git' timed out after {timeout} seconds");
                ontology_check::error("TimeoutExpired", message)
            })?;
        Ok(GitOutput {
            returncode: output.status.code().unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

impl GitRunner for HostGit {
    fn run(&self, argv: &[String], timeout: u64) -> ontology_check::Result<GitOutput> {
        self.answer(timeout, |end| {
            let mut git = Command::new("git");
            git.args(&argv[1..])
                .env("GIT_OPTIONAL_LOCKS", "0")
                .stdin(Stdio::null());
            readonly_index::capture(git, end)
        })
    }
    fn run_worktree(&self, argv: &[String], timeout: u64) -> ontology_check::Result<GitOutput> {
        self.answer(timeout, |end| {
            readonly_index::run(Path::new(&argv[2]), &argv[3..], end)
        })
    }
}

/// `mapping`, `impact` or `lookup` on the project at `root`; Git ends at `end`.
fn check(root: &Path, argv: &[String], end: Option<Instant>) -> Output {
    let mut args = vec![argv[0].clone(), "--repo".into(), root.display().to_string()];
    let own = root.join(SUPPLIED);
    if own.is_file() {
        args.extend(["--contract".into(), own.display().to_string()]);
    }
    args.extend_from_slice(&argv[1..]);
    let now = crate::executor_execute::utc_now().replace("+00:00", "Z");
    let context = Context {
        git: &HostGit(end),
        observed_at: &now,
    };
    ontology_check::main_with(&args, &context, Some(CONTRACT))
}

/// What `mapping --handoff` prints for `root`; nothing when it fails or is over its time.
/// The caller goes on at that time even when a file of the project cannot be read to its end.
pub fn pins(root: &Path, paths: &[String], limit: Duration) -> Option<String> {
    let end = Instant::now() + limit;
    let mut argv = vec!["mapping".into(), "--handoff".into()];
    argv.extend_from_slice(paths);
    let root = root.to_owned();
    let (sender, checked) = mpsc::channel();
    thread::spawn(move || sender.send(check(&root, &argv, Some(end))));
    let output = checked.recv_timeout(limit + GRACE).ok()?;
    (output.exit == 0 && Instant::now() < end).then_some(output.stdout)
}

/// The nearest folder that has a map or is a repository; the current one when there is none.
fn project(cwd: &Path) -> &Path {
    cwd.ancestors()
        .find(|folder| folder.join(MAP).is_file() || folder.join(".git").exists())
        .unwrap_or(cwd)
}

fn answer(args: &[OsString]) -> io::Result<Output> {
    let refuse = |message: String| Output {
        exit: 2,
        stdout: String::new(),
        stderr: refused("", &format!(" error: {message}\n")),
    };
    let words = args.iter().map(|word| word.to_str().map(str::to_owned));
    let Some(argv) = words.collect::<Option<Vec<_>>>() else {
        return Ok(refuse("an argument is not UTF-8".into()));
    };
    if argv.iter().any(|word| word == "--help" || word == "-h") {
        return Ok(Output {
            exit: 0,
            stdout: help(),
            stderr: String::new(),
        });
    }
    let Some(command) = argv.first() else {
        return Ok(refuse("a command is required".into()));
    };
    if !COMMANDS.iter().any(|(name, ..)| name == command) {
        return Ok(refuse(format!(
            "argument command: invalid choice: {} (choose from mapping, impact, lookup, mk)",
            crate::executor_development_packet::py_repr(command)
        )));
    }
    let cwd = supply::plain(std::env::current_dir()?);
    let root = project(&cwd);
    let mut output = if command == "mk" {
        ask(root, &cwd, argv[1..].to_vec())
    } else {
        check(root, &argv, None)
    };
    if !output.stderr.is_empty() {
        output.stderr = refused(command, &output.stderr);
    }
    Ok(output)
}

fn ask(root: &Path, cwd: &Path, mut argv: Vec<String>) -> Output {
    let soft = take_soft(&mut argv);
    let mut args = vec!["--repo".into(), root.display().to_string()];
    if soft {
        args.push("--soft".into());
    }
    args.extend(argv);
    let named = std::env::var("MIR_KNOWLEDGE_SUPPLY_CONFIG").ok();
    // Launchers may give each agent its own home; the one of the account comes second.
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    #[allow(unused_mut)]
    let mut homes: Vec<_> = home.map(PathBuf::from).into_iter().collect();
    #[cfg(unix)]
    homes.extend(crate::runtime_account_home(None));
    let set = |name: &&str| Some(((*name).to_owned(), std::env::var(name).ok()?));
    let mut client = mk_query::Client {
        // A path that cannot be resolved is answered like one without a file.
        config: mk_query::config_path(named.as_deref(), &homes, cwd).unwrap_or_default(),
        env: mk_query::CHILD_ENV.iter().filter_map(set).collect(),
        child: &mut memory_keeper::Server::default(),
    };
    mk_query::main(&args, cwd, &mut client)
}

pub fn console(args: &[OsString]) -> i32 {
    let output = answer(args).unwrap_or_else(|error| Output {
        exit: 2,
        stdout: String::new(),
        stderr: format!("mir ontology: {error}\n"),
    });
    #[cfg(unix)]
    match crate::executor_process_unix::interruption() {
        0 => {}
        // The caller has given up; the server of its question is gone.
        signal => return 128 + signal,
    }
    let _ = io::stderr().write_all(output.stderr.as_bytes());
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(output.stdout.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => output.exit,
        Err(_) => 2,
    }
}
