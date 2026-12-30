//! The frozen answers for a development packet. Every text and every brief file goes through the
//! hooks that a declared `development_packet_v1` profile serves without Python.
use handoff_packet::{executor_command_hooks::CommandHooks, local_bridge::BridgeConfig};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, process::Command, time::Duration};

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git").arg("-C").arg(root).args(args).status();
    assert!(status.unwrap().success(), "{args:?}");
}

/// The tracked files, and the ones that are none: deleted, untracked, a link, behind a link.
/// Says whether this host makes links.
fn seed(root: &Path) -> bool {
    let write = |name: &str, text: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    git(root, &["init", "-q"]);
    for name in [
        "src/module.rs",
        "src/deleted.rs",
        "src/direct.rs",
        "src/alias/inside.rs",
        "src2/collision.rs",
        "src/caf\u{e9}.rs",
        "src/a'quote.rs",
    ] {
        write(name, "never read\n");
    }
    git(root, &["add", "-f", "--", "src", "src2"]);
    fs::remove_file(root.join("src/deleted.rs")).unwrap();
    write("src/untracked.rs", "untracked\n");
    write(
        "config/mir-executor.local.json",
        &json!({"verifiers": {"offline": ["offline"]},
            "development_packet": {"ref_prefixes": ["src/"]},
            "native_policy": {"version": 1, "brief_profile": {"name": "development_packet_v1"}}})
        .to_string(),
    );
    fs::remove_file(root.join("src/direct.rs")).unwrap();
    if link("module.rs", &root.join("src/direct.rs"), false).is_err() {
        return false;
    }
    fs::remove_dir_all(root.join("src/alias")).unwrap();
    write("actual/inside.rs", "behind a link\n");
    link("../actual", &root.join("src/alias"), true).unwrap();
    true
}

#[cfg(unix)]
fn link(target: &str, path: &Path, _folder: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}
#[cfg(windows)]
fn link(target: &str, path: &Path, folder: bool) -> std::io::Result<()> {
    // Windows follows no link whose target has `/`.
    let target = target.replace('/', "\\");
    if folder {
        std::os::windows::fs::symlink_dir(target, path)
    } else {
        std::os::windows::fs::symlink_file(target, path)
    }
}

#[test]
fn every_recorded_packet_is_accepted_or_refused() {
    let record: Value =
        serde_json::from_str(include_str!("fixtures/executor_development_packet.json")).unwrap();
    let list = |key: &str| record[key].as_array().unwrap();
    assert_eq!((list("cases").len(), list("file_cases").len()), (89, 5));
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let links = seed(&root);
    let config = BridgeConfig {
        interpreter: root.join("no-python"),
        target_root: root.clone(),
        bridge_script: root.join("no-bridge"),
        environment: BTreeMap::new(),
        timeout: Duration::from_secs(10),
    };
    let mut hooks = CommandHooks::start_in(config, &root).unwrap().unwrap();
    let place = json!({"$type": "path", "value": root});
    let mut answer = |brief: Value| {
        let mut call = |hook: &str, value: Value| {
            let reply = hooks.call(hook, vec![value, place.clone()], json!({}));
            let mut reply = reply.unwrap();
            if reply["ok"] == true {
                Ok(reply["result"].take())
            } else {
                Err(json!({"kind": reply["error"]["type"], "message": reply["error"]["message"]}))
            }
        };
        match call("validate_brief", brief) {
            Ok(value) => {
                let rendered = call("render_brief", value.clone()).unwrap();
                json!({"value": value, "rendered": rendered})
            }
            Err(refusal) => refusal,
        }
    };
    let expected = |case: &Value| {
        let mut case = case.clone();
        for key in ["name", "text", "raw"] {
            case.as_object_mut().unwrap().remove(key);
        }
        case
    };
    for case in list("cases") {
        if !links && ["refs_16", "refs_17"].contains(&case["name"].as_str().unwrap()) {
            continue;
        }
        assert_eq!(
            answer(case["text"].clone()),
            expected(case),
            "{}",
            case["name"]
        );
    }
    for case in list("file_cases") {
        let brief = root.join("brief.json");
        fs::write(&brief, case["raw"].as_str().unwrap()).unwrap();
        let brief = json!({"$type": "path", "value": brief});
        assert_eq!(answer(brief), expected(case), "{}", case["name"]);
    }
}
