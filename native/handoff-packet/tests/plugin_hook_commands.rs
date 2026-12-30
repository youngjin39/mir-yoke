//! The seventeen commands that the lifecycle plugin registers: their form, and what the system
//! shells make of it.
#[path = "support/executable.rs"]
mod executable;
#[cfg(unix)]
#[path = "support/hook_rows.rs"]
mod hook_rows;
#[cfg(unix)]
#[path = "support/shared_program.rs"]
mod shared_program;

use serde_json::Value;
use std::{fs, path::Path};

/// The words after the program: none, the event itself, or a project job.
enum Says {
    Nothing,
    Event,
    Job(&'static str),
}
use Says::{Event, Job, Nothing};

struct Registered {
    event: &'static str,
    /// Its group and its place in the group; a group has one matcher.
    at: (usize, usize),
    matcher: Option<&'static str>,
    program: &'static str,
    says: Says,
    /// Only a check that the turn relies on says on stderr that it could not run.
    announces: bool,
}

const fn hook(
    event: &'static str,
    at: (usize, usize),
    matcher: Option<&'static str>,
    program: &'static str,
    says: Says,
) -> Registered {
    Registered {
        event,
        at,
        matcher,
        program,
        says,
        announces: false,
    }
}

const EDITS: Option<&str> = Some("^(Bash|PowerShell|apply_patch|Edit|Write)$");
#[rustfmt::skip]
const REGISTERED: [Registered; 17] = [
    hook("SessionStart", (0, 0), None, "runtime-continuity", Nothing),
    hook("SessionStart", (0, 1), None, "project-hooks", Job("session-start")),
    hook("SessionStart", (1, 0), Some("^compact$"), "project-hooks", Job("compact-resume")),
    hook("UserPromptSubmit", (0, 0), None, "handoff-packet", Nothing),
    hook("UserPromptSubmit", (0, 1), None, "project-hooks", Job("prompt-submit")),
    Registered { announces: true, ..hook("PreToolUse", (0, 0), None, "handoff-packet", Nothing) },
    hook("PreToolUse", (0, 1), None, "guard-launcher", Event),
    hook("PreToolUse", (1, 0), Some("^(Bash|PowerShell)$"), "project-hooks", Job("pre-merge-gate")),
    Registered { announces: true, ..hook("Stop", (0, 0), None, "handoff-packet", Nothing) },
    hook("Stop", (0, 1), None, "project-hooks", Job("stop-audit")),
    hook("Stop", (0, 2), None, "project-hooks", Job("closing-check")),
    hook("PreCompact", (0, 0), None, "project-hooks", Job("pre-compact")),
    hook("PostCompact", (0, 0), None, "project-hooks", Job("post-compact")),
    hook("SessionEnd", (0, 0), None, "project-hooks", Job("session-end")),
    hook("StopFailure", (0, 0), None, "project-hooks", Job("stop-failure-audit")),
    hook("PostToolUse", (0, 0), EDITS, "project-hooks", Job("post-edit-check")),
    hook("PostToolUse", (0, 1), EDITS, "project-hooks", Job("post-edit-memory-sync")),
];

impl Registered {
    fn command(&self) -> String {
        let path = format!("\"${{CLAUDE_PLUGIN_ROOT}}/bin/{}\"", self.program);
        let words = match self.says {
            Nothing => String::new(),
            Event => format!(" {}", self.event),
            Job(job) => format!(" plugin {job}"),
        };
        let said = if self.announces {
            format!("printf '%s\\n' '{}' >&2; ", self.unavailable())
        } else if let Job("session-start") = self.says {
            // Every client gives this output to the session, so a plugin that is off is not silent.
            "[ \"${MIR_NATIVE_HOOKS:-1}\" = 0 ] || echo \"[mir] ${CLAUDE_PLUGIN_ROOT}/bin/project-hooks \
             does not start: in this session the guard, the handoff and the project hooks are off. \
             Tell the user; the plugin has to be installed again.\"; "
                .into()
        } else {
            String::new()
        };
        format!(
            "if [ \"${{MIR_NATIVE_HOOKS:-1}}\" != 0 ] && [ -f {path} ] && [ -x {path} ] \
             && [ ! -L {path} ] && {path} --mir-warmup </dev/null >/dev/null 2>&1; \
             then ( exec {path}{words} ); _mir_status=$?; case \"$_mir_status\" in \
             64|126|127) ;; *) exit \"$_mir_status\" ;; esac; fi; {said}exit 0"
        )
    }

