//! Generic project-hook entrypoint; shell registrations remain unchanged.
#![forbid(unsafe_code)]
mod checkpoint;
mod compact_snapshot;
mod digest;
mod post_edit_check;
mod pre_commit_verification;
mod pre_tool_use;
mod prompt_submit;
mod python_decimal;
mod stop_audit;
mod tdd_ledger;
mod tool_contract_hook;

use handoff_packet::plugin_declaration::{
    MAX_DECLARATION_BYTES, PLUGIN_JOBS, PluginDeclaration, starts_with_object,
};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

// The release smoke reads this literal to check the full capabilities output.
// Plugin v2 serves `plugin <job>` for the nine names in PLUGIN_JOBS.
const CAPABILITIES: &str = "mir-project-hooks-v1\nmir-project-hooks-compact-v1\nmir-project-hooks-tdd-v1\nmir-project-hooks-post-edit-v1\nmir-project-hooks-prompt-v1\nmir-project-hooks-stop-v1\nmir-project-hooks-session-start-v1\nmir-project-hooks-session-start-v2\nmir-project-hooks-post-edit-memory-sync-v1\nmir-project-hooks-pre-commit-v1\nmir-project-hooks-pre-tool-use-v1\nmir-project-hooks-tool-contract-v1\nmir-project-hooks-plugin-v1\nmir-project-hooks-plugin-v2\nmir-project-hooks-plugin-pre-tool-use-v1\n";

fn response(args: &[OsString]) -> (u8, &'static str, &'static str) {
    if args.iter().any(|arg| arg == "--mir-warmup") {
        return (0, "", "");
    }
    if args.len() == 1 && args[0] == "capabilities" {
        return (0, CAPABILITIES, "");
    }
    (64, "", "project-hooks: unknown subcommand\n")
}

