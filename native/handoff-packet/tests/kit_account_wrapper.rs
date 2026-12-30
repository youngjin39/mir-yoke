#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

#[path = "support/executable.rs"]
mod executable;

const RECORD: &str = ".local/state/mir/capability-home";
const CONSOLE: &str = "active/plugins/mir-lifecycle-hooks/bin/mir";
const REFUSAL: &[u8] =
    b"mir: account console unavailable; sync Mir capabilities for this account\n";
const SENTINEL: &[u8] = b"#!/bin/sh\npwd -P\nprintf '<%s>\\n' \"$@\"\nexit 42\n";
const DECOY: &[u8] = b"#!/bin/sh\nprintf 'decoy\\n' > decoy-ran\nexit 43\n";

/// The wrapper before the one that also runs on Windows, and the present one.
fn wrappers() -> [PathBuf; 2] {
    [
        "tests/fixtures/kit-record/account-wrapper-1.sh",
        "../../recipes/project-agent-kit/central/scripts/mir.sh",
    ]
    .map(|path| Path::new(env!("CARGO_MANIFEST_DIR")).join(path))
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn executable(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    executable::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fixture {
    _temp: TempDir,
    account: PathBuf,
    bridge: PathBuf,
    project: PathBuf,
    external: PathBuf,
    path_decoy: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let fixture = Self {
            _temp: temp,
            account: root.join("account"),
            bridge: root.join("bridge"),
            project: root.join("project"),
            external: root.join("external operator's console"),
            path_decoy: root.join("path"),
        };
        executable(&fixture.external.join(CONSOLE), SENTINEL);
        executable(&fixture.bridge.join("decoy-home").join(CONSOLE), DECOY);
        pointer(
            &fixture.bridge.join(RECORD),
            &fixture.bridge.join("decoy-home"),
        );
        for home in [&fixture.account, &fixture.bridge] {
            for cache in ["Library/Caches/mir/capabilities", ".cache/mir/capabilities"] {
                executable(&home.join(cache).join(CONSOLE), DECOY);
            }
        }
        executable(&fixture.path_decoy.join("mir"), DECOY);
        put(&fixture.project.join("glob-match"), b"");
        fixture
    }

    fn record(&self) -> PathBuf {
        self.account.join(RECORD)
    }

    fn command(&self) -> Command {
        let mut command = Command::new("/usr/bin/env");
        command
            .current_dir(&self.project)
            .args(["-i", "PATH=/usr/bin:/bin"])
            .arg(assignment("HOME=", self.bridge.as_os_str()));
        command
    }

    /// The present wrapper; the earlier one must give the same answer.
    fn run(&self, override_home: Option<&OsStr>, path_decoy: bool) -> Output {
        let [earlier, present] =
            wrappers().map(|wrapper| self.run_one(&wrapper, override_home, path_decoy));
        assert_eq!(earlier, present);
        present
    }

    fn run_one(&self, wrapper: &Path, override_home: Option<&OsStr>, path_decoy: bool) -> Output {
        let source = fs::read_to_string(wrapper).expect("read the account wrapper");
        let start = source.find("account_home() {\n").unwrap();
        let end = start + source[start..].find("\n}\n").unwrap() + "\n}\n".len();
        let mut source = source;
        // Replace only the account resolver in the fixture copy.
        source.replace_range(
            start..end,
            "account_home() {\n    printf '%s\\n' \"$FIXTURE_ACCOUNT\"\n}\n",
        );
        let script = self.project.join("scripts/mir.sh");
        put(&script, source.as_bytes());

        let mut command = self.command();
        command.arg(assignment("FIXTURE_ACCOUNT=", self.account.as_os_str()));
        if let Some(home) = override_home {
            command.arg(assignment("MIR_CAPABILITY_HOME=", home));
        }
        if path_decoy {
            let mut path = self.path_decoy.as_os_str().to_owned();
            path.push(":/usr/bin:/bin");
            command.arg(assignment("PATH=", &path));
        }
        command
            .args([
                "/bin/sh",
                "./scripts/mir.sh",
                "context",
                "pull",
                "two words",
                "",
                "*",
            ])
            .output()
            .unwrap()
    }

    fn refuses(&self, output: Output) {
        assert_eq!(output.status.code(), Some(127), "{output:?}");
        assert_eq!(output.stdout, b"");
        assert_eq!(output.stderr, REFUSAL);
        assert!(!self.project.join("decoy-ran").exists());
    }

    fn resolves(&self, output: Output) {
        assert_eq!(output.status.code(), Some(42), "{output:?}");
        let mut expected = self.project.as_os_str().as_bytes().to_vec();
        expected.extend_from_slice(b"\n<context>\n<pull>\n<two words>\n<>\n<*>\n");
        assert_eq!(output.stdout, expected);
        assert_eq!(output.stderr, b"");
        assert!(!self.project.join("decoy-ran").exists());
    }
}

fn assignment(name: &str, value: &OsStr) -> std::ffi::OsString {
    let mut assignment = std::ffi::OsString::from(name);
    assignment.push(value);
    assignment
}

fn pointer(record: &Path, home: &Path) {
    let mut bytes = home.as_os_str().as_bytes().to_vec();
    bytes.push(b'\n');
    put(record, &bytes);
}

#[test]
fn recorded_home_preserves_cwd_arguments_and_exit_status() {
    let fixture = Fixture::new();
    pointer(&fixture.record(), &fixture.external);
    fixture.resolves(fixture.run(None, false));
}

#[test]
fn missing_record_never_uses_bridge_default_caches_or_path() {
    let fixture = Fixture::new();
    fixture.refuses(fixture.run(None, true));
}

#[test]
fn rejects_malformed_record_bytes() {
    let fixture = Fixture::new();
    let home = fixture.external.as_os_str().as_bytes();
    for record in [
        b"relative\n".to_vec(),
        [home, b"\n\n"].concat(),
        [home, b"\nsecond\n"].concat(),
        [home, b"\nsecond"].concat(),
        home.to_vec(),
        [home, b"\0\n"].concat(),
        [home, b"\r\n"].concat(),
        [home, b"\x7f\n"].concat(),
        [home, b"/\n"].concat(),
        [home, b"/.\n"].concat(),
        [home, b"/../\n"].concat(),
        [b"/", home, b"\n"].concat(),
    ] {
        put(&fixture.record(), &record);
        fixture.refuses(fixture.run(None, false));
    }
}

#[test]
fn rejects_existing_homes_with_control_bytes() {
    let fixture = Fixture::new();
    for name in ["control\nlf", "control\x01soh"] {
        let home = fixture.external.join(name);
        executable(&home.join(CONSOLE), DECOY);
        pointer(&fixture.record(), &home);

        fixture.refuses(fixture.run(Some(home.as_os_str()), false));
        fixture.refuses(fixture.run(None, false));
    }
}

#[test]
fn rejects_missing_or_linked_record_parents_and_homes() {
    let fixture = Fixture::new();
    pointer(&fixture.record(), &fixture.external.join("missing"));
    fixture.refuses(fixture.run(None, false));

    let elsewhere = fixture.project.join("pointer");
    pointer(&elsewhere, &fixture.external);
    fs::remove_file(fixture.record()).unwrap();
    symlink(&elsewhere, fixture.record()).unwrap();
    fixture.refuses(fixture.run(None, false));

    fs::remove_file(fixture.record()).unwrap();
    let state = fixture.account.join(".local/state");
    let moved = fixture.project.join("state");
    fs::rename(&state, &moved).unwrap();
    pointer(&moved.join("mir/capability-home"), &fixture.external);
    symlink(moved, state).unwrap();
    fixture.refuses(fixture.run(None, false));
}

#[test]
fn rejects_non_executable_and_linked_console_paths() {
    let fixture = Fixture::new();
    pointer(&fixture.record(), &fixture.external);
    let console = fixture.external.join(CONSOLE);
    fs::set_permissions(&console, fs::Permissions::from_mode(0o644)).unwrap();
    fixture.refuses(fixture.run(None, false));

    let saved = fixture.project.join("console");
    fs::rename(&console, &saved).unwrap();
    fs::set_permissions(&saved, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&saved, &console).unwrap();
    fixture.refuses(fixture.run(None, false));

    fs::remove_file(&console).unwrap();
    fs::rename(&saved, &console).unwrap();
    let plugins = fixture.external.join("active/plugins");
    let saved = fixture.project.join("plugins");
    fs::rename(&plugins, &saved).unwrap();
    symlink(saved, plugins).unwrap();
    fixture.refuses(fixture.run(None, false));
}

#[test]
fn explicit_home_takes_precedence_and_invalid_home_never_falls_back() {
    let fixture = Fixture::new();
    put(&fixture.record(), b"invalid record\n");
    fixture.resolves(fixture.run(Some(fixture.external.as_os_str()), false));

    pointer(&fixture.record(), &fixture.external);
    fixture.resolves(fixture.run(Some(OsStr::new("")), false));
    for invalid in [
        OsStr::new("relative"),
        fixture.external.join("missing").as_os_str(),
        fixture.external.join(".").as_os_str(),
        fixture.external.join("").as_os_str(),
        OsStr::from_bytes(b"/has\nnewline"),
    ] {
        fixture.refuses(fixture.run(Some(invalid), false));
    }
}

#[test]
fn unmodified_wrapper_ignores_the_bridge_home() {
    let fixture = Fixture::new();
    // Supply synthetic passwd results to the unmodified script. Real account
    // state must stay outside the test, even on hosts with a synced console.
    let driver = r#"
fixture_command() {
    case "$1:$2:$3" in
        -p:id:-P) printf 'user:x:1:1:::::%s:/bin/sh\n' "$FIXTURE_ACCOUNT" ;;
        -p:getent:passwd) printf 'user:x:1:1::%s:/bin/sh\n' "$FIXTURE_ACCOUNT" ;;
        *) command "$@" ;;
    esac
}
alias command=fixture_command
. "$FIXTURE_WRAPPER"
"#;
    for wrapper in wrappers() {
        let output = fixture
            .command()
            .arg(assignment("FIXTURE_ACCOUNT=", fixture.account.as_os_str()))
            .arg(assignment("FIXTURE_WRAPPER=", wrapper.as_os_str()))
            .args(["/bin/sh", "-c", driver])
            .output()
            .unwrap();
        fixture.refuses(output);
    }
}

