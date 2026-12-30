//! `project-hooks plugin closing-check`: once, at the end of work that changed many files. Real
//! repositories and the built program; every silent case stands beside one that answers.
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, SystemTime},
};

#[path = "support/account_home.rs"]
mod account_home;
#[path = "support/executable.rs"]
mod executable;
use account_home::AccountHome;

const ALL: &str = r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
const FOLDER: &str = ".mir/runtime/closing-check";
/// Long before any session of a test.
const OLD: &str = "2001-02-03T04:05:06Z";

struct Repo {
    _temp: tempfile::TempDir,
    root: PathBuf,
    account: AccountHome,
}

fn git_at(root: &Path, date: Option<&str>, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .args(["-c", "user.name=A", "-c", "user.email=a@example.invalid"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath="])
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if let Some(date) = date {
        command
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Writes `count` files below `folder` and gives their paths.
fn write_many(root: &Path, folder: &str, count: usize) -> Vec<String> {
    let paths: Vec<_> = (0..count)
        .map(|n| format!("{folder}/file-{n:04}.txt"))
        .collect();
    for path in &paths {
        write(root, path, path);
    }
    paths
}

fn commit(root: &Path, date: Option<&str>) {
    git_at(root, None, &["add", "-A"]);
    git_at(root, date, &["commit", "-q", "-m", "work"]);
}

impl Repo {
    /// A repository with one old commit that opted in.
    fn new() -> Self {
        Self::declared(Some(ALL))
    }

    fn declared(declaration: Option<&str>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("repo");
        fs::create_dir(&root).unwrap();
        git_at(&root, None, &["init", "-q", "-b", "main"]);
        write(&root, ".gitignore", ".mir/\nignored/\n");
        if let Some(declaration) = declaration {
            write(&root, "harness/project-hooks.json", declaration);
        }
        commit(&root, Some(OLD));
        Self {
            _temp: temp,
            root,
            account: AccountHome::new(),
        }
    }

    fn policy(&self, family: Value) {
        let policy = json!({"schema_version": 1, "closing_check": family});
        write(
            &self.root,
            "harness/project-policy.json",
            &policy.to_string(),
        );
    }

    fn run_in(&self, root: &Path, job: &str, input: &Value) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_project-hooks"));
        command
            .args(["plugin", job])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root.join("no-home"))
            .env("CLAUDE_PROJECT_DIR", root)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = self
            .account
            .apply_to_child_only(&mut command)
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        // A job that is not served may end without reading.
        let _ = pipe.write_all(input.to_string().as_bytes());
        drop(pipe);
        child.wait_with_output().unwrap()
    }

    fn prompt_in(&self, root: &Path, session: &str) {
        let input = json!({"session_id": session, "hook_event_name": "UserPromptSubmit",
            "cwd": root, "prompt": "do it"});
        let output = self.run_in(root, "prompt-submit", &input);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    }

    fn prompt(&self, session: &str) {
        self.prompt_in(&self.root, session);
    }

    /// What the job says at the end of a turn: nothing, or its one JSON object.
    fn answer_in(&self, root: &Path, input: &Value) -> Option<Value> {
        let output = self.run_in(root, "closing-check", input);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        (!text.is_empty()).then(|| serde_json::from_str(&text).unwrap())
    }

    fn stop(&self, session: &str) -> Option<Value> {
        self.answer_in(&self.root, &claude(session))
    }

    fn assert_silent(&self, session: &str, label: &str) {
        assert_eq!(self.stop(session), None, "{label}");
    }

    /// The job goes on once and names this number of files.
    fn assert_fires(&self, session: &str, files: usize, label: &str) -> String {
        reason(self.stop(session), files, label)
    }
}

fn reason(answer: Option<Value>, files: usize, label: &str) -> String {
    let answer = answer.unwrap_or_else(|| panic!("{label}: silent"));
    assert_eq!(answer.as_object().unwrap().len(), 2, "{label}: {answer}");
    assert_eq!(answer["decision"], "block", "{label}");
    let reason = answer["reason"].as_str().unwrap().to_owned();
    let plural = if files == 1 { "" } else { "s" };
    let start = format!("[mir closing check] {files} file{plural} changed ");
    assert!(reason.starts_with(&start), "{label}: {reason}");
    assert!(reason.chars().count() < 1500, "{label}: {reason}");
    reason
}

/// The Stop input as Claude Code documents it.
fn claude(session: &str) -> Value {
    json!({
        "session_id": session, "transcript_path": "/nowhere/session.jsonl", "cwd": "/nowhere",
        "permission_mode": "default", "hook_event_name": "Stop", "stop_hook_active": false,
        "last_assistant_message": "Done.", "background_tasks": [], "session_crons": []
    })
}

/// The Stop input as Codex documents it.
fn codex(session: &str) -> Value {
    json!({
        "session_id": session, "turn_id": "turn-1", "transcript_path": null, "cwd": "/nowhere",
        "hook_event_name": "Stop", "model": "some-model", "permission_mode": "default",
        "stop_hook_active": false, "last_assistant_message": null
    })
}

#[test]
fn a_question_and_nine_files_are_silent_and_ten_go_on_once() {
    let repo = Repo::new();
    repo.prompt("s");
    repo.assert_silent("s", "a question");
    write_many(&repo.root, "src", 9);
    repo.assert_silent("s", "nine files");
    // Work over several prompts counts together: a later prompt keeps the state of the first.
    repo.prompt("s");
    write(&repo.root, "ignored/other.txt", "Git ignores it");
    write(&repo.root, ".mir/note.txt", "the folder of the harness");
    repo.assert_silent("s", "ignored files");
    // A deletion is a change, too.
    fs::remove_file(repo.root.join(".gitignore")).unwrap();
    fs::remove_dir_all(repo.root.join("ignored")).unwrap();
    let reason = repo.assert_fires("s", 10, "ten files");
    assert!(reason.contains("`.gitignore`") && reason.contains("`src/file-0008.txt`"));
    assert!(!reason.contains(".mir/note.txt"), "{reason}");
    repo.assert_silent("s", "the second stop");
    repo.prompt("s");
    repo.assert_silent("s", "a question after it");

    write_many(&repo.root, "more", 9);
    repo.assert_silent("s", "nine more files");
    write(&repo.root, "more/tenth.txt", "");
    let reason = repo.assert_fires("s", 10, "ten more files");
    assert!(!reason.contains("src/file"), "{reason}");
}

#[test]
fn the_payload_of_codex_is_read_as_well() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 9);
    assert_eq!(repo.answer_in(&repo.root, &codex("s")), None);
    write(&repo.root, "tenth.txt", "");
    reason(repo.answer_in(&repo.root, &codex("s")), 10, "Codex");
}

