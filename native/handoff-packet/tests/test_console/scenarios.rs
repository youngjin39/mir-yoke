use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

const CONTRACT: &str = "harness/project-tests.json";
const KIT: &str = "harness/project-agent-kit.json";
const REQUEST: &str = r#"{"v":1,"kind":"inspect","source":{"working":true,"add":[]}}"#;
const PROJECTS: [&str; 5] = [
    "sample-app-a",
    "sample-app-b",
    "sample-app-c",
    "sample-documents",
    "sample-pipeline",
];

fn fixture(slug: &str) -> TempDir {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path().join(slug);
    for dir in [".git", "scripts", "harness"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(
        root.join("harness/project-hooks.json"),
        include_bytes!("../../../../recipes/project-agent-kit/central/harness/project-hooks.json"),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".mir/\n").unwrap();
    tree
}

// Synthetic account records. Only the four root commands are candidates.
fn kit(root: &Path, slug: &str) {
    let raw = include_str!("../fixtures/kit-record/form5.json")
        .replace("cedar-fixture", slug)
        .replace(
            "\"python3\",\n      \"scripts/generate_agent_derivatives.py\",",
            concat!(
                "\"scripts/mir.sh\",\n      \"generate-derivatives\",\n",
                "      \"--project-root\",\n      \".\",\n      \"--composition\","
            ),
        );
    fs::write(root.join(KIT), raw).unwrap();
    fs::write(
        root.join("scripts/mir.sh"),
        include_bytes!("../../../../recipes/project-agent-kit/central/scripts/mir.sh"),
    )
    .unwrap();
}

fn custom() -> Value {
    json!({"v":1,"kind":"contract","project":"demo","scratch":"private","checks":[{
        "id":"demo.unit","level":"unit","claim":"product",
        "command":{"argv":["scripts/probe","\u{d55c} \u{ae00}"]},"cwd":".","adapter":"validator",
        "recipe":"local","timeout_s":180,"admission":"auto"
    }]})
}

#[cfg(unix)]
fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn init(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .args(args)
        .arg(root)
        .env("MIR_CAPABILITY_HOME", root.join("absent"))
        .output()
        .unwrap()
}
fn call(root: &Path, args: &[&str], input: &[u8], code: i32) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mir"))
        .arg("test")
        .args(args)
        .current_dir(root)
        .env("PATH", root.join("scripts"))
        .env("PYTHONIOENCODING", "ascii")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}
fn view(root: &Path) -> Value {
    call(root, &["inspect"], REQUEST.as_bytes(), 0)
}

