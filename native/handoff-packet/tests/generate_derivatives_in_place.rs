#[path = "support/entries.rs"]
mod entries;

#[path = "support/umask.rs"]
mod umask;

use entries::{mode, symlink};
use handoff_packet::project_path::canonical;
#[cfg(unix)]
use std::os::unix::{
    ffi::OsStringExt,
    fs::{MetadataExt, PermissionsExt},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::SystemTime,
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/derivatives");
const NEW_CASES: [&str; 2] = ["in-place-fresh", "in-place-stale"];
const USAGE: &str = "usage: mir generate-derivatives --project-root <dir> [--check | --output-root <dir>] [--composition] [--platform posix|windows] [--shell git-bash|powershell|pwsh|cmd] (--check preserves content, modes, modification times and names; access times may advance)\n";
const MIRRORS: [&str; 2] = [".agents/skills", ".codex-sync/staging/.agents/skills"];

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory(u32),
    File(u32, Vec<u8>),
    Link(u32, PathBuf),
    Fifo(u32),
}

/// Which file it is, and when somebody changed it. Without an inode the time of its making stands
/// for the file.
#[derive(Debug, PartialEq, Eq)]
struct Identity {
    file: (u64, SystemTime),
    modified: SystemTime,
    changed: (i64, i64),
}

fn identity(info: &fs::Metadata) -> Identity {
    #[cfg(unix)]
    let (file, changed) = (
        (info.ino(), SystemTime::UNIX_EPOCH),
        (info.ctime(), info.ctime_nsec()),
    );
    #[cfg(windows)]
    let (file, changed) = ((0, info.created().unwrap()), (0, 0));
    let modified = info.modified().unwrap();
    Identity {
        file,
        modified,
        changed,
    }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Entry, Identity)> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = fs::symlink_metadata(&path).unwrap();
        let mut mode = mode(&metadata);
        if root.starts_with(FIXTURES) {
            mode = umask::of_checkout(mode);
        }
        let entry = if metadata.is_symlink() {
            Entry::Link(mode, fs::read_link(&path).unwrap())
        } else if metadata.is_dir() {
            pending.extend(
                fs::read_dir(&path)
                    .unwrap()
                    .map(|child| child.unwrap().path()),
            );
            Entry::Directory(mode)
        } else if !metadata.is_file() {
            Entry::Fifo(mode)
        } else {
            Entry::File(mode, fs::read(&path).unwrap())
        };
        let name = path.strip_prefix(root).unwrap().into();
        entries.insert(name, (entry, identity(&metadata)));
    }
    entries
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Entry> {
    snapshot(root)
        .into_iter()
        .map(|(path, (entry, _))| (path, entry))
        .collect()
}

fn assert_tree(actual: BTreeMap<PathBuf, Entry>, expected: BTreeMap<PathBuf, Entry>, name: &str) {
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "{name}"
    );
    for (path, entry) in expected {
        assert_eq!(actual[&path], entry, "{name}: {}", path.display());
    }
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(canonical(&std::env::temp_dir()).unwrap()).unwrap()
}

fn fixture_copy(scratch: &Path, name: &str) -> PathBuf {
    let fixture = Path::new(FIXTURES).join(name);
    let sides: &[_] = if name == "nested" {
        &["project", "expected"]
    } else {
        &["project"]
    };
    for side in sides {
        let copy = scratch.join(side);
        entries::copy(&fixture.join(side), &copy);
        umask::settle(&copy);
    }
    if name == "nested" {
        let links: BTreeMap<String, BTreeMap<PathBuf, PathBuf>> =
            serde_json::from_slice(&fs::read(fixture.join("links.json")).unwrap()).unwrap();
        for side in sides {
            for (path, target) in &links[*side] {
                symlink(target, scratch.join(side).join(path)).unwrap();
            }
        }
    }
    scratch.join("project")
}

fn invocation(project: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
    command
        .current_dir(project.parent().unwrap())
        .arg("generate-derivatives")
        .arg("--project-root")
        .arg(project);
    command
}

fn invoke(project: &Path, args: &[&str]) -> Output {
    invocation(project).args(args).output().unwrap()
}

const KEPT: &str = "kept .codex/agents/obsolete.toml\n";

fn fixture_stderr(name: &str) -> &'static str {
    if name == "in-place-stale" { KEPT } else { "" }
}