#[test]
fn committed_work_counts_and_the_commit_of_checked_files_does_not() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "first", 5);
    commit(&repo.root, None);
    write_many(&repo.root, "second", 4);
    commit(&repo.root, None);
    repo.assert_silent("s", "nine committed files");
    write(&repo.root, "tenth.txt", "not committed");
    repo.assert_fires("s", 10, "nine committed files and a new one");
    commit(&repo.root, None);
    repo.assert_silent("s", "the tenth file is committed as it was");

    write_many(&repo.root, "third", 12);
    repo.assert_fires("s", 12, "twelve new files");
    commit(&repo.root, None);
    repo.assert_silent("s", "they are committed as they were");
    write(&repo.root, "tenth.txt", "a repair");
    git_at(&repo.root, None, &["add", "-A"]);
    git_at(
        &repo.root,
        None,
        &["commit", "-q", "--amend", "-m", "again"],
    );
    repo.assert_silent("s", "the commit is replaced with one repair in it");
}

#[test]
fn a_change_that_is_taken_back_does_not_count() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 12);
    commit(&repo.root, None);
    git_at(&repo.root, None, &["revert", "--no-edit", "HEAD"]);
    repo.assert_silent("s", "nothing is left of the change");
    write_many(&repo.root, "other", 10);
    repo.assert_fires("s", 10, "what stays");
}

