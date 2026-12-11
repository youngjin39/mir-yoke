#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::init_plan::{plan, plan_for_host};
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
const INDEX: &str = include_str!("../data/kit-digests.tsv");
const KIT: &str = "harness/project-agent-kit.json";

fn fixture() -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("parent").join("target");
    fs::create_dir_all(&target).unwrap();
    (temp, target)
}

fn opt_in() -> Value {
    let central =
        include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
    json!({
        "state": "convertible",
        "operations": [
            {"op": "mkdir", "path": "harness"},
            {"op": "write", "path": "harness/project-hooks.json", "sha256": digest::sha256(central)},
            {"op": "write", "path": ".gitignore", "sha256": digest::sha256(b".mir/\n")}
        ],
        "refusals": [],
        "notes": []
    })
}

// The opt-in conversion with the one receipt note its marker files earn.
fn opt_in_noted(kind: &str, path: &str) -> Value {
    let mut conversion = opt_in();
    conversion["notes"] = json!([{"kind": kind, "path": path}]);
    conversion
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
            "git": "inside", "route": null, "channels": [], "managed": [], "attention": [], "conversion": null
        })
    } else {
        json!({
            "schema": "mir.init-plan@1", "case": "empty", "reason": null,
            "git": "none", "route": "new-project", "channels": [], "managed": [], "attention": [], "conversion": opt_in()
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
            "git": "root", "route": "new-project", "channels": [], "managed": [], "attention": [], "conversion": opt_in()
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
            "git": "inside", "route": null, "channels": [], "managed": [], "attention": [], "conversion": null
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
            "git": host_git(&tree), "route": "restructure", "channels": [], "managed": [], "attention": [], "conversion": opt_in()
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
            "git": "root", "route": "restructure", "channels": [], "managed": [], "attention": [], "conversion": opt_in()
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
            ], "managed": [], "attention": [], "conversion": opt_in_noted("receipt-missing", MANIFEST)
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
            ], "managed": [], "attention": [], "conversion": opt_in_noted("receipt-not-ready", RECEIPT)
        }),
    );
}

#[test]
fn adoption_manifest_with_non_string_revision() {
    let (tree, target) = fixture();
    let path = "harness_a.toml";
    write(&target, path, fs::read(template_root().join(path)).unwrap());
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
            ], "managed": [], "attention": [], "conversion": null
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
            ], "managed": [], "attention": [], "conversion": opt_in_noted("receipt-missing", MANIFEST)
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
            ], "managed": [], "attention": [], "conversion": opt_in_noted("receipt-not-ready", RECEIPT)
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
            ], "managed": [], "attention": [], "conversion": opt_in_noted("receipt-not-ready", RECEIPT)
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
            ], "managed": [], "attention": [], "conversion": opt_in()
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
            ], "managed": [], "attention": [], "conversion": opt_in()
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
            ], "managed": [], "attention": [], "conversion": {"state": "refused", "operations": [], "refusals": [{"code": "record", "detail": "format"}], "notes": []}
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
            ], "managed": [], "attention": [], "conversion": opt_in()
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
            ], "managed": [], "attention": [], "conversion": {"state": "refused", "operations": [], "refusals": [{"code": "record", "detail": "format"}], "notes": []}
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
            ], "managed": [], "attention": [], "conversion": null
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
            "git": "none", "route": null, "channels": [], "managed": [], "attention": [], "conversion": null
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
            "git": "none", "route": null, "channels": [], "managed": [], "attention": [], "conversion": null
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
            "git": host_git(&tree), "route": null, "channels": [], "managed": [], "attention": [], "conversion": null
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
            ], "managed": [], "attention": [], "conversion": opt_in_noted("receipt-not-ready", RECEIPT)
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
            ], "managed": [], "attention": [], "conversion": opt_in_noted("receipt-not-ready", RECEIPT)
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
            ], "managed": [], "attention": [], "conversion": opt_in()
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
            ], "managed": [], "attention": [], "conversion": null
        }),
    );
}

#[test]
fn malformed_kit_record_blocks_as_a_marker() {
    let (tree, target) = fixture();
    write(&target, KIT, "{");
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "blocked", "reason": "malformed-marker",
            "git": host_git(&tree), "route": null, "channels": [
                {"channel": "project-agent-kit", "marker": KIT,
                 "revision": null, "relation": "unknown"}
            ], "managed": [], "attention": [], "conversion": null
        }),
    );
}

