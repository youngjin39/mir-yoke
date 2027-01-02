#[path = "../src/digest.rs"]
mod digest;

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const ACCOUNT_WRAPPER: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh");
const RENDERER_BYTES: &[u8] =
    include_bytes!("../../../templates/common-harness/scripts/render-hook-configs.py");
const FORM3: &[u8] = include_bytes!("fixtures/kit-record/form3.json");
const CLAUDE: &str = ".claude/settings.json";
const LOCAL: &str = ".claude/settings.local.json";
const CODEX: &str = ".codex/hooks.json";
const GUARD: &str = ".claude/hooks/pre-tool-use.sh";
const DECLARATION: &str = "harness/project-hooks.json";
const KIT: &str = "harness/project-agent-kit.json";
const WRAPPER: &str = "scripts/mir.sh";
const RENDERER: &str = "scripts/render-hook-configs.py";
const HELPER: &str = ".claude/hooks/_lib/run-python.sh";
/// Every script that this plan can delete on the route without a Kit record, with its event.
const SCRIPTS: [(&str, &str); 12] = [
    ("PreCompact", "pre-compact.sh"),
    ("PostCompact", "post-compact.sh"),
    ("SessionStart", "compact-resume.sh"),
    ("Stop", "mir-stop.sh"),
    ("StopFailure", "stop-failure-audit.sh"),
    ("UserPromptSubmit", "user-prompt-submit.sh"),
    ("SessionEnd", "session-end.sh"),
    ("PostToolUse", "post-edit-check.sh"),
    ("PostToolUse", "post-edit-self-ingest.sh"),
    ("PreToolUse", "pre-tool-use.sh"),
    ("SessionStart", "session-start.sh"),
    ("PreToolUse", "pre-merge-gate.sh"),
];
/// Stands for every value of a project's file that must not be printed.
const SECRET: &str = "sentinel-value";

type Tree = BTreeMap<PathBuf, String>;

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn read(root: &Path, path: &str) -> Vec<u8> {
    fs::read(root.join(path)).unwrap()
}

/// A Git root with an account console beside it.
fn project() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let console = "capabilities/active/plugins/mir-lifecycle-hooks/bin/mir";
    let console = format!("{console}{}", std::env::consts::EXE_SUFFIX);
    write(tree.path(), &console, "#!/bin/sh\nexit 0\n");
    mode(&tree.path().join(&console), 0o755);
    let target = tree.path().join("target");
    write(&target, ".git/keep", "");
    write(&target, "HARNESS.md", "");
    (tree, target)
}

fn mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

fn mode_of(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0
    }
}

/// Every entry below the target with its content and mode.
fn listing(root: &Path) -> Tree {
    let mut found = Tree::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in folder.read_dir().unwrap() {
            let path = entry.unwrap().path();
            let kind = path.symlink_metadata().unwrap();
            let content = if kind.is_symlink() {
                format!("link {}", fs::read_link(&path).unwrap().display())
            } else if kind.is_dir() {
                folders.push(path.clone());
                "folder".into()
            } else {
                format!("{} {:o}", hash(&fs::read(&path).unwrap()), mode_of(&path))
            };
            found.insert(path.strip_prefix(root).unwrap().to_owned(), content);
        }
    }
    found
}

fn hash(bytes: &[u8]) -> String {
    digest::sha256(bytes)
}