#[test]
fn five_kits_seed_only_references_and_repeat_preserves_bytes() {
    for slug in PROJECTS {
        let tree = fixture(slug);
        let root = tree.path().join(slug);
        kit(&root, slug);
        let plan = init(&root, &["plan", "--tests", "--json"]);
        assert_eq!(plan.status.code(), Some(0), "{plan:?}");
        let report: Value = serde_json::from_slice(&plan.stdout).unwrap();
        let proposal = &report["tests"]["contract"];
        assert_eq!(proposal["project"], slug, "{report}");
        assert_eq!(report["tests"]["action"], "create");
        assert!(!root.join(CONTRACT).exists());
        let applied = init(&root, &["apply", "--tests"]);
        assert!(applied.status.success(), "{applied:?}");
        let bytes = fs::read(root.join(CONTRACT)).unwrap();
        assert_eq!(&serde_json::from_slice::<Value>(&bytes).unwrap(), proposal);
        assert!(!String::from_utf8_lossy(&bytes).contains("scripts/"));
        let v = view(&root);
        assert_eq!(v["checks"].as_array().unwrap().len(), 4);
        let record: Value = serde_json::from_slice(&fs::read(root.join(KIT)).unwrap()).unwrap();
        for key in ["generated_parity", "lint", "build", "test"] {
            let row = v["checks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["check"]["command"] == json!({"kit":key}))
                .unwrap();
            assert_eq!(row["resolved"], record["commands"][key]);
            // The first one starts `scripts/mir.sh`, which has no right to run here. Windows has no
            // such right, and Git Bash starts the script.
            let starts = cfg!(windows) && key == "generated_parity";
            assert_eq!(row["effective"], ["blocked", "auto"][usize::from(starts)]);
        }
        let repeat = init(&root, &["apply", "--tests"]);
        assert!(repeat.status.success(), "{repeat:?}");
        assert!(String::from_utf8_lossy(&repeat.stdout).contains("tests: skip"));
        assert_eq!(fs::read(root.join(CONTRACT)).unwrap(), bytes);
        assert!(!root.join(".mir/repo-profile.toml").exists());
        assert!(!root.join(".claude").exists());
    }
}

// The whole way of a new project: the draft, the view of its checks, and one run of each.
#[test]
fn every_check_of_a_draft_runs_without_an_edit() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    kit(&root, "demo");
    let applied = init(&root, &["apply", "--tests"]);
    assert!(applied.status.success(), "{applied:?}");
    let draft = fs::read(root.join(CONTRACT)).unwrap();
    // What the two scripts of the Kit do is not the subject. `build` fails.
    for script in ["verify.sh", "mir.sh"] {
        let path = root.join("scripts").join(script);
        crate::run::executable::write(&path, "#!/bin/sh\necho \"$1\" >>ran\n[ \"$1\" != build ]\n")
            .unwrap();
        #[cfg(unix)]
        executable(&path);
    }
    let v = view(&root);
    let mut seen = Vec::new();
    for row in v["checks"].as_array().unwrap() {
        assert_eq!(row["runnable"], true, "{row}");
        let id = row["check"]["id"].as_str().unwrap();
        let request = json!({"v":1,"kind":"run","project":v["project"],"contract":v["contract"],
            "input":null,"policy":null,"source":v["source"],"level":row["check"]["level"],
            "ids":[id],"test":null});
        let (code, status) = if id == "kit.build" {
            (1, "failed")
        } else {
            (0, "passed")
        };
        let result = call(&root, &["run"], request.to_string().as_bytes(), code);
        assert_eq!(result["status"], status, "{result}");
        assert_eq!(result["observed"], "exit-code");
        seen.push(id);
    }
    assert_eq!(
        seen,
        ["kit.test", "kit.build", "kit.lint", "kit.generated_parity"]
    );
    let ran = fs::read_to_string(root.join("ran")).unwrap();
    assert_eq!(ran, "test\nbuild\nlint\ngenerate-derivatives\n");
    assert_eq!(fs::read(root.join(CONTRACT)).unwrap(), draft);
}

#[test]
fn changed_kit_is_stale_even_if_the_sidecar_did_not_change() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    kit(&root, "demo");
    let mut c = custom();
    c["checks"][0]["command"] = json!({"kit":"test"});
    fs::write(root.join(CONTRACT), c.to_string()).unwrap();
    let before = view(&root);
    let bytes = fs::read_to_string(root.join(KIT))
        .unwrap()
        .replace("\"test\"\n    ]", "\"other\"\n    ]");
    fs::write(root.join(KIT), bytes).unwrap();
    let after = view(&root);
    assert_ne!(before["contract"], after["contract"]);
    assert_eq!(after["checks"][0]["reason"], "stale-kit");
    assert_eq!(after["checks"][0]["resolved"], Value::Null);
    assert!(!init(&root, &["apply", "--tests"]).status.success());
}

#[test]
fn five_kinds_without_commands_create_an_empty_draft_only_on_request() {
    for kind in ["app", "consultation", "documents", "operations", "pipeline"] {
        let tree = fixture("demo");
        let root = tree.path().join("demo");
        fs::remove_dir_all(root.join("harness")).unwrap();
        let args = ["apply", "--kind", kind, "--tests"];
        let result = init(&root, &args);
        assert!(result.status.success(), "{result:?}");
        let v = view(&root);
        assert_eq!(v["checks"], json!([]));
        assert!(v["gaps"].as_array().unwrap().contains(&json!("no-checks")));
    }
}

#[test]
fn a_draft_takes_its_project_from_the_kit_then_the_profile_then_the_folder() {
    for (folder, profile, kitted, project) in [
        (
            "01.demo",
            Some("[repo]\nslug = \"demo\"\n"),
            false,
            Some("demo"),
        ),
        (
            "folder",
            Some("[repo]\nslug = \"demo\"\n"),
            true,
            Some("from-kit"),
        ),
        (
            "folder",
            Some("[repo]\nslug = \"Not An Id\"\n"),
            false,
            Some("folder"),
        ),
        ("folder", Some("[repo\n"), false, Some("folder")),
        ("folder", None, false, Some("folder")),
        ("01.demo", Some("[repo]\nname = \"demo\"\n"), false, None),
        ("01.demo", None, false, None),
    ] {
        let tree = fixture(folder);
        let root = tree.path().join(folder);
        if kitted {
            kit(&root, "from-kit");
        }
        if let Some(profile) = profile {
            fs::create_dir_all(root.join(".mir")).unwrap();
            fs::write(root.join(".mir/repo-profile.toml"), profile).unwrap();
        }
        let plan: Value =
            serde_json::from_slice(&init(&root, &["plan", "--tests", "--json"]).stdout).unwrap();
        let tests = &plan["tests"];
        assert_eq!(
            tests["contract"]["project"],
            json!(project),
            "{folder} {profile:?}"
        );
        let reason = if project.is_none() {
            json!("invalid-project")
        } else {
            Value::Null
        };
        assert_eq!(tests["reason"], reason, "{folder} {profile:?}");
    }
}

