//! Native port of the portable Codex derivative generator.
mod composition;
mod documents;
mod hooks;
#[cfg(unix)]
mod in_place;
mod paths;
#[cfg(unix)]
mod publish;
mod reviewer;
#[cfg(unix)]
mod role_ownership;
mod routing;
mod settings_hooks;
mod skills;
mod staging;

use crate::python_json::{self, Value};
use paths::{Failure, Inputs, Tree, failure};
use std::ffi::OsString;
use std::fmt::Write as _;
#[cfg(unix)]
use std::io::Read as _;
use std::path::{Path, PathBuf};

const GENERATOR: &str = "scripts/generate_codex_derivatives.sh";
const PROFILE: &str = ".mir/repo-profile.toml";
const CATALOG: &str = "config/repo-agent-management.json";
const MCP: &str = ".mcp.json";
const LIBRARY: &str = ".claude/hooks/lib";
const USAGE: &str = "usage: mir generate-derivatives --project-root <dir> [--check | --output-root <dir>] [--composition] [--platform posix|windows] [--shell git-bash|powershell|pwsh|cmd] (--check preserves content, modes, modification times and names; access times may advance)\n";

enum Mode<'a> {
    Output(&'a Path),
    InPlace,
    Check,
    #[cfg_attr(windows, allow(dead_code))]
    CheckOutput(&'a Path),
}

#[derive(Clone, Copy)]
enum Profile {
    Posix,
    WindowsGitBash,
    WindowsPowerShell,
    WindowsCmd,
}

fn argument_path(value: &OsString) -> Option<&Path> {
    (!value.is_empty() && !value.as_encoded_bytes().starts_with(b"--")).then(|| Path::new(value))
}

fn arguments(args: &[OsString]) -> Option<(&Path, Mode<'_>, Profile, bool, Option<bool>)> {
    let mut project = None;
    let mut output = None;
    let mut check = false;
    let mut composition = false;
    let mut platform = None;
    let mut shell = None;
    let mut skill_profile = None;

    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.to_str()? {
            "--project-root" if project.is_none() => project = Some(argument_path(args.next()?)?),
            "--output-root" if output.is_none() => output = Some(argument_path(args.next()?)?),
            "--check" if !check => check = true,
            "--composition" if !composition => composition = true,
            "--skill-profile" if skill_profile.is_none() => {
                skill_profile = Some(match args.next()?.to_str()? {
                    "core" => false,
                    "full" => true,
                    _ => return None,
                });
            }
            "--platform" if platform.is_none() => platform = Some(args.next()?.to_str()?),
            "--shell" if shell.is_none() => shell = Some(args.next()?.to_str()?),
            _ => return None,
        }
    }

    let mode = match (output, check) {
        (None, false) => Mode::InPlace,
        (None, true) => Mode::Check,
        (Some(path), false) => Mode::Output(path),
        (Some(path), true) => Mode::CheckOutput(path),
    };
    let profile = match (platform.unwrap_or("posix"), shell) {
        ("posix", None) => Profile::Posix,
        ("windows", Some("git-bash")) => Profile::WindowsGitBash,
        ("windows", Some("powershell" | "pwsh")) => Profile::WindowsPowerShell,
        ("windows", Some("cmd")) => Profile::WindowsCmd,
        _ => return None,
    };
    if skill_profile.is_some() && !composition {
        return None;
    }
    Some((project?, mode, profile, composition, skill_profile))
}

