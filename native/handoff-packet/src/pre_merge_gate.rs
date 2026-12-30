//! `project-hooks pre-merge-gate`: policy (step 1), event (step 2), classifier (step 3),
//! sanitizer (step 4), TDD closure (step 5), consistency or document check (step 6) and
//! review notice (step 7) of the merge gate.
use crate::{pre_merge_checks, pre_merge_classify};
use handoff_packet::hook_shell::{Reading, Text};
use handoff_packet::plugin_pre_tool_entry::{direct_project, read_event, read_harness_object};
use handoff_packet::project_policy::{Family, read_family};
use serde_json::Value;
use std::{
    env,
    ffi::OsStr,
    io::{self, Write},
    path::Path,
};

const POLICY_FILE: &str = "project-policy.json";
const POLICY_KEYS: &[&str] = &["mode", "missing_sanitize_list"];
const PAYLOAD: &str = "[merge-gate] refused: the event is not a readable Bash tool event\n";
const INSPECT: &str = "[merge-gate] refused: the command could not be inspected\n";
const SANITIZE: &str = "[merge-gate] blocked: the command contains a restricted string\n";
const NOLIST: &str = "[merge-gate] warning: no restricted-string list is configured\n";
const TDD: &str = "[merge-gate] advisory: the TDD ledger has open work or could not be read\n";
const CONSISTENCY: &str = "[merge-gate] blocked: the consistency check did not pass\n";
const REVIEW: &str =
    "[merge-gate] info: code files differ from origin/main; confirm they were reviewed\n";
/// The checker that a project carries itself. Without it the gate runs `mir check docs`.
const DEFAULT_CONSISTENCY_COMMAND: &str = "uv run python -m tools.harness_consistency run";

/// `Ok(None)`: off (no file, no family, or `mode: off`). `Ok(Some(warn_without_list))`: `pr_gate`;
/// `warn_without_list` is false only for `missing_sanitize_list: silent`.
fn policy(root: &Path) -> Result<Option<bool>, &'static str> {
    let bytes = read_harness_object(root, POLICY_FILE)?;
    let family = read_family(bytes.as_deref(), "merge_gate", POLICY_KEYS, |fields| {
        let gated = match fields.get("mode").map(Value::as_str) {
            None | Some(Some("off")) => false,
            Some(Some("pr_gate")) => true,
            _ => return Err("invalid mode"),
        };
        let warn_without_list = match fields.get("missing_sanitize_list").map(Value::as_str) {
            None | Some(Some("warn")) => true,
            Some(Some("silent")) => false,
            _ => return Err("invalid missing_sanitize_list"),
        };
        Ok(gated.then_some(warn_without_list))
    });
    match family {
        Family::Absent => Ok(None),
        Family::Valid(gate) => Ok(gate),
        Family::Invalid(reason) => Err(reason),
    }
}

/// Step 4 subject: the command with NUL characters and trailing LFs removed.
fn subject(command: &str) -> String {
    let mut subject = command.replace('\0', "");
    subject.truncate(subject.trim_end_matches('\n').len());
    subject
}

/// Step 4 match: a case-sensitive plain substring test of every nonempty LF-separated entry of
/// `list` against the subject.
fn restricted(command: &str, list: &str) -> bool {
    let subject = subject(command);
    list.split('\n')
        .filter(|entry| !entry.is_empty())
        .any(|entry| subject.contains(entry))
}

/// Whether the command merges, under every name that it gives `gh`. `Err` when it cannot be read.
fn merges(read: &Text) -> Result<bool, ()> {
    if read.unread.is_some() {
        return Err(());
    }
    let hit = pre_merge_classify::pr_merge_hit;
    Ok(hit(&read.bash)? || read.forms().any(|form| hit(form) == Ok(true)))
}

fn say(line: &str) {
    let _ = io::stderr().write_all(line.as_bytes());
}

fn refuse(line: &str) -> u8 {
    say(line);
    2
}

/// Runs the job against the root (`CLAUDE_PROJECT_DIR` when nonempty, else the current
/// directory) and stdin; returns the exit status.
pub fn run() -> u8 {
    run_for(&direct_project())
}