fn success(result: Output, expected_stderr: &str) {
    assert!(result.status.success(), "{result:?}");
    assert!(result.stdout.is_empty(), "{result:?}");
    assert_eq!(result.stderr, expected_stderr.as_bytes(), "{result:?}");
}

fn refusal(result: Output, status: i32, detail: &str, retention: &str) {
    assert_eq!(result.status.code(), Some(status), "{result:?}");
    assert!(result.stdout.is_empty(), "{result:?}");
    let stderr = std::str::from_utf8(&result.stderr).unwrap();
    let error = stderr
        .strip_prefix(retention)
        .unwrap_or_else(|| panic!("missing retention diagnostics: {stderr}"));
    assert_eq!(error.lines().count(), 1, "{stderr}");
    assert!(
        error.starts_with("ERROR: ") || error.starts_with("usage: "),
        "{stderr}"
    );
    assert!(error.contains(detail), "{stderr}");
    assert!(error.ends_with('\n'), "{stderr}");
}

fn frozen(name: &str) -> BTreeMap<PathBuf, Entry> {
    let case = Path::new(FIXTURES).join(name);
    let mut expected = tree(&case.join("expected-in-place"));
    let readme = fs::read_to_string(case.join("README")).unwrap();
    if let Some(dirs) = readme
        .lines()
        .find_map(|line| line.strip_prefix("Empty output directories (mode 0755): "))
    {
        for dir in dirs.split(", ") {
            expected
                .entry(dir.into())
                .or_insert(Entry::Directory(entries::bits(0o755)));
        }
    }
    expected
}

#[test]
fn in_place_tree_matches_frozen() {
    for name in NEW_CASES {
        let scratch = scratch();
        let project = fixture_copy(scratch.path(), name);
        success(invoke(&project, &[]), fixture_stderr(name));
        assert_tree(tree(&project), frozen(name), name);
    }
}

#[test]
fn in_place_equals_output_root_tree() {
    for case in fs::read_dir(FIXTURES).unwrap() {
        let case = case.unwrap().path();
        let name = case.file_name().unwrap().to_str().unwrap();
        if name.starts_with("profile-")
            || !case.join("expected").is_dir()
            || case.join("native-stderr.txt").exists()
        {
            continue;
        }
        let scratch = scratch();
        let project = fixture_copy(scratch.path(), name);
        let output = scratch.path().join("output");
        success(
            invocation(&project)
                .arg("--output-root")
                .arg(&output)
                .output()
                .unwrap(),
            "",
        );
        success(invoke(&project, &[]), "");
        let expected = tree(&output);
        let mut actual = tree(&project);
        actual.retain(|path, _| {
            expected.contains_key(path)
                || path.starts_with(".codex/agents")
                || path.starts_with(".codex/hooks/lib")
                || MIRRORS.iter().any(|mirror| path.starts_with(mirror))
        });
        assert_tree(actual, expected, name);
        if name == "nested" {
            let library = ".codex/hooks/lib";
            let frozen = tree(&scratch.path().join("expected").join(library));
            assert_eq!(
                frozen
                    .values()
                    .filter(|entry| matches!(entry, Entry::Link(..)))
                    .count(),
                2,
                "nested fixture must exercise both links"
            );
            assert_tree(tree(&project.join(library)), frozen, name);
        }
    }
}

#[test]
fn in_place_second_run_rewrites_nothing() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    success(invoke(&project, &[]), KEPT);
    let before = snapshot(&project);
    success(invoke(&project, &[]), KEPT);
    assert_eq!(snapshot(&project), before);

    let path = Path::new(".codex/hooks/lib/current.sh");
    fs::write(project.join(".codex/hooks/lib/obsolete.sh"), "old").unwrap();
    success(invoke(&project, &[]), KEPT);
    let after = snapshot(&project);
    assert_eq!(after[path].1.file, before[path].1.file);
    assert_eq!(after[path].1.modified, before[path].1.modified);
}

#[test]
fn in_place_touches_only_owned_paths() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    symlink("CLAUDE.md", project.join("unowned-link")).unwrap();
    let unowned = || {
        let mut entries = tree(&project);
        entries.retain(|path, _| {
            ![
                "AGENTS.md",
                "src/AGENTS.md",
                ".claude/settings.json",
                ".codex/config.toml",
                ".codex/README.md",
                ".codex/hooks.json",
                ".codex-sync/manifest.json",
                ".codex-sync/role-ownership.json",
                ".codex-sync/agent-receipts.json",
            ]
            .iter()
            .any(|file| path == Path::new(file))
                && ![".codex/agents", ".codex/hooks/lib"]
                    .into_iter()
                    .chain(MIRRORS)
                    .any(|dir| path.starts_with(dir))
        });
        entries
    };
    let before = unowned();
    success(invoke(&project, &[]), KEPT);
    assert_eq!(unowned(), before);
}

