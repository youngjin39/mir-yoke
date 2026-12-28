#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::init_plan::plan_conversion;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const INDEX: &str = include_str!("../data/adoption-hook-digests.tsv");
const SCRIPTS: &[&str] = &[
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
    ".claude/hooks/mir-stop.sh",
    ".claude/hooks/stop-failure-audit.sh",
    ".claude/hooks/user-prompt-submit.sh",
    ".claude/hooks/session-end.sh",
    ".claude/hooks/post-edit-check.sh",
    ".claude/hooks/post-edit-self-ingest.sh",
];
// A public commit whose prompt-submit copy is older than every release tag that carries the job.
const OLD_PROMPT_COMMIT: &str = "e644b48369608ffb879c14f8ca21b2dadc4357fe";
const OLD_PROMPT_DIGEST: &str = "2fb537924e19a34aae39a92db1be65945b142752fd990bed25792224d25d01d7";
const PROMPT: &str = ".claude/hooks/user-prompt-submit.sh";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// Any git failure, including a missing git or a checkout without history, fails the test.
fn git(args: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository())
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("git {args:?} could not start: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap()
}

#[test]
fn adoption_index_covers_every_main_history_version() {
    assert_eq!(
        text(git(&["rev-parse", "--is-shallow-repository"])).trim(),
        "false",
        "the history check needs a full clone"
    );
    let rows: BTreeSet<_> = INDEX
        .lines()
        .map(|line| line.split_once('\t').unwrap())
        .collect();
    let mut missing = BTreeSet::new();
    for &path in SCRIPTS {
        let mut versions = 0;
        let commits = text(git(&[
            "log",
            "--full-history",
            "--format=%H",
            "HEAD",
            "--",
            path,
        ]));
        for commit in commits.lines() {
            // An empty listing means the commit removed the path; a git failure panics above.
            if git(&["ls-tree", commit, "--", path]).is_empty() {
                continue;
            }
            let bytes = git(&["cat-file", "blob", &format!("{commit}:{path}")]);
            let digest = digest::sha256(&bytes);
            versions += 1;
            if !rows.contains(&(path, digest.as_str())) {
                missing.insert(format!("{path}\t{digest}"));
            }
        }
        assert!(versions > 0, "no history version of {path}");
    }
    let missing: Vec<_> = missing.into_iter().collect();
    assert!(
        missing.is_empty(),
        "rows missing from data/adoption-hook-digests.tsv:\n{}",
        missing.join("\n")
    );
}

#[test]
fn old_public_prompt_submit_copy_is_shipped() {
    let bytes = git(&["cat-file", "blob", &format!("{OLD_PROMPT_COMMIT}:{PROMPT}")]);
    let digest = digest::sha256(&bytes);
    assert_eq!(digest, OLD_PROMPT_DIGEST);
    let archive = repository().join("docs/_archive/before-mir-central");
    let current = fs::read(archive.join(PROMPT)).unwrap();
    assert_ne!(
        digest::sha256(&current),
        digest,
        "the copy must be older than the last shipped version"
    );

    let tree = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    let script = target.join(PROMPT);
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(&script, &bytes).unwrap();

    let conversion = plan_conversion(&target).unwrap();
    let operations: Vec<_> = conversion
        .operations
        .iter()
        .map(|op| (op.op, op.path))
        .collect();
    assert_eq!(
        operations,
        [
            ("mkdir", "harness"),
            ("write", "harness/project-hooks.json"),
            ("write", ".gitignore"),
            ("delete", PROMPT),
            ("prune", ".claude/hooks"),
        ]
    );
    let delete = conversion
        .operations
        .iter()
        .find(|op| op.op == "delete")
        .unwrap();
    assert_eq!(delete.sha256.as_deref(), Some(OLD_PROMPT_DIGEST));
    assert!(
        conversion
            .refusals
            .iter()
            .all(|refusal| refusal.code != "copy-changed")
    );
    assert!(conversion.refusals.is_empty());
    assert_eq!(conversion.state, "convertible");
}
