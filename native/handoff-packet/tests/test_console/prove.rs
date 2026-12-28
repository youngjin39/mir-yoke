//! `mir test prove`: a fake tool is green while `src/price.txt` holds its text.
use super::run::{Case, cases, executable, merge, mode, names, reply, signal, stream, wait_for};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};

const TEXT: &str = "one\ntwo\nthree\n";
/// As long as the text: Python's cache would take one for the other in the same second.
const BROKEN: &str = "one\nowt\nthree\n";
const PATCH: &str =
    "--- a/src/price.txt\n+++ b/src/price.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+owt\n three\n";
const GREEN: &str = "2 passed in 0.01s\n";
const RED: &str = "=== short test summary info ===\nFAILED tests/a.py::b - no\n1 failed in 0.01s\n";
const PRICE: &str = "src/price.txt";

fn proofs() -> Value {
    serde_json::from_str(include_str!("../fixtures/test_console/prove.json")).unwrap()
}

fn project(adapter: &str) -> Case {
    let case = Case::new(adapter);
    fs::create_dir(case.root.join("src")).unwrap();
    fs::write(case.root.join(PRICE), TEXT).unwrap();
    fs::set_permissions(case.root.join(PRICE), fs::Permissions::from_mode(0o640)).unwrap();
    // A link, because the caller's PATH holds only the fake tools.
    symlink("/usr/bin/git", case.root.join("scripts/git")).unwrap();
    let report = |name: &str| cases()["reports"][name].as_str().unwrap().to_owned();
    match adapter {
        "cargo" => case.tool(&report("cargo-one"), "", "exit 0"),
        "unittest" => case.tool("", &report("unittest-good"), "exit 0"),
        "flutter" => case.tool(&report("flutter-good"), "", "exit 0"),
        _ => case.tool(GREEN, "", "exit 0"),
    }
    broken(&case, RED, "", "exit 1");
    case
}

/// What the tool does while the product is broken. It keeps the broken product in `../seen`.
fn broken(case: &Case, out: &str, err: &str, end: &str) {
    fs::write(case.at("text"), TEXT).unwrap();
    fs::write(case.at("broken-out"), out).unwrap();
    fs::write(case.at("broken-err"), err).unwrap();
    let green = fs::read_to_string(case.root.join("scripts/tool")).unwrap();
    let green = green.split("# broken\n").last().unwrap();
    let green = green.trim_start_matches("#!/bin/sh\n");
    let script = format!(
        "#!/bin/sh\necho start >> ../starts\n\
         if ! /usr/bin/cmp -s src/price.txt ../text; then\n\
         /bin/cp -Rp src ../seen\n/bin/cat ../broken-out\n/bin/cat ../broken-err >&2\n{end}\nexit\nfi\n\
         # broken\n{green}"
    );
    for name in ["pytest", "cargo", "python3", "flutter", "tool"] {
        executable::write(case.root.join("scripts").join(name), &script).unwrap();
    }
}

fn request(case: &Case, broken: &Value) -> Value {
    let mut request = case.request();
    request["kind"] = json!("prove");
    request["break"] = broken.clone();
    request
}

fn prove(case: &Case, code: i32) -> Value {
    let request = request(case, &json!({"patch":PATCH}));
    case.call("prove", &request, code)
}

fn starts(case: &Case) -> usize {
    fs::read_to_string(case.at("starts")).map_or(0, |text| text.lines().count())
}

fn states(files: &Value) -> Vec<&str> {
    let files = files.as_array().unwrap().iter();
    files.map(|file| file["state"].as_str().unwrap()).collect()
}

/// The product is back and neither the project nor the record holds anything of the break.
fn whole(case: &Case, name: &str) {
    let file = case.root.join(PRICE);
    assert_eq!(fs::read_to_string(&file).unwrap(), TEXT, "{name}");
    assert_eq!(mode(&file), 0o640, "{name}");
    let left = names(&case.root.join("src"));
    assert!(!left.iter().any(|n| n.starts_with('.')), "{name}: {left:?}");
    let runs = case.runs();
    // An emptied temporary folder has none.
    let ids = if runs.exists() {
        names(&runs)
    } else {
        BTreeSet::new()
    };
    for run in ids {
        let files = names(&runs.join(run));
        let expected = ["result.json", "stderr.log", "stdout.log"].map(str::to_owned);
        assert_eq!(files, expected.into(), "{name}");
    }
    assert_eq!(kept(case), None, "{name}");
}

