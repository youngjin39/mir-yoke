//! `mir ontology` on small invented projects: what a gate or an agent gets from it.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/kettle.rs"]
mod kettle;

use handoff_packet::user_runtime_install::sha256_bytes;
use kettle::{CONTRACT, checkout, fixture, program, project, write};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

fn mir(folder: &Path, argv: &[&str]) -> Command {
    let mut command = program(env!("CARGO_BIN_EXE_mir"), folder);
    command.arg("ontology").args(argv);
    command
}

fn answer(output: Output) -> (Option<i32>, String, String) {
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (
        output.status.code(),
        text(output.stdout),
        text(output.stderr),
    )
}

#[test]
fn a_gate_gets_the_answers_of_the_starter() {
    let fixture = fixture();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 29);
    let contract = sha256_bytes(&fs::read(checkout().join(CONTRACT)).unwrap());
    let time = regex::Regex::new(r#"("observed_at": )"[0-9T:.-]+Z""#).unwrap();
    let mut wrong = Vec::new();
    for case in cases {
        let folder = project();
        let root = folder.path().canonicalize().unwrap();
        write(&root, &case["change"]);
        let argv: Vec<_> = case["argv"].as_array().unwrap().iter().collect();
        let argv: Vec<_> = argv.iter().map(|word| word.as_str().unwrap()).collect();
        let before = files(&root);
        let mut command = mir(&root, &argv);
        command.current_dir(root.join(case["cwd"].as_str().unwrap_or_default()));
        let (code, stdout, stderr) = answer(command.output().unwrap());
        let stdout = stdout
            .replace(root.to_str().unwrap(), "@ROOT@")
            .replace(&contract, "@CONTRACT@");
        let got = json!([code, time.replace_all(&stdout, "$1\"@TIME@\""), stderr]);
        if got != case["want"] {
            wrong.push(format!(
                "{}\n  got {got}\n want {}",
                case["id"], case["want"]
            ));
        }
        assert_eq!(files(&root), before, "{} wrote", case["id"]);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Every file of the project and of its Git folder, with its bytes.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.display().to_string(), fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// An archive of a project has no Git folder; a project may also lie in a folder of another one.
#[test]
fn the_project_is_the_nearest_folder_with_a_map_or_with_git() {
    let folder = project();
    let inner = folder.path().join("samples/teapot");
    let mut files = fixture()["files"].clone();
    files[".mir/repo-profile.toml"] = json!("slug = \"teapot\"\n");
    write(&inner, &files);
    let (code, stdout, _) = answer(mir(&inner.join("src"), &["mapping"]).output().unwrap());
    assert!(
        code == Some(1) && stdout.contains("ERROR /namespace: namespace mismatch"),
        "{stdout}"
    );
    // A repository without a map is its own project, not a part of the one around it.
    let bare = folder.path().join("samples/bare");
    fs::create_dir_all(bare.join(".git")).unwrap();
    let (code, stdout, _) = answer(mir(&bare, &["mapping"]).output().unwrap());
    assert!(
        code == Some(2) && stdout.contains("samples/bare/.mir/ontology-map.json'"),
        "{stdout}"
    );
}

/// The repository that supplies the contract is checked against its own file.
#[test]
fn a_repository_that_supplies_the_contract_uses_its_own() {
    let folder = project();
    let contract = fs::read_to_string(checkout().join(CONTRACT)).unwrap();
    let mut contract: Value = serde_json::from_str(&contract).unwrap();
    contract["version"] = json!("1.9.0");
    write(folder.path(), &json!({ CONTRACT: contract.to_string() }));
    let (code, stdout, _) = answer(mir(folder.path(), &["mapping"]).output().unwrap());
    let last = "0 errors, 1 warnings; contract 1.9.0, mapping 1.1.0\n";
    assert!(code == Some(0) && stdout.ends_with(last), "{stdout}");
}

/// The names stand behind some ten thousand lines, as in the largest modules of real projects.
#[test]
fn a_name_far_down_in_a_long_source_is_found() {
    let folder = project();
    let source = fixture()["files"]["src/boil.py"]
        .as_str()
        .unwrap()
        .to_owned();
    let long = "    water = water + 1\n".repeat(30_000) + &source;
    write(folder.path(), &json!({ "src/boil.py": long }));
    let (code, stdout, _) = answer(mir(folder.path(), &["mapping"]).output().unwrap());
    assert!(
        code == Some(0) && stdout.contains("\n0 errors, "),
        "{stdout}"
    );
}

#[test]
fn the_help_names_every_command() {
    let folder = tempfile::tempdir().unwrap();
    for argv in [["--help"].as_slice(), &["mapping", "-h"], &["mk", "--help"]] {
        let (code, stdout, stderr) = answer(mir(folder.path(), argv).output().unwrap());
        assert_eq!((code, stderr.as_str()), (Some(0), ""), "{argv:?}");
        for word in [
            "mapping",
            "impact",
            "lookup",
            "mk query",
            "mk feedback",
            "exit",
        ] {
            assert!(stdout.contains(word), "{word}: {stdout}");
        }
    }
}

/// `mk` with the invented server of the Python client's tests, which plays one `mode`.
fn ask(folder: &Path, mode: &str, seconds: f64, argv: &[&str]) -> Command {
    let peer = checkout().join("tests/fixtures/ontology_mcp_server.py");
    let peer = peer.canonicalize().unwrap();
    let config = folder.join("supply.json");
    let home = folder.join("server");
    fs::create_dir_all(&home).unwrap();
    let binding = json!({ "memory_keeper": {
        "command": ["python3", "-I", "-B", peer, mode], "cwd": home, "timeout_sec": seconds,
    }});
    fs::write(&config, binding.to_string()).unwrap();
    let root = folder.join("kettle");
    fs::create_dir_all(root.join(".git")).unwrap();
    let mut command = mir(&root, &["mk"]);
    command
        .args(argv)
        .env("MIR_KNOWLEDGE_SUPPLY_CONFIG", config)
        .env("SERVICE_TOKEN", "x");
    command
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "{what}");
        sleep(Duration::from_millis(10));
    }
}