/// Run the native family without compatibility console or project code.
pub fn console(args: &[OsString]) -> (i32, String) {
    let Some((project, mode, profile, composition, skill_profile)) = arguments(args) else {
        return (2, USAGE.into());
    };
    let result = match mode {
        #[cfg(unix)]
        Mode::CheckOutput(output) => {
            in_place::check_output(project, output, profile, composition, skill_profile)
        }
        #[cfg(windows)]
        Mode::CheckOutput(_) => Err(Failure {
            code: 2,
            message: USAGE.into(),
        }),
        Mode::Output(output) => {
            generate(project, output, profile, composition, skill_profile).map(|()| 0)
        }
        #[cfg(unix)]
        Mode::InPlace | Mode::Check => in_place::run(
            project,
            matches!(mode, Mode::Check),
            profile,
            composition,
            skill_profile,
        ),
        #[cfg(windows)]
        Mode::InPlace | Mode::Check => Err(Failure {
            code: 3,
            message: "generate-derivatives: in-place mode is not available on Windows yet\n".into(),
        }),
    };
    match result {
        Ok(code) => (code, String::new()),
        Err(Failure { code, message }) => (code, message),
    }
}

fn generate(
    project: &Path,
    output: &Path,
    profile: Profile,
    composition: bool,
    skill_profile: Option<bool>,
) -> Result<(), Failure> {
    let usage = || Failure {
        code: 2,
        message: USAGE.into(),
    };
    if paths::lexical_absolute(output)?.starts_with(paths::lexical_absolute(project)?) {
        return Err(usage());
    }
    let project = paths::absolute(project)?;
    if paths::inside(output, &project)? {
        return Err(usage());
    }
    let output = paths::absolute(output)?;
    let existing = paths::empty_output(&output)?;
    let inputs = Inputs::new(&project);
    let composition = composition
        .then(|| composition::Composition::read(&inputs))
        .transpose()?;
    let tree = render(&inputs, profile, composition.as_ref(), skill_profile)?;
    #[cfg(unix)]
    let tree = {
        let mut tree = tree;
        role_ownership::plan(
            &output,
            &mut tree.0,
            &[],
            composition.as_ref().is_some_and(|c| c.reviewer.is_some()),
        )?;
        tree
    };
    tree.publish(&output, existing)
}

