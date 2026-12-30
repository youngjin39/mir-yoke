//! Which shell reads the text of a tool call. Client, tool and system decide it, never the text.
use crate::{
    power_read,
    shell_read::starts,
    windows_path::{Places, spelled, without_endings},
};
use std::path::{Path, PathBuf};

/// The `commandWindows` texts of the plugin set it to `codex`. Only Codex starts these texts.
const CLIENT: &str = "MIR_HOOK_CLIENT";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum System {
    Unix,
    Windows,
}

impl System {
    pub const HERE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shell {
    Bash,
    PowerShell,
}

/// The shell of a tool, `None` for a tool that runs no command. On Windows the tool `Bash` is Git
/// Bash in Claude Code and PowerShell in Codex.
pub fn shell_of(tool: &str, system: System, codex: bool) -> Option<Shell> {
    match tool {
        "PowerShell" => Some(Shell::PowerShell),
        "Bash" if system == System::Windows && codex => Some(Shell::PowerShell),
        "Bash" => Some(Shell::Bash),
        _ => None,
    }
}

/// Whether Codex started this hook, as far as the text of the hook says it: on Windows only.
pub fn codex_on_windows() -> bool {
    cfg!(windows) && std::env::var_os(CLIENT).is_some_and(|client| client == "codex")
}

/// How a process reads the command of a tool call.
pub struct Reading {
    pub system: System,
    pub codex: bool,
    pub places: Places,
}

/// A command as the rules see it.
#[derive(Debug, Default)]
pub struct Text {
    /// What Bash would have to run to do the same.
    pub bash: String,
    /// On Windows the starts of it with one spelling of each path (`windows_path::spelled`).
    pub spelled: Vec<String>,
    /// What the rows of a project are matched against: the text as it is written, and behind the
    /// text of another shell its form for Bash.
    pub written: String,
}

impl Text {
    /// Every form in which a rule for the words of a program looks at the command.
    pub fn forms(&self) -> impl Iterator<Item = &str> {
        std::iter::once(&self.bash)
            .chain(&self.spelled)
            .map(String::as_str)
    }
}

impl Reading {
    pub fn here() -> Self {
        Self {
            system: System::HERE,
            codex: codex_on_windows(),
            places: if cfg!(windows) {
                Places::here()
            } else {
                Places::default()
            },
        }
    }

    /// `None` for a tool that runs no command.
    pub fn text(&self, tool: &str, command: &str) -> Option<Text> {
        let shell = shell_of(tool, self.system, self.codex)?;
        let (bash, written) = match shell {
            Shell::Bash => (command.to_owned(), command.to_owned()),
            Shell::PowerShell => {
                let bash = power_read::as_bash(command);
                let written = format!("{command}\n{bash}");
                (bash, written)
            }
        };
        if self.system == System::Unix {
            return Some(Text {
                bash,
                spelled: Vec::new(),
                written,
            });
        }
        let mut bash = without_endings(&bash);
        let mut inner = Vec::new();
        let _ = starts(&bash, (), |start, ()| {
            inner.extend(power_read::started_shell(start.name, start.args));
            false
        });
        for text in inner {
            bash = format!("{bash}\n{text}");
        }
        Some(Text {
            spelled: spelled(&bash, &self.places).into(),
            bash,
            written,
        })
    }
}

/// The program that runs a Bash text of a project: `/bin/bash`, and on Windows the one of Git.
pub fn bash() -> PathBuf {
    if !cfg!(windows) {
        return "/bin/bash".into();
    }
    let value = |key: &str| std::env::var_os(key).map(PathBuf::from);
    let folders = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect());
    git_bash(value, folders.unwrap_or_default(), Path::is_file)
}

