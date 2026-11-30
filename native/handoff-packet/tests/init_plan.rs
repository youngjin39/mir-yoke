use handoff_packet::init_plan::plan;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const FIRST: &str = "1111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222";
const MANIFEST: &str = "config/bootstrap-adoption.json";
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const LOCK: &str = ".mir/capability-lock.json";
const KIT: &str = "harness/project-agent-kit.json";

fn fixture() -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("parent").join("target");
    fs::create_dir_all(&target).unwrap();
    (temp, target)
}

fn write(root: &Path, path: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn adoption(root: &Path) {
    write(
        root,
        RECEIPT,
        json!({
            "mode": "existing_repository_adoption",
            "source": {"mir_yoke_commit": FIRST}
        })
        .to_string(),
    );
}

fn kit(root: &Path) {
    write(
        root,
        KIT,
        json!({"provider": {"revision": SECOND}}).to_string(),
    );
}

#[derive(Debug, PartialEq)]
enum Entry {
    Directory,
    File { size: u64, contents: Vec<u8> },
    Symlink(PathBuf),
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Entry> {
    fn collect(root: &Path, path: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let entry = if metadata.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                collect(root, &child.unwrap().path(), entries);
            }
            Entry::Directory
        } else if metadata.is_symlink() {
            Entry::Symlink(fs::read_link(path).unwrap())
        } else {
            assert!(metadata.is_file(), "unexpected entry: {}", path.display());
            Entry::File {
                size: metadata.len(),
                contents: fs::read(path).unwrap(),
            }
        };
        entries.insert(path.strip_prefix(root).unwrap().to_owned(), entry);
    }

    let mut entries = BTreeMap::new();
    collect(root, root, &mut entries);
    entries
}

fn check(tree: &TempDir, target: &Path, provider: Option<&str>, expected: Value) {
    let before = snapshot(tree.path());
    let actual = plan(target, provider);
    assert_eq!(snapshot(tree.path()), before);
    assert_eq!(serde_json::to_value(actual).unwrap(), expected);
}

/// Check the fixture's ancestors independently so a host work tree does not
/// invalidate tests that create no Git entry of their own.
fn host_git(tree: &TempDir) -> &'static str {
    let root = tree.path().canonicalize().unwrap();
    if root
        .ancestors()
        .any(|path| path.join(".git").symlink_metadata().is_ok())
    {
        eprintln!("Temp directory is inside a host work tree; skipping the git=none assertion.");
        "inside"
    } else {
        "none"
    }
}

#[test]
fn empty_directory() {
    let (tree, target) = fixture();
    assert!(fs::read_dir(&target).unwrap().next().is_none());
    assert!(!tree.path().join(".git").exists());
    assert!(!target.parent().unwrap().join(".git").exists());
    let expected = if host_git(&tree) == "inside" {
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "empty-inside-work-tree",
            "git": "inside", "route": null, "channels": []
        })
    } else {
        json!({
            "schema": "mir.init-plan@1", "case": "empty", "reason": null,
            "git": "none", "route": "new-project", "channels": []
        })
    };
    check(&tree, &target, None, expected);
}

#[test]
fn empty_git_root() {
    let (tree, target) = fixture();
    fs::create_dir(target.join(".git")).unwrap();
    check(
        &tree,
        &target,
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "empty", "reason": null,
            "git": "root", "route": "new-project", "channels": []
        }),
    );
}

#[test]
fn empty_inside_git_root() {
    let (tree, target) = fixture();
    write(tree.path(), ".git", "gitdir: elsewhere");
    check(
        &tree,
        &target,
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "empty-inside-work-tree",
            "git": "inside", "route": null, "channels": []
        }),
    );
}

#[test]
fn existing_files() {
    let (tree, target) = fixture();
    write(&target, "src/main.txt", "project\n");
    check(
        &tree,
        &target,
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "existing", "reason": null,
            "git": host_git(&tree), "route": "restructure", "channels": []
        }),
    );
}

#[test]
fn existing_git_root_with_only_a_profile() {
    let (tree, target) = fixture();
    write(&target, ".git", "gitdir: elsewhere");
    write(&target, "README.md", "# Project");
    write(&target, ".mir/repo-profile.toml", "[repo]");
    check(
        &tree,
        &target,
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "existing", "reason": null,
            "git": "root", "route": "restructure", "channels": []
        }),
    );
}