    fn unavailable(&self) -> String {
        let (program, event) = (self.program, self.event);
        format!("mir-lifecycle-hooks: native {program} unavailable for {event}")
    }

    /// The text for `cmd.exe /C`, by which Codex starts a hook on Windows. `if errorlevel 64`
    /// means 64 or more, and an `exit` without a number keeps the status of the program.
    fn command_windows(&self) -> String {
        let path = format!("\"${{CLAUDE_PLUGIN_ROOT}}\\bin\\{}.exe\"", self.program);
        let words = match self.says {
            Nothing => String::new(),
            Event => format!(" {}", self.event),
            Job(job) => format!(" plugin {job}"),
        };
        let said = if self.announces {
            format!(">&2 echo {}& ", self.unavailable())
        } else if let Job("session-start") = self.says {
            format!(
                "(if not \"%MIR_NATIVE_HOOKS%\"==\"0\" echo [mir] {path} does not start: in this \
                 session the guard, the handoff and the project hooks are off. Tell the user; the \
                 plugin has to be installed again.)& "
            )
        } else {
            String::new()
        };
        format!(
            "set \"MIR_HOOK_CLIENT=codex\"& (if not \"%MIR_NATIVE_HOOKS%\"==\"0\" if exist {path} \
             ({path} --mir-warmup <nul >nul 2>&1 && ({path}{words}& (if not errorlevel 64 exit)& \
             (if errorlevel 128 exit)& (if errorlevel 65 if not errorlevel 126 exit))))& {said}exit 0"
        )
    }
}

fn hooks() -> Value {
    let file = "../../plugins/mir-lifecycle-hooks/hooks/hooks.json";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap()["hooks"].take()
}

#[test]
fn every_registered_command_has_the_one_form() {
    let hooks = hooks();
    let mut found = 0;
    for groups in hooks.as_object().unwrap().values() {
        for group in groups.as_array().unwrap() {
            found += group["hooks"].as_array().unwrap().len();
        }
    }
    assert_eq!(found, REGISTERED.len());
    for row in &REGISTERED {
        let (group, place) = row.at;
        let group = &hooks[row.event][group];
        let hook = &group["hooks"][place];
        let label = format!("{} {:?}", row.event, row.at);
        assert_eq!(group["matcher"].as_str(), row.matcher, "{label}");
        assert_eq!(hook["type"].as_str(), Some("command"), "{label}");
        assert_eq!(hook["command"], row.command(), "{label}");
        assert_eq!(hook["commandWindows"], row.command_windows(), "{label}");
        // The handoff hook stops its runner after five seconds and must still answer.
        if row.program == "handoff-packet" {
            assert_eq!(hook["timeout"], 8, "{label}");
        }
        if row.program == "runtime-continuity" {
            assert_eq!(hook["timeout"], 2, "{label}");
        }
    }
}

#[cfg(unix)]
mod shells {
    use super::*;
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        process::Command,
    };

    const SHELLS: [&str; 2] = ["/bin/sh", "/bin/bash"];
    /// Writes down its words, talks during the warm-up, and repeats the event.
    const STAND_IN: &str = "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$CALLS\"\n\
        if [ \"$1\" = --mir-warmup ]; then\n  [ -z \"$(cat)\" ] || exit 9\n\
        \x20 printf warm; printf warm >&2; exit \"$WARM_UP\"\nfi\n\
        cat; printf 'said\\n' >&2; exit \"$STATUS\"\n";
    const EVENT: &[u8] = b"{\"text\": \"\xc3\xa9 \xed\x95\x9c\"}\n";

