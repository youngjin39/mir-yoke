//! The pins of a packet come from the hook program itself, whatever the project carries.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/executable.rs"]
mod executable;
#[path = "support/kettle.rs"]
mod kettle;

use handoff_packet::user_runtime_install::sha256_bytes;
use kettle::{CONTRACT, checkout, program, project, write};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const REQUEST: &str = "Write a handoff for another agent.\nSources: README.md; src/boil.py";

/// A folder with Git and nothing else in it, so that no interpreter is found.
fn only_git(folder: &Path) -> std::path::PathBuf {
    let path = std::env::var_os("PATH").unwrap();
    let mut places = std::env::split_paths(&path).map(|place| place.join("git"));
    let git = places.find(|git| git.is_file()).unwrap();
    let tools = folder.join("tools");
    fs::create_dir(&tools).unwrap();
    std::os::unix::fs::symlink(git, tools.join("git")).unwrap();
    tools
}

/// The real program with one event; its answer and what it said to a person.
fn hook(root: &Path, tools: &Path, event: &Value) -> (Value, String) {
    let mut hook = program(env!("CARGO_BIN_EXE_handoff-packet"), root);
    hook.env("PATH", tools).stdin(Stdio::piped());
    let mut child = hook
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(event.to_string().as_bytes()).unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    let answer = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (answer, String::from_utf8(output.stderr).unwrap())
}

fn packet(root: &Path, tools: &Path) -> (String, String) {
    let event = json!({ "hook_event_name": "UserPromptSubmit", "cwd": root, "prompt": REQUEST });
    let (answer, stderr) = hook(root, tools, &event);
    let context = answer["hookSpecificOutput"]["additionalContext"].as_str();
    (context.unwrap().to_owned(), stderr)
}

fn pins(context: &str) -> Value {
    let (_, pins) = context
        .split_once("handoff pins:\n")
        .unwrap_or_else(|| panic!("{context}"));
    let mut pins = serde_json::Deserializer::from_str(pins).into_iter::<Value>();
    pins.next().unwrap().unwrap()
}

#[test]
fn a_project_needs_no_program_and_no_interpreter_for_its_pins() {
    let folder = project();
    let root = folder.path().canonicalize().unwrap();
    let place = tempfile::tempdir().unwrap();
    let (context, stderr) = packet(&root, &only_git(place.path()));
    assert_eq!(stderr, "");
    let pins = pins(&context);
    assert_eq!(pins["repository_root"], root.to_str().unwrap());
    assert_eq!(pins["head"], "9601b785bca1ec26ae505b7e11487598524c1118");
    assert_eq!(
        (&pins["dirty"], &pins["unknowns"]),
        (&json!(false), &json!([]))
    );
    let contract = sha256_bytes(&fs::read(checkout().join(CONTRACT)).unwrap());
    assert_eq!(pins["contract_sha256"], contract);
    for (source, path) in pins["sources"]
        .as_array()
        .unwrap()
        .iter()
        .zip(["README.md", "src/boil.py"])
    {
        let digest = sha256_bytes(&fs::read(root.join(path)).unwrap());
        assert_eq!(
            (&source["path"], &source["sha256"]),
            (&json!(path), &json!(digest))
        );
        assert_eq!(source["revision"], pins["head"]);
    }
    assert_eq!(pins["sources"].as_array().unwrap().len(), 2);
    assert!(
        context.contains("`mir ontology mapping --handoff <paths>`"),
        "{context}"
    );
}

/// Projects still carry a copy of the old starter. It is not started, and it does not count.
#[test]
fn a_program_of_the_project_is_not_started() {
    let folder = project();
    let copy = "open('started', 'w')\nprint('handoff pins:\\n{\"head\": \"of the copy\"}')\n";
    write(folder.path(), &json!({ "scripts/mir_ontology.py": copy }));
    let path = std::env::var_os("PATH").unwrap();
    let (context, stderr) = packet(folder.path(), Path::new(&path));
    assert_eq!(stderr, "");
    assert_eq!(
        pins(&context)["head"],
        "9601b785bca1ec26ae505b7e11487598524c1118"
    );
    assert!(!folder.path().join("started").exists());
}

/// Pins of a map that is not in order would be wrong; the packet says that it has none.
#[test]
fn a_map_with_errors_or_none_at_all_gives_no_pins() {
    let folder = project();
    let path = std::env::var_os("PATH").unwrap();
    for change in [
        json!({ "src/boil.py": null }),
        json!({ ".mir/ontology-map.json": null }),
    ] {
        write(folder.path(), &change);
        let (context, stderr) = packet(folder.path(), Path::new(&path));
        assert!(
            context.contains("unavailable pins: repository_root; head; ")
                && !context.contains("handoff pins:\n{"),
            "{change}: {context}"
        );
        assert!(stderr.contains("hook unavailable"), "{change}: {stderr}");
    }
}