#[test]
fn missing_contract_suggests_without_execution_or_writes() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    kit(&root, "demo");
    let r = call(&root, &["inspect"], REQUEST.as_bytes(), 3);
    assert_eq!(r["reason"], "missing-contract");
    assert!(r["gaps"].as_array().unwrap().contains(&json!("kit.test")));
    assert!(!root.join(CONTRACT).exists());
}

#[test]
fn custom_declaration_is_preserved_and_never_executed() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    let bytes = serde_json::to_vec_pretty(&custom()).unwrap();
    fs::write(root.join(CONTRACT), &bytes).unwrap();
    let v = view(&root);
    assert_eq!(v["checks"][0]["reason"], "tool-missing");
    fs::write(root.join("scripts/probe"), "#!/bin/sh\n: >ran\n").unwrap();
    #[cfg(unix)]
    executable(&root.join("scripts/probe"));
    let v = view(&root);
    assert_eq!(v["kind"], "view");
    assert_eq!(v["checks"][0]["check"], custom()["checks"][0]);
    assert_eq!(
        v["checks"][0]["resolved"],
        json!(["scripts/probe", "\u{d55c} \u{ae00}"])
    );
    // Windows starts a program by its ending, and this file has none.
    let expected = if cfg!(windows) {
        ["blocked", "tool-not-executable"]
    } else {
        ["auto", "backend-unavailable"]
    };
    let row = &v["checks"][0];
    assert_eq!([&row["effective"], &row["reason"]], expected);
    assert_eq!(v["backend"], Value::Null);
    assert!(init(&root, &["apply", "--tests"]).status.success());
    assert_eq!(fs::read(root.join(CONTRACT)).unwrap(), bytes);
    assert!(!root.join("ran").exists());
}

