//! ADR-80 rule 2: the machine's own copy of the source, under the published address.
//! The cases are shared with tests/test_local_source.py.
#![cfg(unix)] // The paths of the cases are POSIX paths.
use handoff_packet::{
    mir_cli::bootstrap_adoption::{self, Host},
    mir_core::capabilities::native,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// As the installer writes its record; with a umask of 002 a plain write is one that others may change.
fn private(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn address_and_local_copy() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/local_source_cases.json"
    ))
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let record = temp.path().join("local-source.json");
    let cases = cases["cases"].as_array().unwrap();
    assert!(cases.len() > 20);
    for case in cases {
        let _ = fs::remove_file(&record);
        if let Some(text) = case["record"].as_str() {
            private(&record, text);
        }
        let actual = native::local_copy_from(&record, case["url"].as_str().unwrap());
        if case["error"] == true {
            let message = actual.unwrap_err();
            assert!(message.contains("local source record"), "{case}: {message}");
        } else {
            assert_eq!(
                actual,
                Ok(case["copy"].as_str().map(PathBuf::from)),
                "{case}"
            );
        }
    }
}

#[test]
fn record_of_somebody_else_is_refused() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let other = temp.path().join("other.json");
    let record = temp.path().join("local-source.json");
    private(&other, r#"{"schema_version":1,"copies":{}}"#);
    assert_eq!(native::local_copy_from(&other, "https://a/b"), Ok(None));
    symlink(&other, &record).unwrap();
    assert!(native::local_copy_from(&record, "https://a/b").is_err());
    assert!(native::local_copy_from(temp.path(), "https://a/b").is_err());
    fs::set_permissions(&other, fs::Permissions::from_mode(0o620)).unwrap();
    assert!(native::local_copy_from(&other, "https://a/b").is_err());
}

#[test]
fn an_https_pin_is_placed_from_the_local_copy_and_keeps_its_digest() {
    const BYTES: &str = "synthetic evaluator\n";
    if let Ok(held) = std::env::var("LOCAL_SOURCE_WORKER") {
        let root = std::env::current_dir().unwrap();
        let target = native::host_target(
            if cfg!(target_os = "macos") {
                "Darwin"
            } else {
                "Linux"
            },
            std::env::consts::ARCH,
        )
        .unwrap();
        // Nothing listens there, and the console has no HTTPS transport of its own.
        let pin = json!({"url":"https://127.0.0.1:1/releases/native-0123/bootstrap-gate","size":20,
            "sha256":"e75a835d98bf762a52bd437cea5d6c93ffceb5019914975c6918df6f9f7e746d"});
        let lock = json!({"plugins":{"test":{}},"native_artifacts":{"bootstrap-gate":{
            "plugin":"test","install_path":"bin/bootstrap-gate","targets":{target:pin}}}});
        let source = root.join("source");
        fs::create_dir_all(source.join(".mir")).unwrap();
        fs::write(source.join(".mir/capability-lock.json"), lock.to_string()).unwrap();
        let result = bootstrap_adoption::LocalHost.install_evaluator(&root, &source, None);
        let installed = fs::read_to_string(root.join(".mir/bin/bootstrap-gate")).ok();
        assert_eq!(result.is_some(), held == "good", "{held}");
        assert_eq!(
            installed.as_deref(),
            (held == "good").then_some(BYTES),
            "{held}"
        );
        return;
    }
    for held in ["good", "tampered", "absent", "no record"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let store = root.join("own copies/native-0123");
        fs::create_dir_all(&store).unwrap();
        match held {
            "tampered" => fs::write(store.join("bootstrap-gate"), "synthetic evaluatoR\n").unwrap(),
            "absent" => (),
            _ => fs::write(store.join("bootstrap-gate"), BYTES).unwrap(),
        }
        let record = root.join("local-source.json");
        if held != "no record" {
            let copies = json!({"https://127.0.0.1:1/releases/": root.join("own copies")});
            private(
                &record,
                &json!({"schema_version":1,"copies":copies}).to_string(),
            );
        }
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "an_https_pin_is_placed_from_the_local_copy_and_keeps_its_digest",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", &root)
            .env("MIR_LOCAL_SOURCE", &record)
            .env("LOCAL_SOURCE_WORKER", held)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{held}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