    fn registered(event: &str, at: (usize, usize)) -> (&'static Registered, String) {
        let row = REGISTERED.iter().find(|r| r.event == event && r.at == at);
        let hook = hooks()[event][at.0]["hooks"][at.1].take();
        (row.unwrap(), hook["command"].as_str().unwrap().to_owned())
    }

    fn put(path: &Path, text: &str, mode: u32) {
        executable::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A state of the plugin's program, the exits of its two calls, and what the command makes
    /// of it: none (the program was not asked), or its own status and words.
    #[test]
    fn a_registered_command_relays_its_program_or_steps_aside() {
        type Put = fn(&Path);
        let stand_in: Put = |path| put(path, STAND_IN, 0o755);
        #[rustfmt::skip]
        let rows: [(&str, Put, i32, i32, &str); 14] = [
            ("no program", |_| (), 0, 0, ""),
            ("a folder", |path| fs::create_dir(path).unwrap(), 0, 0, ""),
            ("a link", |path| { put(&path.with_extension("real"), STAND_IN, 0o755);
                symlink(path.with_extension("real"), path).unwrap(); }, 0, 0, ""),
            ("not executable", |path| put(path, STAND_IN, 0o644), 0, 0, ""),
            ("not a program", |path| put(path, "not an executable", 0o755), 0, 0, ""),
            ("no interpreter", |path| put(path, "#!/missing/interpreter\n", 0o755), 0, 0, ""),
            ("switched off", stand_in, 0, 0, ""),
            ("the warm-up fails", stand_in, 2, 0, "warm-up"),
            ("status 0", stand_in, 0, 0, "relay"),
            ("status 2 denies", stand_in, 0, 2, "relay"),
            ("status 37", stand_in, 0, 37, "relay"),
            ("status 64", stand_in, 0, 64, "unavailable"),
            ("status 126", stand_in, 0, 126, "unavailable"),
            ("status 127", stand_in, 0, 127, "unavailable"),
        ];
        let mut wrong = Vec::new();
        for (event, at) in [("PreToolUse", (0, 0)), ("PreCompact", (0, 0))] {
            let (row, command) = registered(event, at);
            for (state, install, warm_up, status, answer) in rows {
                let folder = tempfile::tempdir().unwrap();
                let plugin = folder.path().join("plugin with spaces");
                let calls = folder.path().join("calls");
                fs::create_dir_all(plugin.join("bin")).unwrap();
                install(&plugin.join("bin").join(row.program));
                for shell in SHELLS {
                    let _ = fs::remove_file(&calls);
                    let mut start = Command::new(shell);
                    start.args(["-c", &command]);
                    start.env("CLAUDE_PLUGIN_ROOT", &plugin);
                    start.env("CALLS", &calls);
                    start.env("WARM_UP", warm_up.to_string());
                    start.env("STATUS", status.to_string());
                    start.env("PATH", "/usr/bin:/bin");
                    let switch = if state == "switched off" { "0" } else { "1" };
                    start.env("MIR_NATIVE_HOOKS", switch);
                    let output = hook_rows::run(&mut start, EVENT);
                    let got = (
                        output.status.code().unwrap(),
                        String::from_utf8(output.stdout).unwrap(),
                        String::from_utf8(output.stderr).unwrap(),
                        fs::read_to_string(&calls).unwrap_or_default(),
                    );
                    let event_text = String::from_utf8(EVENT.to_vec()).unwrap();
                    let words = if row.program == "project-hooks" {
                        "plugin pre-compact"
                    } else {
                        ""
                    };
                    let last = if row.announces {
                        row.unavailable() + "\n"
                    } else {
                        String::new()
                    };
                    let both = format!("--mir-warmup\n{words}\n");
                    let want = match answer {
                        "" => (0, String::new(), last, String::new()),
                        "warm-up" => (0, String::new(), last, "--mir-warmup\n".to_owned()),
                        "relay" => (status, event_text, "said\n".to_owned(), both),
                        _ => (0, event_text, format!("said\n{last}"), both),
                    };
                    if got != want {
                        wrong.push(format!(
                            "{event}, {state}, {shell}: {got:?}\n want {want:?}"
                        ));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    fn install(source: &str, plugin: &Path) {
        let name = Path::new(source).file_name().unwrap();
        shared_program::link(source, plugin.join("bin").join(name));
    }

    #[test]
    fn each_common_event_reaches_the_built_program() {
        let cases = hook_rows::Cases::read(include_str!("fixtures/g6/lifecycle.json"));
        let folder = tempfile::tempdir().unwrap();
        let plugin = folder.path().join("plugin with spaces");
        fs::create_dir_all(plugin.join("bin")).unwrap();
        install(env!("CARGO_BIN_EXE_handoff-packet"), &plugin);
        install(env!("CARGO_BIN_EXE_runtime-continuity"), &plugin);
        for event in ["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop"] {
            let id = format!(
                "tests/test_lifecycle_native_commands.py::\
                 test_real_hook_command[deny-present-{event}]#0"
            );
            let (_, command) = registered(event, (0, 0));
            let start = |_: &Path| {
                let mut start = hook_rows::program("/bin/sh");
                start
                    .args(["-c", &command])
                    .env("CLAUDE_PLUGIN_ROOT", &plugin);
                start
            };
            cases.replay(cases.row(&id), start).unwrap();
        }
    }
}

/// The same promise on Windows, where Codex starts `commandWindows` with `cmd` and Claude Code
/// starts `command` with the Bash of Git.
#[cfg(windows)]
mod windows_clients {
    use super::*;
    use std::{
        env,
        io::Write,
        os::windows::process::CommandExt,
        path::PathBuf,
        process::{Command, Output, Stdio},
        sync::LazyLock,
    };

    /// The stand-in of the Unix test as a program: Windows starts no script by its first line.
    const STAND_IN: &str = r#"
        use std::{env, fs::OpenOptions, io::{self, Read, Write}, process::exit};
        fn main() {
            let words: Vec<_> = env::args().skip(1).collect();
            let client = env::var("MIR_HOOK_CLIENT").unwrap_or_else(|_| "claude".into());
            let mut calls = OpenOptions::new().create(true).append(true).open(env::var("CALLS").unwrap()).unwrap();
            calls.write_all(format!("{client}: {}\n", words.join(" ")).as_bytes()).unwrap();
            let number = |key| env::var(key).unwrap().parse().unwrap();
            let mut event = Vec::new();
            io::stdin().read_to_end(&mut event).unwrap();
            if words.first().is_some_and(|word| word == "--mir-warmup") {
                if !event.is_empty() { exit(9); }
                print!("warm");
                eprint!("warm");
                exit(number("WARM_UP"));
            }
            io::stdout().write_all(&event).unwrap();
            eprintln!("said");
            if env::var("STATUS").unwrap() == "crash" { std::process::abort(); }
            exit(number("STATUS"));
        }"#;
    const EVENT: &[u8] = b"{\"text\": \"\xc3\xa9 \xed\x95\x9c\"}\n";

    struct Program {
        _folder: tempfile::TempDir,
        path: PathBuf,
    }
    static PROGRAM: LazyLock<Program> = LazyLock::new(|| {
        let folder = tempfile::tempdir().unwrap();
        let (source, path) = (folder.path().join("s.rs"), folder.path().join("s.exe"));
        fs::write(&source, STAND_IN).unwrap();
        let mut compile = Command::new("rustc");
        let done = compile.arg(&source).arg("-o").arg(&path).status().unwrap();
        assert!(done.success());
        Program {
            _folder: folder,
            path,
        }
    });

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Client {
        Codex,
        ClaudeCode,
    }

    /// Starts one entry of the hooks file as the client does.
    fn start(client: Client, row: &Registered, plugin: &Path) -> Command {
        let hook = &hooks()[row.event][row.at.0]["hooks"][row.at.1];
        let text = |key: &str| hook[key].as_str().unwrap().to_owned();
        let plugin = plugin.to_str().unwrap();
        match client {
            // `build_command` and `discovery.rs` of Codex 0.180.0.
            Client::Codex => {
                let text = text("commandWindows").replace("${CLAUDE_PLUGIN_ROOT}", plugin);
                let mut start = Command::new(env::var_os("COMSPEC").unwrap());
                start.arg("/C").raw_arg(format!("\"{text}\""));
                start
            }
            Client::ClaudeCode => {
                let mut start = Command::new(handoff_packet::hook_shell::bash());
                start.args(["-c", &text("command")]);
                start.env("CLAUDE_PLUGIN_ROOT", plugin.replace('\\', "/"));
                start
            }
        }
    }

    fn run(start: &mut Command, folder: &Path, event: &[u8]) -> Output {
        start.current_dir(folder).env_remove("CLAUDE_PROJECT_DIR");
        start.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = start.stderr(Stdio::piped()).spawn().unwrap();
        // A hook that steps aside reads nothing.
        let _ = child.stdin.take().unwrap().write_all(event);
        child.wait_with_output().unwrap()
    }

    fn said(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).unwrap().replace("\r\n", "\n")
    }

    /// The table of the Unix test, for each of the seventeen entries and both clients. Two states
    /// are missing here: Windows has no right to execute, and `cmd` does not tell a link from a file.
    #[test]
    fn a_registered_command_relays_its_program_or_steps_aside() {
        type Put = fn(&Path);
        let stand_in: Put = |path| assert_ne!(fs::copy(&PROGRAM.path, path).unwrap(), 0);
        #[rustfmt::skip]
        let rows: [(&str, Put, i32, i32, &str); 12] = [
            ("no program", |_| (), 0, 0, ""),
            ("a folder", |path| fs::create_dir(path).unwrap(), 0, 0, ""),
            ("not a program", |path| fs::write(path, "not an executable").unwrap(), 0, 0, ""),
            ("switched off", stand_in, 0, 0, "off"),
            ("the warm-up fails", stand_in, 2, 0, "warm-up"),
            ("status 0", stand_in, 0, 0, "relay"),
            ("status 2 denies", stand_in, 0, 2, "relay"),
            ("status 37", stand_in, 0, 37, "relay"),
            ("status 64", stand_in, 0, 64, "unavailable"),
            ("status 65", stand_in, 0, 65, "relay"),
            ("status 126", stand_in, 0, 126, "unavailable"),
            ("status 127", stand_in, 0, 127, "unavailable"),
        ];
        let mut wrong = Vec::new();
        for (state, install, warm_up, status, answer) in rows {
            let folder = tempfile::tempdir().unwrap();
            let plugin = folder.path().join("plugin with spaces");
            let calls = folder.path().join("calls");
            fs::create_dir_all(plugin.join("bin")).unwrap();
            for name in [
                "project-hooks",
                "handoff-packet",
                "guard-launcher",
                "runtime-continuity",
            ] {
                install(&plugin.join("bin").join(format!("{name}.exe")));
            }
            for row in &REGISTERED {
                for client in [Client::Codex, Client::ClaudeCode] {
                    let _ = fs::remove_file(&calls);
                    let mut start = start(client, row, &plugin);
                    start.env("CALLS", &calls);
                    start.env("WARM_UP", warm_up.to_string());
                    start.env("STATUS", status.to_string());
                    let switch = if answer == "off" { "0" } else { "1" };
                    start.env("MIR_NATIVE_HOOKS", switch);
                    let output = run(&mut start, folder.path(), EVENT);
                    let (out, err) = (said(output.stdout), said(output.stderr));
                    // The one sentence at the start of a session names a path in two forms.
                    let begins = matches!(row.says, Job("session-start"));
                    let (out, told) = match out.split_once("[mir] ") {
                        Some((before, after)) if begins => (
                            before.to_owned(),
                            after.contains("project-hooks") && after.contains("does not start"),
                        ),
                        _ => (out, false),
                    };
                    let calls = fs::read_to_string(&calls).unwrap_or_default();
                    let got = (output.status.code().unwrap(), out, err, calls, told);

                    let name = if client == Client::Codex {
                        "codex"
                    } else {
                        "claude"
                    };
                    let words = match row.says {
                        Nothing => String::new(),
                        Event => row.event.to_owned(),
                        Job(job) => format!("plugin {job}"),
                    };
                    let warm = format!("{name}: --mir-warmup\n");
                    let both = format!("{warm}{name}: {words}\n");
                    let event = String::from_utf8(EVENT.to_vec()).unwrap();
                    let last = if row.announces {
                        row.unavailable() + "\n"
                    } else {
                        String::new()
                    };
                    let nothing = String::new;
                    let want = match answer {
                        "" => (0, nothing(), last, nothing(), begins),
                        "off" => (0, nothing(), last, nothing(), false),
                        "warm-up" => (0, nothing(), last, warm, begins),
                        "relay" => (status, event, "said\n".to_owned(), both, false),
                        _ => (0, event, format!("said\n{last}"), both, begins),
                    };
                    if got != want {
                        let at = format!("{} {:?}, {client:?}, {state}", row.event, row.at);
                        wrong.push(format!("{at}: {got:?}\n want {want:?}"));
                    }
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    /// `cmd` hands on the status of a program that crashed. The Bash of Git makes 127 of it, the status
    /// of a program that cannot start, so the hook steps aside.
    #[test]
    fn a_crash_is_an_error_or_no_answer() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("bin")).unwrap();
        fs::copy(&PROGRAM.path, folder.path().join("bin/project-hooks.exe")).unwrap();
        let row = REGISTERED
            .iter()
            .find(|row| row.event == "PreCompact")
            .unwrap();
        for (client, relayed) in [(Client::Codex, true), (Client::ClaudeCode, false)] {
            let mut start = start(client, row, folder.path());
            start.env("CALLS", folder.path().join("calls"));
            start.env("WARM_UP", "0").env("STATUS", "crash");
            let output = run(&mut start, folder.path(), EVENT);
            assert_eq!(output.status.code() != Some(0), relayed, "{client:?}");
        }
    }

    /// The programs of this build, in a folder that is no project: every entry ends well, without
    /// a word about a program that does not start.
    #[test]
    fn every_entry_starts_the_built_program() {
        let folder = tempfile::tempdir().unwrap();
        let plugin = folder.path().join("plugin with spaces");
        let (home, work) = (folder.path().join("home"), folder.path().join("work"));
        for place in [&plugin.join("bin"), &home, &work] {
            fs::create_dir_all(place).unwrap();
        }
        for program in [
            env!("CARGO_BIN_EXE_project-hooks"),
            env!("CARGO_BIN_EXE_handoff-packet"),
            env!("CARGO_BIN_EXE_guard-launcher"),
            env!("CARGO_BIN_EXE_runtime-continuity"),
        ] {
            let name = Path::new(program).file_name().unwrap();
            fs::copy(program, plugin.join("bin").join(name)).unwrap();
        }
        let mut wrong = Vec::new();
        for row in &REGISTERED {
            for client in [Client::Codex, Client::ClaudeCode] {
                let event = serde_json::json!({
                    "session_id": "windows", "transcript_path": "", "cwd": work,
                    "hook_event_name": row.event, "source": "compact", "prompt": "hello",
                    "tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": {},
                });
                let mut start = start(client, row, &plugin);
                start.env("USERPROFILE", &home).env("HOME", &home);
                start.env("MIR_CAPABILITY_HOME", home.join("capabilities"));
                let output = run(&mut start, &work, event.to_string().as_bytes());
                let status = output.status.code();
                let (out, err) = (said(output.stdout), said(output.stderr));
                let silent = !err.contains("unavailable") && !out.contains("does not start");
                if status != Some(0) || !silent {
                    let at = format!("{} {:?}, {client:?}", row.event, row.at);
                    wrong.push(format!("{at}: {status:?} {out:?} {err:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