/// The directory of a `prove` that holds saved bytes on the storage of the project.
fn kept(case: &Case) -> Option<PathBuf> {
    let folder = |dir: &Path| {
        let link = fs::read_to_string(dir.join(".git")).ok();
        let link = link.and_then(|text| Some(text.strip_prefix("gitdir: ")?.trim().into()));
        link.unwrap_or_else(|| dir.join(".git"))
    };
    let above = case.root.parent().unwrap();
    let places = [
        case.root.join(".mir/runtime"),
        folder(&case.root),
        folder(above),
    ];
    let mut places = places.map(|place| place.join("mir-test-prove")).into_iter();
    places.find(|place| place.symlink_metadata().is_ok_and(|m| m.is_dir()))
}

#[test]
fn only_a_failed_test_catches_the_defect() {
    let (reports, table) = (cases(), proofs());
    let check = |row: &Value| {
        let name = row["name"].as_str().unwrap();
        let case = project(row["adapter"].as_str().unwrap());
        let (out, err) = (
            stream(&reports, &row["stdout"], &case.root),
            stream(&reports, &row["stderr"], &case.root),
        );
        broken(&case, &out, &err, row["end"].as_str().unwrap());
        let r = prove(&case, i32::try_from(row["code"].as_i64().unwrap()).unwrap());
        assert_eq!(
            [&r["status"], &r["broken"], &r["first"]["status"]],
            [&row["status"], &row["broken"], &json!("passed")],
            "{name}: {r}"
        );
        assert_eq!(
            [&r["kind"], &r["adapter"]],
            [&json!("proof"), &row["adapter"]]
        );
        let failures = r["failures"].as_array().unwrap();
        let expected = row["failures"].as_array().unwrap();
        assert!(
            failures.len() == expected.len() || row["more"] == true,
            "{name}: {r}"
        );
        for (seen, wanted) in failures.iter().zip(expected) {
            assert_eq!(seen["name"], wanted[0], "{name}");
            assert_eq!(seen["phase"], wanted[1], "{name}");
            let text = seen["text"].as_str().unwrap_or("");
            assert!(text.contains(wanted[2].as_str().unwrap()), "{name}: {text}");
        }
        let gaps = r["gaps"].as_array().unwrap();
        let exit_only = row["adapter"] == "validator";
        assert_eq!(gaps.contains(&json!("exit-code-only")), exit_only, "{name}");
        assert_eq!(states(&r["files"]), ["restored"], "{name}: {r}");
        assert_eq!(starts(&case), 2, "{name}");
        whole(&case, name);
        let shown = case.show(&Value::Null, 0);
        assert_eq!(shown["result"], r, "{name}");
        assert_eq!(shown.get("restored"), None, "{name}");
    };
    std::thread::scope(|scope| {
        for row in table["proofs"].as_array().unwrap() {
            scope.spawn(move || check(row));
        }
    });
}

#[test]
fn a_deadline_proves_nothing() {
    let case = project("pytest");
    case.declare(&json!({"timeout_s": 5}));
    broken(&case, RED, "", "exec /bin/sleep 60");
    let r = prove(&case, 4);
    assert_eq!(
        [&r["status"], &r["broken"]],
        ["not-a-test-failure", "timeout"],
        "{r}"
    );
    whole(&case, "timeout");
}

#[test]
fn an_already_red_check_touches_nothing() {
    let case = project("pytest");
    case.tool(RED, "", "exit 1");
    broken(&case, GREEN, "", "exit 0");
    let before = case.root.join(PRICE).metadata().unwrap();
    let r = prove(&case, 4);
    assert_eq!(
        [&r["status"], &r["first"]["status"]],
        ["already-red", "failed"],
        "{r}"
    );
    assert_eq!([&r["broken"], &r["files"]], [&Value::Null, &json!([])]);
    assert_eq!(r["failures"][0]["name"], "tests/a.py::b");
    let after = case.root.join(PRICE).metadata().unwrap();
    let identity = |m: &fs::Metadata| (m.ino(), m.mtime(), m.mtime_nsec());
    assert_eq!((identity(&after), starts(&case)), (identity(&before), 1));
    whole(&case, "already red");
}

#[test]
fn a_patch_applies_to_the_letter() {
    for row in proofs()["patches"].as_array().unwrap() {
        let name = row[0].as_str().unwrap();
        let case = project("pytest");
        let r = case.call("prove", &request(&case, &json!({"patch":row[1]})), 0);
        assert_eq!(r["status"], "caught", "{name}: {r}");
        let seen = fs::read_to_string(case.at("seen/price.txt")).ok();
        assert_eq!(seen.as_deref(), row[2].as_str(), "{name}");
        whole(&case, name);
    }
    // A patch can also create a file. It is gone afterwards.
    let case = project("pytest");
    let created = "diff --git a/src/new.sh b/src/new.sh\nnew file mode 100755\n--- /dev/null\n+++ b/src/new.sh\n@@ -0,0 +1 @@\n+echo\n";
    let both = json!({"patch":format!("{created}{PATCH}")});
    let r = case.call("prove", &request(&case, &both), 0);
    assert_eq!(states(&r["files"]), ["restored", "restored"], "{r}");
    assert_eq!(mode(&case.at("seen/new.sh")) & 0o700, 0o700);
    assert!(!case.root.join("src/new.sh").exists());
    whole(&case, "a new file");
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=f@example.invalid",
        ])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

