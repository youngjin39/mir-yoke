//! Replay the commit check of the shell and the native edit advice with synthetic projects.
#![cfg(unix)]

#[path = "support/executable.rs"]
mod executable;
#[path = "support/shared_program.rs"]
mod shared_program;

use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const HOOKS: &str = ".claude/hooks";
const PRECOMMIT: &str = ".claude/hooks/pre-commit-verification.sh";
const TARGET: &str = "apps/web/main.ts";
const INCOMPLETE: &str =
    "[TddGuard WARN] composite TDD evidence is incomplete for apps/web/main.ts (advisory only)\n";
const UNAVAILABLE: &str = "Native TDD validation unavailable";

struct Fixture {
    scratch: tempfile::TempDir,
    project: PathBuf,
    repository: PathBuf,
    native: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let project = root.join("test project");
        for path in ["home", "tmp", "test project/.mir/bin", "test project/tasks"] {
            fs::create_dir_all(root.join(path)).unwrap();
        }
        let native = project.join(".mir/bin/project-hooks");
        let fixture = Self {
            scratch,
            project,
            repository,
            native,
        };
        fixture.git(&["init", "--quiet", "--template="]);
        fixture.stage(TARGET);
        fixture
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.scratch.path().join("home"))
            .env("TMPDIR", self.scratch.path().join("tmp"))
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("CLAUDE_PROJECT_DIR", &self.project)
            .env("MIR_PRE_COMMIT_LINT", "true")
            .env("MIR_PRE_COMMIT_TYPECHECK", "true")
            .env("MIR_PRE_COMMIT_TEST", "true")
            .current_dir(&self.project);
        command
    }

    fn git(&self, args: &[&str]) {
        let output = self.command("git").args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn stage(&self, path: &str) {
        let destination = self.project.join(path);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(destination, "// fixture\n").unwrap();
        self.git(&["add", "--", path]);
    }

    fn install_native(&self) {
        shared_program::link(env!("CARGO_BIN_EXE_project-hooks"), &self.native);
    }

    fn write_ledger(&self, category: Value) {
        let ledger = json!({"changes": [{
            "id": "change",
            "targets": [TARGET],
            "categories": {"unit": category}
        }]});
        fs::write(self.project.join("tasks/tdd.json"), ledger.to_string()).unwrap();
    }

    // The advice on an edit has no shell form any more.
    fn advice(&self) -> Output {
        self.command(self.native.to_str().unwrap())
            .args(["tdd-guard", TARGET])
            .output()
            .unwrap()
    }

    fn replay(&self, disabled: bool, check: impl Fn(&str, Output)) {
        let manifest: Value =
            serde_json::from_str(include_str!("../../../config/adopter-payload.json")).unwrap();
        let staged_hooks = self.project.join(HOOKS);
        fs::create_dir_all(&staged_hooks).unwrap();
        // Replay staged reference assets before adoption removes them. Copy the
        // candidate source bytes, since the checked-in inventory can predate them.
        let entry = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["path"] == PRECOMMIT)
            .unwrap();
        assert_eq!(entry["disposition"], "remove");
        fs::copy(
            self.repository.join(PRECOMMIT),
            self.project.join(PRECOMMIT),
        )
        .unwrap();
        for (label, source) in [
            ("repository source", &self.repository),
            ("staged adopter source", &self.project),
        ] {
            let mut command = self.command("/bin/bash");
            if disabled {
                command.env("MIR_NATIVE_HOOKS", "0");
            }
            check(label, command.arg(source.join(PRECOMMIT)).output().unwrap());
        }
    }
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

fn assert_guard(label: &str, output: &Output, expected: &str) {
    assert_eq!(output.status.code(), Some(0), "{label}: {output:?}");
    assert!(output.stdout.is_empty(), "{label}: {output:?}");
    assert_eq!(stderr(output), expected, "{label}");
}

fn assert_blocked(label: &str, output: &Output, expected: &str) {
    assert_eq!(output.status.code(), Some(2), "{label}: {output:?}");
    assert!(output.stdout.is_empty(), "{label}: {output:?}");
    assert!(stderr(output).contains(expected), "{label}: {output:?}");
}

#[test]
fn valid_evidence_advises_silently_and_runs_the_ledger_command() {
    let fixture = Fixture::new();
    fixture.install_native();
    fixture.write_ledger(json!({"status":"pass","command":"echo tdd-ran"}));
    assert_guard("valid", &fixture.advice(), "");
    fixture.replay(false, |label, commit| {
        assert_eq!(commit.status.code(), Some(0), "{label}: {commit:?}");
        assert_eq!(commit.stdout, b"tdd-ran\n", "{label}");
    });
}

#[test]
fn planned_evidence_allows_edits_and_blocks_commits() {
    let fixture = Fixture::new();
    fixture.install_native();
    fixture.write_ledger(json!({"status":"planned"}));
    assert_guard("planned", &fixture.advice(), "");
    fixture.replay(false, |label, commit| {
        assert_blocked(label, &commit, "Category 'unit' is still planned");
    });
}

