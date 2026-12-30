//! What a recorded case of the account installer needs from the system. The records were made on
//! macOS: there and on Linux everything here is the plain call. On Windows a path of a case gets the
//! form of the system on its way in and the form of the record on its way out, a link of a case has
//! its kind, and of the modes only the one of a private file is left.
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
};

#[cfg(unix)]
mod system {
    use super::*;
    use crate::shared_program;
    use std::os::unix::{
        fs::{MetadataExt, PermissionsExt, symlink},
        process::ExitStatusExt,
    };

    /// The end by an interrupt.
    pub const INTERRUPTED: i32 = -2;

    pub fn case(case: &Value) -> Value {
        case.clone()
    }
    pub fn set_mode(path: &Path, mode: &str) {
        let bits = u32::from_str_radix(mode, 8).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
    }
    pub fn mode(path: &Path) -> String {
        format!("{:o}", fs::symlink_metadata(path).unwrap().mode() & 0o7777)
    }
    pub fn link(to: &str, path: &Path) {
        symlink(to, path).unwrap();
    }
    pub fn name(relative: &Path) -> String {
        relative.to_str().unwrap().into()
    }
    /// A text of a case with the root in place of its token.
    pub fn text(text: &str, root: &Path) -> String {
        text.replace("<root>", root.to_str().unwrap())
    }
    pub fn document(value: &Value, root: &Path) -> Value {
        serde_json::from_str(&text(&value.to_string(), root)).unwrap()
    }
    /// A text of a run with the token in place of the root.
    pub fn recorded(text: &str, root: &Path) -> String {
        text.replace(root.to_str().unwrap(), "<root>")
    }
    pub fn copy(from: &Path, to: &Path) {
        let copy = Command::new("/bin/cp").arg("-R").args([from, to]).status();
        assert!(copy.unwrap().success());
    }
    pub fn whole(path: &Path) -> PathBuf {
        path.canonicalize().unwrap()
    }
    pub fn place(root: &Path, relative: &str, _: &Value) -> PathBuf {
        root.join(relative)
    }
    pub fn install(program: &Path, folder: &Path, name: &str) {
        shared_program::link(program, folder.join(name));
    }
    pub fn git() -> PathBuf {
        let path = Command::new("git").arg("--exec-path").output().unwrap();
        Path::new(String::from_utf8(path.stdout).unwrap().trim()).join("git")
    }
    /// What a program needs besides the variables of the case, and the folders of `path`.
    pub fn environment(root: &Path, path: &str) -> Vec<(String, String)> {
        vec![("PATH".into(), text(path, root))]
    }
    pub fn exit(status: ExitStatus) -> i32 {
        let signal = || -status.signal().unwrap();
        status.code().unwrap_or_else(signal)
    }
    pub fn left_out(_: &str, _: &Value) -> Option<&'static str> {
        None
    }
    pub fn shell(words: &str) -> Command {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-ec", words]);
        shell
    }
    /// Sent by the thread that makes a change, so its handler has run when this returns. A signal
    /// from another process can reach it one change later.
    pub fn end_itself(signal: &str) {
        let signal = match signal {
            "INT" => libc::SIGINT,
            "KILL" => libc::SIGKILL,
            other => panic!("a case names an unknown stop: {other}"),
        };
        // SAFETY: `raise` takes a number and touches no memory of this program.
        assert_eq!(unsafe { libc::raise(signal) }, 0);
    }
    /// Makes a written script a program; a mode has done that already.
    pub fn start(_: &Path) {}
    pub fn added(_: &str) -> bool {
        false
    }
    pub fn lines(text: String) -> String {
        text
    }
    /// The record was made with this umask; the program follows the signal of its child.
    pub fn program(program: &Path) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "umask 022; exec \"$0\" \"$@\""]);
        command.arg(program);
        command
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use regex::{Captures, Regex};
    use std::os::windows::{
        fs::{symlink_dir, symlink_file},
        process::CommandExt,
    };
    use windows_sys::Win32::{
        Foundation::STATUS_CONTROL_C_EXIT,
        System::Console::{CTRL_C_EVENT, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler},
    };

    pub const INTERRUPTED: i32 = STATUS_CONTROL_C_EXIT;
    /// Such a program and what it starts have a console of their own, which nobody sees.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const PRIVATE: &str = "consumer-bindings.json";
    /// The interpreter that the evidence of a session names, in a record and here.
    const PYTHON: &str = "/usr/bin/python3";
    const OWN_PYTHON: &str = "C:/Python/python.exe";

    /// The home of the account is the one of the case here, and no case has a console there.
    /// Every file and folder of a case has the usual mode. The ledger keeps its own one. A program
    /// that is ended from outside has the code that `taskkill` gives it.
    pub fn case(case: &Value) -> Value {
        fn walk(name: &str, value: &Value) -> Value {
            match value {
                Value::Object(fields) => {
                    let mut fields = fields.clone();
                    for (key, value) in &mut fields {
                        *value = match value.as_str() {
                            Some(mode) if key == "mode" => usual(name, mode).into(),
                            None if key == "exit" && *value == -9 => 1.into(),
                            None if key == "exit" && *value == -2 => INTERRUPTED.into(),
                            _ => walk(key, value),
                        };
                    }
                    Value::Object(fields)
                }
                Value::Array(items) => items.iter().map(|item| walk("", item)).collect(),
                // Another system than the own one has to stay another one.
                Value::String(text) if name == "platform" && text == "windows" => "macos".into(),
                Value::String(text) if text == "different-user-home" => {
                    "console-unavailable".into()
                }
                Value::String(text) => match text.splitn(3, ' ').collect::<Vec<_>>()[..] {
                    ["dir", mode] if is_mode(mode) => "dir 755".into(),
                    ["file", mode, source] if is_mode(mode) => {
                        format!("file {} {source}", usual(name, mode)).into()
                    }
                    _ => value.clone(),
                },
                _ => value.clone(),
            }
        }
        fn is_mode(mode: &str) -> bool {
            u32::from_str_radix(mode, 8).is_ok()
        }
        fn usual<'a>(name: &str, mode: &'a str) -> &'a str {
            if name.ends_with(PRIVATE) && mode == "600" {
                "600"
            } else {
                "644"
            }
        }
        walk("", case)
    }
    fn icacls(path: &Path, words: &[&str]) -> String {
        let output = Command::new("icacls").arg(path).args(words).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into()
    }
    pub fn set_mode(path: &Path, mode: &str) {
        if mode == "600" {
            let account = std::env::var("USERNAME").unwrap();
            let own = format!("{account}:F");
            // Entries of the file itself stay without the last words.
            let others = ["/remove:g", "*S-1-5-18", "*S-1-5-32-544"];
            icacls(path, &["/inheritance:r", "/grant:r", &own]);
            icacls(path, &others);
        }
    }
    /// The access list as a tool of Windows shows it: one line for each entry. With one entry the
    /// path is closed. The provider is no private folder.
    pub fn mode(path: &Path) -> String {
        let closed = || icacls(path, &[]).matches(":(").count() == 1;
        let mode = match path.is_dir() {
            true if path.ends_with("cap/active") && closed() => "700",
            true => "755",
            false if path.ends_with(PRIVATE) && closed() => "600",
            false => "644",
        };
        mode.into()
    }
    pub fn link(to: &str, path: &Path) {
        let to = to.replace('/', "\\");
        let end = path.parent().unwrap().join(&to);
        if end.is_dir() {
            symlink_dir(to, path)
        } else {
            symlink_file(to, path)
        }
        .unwrap();
    }
    pub fn name(relative: &Path) -> String {
        let name = relative.to_str().unwrap().replace('\\', "/");
        match name.strip_suffix(".exe") {
            Some(program) if is_program(program) => program.into(),
            _ => name,
        }
    }
    /// A path of a case is one below the root, or the project `/srv/x`, which nobody has.
    pub fn text(text: &str, root: &Path) -> String {
        let path = Regex::new(r#"(<root>|/srv)([^\s"'|]*)"#).unwrap();
        let paths = |path: &Captures| {
            let whole = path.get(0).unwrap();
            let (before, behind) = (&text[..whole.start()], &text[whole.end()..]);
            // Between two quotes the settings of Codex and a document have a string with escapes.
            let quoted = before.ends_with('"');
            let separator = if quoted { r"\\" } else { r"\" };
            let start = match &path[1] {
                "/srv" => format!("c:{separator}srv"),
                _ => root.to_str().unwrap().replace('\\', separator),
            };
            // Claude puts the folder of a package in front of `/mir_mcp.py`.
            let below = match path[2].strip_suffix("/mir_mcp.py") {
                Some(folder) => folder.replace('/', separator) + "/mir_mcp.py",
                None => path[2].replace('/', separator),
            };
            // The name of a project in the registry has small letters.
            match quoted && behind.starts_with("\":") {
                true => (start + &below).to_lowercase(),
                false => start + &below,
            }
        };
        path.replace_all(text, paths).into_owned()
    }
    /// The same for a document. A name of an object is a project of the registry, which has small
    /// letters.
    pub fn document(value: &Value, root: &Path) -> Value {
        match value {
            Value::Object(fields) => {
                let fields = fields.iter().map(|(name, value)| {
                    let name = match name.starts_with("<root>") {
                        true => text(name, root).to_lowercase(),
                        false => name.clone(),
                    };
                    (name, document(value, root))
                });
                Value::Object(fields.collect())
            }
            Value::Array(items) => items.iter().map(|item| document(item, root)).collect(),
            Value::String(held) if held == PYTHON => OWN_PYTHON.into(),
            Value::String(held) => text(held, root).into(),
            _ => value.clone(),
        }
    }
    pub fn recorded(text: &str, root: &Path) -> String {
        let separator = r"(?:\\\\|\\|/)";
        let root = root.to_str().unwrap().split('\\').map(regex::escape);
        let root = root.collect::<Vec<_>>().join(separator);
        let start = r"(?:(?:\\\\\\\\|\\\\|//)\?(?:\\\\|\\|/))?";
        // The last separator, but not the one that is the escape of a quote behind the path.
        let last = r"(?:\\\\|/|\\$)?";
        let place = format!("(?:{root}|(c:{separator}srv))");
        let whole = format!(r#"(?i){start}{place}((?:{separator}[^\\/"'\s:|,;()\]]+)*{last})"#);
        let below = Regex::new(separator).unwrap();
        let token = |path: &Captures| {
            let start = path.get(1).map_or("<root>", |_| "/srv");
            format!("{start}{}", below.replace_all(&path[2], "/"))
        };
        let text = Regex::new(&whole).unwrap().replace_all(text, token);
        text.replace(OWN_PYTHON, PYTHON)
            .replace("core.hooksPath=NUL", "core.hooksPath=/dev/null")
    }
    pub fn copy(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let (from, to) = {
                let entry = entry.unwrap();
                (entry.path(), to.join(entry.file_name()))
            };
            if from.is_dir() {
                copy(&from, &to);
            } else {
                fs::copy(from, to).unwrap();
            }
        }
    }
    /// The one who starts this test may have switched Ctrl-C off, and a program gets that along.
    pub fn program(program: &Path) -> Command {
        // SAFETY: without a handler the call only sets a mark of this process.
        unsafe { SetConsoleCtrlHandler(None, 0) };
        let mut command = Command::new(program);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    /// The path without the start that marks a resolved one.
    pub fn whole(path: &Path) -> PathBuf {
        let path = path.canonicalize().unwrap();
        path.to_str().unwrap().trim_start_matches(r"\\?\").into()
    }
    /// A program of a package ends with `.exe`.
    pub fn place(root: &Path, relative: &str, entry: &Value) -> PathBuf {
        // No name has a `<` there.
        let relative = &relative.replace("<random>", "0123456789abcdef");
        let path = root.join(relative.replace('/', "\\"));
        let folder = entry.as_str().is_some_and(|text| text.starts_with("dir "));
        if !folder && is_program(relative) {
            return path.with_extension("exe");
        }
        path
    }
    fn is_program(relative: &str) -> bool {
        let packages = ["cap/active/plugins/", "/plugins/cache/mir-yoke/"];
        packages.iter().any(|part| relative.contains(part)) && relative.contains("/bin/")
    }
    /// Git is a program; the runtimes come as the two scripts of `npm`, which start one.
    pub fn install(program: &Path, folder: &Path, name: &str) {
        let held = if name == "git" {
            folder.into()
        } else {
            folder.join("node")
        };
        fs::create_dir_all(&held).unwrap();
        fs::hard_link(program, held.join(format!("{name}.exe"))).unwrap();
        if name != "git" {
            let script = format!("@\"%~dp0node\\{name}.exe\" %*\r\n");
            fs::write(folder.join(format!("{name}.cmd")), script).unwrap();
            let script = format!("#!/bin/sh\nexec \"${{0%/*}}/node/{name}.exe\" \"$@\"\n");
            fs::write(folder.join(name), script).unwrap();
        }
    }
    pub fn git() -> PathBuf {
        let path = std::env::var_os("PATH").unwrap();
        let mut found = std::env::split_paths(&path).map(|folder| folder.join("git.exe"));
        found.find(|git| git.is_file()).unwrap()
    }
    pub fn environment(root: &Path, path: &str) -> Vec<(String, String)> {
        let system = [
            "SystemRoot",
            "SystemDrive",
            "ComSpec",
            "USERNAME",
            "ProgramFiles",
        ];
        let held = system.map(|name| (name.to_owned(), std::env::var(name).unwrap()));
        let mut held = Vec::from(held);
        let below = |name: &str| root.join(name).to_str().unwrap().to_owned();
        held.extend(["TMP", "TEMP"].map(|name| (name.to_owned(), below("tmp"))));
        held.push(("USERPROFILE".into(), below("user")));
        // `ln -s` in Git Bash makes a link, and no copy.
        held.push(("MSYS".into(), "winsymlinks:nativestrict".into()));
        let own = path
            .split(':')
            .filter(|folder| folder.starts_with("<root>"));
        let mut own: Vec<_> = own.map(|folder| text(folder, root)).collect();
        own.push(format!("{}\\System32", held[0].1));
        held.push(("PATH".into(), own.join(";")));
        held
    }
    pub fn exit(status: ExitStatus) -> i32 {
        status.code().unwrap()
    }
    pub fn left_out(_: &str, case: &Value) -> Option<&'static str> {
        let edits = || case["edit"].as_object().into_iter().flatten();
        if edits().any(|row| row.1["mode"] == "666" || row.1 == "dir 555") {
            return Some("the case is about a mode that Windows does not have");
        }
        let scripts = edits().filter(|row| row.1.to_string().contains("#!/"));
        for (path, script) in scripts {
            if path == "other/git" {
                return Some("Windows starts no script in the place of `git.exe`");
            }
            if !path.starts_with("other/") {
                return Some("a script is no program of a package");
            }
            if script.to_string().contains("\"'/") {
                return Some("the script puts a path into a text without escapes");
            }
        }
        None
    }
    fn bash() -> PathBuf {
        handoff_packet::hook_shell::bash()
    }
    pub fn shell(words: &str) -> Command {
        let mut shell = Command::new(bash());
        shell.args(["-ec", words]);
        shell.env("MSYS", "winsymlinks:nativestrict");
        shell
    }
    /// The end from outside, which leaves no time for anything, or a Ctrl-C, which a thread of the
    /// system brings a moment later.
    pub fn end_itself(signal: &str) {
        if signal == "INT" {
            // SAFETY: two numbers; the event goes to the console of this program alone.
            assert_ne!(unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) }, 0);
            return std::thread::sleep(std::time::Duration::from_millis(300));
        }
        assert_eq!(signal, "KILL");
        let own = std::process::id().to_string();
        let end = Command::new("taskkill").args(["/f", "/pid", &own]).output();
        panic!("still here: {end:?}");
    }
    /// A script of a case is started by a file beside it, as `npm` makes one.
    pub fn start(path: &Path) {
        let script = fs::read(path).unwrap().starts_with(b"#!/bin/sh");
        if script && path.parent().unwrap().ends_with("other") {
            let start = format!("@\"{}\" \"%~dpn0\" %*\r\n", bash().display());
            fs::write(path.with_extension("cmd"), start).unwrap();
        }
    }
    pub fn added(relative: &str) -> bool {
        relative.starts_with("other/") && relative.ends_with(".cmd")
    }
    /// A document has the line ends of the system.
    pub fn lines(text: String) -> String {
        text.replace("\r\n", "\n")
    }
}
pub use system::*;
