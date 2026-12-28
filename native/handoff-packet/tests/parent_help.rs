//! The help of a parent names every command, and each named command answers for itself.
#![cfg(unix)]
use serde_json::json;
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn mir(args: &[&str]) -> Output {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
    command.args(args).env_clear();
    command.env("HOME", home.path()).env("TMPDIR", home.path());
    command.current_dir(home.path()).output().unwrap()
}
fn asked(name: &str, request: &str) -> Output {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
    command.args(["test", name]).env_clear();
    command.env("HOME", home.path()).env("TMPDIR", home.path());
    command
        .current_dir(home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}
fn stdout(args: &[&str]) -> String {
    let out = mir(args);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn every_named_command_has_its_own_help() {
    for (parent, count) in [("memory", 11), ("context", 3), ("loop", 2)] {
        let help = stdout(&[parent, "--help"]);
        let names = help.split(['{', '}']).nth(1).unwrap().split(',');
        assert_eq!(names.clone().count(), count, "{help}");
        for name in names {
            let own = stdout(&[parent, name, "--help"]);
            let usage = format!("usage: mir {parent} {name} ");
            assert!(own.starts_with(&usage), "{own}");
            assert!(help.contains(&format!("\n    {name} ")), "{help}");
        }
    }
}

#[test]
fn a_parent_option_goes_with_every_command_of_context() {
    let usage = "usage: mir context [-h] {pull,sync,backfill-vectors} ...\n";
    let error = format!("{usage}mir context: error: unrecognized arguments: --made-up\n");
    for command in [&["pull", "word"][..], &["sync"], &["backfill-vectors"]] {
        let out = mir(&[&["context", "--made-up"][..], command].concat());
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert_eq!(String::from_utf8(out.stderr).unwrap(), error);
    }
}

#[test]
fn test_has_a_help_beside_its_json_answers() {
    let help = "usage: mir test [-h] {inspect,run,show,prove} ...

Reads one JSON request from standard input and answers with one line of JSON.

positional arguments:
  {inspect,run,show,prove}
    inspect             show the declared checks
    run                 run one declared check in the working tree
    show                read the record of a run again
    prove               say whether a check notices a defect

options:
  -h, --help            show this help message and exit\n";
    for option in ["-h", "--help"] {
        assert_eq!(stdout(&["test", option]), help);
    }
    for name in ["inspect", "run", "show", "prove"] {
        let own = stdout(&["test", name, "--help"]);
        assert_eq!(own, stdout(&["test", name, "-h"]));
        assert!(
            own.starts_with(&format!("usage: mir test {name} [-h]\n")),
            "{own}"
        );
        let example = own
            .lines()
            .find_map(|line| line.trim().strip_prefix("printf '%s\\n' '"));
        let end = format!("' | mir test {name}");
        let request: serde_json::Value =
            serde_json::from_str(example.unwrap().strip_suffix(&end).unwrap()).unwrap();
        assert_eq!([&request["v"], &request["kind"]], [&json!(1), &json!(name)]);
        // The example is a request that this command understands: only the project is missing.
        let out = asked(name, &request.to_string());
        let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            [&reply["op"], &reply["reason"]],
            [name, "missing-contract"],
            "{own}"
        );
        let out = mir(&["test", name]);
        let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!([&reply["op"], &reply["reason"]], [name, "invalid-request"]);
    }
}