#[test]
fn a_repository_without_a_commit_counts_its_first_ones() {
    let repo = Repo::new();
    let root = repo.root.with_file_name("unborn");
    fs::create_dir(&root).unwrap();
    git_at(&root, None, &["init", "-q", "-b", "main"]);
    write(&root, "harness/project-hooks.json", ALL);
    repo.prompt_in(&root, "s");
    write_many(&root, "src", 9);
    assert_eq!(repo.answer_in(&root, &claude("s")), None);
    // The declaration was there before, so its commit is no change.
    commit(&root, None);
    assert_eq!(repo.answer_in(&root, &claude("s")), None);
    write(&root, "tenth.txt", "");
    commit(&root, None);
    reason(repo.answer_in(&root, &claude("s")), 10, "the first commits");
}

#[test]
fn a_pull_is_no_work() {
    let repo = Repo::new();
    let other = repo.root.with_file_name("other");
    let (here, there) = (repo.root.to_str().unwrap(), other.to_str().unwrap());
    git_at(&repo.root, None, &["clone", "-q", here, there]);
    write_many(&other, "theirs", 12);
    commit(&other, Some(OLD));

    repo.prompt("s");
    git_at(&repo.root, None, &["pull", "-q", there, "main"]);
    assert!(repo.root.join("theirs/file-0011.txt").exists());
    repo.assert_silent("s", "a pull that moves the branch");

    // With work of its own the pull ends in a merge commit of today.
    write_many(&repo.root, "ours", 9);
    commit(&repo.root, None);
    write_many(&other, "theirs again", 12);
    commit(&other, Some(OLD));
    let pull = ["pull", "-q", "--no-rebase", "--no-edit", there, "main"];
    git_at(&repo.root, None, &pull);
    let parents = git_at(&repo.root, None, &["log", "-1", "--format=%P"]);
    assert_eq!(parents.split(' ').count(), 2);
    repo.assert_silent("s", "nine files of its own and a merge");
    write(&repo.root, "tenth.txt", "");
    let reason = repo.assert_fires("s", 10, "ten files of its own");
    assert!(!reason.contains("theirs"), "{reason}");

    // The date decides: the same commit made after the start counts.
    write_many(&other, "late", 12);
    commit(&other, Some("2099-01-01T00:00:00Z"));
    git_at(&repo.root, None, &pull);
    repo.assert_fires("s", 12, "commits of after the start");
}

#[test]
fn what_was_dirty_before_counts_only_when_it_changes_again() {
    let repo = Repo::new();
    let mut paths = write_many(&repo.root, "tracked", 6);
    commit(&repo.root, Some(OLD));
    for path in &paths {
        write(&repo.root, path, "edited before the session");
    }
    paths.extend(write_many(&repo.root, "untracked", 6));
    repo.prompt("s");
    repo.assert_silent("s", "twelve dirty files of before");
    write_many(&repo.root, "new", 9);
    repo.assert_silent("s", "nine files of the session");
    // The size alone shows it, whatever the clock of the volume says.
    write(&repo.root, &paths[7], "changed again, with another length");
    let reason = repo.assert_fires("s", 10, "one of them changed");
    assert!(reason.contains("`untracked/file-0001.txt`"), "{reason}");
    assert!(!reason.contains("tracked/file-0005.txt"), "{reason}");
    // The same length, another time.
    for path in &paths[..10] {
        let file = fs::File::options()
            .write(true)
            .open(repo.root.join(path))
            .unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(981_173_106))
            .unwrap();
    }
    repo.assert_fires("s", 10, "the time shows it");
}

#[test]
fn it_never_goes_on_twice_and_not_beside_running_work() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 12);
    let with = |key: &str, value: Value| {
        let mut input = claude("s");
        input[key] = value;
        input
    };
    let task = json!([{"id": "t", "type": "shell", "status": "running", "description": "build"}]);
    for (label, input) in [
        ("already continued", with("stop_hook_active", json!(true))),
        (
            "no word about a continuation",
            with("stop_hook_active", Value::Null),
        ),
        ("a task in the background", with("background_tasks", task)),
        ("no session", with("session_id", Value::Null)),
        ("an empty session", with("session_id", json!(""))),
        ("another session", with("session_id", json!("unknown"))),
        ("not an object", json!([])),
    ] {
        assert_eq!(repo.answer_in(&repo.root, &input), None, "{label}");
    }
    repo.assert_fires("s", 12, "the control");
}

