use super::{bounded, candidate_homes, codex_session, compose, memory_block, plugin_block, slug};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

const HEADING: &str = "## Project memory index (read-only copy)\n";
const NOTICE: &str = "[memory index truncated at 8192 bytes]\n";

struct Scratch {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
}

fn scratch() -> Scratch {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("proj");
    fs::create_dir(&root).unwrap();
    Scratch {
        _dir: dir,
        base,
        root,
    }
}

fn index_dir(home: &Path, slug: &str) -> PathBuf {
    home.join(".claude/projects").join(slug).join("memory")
}

fn write_index(home: &Path, root: &Path, bytes: &[u8]) -> PathBuf {
    let dir = index_dir(home, &slug(root).unwrap());
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("MEMORY.md");
    fs::write(&file, bytes).unwrap();
    file
}

fn block(body: &str) -> String {
    format!("{HEADING}{body}")
}

#[test]
fn slug_maps_each_ascii_non_alnum_char_to_one_hyphen() {
    assert_eq!(
        slug(Path::new("/Ab c.d_e-f/x. _y--z")).as_deref(),
        Some("-Ab-c-d-e-f-x---y--z")
    );
}

#[test]
fn non_ascii_root_emits_nothing() {
    let s = scratch();
    let home = s.base.join("home");
    // Positive control: an ASCII root in the same home is served.
    write_index(&home, &s.root, b"ascii\n");
    assert_eq!(
        memory_block(std::slice::from_ref(&home), &s.root),
        Some(block("ascii\n"))
    );
    let root = s.base.join("r\u{e9}");
    fs::create_dir(&root).unwrap();
    let prefix = slug(&s.base).unwrap();
    // Indexes where a per-character or a per-byte mapping would look.
    for name in [format!("{prefix}-r-"), format!("{prefix}-r--")] {
        let dir = index_dir(&home, &name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("MEMORY.md"), b"wrong\n").unwrap();
    }
    assert_eq!(slug(&root), None);
    assert_eq!(memory_block(&[home], &root), None);
}

#[test]
fn first_home_holding_index_wins() {
    let s = scratch();
    let (missing, empty, first, second) = (
        s.base.join("missing"),
        s.base.join("empty"),
        s.base.join("first"),
        s.base.join("second"),
    );
    fs::create_dir(&empty).unwrap();
    write_index(&first, &s.root, b"one\n");
    write_index(&second, &s.root, b"two\n");
    let homes = [missing, empty, first, second.clone()];
    assert_eq!(memory_block(&homes, &s.root), Some(block("one\n")));
    assert_eq!(memory_block(&[second], &s.root), Some(block("two\n")));
}

#[test]
fn candidates_are_account_home_then_distinct_nonempty_home() {
    let (a, b) = (PathBuf::from("/acct"), PathBuf::from("/env"));
    let env = |p: &str| Some(OsString::from(p));
    assert_eq!(
        candidate_homes(Some(a.clone()), env("/env")),
        [a.clone(), b.clone()]
    );
    assert_eq!(
        candidate_homes(Some(a.clone()), env("/acct")),
        std::slice::from_ref(&a)
    );
    assert_eq!(
        candidate_homes(Some(a.clone()), env("")),
        std::slice::from_ref(&a)
    );
    assert_eq!(candidate_homes(Some(a.clone()), None), [a]);
    assert_eq!(candidate_homes(None, env("/env")), [b]);
    assert!(candidate_homes(None, env("")).is_empty());
}

#[test]
fn root_is_canonicalised_before_slug() {
    let s = scratch();
    let home = s.base.join("home");
    write_index(&home, &s.root, b"physical\n");
    let alias = s.base.join("alias");
    symlink(&s.root, &alias).unwrap();
    assert_eq!(memory_block(&[home], &alias), Some(block("physical\n")));
}

#[test]
fn body_8192_no_notice_8193_notice() {
    let s = scratch();
    let home = s.base.join("home");
    let full = "a".repeat(8192);
    write_index(&home, &s.root, full.as_bytes());
    assert_eq!(
        memory_block(std::slice::from_ref(&home), &s.root),
        Some(block(&format!("{full}\n")))
    );
    write_index(&home, &s.root, format!("{full}b").as_bytes());
    assert_eq!(
        memory_block(&[home], &s.root),
        Some(block(&format!("{full}\n{NOTICE}")))
    );
}