/// The `bash.exe` beside the `git.exe` on the PATH. A `bash` on the PATH itself is no answer:
/// `System32\bash.exe` starts WSL, which is another computer with other files.
fn git_bash(
    value: impl Fn(&str) -> Option<PathBuf>,
    path: Vec<PathBuf>,
    is_file: impl Fn(&Path) -> bool,
) -> PathBuf {
    let beside = |folder: PathBuf| {
        // `cmd\git.exe`, `bin\git.exe` and `mingw64\bin\git.exe` of one install.
        let git = is_file(&folder.join("git.exe"));
        let above = [folder.join(".."), folder.join("../..")];
        above.into_iter().filter(move |_| git)
    };
    let usual = [
        ("ProgramFiles", "Git"),
        ("LOCALAPPDATA", "Programs/Git"),
        ("ProgramFiles(x86)", "Git"),
    ];
    let usual = usual
        .iter()
        .filter_map(|(key, below)| Some(value(key)?.join(below)));
    let installs = path.into_iter().flat_map(beside).chain(usual);
    // The variable that Claude Code reads for the same purpose.
    value("CLAUDE_CODE_GIT_BASH_PATH")
        .into_iter()
        .chain(installs.map(|git| git.join("bin/bash.exe")))
        .find(|bash| is_file(bash))
        // A name that no program has: the check that wanted it fails and says so.
        .unwrap_or_else(|| "git-bash-not-found".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_read::{Search, runs};

    #[test]
    fn client_tool_and_system_name_the_shell() {
        use System::{Unix, Windows};
        for (tool, system, codex, shell) in [
            ("Bash", Unix, false, Some(Shell::Bash)),
            ("Bash", Unix, true, Some(Shell::Bash)),
            ("Bash", Windows, false, Some(Shell::Bash)),
            ("Bash", Windows, true, Some(Shell::PowerShell)),
            ("PowerShell", Windows, false, Some(Shell::PowerShell)),
            ("PowerShell", Unix, false, Some(Shell::PowerShell)),
            ("Write", Windows, true, None),
            ("bash", Windows, false, None),
        ] {
            assert_eq!(shell_of(tool, system, codex), shell, "{tool} {system:?}");
        }
    }

    #[test]
    fn a_removal_by_its_full_name_is_judged_by_its_place() {
        let places = Places {
            home: "C:/People/me".into(),
            temp: "C:/People/me/AppData/Local/Temp".into(),
            project: r"C:\work\p".into(),
        };
        let reading = Reading {
            system: System::Windows,
            codex: false,
            places,
        };
        for (command, refused) in [
            (r"Remove-Item -Recurse -Force 'C:\work\p\build'", false),
            (r"Remove-Item -Recurse -Force c:/WORK/p/docs/old", false),
            (r"Remove-Item -Recurse -Force 'C:\work\p'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\p\*'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\p\.git'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\p\.mir'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\p\..\q'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\pq'", true),
            (r"Remove-Item -Recurse -Force ~\Documents", true),
            (
                "$d = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()); ri -r -fo $d",
                false,
            ),
            ("$d = Join-Path $env:TEMP (New-Guid); ri -r -fo $d", false),
            (
                "$d = Join-Path $env:USERPROFILE (New-Guid); ri -r -fo $d",
                true,
            ),
            ("$d = Join-Path $env:TEMP \"../$x\"; ri -r -fo $d", true),
        ] {
            let text = reading.text("PowerShell", command).unwrap();
            let found = text.forms().any(|v| runs(v, Search::Removal) == Some(true));
            assert_eq!(found, refused, "{command}: {text:?}");
        }
    }

    #[test]
    fn the_bash_of_git_is_found_and_never_the_one_of_wsl() {
        let files = [
            "/system32/bash.exe",
            "/git/cmd/git.exe",
            "/git/cmd/../bin/bash.exe",
            "/other/mingw64/bin/git.exe",
            "/other/mingw64/bin/../../bin/bash.exe",
            "/programs/Git/bin/bash.exe",
            "/named/bash.exe",
        ];
        let is_file = |path: &Path| files.iter().any(|file| Path::new(file) == path);
        let find = |named: &[(&str, &str)], path: &[&str]| {
            let value = |key: &str| {
                let found = named.iter().find(|(name, _)| *name == key);
                found.map(|(_, value)| PathBuf::from(value))
            };
            git_bash(value, path.iter().map(PathBuf::from).collect(), is_file)
        };
        let path = ["/system32", "/git/cmd"];
        for (named, path, found) in [
            (&[][..], &path[..], "/git/cmd/../bin/bash.exe"),
            (
                &[],
                &["/other/mingw64/bin"],
                "/other/mingw64/bin/../../bin/bash.exe",
            ),
            (
                &[("CLAUDE_CODE_GIT_BASH_PATH", "/named/bash.exe")],
                &path,
                "/named/bash.exe",
            ),
            (
                &[("CLAUDE_CODE_GIT_BASH_PATH", "/gone/bash.exe")],
                &path,
                "/git/cmd/../bin/bash.exe",
            ),
            (
                &[("ProgramFiles", "/programs")],
                &["/system32"],
                "/programs/Git/bin/bash.exe",
            ),
            (&[], &["/system32"], "git-bash-not-found"),
        ] {
            assert_eq!(find(named, path), Path::new(found), "{named:?} {path:?}");
        }
    }
}
