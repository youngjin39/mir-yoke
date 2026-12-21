#![cfg(unix)]
use std::{fs, path::Path, process::Command};

#[test]
fn role_projection_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cases = root.join("tests/fixtures/role-projection");
    let mut cases: Vec<_> = fs::read_dir(cases)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    cases.sort();
    assert_eq!(cases.len(), 35);
    for case in cases {
        let output = Command::new(
            std::env::var("ROLE_PROJECTION_PYTHON").unwrap_or_else(|_| "python3".into()),
        )
        .arg(root.join("tests/role_projection_driver.py"))
        .arg(&case)
        .arg(env!("CARGO_BIN_EXE_mir"))
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}\n{}",
            case.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