fn find_git_root(cwd: &Path) -> Option<PathBuf> {
    for path in cwd.ancestors() {
        match fs::symlink_metadata(path.join(".git")) {
            Ok(meta) if meta.is_file() || meta.is_dir() => return Some(path.to_path_buf()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

fn plugin_project() -> Option<PathBuf> {
    env::var_os("CLAUDE_PROJECT_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| find_git_root(&env::current_dir().ok()?))
}

fn read_harness_object(project: &Path, name: &str) -> Result<Option<Vec<u8>>, &'static str> {
    const MAX_BYTES: u64 = MAX_DECLARATION_BYTES as u64;

    let harness = project.join("harness");
    // No entry at the path, even through a linked `harness`: absent, so a project without the
    // file is untouched. A link at the file itself is an entry, whatever it points to.
    let nothing = |result: io::Result<fs::Metadata>| {
        result.is_err_and(|error| {
            matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            )
        })
    };
    if nothing(fs::symlink_metadata(harness.join(name))) {
        return Ok(None);
    }
    match fs::symlink_metadata(&harness) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err("harness is not a real directory"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot inspect harness directory"),
    }
    let path = harness.join(name);
    let check_file = |meta: fs::Metadata| {
        if !meta.is_file() {
            Err("file is not a regular file")
        } else if meta.len() > MAX_BYTES {
            Err("file exceeds 65536 bytes")
        } else {
            Ok(())
        }
    };
    match fs::symlink_metadata(&path) {
        Ok(meta) => check_file(meta)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot inspect file"),
    }
    let file = fs::File::open(path).map_err(|_| "cannot open file")?;
    check_file(file.metadata().map_err(|_| "cannot inspect open file")?)?;

    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read file")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("file exceeds 65536 bytes");
    }
    if !starts_with_object(&bytes) {
        return Err("first non-space byte must be '{'");
    }
    Ok(Some(bytes))
}

fn plugin_declaration(project: &Path) -> Option<PluginDeclaration> {
    read_harness_object(project, "project-hooks.json")
        .ok()
        .flatten()
        .and_then(|bytes| PluginDeclaration::parse(&bytes))
}

fn plugin_opted_in(project: &Path, job: &str) -> bool {
    plugin_declaration(project).is_some_and(|declaration| declaration.serves(job))
}

fn run_plugin_pre_tool_use() -> ExitCode {
    let Some(root) = plugin_project() else {
        return ExitCode::SUCCESS;
    };
    let Ok(project) = root.canonicalize() else {
        return ExitCode::SUCCESS;
    };
    if !project.is_dir()
        || !plugin_declaration(&project)
            .is_some_and(|declaration| declaration.serves_pre_tool_use())
    {
        return ExitCode::SUCCESS;
    }

    const LIMIT: usize = 16 * 1024 * 1024;
    let mut input = Vec::new();
    let read = io::stdin().take(LIMIT as u64 + 1).read_to_end(&mut input);
    if read.is_err() || input.len() > LIMIT {
        eprintln!("[PreToolUse BLOCK] PreToolUse payload unreadable or exceeds {LIMIT} bytes");
        return ExitCode::from(2);
    }
    use handoff_packet::delegation_policy::{
        MALFORMED, PermissionSource, decide, is_delegation_tool,
    };
    use serde_json::Value;
    // Match the downstream guard's Bash framing without changing its input.
    let normalized;
    let event = if input.contains(&0) {
        normalized = input
            .iter()
            .copied()
            .filter(|byte| *byte != 0)
            .collect::<Vec<_>>();
        normalized.as_slice()
    } else {
        input.as_slice()
    };
    // Keep single-event framing and scan the original documents when framing leaves a stream.
    let decision = if serde_json::from_slice::<Value>(event).is_ok() {
        decide(event, &project, PermissionSource::Plugin)
    } else if pre_tool_use::extract_tool_name(event)
        .as_deref()
        .is_some_and(is_delegation_tool)
        || serde_json::Deserializer::from_slice(&input)
            .into_iter::<Value>()
            .map_while(Result::ok)
            .any(|document| {
                document
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .is_some_and(is_delegation_tool)
            })
    {
        Some(MALFORMED)
    } else {
        None
    };
    if let Some((code, message)) = decision {
        let _ = io::stderr().write_all(message.as_bytes());
        if code != 0 {
            return ExitCode::from(code);
        }
    }
    // A relative override still supplies the direct entry's default tool-path base.
    ExitCode::from(pre_tool_use::run_for_project(
        &project,
        &root,
        input,
        || plugin_pre_commit_verification(&project),
    ))
}

fn plugin_pre_commit_verification(project: &Path) -> u8 {
    if env::var_os("CLAUDE_PROJECT_DIR").is_some_and(|root| !root.is_empty())
        || env::current_dir().is_ok_and(|cwd| cwd == project)
    {
        return pre_commit_verification::run();
    }

    // The verifier defaults to its process CWD. Only an inferred root outside
    // that CWD needs the existing native entry with a child-specific CWD.
    match env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg("pre-commit-verification")
            .current_dir(project)
            .status()
    }) {
        Ok(status) if status.success() => 0,
        _ => 2,
    }
}

fn plugin_write_path_error(project: &Path) -> Option<(&'static str, &'static str)> {
    // This check runs before use. Paths can still be replaced while a handler runs.
    for paths in [
        [
            ("tasks", true),
            ("tasks/handoffs", true),
            ("tasks/handoffs/session-handoff-LATEST.md", false),
        ],
        [
            (".mir", true),
            (".mir/runtime", true),
            (".mir/runtime/hook-invocations.jsonl", false),
        ],
    ] {
        for (path, directory) in paths {
            let kind = if directory { "directory" } else { "file" };
            let meta = match fs::symlink_metadata(project.join(path)) {
                Ok(meta) => meta,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(_) => return Some((path, kind)),
            };
            let expected_type = if directory {
                meta.is_dir()
            } else {
                meta.is_file()
            };
            if meta.is_symlink() || !expected_type {
                return Some((path, kind));
            }
        }
    }
    None
}