#[cfg(unix)]
#[test]
fn linked_kit_record_is_classified_and_its_conversion_refused() {
    use std::os::unix::fs::symlink;

    let (tree, target) = fixture();
    write(
        tree.path(),
        "kit.json",
        format!(r#"{{"schema_version":3,"provider":{{"revision":"{FIRST}"}}}}"#),
    );
    fs::create_dir(target.join("harness")).unwrap();
    symlink(tree.path().join("kit.json"), target.join(KIT)).unwrap();
    check(
        &tree,
        &target,
        Some(FIRST),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(&tree), "route": "update", "channels": [
                {"channel": "project-agent-kit", "marker": KIT,
                 "revision": FIRST, "relation": "same"}
            ], "managed": [], "attention": [],
            "conversion": {"state": "refused", "operations": [], "refusals": [
                {"code": "linked", "path": KIT}
            ], "notes": []}
        }),
    );
}

#[test]
fn kit_wrapper_write_requires_explicit_host_availability() {
    let (tree, target) = fixture();
    let wrapper = "scripts/mir.sh";
    write(
        &target,
        KIT,
        include_bytes!("fixtures/kit-record/form3.json"),
    );
    write(
        &target,
        wrapper,
        fs::read(template_root().join(wrapper)).unwrap(),
    );
    let before = snapshot(tree.path());

    let available = plan_for_host(&target, None, &[], true);
    assert!(
        available
            .conversion()
            .unwrap()
            .operations
            .iter()
            .any(|operation| { operation.op == "write" && operation.path == wrapper })
    );

    let unavailable = plan_for_host(&target, None, &[], false);
    let conversion = unavailable.conversion().unwrap();
    assert_eq!(conversion.state, "refused");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        serde_json::to_value(&conversion.refusals).unwrap(),
        json!([
            {"code": "console-unavailable", "path": wrapper}
        ])
    );
    assert_eq!(snapshot(tree.path()), before);
}

#[test]
fn missing_kit_wrapper_refuses_without_operations() {
    let (tree, target) = fixture();
    write(
        &target,
        KIT,
        include_bytes!("fixtures/kit-record/form3.json"),
    );
    let before = snapshot(tree.path());
    let plan = plan_for_host(&target, None, &[], true);
    let conversion = plan.conversion().unwrap();
    assert_eq!(conversion.state, "refused");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        serde_json::to_value(&conversion.refusals).unwrap(),
        json!([{"code": "copy-changed", "path": "scripts/mir.sh"}])
    );
    assert_eq!(snapshot(tree.path()), before);
}

fn template_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/common-harness")
}

fn index_entries() -> impl Iterator<Item = (&'static str, &'static str)> {
    INDEX.lines().map(|line| line.split_once('\t').unwrap())
}

fn indexed_paths() -> impl Iterator<Item = &'static str> {
    let mut previous = None;
    index_entries()
        .map(|(path, _)| path)
        .filter(move |&path| previous.replace(path) != Some(path))
}

fn template_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn collect(dir: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = format!("{prefix}{}", entry.file_name().to_str().unwrap());
            if entry.file_type().unwrap().is_dir() {
                collect(&entry.path(), &format!("{path}/"), files);
            } else {
                assert!(entry.file_type().unwrap().is_file(), "{path}");
                files.insert(path, fs::read(entry.path()).unwrap());
            }
        }
    }

    let mut files = BTreeMap::new();
    collect(root, "", &mut files);
    files
}

fn template_target() -> (TempDir, PathBuf) {
    let (tree, target) = fixture();
    for (path, bytes) in template_files(&template_root()) {
        write(&target, &path, bytes);
    }
    kit(&target);
    (tree, target)
}

fn check_kit_target(tree: &TempDir, target: &Path, managed: Vec<Value>) {
    check(
        tree,
        target,
        Some(SECOND),
        json!({
            "schema": "mir.init-plan@1", "case": "adopted", "reason": null,
            "git": host_git(tree), "route": "update", "channels": [
                {"channel": "project-agent-kit", "marker": KIT,
                 "revision": SECOND, "relation": "same"}
            ], "managed": managed, "attention": [], "conversion": {"state": "refused", "operations": [], "refusals": [{"code": "record", "detail": "format"}], "notes": []}
        }),
    );
}

#[test]
fn kit_digest_index_is_well_formed() {
    let mut previous = "";
    assert!(!INDEX.is_empty());
    for line in INDEX.lines() {
        let (path, hash) = line.split_once('\t').unwrap();
        assert!(line > previous, "{line}");
        assert!(Path::new(path).is_relative(), "{path}");
        assert!(!path.contains(['\\', ':']), "{path}");
        assert!(
            path.split('/').all(|part| !matches!(part, "" | "." | "..")),
            "{path}"
        );
        assert_eq!(hash.len(), 64, "{line}");
        assert!(
            hash.bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
            "{line}"
        );
        previous = line;
    }
}

