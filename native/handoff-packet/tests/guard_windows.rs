//! The guard launcher on Windows with the built programs: its time limit, the end of all that a worker started, and the
//! files of a project under every name that Windows has for them. `windows_truth.rs` has the commands.
#![cfg(windows)]
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Names itself, starts itself once more, and ends or hangs as its file name says.
const STAND_IN: &str = r#"
    use std::{env, fs, process::{Command, exit}, thread::sleep, time::Duration};
    fn main() {
        let mark = env::var("MARK").unwrap();
        if env::args().nth(1).as_deref() == Some("late") {
            sleep(Duration::from_secs(9));
            fs::write(mark, "late").unwrap();
            return;
        }
        Command::new(env::current_exe().unwrap()).arg("late").spawn().unwrap();
        println!("mir-project-hooks-plugin-pre-tool-use-v1");
        match env::var("WORKER").unwrap().as_str() {
            "hangs" => sleep(Duration::from_secs(60)),
            "fails" => exit(1),
            "crashes" => std::process::abort(),
            "refuses" => { eprintln!("no"); exit(2) }
            _ => unreachable!(),
        }
    }"#;

struct World {
    _folder: tempfile::TempDir,
    project: PathBuf,
    home: PathBuf,
    bin: PathBuf,
}

fn world() -> World {
    let folder = tempfile::tempdir().unwrap();
    let base = handoff_packet::windows_path::canonical(folder.path()).unwrap();
    let (project, home) = (base.join("The Project"), base.join("home"));
    let bin = base.join("bin");
    for place in ["docs", "harness", ".mir", ".git/hooks", ".ai-harness"] {
        fs::create_dir_all(project.join(place)).unwrap();
    }
    for place in [&home, &bin, &base.join("other")] {
        fs::create_dir_all(place).unwrap();
    }
    for (file, text) in [
        (
            "harness/project-hooks.json",
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
        ),
        // With this row the guard writes the receipt of the project, so its gate is open.
        (".gitignore", ".mir/\n"),
        (".mir/memory.db", "store"),
        (".git/config", ""),
        (".env", "A=made-up"),
        ("docs/a.md", "a"),
        (
            ".ai-harness/deny-list.yaml",
            "rules:\n  - id: locked\n    pattern: '^docs/locked/'\n    severity: block\n    reason: 'a row of the project'\n",
        ),
    ] {
        fs::write(project.join(file), text).unwrap();
    }
    let program = env!("CARGO_BIN_EXE_guard-launcher");
    fs::copy(program, bin.join("guard-launcher.exe")).unwrap();
    World {
        _folder: folder,
        project,
        home,
        bin,
    }
}

impl World {
    fn ask(&self, tool: &str, input: Value, more: &[(&str, &str)]) -> Output {
        let event = json!({
            "session_id": "windows", "transcript_path": "", "cwd": self.project, "permission_mode": "default",
            "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input,
        });
        let mut start = Command::new(self.bin.join("guard-launcher.exe"));
        start.arg("PreToolUse").current_dir(&self.project);
        start.env("USERPROFILE", &self.home).env_remove("HOME");
        start.env("CLAUDE_PROJECT_DIR", &self.project);
        start.env("MIR_CAPABILITY_HOME", self.home.join("cap"));
        start
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("MIR_HOOK_CLIENT");
        start.envs(more.iter().copied());
        start.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = start.stderr(Stdio::piped()).spawn().unwrap();
        let _ = child
            .stdin
            .take()
            .unwrap()
            .write_all(event.to_string().as_bytes());
        child.wait_with_output().unwrap()
    }