/// The server's process number once it runs.
fn server(folder: &Path) -> String {
    let pid = folder.join("server/pid");
    let read = || fs::read_to_string(&pid).unwrap_or_default();
    wait_for("the server does not start", || !read().is_empty());
    read()
}

fn runs(pid: &str) -> bool {
    let mut look = Command::new("/bin/kill");
    look.args(["-0", pid]).stderr(Stdio::null());
    look.status().unwrap().success()
}

#[test]
fn a_question_reaches_the_memory_keeper_and_its_server_ends() {
    let pack = "{\"schema_version\": \"mir-context-pack-v1\", \"nodes\": [{\"title\": \
                \"Fixture\", \"namespace\": \"ns:core\"}], \"citations\": [], \"degradation\": []}\n";
    let empty = "{\"status\": \"empty\", \"reason\": \"ContextPack contains no nodes\"}\n";
    let failed = "{\"status\": \"unavailable\", \"reason\": \"MCP exchange failed\"}\n";
    let late = "{\"status\": \"unavailable\", \"reason\": \"MCP request timed out\"}\n";
    let rated = "{\"node_ref\": \"n1\", \"verdict\": \"used\"}\n";
    for (mode, seconds, argv, want) in [
        ("ok", 20.0, ["query", "how hot"].as_slice(), (0, pack)),
        ("ok", 20.0, &["feedback", "n1", "used"], (0, rated)),
        ("empty", 20.0, &["query", "how hot"], (2, empty)),
        // The word for "go on without it" may stand behind the question.
        ("empty", 20.0, &["query", "how hot", "--soft"], (0, empty)),
        (
            "malformed",
            20.0,
            &["query", "how hot", "--soft"],
            (0, failed),
        ),
        ("timeout", 1.0, &["query", "how hot"], (2, late)),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let output = ask(folder.path(), mode, seconds, argv).output().unwrap();
        let (code, stdout, stderr) = answer(output);
        let got = (code.unwrap(), stdout.as_str());
        assert_eq!((got, stderr.as_str()), (want, ""), "{mode} {argv:?}");
        assert!(start.elapsed() < Duration::from_secs(20), "{mode}");
        assert!(
            !runs(&server(folder.path())),
            "{mode}: the server still runs"
        );
        // No secret of the caller reaches the server.
        let names = fs::read_to_string(folder.path().join("server/env.json")).unwrap();
        assert!(
            names.contains("PATH") && !names.contains("SERVICE_TOKEN"),
            "{names}"
        );
        let sent = fs::read_to_string(folder.path().join("server/messages.jsonl")).unwrap();
        assert!(sent.contains("\"name\": \"kettle-agent\""), "{sent}");
    }
}

/// Without settings of this account there is nothing to ask, and that is an answer.
#[test]
fn a_question_without_settings_is_answered_as_unavailable() {
    let folder = project();
    let want =
        "{\"status\": \"unavailable\", \"reason\": \"host-local configuration is missing\"}\n";
    for (argv, code) in [
        (["mk", "query", "how hot"].as_slice(), 2),
        (&["mk", "query", "how hot", "--soft"], 0),
    ] {
        let got = answer(mir(folder.path(), argv).output().unwrap());
        assert_eq!(got, (Some(code), want.into(), String::new()), "{argv:?}");
    }
    let (code, stdout, stderr) = answer(mir(folder.path(), &["mk", "query"]).output().unwrap());
    let last = "mir ontology mk: error: the following arguments are required: query\n";
    assert_eq!((code, stdout.as_str()), (Some(2), ""));
    assert!(stderr.ends_with(last), "{stderr}");
}

/// A caller that gives up sends an interrupt; the server has its own group and would stay.
#[test]
fn an_interrupted_question_leaves_no_server_behind() {
    for (signal, code) in [("-INT", 130), ("-TERM", 143)] {
        let folder = tempfile::tempdir().unwrap();
        let mut command = ask(
            folder.path(),
            "timeout",
            60.0,
            &["query", "how hot", "--soft"],
        );
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = server(folder.path());
        let sent = folder.path().join("server/messages.jsonl");
        wait_for("no question", || {
            fs::read_to_string(&sent).is_ok_and(|text| text.contains("tools/call"))
        });
        assert!(runs(&pid));
        let start = Instant::now();
        let stop = Command::new("/bin/kill")
            .args([signal, &child.id().to_string()])
            .status();
        assert!(stop.unwrap().success());
        let (got, stdout, stderr) = answer(child.wait_with_output().unwrap());
        assert_eq!(
            (got, stdout.as_str(), stderr.as_str()),
            (Some(code), "", ""),
            "{signal}"
        );
        assert!(!runs(&pid), "{signal}: the server still runs");
        // Not at the end of the question's own minute.
        assert!(start.elapsed() < Duration::from_secs(20), "{signal}");
    }
}