#[test]
fn incomplete_evidence_warns_on_edit_and_blocks_commit() {
    let fixture = Fixture::new();
    fixture.install_native();
    fixture.write_ledger(json!({"status":"pass"}));
    assert_guard("incomplete", &fixture.advice(), INCOMPLETE);
    fixture.replay(false, |label, commit| {
        assert_blocked(
            label,
            &commit,
            "Category 'unit' requires a runnable command",
        );
    });
}

#[test]
fn a_file_of_the_project_warns_however_the_project_path_is_written() {
    let fixture = Fixture::new();
    fixture.install_native();
    let project = fixture.project.to_str().unwrap();
    for (written, target, expected) in [
        (
            format!("{project}/"),
            format!("{project}/{TARGET}"),
            INCOMPLETE,
        ),
        (
            format!("{project}//"),
            format!("{project}/{TARGET}"),
            INCOMPLETE,
        ),
        (
            format!("{project}/./"),
            format!("{project}/{TARGET}"),
            INCOMPLETE,
        ),
        (project.into(), format!("{project}//{TARGET}"), INCOMPLETE),
        (project.into(), format!("{project}s/{TARGET}"), ""),
        ("/".into(), format!("/{TARGET}"), INCOMPLETE),
    ] {
        let output = fixture
            .command(fixture.native.to_str().unwrap())
            .env("CLAUDE_PROJECT_DIR", &written)
            .args(["tdd-guard", &target])
            .output()
            .unwrap();
        assert_guard(&format!("{target} in {written}"), &output, expected);
    }
    // The check of the ledger finds the record of such a file, too. It asks for the real path.
    fixture.write_ledger(json!({"status":"planned"}));
    let project = fixture.project.canonicalize().unwrap();
    let project = project.to_str().unwrap();
    let native = fixture.native.to_str().unwrap();
    let output = fixture
        .command(native)
        .args(["tdd-matrix", "prewrite", &format!("{project}/")])
        .arg(format!("{project}//{TARGET}"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn missing_and_malformed_ledgers_warn_on_edit_and_block_commit() {
    let fixture = Fixture::new();
    fixture.install_native();
    for (ledger, expected) in [
        (None, "Missing tasks/tdd.json"),
        (Some("{"), "Malformed tasks/tdd.json"),
    ] {
        if let Some(contents) = ledger {
            fs::write(fixture.project.join("tasks/tdd.json"), contents).unwrap();
        }
        assert_guard(expected, &fixture.advice(), INCOMPLETE);
        fixture.replay(false, |label, commit| {
            assert_blocked(label, &commit, expected);
        });
    }
}

#[test]
fn unavailable_native_blocks_implementation_commits() {
    for case in [
        "missing",
        "disabled",
        "symlink",
        "symlink-bin",
        "symlink-mir",
        "capability",
        "warmup",
    ] {
        let fixture = Fixture::new();
        fixture.write_ledger(json!({"status":"pass","command":"echo tdd-ran"}));
        if case != "missing" {
            let (warmup, capability) = match case {
                "warmup" => (1, "mir-project-hooks-tdd-v1"),
                "capability" => (0, "mir-project-hooks-tdd-v10"),
                _ => (0, "mir-project-hooks-tdd-v1"),
            };
            executable::write(
                &fixture.native,
                format!(
                    "#!/bin/sh\nprintf '%s\n' \"$1\" >> native-attempts\ncase \"$1\" in\n  --mir-warmup) exit {warmup} ;;\n  capabilities) echo {capability} ;;\n  *) exit 0 ;;\nesac\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&fixture.native, fs::Permissions::from_mode(0o755)).unwrap();
            let linked = match case {
                "symlink" => Some(fixture.native.as_path()),
                "symlink-bin" => fixture.native.parent(),
                "symlink-mir" => fixture.native.parent().and_then(Path::parent),
                _ => None,
            };
            if let Some(path) = linked {
                let original = path.with_extension("original");
                fs::rename(path, &original).unwrap();
                symlink(original, path).unwrap();
            }
        }
        fixture.replay(case == "disabled", |source, commit| {
            assert_blocked(
                &format!("{case}, {source}"),
                &commit,
                &format!("[PreCommitVerification BLOCK] {UNAVAILABLE}"),
            );
        });
        let attempts = fixture.project.join("native-attempts");
        match case {
            "warmup" => assert_eq!(
                fs::read_to_string(attempts).unwrap(),
                "--mir-warmup\n".repeat(2)
            ),
            "capability" => assert_eq!(
                fs::read_to_string(attempts).unwrap(),
                "--mir-warmup\ncapabilities\n".repeat(2)
            ),
            _ => assert!(!attempts.exists(), "{case} executed the native hook"),
        }
    }
}