#[test]
fn a_revert_takes_the_bytes_of_a_checkout() {
    // The project is a directory of a larger repository.
    let case = project("pytest");
    let top = case.root.parent().unwrap();
    git(top, &["init", "-q", "-b", "fixture"]);
    fs::write(top.join(".gitattributes"), "*.txt eol=crlf\n").unwrap();
    fs::write(case.root.join(PRICE), "first\r\n").unwrap();
    fs::write(case.root.join("src/dropped.txt"), "dropped\r\n").unwrap();
    git(top, &["add", ".gitattributes", "demo"]);
    git(top, &["commit", "-qm", "first"]);
    fs::write(case.root.join(PRICE), "second\r\n").unwrap();
    git(top, &["commit", "-qam", "second"]);
    // The repair is not committed: a changed, a new and a dropped file.
    fs::write(case.root.join(PRICE), TEXT).unwrap();
    fs::write(case.root.join("src/new.txt"), "new").unwrap();
    fs::remove_file(case.root.join("src/dropped.txt")).unwrap();
    let index = || fs::read(top.join(".git/index")).unwrap();
    let before = index();
    let paths = [PRICE, "src/new.txt", "src/dropped.txt"];
    for (base, old) in [
        (Value::Null, "second\r\n"),
        (json!("HEAD"), "second\r\n"),
        (json!("fixture~1"), "first\r\n"),
    ] {
        let asked = request(&case, &json!({"revert":paths,"base":base}));
        let r = case.call("prove", &asked, 0);
        assert_eq!(states(&r["files"]), ["restored"; 3], "{r}");
        assert_eq!(r["break"]["base"].as_str().unwrap().len(), 40);
        assert_eq!(r["break"]["revert"], json!(paths));
        let seen = case.at("seen");
        let expected = ["dropped.txt", "price.txt"].map(str::to_owned);
        assert_eq!(names(&seen), expected.into(), "{base}");
        assert_eq!(fs::read_to_string(seen.join("price.txt")).unwrap(), old);
        assert_eq!(
            fs::read_to_string(seen.join("dropped.txt")).unwrap(),
            "dropped\r\n"
        );
        assert_eq!(mode(&seen.join("price.txt")), 0o640);
        fs::remove_dir_all(seen).unwrap();
        let left = names(&case.root.join("src"));
        assert_eq!(left, ["new.txt", "price.txt"].map(str::to_owned).into());
        assert_eq!(
            fs::read_to_string(case.root.join("src/new.txt")).unwrap(),
            "new"
        );
        whole(&case, "revert");
    }
    assert!(index() == before, "the index changed");
}

#[test]
fn every_write_gets_a_later_second() {
    let case = project("pytest");
    let file = case.root.join(PRICE);
    let first = file.metadata().unwrap().mtime();
    prove(&case, 0);
    let broken = case.at("seen/price.txt");
    assert_eq!(fs::read_to_string(&broken).unwrap(), BROKEN);
    let broken = broken.metadata().unwrap().mtime();
    let last = file.metadata().unwrap();
    assert!(first < broken && broken < last.mtime(), "{first} {broken}");
    assert!(last.modified().unwrap() <= std::time::SystemTime::now());
}