/// Git Bash with its two programs replaced: `C:` is the folder of the fixture. What Windows itself
/// does stands in `kit_account_wrapper_windows.rs`.
fn in_git_bash(fixture: &Fixture, system: &str, override_home: Option<&str>) -> Output {
    let driver = r#"
fixture_command() {
    case "$1:$2:$3:$4" in
        -p:uname:-s:) printf '%s\n' "$FIXTURE_SYSTEM" ;;
        -p:cygpath:-u:-F) [ "$5" = 40 ] && printf '%s\n' "$FIXTURE_ACCOUNT" ;;
        -p:cygpath:-u:C:*) printf '%s%s\n' "$FIXTURE_DRIVE" "$(printf '%s' "${4#C:}" | tr '\\' /)" ;;
        -p:cygpath:*) return 1 ;;
        *) command "$@" ;;
    esac
}
alias command=fixture_command
. "$FIXTURE_WRAPPER"
"#;
    let [_, present] = wrappers();
    let mut command = fixture.command();
    command
        .arg(assignment("FIXTURE_SYSTEM=", OsStr::new(system)))
        .arg(assignment("FIXTURE_ACCOUNT=", fixture.account.as_os_str()))
        .arg(assignment(
            "FIXTURE_DRIVE=",
            fixture.external.parent().unwrap().as_os_str(),
        ))
        .arg(assignment("FIXTURE_WRAPPER=", present.as_os_str()));
    if let Some(home) = override_home {
        command.arg(assignment("MIR_CAPABILITY_HOME=", OsStr::new(home)));
    }
    command
        .args(["/bin/sh", "-c", driver, "mir.sh"])
        .args(["context", "pull", "two words", "", "*"])
        .output()
        .unwrap()
}

