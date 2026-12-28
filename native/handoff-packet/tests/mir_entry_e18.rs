//! Literal reference records are frozen before replay at the same synthetic paths.
#![cfg(unix)]
use handoff_packet::mir_cli::bootstrap::{self as b, CapabilityOutput};
use std::{
    fs,
    io::Write,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::Command,
};

/// What the provider of the pinned Python does in these records, in place of the account installer.
fn installer(argv: &[String]) -> CapabilityOutput {
    let lock = Path::new(".mir/capability-lock.json");
    let mode = fs::read_to_string("provider-mode").unwrap_or_default();
    let refused = argv[0] == "finalize" && mode == "error";
    if argv[0] == "sync" {
        let body = r#"{"schema_version": 1, "source": {"commit": "COMMIT"}, "plugins": {"mir-core": {}}, "agents": {}, "profile": "PROFILE", "registration": {"status": "active"}}"#;
        let body = body.replace("COMMIT", &"a".repeat(40));
        fs::write(lock, body.replace("PROFILE", &argv[2])).unwrap();
    } else if mode == "inactive" {
        let body = fs::read_to_string(lock).unwrap();
        fs::write(lock, body.replace("\"active\"", "\"pending\"")).unwrap();
    } else if Path::new("../inject.py").exists() {
        let python = std::env::current_exe().unwrap().with_file_name("python");
        let ran = Command::new(python).args(["-I", "../inject.py"]).status();
        assert!(ran.unwrap().success());
    }
    let told = if refused {
        "ERROR: synthetic finalize refusal\n"
    } else {
        ""
    };
    CapabilityOutput {
        code: refused.into(),
        stdout: "".into(),
        stderr: told.into(),
    }
}
/// Not a test of its own: `mir bootstrap` with that stand-in, for `native` in the generators.
#[test]
fn bootstrap_with_a_stand_in() {
    let Ok(argv) = std::env::var("MIR_STAND_IN") else {
        return;
    };
    let argv: Vec<String> = serde_json::from_str(&argv).unwrap();
    // The two streams go to files beside the program, without a word of the test runner.
    let beside = std::env::current_exe().unwrap();
    for (name, descriptor) in [("stdout", 1), ("stderr", 2)] {
        let file = fs::File::create(beside.with_file_name("..").join(name)).unwrap();
        assert_eq!(
            unsafe { libc::dup2(file.as_raw_fd(), descriptor) },
            descriptor
        );
    }
    let mut host = b::ProductionHost::default();
    host.installer = Some(installer);
    let code = match b::main(&mut host, &argv) {
        Ok(output) => {
            let printed = output.stdout_prints.iter();
            let printed: Vec<_> = printed.flat_map(|text| text.render().unwrap()).collect();
            std::io::stdout().write_all(&printed).unwrap();
            eprint!("{}", output.stderr);
            output.exit.as_i64().unwrap()
        }
        Err(error) => {
            eprintln!("{}: {}", error.class, error.message);
            1
        }
    };
    std::io::stdout().flush().unwrap();
    std::process::exit(code as i32);
}