#[test]
fn in_place_refuses_links_before_writing() {
    for path in [
        "AGENTS.md",
        ".codex",
        ".codex/agents",
        ".codex-sync",
        "src/AGENTS.md",
    ] {
        let scratch = scratch();
        let project = fixture_copy(scratch.path(), "in-place-stale");
        let destination = project.join(path);
        let target = scratch.path().join("outside");
        fs::rename(&destination, &target).unwrap();
        symlink(&target, &destination).unwrap();
        let before = snapshot(scratch.path());
        let retained = if path == "AGENTS.md" || path == "src/AGENTS.md" {
            KEPT
        } else {
            ""
        };
        refusal(invoke(&project, &[]), 3, path, retained);
        refusal(invoke(&project, &["--check"]), 3, path, retained);
        assert_eq!(snapshot(scratch.path()), before);
    }
}

#[test]
fn in_place_removes_mirror_links_without_following() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    let outside = scratch.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), "target bytes").unwrap();
    let before = snapshot(&outside);
    for path in MIRRORS.into_iter().chain([".codex/hooks/lib"]) {
        fs::remove_dir_all(project.join(path)).unwrap();
        symlink(&outside, project.join(path)).unwrap();
    }
    success(invoke(&project, &[]), KEPT);
    assert_tree(tree(&project), frozen("in-place-stale"), "root links");
    assert_eq!(snapshot(&outside), before);

    symlink(&outside, project.join(".codex/hooks/lib/linked")).unwrap();
    success(invoke(&project, &[]), KEPT);
    assert_tree(tree(&project), frozen("in-place-stale"), "member link");
    assert_eq!(snapshot(&outside), before);
}

#[test]
fn in_place_refuses_wrong_types_before_writing() {
    for path in ["AGENTS.md", ".claude", ".codex", ".codex-sync", ".agents"] {
        for fifo in [false, true]
            .into_iter()
            .take(if cfg!(unix) { 2 } else { 1 })
        {
            let scratch = scratch();
            let project = fixture_copy(scratch.path(), "in-place-stale");
            let destination = project.join(path);
            if path == "AGENTS.md" {
                fs::remove_file(&destination).unwrap();
            } else {
                fs::remove_dir_all(&destination).unwrap();
            }
            if fifo {
                assert!(
                    Command::new("mkfifo")
                        .arg(&destination)
                        .status()
                        .unwrap()
                        .success()
                );
            } else if path == "AGENTS.md" {
                fs::create_dir(destination).unwrap();
            } else {
                fs::write(destination, "wrong type").unwrap();
            }
            let before = snapshot(&project);
            let retained = if path == "AGENTS.md" { KEPT } else { "" };
            refusal(invoke(&project, &[]), 3, path, retained);
            refusal(invoke(&project, &["--check"]), 3, path, retained);
            assert_eq!(snapshot(&project), before);
        }
    }
}

#[cfg(unix)]
fn assert_no_temporary(root: &Path) {
    for path in tree(root).keys() {
        assert!(
            path.components().all(|part| !part
                .as_os_str()
                .to_string_lossy()
                .starts_with(".mir-derivatives-")),
            "left temporary path: {}",
            path.display()
        );
    }
}

#[cfg(unix)]
#[test]
fn in_place_failure_leaves_no_temporary() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    let blocked = project.join(".codex-sync");
    let mode = fs::metadata(&blocked).unwrap().permissions();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o555)).unwrap();
    let before = tree(&project);
    let result = invoke(&project, &[]);
    assert_eq!(tree(&project), before);
    fs::set_permissions(&blocked, mode).unwrap();
    refusal(result, 3, ".codex-sync", KEPT);
    assert_no_temporary(scratch.path());

    // The write mask blocks population after a sibling directory is allocated.
    let before = tree(&project);
    let child = invocation(&project);
    let result = Command::new("/bin/sh")
        .current_dir(scratch.path())
        .args(["-c", "umask 222; exec \"$@\"", "sh"])
        .arg(child.get_program())
        .args(child.get_args())
        .output()
        .unwrap();
    refusal(result, 3, ".codex/hooks/lib", KEPT);
    assert_eq!(tree(&project), before);
    assert_no_temporary(scratch.path());
    success(invoke(&project, &[]), KEPT);
    assert_tree(tree(&project), frozen("in-place-stale"), "retry");
}