#[test]
fn git_bash_starts_the_program_of_windows_below_a_drive() {
    let fixture = Fixture::new();
    let console = fixture.external.join(CONSOLE);
    // Only the program with the name that Windows needs is the console there.
    executable(&console, DECOY);
    let home = r"C:\external operator's console";
    put(&fixture.record(), format!("{home}\n").as_bytes());
    for system in ["MINGW64_NT-10.0-26100", "MSYS_NT-10.0-26100"] {
        fixture.refuses(in_git_bash(&fixture, system, None));
    }
    executable(&console.with_extension("exe"), SENTINEL);
    for system in ["MINGW64_NT-10.0-26100", "MSYS_NT-10.0-26100"] {
        fixture.resolves(in_git_bash(&fixture, system, None));
        fixture.resolves(in_git_bash(&fixture, system, Some(home)));
    }
    for other in [
        r"C:\",
        r"C:external operator's console",
        r"C:/external operator's console",
        r"C:\external operator's console\",
        r"C:\\external operator's console",
        r"C:\.\external operator's console",
        r"C:\path\..\external operator's console",
        r"\\?\C:\external operator's console",
        r"\\server\share",
        r"external operator's console",
        fixture.external.to_str().unwrap(),
    ] {
        fixture.refuses(in_git_bash(&fixture, "MINGW64_NT-10.0-26100", Some(other)));
        put(&fixture.record(), format!("{other}\n").as_bytes());
        fixture.refuses(in_git_bash(&fixture, "MINGW64_NT-10.0-26100", None));
    }
    // A system that the wrapper does not know has no account to ask.
    put(&fixture.record(), format!("{home}\n").as_bytes());
    fixture.refuses(in_git_bash(&fixture, "Plan9", None));
}
