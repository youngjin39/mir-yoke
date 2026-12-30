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
    use std::os::windows::fs::{symlink_dir, symlink_file};

    const PRIVATE: &str = "consumer-bindings.json";

    /// Every file and folder of a case has the usual mode. The ledger keeps its own one.
    pub fn case(case: &Value) -> Value {
        fn walk(name: &str, value: &Value) -> Value {
            match value {
                Value::Object(fields) => {
                    let mut fields = fields.clone();
                    for (key, value) in &mut fields {
                        *value = match value.as_str() {
                            Some(mode) if key == "mode" => usual(name, mode).into(),
                            _ => walk(key, value),
                        };
                    }
                    Value::Object(fields)
                }
                Value::Array(items) => items.iter().map(|item| walk("", item)).collect(),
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
            icacls(
                path,
                &["/inheritance:r", "/grant:r", &format!("{account}:F")],
            );
        }
    }
    /// The access list as a tool of Windows shows it: one line for each entry.
    pub fn mode(path: &Path) -> String {
        if path.is_dir() {
            return "755".into();
        }
        if !path.ends_with(PRIVATE) {
            return "644".into();
        }
        let entries = icacls(path, &[]).matches(":(").count();
        if entries == 1 { "600" } else { "644" }.into()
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
    pub fn text(text: &str, root: &Path) -> String {
        let path = Regex::new(r#"<root>([^\s"'|]*)"#).unwrap();
        // Between two quotes the settings of Codex have a string with escapes.
        let paths = |path: &Captures| {
            let below = path[1].replace('/', "\\");
            let whole = format!("{}{below}", root.display());
            match text[..path.get(0).unwrap().start()].ends_with('"') {
                true => whole.replace('\\', "\\\\"),
                false => whole,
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
            Value::String(held) => text(held, root).into(),
            _ => value.clone(),
        }
    }
    pub fn recorded(text: &str, root: &Path) -> String {
        let separator = r"(?:\\\\|\\|/)";
        let root = root.to_str().unwrap().split('\\').map(regex::escape);
        let root = root.collect::<Vec<_>>().join(separator);
        let start = r"(?:(?:\\\\\\\\|\\\\|//)\?(?:\\\\|\\|/))?";
        let whole = format!(r#"(?i){start}{root}((?:{separator}[^\\/"'\s:|,;()\]]+)*)"#);
        let below = Regex::new(separator).unwrap();
        let token = |path: &Captures| format!("<root>{}", below.replace_all(&path[1], "/"));
        Regex::new(&whole)
            .unwrap()
            .replace_all(text, token)
            .into_owned()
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
    pub fn program(program: &Path) -> Command {
        Command::new(program)
    }
    /// The path without the start that marks a resolved one.
    pub fn whole(path: &Path) -> PathBuf {
        let path = path.canonicalize().unwrap();
        path.to_str().unwrap().trim_start_matches(r"\\?\").into()
    }
    /// A program of a package ends with `.exe`.
    pub fn place(root: &Path, relative: &str, entry: &Value) -> PathBuf {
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
    /// Git is a program; the runtimes come as a script of `npm`, which starts one.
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
        }
    }
    pub fn git() -> PathBuf {
        let path = std::env::var_os("PATH").unwrap();
        let mut found = std::env::split_paths(&path).map(|folder| folder.join("git.exe"));
        found.find(|git| git.is_file()).unwrap()
    }
    pub fn environment(root: &Path, path: &str) -> Vec<(String, String)> {
        let system = ["SystemRoot", "SystemDrive", "ComSpec", "USERNAME"];
        let held = system.map(|name| (name.to_owned(), std::env::var(name).unwrap()));
        let mut held = Vec::from(held);
        let below = |name: &str| root.join(name).to_str().unwrap().to_owned();
        held.extend(["TMP", "TEMP"].map(|name| (name.to_owned(), below("tmp"))));
        held.push(("USERPROFILE".into(), below("user")));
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
        case["edit"]
            .to_string()
            .contains("#!/")
            .then_some("a script of the shell is no program here")
    }
}
pub use system::*;