fn run_compact_job(job: &str, plugin_project: Option<PathBuf>) -> ExitCode {
    let plugin_delivery = plugin_project.is_some();
    let project = plugin_project.unwrap_or_else(|| {
        PathBuf::from(
            env::var_os("CLAUDE_PROJECT_DIR")
                .filter(|path| !path.is_empty())
                .unwrap_or_else(|| ".".into()),
        )
    });
    let session_end = job == "session-end";
    let started = std::time::Instant::now();
    let policy = if job == "compact-resume" {
        Ok(checkpoint::HandoffPolicy::Refresh)
    } else {
        checkpoint::policy(
            read_harness_object(&project, checkpoint::POLICY_FILE),
            session_end,
        )
    };
    let policy = match policy {
        Ok(policy) => policy,
        Err(message) => {
            let stdout = if (plugin_delivery && !session_end) || job == "post-compact" {
                compact_hook_json(&message)
            } else {
                format!("[PreCompact] ERROR: {message}\n")
            };
            if job == "post-compact" {
                return write_compact_output(&stdout);
            }
            let _ = io::stdout().write_all(stdout.as_bytes());
            return ExitCode::SUCCESS;
        }
    };
    if plugin_delivery && let Some((path, kind)) = plugin_write_path_error(&project) {
        let _ = writeln!(
            io::stderr(),
            "project-hooks: plugin delivery refused: {path} is not a plain {kind}"
        );
        return ExitCode::SUCCESS;
    }
    if job == "pre-compact" || session_end {
        let budget = if plugin_delivery && session_end {
            checkpoint::PLUGIN_SESSION_END_COLLECTION_BUDGET
        } else {
            checkpoint::COLLECTION_BUDGET
        };
        let (mut stdout, stderr) = checkpoint::pre_compact(&project, policy, budget);
        if session_end {
            stdout.push_str(&format!(
                "[SessionEnd] Closeout state: {}\n",
                project.join(checkpoint::HANDOFF).display()
            ));
        } else if plugin_delivery && !stdout.is_empty() {
            stdout = compact_hook_json(stdout.strip_suffix('\n').unwrap_or(&stdout));
        }
        let _ = io::stdout().write_all(stdout.as_bytes());
        let _ = io::stderr().write_all(stderr.as_bytes());
        return ExitCode::SUCCESS;
    }

    let stdout = if job == "post-compact" {
        // PostCompact ignores stdin, as the shell reference does.
        checkpoint::post_compact(&project, policy)
    } else {
        let mut input = Vec::new();
        let _ = io::stdin().read_to_end(&mut input);
        compact_snapshot::compact_resume(&project.join(checkpoint::HANDOFF), &input)
    };
    if job == "post-compact" || !stdout.is_empty() {
        checkpoint::telemetry(&project, job, 0, started);
    }
    write_compact_output(&stdout)
}

fn compact_hook_json(message: &str) -> String {
    format!(
        "{{\"continue\": true, \"systemMessage\": {}}}\n",
        serde_json::Value::String(message.to_owned())
    )
}