#[test]
fn a_merge_or_a_rebase_in_progress_is_not_the_end() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 12);
    let head = git_at(&repo.root, None, &["rev-parse", "HEAD"]);
    for marker in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
        let marker = repo.root.join(".git").join(marker);
        fs::write(&marker, format!("{head}\n")).unwrap();
        repo.assert_silent("s", &marker.display().to_string());
        fs::remove_file(marker).unwrap();
    }
    for marker in ["rebase-merge", "rebase-apply"] {
        let marker = repo.root.join(".git").join(marker);
        fs::create_dir(&marker).unwrap();
        repo.assert_silent("s", &marker.display().to_string());
        fs::remove_dir(marker).unwrap();
    }
    repo.assert_fires("s", 12, "the control");
}

#[test]
fn a_linked_work_tree_has_its_own_state() {
    let repo = Repo::new();
    let linked = repo.root.with_file_name("linked");
    let add = ["worktree", "add", "-q", linked.to_str().unwrap()];
    git_at(&repo.root, None, &add);
    repo.prompt_in(&linked, "s");
    write_many(&linked, "src", 12);
    let folder = PathBuf::from(git_at(&linked, None, &["rev-parse", "--absolute-git-dir"]));
    assert_ne!(folder, linked.join(".git"));
    fs::create_dir(folder.join("rebase-merge")).unwrap();
    assert_eq!(repo.answer_in(&linked, &claude("s")), None, "a rebase");
    fs::remove_dir(folder.join("rebase-merge")).unwrap();
    reason(repo.answer_in(&linked, &claude("s")), 12, "a linked tree");
    assert!(!repo.root.join(FOLDER).exists());
}

#[test]
fn each_mode_does_what_it_says() {
    let repo = Repo::new();
    // `off` stores nothing; from the next prompt on another mode works.
    repo.policy(json!({"mode": "off"}));
    commit(&repo.root, Some(OLD));
    repo.prompt("s");
    assert!(!repo.root.join(".mir").exists());
    repo.policy(json!({"mode": "continue"}));
    commit(&repo.root, Some(OLD));
    repo.prompt("s");
    write_many(&repo.root, "src", 11);
    repo.policy(json!({"mode": "off"}));
    repo.assert_silent("s", "off");

    repo.policy(json!({"mode": "notice"}));
    let answer = repo.stop("s").unwrap();
    assert_eq!(answer.as_object().unwrap().len(), 1, "{answer}");
    let message = answer["systemMessage"].as_str().unwrap();
    assert!(
        message.starts_with("[mir closing check] 12 files changed "),
        "{message}"
    );
    assert!(message.contains("`src/file-0000.txt`"), "{message}");
    repo.assert_silent("s", "a notice comes once as well");

    write_many(&repo.root, "more", 9);
    repo.policy(json!({"mode": "continue", "files": 10}));
    repo.assert_fires("s", 10, "continue");
}

