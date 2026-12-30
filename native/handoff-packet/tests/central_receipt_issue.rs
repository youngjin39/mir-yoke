use handoff_packet::central_receipt::{Issue, issue_with_console};
use handoff_packet::project_path::canonical;
use handoff_packet::user_runtime_install::sha256_bytes;
use serde_json::{Value, json};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir as symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const CENTRAL_SHA: &str = "43c323033ad43fc838580c7d18c9d869e8cc8c301ae4a9799bc41036016e2329";
const DECLARATION: &str = "harness/project-hooks.json";
const POLICY: &str = "harness/project-policy.json";
// A policy the plan accepts: the envelope requires `schema_version` 1.
const POLICY_BYTES: &str = "{\"schema_version\": 1}\n";
const POLICY_SHA: &str = "48e4ce397017e1389eff57a56b84e8a6f8d7eb58a94f893acaa49d55e7718176";
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const MANIFEST: &str = "config/bootstrap-adoption.json";
const CONSOLE: &str = "active/plugins/mir-lifecycle-hooks/bin/mir";
const CONSOLE_BYTES: &[u8] = b"#!/bin/sh\nexit 97\n";
const CONSOLE_SHA: &str = "d3b5f42d8a63f02454ce59ec36d72b0cb90e0f02df8b3f1793c6a7d85102542e";
const COMMIT: &str = "abcdef0123456789abcdef0123456789abcdef01";
const NEXT_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const PACKAGE: &str = "bc4a71180870f7945155fbb02f4b0a2e3faa2a62d6d31b7039013055ed19869a";

fn put(root: &Path, relative: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

struct Fixture {
    _temp: TempDir,
    base: PathBuf,
    project: PathBuf,
    home: PathBuf,
}

impl Fixture {
    /// A converted project: a Git root, the central declaration and an ignored `.mir`.
    fn converted() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = canonical(temp.path()).unwrap();
        let project = base.join("project");
        fs::create_dir_all(project.join(".git")).unwrap();
        put(&project, DECLARATION, CENTRAL);
        put(&project, ".gitignore", ".mir/\n");
        let home = base.join("capabilities");
        put(&home, CONSOLE, CONSOLE_BYTES);
        let fixture = Self {
            _temp: temp,
            base,
            project,
            home,
        };
        fixture.release(COMMIT);
        fixture
    }

    fn release(&self, commit: &str) {
        let active =
            json!({"commit": commit, "materialized_plugins": {"mir-lifecycle-hooks": PACKAGE}});
        put(&self.home, "active.json", active.to_string());
    }

    fn console(&self) -> PathBuf {
        self.home.join(CONSOLE)
    }

    fn put(&self, relative: &str, bytes: impl AsRef<[u8]>) {
        put(&self.project, relative, bytes);
    }

    fn issue(&self, runtime: Option<&str>, replace_orphan: bool) -> Issue {
        let console = self.console();
        issue_with_console(&self.project, runtime, replace_orphan, Some(&console)).unwrap()
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(self.project.join(RECEIPT)).unwrap()
    }

    fn receipt(&self) -> Value {
        serde_json::from_slice(&self.bytes()).unwrap()
    }

    fn mir_absent(&self) -> bool {
        fs::symlink_metadata(self.project.join(".mir")).is_err()
    }
}