#[test]
fn kit_digest_index_covers_current_templates() {
    let files = template_files(&template_root());
    assert!(indexed_paths().eq(files.keys().map(String::as_str)));
    for (path, bytes) in files {
        let hash = digest::sha256(&bytes);
        assert!(
            index_entries().any(|entry| entry == (path.as_str(), hash.as_str())),
            "{path}: {hash}"
        );
    }
}

#[test]
fn kit_digest_index_covers_the_converted_wrapper() {
    let bytes = include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh");
    let hash = digest::sha256(bytes);
    assert!(index_entries().any(|entry| entry == ("scripts/mir.sh", hash.as_str())));
}

#[test]
fn adopted_target_recognizes_every_current_kit_copy() {
    let (tree, target) = template_target();
    let managed = indexed_paths()
        .map(|path| json!({"path": path, "state": "shipped"}))
        .collect();
    check_kit_target(&tree, &target, managed);
}

#[test]
fn adopted_target_reports_changed_and_omits_missing_kit_paths() {
    let (tree, target) = template_target();
    let changed = "harness_a.toml";
    let directory = "scripts/mir.sh";
    let missing = "harness/project-hooks.json";
    let mut bytes = fs::read(target.join(changed)).unwrap();
    bytes[0] ^= 1;
    write(&target, changed, bytes);
    fs::remove_file(target.join(directory)).unwrap();
    fs::create_dir(target.join(directory)).unwrap();
    fs::remove_file(target.join(missing)).unwrap();

    let managed = indexed_paths()
        .filter(|path| *path != missing)
        .map(|path| {
            let state = if path == changed || path == directory {
                "changed"
            } else {
                "shipped"
            };
            json!({"path": path, "state": state})
        })
        .collect();
    check_kit_target(&tree, &target, managed);
}

#[test]
fn existing_target_recognizes_an_older_kit_copy() {
    let (_tree, target) = fixture();
    let path = "harness_a.toml";
    let current = fs::read_to_string(template_root().join(path)).unwrap();
    // Undo the archive exclusion added in ee83f86c to recover the older bytes.
    let older = current
        .strip_suffix(
            "glob_exclude = [\"docs/_archive/**\"]   # retired records stay out of the index\n",
        )
        .unwrap();
    let hash = digest::sha256(older.as_bytes());
    assert_ne!(hash, digest::sha256(current.as_bytes()));
    assert!(index_entries().any(|entry| entry == (path, hash.as_str())));
    write(&target, path, older);

    let actual = serde_json::to_value(plan(&target, None)).unwrap();
    assert_eq!(
        actual["managed"],
        json!([{"path": path, "state": "shipped"}])
    );
}

#[test]
fn existing_target_with_a_kit_copy_keeps_its_case() {
    let (tree, target) = fixture();
    let path = "harness_a.toml";
    write(&target, path, fs::read(template_root().join(path)).unwrap());
    check(
        &tree,
        &target,
        None,
        json!({
            "schema": "mir.init-plan@1", "case": "existing", "reason": null,
            "git": host_git(&tree), "route": "restructure", "channels": [],
            "managed": [{"path": path, "state": "shipped"}], "attention": [], "conversion": opt_in()
        }),
    );
}

#[cfg(unix)]
#[test]
fn managed_symlink_to_a_shipped_file_is_shipped() {
    let (tree, target) = fixture();
    let path = "harness_a.toml";
    let source = tree.path().join("copy");
    fs::copy(template_root().join(path), &source).unwrap();
    std::os::unix::fs::symlink(source, target.join(path)).unwrap();

    let actual = serde_json::to_value(plan(&target, None)).unwrap();
    assert_eq!(
        actual["managed"],
        json!([{"path": path, "state": "shipped"}])
    );
}

#[test]
fn adopted_non_kit_target_refuses_opt_in_that_would_duplicate_delivery() {
    let (tree, target) = fixture();
    write(&target, MANIFEST, "{}");
    let initial = serde_json::to_value(plan(&target, None)).unwrap();
    assert_eq!(initial["case"], "adopted");
    assert_eq!(
        initial["conversion"],
        opt_in_noted("receipt-missing", MANIFEST)
    );

    let path = ".codex/hooks.json";
    write(&target, path, r#"{"hooks":{"PostCompact":[]}}"#);
    let before = snapshot(tree.path());
    let duplicate = serde_json::to_value(plan(&target, None)).unwrap();
    assert_eq!(duplicate["case"], "adopted");
    assert_eq!(
        duplicate["conversion"],
        json!({
            "state": "refused", "operations": [], "notes": [],
            "refusals": [{"code": "duplicate-delivery", "path": path, "detail": "PostCompact"}]
        })
    );
    assert_eq!(snapshot(tree.path()), before);
}