#[test]
fn a_refused_break_starts_and_touches_nothing() {
    let table = proofs();
    let mut rows = Vec::new();
    for row in table["paths"].as_array().unwrap() {
        let field = row[1].as_array().unwrap().last().unwrap().clone();
        let change = json!({"break":{"revert":row[1],"base":null}});
        rows.push((row[0].clone(), change, json!(3), row[2].clone(), field));
    }
    for row in table["bad_patches"].as_array().unwrap() {
        let change = json!({"break":{"patch":row[1]}});
        rows.push((
            row[0].clone(),
            change,
            row[2].clone(),
            row[3].clone(),
            row[4].clone(),
        ));
    }
    for row in table["requests"].as_array().unwrap() {
        rows.push((
            row[0].clone(),
            row[1].clone(),
            row[2].clone(),
            row[3].clone(),
            Value::Null,
        ));
    }
    let case = project("pytest");
    let root = &case.root;
    for dir in [".mir", "vault"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    for (path, text) in [
        (PRICE, "old\n"),
        ("src/same.txt", "same\n"),
        ("src/twin.txt", "twin\n"),
        ("src/server.pem", "x\n"),
        ("vault/a.txt", "x\n"),
        (".env", "A=0\n"),
        (
            ".mir/repo-profile.toml",
            "[boundaries]\nsecrets = [\"vault/*\"]\n",
        ),
    ] {
        fs::write(root.join(path), text).unwrap();
    }
    symlink("price.txt", root.join("src/link.txt")).unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "-f", "."]);
    git(root, &["commit", "-qm", "first"]);
    for (path, text) in [
        (PRICE, TEXT),
        ("src/twin.txt", "new\n"),
        ("src/server.pem", "y\n"),
        ("vault/a.txt", "y\n"),
        (".env", "A=1\n"),
    ] {
        fs::write(root.join(path), text).unwrap();
    }
    fs::hard_link(root.join("src/twin.txt"), root.join("tests/twin.txt")).unwrap();
    symlink("src", root.join("linked")).unwrap();
    let print = || {
        let files = [
            PRICE,
            "src/twin.txt",
            ".env",
            "src/server.pem",
            ".git/index",
        ];
        files.map(|path| {
            let m = root.join(path).metadata().unwrap();
            (m.ino(), m.mtime(), m.mtime_nsec(), m.size())
        })
    };
    let (before, listed) = (print(), names(&root.join("src")));
    for (name, change, code, reason, field) in rows {
        let mut asked = request(&case, &Value::Null);
        merge(&mut asked, &change);
        let code = i32::try_from(code.as_i64().unwrap()).unwrap();
        let r = case.call("prove", &asked, code);
        assert_eq!(
            [&r["reason"], &r["field"]],
            [&reason, &field],
            "{name}: {r}"
        );
        assert_eq!([&r["kind"], &r["op"]], ["refusal", "prove"], "{name}: {r}");
        assert_eq!(print(), before, "{name}");
        assert_eq!(names(&root.join("src")), listed, "{name}");
        assert_eq!(starts(&case), 0, "{name}");
        let left = names(&case.at("tmp"));
        assert!(
            !left.iter().any(|n| n.starts_with(".tmp")),
            "{name}: {left:?}"
        );
        let runs = case.runs();
        assert!(!runs.exists() || names(&runs).is_empty(), "{name}");
    }
    // `run` takes no break, and without a repository only a patch works.
    let mut asked = case.request();
    asked["break"] = json!({"patch":PATCH});
    assert_eq!(case.call("run", &asked, 2)["reason"], "invalid-request");
    let plain = project("pytest");
    let asked = request(&plain, &json!({"revert":[PRICE],"base":null}));
    assert_eq!(plain.call("prove", &asked, 3)["reason"], "unknown-base");
}

/// Tells that the product is broken, then stays until it is ended.
const HANG: &str = "echo $$ > ../hangs\nwhile :; do /bin/sleep 0.1; done";

#[test]
fn a_signal_puts_the_files_back_before_the_exit() {
    for kind in ["-INT", "-TERM"] {
        let case = project("pytest");
        broken(&case, RED, "", HANG);
        let console = case.start("prove", &request(&case, &json!({"patch":PATCH})), &[]);
        wait_for(&case.at("hangs"));
        assert_eq!(fs::read_to_string(case.root.join(PRICE)).unwrap(), BROKEN);
        assert!(signal(kind, &console.id().to_string()));
        let r = reply(console, 4);
        assert_eq!(
            [&r["status"], &r["broken"]],
            ["not-a-test-failure", "cancelled"],
            "{r}"
        );
        assert_eq!(states(&r["files"]), ["restored"]);
        whole(&case, kind);
    }
}

/// Kills the console while the product is broken.
fn kill(case: &Case, patch: &str) {
    broken(case, RED, "", HANG);
    let mut console = case.start("prove", &request(case, &json!({"patch":patch})), &[]);
    let tool = wait_for(&case.at("hangs"));
    console.kill().unwrap();
    console.wait().unwrap();
    signal("-KILL", &tool);
    assert_eq!(fs::read_to_string(case.root.join(PRICE)).unwrap(), BROKEN);
}

/// The ID of the one record that a kill left. Only its owner can read it.
fn record(case: &Case) -> String {
    let base = kept(case).expect("no record on the storage of the project");
    let ids: Vec<_> = names(&base).into_iter().collect();
    let record = base.join(&ids[0]);
    assert_eq!(names(&record), ["pending.json".to_owned()].into());
    assert_eq!([mode(&base), mode(&record)], [0o700; 2]);
    assert_eq!(mode(&record.join("pending.json")), 0o600);
    ids[0].clone()
}