#[test]
fn cut_stops_at_utf8_boundary() {
    let s = scratch();
    let home = s.base.join("home");
    // A three-byte character occupies bytes 8,190..8,193 and straddles the cap.
    let head = "a".repeat(8190);
    write_index(&home, &s.root, format!("{head}\u{ac00}b\n").as_bytes());
    assert_eq!(
        memory_block(std::slice::from_ref(&home), &s.root),
        Some(block(&format!("{head}\n{NOTICE}")))
    );
    // Invalid bytes end the body; nothing after them is kept.
    write_index(&home, &s.root, b"ab\xffcd\n");
    assert_eq!(
        memory_block(std::slice::from_ref(&home), &s.root),
        Some(block("ab\n"))
    );
    // A body cut to nothing emits nothing.
    write_index(&home, &s.root, b"\xffcd\n");
    assert_eq!(memory_block(&[home], &s.root), None);
}

#[test]
fn body_without_final_lf_gets_one() {
    let s = scratch();
    let home = s.base.join("home");
    write_index(&home, &s.root, b"x");
    assert_eq!(
        memory_block(std::slice::from_ref(&home), &s.root),
        Some(block("x\n"))
    );
    write_index(&home, &s.root, b"x\n");
    assert_eq!(memory_block(&[home], &s.root), Some(block("x\n")));
}

#[test]
fn empty_index_emits_nothing() {
    let s = scratch();
    let home = s.base.join("home");
    write_index(&home, &s.root, b"");
    // The first home holds the index, so a later home is not consulted.
    let later = s.base.join("later");
    write_index(&later, &s.root, b"later\n");
    assert_eq!(memory_block(&[home.clone(), later], &s.root), None);
    write_index(&home, &s.root, b"y\n");
    assert_eq!(memory_block(&[home], &s.root), Some(block("y\n")));
}

#[test]
fn link_at_any_component_emits_nothing() {
    let s = scratch();
    let name = slug(&s.root).unwrap();
    let real = s.base.join("real");
    write_index(&real, &s.root, b"linked\n");
    let good = s.base.join("good");
    write_index(&good, &s.root, b"good\n");
    // Positive control: the link targets hold a complete, servable index.
    assert_eq!(
        memory_block(std::slice::from_ref(&real), &s.root),
        Some(block("linked\n"))
    );
    let parts = [".claude", "projects", name.as_str(), "memory", "MEMORY.md"];
    for depth in 0..parts.len() {
        let home = s.base.join(format!("link{depth}"));
        let mut dir = home.clone();
        let mut target = real.clone();
        for part in &parts[..depth] {
            dir.push(part);
            target.push(part);
        }
        fs::create_dir_all(&dir).unwrap();
        symlink(target.join(parts[depth]), dir.join(parts[depth])).unwrap();
        assert_eq!(
            memory_block(std::slice::from_ref(&home), &s.root),
            None,
            "link at {}",
            parts[depth]
        );
        // A refused link ends the search; a later home is not consulted.
        assert_eq!(
            memory_block(&[home, good.clone()], &s.root),
            None,
            "fallthrough after link at {}",
            parts[depth]
        );
    }
}

fn within_timeout(homes: Vec<PathBuf>, root: PathBuf) -> Option<String> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(memory_block(&homes, &root));
    });
    receive
        .recv_timeout(Duration::from_secs(10))
        .expect("memory_block waited on a non-regular index")
}

#[test]
fn fifo_or_directory_index_emits_nothing_without_waiting() {
    let s = scratch();
    let home = s.base.join("home");
    let file = write_index(&home, &s.root, b"regular\n");
    // Positive control: the same layout with a regular file is served.
    assert_eq!(
        within_timeout(vec![home.clone()], s.root.clone()),
        Some(block("regular\n"))
    );
    fs::remove_file(&file).unwrap();
    let status = std::process::Command::new("mkfifo")
        .arg(&file)
        .status()
        .unwrap();
    assert!(status.success());
    // No writer: an open that waited would hang here.
    assert_eq!(within_timeout(vec![home.clone()], s.root.clone()), None);
    // Data waiting in the FIFO with no writer left reads as content then EOF;
    // only the file-type check refuses it.
    let holder = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&file)
        .unwrap();
    fs::write(&file, b"piped\n").unwrap();
    assert_eq!(within_timeout(vec![home.clone()], s.root.clone()), None);
    drop(holder);
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    assert_eq!(within_timeout(vec![home], s.root.clone()), None);
}

