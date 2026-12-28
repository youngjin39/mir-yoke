//! `mir settings` as a process: the cases of `fixtures/settings/cases.json`, each with its own
//! project and account home. `${RELEASE:<pointer>}` stands for a default of the release, so the
//! cases name no model that a later release changes.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

#[path = "support/account_home.rs"]
mod account_home;
use account_home::AccountHome;

/// The shared values that this build ships.
fn defaults() -> Value {
    let lock = include_str!("../../../config/model-routing.lock.json");
    serde_json::from_str::<Value>(lock).unwrap()["policy"].take()
}

/// The account file of a case: its text, or the defaults of a release with some values replaced.
fn account_text(case: &Value) -> Option<String> {
    let Some(replaced) = case["account"].as_object() else {
        return case["account"].as_str().map(str::to_owned);
    };
    let mut document = defaults();
    for (pointer, value) in replaced {
        let (parent, name) = pointer.rsplit_once('/').unwrap();
        document.pointer_mut(parent).unwrap()[name] = value.clone();
    }
    document["release"] = json!({"version": "0.9.0", "sha256": "of the defaults it wrote"});
    Some(document.to_string())
}

/// Replaces the placeholders of an expected text.
fn expected(text: &Value, project: &Path, account: &AccountHome) -> String {
    let mut text = text
        .as_str()
        .unwrap()
        .replace("${PROJECT}", project.to_str().unwrap())
        .replace("${ACCOUNT_FILE}", account.file().to_str().unwrap())
        .replace("${VERSION}", include_str!("../../../VERSION").trim());
    while let Some((before, rest)) = text.split_once("${RELEASE:") {
        let (pointer, after) = rest.split_once('}').unwrap();
        let value = defaults().pointer(pointer).unwrap().to_string();
        text = format!("{before}{value}{after}");
    }
    text
}

/// Every file below a folder with its bytes.
fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push((path.display().to_string(), fs::read(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn settings_name_the_layer_of_each_value_and_change_nothing() {
    let cases: Value = serde_json::from_str(include_str!("fixtures/settings/cases.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let name = &case["name"];
        let account = AccountHome::new();
        let temp = tempfile::tempdir().unwrap();
        // As in AccountHome: a canonical Windows path carries a verbatim prefix.
        let project = if cfg!(windows) {
            temp.path().to_owned()
        } else {
            temp.path().canonicalize().unwrap()
        };
        fs::create_dir_all(project.join(".git")).unwrap();
        for (path, text) in case["project"].as_object().into_iter().flatten() {
            let path = project.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text.as_str().unwrap()).unwrap();
        }
        if let Some(text) = account_text(case) {
            account.set(Some(&text));
        }
        let folder = project.join(case["folder"].as_str().unwrap_or(""));
        fs::create_dir_all(&folder).unwrap();
        let before = (files(&project), files(account.path()));

        let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
        command.env_clear().current_dir(folder).arg("settings");
        // HOME leads nowhere: the account file never comes from it.
        command.env("HOME", project.join("no-home"));
        #[cfg(windows)]
        for name in ["SystemRoot", "WINDIR"] {
            command.envs(std::env::var_os(name).map(|value| (name, value)));
        }
        for (name, value) in case["env"].as_object().into_iter().flatten() {
            command.env(name, value.as_str().unwrap());
        }
        for arg in case["args"].as_array().into_iter().flatten() {
            command.arg(arg.as_str().unwrap());
        }
        let output = account.apply(&mut command).output().unwrap();

        let text = |bytes| String::from_utf8(bytes).unwrap();
        let actual = (
            output.status.code().unwrap(),
            text(output.stdout),
            text(output.stderr),
        );
        let wanted = (
            case["code"].as_i64().unwrap_or(0) as i32,
            expected(&case["stdout"], &project, &account),
            expected(&case["stderr"], &project, &account),
        );
        assert_eq!(actual, wanted, "{name}");
        let after = (files(&project), files(account.path()));
        assert_eq!(after, before, "{name}: the command changed a file");
    }
}

#[test]
fn help_and_a_wrong_argument_need_no_account() {
    let main = |argv: &[&str]| {
        handoff_packet::mir_cli::settings::main(argv, || panic!("asked for the account"))
    };
    let usage = "usage: mir settings [--diff-release]\n";
    for argv in [["--help"], ["-h"]] {
        let (code, out, err) = main(&argv);
        assert_eq!((code, err.as_str()), (0, ""));
        assert!(
            out.starts_with(usage) && out.contains("Reads only."),
            "{out}"
        );
    }
    for argv in [&["set"][..], &["--diff-release", "extra"], &[""]] {
        assert_eq!(main(argv), (2, String::new(), usage.to_owned()), "{argv:?}");
    }
    let (code, out, err) = handoff_packet::mir_cli::settings::main(&[], || None);
    let expected = "[mir settings] account home unavailable\n";
    assert_eq!((code, out.as_str(), err.as_str()), (1, "", expected));
}