fn killed() -> (Case, String) {
    let case = project("pytest");
    kill(&case, PATCH);
    let id = record(&case);
    (case, id)
}

/// What a restart of the system does.
fn empty_the_temporary_folder(case: &Case) {
    fs::remove_dir_all(case.at("tmp")).unwrap();
    fs::create_dir(case.at("tmp")).unwrap();
}

fn status(case: &Case) -> String {
    let mut git = Command::new("/usr/bin/git");
    git.current_dir(&case.root).env_clear().env("LC_ALL", "C");
    git.env("GIT_CONFIG_NOSYSTEM", "1");
    // The fake tools changed after the commit.
    git.args(["status", "--porcelain", "-uall", "--", ".", ":!scripts"]);
    let output = git.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// The project below `top` is committed, with these rules for what Git ignores.
fn committed(top: &Path, ignored: &str) {
    git(top, &["init", "-q", "-b", "fixture"]);
    fs::write(top.join(".gitignore"), ignored).unwrap();
    git(top, &["add", ".gitignore", "*/tool", "*/price.txt"]);
    git(top, &["add", "."]);
    git(top, &["commit", "-qm", "first"]);
}

const RUNTIME: &str = ".mir/runtime/\n";

/// The central promise: a kill, then an emptied temporary folder, and the bytes come back.
fn survives(case: &Case, patch: &str, place: &Path, changed: &str) {
    kill(case, patch);
    let shown = case.root.join(".git").exists() || !changed.is_empty();
    let seen = (kept(case), shown.then(|| status(case)));
    let id = seen.0.as_ref().map(|_| record(case));
    empty_the_temporary_folder(case);
    // The next caller may have no `git` in its PATH.
    let source = json!({"working":true,"add":[]});
    let asked = json!({"v":1,"kind":"inspect","source":source});
    let r = reply(case.start("inspect", &asked, &[("PATH", "/absent")]), 0);
    let text = fs::read_to_string(case.root.join(PRICE)).unwrap();
    assert_eq!(text, TEXT, "the bytes of the user are lost: {r}");
    assert_eq!(r["restored"][0]["run"], json!(id), "{r}");
    let states = states(&r["restored"][0]["files"]);
    assert!(states.iter().all(|state| *state == "restored"), "{r}");
    whole(case, "an emptied temporary folder");
    assert_eq!(seen.0, Some(place.join("mir-test-prove")));
    if shown {
        assert_eq!(seen.1.as_deref(), Some(changed), "Git shows the record");
        assert_eq!(status(case), "");
    }
    assert_eq!(case.view().get("restored"), None);
}

#[test]
fn a_kill_and_an_emptied_temporary_folder_lose_nothing_without_a_repository() {
    let case = project("pytest");
    survives(&case, PATCH, &case.root.join(".mir/runtime"), "");
}

#[test]
fn a_kill_and_an_emptied_temporary_folder_lose_nothing_where_git_ignores_the_runtime() {
    let case = project("pytest");
    committed(&case.root, RUNTIME);
    let place = case.root.join(".mir/runtime");
    survives(&case, PATCH, &place, " M src/price.txt\n");
}

#[test]
fn a_kill_and_an_emptied_temporary_folder_lose_nothing_where_git_shows_the_runtime() {
    // The second rule hides only a part of the record.
    for rules in ["", "*.json\n"] {
        let case = project("pytest");
        committed(&case.root, "");
        fs::write(case.root.join(".git/info/exclude"), rules).unwrap();
        survives(&case, PATCH, &case.root.join(".git"), " M src/price.txt\n");
        assert!(!case.root.join(".mir").exists());
    }
}

#[test]
fn a_kill_and_an_emptied_temporary_folder_lose_nothing_below_the_top_of_a_repository() {
    let case = project("pytest");
    let top = case.root.parent().unwrap();
    committed(top, "/tmp\n");
    survives(&case, PATCH, &top.join(".git"), " M demo/src/price.txt\n");
}

#[test]
fn a_break_of_the_ignore_rules_does_not_show_the_record() {
    let case = project("pytest");
    committed(&case.root, RUNTIME);
    let rules = "--- a/.gitignore\n+++ b/.gitignore\n@@ -1 +1 @@\n-.mir/runtime/\n+other\n";
    survives(
        &case,
        &format!("{rules}{PATCH}"),
        &case.root.join(".git"),
        " M .gitignore\n M src/price.txt\n",
    );
}

#[test]
fn checkouts_of_a_repository_keep_their_records_apart() {
    let case = project("pytest");
    committed(&case.root, "");
    git(&case.root, &["worktree", "add", "-q", "../linked"]);
    let linked = Case {
        _tree: tempfile::tempdir().unwrap(),
        root: case.at("linked"),
    };
    fs::set_permissions(linked.root.join(PRICE), fs::Permissions::from_mode(0o640)).unwrap();
    kill(&linked, PATCH);
    let id = record(&linked);
    let place = case.root.join(".git/worktrees/linked/mir-test-prove");
    assert_eq!(kept(&linked), Some(place));
    empty_the_temporary_folder(&case);
    assert_eq!(case.view().get("restored"), None);
    let price = |case: &Case| fs::read_to_string(case.root.join(PRICE)).unwrap();
    assert_eq!([price(&case), price(&linked)], [TEXT, BROKEN]);
    assert_eq!(linked.view()["restored"][0]["run"], json!(id));
    whole(&linked, "a linked work tree");
    // Two projects of one work tree share its Git folder, and a copy has the record too.
    let case = project("pytest");
    let top = case.root.parent().unwrap().to_owned();
    git(&top, &["init", "-q"]);
    kill(&case, PATCH);
    empty_the_temporary_folder(&case);
    let copy = |from: &Case| {
        let other = Case {
            _tree: tempfile::tempdir().unwrap(),
            root: from.at("other"),
        };
        let mut copy = Command::new("/bin/cp");
        copy.arg("-Rp").args([&from.root, &other.root]);
        assert!(copy.status().unwrap().success());
        assert_eq!(other.view().get("restored"), None);
        assert_eq!([price(from), price(&other)], [BROKEN; 2]);
    };
    copy(&case);
    assert_eq!(states(&case.view()["restored"][0]["files"]), ["restored"]);
    let (plain, _) = killed();
    copy(&plain);
    assert_eq!(states(&plain.view()["restored"][0]["files"]), ["restored"]);
}

#[test]
fn a_linked_folder_takes_no_record() {
    for link in [".mir", ".mir/runtime", ".mir/runtime/mir-test-prove"] {
        let linked = || {
            let case = project("pytest");
            fs::create_dir(case.at("outside")).unwrap();
            fs::create_dir_all(case.root.join(link).parent().unwrap()).unwrap();
            symlink(case.at("outside"), case.root.join(link)).unwrap();
            case
        };
        // Without a repository there is no other durable place.
        let case = linked();
        let r = prove(&case, 3);
        assert_eq!(r["reason"], "no-durable-record", "{link}: {r}");
        assert_eq!(starts(&case), 0, "{link}");
        assert!(names(&case.at("outside")).is_empty(), "{link}");
        whole(&case, link);
        let case = linked();
        git(&case.root, &["init", "-q"]);
        fs::write(case.root.join(".git/info/exclude"), ".mir\n").unwrap();
        kill(&case, PATCH);
        assert_eq!(kept(&case), Some(case.root.join(".git/mir-test-prove")));
        assert!(names(&case.at("outside")).is_empty(), "{link}");
        assert_eq!(states(&case.view()["restored"][0]["files"]), ["restored"]);
        whole(&case, link);
    }
}

/// A record as a console writes it, for a file that has the broken bytes.
fn journal(case: &Case, path: &str) -> String {
    let content = |text: &str| json!([text.as_bytes(), 0o640]);
    let change = json!({"path":path,"now":content(TEXT),"broken":content(BROKEN)});
    fs::write(case.root.join(path), BROKEN).unwrap();
    json!([case.root, [change]]).to_string()
}

fn private(dir: &Path) {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(dir).unwrap();
}

const ID: &str = "0123456789ab00000000000000000000";

#[test]
fn a_record_of_an_older_version_is_still_found() {
    let case = project("pytest");
    let record = case.runs().join(ID);
    private(&record);
    fs::write(record.join("pending.json"), journal(&case, PRICE)).unwrap();
    let files = json!([{"path":PRICE,"state":"restored","saved":null}]);
    assert_eq!(case.view()["restored"], json!([{"run":ID,"files":files}]));
    assert!(names(&case.runs()).is_empty());
    whole(&case, "an older version");
}

#[test]
fn a_record_that_came_with_the_files_is_not_obeyed() {
    let case = project("pytest");
    let base = case.root.join(".mir/runtime/mir-test-prove");
    private(&base.join(ID));
    let pending = base.join(ID).join("pending.json");
    // A checkout and most archives make directories that others can read.
    fs::write(&pending, journal(&case, PRICE)).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(case.view().get("restored"), None);
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    // No `prove` breaks these files.
    fs::create_dir_all(case.root.join(".git/hooks")).unwrap();
    for path in [
        ".git/hooks/pre-commit",
        "src/.env.local",
        "src/../src/price.txt",
    ] {
        fs::write(&pending, journal(&case, path)).unwrap();
        assert_eq!(case.view().get("restored"), None, "{path}");
        let text = fs::read_to_string(case.root.join(path)).unwrap();
        assert_eq!(text, BROKEN, "{path}");
    }
    // The same record for a file of the product counts.
    fs::write(&pending, journal(&case, PRICE)).unwrap();
    assert_eq!(states(&case.view()["restored"][0]["files"]), ["restored"]);
}

#[test]
fn the_next_call_of_any_kind_repairs_a_killed_prove() {
    let check = |op: &str| {
        let (case, id) = killed();
        // Another checkout of the same project has its own files.
        let other = Case {
            _tree: tempfile::tempdir().unwrap(),
            root: case.at("other"),
        };
        fs::create_dir_all(other.root.join("harness")).unwrap();
        let contract = "harness/project-tests.json";
        fs::copy(case.root.join(contract), other.root.join(contract)).unwrap();
        assert_eq!(other.view().get("restored"), None);
        assert_eq!(fs::read_to_string(case.root.join(PRICE)).unwrap(), BROKEN);
        // A kill between the two steps of a write leaves the first one.
        fs::write(case.root.join(format!("src/.mir-prove-{id}")), "half").unwrap();
        let (asked, code) = match op {
            "run" => (json!({"v":1}), 2),
            "show" => (json!({"v":1,"kind":"show","run":null}), 3),
            "prove" => (json!({"v":1}), 2),
            "nothing" => (Value::Null, 2),
            _ => (
                json!({"v":1,"kind":"inspect","source":{"working":true,"add":[]}}),
                0,
            ),
        };
        let r = case.call(op, &asked, code);
        let files = json!([{"path":PRICE,"state":"restored","saved":null}]);
        assert_eq!(
            r["restored"],
            json!([{"run":id,"files":files}]),
            "{op}: {r}"
        );
        assert!(names(&case.runs()).is_empty(), "{op}");
        whole(&case, op);
        assert_eq!(case.view().get("restored"), None, "{op}");
        broken(&case, RED, "", "exit 1");
        assert_eq!(prove(&case, 0)["status"], "caught", "{op}");
    };
    std::thread::scope(|scope| {
        for op in ["inspect", "run", "show", "prove", "nothing"] {
            scope.spawn(move || check(op));
        }
    });
}

#[test]
fn a_repair_leaves_newer_bytes_and_names_the_saved_ones() {
    let (case, id) = killed();
    empty_the_temporary_folder(&case);
    fs::write(case.root.join(PRICE), "newer\n").unwrap();
    let saved = kept(&case).unwrap().join(&id).join("saved-00");
    let files = json!([{"path":PRICE,"state":"changed","saved":saved}]);
    assert_eq!(case.view()["restored"], json!([{"run":id,"files":files}]));
    assert_eq!(
        fs::read_to_string(case.root.join(PRICE)).unwrap(),
        "newer\n"
    );
    assert_eq!(fs::read_to_string(&saved).unwrap(), TEXT);
    assert_eq!(mode(&saved), 0o600);
    assert_eq!(case.view().get("restored"), None);
}

#[test]
fn newer_bytes_stay_and_the_saved_ones_outlive_other_runs() {
    let case = project("pytest");
    broken(&case, RED, "", "echo newer > src/price.txt\nexit 1");
    let r = prove(&case, 4);
    assert_eq!(
        [&r["status"], &r["broken"]],
        ["changed-meanwhile", "failed"],
        "{r}"
    );
    let saved = r["files"][0]["saved"].as_str().unwrap();
    assert_eq!(states(&r["files"]), ["changed"]);
    assert_eq!(
        fs::read_to_string(case.root.join(PRICE)).unwrap(),
        "newer\n"
    );
    assert_eq!(fs::read_to_string(saved).unwrap(), TEXT);
    // Twenty newer runs would remove any other record.
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
    for n in 1..=20 {
        let dir = case
            .runs()
            .join(format!("{:012x}{}", now + n, "0".repeat(20)));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("result.json"), "{}").unwrap();
    }
    fs::write(case.root.join(PRICE), TEXT).unwrap();
    case.run(0);
    // Neither do they need the temporary folder.
    empty_the_temporary_folder(&case);
    assert_eq!(fs::read_to_string(saved).unwrap(), TEXT);
}