/// Runs the job against `root` and stdin; returns the exit status.
pub fn run_for(root: &Path) -> u8 {
    let gate = match policy(root) {
        Ok(gate) => gate,
        Err(reason) => {
            let message = format!("harness/{POLICY_FILE} (merge_gate): {reason}");
            let _ = io::stdout().write_all(crate::compact_hook_json(&message).as_bytes());
            return 0;
        }
    };
    // Off: stdin stays unread.
    let Some(warn_without_list) = gate else {
        return 0;
    };
    // The bounded reader's own refusal text is PreToolUse wording; only PAYLOAD is printed.
    let Ok(input) = read_event(io::stdin()) else {
        return refuse(PAYLOAD);
    };
    let Ok(event) = serde_json::from_slice::<Value>(&input) else {
        return refuse(PAYLOAD);
    };
    let Some(tool) = event.get("tool_name").and_then(Value::as_str) else {
        return refuse(PAYLOAD);
    };
    let reading = Reading::here();
    if reading.text(tool, "").is_none() {
        return 0;
    }
    let Some(command) = event["tool_input"].get("command").and_then(Value::as_str) else {
        return refuse(PAYLOAD);
    };
    if command.trim().is_empty() {
        return 0;
    }
    let read = reading.text(tool, command).unwrap_or_default();
    match merges(&read) {
        Err(()) => return refuse(INSPECT),
        Ok(false) => return 0,
        Ok(true) => {}
    }
    match env::var_os("MIR_SANITIZE_PATTERNS").filter(|list| !list.is_empty()) {
        Some(list) if restricted(command, &list.to_string_lossy()) => return refuse(SANITIZE),
        Some(_) => {}
        None if warn_without_list => say(NOLIST),
        None => {}
    }
    // The matrix prints nothing itself; its text is dropped and only the code decides.
    let ledger_args = [
        "precommit-merge".to_owned(),
        root.to_string_lossy().into_owned(),
    ];
    if crate::tdd_ledger::matrix(&ledger_args).0 != 0 {
        say(TDD);
    }
    let named = env::var_os("MIR_HARNESS_CONSISTENCY_CMD").filter(|text| !text.is_empty());
    let carried = root.join("config/harness-consistency.json").is_file()
        && (named.is_some() || root.join("tools/harness_consistency").is_dir());
    if carried {
        let command = named.unwrap_or_else(|| DEFAULT_CONSISTENCY_COMMAND.into());
        let ceiling = pre_merge_checks::CONSISTENCY_CEILING;
        if !pre_merge_checks::consistency_passes(root, &command, ceiling) {
            return refuse(CONSISTENCY);
        }
    } else if let Some(reason) = handoff_packet::mir_cli::check_docs::refusal(root) {
        return refuse(&format!("[merge-gate] blocked: {reason}\n"));
    }
    let ceiling = pre_merge_checks::DIFF_CEILING;
    if pre_merge_checks::code_files_differ(root, OsStr::new("git"), ceiling) {
        say(REVIEW);
    }
    0
}

#[cfg(test)]
mod tests {
    use handoff_packet::{
        hook_shell::{Reading, System},
        windows_path::Places,
    };

    /// The text of PowerShell is no Bash, and `gh` has more names on Windows.
    #[test]
    fn a_merge_is_seen_under_every_name_of_gh() {
        for (system, tool, command, merges) in [
            (
                System::Unix,
                "PowerShell",
                "Start-Process gh 'pr merge 5'",
                true,
            ),
            (
                System::Unix,
                "PowerShell",
                "Write-Output 'gh pr merge 5'",
                false,
            ),
            (
                System::Windows,
                "Bash",
                r"'C:\Program Files\GitHub CLI\gh.exe' pr merge 5",
                true,
            ),
            (System::Windows, "Bash", "GH pr merge 5", true),
            (
                System::Windows,
                "Bash",
                "powershell -c 'gh pr merge 5'",
                true,
            ),
            (
                System::Windows,
                "Bash",
                "'C:/Program Files/GitHub CLI/gh.exe' pr view 5",
                false,
            ),
        ] {
            let places = Places::default();
            let reading = Reading {
                system,
                codex: false,
                places,
            };
            let read = reading.text(tool, command).unwrap();
            assert_eq!(super::merges(&read), Ok(merges), "{command}");
        }
    }

    /// What the reader did not read to its end can hold a merge.
    #[test]
    fn a_command_that_was_not_read_to_its_end_is_no_answer() {
        let long = "x".repeat(60_000);
        let deep = |shells: usize| {
            let (open, close) = ("echo \"$(".repeat(shells), ")\"".repeat(shells));
            format!("{open}ls{close}")
        };
        let piped = |times: usize| format!("cat <<'E'{}\n{long}\nE", " | cat".repeat(times));
        for (command, merges) in [
            (deep(13), Ok(false)),
            (deep(14), Err(())),
            (piped(2), Ok(false)),
            (piped(30), Err(())),
        ] {
            for system in [System::Unix, System::Windows] {
                let reading = Reading {
                    system,
                    codex: false,
                    places: Places::default(),
                };
                let read = reading.text("Bash", &command).unwrap();
                let start: String = command.chars().take(12).collect();
                assert_eq!(super::merges(&read), merges, "{system:?} {start}");
            }
        }
    }

    #[test]
    fn subject_drops_nul_characters_and_trailing_lfs_only() {
        assert_eq!(super::subject("a\0b\nc\r\n\n\0\n"), "ab\nc\r");
        assert_eq!(super::subject("\n\nx"), "\n\nx");
    }
}