#[test]
fn issue_on_converted() {
    let fixture = Fixture::converted();
    fixture.put(POLICY, POLICY_BYTES);
    assert_eq!(fixture.issue(None, false), Issue::Issued);
    let expected = format!(
        concat!(
            r#"{{"console":{{"executable":{console},"sha256":"{console_sha}"}},"#,
            r#""declaration":{{"path":"harness/project-hooks.json","sha256":"{central}"}},"#,
            r#""mode":"central_form","observed":{{}},"#,
            r#""plugin":{{"commit":"{commit}","package_sha256":"{package}"}},"#,
            r#""policy":{{"path":"harness/project-policy.json","sha256":"{policy}"}},"#,
            r#""project_root":{root},"schema_version":1,"status":"ready"}}"#,
            "\n"
        ),
        console = json!(fixture.console()),
        console_sha = CONSOLE_SHA,
        central = CENTRAL_SHA,
        commit = COMMIT,
        package = PACKAGE,
        policy = POLICY_SHA,
        root = json!(fixture.project),
    );
    assert_eq!(String::from_utf8(fixture.bytes()).unwrap(), expected);
    let names: Vec<_> = fs::read_dir(fixture.project.join(".mir"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["bootstrap-receipt.json"]);
}

#[test]
fn second_issue_keeps_bytes_and_mtime() {
    let fixture = Fixture::converted();
    assert_eq!(fixture.issue(Some("codex"), false), Issue::Issued);
    let path = fixture.project.join(RECEIPT);
    let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(946_684_800);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let before = fixture.bytes();
    assert_eq!(fixture.issue(Some("codex"), false), Issue::Unchanged);
    assert_eq!(fixture.issue(Some("codex"), true), Issue::Unchanged);
    assert_eq!(fixture.bytes(), before);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
}

#[test]
fn manifest_present_not_issued() {
    let fixture = Fixture::converted();
    fixture.put(
        MANIFEST,
        json!({"mir_yoke_source_commit": COMMIT}).to_string(),
    );
    for replace_orphan in [false, true] {
        assert_eq!(
            fixture.issue(None, replace_orphan),
            Issue::NotIssued("adoption-manifest")
        );
    }
    assert!(fixture.mir_absent());
}

#[test]
fn guard_excepted_not_issued() {
    let fixture = Fixture::converted();
    fixture.put(
        DECLARATION,
        r#"{"schema_version": 4, "delivery": "plugin", "jobs": "all", "except": ["pre-tool-use"]}"#,
    );
    assert_eq!(
        fixture.issue(None, true),
        Issue::NotIssued("guard-excepted")
    );
    assert!(fixture.mir_absent());
}

#[test]
fn not_converted_not_issued() {
    let fixture = Fixture::converted();
    // The plan still has to write the ignore rule.
    fs::remove_file(fixture.project.join(".gitignore")).unwrap();
    assert_eq!(fixture.issue(None, true), Issue::NotIssued("not-converted"));
    assert!(fixture.mir_absent());
}

#[test]
fn greenfield_receipt_kept() {
    let fixture = Fixture::converted();
    let greenfield = json!({
        "status": "ready",
        "cli": {"executable": "/opt/sample/bin/mir", "source_commit": COMMIT},
    })
    .to_string();
    fixture.put(RECEIPT, &greenfield);
    for replace_orphan in [false, true] {
        assert_eq!(
            fixture.issue(Some("codex"), replace_orphan),
            Issue::NotIssued("foreign-receipt")
        );
        assert_eq!(fixture.bytes(), greenfield.as_bytes());
    }
}

#[test]
fn orphaned_adoption_receipt_replaced_only_when_asked() {
    let fixture = Fixture::converted();
    let adoption = json!({
        "mode": "existing_repository_adoption",
        "status": "ready",
        "source": {"mir_yoke_commit": COMMIT},
    })
    .to_string();
    fixture.put(RECEIPT, &adoption);
    assert_eq!(
        fixture.issue(None, false),
        Issue::NotIssued("foreign-receipt")
    );
    assert_eq!(fixture.bytes(), adoption.as_bytes());
    assert_eq!(fixture.issue(None, true), Issue::Issued);
    let receipt = fixture.receipt();
    assert_eq!(receipt["mode"], "central_form");
    assert_eq!(receipt["project_root"], fixture.project.to_str().unwrap());
}

#[test]
fn other_root_receipt_reissued() {
    let other = Fixture::converted();
    assert_eq!(other.issue(Some("codex"), false), Issue::Issued);
    let fixture = Fixture::converted();
    // A central receipt committed from another checkout: its runtimes are not carried over.
    fixture.put(RECEIPT, other.bytes());
    assert_eq!(fixture.issue(None, false), Issue::Issued);
    let receipt = fixture.receipt();
    assert_eq!(receipt["project_root"], fixture.project.to_str().unwrap());
    assert_eq!(receipt["observed"], json!({}));

    // A receipt of any other mode that names another root is replaced as well.
    fixture.put(
        RECEIPT,
        json!({"mode": "sample", "project_root": other.project.to_str().unwrap()}).to_string(),
    );
    assert_eq!(fixture.issue(None, false), Issue::Issued);
    assert_eq!(fixture.receipt()["mode"], "central_form");
}

#[test]
fn linked_mir_not_issued() {
    let fixture = Fixture::converted();
    let elsewhere = fixture.base.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, fixture.project.join(".mir")).unwrap();
    assert_eq!(fixture.issue(None, true), Issue::NotIssued("linked-mir"));
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn no_console_records_nulls() {
    let fixture = Fixture::converted();
    let issued = issue_with_console(&fixture.project, Some("codex"), false, None).unwrap();
    assert_eq!(issued, Issue::Issued);
    let receipt = fixture.receipt();
    assert_eq!(receipt["plugin"], Value::Null);
    assert_eq!(receipt["console"], Value::Null);
    assert_eq!(receipt["observed"], json!({}));
    assert_eq!(receipt["status"], "ready");
}

#[test]
fn console_hashed_in_pieces() {
    let fixture = Fixture::converted();
    // Larger than three 64 KiB reads, ending inside a block.
    let console: Vec<u8> = (0..200_003u32).map(|n| (n % 251) as u8).collect();
    fs::write(fixture.console(), &console).unwrap();
    assert_eq!(fixture.issue(None, false), Issue::Issued);
    assert_eq!(
        fixture.receipt()["console"]["sha256"],
        sha256_bytes(&console).as_str()
    );

    // Past the size limit the console is not recorded; only its length is looked at.
    fs::File::options()
        .write(true)
        .open(fixture.console())
        .unwrap()
        .set_len(64 * 1024 * 1024 + 1)
        .unwrap();
    assert_eq!(fixture.issue(None, false), Issue::Issued);
    assert_eq!(fixture.receipt()["console"], Value::Null);
}

#[test]
fn absent_policy_records_null() {
    let fixture = Fixture::converted();
    assert_eq!(fixture.issue(None, false), Issue::Issued);
    let receipt = fixture.receipt();
    assert_eq!(receipt["policy"], Value::Null);
    assert_eq!(
        receipt["declaration"],
        json!({"path": DECLARATION, "sha256": CENTRAL_SHA})
    );

    fixture.put(POLICY, POLICY_BYTES);
    assert_eq!(fixture.issue(None, false), Issue::Issued);
    assert_eq!(
        fixture.receipt()["policy"],
        json!({"path": POLICY, "sha256": POLICY_SHA})
    );
}

#[test]
fn runtime_recorded_and_stale_observed_dropped() {
    let fixture = Fixture::converted();
    assert_eq!(fixture.issue(Some("claude-code"), false), Issue::Issued);
    assert_eq!(
        fixture.receipt()["observed"],
        json!({"claude-code": COMMIT})
    );
    assert_eq!(fixture.issue(Some("codex"), false), Issue::Issued);
    assert_eq!(
        fixture.receipt()["observed"],
        json!({"claude-code": COMMIT, "codex": COMMIT})
    );
    assert_eq!(fixture.issue(None, false), Issue::Unchanged);

    fixture.release(NEXT_COMMIT);
    assert_eq!(fixture.issue(Some("codex"), false), Issue::Issued);
    let receipt = fixture.receipt();
    assert_eq!(receipt["observed"], json!({"codex": NEXT_COMMIT}));
    assert_eq!(receipt["plugin"]["commit"], NEXT_COMMIT);
}

#[test]
fn worktree_git_file_plans_converted() {
    let fixture = Fixture::converted();
    fs::remove_dir(fixture.project.join(".git")).unwrap();
    fixture.put(
        ".git",
        "gitdir: /srv/sample/repository/.git/worktrees/project\n",
    );
    assert_eq!(fixture.issue(Some("codex"), false), Issue::Issued);
    let receipt = fixture.receipt();
    assert_eq!(receipt["project_root"], fixture.project.to_str().unwrap());
    assert_eq!(receipt["observed"], json!({"codex": COMMIT}));
}