fn render(
    inputs: &Inputs<'_>,
    profile: Profile,
    composition: Option<&composition::Composition>,
    skill_profile: Option<bool>,
) -> Result<Tree, Failure> {
    if let Some(reviewer) = composition.and_then(|c| c.reviewer.as_ref()) {
        if skill_profile.is_some() {
            return Err(Failure {
                code: 2,
                message: USAGE.into(),
            });
        }
        return reviewer.render(inputs);
    }
    let mut tree = Tree::default();
    let keeps = |path: &Path| composition.is_some_and(|c| c.keeps(path));
    let preserve = composition.map_or(&[][..], |c| c.preserve.as_slice());

    let root = Path::new("CLAUDE.md");
    if !inputs.is_file(root)? {
        return Err(missing_contract());
    }
    let agents = agent_sources(inputs)?;
    let nested_mode = composition.and_then(|c| c.nested);
    let nested = nested_files(inputs, nested_mode, "CLAUDE.md")?;
    if let Some(c) = composition {
        c.validate_paths(&nested)?;
    }
    for path in [".codex/agents", ".codex/hooks", ".codex-sync"] {
        if composition.is_some() && matches!(path, ".codex/hooks" | ".codex/agents") {
            continue;
        }
        if !keeps(Path::new(path)) {
            tree.directory(path)?;
        }
    }
    let library = Path::new(LIBRARY);
    let has_library = if keeps(Path::new(".codex/hooks/lib")) {
        false
    } else {
        inputs.is_dir(library)?
    };
    if has_library {
        if composition.is_some() {
            tree.directory(".codex/hooks")?;
        }
        inputs.copy_library(library, Path::new(".codex/hooks/lib"), &mut tree, preserve)?;
    }

    let mut manifest = Manifest {
        mappings: Vec::new(),
        preserve,
        selected_skills: false,
    };
    manifest.add(
        "CLAUDE.md",
        &["AGENTS.md"],
        "content",
        "Main Codex instructions",
    );
    let hooks_mode = composition.and_then(|c| c.settings_hooks);
    let settings_hooks = hooks_mode.is_some();
    if let Some(mode) = hooks_mode {
        tree.text(".codex/hooks.json", settings_hooks::render(inputs, mode)?)?;
        manifest.add(
            ".claude/settings.json",
            &[".codex/hooks.json"],
            "content",
            mode.notes(),
        );
    }
    if !keeps(Path::new("AGENTS.md")) {
        tree.text(
            "AGENTS.md",
            documents::contract("CLAUDE.md", &inputs.text(root)?, false),
        )?;
    }
    for path in nested {
        let source = paths::posix(&path)?;
        let target_path = path.with_file_name("AGENTS.md");
        let target = paths::posix(&target_path)?;
        if !keeps(&target_path) {
            tree.text(
                target_path,
                if nested_mode == Some(composition::Nested::ImmediateModules) {
                    documents::module_contract(&source, &inputs.text(&path)?)
                } else {
                    documents::contract(&source, &inputs.text(&path)?, true)
                },
            )?;
        }
        manifest.add(
            &source,
            &[&target],
            "content",
            "Path-scoped Codex instructions",
        );
    }
    let mut rendered_roles = std::collections::BTreeSet::new();
    for path in agents {
        if keeps(Path::new(".codex/agents")) {
            continue;
        }
        let source = paths::posix(&path)?;
        let raw = inputs.text(&path)?;
        if let Some((name, text)) = documents::agent(&source, &raw, composition)? {
            if composition.is_some() && !tree.0.contains_key(Path::new(".codex/agents")) {
                tree.directory(".codex/agents")?;
            }
            let target = format!(".codex/agents/{name}.toml");
            rendered_roles.insert(name);
            manifest.add(&source, &[&target], "content", "Generated custom agent");
            tree.text(target, text)?;
        }
    }
    if let Some(routing) = composition.and_then(|c| c.routing.as_ref()) {
        if rendered_roles != routing.roles {
            return Err(failure(
                1,
                Path::new("config/mir-derivatives.json"),
                "rendered roles do not cover routing policy",
            ));
        }
        if let Some(path) = &routing.compatibility {
            tree.text(path, routing.compatibility_text()?)?;
            manifest.add(
                &routing.source,
                &[path],
                "config",
                "Generated routing compatibility view",
            );
        }
    }
    if let Some(c) = composition {
        skills::render(inputs, c, skill_profile, &mut tree, &mut manifest)?;
    }
    let project_hooks = if hooks_mode == Some(composition::Hooks::SharedEventsRootApproval) {
        false
    } else {
        hooks::registrations(inputs, &mut tree, profile, composition)?
    };
    if !keeps(Path::new(".codex/config.toml")) {
        let (has_mcp, config) = mcp_config(inputs, composition.is_some())?;
        let config = match composition {
            Some(c) => c.config(inputs, config, project_hooks && !settings_hooks)?,
            None => config,
        };
        tree.text(
            ".codex/config.toml",
            format!("{}\n", config.trim_end_matches('\n')),
        )?;
        manifest.add(
            &format!("{GENERATOR}{}", if has_mcp { " + .mcp.json" } else { "" }),
            &[".codex/config.toml"],
            "config",
            "Generated project-owned Codex options and optional MCP settings",
        );
    }
    if project_hooks {
        manifest.add(
            "config/project-hooks.json",
            if settings_hooks {
                &[".claude/settings.json"]
            } else {
                &[".claude/settings.json", ".codex/hooks.json"]
            },
            "config",
            "Generated dual-runtime hook registrations",
        );
    }
    if !keeps(Path::new(".codex/README.md")) {
        tree.text(
            ".codex/README.md",
            documents::codex_readme(composition, project_hooks),
        )?;
    }
    manifest.add(
        GENERATOR,
        &[".codex/README.md"],
        "content",
        "Generated Codex runtime and hook-trust guide",
    );
    if has_library {
        manifest.add(
            LIBRARY,
            &[".codex/hooks/lib"],
            "directory",
            "Portable Codex hook library copy",
        );
    }
    if !composition.is_some_and(|c| c.keeps(".codex-sync/manifest.json")) {
        tree.text(".codex-sync/manifest.json", manifest.render())?;
    }
    Ok(tree)
}

