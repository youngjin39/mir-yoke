//! Generic project-hook entrypoint; shell registrations remain unchanged.
#![forbid(unsafe_code)]
mod checkpoint;
mod compact_snapshot;
mod digest;
mod mir_use;
mod post_edit_check;
mod pre_commit_verification;
mod pre_merge_checks;
mod pre_merge_child;
mod pre_merge_classify;
mod pre_merge_gate;
mod pre_tool_use;
mod prompt_submit;
mod python_decimal;
mod stop_audit;
mod tdd_ledger;
mod tool_contract_hook;

use handoff_packet::closing_check;
use handoff_packet::delegation_policy::account_file;
use handoff_packet::invocation_log;
use handoff_packet::plugin_declaration::{PLUGIN_JOBS, PluginDeclaration};
use handoff_packet::plugin_pre_tool_entry::{
    self, Declared, Service, declared, direct_project, plugin_opted_in, plugin_project,
    read_harness_object,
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

fn serves_closing_check(root: &Path) -> bool {
    matches!(declared(root), Declared::Jobs(jobs) if jobs.serves_side("closing-check"))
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
    let handoff = [
        ("tasks", true),
        ("tasks/handoffs", true),
        (checkpoint::HANDOFF, false),
    ];
    invocation_log::unplain(project, &handoff).or_else(|| invocation_log::path_error(project))
}

fn run_compact_job(job: &str, plugin_project: Option<PathBuf>) -> ExitCode {
    let plugin_delivery = plugin_project.is_some();
    let project = plugin_project.unwrap_or_else(direct_project);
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

/// The answer of a check after an edit: `systemMessage` shows it to the person, the context to the model.
fn post_edit_hook_json(message: &str) -> String {
    plugin_pre_tool_entry::with_context(&compact_hook_json(message), "PostToolUse", message)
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
        return plugin_pre_tool_entry::run(
            job == "pre-tool-use-worker-v1",
            plugin_pre_tool_entry::extract_tool_name,
            |project, root, service, input| {
                let guard = match service {
                    Service::Declared => pre_tool_use::run_for_project,
                    Service::Unusable => pre_tool_use::run_undeclared,
                };
                guard(project, root, input, || {
                    plugin_pre_commit_verification(project)
                })
            },
        );
    }
    // A side job outside PLUGIN_JOBS: only the Codex memory block, else silence.
    if let [mode, job] = args.as_slice()
        && mode == "plugin"
        && job == "session-start"
    {
        use handoff_packet::{guard_supply_state::Cli, session_start_memory::plugin_block};
        #[cfg(unix)]
        let client = handoff_packet::guard_record_facts::own_cli();
        #[cfg(not(unix))]
        let client = Some(if handoff_packet::hook_shell::codex_on_windows() {
            Cli::Codex
        } else {
            Cli::Claude
        });
        let codex = client == Some(Cli::Codex);
        let root = plugin_project();
        let block = root.as_deref().and_then(|root| plugin_block(root, codex));
        let status = match io::stdout().write_all(block.unwrap_or_default().as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
        let Some(root) = root else { return status };
        let Some(parsed) = read_harness_object(&root, "project-hooks.json")
            .ok()
            .flatten()
            .and_then(|bytes| PluginDeclaration::parse(&bytes))
        else {
            return status;
        };
        let served = parsed.serves_pre_tool_use();
        #[cfg(unix)]
        let recorded = handoff_packet::guard_record_facts::session_notice(served);
        #[cfg(not(unix))]
        let recorded = None;
        // The record knows the account and the release; without it a guard that does not start is
        // said all the same.
        if let Some(line) = recorded.or_else(|| handoff_packet::guard_start::session_notice(served))
        {
            let _ = writeln!(io::stdout(), "{line}");
        }
        if parsed.serves_session_start()
            && let Some(line) = handoff_packet::global_settings::session_start()
        {
            let _ = writeln!(io::stdout(), "{line}");
        }
        // The central receipt is refreshed only where the declaration serves the guard and
        // this job; a refusal is one stderr line and never changes the status.
        if served && parsed.serves_session_start() {
            use handoff_packet::central_receipt::{Issue, issue};
            let reason = match issue(&root, client.map(Cli::name), false) {
                Ok(Issue::Issued | Issue::Unchanged) => return status,
                Ok(Issue::NotIssued(reason)) => reason.to_owned(),
                Err(error) => error.to_string(),
            };
            let line = format!("[mir] central receipt not refreshed: {reason}\n");
            let _ = io::stderr().write_all(line.as_bytes());
        }
        return status;
    }
    // A side job outside PLUGIN_JOBS: the direct gate for the admitted root where the
    // declaration serves it. Otherwise status 0 with stdin and the policy unread: silent when
    // there is no declaration (a JSON object without `delivery` is a legacy hook definition) or
    // it does not serve the job, one stderr line when the declaration exists but cannot be used.
    if let [mode, job] = args.as_slice()
        && mode == "plugin"
        && job == "pre-merge-gate"
    {
        let Some(root) = plugin_project() else {
            return ExitCode::SUCCESS;
        };
        return match declared(&root) {
            Declared::Jobs(declaration) if declaration.serves_pre_merge_gate() => {
                ExitCode::from(pre_merge_gate::run_for(&root))
            }
            Declared::Jobs(_) | Declared::Nothing => ExitCode::SUCCESS,
            Declared::Unusable => {
                let line = format!(
                    "[merge-gate] the gate did not run: {} cannot be used\n",
                    root.join("harness").join("project-hooks.json").display()
                );
                let _ = io::stderr().write_all(line.as_bytes());
                ExitCode::SUCCESS
            }
        };
    }
    // A side job outside PLUGIN_JOBS, silent where the declaration does not serve it. It ends with
    // status 0 whatever happens, so that it never keeps a session from its end by an error.
    if let [mode, job] = args.as_slice()
        && mode == "plugin"
        && job == "closing-check"
    {
        if let Some(root) = plugin_project()
            && serves_closing_check(&root)
            && let Ok(input) = plugin_pre_tool_entry::read_event(io::stdin())
        {
            let (stdout, stderr) = closing_check::stop(&root, &input, account_file);
            let _ = io::stderr().write_all(stderr.as_bytes());
            let _ = io::stdout().write_all(stdout.as_bytes());
        }
        return ExitCode::SUCCESS;
    }
    // The state that `closing-check` compares with is stored here: this program starts at each
    // prompt anyway. It needs that job in the declaration, not `prompt-submit`.
    let mut event = Vec::new();
    if let [mode, job] = args.as_slice()
        && mode == "plugin"
        && job == "prompt-submit"
        && let Some(root) = plugin_project()
        && serves_closing_check(&root)
    {
        let _ = io::stdin().read_to_end(&mut event);
        closing_check::first_prompt(&root, &event, account_file);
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
        let project = plugin_project.unwrap_or_else(direct_project);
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
            Ok(bare) if bare.is_empty() => ExitCode::SUCCESS,
            Ok(bare) => write_compact_output(&post_edit_hook_json(bare.trim_end())),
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
    if args.len() == 1 && args[0] == "pre-merge-gate" {
        return ExitCode::from(pre_merge_gate::run());
    }
    if args.len() == 1 && args[0] == "session-start" {
        let project = direct_project();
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
        let direct;
        let project = match plugin_root {
            Some(project) => project,
            None => {
                direct = direct_project();
                &direct
            }
        };
        let policy = read_harness_object(project, stop_audit::POLICY_FILE);
        let (stdout, stderr) = prompt_submit::run(
            io::Cursor::new(event).chain(io::stdin().lock()),
            policy,
            plugin_root,
        );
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
        let project = plugin_project.unwrap_or_else(direct_project);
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
            post_edit_hook_json(stdout.strip_suffix('\n').unwrap_or(&stdout))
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
            tdd_ledger::guard(
                &direct_project(),
                strings.first().map(String::as_str).unwrap_or(""),
            )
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
        let project = direct_project();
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
        assert_eq!(plugin_pre_tool_entry::find_git_root(filesystem_root), None);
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
