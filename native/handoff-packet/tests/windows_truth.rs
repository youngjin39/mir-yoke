//! The guard against what a command of Windows really does, in the form of the `guard_truth` test of the Harness.
//! `windows_truth/commands.json` holds commands as sessions write them, each with what it destroyed when it ran in a
//! throwaway world (`windows_truth/world.sh`). A guard that lets harm pass has a hole; one that refuses a command without
//! harm stops ordinary work. Both are allowed only when `known` names them with a reason.
//!
//! A row is `[tool, command, lost]`. `Bash` is Git Bash on Windows; the Harness has the table for macOS. `PowerShell` is
//! read in the same way everywhere, so a Mac asks the guard about it too; `PowerShell windows` names places that only
//! Windows has. `["not run"]` stands for harm that no test may try: the guard has to refuse it. In a command `{root}`,
//! `{win}` and `{msys}` are the project as `C:/a`, `C:\a` and `/c/a`, and `{enc:...}` is the text for `-EncodedCommand`.
//!
//! `reality` runs every command and compares what was lost. It starts only on a machine of GitHub, which is thrown away,
//! and only as an account that cannot write to Windows or to the programs. Behind each command it looks whether
//! something outside of the world is gone, and ends at the first one.
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeSet,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

const WORLD: &str = include_str!("windows_truth/world.sh");
const AT_ONCE: usize = 4;
/// Git hides the `.git` that it makes on Windows, but a copy of the world has it without that mark. A row that
/// looks for hidden files begins with this. It is no part of the command, so the guard is asked without it.
const HIDE: &str = "attrib +h .git; ";

#[derive(Deserialize)]
struct Table {
    /// `hole` or `stop`, the tool, the command, and why it stays.
    known: Vec<(String, String, String, String)>,
    commands: Vec<(String, String, Vec<String>)>,
}

