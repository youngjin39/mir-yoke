#[path = "../src/digest.rs"]
mod digest;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const INDEX: &str = include_str!("../data/guard-digests.tsv");
// The shipped guard and every helper any of its versions used.
const PATHS: &[&str] = &[
    ".claude/hooks/_lib/bootstrap-gate.sh",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    ".claude/hooks/_lib/tier_dispatch.sh",
    ".claude/hooks/lib/code-path-config.py",
    ".claude/hooks/pre-commit-verification.sh",
    ".claude/hooks/pre-tool-use.sh",
    ".claude/hooks/tdd-guard.sh",
];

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
fn guard_index_covers_every_history_version() {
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
    for &path in PATHS {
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
        "rows missing from data/guard-digests.tsv:\n{}",
        missing.join("\n")
    );
}

#[test]
fn guard_index_rows_are_sorted_unique_and_well_formed() {
    assert!(!INDEX.contains('\r'), "the index must use LF line endings");
    assert!(INDEX.ends_with('\n'), "the index must end with a newline");
    let mut previous: Option<(&str, &str)> = None;
    let mut paths = BTreeSet::new();
    for line in INDEX.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        assert_eq!(fields.len(), 2, "row must be path<TAB>sha256: {line:?}");
        let row = (fields[0], fields[1]);
        assert_eq!(row.1.len(), 64, "digest must be 64 characters: {line:?}");
        assert!(
            row.1
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "digest must be lowercase hex: {line:?}"
        );
        if let Some(previous) = previous {
            assert!(
                previous < row,
                "rows must be sorted by path then digest, without duplicates: {line:?}"
            );
        }
        previous = Some(row);
        paths.insert(row.0);
    }
    assert_eq!(
        paths,
        PATHS.iter().copied().collect::<BTreeSet<_>>(),
        "the index must cover exactly the guard and its helpers"
    );
}