fn missing_contract() -> Failure {
    Failure {
        code: 1,
        message: "ERROR: CLAUDE.md not found in repository root.\n".into(),
    }
}

fn catalog_sources(text: &str) -> Result<Option<Vec<PathBuf>>, Failure> {
    let Some(json) = python_json::parse(text).ok() else {
        return Ok(None);
    };
    let Some(agents) = json
        .get("catalog")
        .and_then(|catalog| catalog.get("agents"))
        .and_then(Value::as_object)
    else {
        return Ok(None);
    };
    let mut sources = Vec::new();
    for (_, item) in agents.iter() {
        let item = item
            .as_object()
            .ok_or_else(|| failure(1, Path::new(CATALOG), "agent catalog item is not an object"))?;
        if let Some(path) = item.get("source_path").filter(|p| p.truthy()) {
            if path.as_text().is_some_and(|text| text.has_surrogates()) {
                return Err(failure(
                    1,
                    Path::new(CATALOG),
                    "agent catalog source path is not UTF-8",
                ));
            }
            let Some(path) = path.as_str().and_then(paths::catalog_path) else {
                return Ok(None);
            };
            sources.push(path);
        }
    }
    Ok(Some(sources))
}

fn agent_sources(inputs: &Inputs<'_>) -> Result<Vec<PathBuf>, Failure> {
    let profile = Path::new(PROFILE);
    let catalog = Path::new(CATALOG);
    if inputs.is_file(profile)?
        && python_json::python_splitlines(&inputs.text(profile)?)
            .contains(&"overlay_archetype = \"product_adopter\"")
        && inputs.is_file(catalog)?
    {
        match inputs.text(catalog) {
            Ok(text) => {
                if let Some(paths) = catalog_sources(&text)? {
                    return paths::sort_sources(paths);
                }
            }
            Err(error) if error.code == 1 => {} // Python treats catalog read/decode errors as fallback.
            Err(error) => return Err(error),
        }
    }
    let directory = Path::new(".claude/agents");
    let mut sources = Vec::new();
    if inputs.is_dir(directory)? {
        for child in inputs.children(directory)? {
            // pathlib's *.md also matches dotfiles and the basename ".md".
            // Windows pathlib folds case; this filter keeps the literal .md suffix.
            if child
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().ends_with(b".md"))
            {
                sources.push(child);
            }
        }
    }
    paths::sort_sources(sources)
}

/// The generated instructions of a folder whose own source is gone. Codex still reads them.
/// They lie where the sources are looked for; a file without the marker of its own source was
/// written by somebody else.
#[cfg(unix)]
fn orphaned_contracts(
    inputs: &Inputs<'_>,
    composition: Option<&composition::Composition>,
) -> Result<Vec<PathBuf>, Failure> {
    if composition.is_some_and(|c| c.reviewer.is_some()) {
        return Ok(Vec::new());
    }
    let mut orphans = Vec::new();
    for path in nested_files(inputs, composition.and_then(|c| c.nested), "AGENTS.md")? {
        let source = path.with_file_name("CLAUDE.md");
        if paths::metadata(&inputs.root.join(&source), 1)?.is_some() {
            continue;
        }
        let marker = documents::contract_marker(&paths::posix(&source)?) + "\n";
        let mut start = Vec::new();
        std::fs::File::open(inputs.root.join(&path))
            .and_then(|file| file.take(marker.len() as u64).read_to_end(&mut start))
            .map_err(|e| failure(1, &path, e))?;
        if start == marker.as_bytes() {
            orphans.push(path);
        }
    }
    Ok(orphans)
}