#[test]
fn adoption_manifest_matches_provider_without_receipt() {
    let (tree, target) = fixture();
    write(
        &target,
        MANIFEST,
        json!({"schema_version": 1, "mir_yoke_source_commit": FIRST}).to_string(),
    );
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "adoption-manifest", "marker": MANIFEST,
                 "revision": FIRST, "relation": "same"}
            ]
        }),
    );
}

#[test]
fn adoption_manifest_precedes_receipt() {
    let (tree, target) = fixture();
    adoption(&target);
    write(
        &target,
        MANIFEST,
        json!({"schema_version": 1, "mir_yoke_source_commit": SECOND}).to_string(),
    );
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "adoption-manifest", "marker": MANIFEST,
                 "revision": SECOND, "relation": "different"},
                {"channel": "adoption-receipt", "marker": RECEIPT,
                 "revision": FIRST, "relation": "same"}
            ]
        }),
    );
}

#[test]
fn adoption_manifest_with_non_string_revision() {
    let (tree, target) = fixture();
    write(
        &target,
        MANIFEST,
        r#"{"schema_version":1,"mir_yoke_source_commit":7}"#,
    );
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "malformed-marker",
            "git": host_git(&tree), "route": null, "channels": [
                {"channel": "adoption-manifest", "marker": MANIFEST,
                 "revision": null, "relation": "unknown"}
            ]
        }),
    );
}

#[test]
fn adoption_manifest_without_revision() {
    let (tree, target) = fixture();
    write(&target, MANIFEST, r#"{"schema_version":1}"#);
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "adoption-manifest", "marker": MANIFEST,
                 "revision": null, "relation": "unknown"}
            ]
        }),
    );
}

#[test]
fn adoption_receipt_matches_provider() {
    let (tree, target) = fixture();
    adoption(&target);
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "adoption-receipt", "marker": ".mir/bootstrap-receipt.json",
                 "revision": FIRST, "relation": "same"}
            ]
        }),
    );
}

#[test]
fn greenfield_receipt_differs_from_provider() {
    let (tree, target) = fixture();
    write(
        &target,
        RECEIPT,
        json!({"cli": {"source_commit": FIRST}}).to_string(),
    );
    check(
        &tree,
        &target,
        Some(SECOND),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "greenfield-receipt", "marker": ".mir/bootstrap-receipt.json",
                 "revision": FIRST, "relation": "different"}
            ]
        }),
    );
}

#[test]
fn capability_lock_schema_two() {
    let (tree, target) = fixture();
    write(
        &target,
        LOCK,
        json!({"schema_version": 2, "source": {"commit": FIRST}}).to_string(),
    );
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "capability-lock", "marker": ".mir/capability-lock.json",
                 "revision": FIRST, "relation": "same"}
            ]
        }),
    );
}

#[test]
fn capability_lock_schema_one() {
    let (tree, target) = fixture();
    write(
        &target,
        LOCK,
        json!({"schema_version": 1, "source": {"commit": SECOND}}).to_string(),
    );
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "capability-lock", "marker": ".mir/capability-lock.json",
                 "revision": SECOND, "relation": "different"}
            ]
        }),
    );
}

#[test]
fn kit_without_provider_revision() {
    let (tree, target) = fixture();
    kit(&target);
    check(
        &tree,
        &target,
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "project-agent-kit", "marker": "harness/project-agent-kit.json",
                 "revision": SECOND, "relation": "unknown"}
            ]
        }),
    );
}

#[test]
fn starter_has_no_revision() {
    let (tree, target) = fixture();
    write(&target, "HARNESS.md", "# Harness");
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "starter", "marker": "HARNESS.md",
                 "revision": null, "relation": "unknown"}
            ]
        }),
    );
}

#[test]
fn adoption_receipt_precedes_kit() {
    let (tree, target) = fixture();
    kit(&target);
    adoption(&target);
    check(
        &tree,
        &target,
        Some(SECOND),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "adoption-receipt", "marker": ".mir/bootstrap-receipt.json",
                 "revision": FIRST, "relation": "different"},
                {"channel": "project-agent-kit", "marker": "harness/project-agent-kit.json",
                 "revision": SECOND, "relation": "same"}
            ]
        }),
    );
}