#[test]
fn the_project_stands_above_the_account_and_the_account_above_the_release() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 3);
    repo.assert_silent("s", "the default of the release");
    repo.account
        .set(Some(r#"{"closing_check":{"mode":"off","files":3}}"#));
    repo.assert_silent("s", "the mode of the account");
    // Each value comes from the uppermost layer that has it.
    repo.policy(json!({"mode": "continue"}));
    repo.assert_fires("s", 4, "the project's mode with the number of the account");
    write_many(&repo.root, "more", 3);
    repo.policy(json!({"mode": "continue", "files": 5}));
    repo.assert_silent("s", "the number of the project");
    repo.policy(json!({"files": 4}));
    repo.assert_silent("s", "the number of the project with the account's mode");
    // A member that a later release may add, and a file of before this member.
    repo.account.set(Some(
        r#"{"closing_check":{"files":4,"later":true},"other":1}"#,
    ));
    repo.policy(json!({}));
    repo.assert_fires("s", 4, "the number of the account");
    repo.account
        .set(Some(r#"{"delegation":{"mode":"select"}}"#));
    write_many(&repo.root, "last", 9);
    repo.assert_silent("s", "an older account file: nine files");
    write(&repo.root, "last/tenth.txt", "");
    repo.assert_fires("s", 10, "an older account file: ten files");
}

#[test]
fn an_invalid_account_member_is_named_and_the_release_decides() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 10);
    for (text, reason) in [
        (r#"{"closing_check":{"files":0}}"#, "invalid files"),
        (r#"{"closing_check":{"mode":"on"}}"#, "invalid mode"),
        (r#"{"closing_check":7}"#, "closing_check must be an object"),
        ("{", "invalid JSON object"),
    ] {
        repo.account.set(Some(text));
        let output = repo.run_in(&repo.root, "closing-check", &claude("s"));
        let stderr = String::from_utf8(output.stderr).unwrap();
        let file = repo.account.file();
        let expected = format!(
            "[mir closing check] {} (closing_check): {reason}\n",
            file.display()
        );
        assert_eq!(stderr, expected, "{text}");
        assert_eq!(output.status.code(), Some(0));
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer["decision"], "block", "{text}");
        for path in write_many(&repo.root, "src", 10) {
            write(&repo.root, &path, text);
        }
    }
}

#[test]
fn an_invalid_policy_declines_as_the_other_jobs_do() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 12);
    let state = fs::read_dir(repo.root.join(FOLDER)).unwrap().count();
    for (family, reason) in [
        (json!({"mode": "on"}), "invalid mode"),
        (json!({"files": "10"}), "invalid files"),
        (json!({"files": 0}), "invalid files"),
        (json!({"files": 10001}), "invalid files"),
        (json!({"files": 1.5}), "invalid files"),
        (json!({"file": 10}), "unknown key"),
    ] {
        repo.policy(family.clone());
        let expected = json!({"continue": true,
            "systemMessage": format!("harness/project-policy.json (closing_check): {reason}")});
        assert_eq!(repo.stop("s"), Some(expected), "{family}");
        // Without a usable policy the first prompt of a session stores nothing.
        repo.prompt("later");
        let now = fs::read_dir(repo.root.join(FOLDER)).unwrap().count();
        assert_eq!(now, state, "{family}");
    }
    repo.policy(json!({"files": 10000}));
    repo.assert_silent("s", "the largest number");
    repo.policy(json!({"files": 1}));
    repo.assert_fires("s", 13, "the smallest number");
}

#[test]
fn only_a_declaration_that_serves_the_job_gives_it_an_effect() {
    let except = |jobs: &str| ALL.replace("[]", &format!("[{jobs}]"));
    let without = except(r#""closing-check""#);
    for (label, declaration) in [
        ("no declaration", None),
        ("an exception", Some(without.as_str())),
        (
            "a list without it",
            Some(
                r#"{"schema_version":4,"delivery":"plugin","jobs":["prompt-submit"],"except":[]}"#,
            ),
        ),
        ("not usable", Some(r#"{"delivery":"plugin"}"#)),
    ] {
        let repo = Repo::declared(declaration);
        repo.prompt("s");
        write_many(&repo.root, "src", 12);
        repo.assert_silent("s", label);
        assert!(!repo.root.join(".mir").exists(), "{label}");
    }
    // The state of the start does not depend on the prompt job beside it.
    for declaration in [
        except(r#""prompt-submit""#),
        r#"{"schema_version":4,"delivery":"plugin","jobs":["closing-check"],"except":[]}"#.into(),
    ] {
        let repo = Repo::declared(Some(&declaration));
        repo.prompt("s");
        write_many(&repo.root, "src", 12);
        repo.assert_fires("s", 12, &declaration);
    }
}

#[test]
fn a_folder_that_is_no_git_root_has_no_check() {
    let repo = Repo::new();
    let below = repo.root.join("part");
    let outside = repo.root.with_file_name("outside");
    for root in [&below, &outside] {
        write(root, "harness/project-hooks.json", ALL);
        repo.prompt_in(root, "s");
        write_many(root, "src", 12);
        assert_eq!(repo.answer_in(root, &claude("s")), None, "{root:?}");
        assert!(!root.join(".mir").exists());
    }
    repo.prompt("s");
    write_many(&repo.root, "src", 10);
    repo.assert_fires("s", 10, "the root itself");
}

#[test]
fn a_link_in_the_way_of_the_state_is_not_followed() {
    for link in [".mir", ".mir/runtime", FOLDER] {
        let repo = Repo::new();
        let elsewhere = repo.root.with_file_name("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let place = repo.root.join(link);
        fs::create_dir_all(place.parent().unwrap()).unwrap();
        symlink(&elsewhere, &place).unwrap();
        repo.prompt("s");
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0, "{link}");
        // The same state behind a real folder answers; the link makes it silent.
        fs::remove_file(&place).unwrap();
        repo.prompt("s");
        write_many(&repo.root, "src", 12);
        fs::remove_dir(&elsewhere).unwrap();
        fs::rename(&place, &elsewhere).unwrap();
        symlink(&elsewhere, &place).unwrap();
        repo.assert_silent("s", link);
        fs::remove_file(&place).unwrap();
        fs::rename(&elsewhere, &place).unwrap();
        repo.assert_fires("s", 12, link);
    }
}

#[test]
fn nothing_is_said_when_the_new_state_cannot_be_stored() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 12);
    let folder = repo.root.join(FOLDER);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    // The superuser writes anywhere, so there is nothing to see for it.
    let refused = fs::write(folder.join("probe"), "").is_err();
    let answer = repo.stop("s");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    if refused {
        assert_eq!(answer, None);
        repo.assert_fires("s", 12, "the folder can be written again");
    }
}

#[test]
fn two_sessions_in_one_checkout_have_a_state_each() {
    let repo = Repo::new();
    repo.prompt("one");
    write_many(&repo.root, "one", 6);
    repo.prompt("two");
    write_many(&repo.root, "two", 6);
    // The files do not say who changed them: the first session sees all since its start.
    repo.assert_silent("two", "six files since the start of the second");
    repo.assert_fires("one", 12, "twelve since the start of the first");
    write_many(&repo.root, "last", 4);
    repo.assert_silent("one", "four files since its check");
    repo.assert_fires("two", 10, "the check of the first is not its own");
}

#[test]
fn old_states_leave_with_the_first_prompt_of_a_session() {
    let repo = Repo::new();
    repo.prompt("old");
    repo.prompt("recent");
    let folder = repo.root.join(FOLDER);
    let aged = |days: u64| {
        let file = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .max_by_key(|path| fs::metadata(path).unwrap().modified().unwrap())
            .unwrap();
        let time = SystemTime::now() - Duration::from_secs(days * 86400);
        let options = fs::File::options().write(true).open(&file).unwrap();
        options.set_modified(time).unwrap();
        file
    };
    let (first, second) = (aged(9), aged(5));
    assert_ne!(first, second);
    repo.prompt("new");
    assert!(!first.exists(), "nine days");
    assert!(second.exists(), "five days");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
}

#[test]
fn unusual_paths_and_thousands_of_them_keep_the_text_short() {
    let repo = Repo::new();
    repo.prompt("s");
    for n in 0..9 {
        write(&repo.root, &format!("a b/dépôt {n} \u{4e2d}.txt"), "");
    }
    repo.assert_silent("s", "nine");
    write(&repo.root, "a b/line\nbreak`.txt", "");
    let reason = repo.assert_fires("s", 10, "spaces, a line end and letters of any script");
    assert!(
        reason.contains("`a b/dépôt 0 \u{4e2d}.txt`, `a b/dépôt 1"),
        "{reason}"
    );
    // A file name cannot write a line of its own or end the quotation.
    assert!(
        reason.contains("`a b/line\u{fffd}break\u{fffd}.txt`"),
        "{reason}"
    );

    let long = "\u{4e2d}".repeat(70);
    write_many(&repo.root, &format!("{long}/{long}"), 2500);
    let reason = repo.assert_fires("s", 2500, "long paths");
    assert!(reason.contains(" more."), "{reason}");
    write_many(&repo.root, "z", 25);
    let reason = repo.assert_fires("s", 25, "short paths");
    assert_eq!(reason.matches("`z/file-").count(), 20, "{reason}");
    assert!(reason.contains(" and 5 more."), "{reason}");
}

#[test]
fn records_of_the_stop_job_do_not_count() {
    let repo = Repo::new();
    let policy = r#"{"schema_version":1,"stop_audit":{"stop_directory":"audit/stop","stop_failure_directory":"audit/failed"}}"#;
    write(&repo.root, "harness/project-policy.json", policy);
    repo.prompt("s");
    write_many(&repo.root, "audit/stop", 12);
    write_many(&repo.root, "audit/failed", 12);
    write_many(&repo.root, "tasks/sessions", 12);
    write_many(&repo.root, "audit/stopped", 9);
    repo.assert_silent("s", "nine files beside the records");
    write(&repo.root, "audit/tenth.txt", "");
    repo.assert_fires("s", 10, "ten files beside the records");
}

#[test]
fn the_text_carries_the_document_check() {
    let repo = Repo::new();
    repo.prompt("s");
    write_many(&repo.root, "src", 9);
    write(
        &repo.root,
        "README.md",
        "# A\n\nSee [the guide](docs/gone.md).\n",
    );
    let reason = repo.assert_fires("s", 10, "a missing path");
    assert!(
        reason.contains("`mir check docs` has 1 finding: README.md:3: missing path: "),
        "{reason}"
    );
    write(&repo.root, "README.md", "# A\n");
    write_many(&repo.root, "more", 9);
    let reason = repo.assert_fires("s", 10, "repaired");
    assert!(
        reason.contains("`mir check docs` has no findings."),
        "{reason}"
    );
}

#[test]
fn settings_of_the_repository_start_no_program() {
    let repo = Repo::new();
    let marker = repo.root.with_file_name("started");
    let program = repo.root.with_file_name("program");
    let text = format!("#!/bin/sh\necho x >> '{}'\ncat\n", marker.display());
    executable::write(&program, text).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    write(&repo.root, ".gitattributes", "*.bin filter=own\n");
    write(&repo.root, "a.bin", "text");
    commit(&repo.root, Some(OLD));
    // Git hands these values to a shell.
    let program = format!("'{}'", program.display());
    for (key, value) in [
        ("core.fsmonitor", &*program),
        ("filter.own.clean", &program),
        ("filter.own.process", &program),
        ("filter.own.required", "true"),
    ] {
        git_at(&repo.root, None, &["config", key, value]);
    }
    // The same content with another time: Git compares the content.
    let file = fs::File::options()
        .write(true)
        .open(repo.root.join("a.bin"))
        .unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(981_173_106))
        .unwrap();
    repo.prompt("s");
    write_many(&repo.root, "src", 5);
    let off = [
        "core.fsmonitor=false",
        "filter.own.clean=",
        "filter.own.process=",
        "filter.own.required=false",
    ];
    let off: Vec<_> = off.iter().flat_map(|value| ["-c", value]).collect();
    for words in [&["add", "src"][..], &["commit", "-q", "-m", "work"]] {
        git_at(&repo.root, None, &[&off[..], words].concat());
    }
    write_many(&repo.root, "more", 5);
    let _ = fs::remove_file(&marker);
    repo.assert_fires("s", 10, "five committed and five new files");
    assert!(!marker.exists(), "a program of the repository ran");
    // The control: a plain Git command does start it.
    let status = Command::new("git")
        .args(["status", "--short"])
        .current_dir(&repo.root)
        .output();
    assert!(status.is_ok() && marker.exists());
}