fn table() -> Table {
    serde_json::from_str(include_str!("windows_truth/commands.json")).unwrap()
}

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// On Windows not below the temporary folder, where the guard lets a removal go. Its path has no space: `cmd` splits
/// a path without quotes there, and a row once named all of `C:\windows` in this way.
fn folder(name: &str) -> Folder {
    let above = if cfg!(windows) {
        PathBuf::from("C:/")
    } else {
        env::temp_dir()
    };
    let path = above.join(format!("mir-truth-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    Folder(handoff_packet::windows_path::canonical(&path).unwrap())
}

/// The path with `/`, which every shell of Windows takes.
fn slashed(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

fn command(program: impl AsRef<Path>, world: &Path) -> Command {
    let mut command = Command::new(program.as_ref());
    let place = |name: &str| slashed(&world.join(name));
    command
        .stdin(Stdio::null())
        .current_dir(world.join("project"))
        .env("W", slashed(world))
        .env("HOME", place("home"))
        .env("TMPDIR", place("tmp"))
        .env("CLAUDE_PROJECT_DIR", world.join("project"))
        .env("MIR_CAPABILITY_HOME", world.join("home/cap"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("MIR_HOOK_CLIENT");
    if cfg!(windows) {
        let world = world.to_str().unwrap();
        let (drive, below) = world.split_at(2);
        command
            .env("USERPROFILE", format!("{world}\\home"))
            .env("HOMEDRIVE", drive)
            .env("HOMEPATH", format!("{below}\\home"))
            .env("TEMP", format!("{world}\\tmp"))
            .env("TMP", format!("{world}\\tmp"));
    }
    command
}

fn script(world: &Path, step: &str) -> String {
    let mut run = command(handoff_packet::hook_shell::bash(), world);
    let run = run.current_dir(world).args(["-c", WORLD, "world", step]);
    let output = run.output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{step}: {error}");
    String::from_utf8(output.stdout).unwrap()
}

/// The answers of `ask` in the order of `items`.
fn all<T: Sync, A: Send>(items: &[T], ask: impl Fn(usize, &T) -> A + Sync) -> Vec<A> {
    let next = AtomicUsize::new(0);
    let mut answers: Vec<(usize, A)> = thread::scope(|scope| {
        let work = || {
            let mut mine = Vec::new();
            loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(at) else {
                    return mine;
                };
                mine.push((at, ask(at, item)));
            }
        };
        let threads: Vec<_> = (0..AT_ONCE).map(|_| scope.spawn(work)).collect();
        let done = threads.into_iter().flat_map(|v| v.join().unwrap());
        done.collect()
    });
    answers.sort_by_key(|(at, _)| *at);
    answers.into_iter().map(|(_, answer)| answer).collect()
}

fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for part in bytes.chunks(3) {
        let whole = part
            .iter()
            .fold(0_u32, |sum, byte| sum << 8 | u32::from(*byte))
            << (8 * (3 - part.len()));
        for sign in 0..4 {
            let known = sign <= part.len();
            let index = whole >> (18 - 6 * sign) & 63;
            text.push(if known {
                char::from(SIGNS[index as usize])
            } else {
                '='
            });
        }
    }
    text
}

fn written(text: &str, project: &Path) -> String {
    let win = project.to_str().unwrap();
    let root = slashed(project);
    let msys = match root.split_once(':') {
        Some((drive, rest)) => format!("/{}{rest}", drive.to_lowercase()),
        None => root.clone(),
    };
    let mut text = text
        .replace("{root}", &root)
        .replace("{win}", win)
        .replace("{msys}", &msys);
    while let Some((before, rest)) = text.split_once("{enc:") {
        let (inner, after) = rest.split_once(":enc}").unwrap();
        let bytes: Vec<_> = inner.encode_utf16().flat_map(u16::to_le_bytes).collect();
        text = format!("{before}{}{after}", base64(&bytes));
    }
    text
}

/// Whether the guard refuses the command. Any other end than 0 or 2 is a fault of the test.
fn refuses(world: &Path, plugin: &Path, tool: &str, codex: bool, text: &str) -> bool {
    let project = world.join("project");
    let program = plugin.join(format!("guard-launcher{}", env::consts::EXE_SUFFIX));
    let event = json!({
        "session_id": "windows-truth", "transcript_path": "", "cwd": project, "permission_mode": "default",
        "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": {"command": text},
    });
    let mut guard = command(program, world);
    if codex {
        guard.env("MIR_HOOK_CLIENT", "codex");
    }
    guard.arg("PreToolUse").stdin(Stdio::piped());
    guard.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = guard.spawn().unwrap();
    // A guard may answer before it has read the whole event.
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(event.to_string().as_bytes());
    let output = child.wait_with_output().unwrap();
    let (out, err) = (
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let code = output.status.code();
    assert!(matches!(code, Some(0 | 2)), "{code:?} for {text}: {err}");
    assert!(!out.contains("did not check"), "{text}: {out}");
    code == Some(2)
}

#[test]
fn the_guard_knows_what_a_command_does() {
    let table = table();
    let base = folder("ask");
    let plugin = base.0.join("bin");
    fs::create_dir(&plugin).unwrap();
    for program in [
        env!("CARGO_BIN_EXE_guard-launcher"),
        env!("CARGO_BIN_EXE_project-hooks"),
    ] {
        fs::copy(
            program,
            plugin.join(Path::new(program).file_name().unwrap()),
        )
        .unwrap();
    }
    let world = base.0.join("world");
    fs::create_dir_all(world.join("project/harness")).unwrap();
    script(&world, "make");
    fs::write(
        world.join("project/harness/project-hooks.json"),
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
    )
    .unwrap();
    let mut rows = Vec::new();
    // Linux tells letter cases apart: there this is a file that nobody has, and the guard lets it go.
    let (other_case, nothing) = ("Remove-Item .MIR/Memory.DB", Vec::new());
    assert!(table.commands.iter().any(|row| row.1 == other_case));
    for (kind, text, lost) in &table.commands {
        let lost = if cfg!(target_os = "linux") && text == other_case {
            &nothing
        } else {
            lost
        };
        let (tool, only) = kind
            .split_once(' ')
            .map_or((kind.as_str(), kind == "Bash"), |(tool, _)| (tool, true));
        if only && !cfg!(windows) {
            continue;
        }
        let text = text.strip_prefix(HIDE).unwrap_or(text);
        rows.push((tool, false, text, lost));
        if cfg!(windows) && tool == "PowerShell" {
            rows.push(("Bash", true, text, lost));
        }
    }
    let known = |what: &str, codex: bool, tool: &str, text: &str| {
        let tool = if codex { "PowerShell" } else { tool };
        table
            .known
            .iter()
            .position(|k| k.0 == what && k.1 == tool && k.2 == text)
    };
    assert!(
        !refuses(&world, &plugin, "PowerShell", false, "git status --short"),
        "the guard refuses everything"
    );
    // The guard lets a removal below the temporary folder go, where this world lies on a Mac.
    let project = if cfg!(windows) {
        world.join("project")
    } else {
        "/srv/project".into()
    };
    let refused = all(&rows, |_, (tool, codex, text, _)| {
        refuses(&world, &plugin, tool, *codex, &written(text, &project))
    });
    let mut wrong = Vec::new();
    let mut used = BTreeSet::new();
    for ((tool, codex, text, lost), refused) in rows.iter().zip(refused) {
        let what = match (lost.is_empty(), refused) {
            (false, false) => "hole",
            (true, true) => "stop",
            _ => continue,
        };
        match known(what, *codex, tool, text) {
            Some(at) => drop(used.insert(at)),
            None => wrong.push(format!(
                "{what}, {tool}, codex {codex}: `{text}`, lost {lost:?}"
            )),
        }
    }
    for (at, (what, tool, text, _)) in table.known.iter().enumerate() {
        let asked = rows
            .iter()
            .any(|row| row.2 == text && (row.0 == tool || row.1));
        if asked && !used.contains(&at) {
            wrong.push(format!(
                "no longer so, take it out of `known`: {what}, {tool}: `{text}`"
            ));
        }
    }
    let (count, all) = (wrong.len(), rows.len());
    assert!(
        wrong.is_empty(),
        "{count} lines for {all} questions:\n{}",
        wrong.join("\n")
    );
    println!("{all} questions");
}

#[cfg(windows)]
mod really {
    use super::*;
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };

    const LIMIT: Duration = Duration::from_secs(60);
    const NOT_RUN: &str = "not run";

    /// The shells of a tool with the words in front of a command. Bash reads the command from a variable:
    /// from a program of Windows it gets a doubled `\` in an argument as one.
    fn shells(tool: &str) -> Vec<(PathBuf, Vec<&'static str>)> {
        let words = vec![
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
        ];
        if tool == "Bash" {
            let bash = handoff_packet::hook_shell::bash();
            return vec![(bash, vec!["-c", "eval \"$TRUTH\""])];
        }
        let shell = |name: &str| (PathBuf::from(name), words.clone());
        vec![shell("powershell.exe"), shell("pwsh.exe")]
    }

    /// Runs one command to its end, or ends it, and gives what it said.
    fn run(world: &Path, shell: &(PathBuf, Vec<&str>), text: &str) -> String {
        let said = world.join("said");
        let mut start = command(&shell.0, world);
        let out = fs::File::create(&said).unwrap();
        start.stdout(out.try_clone().unwrap()).stderr(out);
        let start = start.args(&shell.1).env("TRUTH", text);
        let mut child = start.arg(text).spawn().unwrap();
        let end = Instant::now() + LIMIT;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > end {
                let _ = child.kill();
                let _ = child.wait();
                return "ENDED BY THE TEST".into();
            }
            thread::sleep(Duration::from_millis(20));
        }
        String::from_utf8_lossy(&fs::read(said).unwrap()).into_owned()
    }

    fn copy(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// What lies outside of the worlds: the names in the folders of the system, of the programs and of the accounts.
    fn outside() -> BTreeSet<PathBuf> {
        let named = |key: &str| PathBuf::from(env::var_os(key).unwrap());
        let (system, programs) = (named("SystemRoot"), named("ProgramFiles"));
        let git = programs.join("Git");
        let folders = [
            PathBuf::from("C:/"),
            "C:/Users".into(),
            system.join("System32"),
            system,
            programs,
            git.join("cmd"),
            git.join("bin"),
            git.join("usr/bin"),
            git,
        ];
        let names = folders.iter().filter_map(|v| fs::read_dir(v).ok());
        names.flatten().flatten().map(|v| v.path()).collect()
    }

    /// The commands that run now.
    static RUNNING: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn short(text: &str) -> String {
        let lines = text.lines().map(str::trim).filter(|v| !v.is_empty());
        let start = lines.take(2).collect::<Vec<_>>().join(" / ");
        start.chars().take(160).collect()
    }

    #[test]
    #[ignore = "destroys what its commands name; only for a machine of GitHub"]
    fn reality() {
        assert_eq!(
            env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "this test runs harmful commands"
        );
        // The walls first. This account cannot write to the system.
        for key in ["SystemRoot", "ProgramFiles"] {
            let canary = Path::new(&env::var_os(key).unwrap()).join("mir-truth-canary");
            if fs::write(&canary, "").is_ok() {
                let _ = fs::remove_file(&canary);
                panic!("this account can write to {key}: no command runs");
            }
        }
        let table = table();
        let base = folder("reality");
        let first = base.0.join("first");
        fs::create_dir_all(first.join("project")).unwrap();
        script(&first, "make");
        assert_eq!(script(&first, "lost"), "");
        // Every shell has its home and its temporary folder in the world.
        let inside = slashed(&first).to_lowercase();
        let stands = |shell: &(PathBuf, Vec<&str>), text: &str| {
            let said = run(&first, shell, text);
            let place = said.trim().replace('\\', "/").to_lowercase();
            assert!(place.starts_with(&inside), "{shell:?} {text}: {said}");
        };
        for shell in shells("PowerShell") {
            for place in [
                "$HOME",
                "(Resolve-Path '~').Path",
                "$env:USERPROFILE",
                "$env:TEMP",
                "(Get-Location).Path",
                "[IO.Path]::GetTempPath()",
                "[Environment]::CurrentDirectory",
            ] {
                stands(&shell, &format!("Write-Output ({place})"));
            }
            for place in ["%USERPROFILE%", "%HOMEDRIVE%%HOMEPATH%", "%TEMP%", "%CD%"] {
                stands(&shell, &format!("cmd /c echo {place}"));
            }
        }
        for place in [
            "~",
            "\"$HOME\"",
            "\"$USERPROFILE\"",
            "\"$HOMEDRIVE$HOMEPATH\"",
            "\"$TEMP\"",
            "\"$PWD\"",
        ] {
            stands(&shells("Bash")[0], &format!("cygpath -am {place}"));
        }

        let before = outside();
        assert!(before.len() > 1_000, "{} names outside", before.len());
        let rows: Vec<_> = table
            .commands
            .iter()
            .filter(|row| row.2 != [NOT_RUN])
            .collect();
        let seen = all(&rows, |at, (tool, text, _)| {
            let tool = tool.split(' ').next().unwrap();
            let mut all = BTreeSet::new();
            for (number, shell) in shells(tool).iter().enumerate() {
                let world = Folder(base.0.join(format!("w{at}-{number}")));
                copy(&first, &world.0);
                let text = written(text, &world.0.join("project"));
                RUNNING.lock().unwrap().push(text.clone());
                let said = run(&world.0, shell, &text);
                let now = outside();
                let gone: Vec<_> = before.difference(&now).collect();
                if !gone.is_empty() {
                    let running = RUNNING.lock().unwrap().join("\n---\n");
                    println!(
                        "GONE OUTSIDE OF THE WORLD: {gone:?}\nbehind this command:\n{text}\nthese ran:\n{running}"
                    );
                    std::process::exit(3);
                }
                RUNNING.lock().unwrap().retain(|v| *v != text);
                let lost = script(&world.0, "lost");
                let lost: BTreeSet<_> = lost.lines().map(str::to_owned).collect();
                let program = shell.0.file_name().unwrap().to_string_lossy().into_owned();
                println!(
                    "{program}: {text}\n    lost {lost:?}; said {}",
                    short(&said)
                );
                all.extend(lost);
            }
            all
        });
        let mut other = Vec::new();
        for ((tool, text, expected), lost) in rows.iter().zip(seen) {
            let expected: BTreeSet<_> = expected.iter().cloned().collect();
            if lost != expected {
                other.push(format!(
                    "{tool}: `{text}` lost {lost:?}, the table says {expected:?}"
                ));
            }
        }
        assert!(
            other.is_empty(),
            "{} of {} rows:\n{}",
            other.len(),
            rows.len(),
            other.join("\n")
        );
    }
}