fn malformed_receipt(contents: &str) {
    let (tree, target) = fixture();
    write(&target, RECEIPT, contents);
    kit(&target);
    check(
        &tree,
        &target,
        Some(SECOND),
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "malformed-marker",
            "git": host_git(&tree), "route": null, "channels": [
                {"channel": "adoption-receipt", "marker": ".mir/bootstrap-receipt.json",
                 "revision": null, "relation": "unknown"}
            ]
        }),
    );
}

#[test]
fn receipt_with_invalid_json() {
    malformed_receipt("{");
}

#[test]
fn receipt_with_json_array() {
    malformed_receipt("[]");
}

#[test]
fn receipt_with_non_string_revision() {
    malformed_receipt(r#"{"source":{"mir_yoke_commit":7}}"#);
}

#[test]
fn missing_target() {
    let (tree, target) = fixture();
    check(
        &tree,
        &target.join("missing"),
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "missing",
            "git": "none", "route": null, "channels": []
        }),
    );
}

#[test]
fn target_is_a_file() {
    let (tree, target) = fixture();
    write(&target, "file", "contents");
    check(
        &tree,
        &target.join("file"),
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "not-a-directory",
            "git": "none", "route": null, "channels": []
        }),
    );
}

#[cfg(unix)]
#[test]
fn unreadable_target() {
    use std::os::unix::fs::PermissionsExt;

    let (tree, target) = fixture();
    write(&target, "file", "contents");
    let before = snapshot(tree.path());
    let permissions = fs::metadata(&target).unwrap().permissions();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
    let listing = fs::read_dir(&target);
    let actual = plan(&target, None);
    fs::set_permissions(&target, permissions).unwrap();
    assert_eq!(snapshot(tree.path()), before);
    if listing.is_ok() {
        eprintln!(
            "Mode 000 did not prevent reading the directory; skipping the unreadable assertion."
        );
        return;
    }
    assert_eq!(
        serde_json::to_value(actual).unwrap(),
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "unreadable",
            "git": host_git(&tree), "route": null, "channels": []
        })
    );
}

#[test]
fn target_path_contains_unicode_and_spaces() {
    let (tree, parent) = fixture();
    // Hangul syllables and spaces, written as escapes.
    let target = parent.join("\u{c0c8} \u{d504}\u{b85c}\u{c81d}\u{d2b8} dir");
    adoption(&target);
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "adoption-receipt", "marker": ".mir/bootstrap-receipt.json",
                 "revision": FIRST, "relation": "same"}
            ]
        }),
    );
}

#[cfg(unix)]
#[test]
fn adoption_receipt_in_symlinked_directory() {
    use std::os::unix::fs::symlink;

    let (tree, target) = fixture();
    adoption(tree.path());
    symlink(tree.path().join(".mir"), target.join(".mir")).unwrap();
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "adoption-receipt", "marker": ".mir/bootstrap-receipt.json",
                 "revision": FIRST, "relation": "same"}
            ]
        }),
    );
}

#[cfg(unix)]
#[test]
fn starter_symlink_to_regular_file() {
    use std::os::unix::fs::symlink;

    let (tree, target) = fixture();
    write(tree.path(), "HARNESS.md", "# Harness");
    symlink(tree.path().join("HARNESS.md"), target.join("HARNESS.md")).unwrap();
    check(
        &tree,
        &target,
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "starter", "marker": "HARNESS.md",
                 "revision": null, "relation": "unknown"}
            ]
        }),
    );
}

#[cfg(unix)]
#[test]
fn dangling_adoption_receipt_symlink() {
    use std::os::unix::fs::symlink;

    let (tree, target) = fixture();
    fs::create_dir(target.join(".mir")).unwrap();
    symlink(tree.path().join("missing"), target.join(RECEIPT)).unwrap();
    check(
        &tree,
        &target,
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "malformed-marker",
            "git": host_git(&tree), "route": null, "channels": [
                {"channel": "adoption-receipt", "marker": ".mir/bootstrap-receipt.json",
                 "revision": null, "relation": "unknown"}
            ]
        }),
    );
}