/// The files of this name in the folders whose instructions Codex gets, without the root's.
fn nested_files(
    inputs: &Inputs<'_>,
    mode: Option<composition::Nested>,
    name: &str,
) -> Result<Vec<PathBuf>, Failure> {
    use composition::Nested;
    let mut sources = Vec::new();
    if mode == Some(Nested::None) {
        return Ok(sources);
    }
    if mode == Some(Nested::TrackedRecursive) {
        return tracked_nested_files(inputs, name);
    }
    if mode == Some(Nested::ImmediateModules) {
        for child in inputs.children(Path::new(""))? {
            if child
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
                || !inputs.child_is_dir(&child)?
            {
                continue;
            }
            let source = child.join(name);
            // Links are excluded rather than passed to the strict input reader.
            if paths::metadata(&inputs.root.join(&source), 1)?
                .is_some_and(|info| info.is_file() && !crate::adoption_fs::reparse(&info))
            {
                sources.push(source);
            }
        }
        return paths::sort_sources(sources);
    }
    let mut pending: Vec<_> = ["scripts", "src", "starter", "tests", "tools"]
        .into_iter()
        .filter(|root| mode != Some(Nested::ProjectRecursive) || *root != "starter")
        .map(PathBuf::from)
        .collect();
    while let Some(directory) = pending.pop() {
        if !inputs.is_dir(&directory)? {
            continue;
        }
        for child in inputs.children(&directory)? {
            if inputs.child_is_dir(&child)? {
                // os.walk does not descend into directory links.
                pending.push(child);
            } else if child.file_name().is_some_and(|found| found == name)
                && wanted(inputs, &child, name)?
            {
                sources.push(child);
            }
        }
    }
    paths::sort_sources(sources)
}

