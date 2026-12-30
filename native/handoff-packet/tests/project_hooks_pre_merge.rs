//! `project-hooks pre-merge-gate`: rows g01 to g35 of the merge-gate fixture table.
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    fs,
    io::Seek,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[path = "support/executable.rs"]
mod executable;

const PAYLOAD: &[u8] = b"[merge-gate] refused: the event is not a readable Bash tool event\n";
const STAND_INS: [&str; 4] = ["codex", "claude", "git", "uv"];
/// Per run: whether the `git` stand-in may run (step 7 queries the diff after a hit that passes).
const GIT_MAY_RUN: bool = true;
const NO_GIT: bool = false;

struct Scratch {
    _dir: tempfile::TempDir,
    project: PathBuf,
    other: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    marks: PathBuf,
}

struct Run {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdin_offset: u64,
}

fn scratch() -> Scratch {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| {
        let path = dir.path().join(name);
        fs::create_dir_all(&path).unwrap();
        path
    };
    let (project, other, home, bin, marks) = (
        path("project"),
        path("other"),
        path("home"),
        path("bin"),
        path("marks"),
    );
    // Recording stand-ins: each writes its marker and exits 97; no test may leave one.
    for name in STAND_INS {
        let script = bin.join(name);
        let text = format!("#!/bin/sh\n: > '{}'\nexit 97\n", marks.join(name).display());
        fs::write(&script, text).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    Scratch {
        _dir: dir,
        project,
        other,
        home,
        bin,
        marks,
    }
}

fn policy(root: &Path, text: &str) {
    fs::create_dir_all(root.join("harness")).unwrap();
    fs::write(root.join("harness/project-policy.json"), text).unwrap();
}

fn gate_policy(root: &Path, family: Value) {
    policy(
        root,
        &json!({"schema_version": 1, "merge_gate": family}).to_string(),
    );
}

/// Runs the job with `stdin` as a regular file. The child shares the parent's open file
/// description, so an offset still at 0 after exit proves the job never read stdin.
fn run(s: &Scratch, project_dir: Option<&Path>, cwd: &Path, stdin: &[u8]) -> Run {
    let path = format!("{}:/usr/bin:/bin", s.bin.display());
    run_with(s, project_dir, cwd, stdin, &[], &path, NO_GIT)
}

/// `run` with extra environment entries and an explicit PATH. Every stand-in marker must be
/// absent afterwards, except the `git` marker when `git_may_run`.
fn run_with(
    s: &Scratch,
    project_dir: Option<&Path>,
    cwd: &Path,
    stdin: &[u8],
    vars: &[(&str, &str)],
    path: &str,
    git_may_run: bool,
) -> Run {
    // A marker left by an earlier run that allowed git must not decide this run.
    let _ = fs::remove_file(s.marks.join("git"));
    let file_path = s.home.join("stdin.bin");
    fs::write(&file_path, stdin).unwrap();
    let mut file = fs::File::open(&file_path).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_project-hooks"));
    command
        .arg("pre-merge-gate")
        .env_clear()
        .env("HOME", &s.home)
        .env("PATH", path)
        .envs(vars.iter().copied())
        .current_dir(cwd)
        .stdin(Stdio::from(file.try_clone().unwrap()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = project_dir {
        command.env("CLAUDE_PROJECT_DIR", dir);
    }
    let output = command.output().unwrap();
    let stdin_offset = file.stream_position().unwrap();
    for name in STAND_INS {
        if !(name == "git" && git_may_run) {
            assert!(!s.marks.join(name).exists(), "stand-in {name} ran");
        }
    }
    Run {
        code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
        stdin_offset,
    }
}

fn run_in_project(s: &Scratch, stdin: &[u8]) -> Run {
    run(s, Some(&s.project), &s.other, stdin)
}

fn bash(command: Value) -> Vec<u8> {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
        .to_string()
        .into_bytes()
}

fn assert_silent_unread(run: &Run, context: &str) {
    assert_eq!(run.code, Some(0), "{context}");
    assert_eq!(run.stdout, b"", "{context}");
    assert_eq!(run.stderr, b"", "{context}");
    assert_eq!(run.stdin_offset, 0, "{context}: stdin was read");
}

fn assert_silent(run: &Run, context: &str) {
    assert_eq!(run.code, Some(0), "{context}");
    assert_eq!(run.stdout, b"", "{context}");
    assert_eq!(run.stderr, b"", "{context}");
}

fn assert_policy_refusal(run: &Run, context: &str) {
    assert_eq!(run.code, Some(0), "{context}");
    assert_eq!(run.stderr, b"", "{context}");
    assert_eq!(run.stdin_offset, 0, "{context}: stdin was read");
    let text = std::str::from_utf8(&run.stdout).unwrap();
    assert!(text.ends_with('\n'), "{context}: {text:?}");
    assert_eq!(text.lines().count(), 1, "{context}: {text:?}");
    let line: Value = serde_json::from_str(text).unwrap();
    assert_eq!(line["continue"], json!(true), "{context}");
    assert!(
        line["systemMessage"]
            .as_str()
            .unwrap()
            .contains("merge_gate"),
        "{context}: {text:?}"
    );
    assert_eq!(line.as_object().unwrap().len(), 2, "{context}");
}

fn assert_payload_refusal(run: &Run, context: &str) {
    assert_eq!(run.code, Some(2), "{context}");
    assert_eq!(run.stdout, b"", "{context}");
    assert_eq!(run.stderr, PAYLOAD, "{context}");
}

#[test]
fn g01_without_policy_file_or_family_exits_silently_without_reading_stdin() {
    let s = scratch();
    assert_silent_unread(&run_in_project(&s, b"not json"), "no policy file");
    policy(&s.project, r#"{"schema_version":1,"stop_audit":{}}"#);
    assert_silent_unread(&run_in_project(&s, b"not json"), "no merge_gate family");
}

#[test]
fn g02_mode_off_exits_silently_without_reading_stdin() {
    let s = scratch();
    gate_policy(&s.project, json!({"mode": "off"}));
    assert_silent_unread(&run_in_project(&s, b"not json"), "mode off");
}

#[test]
fn g02_family_without_mode_defaults_to_off() {
    let s = scratch();
    for family in [json!({}), json!({"missing_sanitize_list": "silent"})] {
        gate_policy(&s.project, family.clone());
        assert_silent_unread(&run_in_project(&s, b"not json"), &family.to_string());
    }
}

#[test]
fn g03_unknown_key_gives_one_continue_line_and_leaves_stdin_unread() {
    let s = scratch();
    gate_policy(&s.project, json!({"mode": "pr_gate", "extra": true}));
    assert_policy_refusal(&run_in_project(&s, b"not json"), "unknown key");
}

#[test]
fn g04_values_outside_the_set_and_wrong_types_give_the_continue_line() {
    let s = scratch();
    for family in [
        json!({"mode": "git_and_pr_advisory"}),
        json!({"mode": "PR_GATE"}),
        json!({"mode": 1}),
        json!({"mode": "pr_gate", "missing_sanitize_list": "loud"}),
        json!({"mode": "pr_gate", "missing_sanitize_list": false}),
    ] {
        gate_policy(&s.project, family.clone());
        assert_policy_refusal(&run_in_project(&s, b"not json"), &family.to_string());
    }
    policy(&s.project, "not json");
    assert_policy_refusal(&run_in_project(&s, b"not json"), "invalid policy file");
}

#[test]
fn g05_unreadable_bash_events_give_payload_only_and_exit_2() {
    let s = scratch();
    for family in [
        json!({"mode": "pr_gate"}),
        json!({"mode": "pr_gate", "missing_sanitize_list": "warn"}),
        json!({"mode": "pr_gate", "missing_sanitize_list": "silent"}),
    ] {
        gate_policy(&s.project, family.clone());
        let input: [&[u8]; 6] = [
            b"not json",
            b"[]",
            br#"{"tool_name":7}"#,
            br#"{"tool_name":"Bash"}"#,
            br#"{"tool_name":"Bash","tool_input":{}}"#,
            br#"{"tool_name":"Bash","tool_input":{"command":7}}"#,
        ];
        for stdin in input {
            let context = format!("{family} {}", String::from_utf8_lossy(stdin));
            assert_payload_refusal(&run_in_project(&s, stdin), &context);
        }
    }
}

#[test]
fn g06_non_bash_tool_exits_silently() {
    let s = scratch();
    gate_policy(&s.project, json!({"mode": "pr_gate"}));
    let event = json!({"tool_name": "Read", "tool_input": {"file_path": "x"}}).to_string();
    assert_silent(&run_in_project(&s, event.as_bytes()), "Read");
}

#[test]
fn g07_blank_bash_command_exits_silently() {
    let s = scratch();
    gate_policy(&s.project, json!({"mode": "pr_gate"}));
    for command in ["", "  \n"] {
        assert_silent(&run_in_project(&s, &bash(json!(command))), command);
    }
}

#[test]
fn g08_root_is_claude_project_dir_when_nonempty_else_cwd() {
    let s = scratch();
    gate_policy(&s.project, json!({"mode": "pr_gate"}));
    let cases: [(Option<&Path>, &Path, bool, &str); 4] = [
        (
            Some(&s.project),
            &s.other,
            true,
            "env names the project, cwd elsewhere",
        ),
        (
            Some(&s.other),
            &s.project,
            false,
            "env names elsewhere, cwd is the project",
        ),
        (
            Some(Path::new("")),
            &s.project,
            true,
            "env empty, cwd is the project",
        ),
        (None, &s.project, true, "env unset, cwd is the project"),
    ];
    for (project_dir, cwd, gated, context) in cases {
        let result = run(&s, project_dir, cwd, b"not json");
        if gated {
            assert_payload_refusal(&result, context);
        } else {
            assert_silent_unread(&result, context);
        }
    }
}

#[test]
fn g09_placeholder_miss_exits_silently_and_runs_nothing() {
    let s = scratch();
    gate_policy(&s.project, json!({"mode": "pr_gate"}));
    fs::create_dir_all(s.project.join("config")).unwrap();
    fs::write(s.project.join("config/harness-consistency.json"), "{}").unwrap();
    // `run` asserts that no git, uv, codex or claude stand-in left a marker.
    assert_silent(&run_in_project(&s, &bash(json!("ls"))), "ls");
}

// Rows g10 to g25: the live classifier, the sanitizer (step 4) and the consistency check (step 6).

const INSPECT: &[u8] = b"[merge-gate] refused: the command could not be inspected\n";
const SANITIZE: &[u8] = b"[merge-gate] blocked: the command contains a restricted string\n";
const NOLIST: &[u8] = b"[merge-gate] warning: no restricted-string list is configured\n";
const CONSISTENCY: &[u8] = b"[merge-gate] blocked: the consistency check did not pass\n";
const LIST: &str = "MIR_SANITIZE_PATTERNS";
const OVERRIDE: &str = "MIR_HARNESS_CONSISTENCY_CMD";

fn gated(s: &Scratch) {
    gate_policy(&s.project, json!({"mode": "pr_gate"}));
}

fn manifest(s: &Scratch) {
    fs::create_dir_all(s.project.join("config")).unwrap();
    fs::write(s.project.join("config/harness-consistency.json"), "{}").unwrap();
}

/// Runs a Bash event with `command` in the project, with `vars` added and the default PATH.
fn job(s: &Scratch, command: &str, vars: &[(&str, &str)], git: bool) -> Run {
    let path = format!("{}:/usr/bin:/bin", s.bin.display());
    job_on_path(s, command, vars, &path, git)
}

fn job_on_path(s: &Scratch, command: &str, vars: &[(&str, &str)], path: &str, git: bool) -> Run {
    run_with(
        s,
        Some(&s.project),
        &s.other,
        &bash(json!(command)),
        vars,
        path,
        git,
    )
}

fn lines(run: &Run) -> Vec<&[u8]> {
    run.stderr.split_inclusive(|&b| b == b'\n').collect()
}

fn count(run: &Run, line: &[u8]) -> usize {
    lines(run).into_iter().filter(|l| *l == line).count()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn assert_blocked(run: &Run, line: &[u8], context: &str) {
    assert_eq!(run.code, Some(2), "{context}");
    assert_eq!(run.stdout, b"", "{context}");
    assert_eq!(run.stderr, line, "{context}");
}

/// Exit 0 with no SANITIZE line.
fn assert_passed_sanitizer(run: &Run, context: &str) {
    assert_eq!(run.code, Some(0), "{context}");
    assert_eq!(run.stdout, b"", "{context}");
    assert_eq!(count(run, SANITIZE), 0, "{context}");
}

/// Single-quoted shell text that creates `path`.
fn touch(path: &Path) -> String {
    format!(": > '{}'", path.display())
}

#[test]
fn g10_live_classifier_hit_without_list_warns_first() {
    let s = scratch();
    gated(&s);
    let run = job(&s, "gh pr merge 1", &[], GIT_MAY_RUN);
    assert_eq!(run.code, Some(0));
    assert_eq!(run.stdout, b"");
    assert_eq!(lines(&run).first(), Some(&NOLIST));
}

/// The text of the tool PowerShell is read as PowerShell on every system: here no two of the words that
/// the gate looks for stand beside each other in Bash.
#[test]
fn g10_a_merge_in_powershell_reaches_the_gate() {
    let s = scratch();
    gated(&s);
    let ask = |tool: &str, command: &str| {
        let event = json!({"tool_name": tool, "tool_input": {"command": command}}).to_string();
        let path = format!("{}:/usr/bin:/bin", s.bin.display());
        let vars = &[(LIST, "restricted")];
        let event = event.as_bytes();
        run_with(&s, Some(&s.project), &s.other, event, vars, &path, NO_GIT)
    };
    for command in [
        "Start-Process gh 'pr merge 5' # restricted",
        r"& 'C:\Program Files\GitHub CLI\gh.exe' pr merge 5 # restricted",
    ] {
        assert_blocked(&ask("PowerShell", command), SANITIZE, command);
    }
    let quoted = "Write-Output 'gh pr merge 5' # restricted";
    assert_eq!(ask("PowerShell", quoted).code, Some(0));
}

#[test]
fn g11_lexical_error_gives_inspect_only() {
    let s = scratch();
    gated(&s);
    let run = job(&s, "echo \"unterminated gh pr merge", &[], NO_GIT);
    assert_blocked(&run, INSPECT, "unterminated quote");
}

#[test]
fn g12_list_hit_in_text_the_classifier_ignores_blocks_and_nothing_after_runs() {
    let s = scratch();
    gated(&s);
    // With a manifest and no override the `uv` stand-in would run if step 6 were reached.
    manifest(&s);
    let run = job(
        &s,
        "gh pr merge 1 # restricted-x",
        &[(LIST, "alpha\nrestricted-x")],
        NO_GIT,
    );
    assert_blocked(&run, SANITIZE, "comment hit");
}

#[test]
fn g12_nul_characters_are_removed_before_the_match() {
    let s = scratch();
    gated(&s);
    let run = job(
        &s,
        "gh pr merge 1 restricted\u{0}-x",
        &[(LIST, "restricted-x")],
        NO_GIT,
    );
    assert_blocked(&run, SANITIZE, "NUL inside the entry");
}

#[test]
fn g13_entries_are_plain_text_not_patterns() {
    let s = scratch();
    gated(&s);
    let list = [(LIST, "a.c")];
    assert_passed_sanitizer(
        &job(&s, "gh pr merge abc", &list, GIT_MAY_RUN),
        "a.c vs abc",
    );
    assert_blocked(
        &job(&s, "gh pr merge a.c", &list, NO_GIT),
        SANITIZE,
        "a.c vs a.c",
    );
}

#[test]
fn g14_match_is_case_sensitive_and_keeps_cr_and_blanks() {
    let s = scratch();
    gated(&s);
    for (entry, miss, hit) in [
        ("Token", "gh pr merge token", "gh pr merge Token"),
        ("x\r", "gh pr merge x", "gh pr merge x\r"),
        (" pad ", "gh pr merge pad", "gh pr merge  pad "),
    ] {
        let list = [(LIST, entry)];
        assert_passed_sanitizer(
            &job(&s, miss, &list, GIT_MAY_RUN),
            &format!("{entry:?} vs {miss:?}"),
        );
        assert_blocked(
            &job(&s, hit, &list, NO_GIT),
            SANITIZE,
            &format!("{entry:?} vs {hit:?}"),
        );
    }
}

#[test]
fn g15_list_of_only_empty_entries_checks_nothing_and_does_not_warn() {
    let s = scratch();
    gated(&s);
    let run = job(&s, "gh pr merge 1", &[(LIST, "\n\n")], GIT_MAY_RUN);
    assert_passed_sanitizer(&run, "only empty entries");
    assert_eq!(count(&run, NOLIST), 0);
    let run = job(
        &s,
        "gh pr merge restricted-x",
        &[(LIST, "\nrestricted-x\n")],
        NO_GIT,
    );
    assert_blocked(&run, SANITIZE, "empty entries around one entry");
}

#[test]
fn g16_missing_list_warns_once_unless_the_policy_is_silent() {
    let s = scratch();
    for (family, expected) in [
        (json!({"mode": "pr_gate"}), 1),
        (
            json!({"mode": "pr_gate", "missing_sanitize_list": "warn"}),
            1,
        ),
        (
            json!({"mode": "pr_gate", "missing_sanitize_list": "silent"}),
            0,
        ),
    ] {
        gate_policy(&s.project, family.clone());
        for vars in [&[][..], &[(LIST, "")][..]] {
            let run = job(&s, "gh pr merge 1", vars, GIT_MAY_RUN);
            let context = format!("{family} {vars:?}");
            assert_eq!(run.code, Some(0), "{context}");
            assert_eq!(count(&run, NOLIST), expected, "{context}");
        }
    }
}

#[test]
fn g17_sanitizer_needs_no_external_tool() {
    let s = scratch();
    gated(&s);
    // PATH holds only the recording stand-ins: no `grep`.
    let path = s.bin.display().to_string();
    let run = job_on_path(
        &s,
        "gh pr merge restricted-x",
        &[(LIST, "restricted-x")],
        &path,
        NO_GIT,
    );
    assert_blocked(&run, SANITIZE, "PATH without grep");
}

#[test]
fn g18_without_manifest_no_consistency_command_runs() {
    let s = scratch();
    gated(&s);
    let mark = s.home.join("ran");
    let command = touch(&mark);
    let run = job(&s, "gh pr merge 1", &[(OVERRIDE, &command)], GIT_MAY_RUN);
    assert_eq!(run.code, Some(0));
    assert!(!mark.exists(), "consistency command ran without a manifest");
    manifest(&s);
    assert_eq!(
        job(&s, "gh pr merge 1", &[(OVERRIDE, &command)], GIT_MAY_RUN).code,
        Some(0)
    );
    assert!(mark.exists(), "override did not run with a manifest");
}

#[test]
fn g19_override_runs_in_the_project_root() {
    let s = scratch();
    gated(&s);
    manifest(&s);
    let mark = s.home.join("pwd");
    let command = format!("pwd -P > '{}'", mark.display());
    let run = job(&s, "gh pr merge 1", &[(OVERRIDE, &command)], GIT_MAY_RUN);
    assert_eq!(run.code, Some(0));
    let root = fs::canonicalize(&s.project).unwrap();
    assert_eq!(
        fs::read_to_string(&mark).unwrap().trim_end(),
        root.to_str().unwrap()
    );
}

#[test]
fn g20_consistency_failure_blocks_last() {
    let s = scratch();
    gated(&s);
    manifest(&s);
    // `run` asserts the `git` stand-in left no marker.
    let run = job(&s, "gh pr merge 1", &[(OVERRIDE, "exit 3")], NO_GIT);
    assert_eq!(run.code, Some(2));
    assert_eq!(run.stdout, b"");
    assert_eq!(lines(&run).last(), Some(&CONSISTENCY));
    assert_eq!(count(&run, CONSISTENCY), 1);
}

#[test]
fn g22_consistency_output_never_reaches_the_job_streams() {
    let s = scratch();
    gated(&s);
    manifest(&s);
    let mark = s.home.join("ran");
    let command = format!(
        "echo out-text-22; echo err-text-22 >&2; {}; exit 0",
        touch(&mark)
    );
    let run = job(&s, "gh pr merge 1", &[(OVERRIDE, &command)], GIT_MAY_RUN);
    assert_eq!(run.code, Some(0));
    assert!(mark.exists(), "override did not run");
    for stream in [&run.stdout, &run.stderr] {
        assert!(!contains(stream, "text-22"), "{stream:?}");
    }
}

#[test]
fn g23_manifest_link_to_a_regular_file_counts() {
    let s = scratch();
    gated(&s);
    let target = s.home.join("real-manifest.json");
    fs::write(&target, "{}").unwrap();
    fs::create_dir_all(s.project.join("config")).unwrap();
    std::os::unix::fs::symlink(&target, s.project.join("config/harness-consistency.json")).unwrap();
    let mark = s.home.join("ran");
    let run = job(
        &s,
        "gh pr merge 1",
        &[(OVERRIDE, &touch(&mark))],
        GIT_MAY_RUN,
    );
    assert_eq!(run.code, Some(0));
    assert!(mark.exists(), "linked manifest did not run the command");
}

#[test]
fn g24_default_command_without_uv_blocks() {
    let s = scratch();
    gated(&s);
    manifest(&s);
    fs::create_dir_all(s.project.join("tools/harness_consistency")).unwrap();
    let no_uv = s.home.join("no-uv");
    fs::create_dir_all(&no_uv).unwrap();
    for name in ["codex", "claude", "git"] {
        std::os::unix::fs::symlink(s.bin.join(name), no_uv.join(name)).unwrap();
    }
    let path = no_uv.display().to_string();
    // An empty override counts as unset: the default command runs.
    for vars in [&[][..], &[(OVERRIDE, "")][..]] {
        let run = job_on_path(&s, "gh pr merge 1", vars, &path, NO_GIT);
        let context = format!("{vars:?}");
        assert_eq!(run.code, Some(2), "{context}");
        assert_eq!(lines(&run).last(), Some(&CONSISTENCY), "{context}");
    }
}

#[test]
fn g25_blocks_never_echo_the_command_or_a_list_entry() {
    let s = scratch();
    gated(&s);
    manifest(&s);
    let cases: [(&str, &[(&str, &str)]); 3] = [
        ("echo \"unterminated gh pr merge cmd-text-25", &[]),
        (
            "gh pr merge cmd-text-25 entry-25",
            &[(LIST, "other-25\nentry-25")],
        ),
        (
            "gh pr merge cmd-text-25",
            &[(LIST, "other-25\nentry-25"), (OVERRIDE, "exit 3")],
        ),
    ];
    for (command, vars) in cases {
        let run = job(&s, command, vars, NO_GIT);
        assert_eq!(run.code, Some(2), "{command}");
        for secret in ["cmd-text-25", "entry-25", "other-25", "exit 3"] {
            assert!(!contains(&run.stderr, secret), "{command}: {secret}");
            assert!(!contains(&run.stdout, secret), "{command}: {secret}");
        }
    }
}

#[test]
fn blank_command_with_a_list_that_would_hit_exits_silently() {
    let s = scratch();
    gated(&s);
    manifest(&s);
    assert_silent(&job(&s, "  \n", &[(LIST, " ")], NO_GIT), "blank command");
}

#[test]
fn hit_only_inside_a_heredoc_body_is_a_silent_miss() {
    let s = scratch();
    gated(&s);
    manifest(&s);
    assert_silent(
        &job(&s, "cat <<EOF\ngh pr merge 1\nEOF\n", &[], NO_GIT),
        "heredoc body",
    );
}

// Rows g26 to g35: the TDD closure advisory (step 5) and the review notice (step 7).

const TDD: &[u8] = b"[merge-gate] advisory: the TDD ledger has open work or could not be read\n";
const REVIEW: &[u8] =
    b"[merge-gate] info: code files differ from origin/main; confirm they were reviewed\n";
/// Closed for `src/a.rs`; the open top-level entry only adds INFO text to a code-0 answer.
const LEDGER_CLOSED: &str = r#"{"changes":[{"id":"done","targets":["src/a.rs"],"categories":{"unit":{"status":"pass"}}}],"legacy":{"status":"open"}}"#;
/// An open entry relevant to `src/a.rs`.
const LEDGER_OPEN: &str = r#"{"changes":[{"id":"open","targets":["src/a.rs"],"categories":{"unit":{"status":"planned"}}}]}"#;

/// PATH whose stand-ins exclude `git`, so the real git answers both the ledger and the diff.
fn real_git_path(s: &Scratch) -> String {
    let dir = s.home.join("no-git");
    if !dir.exists() {
        fs::create_dir_all(&dir).unwrap();
        for name in ["codex", "claude", "uv"] {
            std::os::unix::fs::symlink(s.bin.join(name), dir.join(name)).unwrap();
        }
    }
    format!("{}:/usr/bin:/bin", dir.display())
}

/// Runs the real git in the project with a disposable HOME and a fixed identity.
fn git(s: &Scratch, args: &[&str]) {
    let status = Command::new("/usr/bin/git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(&s.project)
        .env_clear()
        .env("HOME", &s.home)
        .env("PATH", "/usr/bin:/bin")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// Makes the project a repository whose `HEAD` adds `changed` over a base commit; with
/// `origin`, a local `origin/main` ref names the base.
fn repo(s: &Scratch, changed: &[&str], origin: bool) {
    git(s, &["init", "-q"]);
    fs::write(s.project.join("base.txt"), "base\n").unwrap();
    git(s, &["add", "-A"]);
    git(s, &["commit", "-q", "-m", "base"]);
    if origin {
        git(s, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }
    for path in changed {
        let file = s.project.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "x\n").unwrap();
    }
    git(s, &["add", "-A"]);
    git(s, &["commit", "-q", "-m", "change"]);
}

/// Writes `tasks/tdd.json` (uncommitted) and returns the code of `tdd-matrix precommit-merge`
/// and whether its stderr holds INFO text: the premise of the ledger rows.
fn ledger(s: &Scratch, text: &str) -> (Option<i32>, bool) {
    fs::create_dir_all(s.project.join("tasks")).unwrap();
    fs::write(s.project.join("tasks/tdd.json"), text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_project-hooks"))
        .args(["tdd-matrix", "precommit-merge"])
        .arg(&s.project)
        .current_dir(&s.project)
        .env_clear()
        .env("HOME", &s.home)
        .env("PATH", real_git_path(s))
        .output()
        .unwrap();
    (output.status.code(), contains(&output.stderr, "INFO"))
}

fn real_job(s: &Scratch, vars: &[(&str, &str)]) -> Run {
    job_on_path(s, "gh pr merge 1", vars, &real_git_path(s), NO_GIT)
}

/// The whole of stderr is `expected`, in order.
fn stderr_is(run: &Run, expected: &[&[u8]], context: &str) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert_eq!(text(&run.stderr), text(&expected.concat()), "{context}");
}

#[test]
fn g26_closed_ledger_with_info_text_gives_no_tdd_line() {
    let s = scratch();
    gated(&s);
    repo(&s, &["src/a.rs"], true);
    assert_eq!(ledger(&s, LEDGER_CLOSED), (Some(0), true), "premise");
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(0));
    assert_eq!(run.stdout, b"");
    stderr_is(&run, &[NOLIST, REVIEW], "closed ledger");
}

#[test]
fn g27_open_or_missing_ledger_gives_one_tdd_line_and_the_job_continues() {
    let s = scratch();
    gated(&s);
    repo(&s, &["src/a.rs"], true);
    let (code, _) = ledger(&s, LEDGER_OPEN);
    assert_ne!(code, Some(0), "premise");
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(0));
    assert_eq!(run.stdout, b"");
    stderr_is(&run, &[NOLIST, TDD, REVIEW], "open ledger");
    fs::remove_file(s.project.join("tasks/tdd.json")).unwrap();
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(0));
    stderr_is(&run, &[NOLIST, TDD, REVIEW], "no ledger");
    let run = real_job(&s, &[(LIST, "unrelated-x")]);
    assert_eq!(run.code, Some(0));
    stderr_is(&run, &[TDD, REVIEW], "no ledger, list set");
}

#[test]
fn g28_tdd_line_comes_before_the_consistency_block() {
    let s = scratch();
    gated(&s);
    repo(&s, &["src/a.rs"], true);
    ledger(&s, LEDGER_OPEN);
    manifest(&s);
    let run = real_job(&s, &[(OVERRIDE, "exit 1")]);
    assert_eq!(run.code, Some(2));
    assert_eq!(run.stdout, b"");
    stderr_is(&run, &[NOLIST, TDD, CONSISTENCY], "with NOLIST");
    let run = real_job(&s, &[(OVERRIDE, "exit 1"), (LIST, "unrelated-x")]);
    assert_eq!(run.code, Some(2));
    stderr_is(&run, &[TDD, CONSISTENCY], "without NOLIST");
}

#[test]
fn g29_code_file_in_the_range_gives_review_once() {
    let s = scratch();
    gated(&s);
    repo(&s, &["src/a.rs"], true);
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(0));
    assert_eq!(run.stdout, b"");
    stderr_is(&run, &[NOLIST, TDD, REVIEW], "src/a.rs");
}

#[test]
fn g30_many_code_files_give_one_review_line() {
    let s = scratch();
    gated(&s);
    repo(&s, &["a.rs", "b.py", "c.go"], true);
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(0));
    assert_eq!(count(&run, REVIEW), 1);
}

#[test]
fn g31_uppercase_and_inner_suffixes_give_no_review() {
    let s = scratch();
    gated(&s);
    repo(&s, &["A.RS", "notes.rs.txt", "README.md"], true);
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(0));
    assert_eq!(count(&run, REVIEW), 0);
    stderr_is(&run, &[NOLIST, TDD], "no code suffix");
}

#[test]
fn g32_no_repository_or_no_origin_main_gives_no_review() {
    let s = scratch();
    gated(&s);
    let ceiling = s.project.parent().unwrap().display().to_string();
    let vars = [("GIT_CEILING_DIRECTORIES", ceiling.as_str())];
    let run = real_job(&s, &vars);
    assert_eq!(run.code, Some(0), "not a repository");
    assert_eq!(count(&run, REVIEW), 0, "not a repository");
    repo(&s, &["src/a.rs"], false);
    let run = real_job(&s, &vars);
    assert_eq!(run.code, Some(0), "no origin/main");
    assert_eq!(count(&run, REVIEW), 0, "no origin/main");
}

#[test]
fn g33_lines_written_before_a_nonzero_git_exit_still_count() {
    let s = scratch();
    gated(&s);
    let script = format!(
        "#!/bin/sh\nprintf 'x.rs\\n'\n: > '{}'\nexit 1\n",
        s.marks.join("git").display()
    );
    executable::write(s.bin.join("git"), script).unwrap();
    let run = job(&s, "gh pr merge 1", &[], GIT_MAY_RUN);
    assert!(s.marks.join("git").exists(), "git stand-in did not run");
    assert_eq!(run.code, Some(0));
    stderr_is(&run, &[NOLIST, TDD, REVIEW], "git exit 1");
}

#[test]
fn g35_consistency_block_does_not_query_the_diff() {
    let s = scratch();
    gated(&s);
    manifest(&s);
    // The stand-in would list a code file; `run` asserts it left no marker.
    let script = format!(
        "#!/bin/sh\nprintf 'x.rs\\n'\n: > '{}'\nexit 0\n",
        s.marks.join("git").display()
    );
    fs::write(s.bin.join("git"), script).unwrap();
    let run = job(&s, "gh pr merge 1", &[(OVERRIDE, "exit 1")], NO_GIT);
    assert_eq!(run.code, Some(2));
    stderr_is(&run, &[NOLIST, TDD, CONSISTENCY], "consistency block");
}

#[test]
fn sanitizer_block_comes_before_the_ledger_reads_git() {
    let s = scratch();
    gated(&s);
    // A loadable ledger makes the matrix query git; the `git` stand-in must stay unused.
    fs::create_dir_all(s.project.join("tasks")).unwrap();
    fs::write(s.project.join("tasks/tdd.json"), LEDGER_OPEN).unwrap();
    let run = job(
        &s,
        "gh pr merge restricted-x",
        &[(LIST, "restricted-x")],
        NO_GIT,
    );
    assert_blocked(&run, SANITIZE, "list hit with a ledger");
}

/// The project with one record per document: what `mir check docs` reads.
fn documents(s: &Scratch, instruction: &str) {
    fs::create_dir_all(s.project.join("docs")).unwrap();
    fs::write(s.project.join("docs/plan.md"), "# Plan\n").unwrap();
    fs::write(s.project.join("CLAUDE.md"), instruction).unwrap();
}

const DOCUMENTS: &[u8] =
    b"[merge-gate] blocked: the document check has findings (1); `mir check docs` lists them\n";

#[test]
fn without_the_copied_checker_the_gate_checks_the_documents() {
    let s = scratch();
    gated(&s);
    repo(&s, &["src/a.rs"], true);
    documents(&s, "Read `docs/plan.md`.\n");
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(0));
    stderr_is(&run, &[NOLIST, TDD, REVIEW], "nothing to find");
    documents(&s, "Read `docs/gone.md`.\n");
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(2));
    assert_eq!(run.stdout, b"");
    stderr_is(&run, &[NOLIST, TDD, DOCUMENTS], "a path that is not there");
    // The settings of the old checker may stay behind without it.
    manifest(&s);
    let run = real_job(&s, &[]);
    assert_eq!(run.code, Some(2));
    stderr_is(
        &run,
        &[NOLIST, TDD, DOCUMENTS],
        "settings without a checker",
    );
    // A checker that is named decides alone, as before. g24 has the one that is there.
    let run = real_job(&s, &[(OVERRIDE, "exit 0")]);
    assert_eq!(run.code, Some(0));
    stderr_is(&run, &[NOLIST, TDD, REVIEW], "a named checker");
}

#[test]
fn documents_that_cannot_be_checked_block_the_merge() {
    let s = scratch();
    gated(&s);
    documents(&s, "Read `docs/plan.md`.\n");
    // The `git` stand-in answers nothing and exits 97.
    let run = job(&s, "gh pr merge 1", &[], GIT_MAY_RUN);
    assert_eq!(run.code, Some(2));
    let line = b"[merge-gate] blocked: the documents could not be checked: Git does not list the files of this directory\n";
    stderr_is(&run, &[NOLIST, TDD, line], "no list of files");
}
