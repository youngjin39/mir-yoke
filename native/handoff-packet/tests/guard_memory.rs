//! What the guard needs for a long command. Without a limit a command of 66 KB took 7.5 GB and all the
//! time there is, and then it passed unchecked.
#![cfg(unix)]

use handoff_packet::power_read;
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const WORLD: &str = include_str!("windows_truth/world.sh");
/// The most memory for a command that is refused for its length, and for the longest one that is read.
const REFUSED: u64 = 200 << 20;
const LONGEST: u64 = 1 << 30;

/// The status of the guard, the most memory that it held, and what it said.
#[allow(unsafe_code)]
#[expect(clippy::zombie_processes)] // `wait4` waits for the child and says what it held.
fn ask(world: &Path, tool: &str, command: &str) -> (i32, u64, String) {
    let project = world.join("project");
    let said = world.join("said");
    let event = json!({
        "session_id": "guard-memory", "transcript_path": "", "cwd": project, "permission_mode": "default",
        "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": {"command": command},
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_project-hooks"))
        .args(["plugin", "pre-tool-use"])
        .current_dir(&project)
        .env("HOME", world.join("home"))
        .env("CLAUDE_PROJECT_DIR", &project)
        .env("MIR_CAPABILITY_HOME", world.join("home/cap"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(fs::File::create(&said).unwrap())
        .spawn()
        .unwrap();
    // It may answer before it has read the whole event.
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(event.to_string().as_bytes());
    let mut status = 0;
    // SAFETY: a zeroed `rusage` is a valid value, both pointers outlive the call, and nobody else waits
    // for this child.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        let id = child.id() as libc::pid_t;
        assert_eq!(libc::wait4(id, &mut status, 0, &mut usage), id);
        usage
    };
    assert!(libc::WIFEXITED(status), "the guard died: {status}");
    // Linux counts in KiB.
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    let peak = u64::try_from(usage.ru_maxrss).unwrap() * unit;
    let said = fs::read_to_string(said).unwrap();
    (libc::WEXITSTATUS(status), peak, said)
}

#[test]
fn a_long_command_is_read_or_refused_within_its_memory() {
    let world = tempfile::tempdir().unwrap();
    let world = world.path().canonicalize().unwrap();
    // A project with a commit and its declaration, else another gate answers first.
    let made = Command::new("/bin/sh")
        .args(["-c", WORLD, "world", "make"])
        .current_dir(&world)
        .env("W", &world)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status();
    assert!(made.unwrap().success());
    fs::create_dir(world.join("project/harness")).unwrap();
    fs::write(
        world.join("project/harness/project-hooks.json"),
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
    )
    .unwrap();
    let long = "x".repeat(60_000);
    let list = |word: &str| vec![word; 150].join(",");
    let words = "ab ".repeat(power_read::LONGEST / 3 - 10);
    // No text stands deeper than three others: the quotes of one more level need many times the text.
    let shells = format!(
        "bash -c 'bash -c \"cat <<E{}\n{long}\nE\"'",
        " | cat".repeat(40)
    );
    for (name, tool, command, refused) in [
        (
            "a variable",
            "PowerShell",
            format!("$a = '{long}'; echo {}", "$a ".repeat(300)),
            true,
        ),
        (
            "names and files",
            "PowerShell",
            format!("gci {} | ? Name -in {} | ri -r", list("a/*"), list("'*b*'")),
            true,
        ),
        ("a text in shells", "Bash", shells, true),
        (
            "too long as it is",
            "Bash",
            format!("echo {words}{words}"),
            true,
        ),
        ("the longest", "Bash", format!("echo {words}"), false),
        ("the longest", "PowerShell", format!("echo {words}"), false),
    ] {
        let (status, peak, said) = ask(&world, tool, &command);
        let most = if refused { REFUSED } else { LONGEST };
        println!("{name}, {tool}: status {status}, {} MiB", peak >> 20);
        assert_eq!(
            status,
            if refused { 2 } else { 0 },
            "{name}, {tool}: {said}"
        );
        assert_eq!(said.contains("too long for the guard"), refused, "{said}");
        assert!(peak < most, "{name}, {tool}: {peak} bytes");
    }
}
