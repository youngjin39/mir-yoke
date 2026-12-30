// Ceiling-bound checks of the merge gate at library level (rows g21, g34) and the shipped ceilings.
#![cfg(unix)]

#[path = "support/executable.rs"]
mod executable;

#[path = "../src/pre_merge_child.rs"]
mod pre_merge_child;

#[path = "../src/pre_merge_checks.rs"]
mod pre_merge_checks;

use pre_merge_checks::{CONSISTENCY_CEILING, DIFF_CEILING, code_files_differ, consistency_passes};
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn consistency_ceiling_is_twenty_seconds() {
    assert_eq!(CONSISTENCY_CEILING, Duration::from_secs(20));
}

#[test]
fn g21_consistency_timeout_blocks_near_the_ceiling_and_the_child_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let (project, home, bin) = (
        dir.path().join("project"),
        dir.path().join("home"),
        dir.path().join("stand-ins"),
    );
    for path in [project.join("config"), home.clone(), bin.clone()] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(project.join("config/harness-consistency.json"), "{}").unwrap();
    let marker = dir.path().join("provider-marker");
    for name in ["codex", "claude"] {
        let path = bin.join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\n: > '{}'\nexit 97\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let pid = dir.path().join("pid");
    // The shell replaces itself with the sleeper, so the recorded PID is the direct child.
    let command = format!(
        "export HOME='{}' PATH='{}:/bin:/usr/bin'; echo $$ > '{}'; exec sleep 60",
        home.display(),
        bin.display(),
        pid.display()
    );
    let ceiling = Duration::from_millis(500);
    let start = Instant::now();
    let passed = consistency_passes(&project, OsStr::new(&command), ceiling);
    let elapsed = start.elapsed();
    assert!(!passed, "a timeout must block");
    assert!(elapsed >= ceiling, "{elapsed:?}");
    assert!(
        elapsed < ceiling + Duration::from_millis(1500),
        "{elapsed:?}"
    );
    let pid = fs::read_to_string(&pid).unwrap().trim().to_string();
    let alive = Command::new("/bin/sh")
        .args(["-c", "kill -0 \"$1\" 2>/dev/null", "sh", &pid])
        .status()
        .unwrap()
        .success();
    assert!(!alive, "child {pid} still exists");
    assert!(!marker.exists());
}

#[test]
fn spawn_failure_blocks() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(dir.path().join("config/harness-consistency.json"), "{}").unwrap();
    // An argument with an interior NUL makes the spawn itself fail.
    let start = Instant::now();
    let passed = consistency_passes(dir.path(), OsStr::new("exit\u{0} 0"), CONSISTENCY_CEILING);
    assert!(!passed, "a spawn failure must block");
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn diff_ceiling_is_three_seconds() {
    assert_eq!(DIFF_CEILING, Duration::from_secs(3));
}

/// A scratch dir whose `git` stand-ins run with a disposable HOME and recording `codex` and
/// `claude` stand-ins first on PATH (as in g21); `no_provider_ran` checks their marker.
fn lab() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for path in [dir.path().join("home"), dir.path().join("stand-ins")] {
        fs::create_dir_all(path).unwrap();
    }
    let marker = dir.path().join("provider-marker");
    for name in ["codex", "claude"] {
        let path = dir.path().join("stand-ins").join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\n: > '{}'\nexit 97\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir
}

fn no_provider_ran(dir: &std::path::Path) {
    assert!(!dir.join("provider-marker").exists());
}

/// Writes an executable `git` stand-in with `body` under `dir` and returns its path.
fn git_stand_in(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    let path = dir.join("git-stand-in");
    let head = format!(
        "#!/bin/sh\nexport HOME='{}' PATH='{}:/bin:/usr/bin'\n",
        dir.join("home").display(),
        dir.join("stand-ins").display()
    );
    executable::write(&path, head + body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn code_suffixes_match_whole_lowercase_line_ends_only() {
    let dir = lab();
    let suffixes = [
        ".py", ".ts", ".tsx", ".js", ".jsx", ".rs", ".go", ".rb", ".java", ".kt", ".swift", ".c",
        ".cc", ".cpp", ".h", ".hpp", ".sql",
    ];
    let differ = |listing: &str| {
        let git = git_stand_in(dir.path(), &format!("printf '{listing}'\n"));
        code_files_differ(dir.path(), git.as_os_str(), DIFF_CEILING)
    };
    for suffix in suffixes {
        assert!(differ(&format!("docs/a.md\\nsrc/x{suffix}\\n")), "{suffix}");
        assert!(
            differ(&format!("src/x{suffix}")),
            "{suffix} without a final LF"
        );
        let upper = suffix.to_uppercase();
        assert!(!differ(&format!("src/x{upper}\\n")), "{upper}");
        assert!(!differ(&format!("src/x{suffix}.txt\\n")), "{suffix}.txt");
        assert!(
            !differ(&format!("src/x{suffix} \\n")),
            "{suffix} and a blank"
        );
    }
    assert!(!differ(""), "empty listing");
    assert!(!differ("README.md\\nsrc\\n"), "no code suffix");
    no_provider_ran(dir.path());
}

#[test]
fn only_the_first_mebibyte_of_the_listing_counts() {
    let dir = lab();
    // `fill` bytes of one long name without LF, then a code file on its own line.
    let differ = |fill: usize| {
        let body = format!("head -c {fill} /dev/zero | tr '\\000' a\nprintf '\\nx.rs\\n'\n");
        let git = git_stand_in(dir.path(), &body);
        code_files_differ(dir.path(), git.as_os_str(), DIFF_CEILING)
    };
    assert!(differ((1 << 20) - 6), "x.rs ends exactly at the cap");
    assert!(!differ(1 << 20), "x.rs lies past the cap");
    no_provider_ran(dir.path());
}

#[test]
fn spawn_failure_of_the_diff_gives_no_notice() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no-such-git");
    assert!(!code_files_differ(
        dir.path(),
        missing.as_os_str(),
        DIFF_CEILING
    ));
}

#[test]
fn g34_diff_timeout_gives_no_notice_and_the_child_is_gone() {
    let dir = lab();
    let pid = dir.path().join("pid");
    // Lines are written before the sleep: a timeout still answers no.
    let body = format!(
        "printf 'x.rs\\n'\necho $$ > '{}'\nexec sleep 60\n",
        pid.display()
    );
    let git = git_stand_in(dir.path(), &body);
    let ceiling = Duration::from_millis(500);
    let start = Instant::now();
    let differ = code_files_differ(dir.path(), git.as_os_str(), ceiling);
    let elapsed = start.elapsed();
    assert!(!differ, "a timeout must give no notice");
    assert!(elapsed >= ceiling, "{elapsed:?}");
    assert!(
        elapsed < ceiling + Duration::from_millis(1500),
        "{elapsed:?}"
    );
    let pid = fs::read_to_string(&pid).unwrap().trim().to_string();
    let alive = Command::new("/bin/sh")
        .args(["-c", "kill -0 \"$1\" 2>/dev/null", "sh", &pid])
        .status()
        .unwrap()
        .success();
    assert!(!alive, "child {pid} still exists");
    no_provider_ran(dir.path());
}