fn write_compact_output(stdout: &str) -> ExitCode {
    match io::stdout().write_all(stdout.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("project-hooks: {error}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let [mode, job] = args.as_slice()
        && mode == "plugin"
        && (job == "pre-tool-use" || job == "pre-tool-use-worker-v1")
    {
        if job == "pre-tool-use-worker-v1" {
            let mut stdout = io::stdout().lock();
            let _ = stdout
                .write_all(b"mir-project-hooks-plugin-pre-tool-use-v1\n")
                .and_then(|()| stdout.flush());
        }
        return run_plugin_pre_tool_use();
    }
    let (args, plugin_project) = if let [mode, command] = args.as_slice()
        && mode == "plugin"
        && let Some(&job) = PLUGIN_JOBS.iter().find(|&&job| command == job)
    {
        let Some(project) = plugin_project().filter(|root| plugin_opted_in(root, job)) else {
            return ExitCode::SUCCESS;
        };
        (&args[1..], Some(project))
    } else {
        (args.as_slice(), None)
    };
    if args.len() == 1 && args[0] == "post-edit-memory-sync" {
        let plugin_delivery = plugin_project.is_some();
        let project = plugin_project.unwrap_or_else(|| {
            env::var_os("CLAUDE_PROJECT_DIR")
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| ".".into())
                .into()
        });
        // A declared project without a harness configuration has no memory to index.
        if plugin_delivery
            && fs::symlink_metadata(project.join("harness_a.toml"))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return ExitCode::SUCCESS;
        }
        let root = handoff_packet::post_edit_memory_sync::project_root(&project);
        let policy = root.as_ref().map_or(Ok(None), |root| {
            read_harness_object(root, stop_audit::POLICY_FILE)
        });
        let scope = match handoff_packet::post_edit_memory_sync::policy(policy) {
            Ok(scope) => scope,
            Err(reason) => {
                let message =
                    format!("harness/project-policy.json (post_edit_memory_sync): {reason}");
                let _ = io::stdout().write_all(compact_hook_json(&message).as_bytes());
                return ExitCode::SUCCESS;
            }
        };
        let mut input = Vec::new();
        let limit = handoff_packet::post_edit_memory_sync::MAX_PAYLOAD_BYTES;
        let read = io::stdin().take(limit as u64 + 1).read_to_end(&mut input);
        if read.is_err() || input.len() > limit {
            eprintln!(
                "[mir-memory] skipped post-edit-memory-sync: payload unreadable or exceeds {limit} bytes; repair: scripts/mir.sh project-hooks install --project-root .; retry sync with scripts/mir.sh context sync"
            );
            return ExitCode::SUCCESS;
        }
        let result =
            root.and_then(|root| handoff_packet::post_edit_memory_sync::run(&root, &input, scope));
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                let _ = io::stderr().write_all(error.as_bytes());
                ExitCode::FAILURE
            }
        };
    }
    if args.len() == 1 && args[0] == "pre-tool-use" {
        return ExitCode::from(pre_tool_use::run());
    }
    if args.len() == 1 && args[0] == "tool-contract" {
        return ExitCode::from(tool_contract_hook::run());
    }
    if args.len() == 1 && args[0] == "pre-commit-verification" {
        return ExitCode::from(pre_commit_verification::run());
    }
    if args.len() == 1 && args[0] == "session-start" {
        let project = std::path::PathBuf::from(
            env::var_os("CLAUDE_PROJECT_DIR")
                .filter(|path| !path.is_empty())
                .unwrap_or_else(|| ".".into()),
        );
        return match io::stdout().write_all(handoff_packet::session_start::run(&project).as_bytes())
        {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    if args.len() == 1 && (args[0] == "stop-audit" || args[0] == "stop-failure-audit") {
        stop_audit::run(
            args[0] == "stop-failure-audit",
            plugin_project.as_deref(),
            |project| read_harness_object(project, stop_audit::POLICY_FILE),
        );
        return ExitCode::SUCCESS;
    }
    if args.len() == 1 && args[0] == "prompt-submit" {
        let plugin_root = plugin_project.as_deref();
        let direct_project;
        let project = match plugin_root {
            Some(project) => project,
            None => {
                direct_project = env::var_os("CLAUDE_PROJECT_DIR")
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| ".".into());
                Path::new(&direct_project)
            }
        };
        let policy = read_harness_object(project, stop_audit::POLICY_FILE);
        let (stdout, stderr) = prompt_submit::run(io::stdin().lock(), policy, plugin_root);
        if io::stdout()
            .write_all(stdout.as_bytes())
            .and_then(|()| io::stderr().write_all(stderr.as_bytes()))
            .is_err()
        {
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    if args.len() == 1 && args[0] == "post-edit-check" {
        let plugin_delivery = plugin_project.is_some();
        let project = plugin_project.unwrap_or_else(|| {
            env::var_os("CLAUDE_PROJECT_DIR")
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| ".".into())
                .into()
        });
        let policy = read_harness_object(&project, stop_audit::POLICY_FILE);
        let detail = match post_edit_check::policy(policy) {
            Ok(detail) => detail,
            Err(reason) => {
                let message = format!("harness/project-policy.json (post_edit_check): {reason}");
                let _ = io::stdout().write_all(compact_hook_json(&message).as_bytes());
                return ExitCode::SUCCESS;
            }
        };
        let mut input = Vec::new();
        let _ = io::stdin().read_to_end(&mut input);
        let stdout = post_edit_check::scan(&project, &input, detail);
        let stdout = if plugin_delivery && !stdout.is_empty() {
            compact_hook_json(stdout.strip_suffix('\n').unwrap_or(&stdout))
        } else {
            stdout
        };
        let _ = io::stdout().write_all(stdout.as_bytes());
        return ExitCode::SUCCESS;
    }
    if args
        .first()
        .is_some_and(|a| a == "tdd-matrix" || a == "tdd-guard")
    {
        let strings: Option<Vec<String>> = args
            .iter()
            .skip(1)
            .map(|a| a.to_str().map(str::to_owned))
            .collect();
        let Some(strings) = strings else {
            return ExitCode::from(64);
        };
        let (code, stdout, stderr) = if args[0] == "tdd-matrix" {
            tdd_ledger::matrix(&strings)
        } else {
            let project = std::path::PathBuf::from(
                env::var_os("CLAUDE_PROJECT_DIR")
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| ".".into()),
            );
            tdd_ledger::guard(&project, strings.first().map(String::as_str).unwrap_or(""))
        };
        // tdd-matrix: match Python text streams, including the final exception
        // line. tdd-guard replaces a Bash `echo`, which writes LF.
        #[cfg(windows)]
        let (stdout, stderr) = if args[0] == "tdd-matrix" {
            (stdout.replace('\n', "\r\n"), stderr.replace('\n', "\r\n"))
        } else {
            (stdout, stderr)
        };
        if io::stdout()
            .write_all(stdout.as_bytes())
            .and_then(|()| io::stderr().write_all(stderr.as_bytes()))
            .is_err()
        {
            return ExitCode::FAILURE;
        }
        return ExitCode::from(code);
    }
    if let [job] = args
        && let Some(job @ ("pre-compact" | "session-end" | "post-compact" | "compact-resume")) =
            job.to_str()
    {
        return run_compact_job(job, plugin_project);
    }
    if args.len() == 3 && args[0] == "invocation-log" {
        let project = PathBuf::from(
            env::var_os("CLAUDE_PROJECT_DIR")
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| ".".into()),
        );
        let Some(name) = args[1].to_str() else {
            return ExitCode::from(64);
        };
        let Some(exit) = args[2].to_str().and_then(|value| value.parse::<u8>().ok()) else {
            return ExitCode::from(64);
        };
        checkpoint::telemetry(&project, name, i32::from(exit), std::time::Instant::now());
        return ExitCode::from(exit);
    }
    let (code, stdout, stderr) = response(args);
    if stdout.is_empty() && stderr.is_empty() {
        return ExitCode::from(code);
    }
    if let Err(error) = io::stdout()
        .write_all(stdout.as_bytes())
        .and_then(|()| io::stderr().write_all(stderr.as_bytes()))
    {
        eprintln!("project-hooks: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_git_root_stops_at_filesystem_root() {
        let cwd = env::current_dir().unwrap();
        let filesystem_root = cwd.ancestors().last().unwrap();
        assert_eq!(find_git_root(filesystem_root), None);
    }

    #[test]
    fn capability_probe() {
        assert_eq!(
            response(&["capabilities".into()]),
            (
                0,
                "mir-project-hooks-v1\nmir-project-hooks-compact-v1\nmir-project-hooks-tdd-v1\nmir-project-hooks-post-edit-v1\nmir-project-hooks-prompt-v1\nmir-project-hooks-stop-v1\nmir-project-hooks-session-start-v1\nmir-project-hooks-session-start-v2\nmir-project-hooks-post-edit-memory-sync-v1\nmir-project-hooks-pre-commit-v1\nmir-project-hooks-pre-tool-use-v1\nmir-project-hooks-tool-contract-v1\nmir-project-hooks-plugin-v1\nmir-project-hooks-plugin-v2\nmir-project-hooks-plugin-pre-tool-use-v1\n",
                ""
            )
        );
    }

    #[test]
    fn warmup_returns_before_dispatch() {
        for args in [
            vec!["--mir-warmup".into()],
            vec!["unknown".into(), "--mir-warmup".into()],
        ] {
            assert_eq!(response(&args), (0, "", ""));
        }
    }

    #[test]
    fn unknown_subcommand_is_explicit() {
        for args in [
            vec![],
            vec!["unknown".into()],
            vec!["capabilities".into(), "extra".into()],
        ] {
            assert_eq!(
                response(&args),
                (64, "", "project-hooks: unknown subcommand\n")
            );
        }
    }
}