#[test]
fn a_file_that_changed_during_the_first_run_is_not_broken() {
    let case = project("pytest");
    case.tool(GREEN, "", "echo newer > src/other.txt\nexit 0");
    broken(&case, RED, "", "exit 1");
    fs::write(case.root.join("src/other.txt"), "other\n").unwrap();
    let other = "--- a/src/other.txt\n+++ b/src/other.txt\n@@ -1 +1 @@\n-other\n+broken\n";
    // The first file is already broken when the second one is found changed.
    let asked = request(&case, &json!({"patch":format!("{PATCH}{other}")}));
    let r = case.call("prove", &asked, 4);
    assert_eq!(
        [&r["status"], &r["broken"]],
        ["changed-meanwhile", "changed-meanwhile"],
        "{r}"
    );
    assert_eq!(states(&r["files"]), ["restored", "changed"]);
    assert_eq!(
        fs::read_to_string(case.root.join("src/other.txt")).unwrap(),
        "newer\n"
    );
    assert_eq!(
        (
            fs::read_to_string(case.root.join(PRICE)).unwrap(),
            starts(&case)
        ),
        (TEXT.into(), 1)
    );
}

#[test]
fn nothing_is_broken_before_the_saved_bytes_are_on_the_disk() {
    let case = project("pytest");
    let end = "/bin/mkdir .mir\n/bin/chmod 500 .mir";
    case.tool(GREEN, "", end);
    broken(&case, RED, "", "exit 1");
    let before = case.root.join(PRICE).metadata().unwrap();
    assert_eq!(prove(&case, 4)["reason"], "record-unavailable");
    let after = case.root.join(PRICE).metadata().unwrap();
    assert_eq!((after.ino(), starts(&case)), (before.ino(), 1));
    assert!(names(&case.runs()).is_empty());
}