// Disable fsmonitor so Git configuration cannot execute a monitor program.
fn tracked_git(inputs: &Inputs<'_>, args: &[&str]) -> Result<std::process::Output, Failure> {
    let mut command = std::process::Command::new("git");
    command.arg("-C").arg(inputs.root).args([
        "-c",
        "core.quotepath=false",
        "-c",
        "core.fsmonitor=false",
    ]);
    command.args(args);
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
    ] {
        command.env_remove(key);
    }
    let output = command
        .output()
        .map_err(|e| failure(1, inputs.root, format!("git source lookup failed: {e}")))?;
    if !output.status.success() {
        return Err(failure(
            1,
            inputs.root,
            format!(
                "git source lookup failed (project must be a git work tree): {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    Ok(output)
}

/// A source has to be a regular file: a link in its place is refused. A target that is a link
/// was not generated.
fn wanted(inputs: &Inputs<'_>, path: &Path, name: &str) -> Result<bool, Failure> {
    if name == "CLAUDE.md" {
        return inputs.is_file(path);
    }
    Ok(paths::metadata(&inputs.root.join(path), 1)?
        .is_some_and(|info| info.is_file() && !crate::adoption_fs::reparse(&info)))
}

fn tracked_nested_files(inputs: &Inputs<'_>, name: &str) -> Result<Vec<PathBuf>, Failure> {
    if tracked_git(inputs, &["rev-parse", "--is-inside-work-tree"])?.stdout != b"true\n" {
        return Err(failure(1, inputs.root, "project must be a git work tree"));
    }
    let pattern = format!("*/{name}");
    let output = tracked_git(inputs, &["ls-files", "-z", "--cached", "--", &pattern])?;
    let mut sources = Vec::new();
    for entry in output.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let text = std::str::from_utf8(entry)
            .map_err(|e| failure(1, inputs.root, format!("git path is not UTF-8: {e}")))?;
        let path = PathBuf::from(text);
        if path
            .components()
            .any(|c| c.as_os_str().as_encoded_bytes().starts_with(b"."))
        {
            continue;
        }
        // Strict input lookup refuses linked parents and linked leaf files.
        if wanted(inputs, &path, name)? {
            sources.push(path);
        } else if name == "CLAUDE.md" && paths::metadata(&inputs.root.join(&path), 1)?.is_some() {
            return Err(failure(1, &path, "expected a regular tracked input file"));
        }
    }
    paths::sort_sources(sources)
}

fn quoted_args(args: Option<&Value>) -> Option<Vec<String>> {
    match args.filter(|args| args.truthy()) {
        None => Some(vec![]),
        Some(Value::Array(args)) => args
            .iter()
            .map(|arg| documents::basic_string(arg.as_str()?).ok())
            .collect(),
        Some(Value::Object(args)) => args
            .keys()
            .map(|arg| documents::basic_string(arg.as_str()?).ok())
            .collect(),
        Some(Value::String(args)) => args
            .as_str()?
            .chars()
            .map(|arg| documents::basic_string(&arg.to_string()).ok())
            .collect(),
        _ => None,
    }
}

/// The environment of a server as the source states it: no variable is read and no value enters a message.
fn server_env(name: &str, env: Option<&Value>) -> Result<Option<String>, String> {
    let Some(env) = env.filter(|env| !env.is_null()) else {
        return Ok(None);
    };
    let quoted = |text: &str| documents::basic_string(text).map_err(|e| e.message);
    let server = format!("server {}", quoted(name)?);
    let mut entries = vec![];
    for (key, value) in env
        .as_object()
        .ok_or_else(|| format!("{server}: env must be an object"))?
        .iter()
    {
        let key = key
            .as_str()
            .ok_or_else(|| format!("{server}: an env name must be valid Unicode"))
            .and_then(quoted)?;
        let text = value
            .as_text()
            .ok_or_else(|| format!("{server}: env {key} must be a string"))?
            .as_str()
            .ok_or_else(|| format!("{server}: env {key} must be valid Unicode"))?;
        entries.push(format!("{key} = {}", quoted(text)?));
    }
    Ok((!entries.is_empty()).then(|| format!("env = {{ {} }}\n", entries.join(", "))))
}

fn decimal_parts(decimal: &str) -> (bool, String, i32) {
    let (negative, unsigned) = match decimal.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, decimal),
    };
    let (mantissa, exponent) = unsigned
        .split_once('e')
        .map_or((unsigned, 0), |(m, e)| (m, e.parse().unwrap_or(0)));
    let fraction = mantissa.split_once('.').map_or(0, |(_, f)| f.len());
    let digits = mantissa.replace('.', "");
    let digits = digits.trim_start_matches('0');
    let significant = digits.trim_end_matches('0');
    let scale = if significant.is_empty() {
        0
    } else {
        exponent - fraction as i32 + (digits.len() - significant.len()) as i32
    };
    (negative, significant.into(), scale)
}