#[test]
fn check_reports_and_writes_nothing() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    let before = snapshot(scratch.path());
    let result = invoke(&project, &["--check"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(result.stderr, KEPT.as_bytes(), "{result:?}");
    assert_eq!(
        std::str::from_utf8(&result.stdout).unwrap(),
        concat!(
            "obsolete .agents/skills/old.md\n",
            "changed .claude/settings.json\n",
            "missing .codex-sync/agent-receipts.json\n",
            "changed .codex-sync/manifest.json\n",
            "missing .codex-sync/role-ownership.json\n",
            "obsolete .codex-sync/staging/.agents/skills/old.md\n",
            "changed .codex/README.md\n",
            "missing .codex/agents/sample.toml\n",
            "changed .codex/config.toml\n",
            "changed .codex/hooks.json\n",
            "missing .codex/hooks/lib/current.sh\n",
            "obsolete .codex/hooks/lib/obsolete.sh\n",
            "changed AGENTS.md\n",
            "changed src/AGENTS.md\n",
        )
    );
    assert_eq!(snapshot(scratch.path()), before);
}

#[test]
fn check_is_clean_after_in_place() {
    for name in NEW_CASES {
        let scratch = scratch();
        let project = fixture_copy(scratch.path(), name);
        success(invoke(&project, &[]), fixture_stderr(name));
        success(invoke(&project, &["--check"]), fixture_stderr(name));
    }
}

// The first write adds the two role records. A project without them must not
// turn red for that alone, and must not go quiet about a mirror nobody proved.
#[test]
fn check_without_role_records_reports_only_real_drift() {
    const RECORDS: [&str; 2] = [
        ".codex-sync/agent-receipts.json",
        ".codex-sync/role-ownership.json",
    ];
    let check = |project: &Path, status: i32, stdout: &str, stderr: &str| {
        let before = snapshot(project);
        let result = invoke(project, &["--check"]);
        assert_eq!(result.status.code(), Some(status), "{result:?}");
        assert_eq!(std::str::from_utf8(&result.stdout).unwrap(), stdout);
        assert_eq!(std::str::from_utf8(&result.stderr).unwrap(), stderr);
        assert_eq!(snapshot(project), before);
    };
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-fresh");
    success(invoke(&project, &[]), "");
    for record in RECORDS {
        let path = project.join(record);
        let bytes = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        check(&project, 1, &format!("missing {record}\n"), "");
        // Two changes, but only one of them is a record.
        let agents = fs::read(project.join("AGENTS.md")).unwrap();
        fs::write(project.join("AGENTS.md"), "drift\n").unwrap();
        check(
            &project,
            1,
            &format!("missing {record}\nchanged AGENTS.md\n"),
            "",
        );
        fs::write(project.join("AGENTS.md"), agents).unwrap();
        fs::write(&path, bytes).unwrap();
    }
    // Both records exist, and both are stale.
    let saved = RECORDS.map(|record| fs::read(project.join(record)).unwrap());
    for (record, bytes) in RECORDS.iter().zip(&saved) {
        fs::write(project.join(record), [bytes.as_slice(), b"\n"].concat()).unwrap();
    }
    let stale = RECORDS.map(|record| format!("changed {record}\n")).concat();
    check(&project, 1, &stale, "");
    for record in RECORDS {
        fs::remove_file(project.join(record)).unwrap();
    }
    check(&project, 0, "", "");

    let missing = RECORDS.map(|record| format!("missing {record}\n")).concat();
    let orphan = project.join(".codex/agents/orphan.toml");
    fs::write(&orphan, "name = \"orphan\"\n").unwrap();
    check(&project, 1, &missing, "kept .codex/agents/orphan.toml\n");
    fs::remove_file(orphan).unwrap();

    let mirror = project.join(".codex/agents/sample.toml");
    let rendered = fs::read(&mirror).unwrap();
    fs::write(&mirror, "name = \"edited\"\n").unwrap();
    check(&project, 1, &missing, "kept .codex/agents/sample.toml\n");
    fs::write(&mirror, rendered).unwrap();

    fs::write(project.join("AGENTS.md"), "drift\n").unwrap();
    check(&project, 1, &format!("{missing}changed AGENTS.md\n"), "");
}

#[test]
fn check_rejects_conflicting_arguments() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-fresh");
    let before = snapshot(scratch.path());
    let out = scratch.path().join("output");
    for extra in [
        vec!["--output-root", out.to_str().unwrap()],
        vec!["--platform", "windows"],
        vec!["--shell", "git-bash"],
        vec!["--check"],
        vec!["unrecognized"],
    ] {
        let mut args = vec!["--check"];
        args.extend(extra);
        let result = invoke(&project, &args);
        refusal(result.clone(), 2, "usage: mir generate-derivatives", "");
        assert_eq!(result.stderr, USAGE.as_bytes());
        assert_eq!(snapshot(scratch.path()), before);
    }
}

