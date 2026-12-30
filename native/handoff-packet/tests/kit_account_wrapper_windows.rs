//! `scripts/mir.sh` in the Bash of Git for Windows, with a program that Windows starts.
#![cfg(windows)]

use handoff_packet::supply::plain;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const CONSOLE: &str = "active/plugins/mir-lifecycle-hooks/bin/mir.exe";
const RECORD: &str = ".local/state/mir/capability-home";
const WRAPPER: &str = include_str!("../../../recipes/project-agent-kit/central/scripts/mir.sh");
const REFUSAL: &str = "mir: account console unavailable; sync Mir capabilities for this account\n";
/// Prints its folder and its words, and ends with 42.
const STAND_IN: &str = r#"fn main() {
    println!("{}", std::env::current_dir().unwrap().display());
    std::env::args().skip(1).for_each(|word| println!("<{word}>"));
    std::process::exit(42);
}
"#;

struct World {
    _folder: TempDir,
    account: PathBuf,
    home: PathBuf,
    project: PathBuf,
    decoys: PathBuf,
}

impl World {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let root = plain(folder.path().canonicalize().unwrap()).join("A Person \u{fc} \u{d55c}");
        let world = Self {
            account: root.join("account"),
            home: root.join("the home & (b)"),
            project: root.join("project"),
            decoys: root.join("decoys"),
            _folder: folder,
        };
        let console = world.home.join(CONSOLE);
        for folder in [
            console.parent().unwrap(),
            &world.project.join("scripts"),
            world.account.join(RECORD).parent().unwrap(),
            &world.decoys,
        ] {
            fs::create_dir_all(folder).unwrap();
        }
        let source = root.join("stand_in.rs");
        fs::write(&source, STAND_IN).unwrap();
        let mut build = Command::new("rustc");
        build
            .args(["--edition=2024", "-o"])
            .arg(&console)
            .arg(&source);
        assert!(build.status().unwrap().success());
        // A program of the same name on the PATH that no record names.
        fs::write(world.decoys.join("mir"), "#!/bin/sh\necho decoy\n").unwrap();
        fs::copy(&console, world.decoys.join("mir.exe")).unwrap();
        world
    }

    fn record(&self, text: &str) {
        fs::write(self.account.join(RECORD), text).unwrap();
    }

    /// Runs the wrapper of the project. Only the answer to "which account is it" is replaced.
    fn run(&self, home: Option<&str>) -> Output {
        let start = WRAPPER.find("account_home() {\n").unwrap();
        let end = start + WRAPPER[start..].find("\n}\n").unwrap() + 3;
        let mut text = WRAPPER.to_owned();
        let account = "account_home() {\n    command -p cygpath -u \"$FIXTURE_ACCOUNT\"\n}\n";
        text.replace_range(start..end, account);
        fs::write(self.project.join("scripts/mir.sh"), text).unwrap();
        let path = env::join_paths(
            [self.decoys.clone()]
                .into_iter()
                .chain(env::split_paths(&env::var_os("PATH").unwrap())),
        );
        let mut command = Command::new(handoff_packet::hook_shell::bash());
        command
            .current_dir(&self.project)
            // As text of Bash: it would replace a bare `*` from a program of Windows by names of files.
            .arg("-c")
            .arg("scripts/mir.sh context pull 'two words' '' '*' '\u{fc} \u{d55c}'")
            .env("PATH", path.unwrap())
            .env("HOME", &self.decoys)
            .env("FIXTURE_ACCOUNT", &self.account)
            .env_remove("MIR_CAPABILITY_HOME");
        if let Some(home) = home {
            command.env("MIR_CAPABILITY_HOME", home);
        }
        command.output().unwrap()
    }

    fn resolves(&self, output: Output) {
        assert_eq!(output.status.code(), Some(42), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!(
                "{}\n<context>\n<pull>\n<two words>\n<>\n<*>\n<\u{fc} \u{d55c}>\n",
                self.project.display()
            )
        );
        assert_eq!(output.stderr, b"");
    }

    fn refuses(output: Output) {
        assert_eq!(output.status.code(), Some(127), "{output:?}");
        assert_eq!(output.stdout, b"");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), REFUSAL);
    }
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn the_recorded_console_starts_with_the_words_as_they_are() {
    let world = World::new();
    // The console itself writes the record like this: the path of Windows and one LF.
    world.record(&format!("{}\n", text(&world.home)));
    world.resolves(world.run(None));
    world.record("not a home\n");
    world.resolves(world.run(Some(text(&world.home))));
}

#[test]
fn what_names_no_console_of_the_account_gives_one_line() {
    let world = World::new();
    World::refuses(world.run(None));
    let home = text(&world.home);
    world.record(&format!("{home}\r\n"));
    World::refuses(world.run(None));
    for record in [
        format!("{home}\\\n"),
        format!("{}\n", home.replace('\\', "/")),
        format!(r"\\?\{home}") + "\n",
        format!("{home}\\missing\n"),
    ] {
        world.record(&record);
        World::refuses(world.run(None));
        World::refuses(world.run(Some(record.trim_end())));
    }
}

/// Windows names the folder of the account, not a variable of the caller.
#[test]
fn the_account_does_not_come_from_the_environment() {
    let world = World::new();
    let start = WRAPPER.find("account_home() {\n").unwrap();
    let end = start + WRAPPER[start..].find("\n}\n").unwrap() + 3;
    let ask = format!(
        "{}command -p cygpath -w \"$(account_home)\"",
        &WRAPPER[start..end]
    );
    let output = Command::new(handoff_packet::hook_shell::bash())
        .args(["-c", &ask])
        .env("HOME", &world.account)
        .env("USERPROFILE", &world.account)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let named = String::from_utf8(output.stdout).unwrap();
    let profile = env::var("USERPROFILE").unwrap();
    assert_eq!(named.trim_end().to_lowercase(), profile.to_lowercase());
}
