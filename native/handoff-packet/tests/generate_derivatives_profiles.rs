#[cfg(unix)]
#[path = "support/umask.rs"]
mod umask;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/derivatives");
const RENDERER: &str = "templates/common-harness/scripts/render-hook-configs.py";

#[derive(Debug, PartialEq, Eq)]
enum Content {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
}

fn tree(root: &Path) -> BTreeMap<PathBuf, (u32, Content)> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = fs::symlink_metadata(&path).unwrap();
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata.permissions().mode() & 0o7777;
            if root.starts_with(FIXTURES) {
                umask::of_checkout(mode)
            } else {
                mode
            }
        };
        #[cfg(windows)]
        let mode = u32::from(metadata.permissions().readonly());
        let content = if metadata.is_symlink() {
            Content::Link(fs::read_link(&path).unwrap())
        } else if metadata.is_dir() {
            pending.extend(
                fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
            Content::Directory
        } else {
            assert!(metadata.is_file());
            Content::File(fs::read(&path).unwrap())
        };
        entries.insert(path.strip_prefix(root).unwrap().into(), (mode, content));
    }
    entries
}

fn assert_tree(actual: &Path, expected: &Path, profile: &str) {
    let actual = tree(actual);
    let expected = tree(expected);
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "{profile}"
    );
    for (path, entry) in expected {
        assert_eq!(actual[&path], entry, "{profile}: {}", path.display());
    }
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap()
}

fn project_copy(scratch: &Path) -> PathBuf {
    let project = scratch.join("project");
    let source = Path::new(FIXTURES).join("profile-git-bash/project");
    for file in [
        "CLAUDE.md",
        ".claude/agents/example.md",
        ".claude/hooks/lib/example.txt",
        "config/project-hooks.json",
        RENDERER,
    ] {
        let input = if file == RENDERER {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../")
                .join(file)
        } else {
            source.join(file)
        };
        let target = project.join(file);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(input, target).unwrap();
    }
    #[cfg(unix)]
    umask::settle(&project);
    project
}

fn invocation(scratch: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
    command.current_dir(scratch).arg("generate-derivatives");
    command
}

fn success(result: Output) {
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty(), "{result:?}");
    assert!(result.stdout.is_empty(), "{result:?}");
}

#[test]
fn profile_trees_match_frozen() {
    let scratch = scratch();
    let project = project_copy(scratch.path());
    for shell in ["git-bash", "powershell", "pwsh", "cmd"] {
        let output = scratch.path().join(shell);
        success(
            invocation(scratch.path())
                .args(["--shell", shell, "--output-root"])
                .arg(&output)
                .args(["--platform", "windows", "--project-root"])
                .arg(&project)
                .output()
                .unwrap(),
        );
        // The records are older than `commandWindows`, which only the one script hook has.
        let hooks = output.join(".codex/hooks.json");
        let written = fs::read_to_string(&hooks).unwrap();
        let (windows, rest): (Vec<_>, Vec<_>) = written
            .split_inclusive('\n')
            .partition(|line| line.contains("\"commandWindows\": "));
        assert_eq!(windows.len(), 1, "{shell}");
        fs::write(&hooks, rest.concat()).unwrap();
        let expected = Path::new(FIXTURES).join(format!("profile-{shell}/expected"));
        assert_tree(&output, &expected, shell);
    }
}

#[test]
fn posix_profile_equals_default() {
    let scratch = scratch();
    let project = project_copy(scratch.path());
    let default = scratch.path().join("default");
    let explicit = scratch.path().join("explicit");
    for (output, profile) in [
        (&default, &[][..]),
        (&explicit, &["--platform", "posix"][..]),
    ] {
        success(
            invocation(scratch.path())
                .arg("--project-root")
                .arg(&project)
                .args(profile)
                .arg("--output-root")
                .arg(output)
                .output()
                .unwrap(),
        );
    }
    assert_tree(&explicit, &default, "posix");
}

#[test]
fn profile_argument_errors_are_usage() {
    let scratch = scratch();
    let project = project_copy(scratch.path());
    let output = scratch.path().join("output");
    let before = tree(scratch.path());
    for profile in [
        &["--platform", "windows"][..],
        &["--platform", "posix", "--shell", "cmd"],
        &["--shell", "git-bash"],
        &["--platform", "other"],
        &["--platform", "windows", "--shell", "other"],
        &["--platform", "posix", "--platform", "posix"],
        &["--platform", "windows", "--shell", "cmd", "--shell", "cmd"],
    ] {
        let result = invocation(scratch.path())
            .arg("--project-root")
            .arg(&project)
            .args(profile)
            .arg("--output-root")
            .arg(&output)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{profile:?}: {result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(stderr.starts_with("usage: mir generate-derivatives "));
        assert_eq!(stderr.lines().count(), 1);
        assert_eq!(tree(scratch.path()), before);
    }
}

#[test]
fn in_place_and_check_use_the_selected_profile() {
    let scratch = scratch();
    let project = project_copy(scratch.path());
    success(
        invocation(scratch.path())
            .args(["--platform", "windows", "--project-root"])
            .arg(&project)
            .args(["--shell", "powershell"])
            .output()
            .unwrap(),
    );
    let before = tree(&project);
    let check = |shell| {
        invocation(scratch.path())
            .args(["--shell", shell, "--check", "--project-root"])
            .arg(&project)
            .args(["--platform", "windows"])
            .output()
            .unwrap()
    };
    success(check("powershell"));
    let drift = check("cmd");
    assert_eq!(drift.status.code(), Some(1), "{drift:?}");
    assert!(drift.stderr.is_empty(), "{drift:?}");
    assert_eq!(
        drift.stdout,
        b"changed .claude/settings.json\nchanged .codex/hooks.json\n"
    );
    assert_eq!(tree(&project), before);
}