/// The one project whose starter differed on purpose: it checks the contract that it supplies.
#[test]
fn the_repository_of_the_contract_pins_its_own() {
    let folder = project();
    let contract = fs::read_to_string(checkout().join(CONTRACT)).unwrap();
    let mut contract: Value = serde_json::from_str(&contract).unwrap();
    contract["version"] = json!("1.9.0");
    let contract = contract.to_string();
    write(folder.path(), &json!({ CONTRACT: contract }));
    let path = std::env::var_os("PATH").unwrap();
    let (context, _) = packet(folder.path(), Path::new(&path));
    let pins = pins(&context);
    let digest = sha256_bytes(contract.as_bytes());
    assert_eq!(
        (&pins["contract_version"], &pins["contract_sha256"]),
        (&json!("1.9.0"), &json!(digest))
    );
}

/// What the program objects to at the end of a turn with this last message.
fn objection(root: &Path, message: &str) -> String {
    let path = std::env::var_os("PATH").unwrap();
    let transcript = root.join(".git/turn.jsonl");
    let request = json!({ "type": "user", "message": { "content": REQUEST } });
    fs::write(&transcript, request.to_string()).unwrap();
    let event = json!({
        "hook_event_name": "Stop", "cwd": root, "transcript_path": transcript,
        "stop_hook_active": false, "last_assistant_message": message,
    });
    let (answer, stderr) = hook(root, Path::new(&path), &event);
    let reason = answer["reason"].as_str();
    reason
        .unwrap_or_else(|| panic!("{answer} {stderr}"))
        .to_owned()
}

/// A project that still carries the copied starter reads what it always read: the file
/// `scripts/mir.sh` of such a project may start a console that does not know the command. A
/// project without either file gets the account console by its name.
#[test]
fn the_text_names_the_command_that_the_project_has() {
    let old = "from `python3 scripts/mir_ontology.py mapping --handoff <paths>` sources";
    let new = "from `scripts/mir.sh ontology mapping --handoff <paths>` sources";
    let bare = "from `mir ontology mapping --handoff <paths>` sources";
    let path = std::env::var_os("PATH").unwrap();
    let wrapper = json!({ "scripts/mir.sh": "#!/bin/sh\n" });
    let both = json!({ "scripts/mir.sh": "#!/bin/sh\n", "scripts/mir_ontology.py": "" });
    for (files, want) in [(&both, old), (&wrapper, new), (&json!({}), bare)] {
        let only = |text: &str| {
            [old, new, bare]
                .iter()
                .all(|one| text.contains(one) == (*one == want))
        };
        let folder = project();
        write(folder.path(), files);
        let message = "Qualified target: kettle:lid\nInspect docs/decisions.md.";
        let reason = objection(folder.path(), message);
        assert!(only(&reason), "{files}: {reason}");
        // The request, also when the project gives no pins.
        for change in [json!({}), json!({ ".mir/ontology-map.json": null })] {
            write(folder.path(), &change);
            let (context, _) = packet(&folder.path().join("src"), Path::new(&path));
            assert!(only(&context), "{files} {change}: {context}");
        }
    }
}

/// At the end of a turn the program looks at the files that the answer names. The command that it
/// was told to use is not one of them.
#[test]
fn a_named_file_without_its_pins_is_a_defect() {
    let folder = project();
    write(
        folder.path(),
        &json!({ "scripts/mir.sh": "#!/bin/sh\n", "scripts/mir_ontology.py": "" }),
    );
    let message = "Qualified target: kettle:lid\nInspect docs/decisions.md. Run \
        `scripts/mir.sh ontology mapping` or `python3 scripts/mir_ontology.py mapping`.";
    let reason = objection(folder.path(), message);
    let (_, named) = reason
        .split_once(" mapping --handoff <paths>` sources; no second pins block): ")
        .unwrap_or_else(|| panic!("{reason}"));
    let named = named.split("; ").next().unwrap();
    assert_eq!(
        named.split(". ").next().unwrap(),
        "docs/decisions.md",
        "{reason}"
    );
}

/// The registered command gives the hook eight seconds and no second chance.
#[test]
fn a_git_or_a_map_that_hangs_does_not_hold_the_hook() {
    for what in ["git", "map"] {
        let folder = project();
        let place = tempfile::tempdir().unwrap();
        let tools = only_git(place.path());
        let pid = place.path().join("pid");
        if what == "git" {
            fs::remove_file(tools.join("git")).unwrap();
            let script = format!(
                "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 60\n",
                pid.display()
            );
            executable::write(tools.join("git"), script).unwrap();
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(tools.join("git"), mode).unwrap();
        } else {
            let map = folder.path().join(".mir/ontology-map.json");
            fs::remove_file(&map).unwrap();
            assert!(Command::new("mkfifo").arg(map).status().unwrap().success());
        }
        let start = Instant::now();
        let (context, stderr) = packet(folder.path(), &tools);
        let took = start.elapsed();
        assert!(
            context.contains("unavailable pins: repository_root; head; "),
            "{what}: {context}"
        );
        assert!(
            stderr.contains("hook unavailable; allowing turn to continue"),
            "{what}: {stderr}"
        );
        assert!(took < Duration::from_secs(8), "{what}: {took:?}");
        if what == "git" {
            let pid = fs::read_to_string(pid).unwrap();
            let mut look = Command::new("/bin/kill");
            look.args(["-0", pid.trim()]).stderr(Stdio::null());
            assert!(!look.status().unwrap().success(), "Git outlives the hook");
        }
    }
}
