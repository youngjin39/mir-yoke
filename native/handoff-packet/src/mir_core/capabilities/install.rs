//! The packages of the account in the two runtimes, and the script that derives files of a project.
#![forbid(unsafe_code)]
use super::disk::Disk;
use super::enrollment::State;
use super::files::{folder, refused, rows};
use super::reader::Reader;
use super::runtime::{RUNTIMES, listed_rows, row_name, row_path};
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::{self, Value, python_strip};
use std::path::Path;

const MARKET: &str = "mir-yoke";
fn called(plugin: &str) -> String {
    format!("{plugin}@{MARKET}")
}

/// Names the provider to both runtimes, removes `remove`, installs `wanted` (each package with its
/// digest) and names the runtimes that do not have exactly those then. `records` has their native programs. A command that fails decides nothing by itself.
pub fn install(
    at: &Reader,
    records: &Value,
    remove: &[String],
    wanted: &Value,
    disk: &mut Disk<impl Host>,
) -> Result<Vec<&'static str>, Error> {
    if at.safe().is_err() {
        return Ok(RUNTIMES.to_vec());
    }
    let root = at.active.to_str();
    let root = root.ok_or_else(|| refused("the capability home has a name that is no text"))?;
    let cache = at.codex.join("plugins/cache");
    let codex_safe = || folder(&at.codex).is_some() && folder(&cache).is_some();
    for codex in [false, true] {
        let Some(program) = disk.host.which(if codex { "codex" } else { "claude" }) else {
            continue;
        };
        let last = if codex {
            if !codex_safe() {
                continue;
            }
            disk.folder(&at.codex)?;
            &["--json"][..]
        } else {
            &["--scope", "user"]
        };
        let (gone, new) = if codex {
            ("remove", "add")
        } else {
            ("uninstall", "install")
        };
        let gone = remove.iter().map(|name| (gone, called(name)));
        let new = rows(Some(wanted)).map(|row| (new, called(row.0)));
        let mut commands = vec![vec!["plugin", "marketplace", "add", root]];
        let packages: Vec<_> = gone.chain(new).collect();
        commands.extend(
            packages
                .iter()
                .map(|(what, name)| vec!["plugin", what, name]),
        );
        let mut whole = true;
        for mut words in commands {
            if (codex && !codex_safe()) || at.safe().is_err() {
                whole = false;
                continue;
            }
            words.extend(last);
            whole &= disk.run(&program, &words, at.beside(codex))?.0 == 0;
        }
        if whole && !codex {
            follow(at, wanted, &program, disk)?;
        }
    }
    let mut at = at.clone();
    at.refresh(disk.host)?;
    let state = State::candidate(&at, records);
    let wanted: Vec<_> = rows(Some(wanted))
        .map(|(name, digest)| (name, digest.as_str()))
        .collect();
    let mut lacking = Vec::new();
    for runtime in RUNTIMES {
        let seen = state.runtime(runtime, &wanted, disk.host);
        disk.go_on()?;
        let mut needed = at.config.required_runtimes.iter();
        if seen?["verified"] != Value::Bool(true) && needed.any(|name| name == runtime) {
            lacking.push(runtime);
        }
    }
    Ok(lacking)
}
/// A project that switches a package on has a row of its own in Claude. It follows the account.
fn follow(
    at: &Reader,
    wanted: &Value,
    program: &Path,
    disk: &mut Disk<impl Host>,
) -> Result<(), Error> {
    let words = ["plugin", "list", "--json"];
    let (code, printed, _) = disk.run(program, &words, at.beside(false))?;
    let Some(listed) = python_json::parse(&printed).ok().filter(|_| code == 0) else {
        return Ok(());
    };
    for (name, _) in rows(Some(wanted)) {
        let listed = listed_rows(&listed).into_iter();
        let listed: Vec<_> = listed.filter(|row| row_name(row) == Some(name)).collect();
        let account = listed
            .iter()
            .filter(|row| row["scope"].as_str() == Some("user"));
        let [account] = account.collect::<Vec<_>>()[..] else {
            continue;
        };
        for row in &listed {
            let project = row["projectPath"].as_str().map(Path::new);
            let project = project.filter(|project| project.is_dir());
            if let Some(project) = project.filter(|_| row_path(row) != row_path(account)) {
                let name = called(name);
                let words = ["plugin", "update", &name, "--scope", "project", "--json"];
                disk.run(program, &words, project)?;
            }
        }
    }
    Ok(())
}
/// Takes the packages and the marketplace away again, when no provider was there before.
pub fn uninstall(at: &Reader, plugins: &[String], disk: &mut Disk<impl Host>) -> Result<(), Error> {
    let mut fault = None;
    for codex in [false, true] {
        let Some(program) = disk.host.which(if codex { "codex" } else { "claude" }) else {
            continue;
        };
        let (gone, last) = if codex {
            ("remove", &["--json"][..])
        } else {
            ("uninstall", &["--scope", "user"][..])
        };
        let names: Vec<_> = plugins.iter().map(|name| called(name)).collect();
        let mut commands: Vec<_> = names
            .iter()
            .map(|name| vec!["plugin", gone, name])
            .collect();
        commands.push(vec!["plugin", "marketplace", "remove", MARKET]);
        for mut words in commands {
            words.extend(last);
            let run = at
                .safe()
                .and_then(|()| disk.run(&program, &words, at.beside(codex)));
            let name = program.file_name().unwrap_or_default().to_string_lossy();
            let words = words.join(" ");
            match run {
                Ok((0, ..)) => (),
                Ok((_, printed, told)) => {
                    let told = [python_strip(&told), python_strip(&printed), "it failed"];
                    let told = told.into_iter().find(|told| !told.is_empty());
                    fault = Some(format!("{name} {words}: {}", told.unwrap_or_default()));
                }
                Err(error) => fault = Some(format!("{name} {words}: {error}")),
            }
        }
    }
    fault.map_or(Ok(()), |fault| Err(refused(fault)))
}