/// Runs mir-init and checks that no value of a project's file is printed.
fn run(tree: &TempDir, args: &[impl AsRef<OsStr>]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .env(
            "MIR_CAPABILITY_HOME",
            handoff_packet::supply::plain(tree.path().join("capabilities")),
        )
        .args(args)
        .output()
        .unwrap();
    let text = format!("{output:?}");
    assert!(!text.contains(SECRET), "{text}");
    output
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn plan(tree: &TempDir, options: &[&str]) -> Value {
    let output = run(tree, &[&["plan", "target", "--json"], options].concat());
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn state(plan: &Value) -> &str {
    plan["conversion"]["state"].as_str().unwrap()
}

/// The refusals as `code path detail`.
fn refusals(plan: &Value) -> Vec<String> {
    let field = |refusal: &Value, key: &str| refusal[key].as_str().unwrap_or("-").to_owned();
    let list = plan["conversion"]["refusals"].as_array().unwrap();
    list.iter()
        .map(|refusal| ["code", "path", "detail"].map(|key| field(refusal, key)))
        .map(|fields| fields.join(" "))
        .collect()
}

/// The digest of the preview, which must be convertible.
fn preview(tree: &TempDir, options: &[&str]) -> String {
    let plan = plan(tree, &[&["--renew"], options].concat());
    assert_eq!(state(&plan), "convertible", "{plan}");
    let digest = plan["renew"]["digest"].as_str().unwrap().to_owned();
    let text = stdout(&run(
        tree,
        &[&["plan", "target", "--renew"], options].concat(),
    ));
    assert!(
        text.contains(&format!("\nrenew-plan: {digest}\n")),
        "{text}"
    );
    digest
}

fn renew(tree: &TempDir, digest: &str, options: &[&str]) -> Output {
    let args = ["apply", "target", "--renew", "--renew-plan", digest];
    run(tree, &[&args, options].concat())
}

/// Previews, applies that preview and returns the folder of the backup.
fn renewed(tree: &TempDir, options: &[&str]) -> PathBuf {
    let output = renew(tree, &preview(tree, options), options);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(state(&plan(tree, &[])), "converted");
    backup(tree, &output)
}

fn backup(tree: &TempDir, output: &Output) -> PathBuf {
    let text = stdout(output);
    let mut lines = text
        .lines()
        .filter_map(|line| line.strip_prefix("backup: "));
    let folder = lines.next().unwrap();
    assert!(folder.starts_with(".mir/renewed/"), "{text}");
    tree.path().join("target").join(folder)
}

/// The manifest as path to what happened, after each copy was compared with `before`.
fn manifest(folder: &Path, before: &Tree) -> BTreeMap<String, (String, Value)> {
    let manifest: Value = serde_json::from_slice(&read(folder, "manifest.json")).unwrap();
    assert_eq!(manifest["schema"], "mir.renewed@1");
    let mut files = BTreeMap::new();
    for file in manifest["files"].as_array().unwrap() {
        let path = file["path"].as_str().unwrap();
        let copy = folder.join(path);
        let sha256 = hash(&fs::read(&copy).unwrap());
        assert_eq!(file["sha256"], json!(sha256), "{path}");
        if cfg!(unix) {
            assert_eq!(file["mode"], json!(format!("{:04o}", mode_of(&copy))));
        }
        let found = format!("{sha256} {:o}", mode_of(&copy));
        assert_eq!(before[Path::new(path)], found, "{path}");
        let happened = file["happened"].as_str().unwrap().to_owned();
        files.insert(path.into(), (happened, file["changed_by_project"].clone()));
    }
    files
}

/// Every entry that is no longer as it was must stand in the backup.
fn assert_saved(before: &Tree, target: &Path, files: &BTreeMap<String, (String, Value)>) {
    let after = listing(target);
    for (path, content) in before {
        if content != "folder" && after.get(path) != Some(content) {
            assert!(
                files.contains_key(&handoff_packet::windows_path::shown(path.display())),
                "{path:?}"
            );
        }
    }
}

fn action(command: &str) -> Value {
    json!({"type": "command", "command": command, "statusMessage": SECRET})
}

fn settings(event: &str, command: &str) -> String {
    json!({"hooks": {event: [{"matcher": "Bash", "hooks": [action(command)]}]}}).to_string()
}

/// A project of an earlier release: every script changed and registered, in other spellings than
/// the ones that a plan without `--renew` knows, beside things of the project's own.
fn old_project() -> (TempDir, PathBuf) {
    let (tree, target) = project();
    for (_, script) in SCRIPTS {
        let path = format!(".claude/hooks/{script}");
        write(&target, &path, format!("#!/bin/sh\n# {SECRET} {script}\n"));
        mode(&target.join(path), 0o751);
    }
    write(&target, HELPER, "# changed\n");
    write(
        &target,
        LOCAL,
        r#"{"permissions":{"allow":["sentinel-value"]}}"#,
    );
    for (document, codex) in [(CLAUDE, false), (CODEX, true)] {
        let mut hooks: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (event, script) in SCRIPTS
            .into_iter()
            .chain([("PermissionRequest", "pre-tool-use.sh")])
        {
            let command = if codex {
                format!(
                    r#"project_root="$(git rev-parse --show-toplevel)" && MIR_RUNTIME=codex "$project_root/.claude/hooks/{script}""#
                )
            } else {
                format!(r#""$CLAUDE_PROJECT_DIR"/.claude/hooks/{script}"#)
            };
            let matcher = format!("own-{script}");
            let group = json!({"matcher": matcher, "hooks": [action(&command)]}).to_string();
            hooks.entry(event).or_default().push(group);
        }
        let hooks: Vec<_> = (hooks.iter())
            .map(|(event, groups)| format!("    \"{event}\": [{}]", groups.join(", ")))
            .collect();
        write(
            &target,
            document,
            format!(
                "{{\n  \"env\" : {{\"TOKEN\":\"{SECRET}\"}},\n  \"permissions\": {{\"allow\": [\"{SECRET}\"], \"deny\":[]}},\n  \"hooks\": {{\n{}\n  }}\n}}\n",
                hooks.join(",\n")
            ),
        );
    }
    (tree, target)
}

#[test]
fn a_changed_project_without_a_kit_record_is_renewed() {
    let (tree, target) = old_project();
    let before = listing(&target);
    let without = plan(&tree, &[]);
    assert_eq!(state(&without), "refused");
    assert!(without.get("renew").is_none(), "{without}");
    assert!(!stdout(&run(&tree, &["plan", "target"])).contains("renew"));

    let text = stdout(&run(&tree, &["plan", "target", "--renew"]));
    for line in [
        "renew: apply first copies the files that it deletes or rewrites (15) to .mir/renewed/<UTC time>",
        "renew: .claude/hooks/mir-stop.sh is no version that Mir Yoke published; apply deletes it",
        "renew: .claude/hooks/pre-tool-use.sh is no version that Mir Yoke published; apply deletes it, and the shared guard takes its place",
        "renew: .claude/hooks/_lib/run-python.sh is no version that Mir Yoke published; apply deletes it",
        "renew: .claude/hooks/session-start.sh may hold changes of the project, because no list of its versions exists; apply deletes it",
        "renew: .claude/hooks/pre-merge-gate.sh may hold changes of the project, because no list of its versions exists; apply deletes it",
        "renew: .claude/settings.json also runs the project's guard on PermissionRequest; apply removes that hook, and the shared guard runs on PreToolUse only",
        "renew: .codex/hooks.json also runs the project's guard on PermissionRequest; apply removes that hook, and the shared guard runs on PreToolUse only",
    ] {
        assert!(text.contains(&format!("{line}\n")), "{line}\n{text}");
    }
    assert!(!text.contains("note: own-"), "{text}");

    let digest = preview(&tree, &[]);
    assert_eq!(listing(&target), before, "a preview writes nothing");
    let output = renew(&tree, &digest, &[]);
    assert!(output.status.success(), "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("\nconversion: converted\n"), "{text}");
    assert!(text.contains("\nrenew: The project had changed these files: "));
    assert!(text.contains("into harness/project-policy.json, into a hook of the project's own"));

    // The project's own keys keep every byte; only `hooks` is empty now.
    for document in [CLAUDE, CODEX] {
        let expected = format!(
            "{{\n  \"env\" : {{\"TOKEN\":\"{SECRET}\"}},\n  \"permissions\": {{\"allow\": [\"{SECRET}\"], \"deny\":[]}},\n  \"hooks\": {{\n  }}\n}}\n"
        );
        assert_eq!(
            String::from_utf8(read(&target, document)).unwrap(),
            expected
        );
    }
    assert_eq!(read(&target, DECLARATION), CENTRAL);
    assert!(!target.join(".claude/hooks").exists());

    let folder = backup(&tree, &output);
    let files = manifest(&folder, &before);
    assert_eq!(files.len(), 15);
    assert_saved(&before, &target, &files);
    let deleted = "deleted".to_owned();
    assert_eq!(files[GUARD], (deleted.clone(), json!(true)));
    let merge_gate = ".claude/hooks/pre-merge-gate.sh";
    assert_eq!(files[merge_gate], (deleted, Value::Null));
    assert_eq!(files[CLAUDE], ("rewritten".into(), json!(false)));
    // Git must not see the copies, whatever the project ignores.
    assert_eq!(read(&folder, ".gitignore"), b"*\n");

    // A second run has nothing to do, needs no digest and writes nothing.
    assert_eq!(state(&plan(&tree, &["--renew"])), "converted");
    let after = listing(&target);
    let output = run(&tree, &["apply", "target", "--renew"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        stdout(&output),
        "conversion: converted\nrenew: there is nothing to renew\n"
    );
    assert_eq!(listing(&target), after);
}

/// The index of the guard lacks some published versions of a helper that the index of the kit has.
#[test]
fn a_helper_as_mir_published_it_is_not_called_changed() {
    let (tree, target) = old_project();
    let shipped =
        include_bytes!("../../../templates/common-harness/.claude/hooks/_lib/run-python.sh");
    write(&target, HELPER, shipped);
    let text = stdout(&run(&tree, &["plan", "target", "--renew"]));
    assert!(
        text.contains(&format!("operation: delete {HELPER}\n")),
        "{text}"
    );
    assert!(!text.contains(&format!("{HELPER} is no version")), "{text}");
    let folder = renewed(&tree, &[]);
    let manifest: Value = serde_json::from_slice(&read(&folder, "manifest.json")).unwrap();
    let file = (manifest["files"].as_array().unwrap().iter()).find(|file| file["path"] == HELPER);
    assert_eq!(file.unwrap()["changed_by_project"], false);
}

#[test]
fn an_own_command_beside_a_mir_one_stays() {
    let (tree, target) = project();
    let own = format!(r#"{{"command":"own {SECRET}","type":"command"}}"#);
    let mir = action("./.claude/hooks/mir-stop.sh").to_string();
    let group = |actions: &str| {
        format!(r#"{{"hooks":{{"Stop":[{{"note":1,"hooks":[{actions}]}}]}},"model":"{SECRET}"}}"#)
    };
    write(&target, CLAUDE, group(&format!("{mir},{own}")));
    write(&target, ".claude/hooks/mir-stop.sh", "# changed\n");
    renewed(&tree, &[]);
    assert_eq!(
        String::from_utf8(read(&target, CLAUDE)).unwrap(),
        group(&own)
    );
}

#[test]
fn a_command_that_does_more_is_refused_with_its_event_and_file() {
    for command in [
        "echo sentinel-value; .claude/hooks/pre-compact.sh",
        ".claude/hooks/pre-compact.sh | tee sentinel-value",
        ".claude/hooks/pre-compact.sh --sentinel-value",
        "sentinel-value && .claude/hooks/pre-compact.sh",
        "TOKEN=sentinel-value .claude/hooks/pre-compact.sh",
    ] {
        let (tree, target) = project();
        write(&target, CLAUDE, settings("PreCompact", command));
        write(&target, ".claude/hooks/pre-compact.sh", "# changed\n");
        let before = listing(&target);
        let found = plan(&tree, &["--renew"]);
        assert_eq!(state(&found), "refused");
        assert!(found["renew"]["digest"].is_null(), "{found}");
        let expected =
            "registration-unproved .claude/settings.json pre-compact on PreCompact".to_owned();
        assert!(refusals(&found).contains(&expected), "{found}");
        let text = stdout(&run(&tree, &["plan", "target", "--renew"]));
        assert!(text.contains("renew: nothing is renewed while a refusal stands\n"));
        assert!(!text.contains("renew-plan"), "{text}");

        let output = run(&tree, &["apply", "target", "--renew"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(listing(&target), before);
    }
}

#[test]
fn a_mir_script_on_an_event_of_the_project_is_refused_without_the_name_of_an_odd_key() {
    for (event, named) in [("Stop", "Stop"), (SECRET, "an unknown event")] {
        let (tree, target) = project();
        write(
            &target,
            CLAUDE,
            settings(event, ".claude/hooks/pre-compact.sh"),
        );
        let expected = format!("registration-unproved {CLAUDE} pre-compact on {named}");
        assert_eq!(refusals(&plan(&tree, &["--renew"])), [expected]);
    }
}

#[test]
fn apply_needs_the_digest_of_exactly_this_preview() {
    let (tree, target) = old_project();
    let digest = preview(&tree, &[]);
    let before = listing(&target);
    let refused = |output: Output, text: &str| {
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(stderr(&output).contains("nothing was changed"));
        assert!(stderr(&output).contains(text), "{output:?}");
        assert!(stderr(&output).contains("`mir-init plan` with --renew"));
    };
    refused(
        run(&tree, &["apply", "target", "--renew"]),
        "--renew needs --renew-plan",
    );
    let other = "this is not the plan that --renew-plan names";
    refused(renew(&tree, &hash(b"other"), &[]), other);
    refused(
        renew(&tree, &digest, &["--except", "pre-compact"]),
        "nothing",
    );
    assert_eq!(listing(&target), before);

    // A touched file, its mode and a file that the plan would create all belong to the digest.
    let undo = read(&target, GUARD);
    write(&target, GUARD, "# changed again\n");
    let changed = listing(&target);
    refused(renew(&tree, &digest, &[]), other);
    assert_eq!(listing(&target), changed);
    write(&target, GUARD, undo);
    if cfg!(unix) {
        mode(&target.join(GUARD), 0o755);
        refused(renew(&tree, &digest, &[]), other);
        mode(&target.join(GUARD), 0o751);
    }
    assert_eq!(listing(&target), before);
    write(&target, DECLARATION, CENTRAL);
    refused(renew(&tree, &digest, &[]), other);
    fs::remove_file(target.join(DECLARATION)).unwrap();
    fs::remove_dir(target.join("harness")).unwrap();
    // An unrelated file does not.
    write(&target, "README.md", "new\n");
    assert!(renew(&tree, &digest, &[]).status.success());
}

#[test]
fn the_tests_option_belongs_to_the_preview() {
    let (tree, target) = old_project();
    let plain = preview(&tree, &[]);
    let with = preview(&tree, &["--tests"]);
    assert_ne!(plain, with);
    let output = renew(&tree, &plain, &["--tests"]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let output = renew(&tree, &with, &["--tests"]);
    assert!(output.status.success(), "{output:?}");
    assert!(target.join("harness/project-tests.json").exists());
}

#[cfg(unix)]
#[test]
fn a_link_or_a_folder_at_a_mir_path_is_refused() {
    for (path, code) in [
        (".claude/hooks/mir-stop.sh", "copy-changed"),
        (".claude/hooks/session-start.sh", "copy-changed"),
        (GUARD, "double-pre-tool-guard"),
    ] {
        for link in [true, false] {
            let (tree, target) = old_project();
            fs::remove_file(target.join(path)).unwrap();
            if link {
                write(&target, "own.sh", "# own\n");
                std::os::unix::fs::symlink("../../own.sh", target.join(path)).unwrap();
            } else if path == GUARD {
                continue; // A folder runs nothing, so nothing doubles the shared guard.
            } else {
                fs::create_dir(target.join(path)).unwrap();
            }
            let before = listing(&target);
            let found = refusals(&plan(&tree, &["--renew"]));
            assert!(found.iter().any(|r| r.starts_with(code)), "{found:?}");
            let output = run(&tree, &["apply", "target", "--renew"]);
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            assert_eq!(listing(&target), before);
        }
    }
}

#[test]
fn a_backup_that_cannot_be_written_changes_nothing() {
    let (tree, target) = old_project();
    write(&target, ".mir/renewed", "a file of the project\n");
    let digest = preview(&tree, &[]);
    let before = listing(&target);
    let output = renew(&tree, &digest, &[]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let text = stderr(&output);
    assert!(
        text.contains("nothing was changed: the backup cannot be written"),
        "{text}"
    );
    assert_eq!(listing(&target), before);
}

#[test]
fn an_excepted_job_keeps_its_copy_and_its_registration() {
    let (tree, target) = old_project();
    let guard = read(&target, GUARD);
    let options = [
        "--except",
        "pre-tool-use",
        "--except",
        "stop-audit",
        "--except",
        "session-start",
    ];
    let folder = renewed(&tree, &options);
    assert_eq!(read(&target, GUARD), guard);
    // The guard that stays may need its helpers.
    assert!(target.join(HELPER).exists());
    let mut kept = ["mir-stop.sh", "pre-tool-use.sh", "session-start.sh"].map(str::to_owned);
    kept.sort_unstable();
    let mut left: Vec<_> = (target.join(".claude/hooks").read_dir().unwrap())
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sh"))
        .collect();
    left.sort_unstable();
    assert_eq!(left, kept);
    assert!(!folder.join(GUARD).exists());
    for document in [CLAUDE, CODEX] {
        let value: Value = serde_json::from_slice(&read(&target, document)).unwrap();
        let hooks = value["hooks"].as_object().unwrap();
        let events: Vec<_> = hooks.keys().map(String::as_str).collect();
        assert_eq!(
            events,
            ["PermissionRequest", "PreToolUse", "SessionStart", "Stop"],
            "{document}"
        );
    }
}

#[test]
fn an_older_declaration_is_replaced_and_a_valid_one_stays() {
    let older = r#"{"schema_version": 3, "delivery": "plugin", "events": ["PreCompact"]}"#;
    let (tree, target) = old_project();
    write(&target, DECLARATION, older);
    let before = listing(&target);
    assert!(refusals(&plan(&tree, &[])).contains(&format!("declaration-changed {DECLARATION} -")));
    let folder = renewed(&tree, &["--except", "stop-audit"]);
    let written = String::from_utf8(read(&target, DECLARATION)).unwrap();
    assert!(written.contains(r#""except": ["stop-audit"]"#), "{written}");
    let files = manifest(&folder, &before);
    assert_eq!(files[DECLARATION], ("rewritten".into(), json!(true)));

    let (tree, target) = old_project();
    let own = r#"{"jobs":"all","except":["stop-audit"],"delivery":"plugin","schema_version":4}"#;
    write(&target, DECLARATION, own);
    renewed(&tree, &[]);
    assert_eq!(read(&target, DECLARATION), own.as_bytes());
    assert!(target.join(".claude/hooks/mir-stop.sh").exists());

    // What is neither a declaration nor an older form is the project's to correct.
    for bytes in [
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all"}"#,
        r#"{"schema_version":3,"own":true}"#,
        "[]",
    ] {
        let (tree, target) = old_project();
        write(&target, DECLARATION, bytes);
        let found = refusals(&plan(&tree, &["--renew"]));
        assert!(found.contains(&format!("declaration-changed {DECLARATION} -")));
    }
}

#[test]
fn every_line_that_names_a_mir_script_is_listed_only_with_renew() {
    let (tree, target) = project();
    let shipped =
        include_bytes!("../../../docs/_archive/before-mir-central/.claude/hooks/mir-stop.sh");
    write(&target, ".claude/hooks/mir-stop.sh", shipped);
    let lines = "one\nmir-stop.sh\nthree\n# mir-stop.sh\n";
    write(&target, "scripts/check.sh", lines);
    assert_eq!(
        refusals(&plan(&tree, &[])),
        ["reference scripts/check.sh 2"]
    );
    assert_eq!(
        refusals(&plan(&tree, &["--renew"])),
        [
            "reference scripts/check.sh 2",
            "reference scripts/check.sh 4"
        ]
    );
    // The guide lists them first, and what the renewal solves after them.
    write(&target, ".claude/hooks/pre-compact.sh", "# changed\n");
    let text = stdout(&run(&tree, &["guide", "target"]));
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut rest = text.as_str();
    for part in [
        "--renew leaves these to you: reference: - scripts/check.sh (line 2, line 4)",
        "--renew solves these;",
        "copy-changed: - .claude/hooks/pre-compact.sh",
        "Solve the groups that --renew leaves",
        "mir-init guide target",
        "mir-init plan target --renew",
        "mir-init apply target --renew --renew-plan <sha256>",
        "The other way, without --renew",
    ] {
        rest = rest
            .split_once(part)
            .unwrap_or_else(|| panic!("{part}: {text}"))
            .1;
    }

    write(&target, "scripts/check.sh", "one\nthree\n");
    renewed(&tree, &[]);
}

#[test]
fn a_hook_in_the_local_settings_is_named_and_never_edited() {
    let (tree, target) = old_project();
    let local = settings("Stop", ".claude/hooks/mir-stop.sh");
    write(&target, LOCAL, &local);
    let found = refusals(&plan(&tree, &["--renew"]));
    // The guard goes with the renewal, so nothing else is reported beside that line.
    let duplicate = format!("duplicate-delivery {LOCAL} Stop");
    assert_eq!(found, [duplicate, format!("reference {LOCAL} 1")]);
    assert_eq!(read(&target, LOCAL), local.as_bytes());
}

#[test]
fn a_generated_document_is_never_edited() {
    let (tree, target) = old_project();
    let mut value: Value = serde_json::from_slice(&read(&target, CODEX)).unwrap();
    value["description"] = json!("GENERATED FILE: edit .claude/settings.json and rerun it");
    write(&target, CODEX, value.to_string());
    let found = refusals(&plan(&tree, &["--renew"]));
    let expected = format!("registration-generated {CODEX} -");
    assert!(found.contains(&expected), "{found:?}");
}

#[test]
fn a_run_that_stops_names_the_backup_and_a_new_preview_goes_on() {
    let (tree, target) = old_project();
    // The deletes come after the writes; this folder lets none of its files go.
    let hooks = target.join(".claude/hooks");
    let before = listing(&target);
    let first = preview(&tree, &[]);
    if !cfg!(unix) {
        return;
    }
    mode(&hooks, 0o555);
    let output = renew(&tree, &first, &[]);
    mode(&hooks, 0o755);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("\nfailed: delete .claude/hooks/"), "{text}");
    assert!(
        text.contains("\nremaining: delete .claude/hooks/"),
        "{text}"
    );
    let folder = backup(&tree, &output);
    let relative = folder.strip_prefix(&target).unwrap().display().to_string();
    let error = stderr(&output);
    assert!(
        error.contains(&format!("{relative} holds the files as they were")),
        "{error}"
    );
    let files = manifest(&folder, &before);
    assert_eq!(files.len(), 15);
    assert_eq!(files[CLAUDE].0, "rewritten");
    let mut lines = text
        .lines()
        .filter_map(|line| line.strip_prefix("failed: delete "));
    for path in [lines.next().unwrap(), GUARD] {
        assert_eq!(files[path].0, "not reached", "{path}");
    }

    // A run can also stop between the guard and its helpers.
    fs::remove_file(target.join(GUARD)).unwrap();
    // The first yes does not cover what is left.
    let output = renew(&tree, &first, &[]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let second = renewed(&tree, &[]);
    assert_ne!(second, folder);
    assert!(!hooks.exists());
    manifest(&folder, &before);
    manifest(&second, &before);
}

fn copy_tree(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in source.read_dir().unwrap() {
        let entry = entry.unwrap();
        let path = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &path);
        } else {
            fs::copy(entry.path(), path).unwrap();
        }
    }
}

/// A Kit project whose wrapper, renderer, scripts and helper are changed.
fn kit_project() -> (TempDir, PathBuf) {
    let (tree, target) = project();
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy_tree(&crate_root.join("../../templates/common-harness"), &target);
    copy_tree(&crate_root.join("tests/fixtures/kit-stock"), &target);
    write(&target, KIT, FORM3);
    for path in [WRAPPER, RENDERER, ".claude/hooks/pre-compact.sh", HELPER] {
        write(&target, path, "# changed\n");
    }
    (tree, target)
}

#[test]
fn a_changed_kit_project_is_renewed() {
    for (wrapper, folder) in [(true, true), (false, true), (false, false)] {
        let (tree, target) = kit_project();
        if !wrapper {
            fs::remove_file(target.join(WRAPPER)).unwrap();
        }
        if !folder {
            for entry in target.join("scripts").read_dir().unwrap() {
                fs::remove_file(entry.unwrap().path()).unwrap();
            }
            fs::remove_dir(target.join("scripts")).unwrap();
        }
        let before = listing(&target);
        let without = refusals(&plan(&tree, &[]));
        assert_eq!(without.len(), if folder { 4 } else { 3 }, "{without:?}");
        assert!(without.iter().all(|r| r.starts_with("copy-changed ")));
        let files = manifest(&renewed(&tree, &[]), &before);
        assert_saved(&before, &target, &files);
        assert_eq!(files.contains_key(WRAPPER), wrapper);
        if folder {
            assert_eq!(files[RENDERER], ("deleted".into(), json!(true)));
        }
        assert_eq!(files[CLAUDE], ("deleted".into(), json!(false)));
        assert_eq!(read(&target, WRAPPER), ACCOUNT_WRAPPER);
        // Only a renewal on Windows says which line ends the wrapper needs.
        let rule = fs::read_to_string(target.join(".gitattributes")).ok();
        let wanted = cfg!(windows).then_some("scripts/mir.sh text eol=lf\n");
        assert_eq!(rule.as_deref(), wanted);
        assert_eq!(read(&target, DECLARATION), CENTRAL);
        assert!(!target.join(".claude/hooks").exists());
    }
}

#[test]
fn a_hook_file_that_the_project_wrote_itself_is_not_deleted() {
    let (tree, target) = kit_project();
    let own = settings("Stop", SECRET);
    write(&target, CLAUDE, &own);
    let found = refusals(&plan(&tree, &["--renew"]));
    assert_eq!(found, [format!("generated-changed {CLAUDE} -")]);
    assert_eq!(read(&target, CLAUDE), own.as_bytes());

    // The same holds for a definition that is in no form of Mir Yoke.
    let (tree, target) = kit_project();
    write(&target, DECLARATION, r#"{"schema_version":1,"own":true}"#);
    let found = refusals(&plan(&tree, &["--renew"]));
    assert_eq!(found, ["declaration-changed - -"]);
}

#[test]
fn a_kit_project_can_keep_its_changed_compact_scripts() {
    let (tree, target) = kit_project();
    let compact = [
        "--except",
        "pre-compact",
        "--except",
        "post-compact",
        "--except",
        "compact-resume",
    ];
    let older = br#"{"schema_version": 1, "own": true, "events": {}}"#;
    write(&target, DECLARATION, older);
    let before = listing(&target);
    let without = refusals(&plan(&tree, &compact));
    for code in ["renderer-changed", "copy-changed", "declaration-changed"] {
        assert!(without.iter().any(|r| r.starts_with(code)), "{without:?}");
    }
    let files = manifest(&renewed(&tree, &compact), &before);
    assert_saved(&before, &target, &files);
    assert_eq!(read(&target, RENDERER), RENDERER_BYTES);
    assert_eq!(read(&target, "harness/local-hooks.json"), older);
    assert_eq!(
        read(&target, ".claude/hooks/pre-compact.sh"),
        b"# changed\n"
    );
    assert!(!files.contains_key(".claude/hooks/pre-compact.sh"));
}

#[test]
fn an_earlier_renderer_that_a_kit_project_keeps_is_replaced_only_by_a_renewal() {
    // The renderer before `commandWindows`, as a release shipped it.
    const EARLIER: &[u8] = include_bytes!(
        "fixtures/derivatives/hook-v1/project/templates/common-harness/scripts/render-hook-configs.py"
    );
    let compact = ["pre-compact", "post-compact", "compact-resume"];
    let compact: Vec<_> = compact.iter().flat_map(|job| ["--except", job]).collect();
    let (tree, target) = kit_project();
    let template = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/common-harness");
    write(&target, HELPER, fs::read(template.join(HELPER)).unwrap());
    write(&target, WRAPPER, ACCOUNT_WRAPPER);
    write(&target, RENDERER, EARLIER);

    // It is a shipped version, so the plain conversion takes it as it is.
    let plain = plan(&tree, &compact);
    assert!(refusals(&plain).is_empty());
    let options = [&["apply", "target"], compact.as_slice()].concat();
    let output = run(&tree, &options);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(read(&target, RENDERER), EARLIER);
    assert_eq!(state(&plan(&tree, &[])), "converted");

    // The converted project gets the present one, and its registrations stay for its own command.
    let before = listing(&target);
    let planned = plan(&tree, &["--renew"]);
    assert_eq!(planned["renew"]["saves"], json!([RENDERER]));
    assert_eq!(planned["renew"]["changed"], json!([]));
    let files = manifest(&renewed(&tree, &[]), &before);
    assert_saved(&before, &target, &files);
    assert_eq!(files[RENDERER], ("rewritten".into(), json!(false)));
    assert_eq!(read(&target, RENDERER), RENDERER_BYTES);
    assert_eq!(state(&plan(&tree, &["--renew"])), "converted");
}

#[test]
fn a_renewal_that_replaces_the_renderer_says_that_hook_render_is_due() {
    const DUE: &str = "renew: after apply, run the hook_render command of harness/project-agent-kit.json, because scripts/render-hook-configs.py is replaced; it writes .claude/settings.json and .codex/hooks.json whole, so save entries of the project there first and merge them back";
    const SEEN: &str = "; .claude/settings.json holds entries of the project";
    let compact = ["pre-compact", "post-compact", "compact-resume"];
    let compact: Vec<_> = compact.iter().flat_map(|job| ["--except", job]).collect();
    let rendered = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/kit-stock/.claude/settings.json"),
    )
    .unwrap();
    let merged = rendered.replacen(
        '{',
        "{\n  \"permissions\": {\"deny\": [\"Read(./.env)\"]},",
        1,
    );
    for (own, rest) in [
        (Some(&*rendered), ""),
        (None, ""),
        (Some("{\"hooks\": "), ""),
        (Some(&merged), SEEN),
        (Some("{\"env\": {\"MODE\": \"sample\"}}\n"), SEEN),
    ] {
        let (tree, target) = kit_project();
        match own {
            Some(own) => write(&target, CLAUDE, own),
            None => fs::remove_file(target.join(CLAUDE)).unwrap(),
        }
        let options = [&["plan", "target", "--renew"], compact.as_slice()].concat();
        let text = stdout(&run(&tree, &options));
        let line = format!("{DUE}{rest}\n");
        assert_eq!(text.matches("hook_render").count(), 1, "{own:?} {text}");
        assert!(
            text.contains(&format!("\n{line}renew-plan: ")),
            "{own:?} {text}"
        );
        let output = renew(&tree, &preview(&tree, &compact), &compact);
        assert!(output.status.success(), "{output:?}");
        let text = stdout(&output);
        assert!(text.contains(&format!("\n{line}host: ")), "{own:?} {text}");
        assert_eq!(text.matches("hook_render").count(), 1, "{own:?} {text}");
        assert_eq!(fs::read_to_string(target.join(CLAUDE)).ok().as_deref(), own);
    }

    // A renewal that leaves the renderer alone, or deletes it, says nothing of it.
    for options in [&compact[..], &[]] {
        let (tree, target) = kit_project();
        if !options.is_empty() {
            write(&target, RENDERER, RENDERER_BYTES);
        }
        let plan = [&["plan", "target", "--renew"], options].concat();
        assert!(!stdout(&run(&tree, &plan)).contains("is replaced"));
        let text = stdout(&renew(&tree, &preview(&tree, options), options));
        assert!(text.contains("\nconversion: converted\n"), "{text}");
        assert!(!text.contains("is replaced"), "{text}");
    }
}

#[test]
fn the_source_of_mir_yoke_is_never_renewed() {
    let (tree, target) = old_project();
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .arg("-C")
            .arg(&target)
            .args(args)
            .status();
        assert!(status.unwrap().success());
    };
    git(&["init", "-q"]);
    let origin = "https://github.com/youngjin39/mir-yoke.git";
    git(&["remote", "add", "origin", origin]);
    write(
        &target,
        ".mir/repo-profile.toml",
        "[repo]\nslug = \"mir-yoke\"\nrepository_type = \"public_harness_template\"\n",
    );
    let with = plan(&tree, &["--renew"]);
    assert!(with.get("renew").is_none(), "{with}");
    assert_eq!(with["conversion"], plan(&tree, &[])["conversion"]);
}

#[test]
fn the_options_are_checked() {
    let (tree, target) = old_project();
    let digest = preview(&tree, &[]);
    let before = listing(&target);
    for args in [
        &["plan", "target", "--renew", "--renew"][..],
        &["plan", "target", "--renew", "--renew-plan", &digest],
        &["apply", "target", "--renew-plan", &digest],
        &["apply", "target", "--renew", "--renew-plan"],
        &["apply", "target", "--renew", "--renew-plan", "ABC"],
        &["guide", "target", "--renew"],
    ] {
        let output = run(&tree, args);
        assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
        assert!(stderr(&output).starts_with("usage: "), "{output:?}");
    }
    assert_eq!(listing(&target), before);
}