fn check_command_floats(command: &Value, path: &Path) -> Result<(), Failure> {
    let mut pending = vec![command];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(items) => pending.extend(items),
            Value::Object(items) => pending.extend(items.iter().map(|(_, value)| value)),
            Value::Number(number) if !number.is_integer() => {
                if let Ok(float) = number.token.parse::<f64>()
                    && float.is_finite()
                {
                    // Compare shortest decimals by value. The JSON formatter and
                    // Rust debug formatter can choose different digits at a tie.
                    let json = serde_json::to_string(&float).map_err(|e| failure(3, path, e))?;
                    if decimal_parts(&json) != decimal_parts(&number.py_str()) {
                        return Err(failure(
                            3,
                            path,
                            "server command contains a float with unsupported Python formatting",
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn mcp_config(inputs: &Inputs<'_>, composition: bool) -> Result<(bool, String), Failure> {
    let mut text = format!(
        "# GENERATED FILE: edit {GENERATOR} or .mcp.json and rerun the generator\n\n\
         web_search = \"cached\"\nproject_doc_max_bytes = 32768\n\n\
         [features]\nhooks = true\nshell_snapshot = true\n\n"
    );
    let path = Path::new(MCP);
    if !inputs.is_file(path)? {
        return Ok((false, text));
    }
    let json = python_json::parse(&inputs.text(path)?).map_err(|e| failure(1, path, e))?;
    let servers = json
        .get("mcpServers")
        .and_then(Value::as_object)
        .ok_or_else(|| failure(1, path, "expected mcpServers object"))?;
    for (name, server) in servers.iter() {
        let name = name
            .as_str()
            .ok_or_else(|| failure(1, path, "non-UTF-8 server name"))?;
        let args = quoted_args(server.get("args"))
            .ok_or_else(|| failure(1, path, "invalid server args"))?;
        let command = server
            .get("command")
            .ok_or_else(|| failure(1, path, "missing server command"))?;
        if command.as_text().is_some_and(|text| text.has_surrogates()) {
            return Err(failure(1, path, "non-UTF-8 server command"));
        }
        check_command_floats(command, path)?;
        let _ = write!(
            text,
            "\n[mcp_servers.{}]\ncommand = {}\nargs = [{}]\n",
            documents::basic_string(name)?,
            documents::basic_string(&command.py_str())?,
            args.join(", ")
        );
        if let Some(env) = server_env(name, server.get("env")).map_err(|e| failure(1, path, e))? {
            text.push_str(&env);
        }
        if composition && let Some(cwd) = server.get("cwd") {
            let cwd = cwd
                .as_str()
                .filter(|cwd| !cwd.chars().any(char::is_control))
                .ok_or_else(|| {
                    failure(
                        1,
                        path,
                        "invalid server cwd: expected a string without control characters",
                    )
                })?;
            let quoted = serde_json::to_string(cwd).map_err(|e| failure(1, path, e))?;
            let _ = writeln!(text, "cwd = {quoted}");
        }
    }
    Ok((true, text))
}

struct Manifest<'a> {
    selected_skills: bool,
    mappings: Vec<String>,
    preserve: &'a [PathBuf],
}

impl Manifest<'_> {
    fn add(&mut self, source: &str, targets: &[&str], scope: &str, notes: &str) {
        let targets: Vec<_> = targets
            .iter()
            .filter(|p| !composition::preserved(self.preserve, Path::new(p)))
            .collect();
        if targets.is_empty() {
            return;
        }
        let targets = targets
            .iter()
            .map(|target| format!("\"{target}\""))
            .collect::<Vec<_>>()
            .join(", ");
        self.mappings.push(format!(
            concat!(
                "    {{\n",
                "      \"source\": \"{}\",\n",
                "      \"targets\": [{}],\n",
                "      \"change_scope\": \"{}\",\n",
                "      \"sync_policy\": \"regenerate\",\n",
                "      \"owner\": \"project-maintainer\",\n",
                "      \"notes\": \"{}\"\n",
                "    }}"
            ),
            source, targets, scope, notes
        ));
    }

    fn render(self) -> String {
        format!(
            concat!(
                "{{\n  \"version\": 1,\n  \"strategy\": \"one-way-claude-to-codex\",\n",
                "  \"generated_by\": \"{}\",\n",
                "  \"notes\": \"Common skills are provided once through namespaced plugins; ",
                "{}\",\n  \"mappings\": [\n{}\n  ]\n}}\n"
            ),
            GENERATOR,
            if self.selected_skills {
                "project-local skills are rendered from the composition record."
            } else {
                "no repo-local skill derivatives."
            },
            self.mappings.join(",\n")
        )
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn in_place_modes_refuse_before_project_lookup() {
        let scratch = tempfile::tempdir().unwrap();
        let missing = scratch.path().join("missing");
        let base = vec!["--project-root".into(), missing.into_os_string()];
        for args in [base.clone(), [base, vec!["--check".into()]].concat()] {
            assert_eq!(
                console(&args),
                (
                    3,
                    "generate-derivatives: in-place mode is not available on Windows yet\n".into()
                ),
            );
        }
    }
}