const DERIVED: [&str; 11] = [
    "AGENTS.md",
    ".agents/skills",
    ".claude/hooks/lib",
    ".claude/settings.json",
    ".codex/agents",
    ".codex/config.toml",
    ".codex/hooks.json",
    ".codex/hooks/lib",
    ".codex/README.md",
    ".codex-sync/manifest.json",
    ".codex-sync/staging/.agents/skills",
];
/// Runs the script of the project that derives its files from the agents and the instructions. It
/// must not write through a link.
pub fn derive(at: &Reader, disk: &mut Disk<impl Host>) -> Result<(), Error> {
    let linked = |path: &str| refused(format!("project derivative path is a symlink: {path}"));
    let mut paths: Vec<_> = DERIVED.map(str::to_owned).into();
    paths.extend(at.config.required_project_paths.iter().cloned());
    for source in ["scripts", "src", "starter", "tests", "tools"] {
        if at.target(source)?.is_symlink() {
            return Err(linked(source));
        }
        instructions(&at.project, Path::new(source), &mut paths);
    }
    paths.sort();
    for path in &paths {
        if at.target(path)?.is_symlink() {
            return Err(linked(path));
        }
    }
    let python = at.project.join("scripts/generate_codex_derivatives.py");
    let shell = python.with_extension("sh");
    let real = |path: &Path| path.is_file() && !path.is_symlink();
    let text = |path: &Path| {
        let text = path.to_str().map(str::to_owned);
        text.ok_or_else(|| refused("the project has a name that is no text"))
    };
    let (program, words, script) = if real(&python) {
        let console = std::env::current_exe().map_err(|error| refused(error.to_string()))?;
        let script = text(&python)?;
        let words = [
            "run-python",
            "--project-root",
            &text(&at.project)?,
            "--",
            &script,
        ];
        (console, words.map(str::to_owned).to_vec(), python)
    } else {
        let bash = disk.host.which("bash").filter(|_| real(&shell));
        let bash = bash.ok_or_else(|| {
            refused("agent pack activation requires Bash and scripts/generate_codex_derivatives.sh")
        })?;
        (bash, vec![text(&shell)?], shell)
    };
    disk.script(&script)?;
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let (code, printed, told) = disk.run(&program, &words, &at.project)?;
    if code == 0 {
        return Ok(());
    }
    let details = [python_strip(&told), python_strip(&printed), "unknown error"];
    let detail = details.into_iter().find(|detail| !detail.is_empty());
    let detail = detail.unwrap_or_default();
    Err(refused(format!(
        "agent derivative regeneration failed: {detail}"
    )))
}
/// Beside each `CLAUDE.md` of these folders the script writes an `AGENTS.md`.
fn instructions(project: &Path, folder: &Path, paths: &mut Vec<String>) {
    for entry in std::fs::read_dir(project.join(folder))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = folder.join(entry.file_name());
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => instructions(project, &path, paths),
            Ok(kind) if kind.is_file() && entry.file_name() == "CLAUDE.md" => {
                paths.push(
                    path.with_file_name("AGENTS.md")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            _ => (),
        }
    }
}
