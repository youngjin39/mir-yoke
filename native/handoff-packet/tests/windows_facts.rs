//! What Windows does where the capability manager depends on it. Each test asks and prints the answer; it fails only
//! when it could not ask. The rules that follow from the answers have tests of their own.
#![cfg(windows)]
use std::{
    fmt::Debug,
    fs, io,
    io::{BufRead, BufReader},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::OnceLock,
};

fn fact(question: &str, answer: impl Debug) {
    println!("FACT {question}: {answer:?}");
}
fn stand_in() -> &'static Path {
    static BUILT: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, program) = BUILT.get_or_init(|| {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("stand-in.exe");
        let mut compile = Command::new("rustc");
        compile.args(["--edition", "2024", "tests/windows_facts/stand_in.rs", "-o"]);
        let built = compile
            .arg(&program)
            .current_dir(env!("CARGO_MANIFEST_DIR"));
        assert!(built.status().unwrap().success());
        (folder, program)
    });
    program
}

/// A program that runs until it is dropped.
struct Running(Child);
impl Running {
    fn start(program: &Path, cwd: &Path) -> Self {
        let mut start = Command::new(program);
        start.arg("waits").current_dir(cwd).stdin(Stdio::piped());
        let mut child = start.stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "up");
        Self(child)
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

/// A capability home with a program in its active folder.
struct Home {
    _folder: tempfile::TempDir,
    base: PathBuf,
    active: PathBuf,
    program: PathBuf,
}
fn home() -> Home {
    let folder = tempfile::tempdir().unwrap();
    let base = folder.path().to_owned();
    let active = base.join("active");
    let bin = active.join("plugins/mir-lifecycle-hooks/bin");
    fs::create_dir_all(&bin).unwrap();
    let program = bin.join("mir.exe");
    fs::copy(stand_in(), &program).unwrap();
    fs::write(active.join("a.json"), "{}").unwrap();
    Home {
        _folder: folder,
        base,
        active,
        program,
    }
}
fn told(result: io::Result<()>) -> Result<(), Option<i32>> {
    result.map_err(|error| error.raw_os_error())
}

#[test]
fn a_folder_changes_its_name_while_it_is_used() {
    let at = home();
    fs::rename(&at.active, at.base.join("aside")).expect("nothing uses it");

    let ask = |question: &str, uses: &dyn Fn(&Home) -> Box<dyn std::any::Any>| {
        let at = home();
        let _user = uses(&at);
        let renamed = told(fs::rename(&at.active, at.base.join("aside")));
        fact(&format!("rename a folder while {question}"), renamed);
    };
    ask("a program below it runs", &|at| {
        Box::new(Running::start(&at.program, &at.base))
    });
    ask("a program from elsewhere works in it", &|at| {
        Box::new(Running::start(stand_in(), &at.active))
    });
    ask("a file below it is open as Rust opens it", &|at| {
        Box::new(fs::File::open(at.active.join("a.json")).unwrap())
    });
    ask("a file below it is open for readers only", &|at| {
        let mut open = fs::OpenOptions::new();
        Box::new(
            open.read(true)
                .share_mode(1)
                .open(at.active.join("a.json"))
                .unwrap(),
        )
    });
}

#[test]
fn a_running_program_moves_aside() {
    // Each question has a home of its own, because an answer changes what stands there.
    let used = || {
        let at = home();
        let running = Running::start(&at.program, &at.base);
        (at, running)
    };
    let (at, _running) = used();
    let copy = at.base.join("new.exe");
    fs::copy(stand_in(), &copy).unwrap();
    fact(
        "put a file in the place of a running program",
        told(fs::rename(&copy, &at.program)),
    );

    let (at, _running) = used();
    fact(
        "remove a running program",
        told(fs::remove_file(&at.program)),
    );
    fact("its name is still there", at.program.exists());

    let (at, running) = used();
    let aside = at.base.join("mir.exe.old");
    let moved = told(fs::rename(&at.program, &aside));
    fact(
        "move a running program to another folder of the disk",
        moved,
    );
    let renamed = told(fs::rename(&at.active, at.base.join("before")));
    fact("then rename the folder that it was in", renamed);
    if moved.is_ok() {
        fact(
            "remove the moved program while it runs",
            told(fs::remove_file(&aside)),
        );
        drop(running);
        if aside.exists() {
            fact(
                "remove the moved program after its end",
                told(fs::remove_file(&aside)),
            );
        }
    }
}

#[test]
fn a_tree_goes_while_it_is_used() {
    let at = home();
    let file = at.active.join("a.json");
    let mut rights = fs::metadata(&file).unwrap().permissions();
    rights.set_readonly(true);
    fs::set_permissions(&file, rights).unwrap();
    fact(
        "remove a tree with a read-only file",
        told(fs::remove_dir_all(&at.active)),
    );

    let at = home();
    let _running = Running::start(&at.program, &at.base);
    fact(
        "remove a tree with a running program",
        told(fs::remove_dir_all(&at.active)),
    );
    fact("the program is still there", at.program.exists());
    fact(
        "the file beside it is still there",
        at.active.join("a.json").exists(),
    );
}

/// The settings with which `capabilities/git.rs` starts Git, beside an account whose own settings are bad ones.
#[test]
fn git_without_the_settings_of_the_account() {
    let folder = tempfile::tempdir().unwrap();
    let (user, work) = (folder.path().join("user"), folder.path().join("work"));
    let hooks = user.join("hooks");
    for folder in [&hooks, &work] {
        fs::create_dir_all(folder).unwrap();
    }
    let slashes = hooks.to_str().unwrap().replace('\\', "/");
    let settings =
        format!("[core]\n\tautocrlf = true\n\thooksPath = {slashes}\n[probe]\n\tseen = yes\n");
    fs::write(user.join(".gitconfig"), settings).unwrap();
    fs::write(
        hooks.join("post-checkout"),
        "#!/bin/sh\necho ran > hook-ran\n",
    )
    .unwrap();
    fs::write(work.join("a.txt"), "one\ntwo\n").unwrap();
    for null in ["/dev/null", "NUL"] {
        let git = |words: &[&str]| {
            let mut git = Command::new("git");
            git.args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
                .args(words);
            git.current_dir(&work)
                .env("USERPROFILE", &user)
                .env("HOME", &user);
            git.env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", null);
            let output = git.output().unwrap();
            let told = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            (
                output.status.code(),
                String::from_utf8_lossy(&output.stdout).trim().to_owned(),
                told,
            )
        };
        fact(
            &format!("{null}: a setting of the account"),
            git(&["config", "--get", "probe.seen"]),
        );
        if !work.join(".git").exists() {
            fact(&format!("{null}: init"), git(&["init", "--quiet"]));
            fact(&format!("{null}: add"), git(&["add", "a.txt"]));
            fact(
                &format!("{null}: commit"),
                git(&["commit", "--quiet", "-m", "a"]),
            );
        }
        // The hooks of the repository itself, which only `core.hooksPath` keeps away.
        fs::create_dir_all(work.join(".git/hooks")).unwrap();
        fs::copy(
            hooks.join("post-checkout"),
            work.join(".git/hooks/post-checkout"),
        )
        .unwrap();
        for (question, path) in [
            ("with the hooks away", Some(null)),
            ("with the hooks", None),
        ] {
            let _ = fs::remove_file(work.join("a.txt"));
            let _ = fs::remove_file(work.join("hook-ran"));
            let path = path.map(|null| format!("core.hooksPath={null}"));
            let mut words = path.as_ref().map_or(vec![], |path| vec!["-c", path]);
            words.extend(["checkout", "--quiet", "HEAD", "--", "a.txt"]);
            fact(&format!("{null}: checkout {question}"), git(&words));
            fact("a hook ran", work.join("hook-ran").exists());
            fact("the text", fs::read_to_string(work.join("a.txt")));
        }
    }
    fact(
        "remove its own .git",
        told(fs::remove_dir_all(work.join(".git"))),
    );
}

#[test]
fn a_client_that_is_a_cmd_file() {
    let folder = tempfile::tempdir().unwrap();
    let bin = folder.path().join("npm (x86) & more");
    fs::create_dir(&bin).unwrap();
    fs::copy(stand_in(), bin.join("shown.exe")).unwrap();
    let client = bin.join("claude.cmd");
    fs::write(&client, "@\"%~dp0shown.exe\" %*\r\n@exit /b 7\r\n").unwrap();
    let market = |path: &'static str| vec!["plugin", "marketplace", "add", path];
    for words in [
        market(r"C:\Users\A Person\AppData\Local\Mir\capabilities\active"),
        market(r"C:\a & b (c)\100% %PATH%\d^e!f"),
        market(r"\\?\C:\a b\active\"),
        market("C:\\caf\u{e9}\\\u{65e5}\u{672c}"),
        vec![
            "plugin",
            "install",
            "mir-core@mir-yoke",
            "--scope",
            "user",
            "",
        ],
        vec!["a \"quoted\" word"],
    ] {
        let arrived = Command::new(&client).args(&words).output();
        let arrived = arrived.map(|output| {
            let lines = String::from_utf8_lossy(&output.stdout).into_owned();
            let expected: String = words.iter().map(|word| format!("{word:?}\n")).collect();
            let same = lines == expected;
            (
                output.status.code(),
                same,
                if same { String::new() } else { lines },
            )
        });
        fact(&format!("claude.cmd with {words:?}"), arrived);
    }
    let bare = Command::new("claude").env("PATH", &bin).output();
    fact(
        "`claude` is found when only claude.cmd is on the PATH",
        bare.map(|o| o.status.code()),
    );
}

#[test]
fn ctrl_c_waits() {
    let folder = tempfile::tempdir().unwrap();
    for how in ["plain", "held", "with-child", "sends-again", "ignored"] {
        let mut start = Command::new(stand_in());
        let output = start
            .args(["console", "sends", how])
            .arg(folder.path().join(how))
            .output()
            .unwrap();
        fact(
            &format!("Ctrl-C, {how}"),
            String::from_utf8_lossy(&output.stdout),
        );
    }
}

/// The steps of `install.sh` in which the console writes and in which the script goes back, with three ways to wait for
/// the console. Windows lets nobody write into the file of a running program, so that file tells whether it has ended.
const INSTALLER: &str = r#"set -euo pipefail
program=$1 up=$2 back=$3 log=$4 by=$5 way=$6 end=$7
now() { echo $((${EPOCHREALTIME/[.,]/} / 1000)); }
strike() { [ "$by" = signal ] || return 0; (sleep 1; [ -e "$up.sent" ] || now > "$up.sent"; kill -INT 0) & }
tell() {
  local at done=no; at=$(($(now) - $(cat "$up.sent" || echo 0)))
  ! grep -q 'the work is done' "$log.program" || done=yes
  echo "$at ms after the Ctrl-C, the work is done: $done; $1" >> "$log"
}
runs() { ! { : >> "$program"; } 2>/dev/null; }
trap '' HUP TERM
stopped='' code=0
if [ "$way" = ignoring ]; then trap '' INT; else trap 'stopped=1' INT; fi
strike
if [ "$way" = background ]; then
  "$program" installs "$up" "$end" > "$log.program" & pid=$!
  wait "$pid" || code=$?
else
  "$program" installs "$up" "$end" > "$log.program" || code=$?
fi
trap '' INT
tell "Bash goes on with $code, the script saw ${stopped:-nothing}"
limit=$((SECONDS + 6))
while runs; do
  if [ "$SECONDS" -ge "$limit" ]; then tell "it still runs, and nothing is touched"; exit 6; fi
  sleep 0.1 || true
done
[ "$way" != background ] || { code=0; wait "$pid" || code=$?; }
tell "the program has ended, the code is $code"
strike
: > "$back"
sleep 2 || echo "a program of the way back ended with $?" >> "$log"
cp "$log" "$log.copy"
echo "the way back is done" >> "$log"
exit 5
"#;

/// When does Git Bash go on after a Ctrl-C, while a program of Windows holds it and still works? A person starts the
/// script from PowerShell or in a window of Git Bash, which sends a signal. The program ends with 7.
#[test]
fn ctrl_c_in_git_bash() {
    let bash = handoff_packet::hook_shell::bash();
    fact("the bash", &bash);
    let strikes = [
        ("bash", "none"),
        ("bash", "event"),
        ("powershell", "event"),
        ("bash", "key"),
        ("powershell", "key"),
        ("bash", "signal"),
    ];
    let ways = ["plain", "ignoring", "background"];
    let whole = ways
        .iter()
        .flat_map(|way| strikes.map(|(from, by)| (*way, from, by, "ends")));
    // Bash itself waits for the end in the second way.
    let endless = ["plain", "background"]
        .into_iter()
        .flat_map(|way| ["event", "key", "signal"].map(|by| (way, "bash", by, "endless")));
    for (way, from, by, end) in whole.chain(endless) {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| {
            let path = folder.path().join(name);
            path.to_str().unwrap().replace('\\', "/")
        };
        let [script, program, up, back, log] =
            ["install.sh", "program.exe", "up", "back", "log"].map(at);
        fs::write(&script, INSTALLER).unwrap();
        // A file of its own: others run from the stand-in.
        fs::copy(stand_in(), &program).unwrap();
        let mut words = vec![bash.to_str().unwrap().to_owned(), script, program];
        words.extend([&up, &back, &log].map(String::clone));
        words.extend([by, way, end].map(str::to_owned));
        if from == "powershell" {
            // `finally` runs after a Ctrl-C, too: it sees what a person has in the variable then.
            let call = format!(
                "try {{ & '{}' }} finally {{ [IO.File]::WriteAllText('{log}.code', \"$LASTEXITCODE\") }}; \
                exit $LASTEXITCODE",
                words.join("' '")
            );
            words = ["powershell.exe", "-NoProfile", "-Command", &call]
                .map(str::to_owned)
                .into();
        }
        let mut start = Command::new(stand_in());
        start
            .args(["console", "strikes", by, &up, &back])
            .args(words);
        let output = start.output().unwrap();
        println!();
        fact(
            &format!("{way}, Ctrl-C as {by}, {from}, {end}: the caller"),
            String::from_utf8_lossy(&output.stdout),
        );
        let told = |end: &str| fs::read_to_string(format!("{log}{end}"));
        for line in told("").unwrap_or_default().lines() {
            fact("the script", line);
        }
        fact("the program", told(".program"));
        if from == "powershell" {
            fact("$LASTEXITCODE", told(".code"));
        }
    }
}