#[test]
fn missing_or_unreadable_emits_nothing() {
    let s = scratch();
    let bare = s.base.join("bare");
    fs::create_dir(&bare).unwrap();
    assert_eq!(memory_block(&[s.base.join("absent"), bare], &s.root), None);
    assert_eq!(memory_block(&[], &s.root), None);
    let home = s.base.join("home");
    let file = write_index(&home, &s.root, b"secret\n");
    let good = s.base.join("good");
    write_index(&good, &s.root, b"good\n");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&file).is_err() {
        // An unreadable index ends the search; a later home is not consulted.
        assert_eq!(memory_block(&[home.clone(), good], &s.root), None);
    }
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(memory_block(&[home], &s.root), Some(block("secret\n")));
}

#[test]
fn reads_at_most_8193_bytes() {
    let big = vec![b'a'; 1 << 20];
    let mut cursor = std::io::Cursor::new(&big);
    assert_eq!(bounded(&mut cursor).unwrap().len(), 8193);
    assert_eq!(cursor.position(), 8193);
    let s = scratch();
    let home = s.base.join("home");
    write_index(&home, &s.root, &big);
    let out = memory_block(&[home], &s.root).unwrap();
    assert!(out.len() <= HEADING.len() + 8192 + 1 + NOTICE.len());
    assert!(out.ends_with(NOTICE));
}

const SERVED: [&str; 2] = [
    r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
    r#"{"schema_version":4,"delivery":"plugin","jobs":["session-start"],"except":[]}"#,
];

fn declare(root: &Path, declaration: &str) {
    fs::create_dir_all(root.join("harness")).unwrap();
    fs::write(root.join("harness/project-hooks.json"), declaration).unwrap();
}

fn with_account_home<T>(home: &Path, run: impl FnOnce() -> T) -> T {
    let fixture = &crate::account_home::FIXTURE_HOME;
    fixture.with_borrow_mut(|slot| *slot = Some(home.to_path_buf()));
    let output = run();
    fixture.with_borrow_mut(|slot| *slot = None);
    output
}

fn no_lookup(_: &Path) -> Option<String> {
    panic!("the home lookup must not run")
}

#[test]
fn codex_session_needs_nonempty_thread_id_or_exact_runtime() {
    for (thread, runtime, expected) in [
        (Some("thread-1"), None, true),
        (Some("thread-1"), Some("claude"), true),
        (None, Some("codex"), true),
        (Some(""), Some("codex"), true),
        (None, None, false),
        (Some(""), None, false),
        (Some(""), Some(""), false),
        (None, Some("claude"), false),
        (None, Some("Codex"), false),
        (None, Some("CODEX"), false),
        (None, Some("codex-x"), false),
        (None, Some("codexx"), false),
        (None, Some("xcodex"), false),
    ] {
        assert_eq!(
            codex_session(thread.map(OsStr::new), runtime.map(OsStr::new)),
            expected,
            "{thread:?} {runtime:?}"
        );
    }
}

#[test]
fn codex_flag_and_served_declaration_print_exactly_the_block() {
    let s = scratch();
    let home = s.base.join("home");
    write_index(&home, &s.root, b"- synthetic note\n");
    for declaration in SERVED {
        declare(&s.root, declaration);
        assert_eq!(
            with_account_home(&home, || plugin_block(&s.root, true)),
            Some(block("- synthetic note\n")),
            "{declaration}"
        );
        // The admitted root itself is what the lookup receives.
        assert_eq!(
            compose(&s.root, true, |root| Some(root.display().to_string())),
            Some(s.root.display().to_string())
        );
    }
}

#[test]
fn no_codex_flag_emits_nothing_without_home_lookup() {
    let s = scratch();
    let home = s.base.join("home");
    write_index(&home, &s.root, b"- synthetic note\n");
    for declaration in SERVED {
        declare(&s.root, declaration);
        assert_eq!(compose(&s.root, false, no_lookup), None);
        assert_eq!(
            with_account_home(&home, || plugin_block(&s.root, false)),
            None
        );
    }
}

#[test]
fn unserved_project_emits_nothing_without_home_lookup() {
    let s = scratch();
    let home = s.base.join("home");
    write_index(&home, &s.root, b"- synthetic note\n");
    assert_eq!(compose(&s.root, true, no_lookup), None);
    for declaration in [
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["session-start"]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-compact","pre-tool-use"],"except":[]}"#,
        r#"{"schema_version":3,"delivery":"plugin","jobs":"all","except":[]}"#,
        "{",
    ] {
        declare(&s.root, declaration);
        assert_eq!(compose(&s.root, true, no_lookup), None, "{declaration}");
        assert_eq!(
            with_account_home(&home, || plugin_block(&s.root, true)),
            None,
            "{declaration}"
        );
    }
}
