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

const EDITS: Option<&str> = Some("^(Bash|apply_patch|Edit|Write)$");
#[rustfmt::skip]
const REGISTERED: [Registered; 17] = [
    hook("SessionStart", (0, 0), None, "runtime-continuity", Nothing),
    hook("SessionStart", (0, 1), None, "project-hooks", Job("session-start")),
    hook("SessionStart", (1, 0), Some("^compact$"), "project-hooks", Job("compact-resume")),
    hook("UserPromptSubmit", (0, 0), None, "handoff-packet", Nothing),
    hook("UserPromptSubmit", (0, 1), None, "project-hooks", Job("prompt-submit")),
    Registered { announces: true, ..hook("PreToolUse", (0, 0), None, "handoff-packet", Nothing) },
    hook("PreToolUse", (0, 1), None, "guard-launcher", Event),
    hook("PreToolUse", (1, 0), Some("^Bash$"), "project-hooks", Job("pre-merge-gate")),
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

    fn command_windows(&self) -> String {
        let word = if let Job(job) = self.says {
            job
        } else {
            self.event
        };
        format!(
            "python3 \"${{CLAUDE_PLUGIN_ROOT}}\\hooks\\windows_hook.py\" {} {word} ; \
             exit $LASTEXITCODE",
            self.program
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