#[test]
fn public_bootstrap_interpreter_receipts() {
    let package = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scratch = package.join("target/mig-scratch/Y-E18");
    fs::create_dir_all(&scratch).unwrap();
    let tmp = tempfile::tempdir_in(scratch).unwrap();
    let out = Command::new(package.join("../../.venv/bin/python"))
        .args(["-I", "-X", "utf8"])
        .arg(package.join("tests/fixtures/generate_y_e18.py"))
        .arg("--scratch")
        .arg(tmp.path())
        .arg("--output")
        .arg(tmp.path().join("frozen.json"))
        .arg("--binary")
        .arg(env!("CARGO_BIN_EXE_mir"))
        .env("HOME", tmp.path())
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[cfg(target_os = "macos")]
fn public_bootstrap_phase1_memory_receipts() {
    let package = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scratch = package.join("target/mig-scratch/Y-E18-p2");
    fs::create_dir_all(&scratch).unwrap();
    let tmp = tempfile::tempdir_in(scratch).unwrap();
    let out = Command::new(package.join("../../.venv/bin/python"))
        .args(["-I", "-X", "utf8"])
        .arg(package.join("tests/fixtures/generate_y_e18_p2.py"))
        .arg("--scratch")
        .arg(tmp.path())
        .arg("--output")
        .arg(tmp.path().join("frozen.json"))
        .arg("--binary")
        .arg(env!("CARGO_BIN_EXE_mir"))
        .arg(std::env::current_exe().unwrap())
        .env("HOME", tmp.path())
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[cfg(target_os = "macos")]
fn public_bootstrap_phase2_content() {
    replay_phase2(&[]);
    replay_phase2(&["--yaml-diagnostics"]);
    replay_phase2(&["--yaml-p3c"]);
}

#[test]
#[cfg(target_os = "macos")]
fn public_bootstrap_numeric_diagnostics() {
    replay_phase2(&["--yaml-p3d"]);
}

#[test]
#[cfg(target_os = "macos")]
fn public_bootstrap_adopter_verification() {
    let package = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scratch = package.join("target/mig-scratch/Y-E18-p4");
    fs::create_dir_all(&scratch).unwrap();
    let tmp = tempfile::tempdir_in(scratch).unwrap();
    let out = Command::new(package.join("../../.venv/bin/python"))
        .args(["-I", "-X", "utf8"])
        .arg(package.join("tests/fixtures/generate_y_e18_p4.py"))
        .arg("--scratch")
        .arg(tmp.path())
        .arg("--output")
        .arg(tmp.path().join("frozen.json"))
        .arg("--binary")
        .arg(env!("CARGO_BIN_EXE_mir"))
        .arg(std::env::current_exe().unwrap())
        .env("HOME", tmp.path())
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn public_bootstrap_journal_commit() {
    let package = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scratch = package.join("target/mig-scratch/Y-E18-p4b");
    fs::create_dir_all(&scratch).unwrap();
    let tmp = tempfile::tempdir_in(scratch).unwrap();
    let out = Command::new(package.join("../../.venv/bin/python"))
        .args(["-I", "-X", "utf8"])
        .arg(package.join("tests/fixtures/generate_y_e18_p4b.py"))
        .arg("--scratch")
        .arg(tmp.path())
        .arg("--output")
        .arg(tmp.path().join("frozen.json"))
        .arg("--binary")
        .arg(env!("CARGO_BIN_EXE_mir"))
        .arg(std::env::current_exe().unwrap())
        .env("HOME", tmp.path())
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn public_bootstrap_interrupted_recovery() {
    replay_recovery(&[]);
}

#[cfg(target_os = "macos")]
#[test]
fn public_bootstrap_immutable_receipt_eperm() {
    replay_recovery(&["--case", "receipt-immutable"]);
}

#[cfg(target_os = "macos")]
fn replay_recovery(extra: &[&str]) {
    let package = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scratch = package.join("target/mig-scratch/Y-E18-p4c");
    fs::create_dir_all(&scratch).unwrap();
    let tmp = tempfile::tempdir_in(scratch).unwrap();
    let out = Command::new(package.join("../../.venv/bin/python"))
        .args(["-I", "-X", "utf8"])
        .arg(package.join("tests/fixtures/generate_y_e18_p4c.py"))
        .args(extra)
        .arg("--scratch")
        .arg(tmp.path())
        .arg("--output")
        .arg(tmp.path().join("frozen.json"))
        .arg("--binary")
        .arg(env!("CARGO_BIN_EXE_mir"))
        .arg(std::env::current_exe().unwrap())
        .env("HOME", tmp.path())
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(target_os = "macos")]
fn replay_phase2(extra: &[&str]) {
    let package = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scratch = package.join("target/mig-scratch/Y-E18-p3");
    fs::create_dir_all(&scratch).unwrap();
    let tmp = tempfile::tempdir_in(scratch).unwrap();
    let out = Command::new(package.join("../../.venv/bin/python"))
        .args(["-I", "-X", "utf8"])
        .arg(package.join("tests/fixtures/generate_y_e18_p3.py"))
        .args(extra)
        .arg("--scratch")
        .arg(tmp.path())
        .arg("--output")
        .arg(tmp.path().join("frozen.json"))
        .arg("--binary")
        .arg(env!("CARGO_BIN_EXE_mir"))
        .arg(std::env::current_exe().unwrap())
        .env("HOME", tmp.path())
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