#[test]
fn invalid_requests_are_closed_and_bounded() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    for input in [
        REQUEST.replace("true", "false"),
        REQUEST.replace("[]", r#"["a","A"]"#),
        REQUEST.replace("[]", r#"["../a"]"#),
        REQUEST.replace("[]", r#"["a//b"]"#),
        REQUEST.replace("1", "1.0"),
        REQUEST.replace("1", "2"),
        REQUEST.replace("true", r#"true,"working":true"#),
        REQUEST.replace("true", r#"true,"path":"x""#),
        format!("{REQUEST}{}", " ".repeat(65536)),
    ] {
        assert_eq!(
            call(&root, &["inspect"], input.as_bytes(), 2)["status"],
            "invalid"
        );
    }
}

#[test]
fn malformed_contracts_block_apply_without_repair() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    let s = custom().to_string();
    let mut dup = custom();
    dup["checks"] = json!([dup["checks"][0], dup["checks"][0]]);
    for bad in [
        dup.to_string(),
        s.replace("\"v\":1", "\"v\":2"),
        s.replace("180", "180.0"),
        s.replace("180", "3601"),
        s.replace("180", r#"1,"timeout_s":2"#),
        s.replace("\".\"", "\"a/./b\""),
        s.replace("scripts/probe", "../probe"),
        s.replace("scripts/probe", r#"p\u0000"#),
        s.replace("\"argv\"", r#""kit":"test","argv""#),
        s.replace("private", "shared"),
        s.replace("unit", "unknown"),
        format!("{s}{}", " ".repeat(262144)),
    ] {
        fs::write(root.join(CONTRACT), &bad).unwrap();
        let plan = init(&root, &["plan", "--tests", "--json"]);
        assert_eq!(plan.status.code(), Some(3), "{plan:?}");
        let report: Value = serde_json::from_slice(&plan.stdout).unwrap();
        assert_eq!(report["tests"]["action"], "refuse", "{report}");
        assert_eq!(report["tests"]["path"], CONTRACT);
        assert_eq!(report["git"], "root");
        assert_eq!(
            call(&root, &["inspect"], REQUEST.as_bytes(), 2)["status"],
            "invalid"
        );
        assert!(!init(&root, &["apply", "--tests"]).status.success());
        assert_eq!(fs::read_to_string(root.join(CONTRACT)).unwrap(), bad);
    }
}

#[test]
fn no_implicit_seeding_or_refresh_on_update() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    assert!(init(&root, &["apply"]).status.success());
    assert!(!root.join(CONTRACT).exists());
    let receipt = root.join(".mir/bootstrap-receipt.json");
    let original = fs::read(&receipt).unwrap();
    assert!(init(&root, &["apply", "--tests"]).status.success());
    assert_eq!(fs::read(receipt).unwrap(), original);
    let draft = fs::read(root.join(CONTRACT)).unwrap();
    kit(&root, "demo");
    assert!(init(&root, &["apply", "--tests"]).status.success());
    assert_eq!(fs::read(root.join(CONTRACT)).unwrap(), draft);
    assert_eq!(view(&root)["checks"], json!([]));
}

#[test]
fn changed_preview_and_duplicate_kit_keys_refuse_creation() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    let out = init(&root, &["plan", "--tests", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let p: Value = serde_json::from_slice(&out.stdout).unwrap();
    let digest = p["tests"]["digest"].as_str().unwrap();
    kit(&root, "demo");
    assert!(
        !init(&root, &["apply", "--tests", "--tests-plan", digest])
            .status
            .success()
    );
    assert!(!root.join(CONTRACT).exists());
    let record = fs::read_to_string(root.join(KIT))
        .unwrap()
        .replace("\"test\":", r#""te\u0073t":[],"test":"#);
    fs::write(root.join(KIT), record).unwrap();
    let out = init(&root, &["apply", "--tests"]);
    assert!(!out.status.success());
    assert!(!root.join(CONTRACT).exists());
}

#[cfg(unix)]
#[test]
fn swapped_parent_or_leaf_cannot_redirect_apply() {
    use handoff_packet::init_plan::{PlanOptions, plan_with_tests};
    use std::os::unix::fs::symlink;
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    let outside = tree.path().join("outside");
    let saved = plan_with_tests(&root, None, &PlanOptions::default());
    assert!(saved.tests_digest().is_some());
    let out = init(&root, &["plan", "--tests"]);
    assert!(out.status.success(), "{out:?}");
    fs::rename(root.join("harness"), &outside).unwrap();
    symlink(&outside, root.join("harness")).unwrap();
    assert!(saved.apply_tests().is_err());
    assert!(!init(&root, &["apply", "--tests"]).status.success());
    assert!(!outside.join("project-tests.json").exists());
    fs::remove_file(root.join("harness")).unwrap();
    fs::rename(&outside, root.join("harness")).unwrap();
    symlink(&outside, root.join(CONTRACT)).unwrap();
    assert!(saved.apply_tests().is_err());
    assert!(!init(&root, &["apply", "--tests"]).status.success());
    assert!(!outside.exists());
}

#[test]
fn run_and_show_take_one_closed_request() {
    let tree = fixture("demo");
    for args in [&["run"][..], &["show", "id"]] {
        let r = call(&tree.path().join("demo"), args, b"{}", 2);
        assert_eq!(r["op"], args[0]);
        assert_eq!(r["reason"], "invalid-request");
    }
}

#[test]
fn only_root_commands_resolve_and_bare_tools_are_unpinned() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    let mut c = custom();
    let mut reference = c["checks"][0].clone();
    reference["id"] = json!("ref");
    reference["command"] = json!({"kit":"test"});
    c["checks"][0]["command"] = json!({"argv":["probe","arg"]});
    c["checks"].as_array_mut().unwrap().push(reference);
    fs::write(root.join(CONTRACT), c.to_string()).unwrap();
    fs::write(root.join(KIT),r#"{"schema_version":5,"project_slug":"demo","commands":{},"common_harness":{"commands":{"test":["scripts/verify.sh","test"]}}}"#).unwrap();
    let v = view(&root);
    assert_eq!(v["checks"][0]["reason"], "tool-unpinned");
    assert_eq!(v["checks"][1]["reason"], "missing-command");
    assert_eq!(v["checks"][1]["resolved"], Value::Null);
    fs::write(
        root.join(KIT),
        r#"{"schema_version":5,"commands":{"test":[],"te\u0073t":[]}}"#,
    )
    .unwrap();
    assert_eq!(
        call(&root, &["inspect"], REQUEST.as_bytes(), 2)["reason"],
        "invalid-kit"
    );
}

#[test]
fn contract_hash_binds_exact_bytes_and_commit_source_is_only_a_request() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    let bytes = br#"{"v":1,"kind":"contract","project":"demo","scratch":"private","checks":[]}"#;
    fs::write(root.join(CONTRACT), bytes).unwrap();
    let src = json!({"commit":"a".repeat(40)});
    let request = json!({"v":1,"kind":"inspect","source":src});
    let v = call(&root, &["inspect"], request.to_string().as_bytes(), 0);
    assert_eq!(
        v["contract"],
        "a7ccee42dd406018c743654f3ceb71a80ad884ea9f490e7bc8f3f708b57e97c9"
    );
    assert_eq!(v["source"], src);
    assert_eq!(v["input"], Value::Null);
    assert_eq!(v["policy"], Value::Null);
    fs::write(root.join(CONTRACT), [bytes.as_slice(), b"\n"].concat()).unwrap();
    assert_ne!(view(&root)["contract"], v["contract"]);
}

#[test]
fn matched_preview_creates_once_and_changed_custom_bytes_are_a_conflict() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    let plan = || {
        let out = init(&root, &["plan", "--tests", "--json"]);
        assert!(out.status.success(), "{out:?}");
        let p: Value = serde_json::from_slice(&out.stdout).unwrap();
        p["tests"]["digest"].as_str().unwrap().to_owned()
    };
    let digest = plan();
    assert!(
        init(&root, &["apply", "--tests", "--tests-plan", &digest])
            .status
            .success()
    );
    let digest = plan();
    let bytes = custom().to_string();
    fs::write(root.join(CONTRACT), &bytes).unwrap();
    assert!(
        !init(&root, &["apply", "--tests", "--tests-plan", &digest])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(root.join(CONTRACT)).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn hardlinks_and_case_aliases_block_read_and_creation() {
    let tree = fixture("demo");
    let root = tree.path().join("demo");
    let other = root.join("harness/PROJECT-TESTS.json");
    fs::write(&other, custom().to_string()).unwrap();
    assert!(!init(&root, &["apply", "--tests"]).status.success());
    fs::rename(other, root.join(CONTRACT)).unwrap();
    fs::hard_link(root.join(CONTRACT), root.join("other")).unwrap();
    assert_eq!(
        call(&root, &["inspect"], REQUEST.as_bytes(), 3)["reason"],
        "unsafe-path"
    );
    assert!(!init(&root, &["apply", "--tests"]).status.success());
}

#[cfg(unix)]
#[test]
fn alias_above_target_matches_plain_plan_and_apply() {
    let tree = fixture("demo");
    let base = tree.path().canonicalize().unwrap();
    let root = base.join("demo");
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&base, &alias).unwrap();
    let via = alias.join("demo");
    let args = ["plan", "--tests", "--json"];
    let plain = init(&root, &args);
    assert!(plain.status.success());
    assert_eq!(init(&via, &args), plain);
    let apply = ["apply", "--tests"];
    let other = fixture("demo");
    let physical = other.path().canonicalize().unwrap().join("demo");
    let plain = init(&physical, &apply);
    assert!(plain.status.success());
    let contract = fs::read(physical.join(CONTRACT)).unwrap();
    assert_eq!(init(&via, &apply), plain);
    assert_eq!(fs::read(root.join(CONTRACT)).unwrap(), contract);
    let linked = base.join("linked");
    std::os::unix::fs::symlink(root, &linked).unwrap();
    let refused = init(&linked, &args);
    assert_eq!(
        serde_json::from_slice::<Value>(&refused.stdout).unwrap()["reason"],
        "unsafe-path"
    );
}

#[test]
fn apply_refusal_names_the_target_as_given() {
    for (spelling, inside) in [
        ("./demo", false),
        ("./demo", true),
        (".", false),
        (".", true),
    ] {
        let tree = fixture("demo");
        let base = tree.path().canonicalize().unwrap();
        let root = base.join("demo");
        fs::remove_dir(root.join(".git")).unwrap();
        if inside {
            fs::create_dir(base.join(".git")).unwrap();
        }
        let out = Command::new(env!("CARGO_BIN_EXE_mir-init"))
            .args(["apply", spelling, "--tests"])
            .current_dir(if spelling == "." { &root } else { &base })
            .env("MIR_CAPABILITY_HOME", root.join("absent"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!("mir-init: apply: {spelling} is not the root of a Git work tree\n")
        );
        assert!(!root.join(CONTRACT).exists());
    }
}