#[test]
fn refuses_leftover_temporary_entry() {
    for parent in ["", "src", ".codex/hooks", ".codex-sync/staging/.agents"] {
        let scratch = scratch();
        let project = fixture_copy(scratch.path(), "in-place-stale");
        let entry = Path::new(parent).join(".mir-derivatives-leftover");
        fs::write(project.join(&entry), b"old stage").unwrap();
        let before = snapshot(&project);
        for args in [&[][..], &["--check"][..]] {
            let entry = entry.to_str().unwrap().replace('\\', "/");
            refusal(invoke(&project, args), 3, &entry, KEPT);
        }
        assert_eq!(snapshot(&project), before);
    }
}

#[cfg(unix)]
fn invoke_with_umask(project: &Path, mask: &str, args: &[&str]) -> Output {
    let child = invocation(project);
    Command::new("/bin/sh")
        .current_dir(project.parent().unwrap())
        .args([
            "-c",
            "saved=$(umask); trap 'umask \"$saved\"' EXIT; umask \"$1\"; shift; \"$@\"",
            "sh",
            mask,
        ])
        .arg(child.get_program())
        .args(child.get_args())
        .args(args)
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn in_place_and_check_converge_under_both_umasks() {
    for mask in ["022", "077"] {
        for name in NEW_CASES {
            let scratch = scratch();
            let project = fixture_copy(scratch.path(), name);
            success(invoke_with_umask(&project, mask, &[]), fixture_stderr(name));
            success(
                invoke_with_umask(&project, mask, &["--check"]),
                fixture_stderr(name),
            );
            if mask == "022" {
                assert_tree(tree(&project), frozen(name), name);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn existing_text_permissions_survive_replacement() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    for path in ["AGENTS.md", "src/AGENTS.md", ".codex/config.toml"] {
        fs::set_permissions(project.join(path), fs::Permissions::from_mode(0o640)).unwrap();
    }
    success(invoke_with_umask(&project, "077", &[]), KEPT);
    for path in ["AGENTS.md", "src/AGENTS.md", ".codex/config.toml"] {
        assert_eq!(
            fs::metadata(project.join(path)).unwrap().mode() & 0o7777,
            0o640,
            "{path}"
        );
    }
}

#[cfg(unix)]
#[test]
fn check_ignores_generated_text_and_directory_modes() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    success(invoke(&project, &[]), KEPT);
    for path in [
        "AGENTS.md",
        ".codex/agents/sample.toml",
        ".codex/agents",
        ".codex/hooks",
    ] {
        fs::set_permissions(project.join(path), fs::Permissions::from_mode(0o700)).unwrap();
    }
    success(invoke(&project, &["--check"]), KEPT);
}

#[cfg(unix)]
#[test]
fn check_reports_library_member_mode_drift() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    success(invoke(&project, &[]), KEPT);
    fs::set_permissions(
        project.join(".codex/hooks/lib/current.sh"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let result = invoke(&project, &["--check"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(result.stderr, KEPT.as_bytes(), "{result:?}");
    assert_eq!(result.stdout, b"changed .codex/hooks/lib/current.sh\n");
}

#[cfg(unix)]
#[test]
fn check_escapes_and_sorts_printed_paths() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    success(invoke(&project, &[]), KEPT);
    let library = project.join(".codex/hooks/lib");
    for name in ["a-A", "a%B", "a\nB", "a\\nB", "a\x7fB", "a\u{e9}"] {
        fs::write(library.join(name), b"obsolete").unwrap();
    }
    let invalid = library.join(std::ffi::OsString::from_vec(b"a\xffB".to_vec()));
    let supports_invalid = match fs::write(invalid, b"obsolete") {
        Ok(()) => true,
        Err(error)
            if error.kind() == std::io::ErrorKind::InvalidInput
                || error.raw_os_error() == Some(libc::EILSEQ)
                || (cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EPERM)) =>
        {
            false
        }
        Err(error) => panic!("{error}"),
    };
    let mut expected = String::from(
        "obsolete .codex/hooks/lib/a%0AB\nobsolete .codex/hooks/lib/a%25B\nobsolete .codex/hooks/lib/a%7FB\n",
    );
    if supports_invalid {
        expected.push_str("obsolete .codex/hooks/lib/a%FFB\n");
    }
    expected.push_str("obsolete .codex/hooks/lib/a-A\nobsolete .codex/hooks/lib/a\\nB\nobsolete .codex/hooks/lib/a\u{e9}\n");
    let result = invoke(&project, &["--check"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(result.stderr, KEPT.as_bytes(), "{result:?}");
    assert_eq!(result.stdout, expected.as_bytes());
}

#[test]
fn check_reports_whole_tree_changes_at_the_root() {
    let scratch = scratch();
    let project = scratch.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("CLAUDE.md"), b"# Project\n").unwrap();
    success(invoke(&project, &[]), "");
    let expected = tree(&project);
    fs::remove_dir(project.join(".codex/agents")).unwrap();
    fs::write(project.join(".codex/hooks/lib"), b"obsolete").unwrap();
    let result = invoke(&project, &["--check"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(
        result.stdout,
        b"missing .codex/agents\nobsolete .codex/hooks/lib\n"
    );
    assert!(result.stderr.is_empty(), "{result:?}");
    fs::write(project.join(".codex/agents"), b"obsolete").unwrap();
    // Per-file ownership never replaces an unproved role directory object.
    let before = snapshot(&project);
    refusal(invoke(&project, &["--check"]), 3, ".codex/agents", "");
    refusal(invoke(&project, &[]), 3, ".codex/agents", "");
    assert_eq!(snapshot(&project), before);
    fs::remove_file(project.join(".codex/agents")).unwrap();
    success(invoke(&project, &[]), "");
    assert_tree(tree(&project), expected, "tree roots");
}

#[test]
fn refuses_hard_linked_owned_file() {
    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    fs::hard_link(project.join("AGENTS.md"), scratch.path().join("outside")).unwrap();
    let before = snapshot(scratch.path());
    for args in [&[][..], &["--check"][..]] {
        refusal(invoke(&project, args), 3, "hard link", KEPT);
    }
    assert_eq!(snapshot(scratch.path()), before);
}

#[test]
fn refuses_source_aliasing_owned_destination() {
    for source in ["AGENTS.md", "agents.md", ".codex/hooks/lib/alias.md"] {
        let scratch = scratch();
        let project = fixture_copy(scratch.path(), "in-place-stale");
        fs::create_dir(project.join(".mir")).unwrap();
        fs::write(
            project.join(".mir/repo-profile.toml"),
            "overlay_archetype = \"product_adopter\"\n",
        )
        .unwrap();
        fs::write(
            project.join("config/repo-agent-management.json"),
            format!(r#"{{"catalog":{{"agents":{{"a":{{"source_path":"{source}"}}}}}}}}"#),
        )
        .unwrap();
        let data = "---\nname: example\n---\nStale body\n";
        fs::write(project.join("AGENTS.md"), data).unwrap();
        if source == "agents.md" && !project.join(source).exists() {
            continue; // The exact spelling is covered on case-sensitive volumes.
        }
        if source.starts_with(".codex/") {
            fs::write(project.join(source), data).unwrap();
            fs::write(project.join(".claude/hooks/lib/alias.md"), data).unwrap();
        }
        let before = snapshot(&project);
        for args in [&[][..], &["--check"][..]] {
            refusal(invoke(&project, args), 3, "aliases owned destination", KEPT);
        }
        assert_eq!(snapshot(&project), before);
    }

    let scratch = scratch();
    let project = fixture_copy(scratch.path(), "in-place-stale");
    fs::hard_link(
        project.join("CLAUDE.md"),
        project.join(".codex/hooks/lib/input-alias.md"),
    )
    .unwrap();
    let before = snapshot(&project);
    for args in [&[][..], &["--check"][..]] {
        refusal(
            invoke(&project, args),
            3,
            "input CLAUDE.md aliases owned destination",
            KEPT,
        );
    }
    assert_eq!(snapshot(&project), before);
}
