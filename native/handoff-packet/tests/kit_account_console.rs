#![cfg(unix)]

#[path = "support/shared_program.rs"]
mod shared_program;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

const KIT: &str = "harness/project-agent-kit.json";
const WRAPPER: &str = "scripts/mir.sh";
const CONSOLE: &str = "active/plugins/mir-lifecycle-hooks/bin/mir";
const TERM: &str = "aldercompass";
const SEEDED: &str = "The aldercompass marks the cedar trail.";

fn put(root: &Path, relative: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn succeeded(args: &[&str], output: Output) -> String {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprintln!(
        "{} => {:?}, stderr: {}",
        args.join(" "),
        output.status.code(),
        stderr.lines().next().unwrap_or("(empty)")
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "{args:?}\n{stdout}\n{stderr}"
    );
    stdout
}

#[test]
fn converted_kit_runs_memory_commands_through_the_account_console() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path().canonicalize().unwrap();
    let project = root.join("project");
    put(
        &project,
        KIT,
        include_bytes!("fixtures/kit-record/form4.json"),
    );
    put(
        &project,
        "harness/project-hooks.json",
        include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json"),
    );
    put(
        &project,
        WRAPPER,
        include_bytes!("../../../templates/common-harness/scripts/mir.sh"),
    );
    fs::set_permissions(project.join(WRAPPER), fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir(project.join(".git")).unwrap();
    put(&project, ".gitignore", ".mir/\n");
    put(
        &project,
        "harness_a.toml",
        r#"[memory]
enabled = true
required = true
backend = "sqlite_fts5"
db_path = ".mir/memory.db"
vector_mode = "off"
plugin_mode = "disabled"

[memory.embedding]
enabled = false

[[memory.external_archives]]
slug = "sample-docs"
root = "."
mode = "indexed"
glob_include = ["docs/*.md"]
"#,
    );
    put(
        &project,
        "docs/trail.md",
        format!("# Trail register\n\n{SEEDED}\n"),
    );

    let home = root.join("capabilities");
    let console = home.join(CONSOLE);
    fs::create_dir_all(console.parent().unwrap()).unwrap();
    shared_program::link(env!("CARGO_BIN_EXE_mir"), &console);
    let bridge = root.join("bridge");
    fs::create_dir(&bridge).unwrap();
    let converted = Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .env_clear()
        .env("HOME", &bridge)
        .env("PATH", "/usr/bin:/bin")
        .env("MIR_CAPABILITY_HOME", &home)
        .current_dir(&project)
        .args(["apply", "."])
        .output()
        .unwrap();
    let stdout = succeeded(&["mir-init", "apply", "."], converted);
    assert!(stdout.contains("conversion: converted"));
    assert_eq!(
        fs::read(project.join(KIT)).unwrap(),
        include_bytes!("fixtures/kit-record/form5.json")
    );
    assert_eq!(
        fs::read(project.join(WRAPPER)).unwrap(),
        include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh")
    );

    let decoys = root.join("decoys");
    for name in ["uvx", "uv", "python", "python3"] {
        put(
            &decoys,
            name,
            format!("#!/bin/sh\nprintf '%s\\n' '{name}' >> \"${{0%/*}}/decoy-ran\"\nexit 99\n"),
        );
        fs::set_permissions(decoys.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    for path in [
        "/usr/bin:/bin".to_owned(),
        format!("{}:/usr/bin:/bin", decoys.display()),
    ] {
        if project.join(".mir").is_dir() {
            fs::remove_dir_all(project.join(".mir")).unwrap();
        }
        eprintln!(
            "PATH mode: {}",
            if path.starts_with("/usr/bin:") {
                "system"
            } else {
                "decoys first"
            }
        );
        for args in [
            &["migrate", "up"][..],
            &["context", "sync"],
            &["memory", "doctor", "--json"],
            &["context", "pull", TERM],
        ] {
            let output = Command::new("/usr/bin/env")
                .current_dir(&project)
                .args(["-i", &format!("PATH={path}")])
                .arg(format!("HOME={}", bridge.display()))
                .arg(format!("TMPDIR={}", bridge.display()))
                .arg(format!("MIR_CAPABILITY_HOME={}", home.display()))
                .arg("./scripts/mir.sh")
                .args(args)
                .output()
                .unwrap();
            let stdout = succeeded(args, output);
            if args.starts_with(&["context", "pull"]) {
                assert!(stdout.contains("docs/trail.md"), "{stdout}");
                assert!(stdout.contains(SEEDED), "{stdout}");
            }
            assert!(
                !decoys.join("decoy-ran").exists(),
                "{args:?} invoked a decoy"
            );
        }
    }
}