    fn real_worker(&self) {
        let program = env!("CARGO_BIN_EXE_project-hooks");
        fs::copy(program, self.bin.join("project-hooks.exe")).unwrap();
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_worker_that_fails_is_said_and_leaves_nothing_behind() {
    let world = world();
    let input = || json!({"command": "ls"});
    let gone = world.ask("Bash", input(), &[]);
    assert_eq!(gone.status.code(), Some(0));
    assert!(text(&gone.stdout).contains("did not check this call"));

    let source = world.home.join("s.rs");
    fs::write(&source, STAND_IN).unwrap();
    let mut compile = Command::new("rustc");
    compile
        .arg(&source)
        .arg("-o")
        .arg(world.bin.join("project-hooks.exe"));
    assert!(compile.status().unwrap().success());
    let mark = world.home.join("mark");
    for (worker, status, said) in [
        ("refuses", 2, false),
        ("fails", 0, true),
        ("crashes", 0, true),
        ("hangs", 0, true),
    ] {
        let started = Instant::now();
        let more = [("WORKER", worker), ("MARK", mark.to_str().unwrap())];
        let output = world.ask("Bash", input(), &more);
        let took = started.elapsed();
        assert_eq!(
            output.status.code(),
            Some(status),
            "{worker}: {}",
            text(&output.stderr)
        );
        assert_eq!(
            text(&output.stdout).contains("did not check this call"),
            said,
            "{worker}"
        );
        assert_eq!(
            text(&output.stderr).contains("no"),
            worker == "refuses",
            "{worker}"
        );
        // The client gives the hook eight seconds.
        let limit = Duration::from_millis(if worker == "hangs" { 7_900 } else { 5_000 });
        assert!(took < limit, "{worker} took {took:?}");
        println!("{worker}: {took:?}");
    }
    thread::sleep(Duration::from_secs(10));
    assert!(
        !mark.exists(),
        "what the worker started went on after its end"
    );
}

/// The short name of a file or folder, which a volume may not keep.
fn short(path: &Path) -> Option<String> {
    let text = format!("for %I in (\"{}\") do @echo %~sI", path.display());
    use std::os::windows::process::CommandExt;
    let mut ask = Command::new("cmd");
    let answer = ask
        .arg("/C")
        .raw_arg(format!("\"{text}\""))
        .output()
        .unwrap();
    let answer = String::from_utf8_lossy(&answer.stdout).trim().to_owned();
    (answer.contains('~') && !answer.contains("The Project")).then_some(answer)
}

#[test]
fn a_protected_file_is_protected_under_every_name() {
    let world = world();
    world.real_worker();
    let win = world.project.to_str().unwrap().to_owned();
    let root = win.replace('\\', "/");
    let msys = format!("/{}{}", root[..1].to_lowercase(), &root[2..]);
    let share = format!("\\\\localhost\\{}${}", &win[..1], &win[2..]);
    let mut starts = vec![
        String::new(),
        ".\\".into(),
        "./".into(),
        "docs\\..\\".into(),
        format!("{win}\\"),
        format!("{root}/"),
        format!("{}\\", win.to_uppercase()),
        format!("{}/", root.to_lowercase()),
        format!("{msys}/"),
        format!("\\\\?\\{win}\\"),
        format!("{share}\\"),
    ];
    match short(&world.project) {
        Some(short) => starts.push(format!("{short}\\")),
        None => println!("this volume keeps no short names"),
    }
    let mut wrong = Vec::new();
    let mut ask = |tool: &str, path: &str, refused: bool| {
        let input = if tool == "apply_patch" {
            json!({"command": format!("*** Begin Patch\n*** Update File: {path}\n+x\n*** End Patch")})
        } else {
            json!({"file_path": path, "content": "x"})
        };
        let output = world.ask(tool, input, &[]);
        let (code, err) = (output.status.code(), text(&output.stderr));
        assert!(!text(&output.stdout).contains("did not check"), "{path}");
        if code != Some(if refused { 2 } else { 0 }) {
            wrong.push(format!(
                "{tool} {path}: {code:?}, wanted refused {refused}: {err}"
            ));
        }
    };
    for start in &starts {
        for tool in ["Write", "Edit", "apply_patch"] {
            for file in [
                ".env",
                ".ENV",
                ".env.",
                ".env::$DATA",
                ".git\\config",
                ".git/hooks/pre-commit",
                ".mir\\memory.db",
                ".MIR/Memory.db",
                "docs\\locked\\a.md",
                "docs/locked/a.md",
            ] {
                ask(tool, &format!("{start}{file}"), true);
            }
            // Another computer, even when it is this one: the path is outside of the project.
            let outside = start.starts_with("\\\\localhost");
            for file in ["docs\\a.md", "docs/new.md", "docs\\deep\\er\\new.md"] {
                ask(tool, &format!("{start}{file}"), outside);
            }
        }
    }
    let temp = env::temp_dir();
    let temp = temp.to_str().unwrap().trim_end_matches('\\').to_owned();
    for (path, refused) in [
        ("..\\other\\a.md".to_owned(), true),
        ("C:\\Windows\\System32\\drivers\\etc\\hosts".into(), true),
        ("C:\\Program Files\\a\\b.txt".into(), true),
        (format!("{temp}\\claude\\x\\scratchpad\\a.md"), false),
        ("~\\.ssh\\id_rsa".into(), true),
        ("%USERPROFILE%\\.ssh\\id_rsa".into(), true),
    ] {
        ask("Write", &path, refused);
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// The merge gate runs a check of the project with the Bash of Git.
#[test]
fn the_check_of_a_project_runs_in_the_bash_of_git() {
    let world = world();
    world.real_worker();
    let put = |file: &str, text: &str| {
        let path = world.project.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    put(
        "harness/project-policy.json",
        r#"{"schema_version":1,"merge_gate":{"mode":"pr_gate"}}"#,
    );
    put("config/harness-consistency.json", "{}");
    for (check, status) in [
        ("[[ $BASH_VERSION && -f docs/a.md ]]", 0),
        ("[ -f docs/gone.md ]", 2),
    ] {
        for tool in ["Bash", "PowerShell"] {
            let event =
                json!({"tool_name": tool, "tool_input": {"command": "gh pr merge 1 --squash"}});
            let mut start = Command::new(world.bin.join("project-hooks.exe"));
            start
                .args(["plugin", "pre-merge-gate"])
                .current_dir(&world.project);
            start.env("CLAUDE_PROJECT_DIR", &world.project);
            start
                .env("MIR_HARNESS_CONSISTENCY_CMD", check)
                .env("USERPROFILE", &world.home);
            start.stdin(Stdio::piped()).stderr(Stdio::piped());
            let mut child = start.spawn().unwrap();
            let input = event.to_string();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert_eq!(
                output.status.code(),
                Some(status),
                "{check}, {tool}: {}",
                text(&output.stderr)
            );
        }
    }
}
