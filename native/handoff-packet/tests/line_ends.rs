//! Every program ends its lines with LF, on Windows too: `$(mir ...)` in Git Bash keeps a CR.
use handoff_packet::mir_front::SUBCOMMANDS;
use std::process::{Command, Stdio};

#[test]
fn no_program_writes_a_carriage_return() {
    let home = tempfile::tempdir().unwrap();
    let ask = |program: &str, args: &[&str]| {
        let output = Command::new(program)
            .args(args)
            .current_dir(home.path())
            .envs(["HOME", "USERPROFILE", "LOCALAPPDATA"].map(|name| (name, home.path())))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&said);
        assert!(!said.contains(&b'\r'), "{program} {args:?}: {text:?}");
        !said.is_empty()
    };
    let mir = env!("CARGO_BIN_EXE_mir");
    assert!(ask(mir, &["--help"]) && ask(mir, &["absent"]));
    for family in SUBCOMMANDS {
        for word in ["--help", "--absent"] {
            assert!(ask(mir, &[family, word]), "{family} {word} says nothing");
        }
    }
    for program in [
        env!("CARGO_BIN_EXE_mir-init"),
        env!("CARGO_BIN_EXE_handoff-packet"),
        env!("CARGO_BIN_EXE_runtime-continuity"),
        env!("CARGO_BIN_EXE_runtime-verify"),
        env!("CARGO_BIN_EXE_executor-query"),
        env!("CARGO_BIN_EXE_project-hooks"),
        env!("CARGO_BIN_EXE_guard-launcher"),
        env!("CARGO_BIN_EXE_delegation-gate"),
        env!("CARGO_BIN_EXE_bootstrap-gate"),
    ] {
        for word in ["--help", "--absent"] {
            ask(program, &[word]);
        }
    }
}