#[test]
fn a_file_that_cannot_be_put_back_is_tried_again() {
    let case = project("pytest");
    broken(&case, RED, "", "/bin/chmod 500 src\nexit 1");
    let r = prove(&case, 4);
    assert_eq!(
        [&r["status"], &r["broken"]],
        ["not-restored", "failed"],
        "{r}"
    );
    assert_eq!(states(&r["files"]), ["not-restored"]);
    assert_eq!(
        states(&case.view()["restored"][0]["files"]),
        ["not-restored"]
    );
    fs::set_permissions(case.root.join("src"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(states(&case.view()["restored"][0]["files"]), ["restored"]);
    whole(&case, "a second try");
    assert_eq!(case.show(&r["run"], 0)["result"], r);
}

#[test]
fn another_checkout_of_the_project_is_not_refused() {
    let case = project("pytest");
    let wait = "echo $$ > ../hangs\nwhile [ ! -e ../go ]; do /bin/sleep 0.05; done\nexit 1";
    broken(&case, RED, "", wait);
    let other = Case {
        _tree: tempfile::tempdir().unwrap(),
        root: case.at("other"),
    };
    let mut copy = Command::new("/bin/cp");
    copy.arg("-Rp").args([&case.root, &other.root]);
    assert!(copy.status().unwrap().success());
    let first = case.start("prove", &request(&case, &json!({"patch":PATCH})), &[]);
    wait_for(&case.at("hangs"));
    // Both have the same project ID and record directory.
    assert_eq!(other.run(0)["status"], "passed");
    assert_eq!(case.run(3)["reason"], "prove-running");
    fs::write(case.at("go"), "").unwrap();
    assert_eq!(reply(first, 0)["status"], "caught");
}

#[test]
fn a_prove_works_alone() {
    let case = project("pytest");
    let wait = "echo $$ > ../hangs\nwhile [ ! -e ../go ]; do /bin/sleep 0.05; done\nexit";
    broken(&case, RED, "", &format!("{wait} 1"));
    let asked = request(&case, &json!({"patch":PATCH}));
    let first = case.start("prove", &asked, &[]);
    wait_for(&case.at("hangs"));
    assert_eq!(case.call("prove", &asked, 3)["reason"], "check-running");
    assert_eq!(case.run(3)["reason"], "prove-running");
    assert_eq!(case.view().get("restored"), None);
    assert_eq!(fs::read_to_string(case.root.join(PRICE)).unwrap(), BROKEN);
    fs::write(case.at("go"), "").unwrap();
    assert_eq!(reply(first, 0)["status"], "caught");
    whole(&case, "alone");
    // Runs share the project, but no `prove` starts beside one.
    for name in ["go", "hangs", "starts"] {
        fs::remove_file(case.at(name)).unwrap();
    }
    case.tool(GREEN, "", &format!("{wait} 0"));
    let run = case.start("run", &case.request(), &[]);
    wait_for(&case.at("hangs"));
    assert_eq!(case.call("prove", &asked, 3)["reason"], "check-running");
    let second = case.start("run", &case.request(), &[]);
    fs::write(case.at("go"), "").unwrap();
    let ids: BTreeSet<_> = [run, second]
        .map(|run| reply(run, 0)["run"].to_string())
        .into();
    assert_eq!(ids.len(), 2);
}
