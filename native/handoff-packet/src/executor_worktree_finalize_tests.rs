use super::{account_worktree::*, account_worktree_fixture::*, *};
use crate::{
    executor_dispatch::DispatchOutcome,
    executor_finalize::{self, FinalizeLock, FinalizeOptions, FinalizeStep, Reviewer},
    executor_review::{ReviewEvidence, render_reviewer},
    executor_verifier::{ACCOUNT_VERIFIER_GROUP_STILL_PRESENT, account_verifier_tests::Fixture},
};
use std::{
    cell::Cell,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    time::Duration,
};

fn outcome(status: &str, reason: Option<&str>) -> DispatchOutcome {
    DispatchOutcome {
        status: status.into(),
        attempts: 1,
        fell_back: false,
        blocked_reason: reason.map(str::to_owned),
        worktree: None,
        tokens_used: vec![],
        model_id: None,
        mcp_protocol: None,
        stdout: String::new(),
        exit_code: Some(0),
        stderr: String::new(),
    }
}

fn verdict(passed: bool) -> ReviewEvidence {
    ReviewEvidence {
        passed,
        reason: if passed {
            "approved"
        } else {
            "fixture-rejected"
        }
        .into(),
        content: "fixture review".into(),
        provider: "fixture".into(),
    }
}

fn evidence_bytes(root: &Path, name: &str) -> Vec<u8> {
    fs::read(root.join(name)).unwrap()
}

fn seed_evidence(tree: &Path) {
    for (name, data) in [
        ("status.json", r#"{ "status": "completed" }"#),
        ("result.json", r#"{ "reason": "provider result" }"#),
        (
            "events.jsonl",
            "{\"event\":\"start\"}\n\n{\"event\":\"end\"}\n",
        ),
        ("dispatch-events.jsonl", "{\"event\":\"dispatch\"}\n"),
    ] {
        fs::write(tree.join(".mir-dispatch").join(name), data).unwrap();
    }
}

#[test]
fn account_finalize_matches_legacy_terminal_results() {
    let oracle: Value =
        serde_json::from_str(include_str!("../tests/fixtures/executor_finalize.json")).unwrap();
    let verifier = Fixture::new();
    verifier.compile(
        "ok",
        "#include <unistd.h>\nint main(void) { return access(\"pkg/a.py\", F_OK) != 0; }",
    );
    verifier.compile("fail", "int main(void) { return 1; }");
    compare_legacy_merge_tails(&oracle, &verifier);
    let config = json!({"verifiers":{"ok":[verifier.path("ok")],"fail":[verifier.path("fail")]}});
    for name in [
        "preserved",
        "preserved-no-reason",
        "preserved-empty-reason",
        "empty-diff",
        "denied-harness",
        "secret",
        "out-of-allowlist",
        "missing-verifiers",
        "unknown-verifier",
        "verification-failed",
        "review-missing",
        "review-rejected",
        "lock-timeout",
        "main-moved",
        "dispatch-moved",
        "dispatch-dirty",
        "lock-before-drift",
        "main-before-dispatch",
        "dispatch-before-dirty",
    ] {
        let fixture_name = match name {
            "lock-before-drift" => "lock-timeout",
            "main-before-dispatch" => "main-moved",
            "dispatch-before-dirty" => "dispatch-moved",
            _ => name,
        };
        let case = oracle["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == fixture_name)
            .unwrap_or(&Value::Null);
        let mut results = Vec::new();
        for account in [false, true] {
            let seed = Seed::new();
            let root = &seed.root;
            fs::create_dir_all(root.join("config")).unwrap();
            write_new(
                root.join("config/mir-executor.local.json"),
                config.to_string(),
            );
            if name == "secret" {
                write_new(root.join(".gitignore"), b".mir/\n");
                seed.git(&["add", ".gitignore"]);
                seed.git(&["commit", "-qm", "ignore dispatch policy"]);
                fs::create_dir_all(root.join(".mir")).unwrap();
                write_new(
                    root.join(".mir/repo-profile.toml"),
                    b"[boundaries]\nsecrets = ['pkg/a.py']\n",
                );
            }
            let mut options = FinalizeOptions {
                finalize_lock_timeout: Duration::ZERO,
                ..Default::default()
            };
            options.gate.allowlist = vec!["pkg/".into()];
            options.gate.verification_commands = match name {
                "missing-verifiers" => vec![],
                "verification-failed" => vec!["fail".into()],
                // A reason from the path gate must win over an unknown verifier.
                "unknown-verifier" | "empty-diff" | "denied-harness" | "secret"
                | "out-of-allowlist" => vec!["missing".into()],
                _ => vec!["ok".into()],
            };
            options.require_review = Some(matches!(name, "review-missing" | "verification-failed"));
            let attempt = match name {
                "preserved" => outcome("blocked", Some("fixture-blocked")),
                "preserved-no-reason" => outcome("failed", None),
                "preserved-empty-reason" => outcome("failed", Some("")),
                _ => outcome("completed", None),
            };
            let base = seed.git(&["rev-parse", "HEAD"]);
            let (checked, legacy) = if account {
                (
                    Some(create_account_dispatch_worktree(root, ID, BRIEF).unwrap()),
                    None,
                )
            } else {
                (
                    None,
                    Some(
                        create_dispatch_worktree(root, ID, &base, BRIEF, Some(seed.temp.path()))
                            .unwrap(),
                    ),
                )
            };
            let tree = checked
                .as_ref()
                .map(|w| &w.path)
                .or_else(|| legacy.as_ref().map(|w| &w.path))
                .unwrap();
            seed_evidence(tree);
            let changed = match name {
                "empty-diff" => None,
                "denied-harness" => Some("docs/blocked"),
                "out-of-allowlist" => Some("outside"),
                _ => Some("pkg/a.py"),
            };
            if let Some(change) = changed {
                fs::create_dir_all(tree.join(change).parent().unwrap()).unwrap();
                write_new(tree.join(change), b"provider edit\n");
            }
            let reviewer_ran = Cell::new(false);
            let mut reviewer = |wt: &DispatchWorktree, paths: &[String]| {
                reviewer_ran.set(true);
                assert_eq!(wt.path, *tree);
                assert_eq!(wt.main_repo_root, *root);
                assert_eq!(wt.base_commit, base);
                assert_eq!(wt.dispatch_id, ID);
                assert_eq!(paths, ["pkg/a.py"]);
                if account {
                    assert!(!seed.scratch().join("verify").exists());
                    assert!(!root.join(".git/worktrees/verify").exists());
                }
                if matches!(
                    name,
                    "main-moved" | "main-before-dispatch" | "lock-before-drift"
                ) {
                    seed.git(&["commit", "--allow-empty", "-qm", "main drift"]);
                }
                if matches!(
                    name,
                    "dispatch-moved" | "main-before-dispatch" | "dispatch-before-dirty"
                ) {
                    git(
                        &DispatchPath::root(tree).unwrap(),
                        &[
                            OsStr::new("commit"),
                            OsStr::new("--allow-empty"),
                            OsStr::new("-qm"),
                            OsStr::new("dispatch drift"),
                        ],
                        true,
                    )
                    .unwrap();
                }
                if matches!(name, "dispatch-dirty" | "dispatch-before-dirty") {
                    write_new(tree.join("dirty"), b"post-review dirt\n");
                }
                Ok(verdict(name != "review-rejected"))
            };
            let uses_reviewer = case.get("review").is_some()
                || case.get("drift").is_some()
                || matches!(
                    name,
                    "lock-timeout" | "lock-before-drift" | "verification-failed"
                );
            let review = uses_reviewer.then_some(&mut reviewer as &mut Reviewer<'_>);
            let _lock = (case["lock"] == true
                || matches!(name, "review-missing" | "review-rejected"))
            .then(|| {
                FinalizeLock::acquire(root, Duration::ZERO)
                    .unwrap()
                    .unwrap()
            });
            let result = if let Some(checked) = &checked {
                let held = recheck_account_worktree(root, checked).unwrap();
                finalize_account_dispatch(
                    &held,
                    root,
                    ID,
                    &attempt,
                    &options,
                    &LocalConfig::parse(&config.to_string()).unwrap(),
                    &verifier.home,
                    super::account_worktree_tests::attempt_groups(&held),
                    review,
                )
                .unwrap()
            } else {
                executor_finalize::finalize_dispatch(
                    legacy.as_ref().unwrap(),
                    &attempt,
                    &options,
                    review,
                    None,
                )
                .unwrap()
            };
            assert_eq!(
                reviewer_ran.get(),
                uses_reviewer && name != "verification-failed",
                "{name}"
            );
            if case.get("expected").is_some() {
                assert_eq!(result.to_value(), case["expected"]["result"], "{name}");
            }
            assert!(tree.join(".git").is_file(), "{name}");
            if account {
                assert!(seed.scratch().is_dir() && seed.admin().is_dir(), "{name}");
            }
            let dispatch = seed.git(&["rev-parse", BRANCH]);
            assert_eq!(
                dispatch == base,
                attempt.status != "completed" || name == "empty-diff",
                "{name}"
            );
            let destination = root.join("tasks/dispatch").join(ID);
            let evidence = snapshot(&destination);
            assert_eq!(
                evidence.len(),
                5 + usize::from(reviewer_ran.get()),
                "{name}"
            );
            results.push((result, evidence));
        }
        // Static seeds contain no generated time, path or duration fields.
        assert_eq!(results[0], results[1], "{name}");
    }
}

#[test]
fn account_finalize_persists_before_cleanup() {
    let verifier = Fixture::new();
    verifier.compile("ok", "int main(void) { return 0; }");
    check_success_cleanup(&verifier);
    for name in [
        "negative",
        "late-error",
        "late-lock-timeout",
        "late-recheck",
        "provider-review",
        "poisoned",
        "wrong-attempt",
        "uncertain-verifier",
        "verify-timeout-policy",
        "lock-timeout-policy",
        "unsafe-destination",
        "persist-error",
        "review-error",
        "unsafe-lock",
        "artifact-relocation",
        "harness-lift",
        "unsupported-option",
        "scratch-root",
        "source-env",
        "mismatched-id",
        "wrong-root",
    ] {
        let seed = Seed::new();
        let root = &seed.root;
        let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(root, &handle).unwrap();
        let wrong_seed = (name == "wrong-attempt").then(Seed::new);
        let wrong_handle = wrong_seed
            .as_ref()
            .map(|seed| create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap());
        let wrong_held = wrong_seed
            .as_ref()
            .zip(wrong_handle.as_ref())
            .map(|(seed, h)| recheck_account_worktree(&seed.root, h).unwrap());
        let mut groups =
            super::account_worktree_tests::attempt_groups(wrong_held.as_ref().unwrap_or(&held));
        if name == "poisoned" {
            use crate::{
                account_executor::DispatchGateError, executor_verifier::AccountVerifierError,
            };
            groups.record_verifier(&Err(AccountVerifierError::AfterSpawn(
                DispatchGateError::Scope,
            )));
        }
        let mut policy = json!({"verifiers":{"ok":[verifier.path("ok")]}});
        if name == "lock-timeout-policy" {
            policy["timeout_seconds_range"] = json!([1, 2]);
        }
        let config = LocalConfig::parse(&policy.to_string()).unwrap();
        let mut options = FinalizeOptions {
            finalize_lock_timeout: Duration::ZERO,
            ..Default::default()
        };
        options.gate.verification_commands = vec!["ok".into()];
        options.gate.allowlist = vec!["tracked-edit".into()];
        if matches!(name, "poisoned" | "verify-timeout-policy") {
            options.gate.verify_timeout = Some(json!(0));
        }
        let provider = handle.path.join(".mir-dispatch/reviewer.json");
        let provider_bytes = b"{\"source\": \"provider\"}\n";
        write_new(&provider, provider_bytes);
        write_new(handle.path.join("tracked-edit"), b"provider edit");
        write_new(handle.scratch.join("canary"), b"keep");
        let destination = root.join("tasks/dispatch").join(ID);
        let lock = root.join(".mir/dispatch-finalize.lock");
        let external = seed.temp.path().join("evidence-canary");
        match name {
            "artifact-relocation" => {
                fs::create_dir(&external).unwrap();
                write_new(external.join("canary"), b"keep");
                options.artifacts_root = Some(external.clone());
            }
            "harness-lift" => options.gate.allow_harness_self_modify = true,
            "unsupported-option" => options.gate.source_commit = Some(handle.base_commit.clone()),
            "scratch-root" => options.gate.scratch_root = external.clone(),
            "source-env" => {
                options
                    .gate
                    .source_env
                    .insert("SOURCE".into(), "override".into());
            }
            "unsafe-destination" => {
                fs::create_dir_all(destination.parent().unwrap()).unwrap();
                fs::create_dir(&external).unwrap();
                write_new(external.join("canary"), b"keep");
                symlink(&external, &destination).unwrap();
            }
            "persist-error" => {
                fs::write(handle.path.join(".mir-dispatch/status.json"), b"not JSON").unwrap()
            }
            "unsafe-lock" => symlink(&external, &lock).unwrap(),
            _ => {}
        }
        let tree_before = snapshot(&handle.path);
        let scratch_before = snapshot(&handle.scratch);
        let branch_before = seed.git(&["rev-parse", BRANCH]);
        let attempt = outcome(
            if matches!(
                name,
                "provider-review"
                    | "poisoned"
                    | "verify-timeout-policy"
                    | "lock-timeout-policy"
                    | "persist-error"
                    | "unsafe-destination"
            ) {
                "failed"
            } else {
                "completed"
            },
            None,
        );
        let review_ran = Cell::new(false);
        let mut review = |_: &DispatchWorktree, _: &[String]| {
            review_ran.set(true);
            if name == "review-error" {
                return Err(executor_finalize::Error::Invalid("review offline".into()));
            }
            Ok(verdict(name != "negative"))
        };
        let callback = callback_was_expected(name).then_some(&mut review as &mut Reviewer<'_>);
        let _holder = (name == "late-lock-timeout").then(|| {
            FinalizeLock::acquire(root, Duration::ZERO)
                .unwrap()
                .unwrap()
        });
        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(name == "uncertain-verifier");
        let observe = |step| {
            if step == AccountFinalizeStep::ReviewerWritten {
                fs::write(&provider, b"{\"tampered\":true}\n").unwrap();
                if name == "late-error" {
                    fs::create_dir(&lock).unwrap();
                } else if name == "late-recheck" {
                    write_new(handle.path.join("late-dirt"), b"post-review edit");
                }
            }
        };
        let result = finalize_account_dispatch_with(
            &held,
            if name == "wrong-root" {
                seed.temp.path()
            } else {
                root
            },
            if name == "mismatched-id" { "other" } else { ID },
            &attempt,
            &options,
            &config,
            &verifier.home,
            groups,
            callback,
            AccountFinalizeSeams {
                observe: Some(&observe),
                merge: None,
            },
        )
        .unwrap();
        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(false);
        {
            let expected = match name {
                "negative" => "fixture-rejected",
                "late-lock-timeout" => "finalize-lock-timeout",
                "late-recheck" => "dispatch-dirty",
                "provider-review" => "failed",
                "poisoned" | "wrong-attempt" | "uncertain-verifier" => "group-unconfirmed",
                "review-error" => "error:review offline",
                "verify-timeout-policy" | "lock-timeout-policy" => {
                    "error:timeout must be finite and positive"
                }
                _ => "error:",
            };
            assert!(result.reason.starts_with(expected), "{name}: {result:?}");
            if expected != "error:" {
                assert_eq!(result.reason, expected, "{name}");
            }
            assert_eq!(
                result.action,
                if name == "provider-review" {
                    "preserved"
                } else {
                    "blocked"
                },
                "{name}"
            );
            assert!(result.merged_files.is_empty(), "{name}");
        }
        assert_eq!(review_ran.get(), callback_was_expected(name), "{name}");
        assert!(
            handle.path.join(".git").is_file() && seed.admin().is_dir() && handle.scratch.is_dir(),
            "{name}"
        );
        assert_eq!(evidence_bytes(&handle.scratch, "canary"), b"keep");
        match name {
            "negative" | "late-error" | "late-lock-timeout" | "late-recheck" => {
                let expected = render_evidence(
                    Path::new("reviewer.json"),
                    &render_reviewer(&verdict(name != "negative")).unwrap(),
                )
                .unwrap();
                assert_eq!(
                    evidence_bytes(&destination, "reviewer.json"),
                    expected.as_bytes(),
                    "{name}"
                );
                assert_ne!(
                    evidence_bytes(&handle.path.join(".mir-dispatch"), "reviewer.json"),
                    expected.as_bytes(),
                    "{name}"
                );
            }
            "provider-review"
            | "review-error"
            | "unsafe-lock"
            | "persist-error"
            | "verify-timeout-policy"
            | "lock-timeout-policy" => assert_eq!(
                evidence_bytes(&destination, "reviewer.json"),
                provider_bytes,
                "{name}"
            ),
            "unsafe-destination" | "artifact-relocation" => {
                assert_eq!(
                    snapshot(&external),
                    vec![("canary".into(), b"fkeep".to_vec())]
                );
                if name == "artifact-relocation" {
                    assert!(!destination.exists());
                }
            }
            _ => assert!(!destination.exists(), "{name}"),
        }
        if matches!(
            name,
            "poisoned"
                | "wrong-attempt"
                | "verify-timeout-policy"
                | "lock-timeout-policy"
                | "provider-review"
                | "harness-lift"
                | "scratch-root"
                | "source-env"
                | "unsupported-option"
                | "mismatched-id"
                | "wrong-root"
                | "artifact-relocation"
        ) {
            assert_eq!(snapshot(&handle.path), tree_before, "{name}");
            assert_eq!(snapshot(&handle.scratch), scratch_before, "{name}");
            assert_eq!(seed.git(&["rev-parse", BRANCH]), branch_before, "{name}");
            assert!(!lock.exists(), "{name}");
        }
        if name == "uncertain-verifier" {
            assert!(handle.scratch.join("verify/.git").is_file());
            let source = seed.git(&["rev-parse", BRANCH]);
            assert_eq!(
                seed.git_text(Some(&handle.path), &["rev-parse", "HEAD"]),
                source
            );
            assert_eq!(
                seed.git(&["rev-parse", &format!("{source}^")]),
                branch_before
            );
            assert_eq!(
                seed.git(&["show", &format!("{source}:tracked-edit")]),
                "provider edit"
            );
            assert_eq!(
                fs::read_to_string(root.join(".git/worktrees/verify/HEAD"))
                    .unwrap()
                    .trim(),
                source
            );
            assert_eq!(
                fs::read_to_string(seed.admin().join("HEAD"))
                    .unwrap()
                    .trim(),
                format!("ref: refs/heads/{BRANCH}")
            );
            assert!(!lock.exists());
        }
        if name == "mismatched-id" {
            assert!(!root.join("tasks/dispatch/other").exists());
        }
        if name == "wrong-root" {
            assert!(!seed.temp.path().join("tasks/dispatch").exists());
        }
    }
}

fn callback_was_expected(name: &str) -> bool {
    matches!(
        name,
        "negative" | "late-error" | "late-lock-timeout" | "late-recheck" | "review-error"
    )
}

fn write_fixture(root: &Path, path: &str, content: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn add_sibling(seed: &Seed, name: &str) -> PathBuf {
    let tree = seed.temp.path().join(name);
    seed.git(&[
        "worktree",
        "add",
        "--detach",
        tree.to_str().unwrap(),
        "HEAD",
    ]);
    tree
}

fn compare_legacy_merge_tails(oracle: &Value, verifier: &Fixture) {
    let config = json!({"verifiers":{"ok":[verifier.path("ok")]},"require_review":true});
    for name in [
        "reviewed-empty",
        "merged",
        "main-unstaged",
        "main-staged",
        "untracked-collision",
        "ignored-collision",
        "parent-collision",
        "deletion-rename-literal",
        "unrelated-wip",
        "partial-merge-error",
        "rollback-restore-failed",
        "rollback-skipped",
        "persist-failed",
        "reviewed-persist-failed",
        "review-missing",
        "review-false-override",
    ] {
        let fixture_name = match name {
            "review-false-override" => "merged",
            "reviewed-persist-failed" => "reviewed-empty",
            _ => name,
        };
        let case = oracle["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == fixture_name)
            .unwrap();
        let mut results = Vec::new();
        for account in [false, true] {
            let seed = Seed::new();
            let root = &seed.root;
            write_fixture(root, ".gitignore", "*.ignored\n");
            for (path, content) in oracle["files"].as_object().unwrap() {
                write_fixture(root, path, content.as_str().unwrap());
            }
            seed.git(&["add", "."]);
            seed.git(&["commit", "-qm", "merge fixtures"]);
            let base = seed.git(&["rev-parse", "HEAD"]);
            let mut policy = config.clone();
            policy["require_review"] =
                json!(matches!(name, "review-missing" | "review-false-override"));
            write_fixture(root, "config/mir-executor.local.json", policy.to_string());
            let (checked, legacy) = if account {
                (
                    Some(create_account_dispatch_worktree(root, ID, BRIEF).unwrap()),
                    None,
                )
            } else {
                (
                    None,
                    Some(
                        create_dispatch_worktree(root, ID, &base, BRIEF, Some(seed.temp.path()))
                            .unwrap(),
                    ),
                )
            };
            let tree = checked
                .as_ref()
                .map(|w| &w.path)
                .or_else(|| legacy.as_ref().map(|w| &w.path))
                .unwrap();
            let stale = add_sibling(&seed, "stale-sibling");
            fs::remove_dir_all(stale).unwrap();
            let stale_admin = root.join(".git/worktrees/stale-sibling");
            let stale_before = snapshot(&stale_admin);
            assert!(!stale_before.is_empty());
            let live = add_sibling(&seed, "live-sibling");
            let live_admin = root.join(".git/worktrees/live-sibling");
            let live_before = (snapshot(&live), snapshot(&live_admin));

            seed_evidence(tree);
            let inject = case["inject"].as_str().unwrap_or("");
            if case["empty"] != true {
                write_fixture(tree, "pkg/a.py", "a = 2\n");
            }
            if matches!(inject, "merge" | "restore" | "rollback") {
                write_fixture(tree, "pkg/new.py", "new = 2\n");
            }
            if inject == "rollback" {
                // Fail before the next entry, after both legacy fixture paths were applied.
                write_fixture(tree, "pkg/z.py", "z = 2\n");
            }
            if matches!(name, "persist-failed" | "reviewed-persist-failed") {
                write_fixture(tree, ".mir-dispatch/status.json", "invalid JSON");
            }
            if case["paths"] == true {
                fs::remove_file(tree.join("pkg/delete.py")).unwrap();
                fs::rename(
                    tree.join("pkg/rename-old.py"),
                    tree.join("pkg/rename-new.py"),
                )
                .unwrap();
                write_fixture(tree, "pkg/[ab].py", "literal changed\n");
                fs::set_permissions(
                    tree.join("pkg/rename-new.py"),
                    fs::Permissions::from_mode(0o755),
                )
                .unwrap();
            }
            match case["collision"].as_str() {
                Some("staged" | "unstaged") => {
                    write_fixture(root, "pkg/a.py", "main wip\n");
                    if case["collision"] == "staged" {
                        seed.git(&["add", "pkg/a.py"]);
                    }
                }
                Some(collision) => {
                    let (source, target) = match collision {
                        "ignored" => ("pkg/new.ignored", "pkg/new.ignored"),
                        "untracked" => ("pkg/new.py", "pkg/new.py"),
                        "parent" => ("pkg/parent/new.py", "pkg/parent"),
                        _ => panic!("{collision}"),
                    };
                    write_fixture(tree, source, "dispatch new\n");
                    write_fixture(root, target, "main collision\n");
                    if collision == "ignored" {
                        git(
                            &DispatchPath::root(tree).unwrap(),
                            &[OsStr::new("add"), OsStr::new("-f"), OsStr::new(source)],
                            true,
                        )
                        .unwrap();
                        git(
                            &DispatchPath::root(tree).unwrap(),
                            &["commit", "-qm", "force-added fixture"].map(OsStr::new),
                            true,
                        )
                        .unwrap();
                    }
                }
                None => {}
            }
            if case["wip"] == true {
                write_fixture(root, "wip/staged.txt", "staged wip\n");
                seed.git(&["add", "wip/staged.txt"]);
                for (path, content) in [
                    ("wip/unstaged.txt", "unstaged wip\n"),
                    ("wip/untracked.txt", "untracked wip\n"),
                    ("wip/cache.ignored", "ignored wip\n"),
                ] {
                    write_fixture(root, path, content);
                }
            }
            let mut options = FinalizeOptions {
                finalize_lock_timeout: Duration::ZERO,
                require_review: (name == "review-false-override").then_some(false),
                ..Default::default()
            };
            options.gate.allowlist = vec!["pkg/".into()];
            options.gate.verification_commands = vec!["ok".into()];
            options.gate.expect_changes = case["expect_changes"].as_bool().unwrap_or(true);
            let attempt = outcome("completed", None);
            let mut merge = |phase, path: &str| {
                if phase == MergePhase::BeforeEntry {
                    inject_merge_failure(&seed, inject, path)?;
                }
                Ok(())
            };
            let result = if let Some(checked) = &checked {
                let held = recheck_account_worktree(root, checked).unwrap();
                let config = LocalConfig::parse(&policy.to_string()).unwrap();
                let groups = super::account_worktree_tests::attempt_groups(&held);
                if inject.is_empty() {
                    finalize_account_dispatch(
                        &held,
                        root,
                        ID,
                        &attempt,
                        &options,
                        &config,
                        &verifier.home,
                        groups,
                        None,
                    )
                } else {
                    finalize_account_dispatch_with(
                        &held,
                        root,
                        ID,
                        &attempt,
                        &options,
                        &config,
                        &verifier.home,
                        groups,
                        None,
                        AccountFinalizeSeams {
                            merge: Some(&mut merge),
                            ..Default::default()
                        },
                    )
                }
                .unwrap()
            } else {
                let observe = &mut |step, _: &DispatchWorktree| match step {
                    FinalizeStep::BeforeMerge
                        if matches!(inject, "merge" | "restore" | "rollback") =>
                    {
                        write_fixture(
                            root,
                            "pkg/a.py",
                            if inject == "rollback" {
                                "a = 2\n"
                            } else {
                                "partial merge\n"
                            },
                        );
                        write_fixture(root, "pkg/new.py", "new = 2\n");
                        seed.git(&["add", "pkg/a.py", "pkg/new.py"]);
                        Err(executor_finalize::Error::Invalid("boom".into()))
                    }
                    FinalizeStep::BeforeRestore(path)
                        if inject == "restore" && path == "pkg/a.py" =>
                    {
                        Err(executor_finalize::Error::Invalid("restore refused".into()))
                    }
                    FinalizeStep::BeforeRollback if inject == "rollback" => {
                        Err(executor_finalize::Error::Invalid("rollback refused".into()))
                    }
                    _ => Ok(()),
                };
                executor_finalize::finalize_dispatch_with_observer(
                    legacy.as_ref().unwrap(),
                    &attempt,
                    &options,
                    None,
                    None,
                    observe,
                )
                .unwrap()
            };
            let cleaned = matches!(result.action.as_str(), "merged" | "reviewed");
            assert_eq!(tree.exists(), !cleaned, "{name}");
            assert_eq!(
                seed.git(&["branch", "--list", BRANCH]).is_empty(),
                cleaned,
                "{name}"
            );
            if account {
                assert_eq!(seed.admin().exists(), !cleaned, "{name}");
                assert_eq!(seed.scratch().exists(), !cleaned, "{name}");
            }
            assert_eq!(
                (snapshot(&live), snapshot(&live_admin)),
                live_before,
                "{name}"
            );
            if !cleaned || account {
                assert_eq!(snapshot(&stale_admin), stale_before, "{name}");
            } else {
                assert!(
                    !stale_admin.exists(),
                    "{name}: only legacy prunes stale registrations"
                );
            }
            assert_eq!(seed.git(&["rev-parse", "HEAD"]), base, "{name}");
            let comparable = if matches!(inject, "restore" | "rollback") {
                assert_eq!(result.action, case["expected"]["result"]["action"]);
                assert_eq!(
                    json!(result.merged_files),
                    case["expected"]["result"]["merged_files"]
                );
                json!({"action":result.action,"merged_files":result.merged_files})
            } else {
                let comparable = result.to_value();
                if matches!(name, "persist-failed" | "reviewed-persist-failed") {
                    let (action, prefix) = if case["empty"] == true {
                        ("reviewed-but-cleanup-failed", "post-review-error:")
                    } else {
                        ("merged-but-cleanup-failed", "post-merge-error:")
                    };
                    assert!(result.reason.starts_with(prefix), "{name}: {result:?}");
                    assert_eq!(result.action, action);
                    assert_eq!(
                        comparable["merged_files"],
                        case["expected"]["result"]["merged_files"]
                    );
                } else {
                    assert_eq!(comparable, case["expected"]["result"], "{name}");
                }
                comparable
            };
            let executable = root.join("pkg/rename-new.py");
            if case["paths"] == true {
                assert_eq!(
                    fs::metadata(&executable).unwrap().permissions().mode() & 0o777,
                    0o755
                );
                assert!(!root.join("pkg/delete.py").exists());
                assert!(!root.join("pkg/rename-old.py").exists());
            }
            results.push((
                comparable,
                snapshot(&root.join("tasks/dispatch").join(ID)),
                seed.git(&["ls-files", "--stage"]),
                working_snapshot(&root.join("pkg")),
                working_snapshot(&root.join("wip")),
            ));
        }
        assert_eq!(results[0], results[1], "{name}");
    }
}

fn working_snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>, u32)> {
    snapshot(root)
        .into_iter()
        .map(|(path, bytes)| {
            let mode = fs::symlink_metadata(root.join(&path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            (path, bytes, mode)
        })
        .collect()
}

fn inject_merge_failure(
    seed: &Seed,
    injection: &str,
    path: &str,
) -> std::result::Result<(), AccountWorktreeFailure> {
    match (injection, path) {
        ("merge", "pkg/new.py") => {}
        ("restore", "pkg/new.py") => {
            seed.git(&["reset", "--", "pkg/a.py"]);
            write_fixture(&seed.root, "pkg/a.py", "partial merge\n");
        }
        ("rollback", "pkg/z.py") => {
            write_new(seed.root.join(".git/index.lock"), b"rollback unavailable");
        }
        _ => return Ok(()),
    }
    Err(AccountWorktreeFailure::Finalize(
        executor_finalize::Error::Invalid("boom".into()),
    ))
}

#[test]
fn account_finalize_reports_rollback_diagnostics() {
    let verifier = Fixture::new();
    verifier.compile("ok", "int main(void) { return 0; }");
    for injection in ["restore", "rollback"] {
        let seed = Seed::new();
        let root = &seed.root;
        write_fixture(root, "pkg/a.py", "a = 1\n");
        seed.git(&["add", "pkg"]);
        seed.git(&["commit", "-qm", "merge fixture"]);
        let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(root, &handle).unwrap();
        write_fixture(&handle.path, "pkg/a.py", "a = 2\n");
        write_fixture(&handle.path, "pkg/new.py", "new = 2\n");
        if injection == "rollback" {
            write_fixture(&handle.path, "pkg/z.py", "z = 2\n");
        }
        let mut options = tracked_finalize_options();
        options.gate.allowlist = vec!["pkg/".into()];
        let mut inject = |phase, path: &str| {
            if phase == MergePhase::BeforeEntry {
                inject_merge_failure(&seed, injection, path)?;
            }
            Ok(())
        };
        let result = finalize_account_dispatch_with(
            &held,
            root,
            ID,
            &outcome("completed", None),
            &options,
            &ok_config(&verifier),
            &verifier.home,
            super::account_worktree_tests::attempt_groups(&held),
            None,
            AccountFinalizeSeams {
                merge: Some(&mut inject),
                ..Default::default()
            },
        )
        .unwrap();
        let failures = if injection == "restore" {
            "['residue:pkg/a.py', 'target-residue']".into()
        } else {
            format!("[\"unsafe:{}\"]", root.join(".git/index.lock").display())
        };
        assert_eq!(
            result,
            executor_finalize::FinalizeResult::new(
                "blocked",
                format!("rollback-failed:merge-error:boom; failures={failures}"),
                vec![],
            ),
            "{injection}",
        );
    }
}

fn check_success_cleanup(verifier: &Fixture) {
    use AccountFinalizeStep::*;
    for name in [
        "success",
        "dispatch-locked",
        "dispatch-error",
        "dispatch-moved",
        "scratch-changed",
        "scratch-scope-error",
        "scratch-remove-error",
    ] {
        let seed = Seed::new();
        let root = &seed.root;
        if name == "scratch-remove-error" && fs::metadata(root).unwrap().uid() == 0 {
            continue;
        }
        let sibling = add_sibling(&seed, "sibling");
        let sibling_admin = root.join(".git/worktrees/sibling");
        let sibling_before = (snapshot(&sibling), snapshot(&sibling_admin));
        let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(root, &handle).unwrap();
        let tree = &handle.path;
        let admin = seed.admin();
        let destination = root.join("tasks/dispatch").join(ID);
        seed_evidence(tree);
        write_fixture(tree, "tracked", "provider edit");
        let mut review = |_: &DispatchWorktree, _: &[String]| Ok(verdict(true));
        let expected_review = render_reviewer(&verdict(true)).unwrap();
        let expected_evidence = || {
            snapshot(&tree.join(".mir-dispatch"))
                .into_iter()
                .map(|(path, entry)| {
                    let content = if path == Path::new("reviewer.json") {
                        &expected_review
                    } else {
                        std::str::from_utf8(&entry[1..]).unwrap()
                    };
                    let rendered = render_evidence(&path, content).unwrap();
                    (path, [b"f", rendered.as_bytes()].concat())
                })
                .collect::<Vec<_>>()
        };
        let stages = std::cell::RefCell::new(Vec::new());
        let observe = |step| {
            stages.borrow_mut().push(step);
            if step != ReviewerWritten {
                assert!(
                    FinalizeLock::acquire(root, Duration::ZERO)
                        .unwrap()
                        .is_none()
                );
            }
            match step {
                ReviewerWritten => {
                    write_fixture(tree, ".mir-dispatch/reviewer.json", "{\"tampered\":true}\n")
                }
                BeforeDispatchRemoval => {
                    let expected = expected_evidence();
                    assert_eq!(expected.len(), 6);
                    assert_eq!(snapshot(&destination), expected);
                    assert!(tree.join(".git").is_file() && admin.is_dir());
                    assert!(!seed.git(&["branch", "--list", BRANCH]).is_empty());
                    match name {
                        "dispatch-locked" => write_new(admin.join("locked"), b"fixture lock"),
                        "dispatch-error" => {
                            fs::rename(admin.join("gitdir"), admin.join("gitdir.saved")).unwrap();
                        }
                        "dispatch-moved" => {
                            seed.git(&[
                                "update-ref",
                                &format!("refs/heads/{BRANCH}"),
                                &handle.base_commit,
                            ]);
                        }
                        _ => {}
                    }
                }
                BeforeScratchScope => {
                    assert!(!tree.exists() && !admin.exists());
                    assert!(seed.git(&["branch", "--list", BRANCH]).is_empty());
                    if name == "scratch-scope-error" {
                        write_new(handle.scratch.join(".git"), b"unexpected marker");
                    }
                }
                DuringScratchRemoval if name == "scratch-changed" => {
                    write_new(handle.scratch.join("new"), b"foreign scratch entry");
                }
                DuringScratchRemoval if name == "scratch-remove-error" => {
                    fs::set_permissions(&handle.scratch, fs::Permissions::from_mode(0o500))
                        .unwrap();
                }
                _ => {}
            }
        };
        let result = finalize_account_dispatch_with(
            &held,
            root,
            ID,
            &outcome("completed", None),
            &tracked_finalize_options(),
            &ok_config(verifier),
            &verifier.home,
            super::account_worktree_tests::attempt_groups(&held),
            Some(&mut review),
            AccountFinalizeSeams {
                observe: Some(&observe),
                merge: None,
            },
        )
        .unwrap();
        if name == "scratch-remove-error" {
            fs::set_permissions(&handle.scratch, fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(
            FinalizeLock::acquire(root, Duration::ZERO)
                .unwrap()
                .is_some()
        );
        let retained = matches!(name, "dispatch-locked" | "dispatch-error");
        let branch_retained = retained || name == "dispatch-moved";
        let mut expected_stages = vec![ReviewerWritten, BeforeRecheck, BeforeDispatchRemoval];
        if !branch_retained {
            expected_stages.push(BeforeScratchScope);
            if name != "scratch-scope-error" {
                expected_stages.push(DuringScratchRemoval);
            }
        }
        assert!(stages.into_inner() == expected_stages, "{name}");
        assert_eq!(result.merged_files, ["tracked"], "{name}");
        let (action, reason) = match name {
            "success" => ("merged", "approved".into()),
            "dispatch-locked" => (
                "merged-but-cleanup-failed",
                "post-merge-error:dispatch-retained:locked".into(),
            ),
            "dispatch-error" => (
                "merged-but-cleanup-failed",
                format!(
                    "post-merge-error:{}",
                    io::Error::from_raw_os_error(libc::ENOENT)
                ),
            ),
            "dispatch-moved" => (
                "merged-but-cleanup-failed",
                "post-merge-error:dispatch-retained:branch-moved".into(),
            ),
            "scratch-scope-error" => (
                "merged-but-cleanup-failed",
                format!(
                    "post-merge-error:unsafe dispatch path: {}",
                    handle.scratch.join(".git").display()
                ),
            ),
            "scratch-changed" => (
                "merged-but-cleanup-failed",
                "post-merge-error:scratch-retained:scratch-changed".into(),
            ),
            "scratch-remove-error" => (
                "merged-but-cleanup-failed",
                format!(
                    "post-merge-error:{}",
                    io::Error::from_raw_os_error(libc::EACCES)
                ),
            ),
            _ => unreachable!(),
        };
        assert_eq!(
            (result.action.as_str(), result.reason),
            (action, reason),
            "{name}"
        );
        assert_eq!(
            (tree.exists(), admin.exists()),
            (retained, retained),
            "{name}"
        );
        assert_eq!(
            seed.git(&["branch", "--list", BRANCH]).is_empty(),
            !branch_retained,
            "{name}"
        );
        if name == "dispatch-moved" {
            assert_eq!(seed.git(&["rev-parse", BRANCH]), handle.base_commit);
        }
        assert_eq!(handle.scratch.exists(), name != "success", "{name}");
        if name == "scratch-changed" {
            assert_eq!(
                fs::read(handle.scratch.join("new")).unwrap(),
                b"foreign scratch entry"
            );
        }
        assert_eq!(
            (snapshot(&sibling), snapshot(&sibling_admin)),
            sibling_before
        );
    }
}

fn tracked_finalize_options() -> FinalizeOptions {
    let mut options = FinalizeOptions {
        finalize_lock_timeout: Duration::ZERO,
        ..Default::default()
    };
    options.gate.allowlist = vec!["tracked".into(), "new-file".into(), "zz-new-file".into()];
    options.gate.verification_commands = vec!["ok".into()];
    options
}

fn ok_config(verifier: &Fixture) -> LocalConfig {
    LocalConfig::parse(&json!({"verifiers":{"ok":[verifier.path("ok")]}}).to_string()).unwrap()
}

#[test]
fn account_finalize_distinguishes_prepare_error_and_empty_apply() {
    let verifier = Fixture::new();
    verifier.compile("ok", "int main(void) { return 0; }");
    for prepare_error in [false, true] {
        let seed = Seed::new();
        let root = &seed.root;
        let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(root, &handle).unwrap();
        let mut options = tracked_finalize_options();
        let path = if prepare_error {
            "tracked"
        } else {
            "Docs/new.md"
        };
        options.gate.allowlist = vec![path.into()];
        write_fixture(&handle.path, path, "source content");
        let index_lock = root.join(".git/index.lock");
        let fallback_seen = Cell::new(false);
        let observe = |step| match step {
            AccountFinalizeStep::BeforeRecheck if prepare_error => {
                write_new(&index_lock, b"prepare refused");
            }
            AccountFinalizeStep::BeforeFallbackPersistence => {
                fallback_seen.set(true);
                assert!(
                    FinalizeLock::acquire(root, Duration::ZERO)
                        .unwrap()
                        .is_none(),
                    "finalize lock released before fallback persistence"
                );
            }
            _ => {}
        };
        let result = finalize_account_dispatch_with(
            &held,
            root,
            ID,
            &outcome("completed", None),
            &options,
            &ok_config(&verifier),
            &verifier.home,
            super::account_worktree_tests::attempt_groups(&held),
            None,
            AccountFinalizeSeams {
                observe: Some(&observe),
                merge: None,
            },
        )
        .unwrap();
        assert_eq!(fallback_seen.get(), prepare_error);
        assert!(result.merged_files.is_empty());
        assert_eq!(handle.path.exists(), prepare_error);
        assert_eq!(seed.admin().exists(), prepare_error);
        assert_eq!(handle.scratch.exists(), prepare_error);
        assert_eq!(
            seed.git(&["branch", "--list", BRANCH]).is_empty(),
            !prepare_error
        );
        assert_eq!(seed.git(&["ls-files", "--", "Docs/new.md"]), "");
        assert!(!root.join("Docs/new.md").exists());
        assert_eq!(
            fs::read(root.join("tracked")).unwrap(),
            b"original\0bytes\n"
        );
        assert!(
            root.join("tasks/dispatch")
                .join(ID)
                .join("brief.md")
                .is_file()
        );
        if prepare_error {
            assert_eq!(result.action, "blocked");
            assert_eq!(
                result.reason,
                format!("error:unsafe dispatch path: {}", index_lock.display())
            );
        } else {
            assert_eq!(
                (result.action.as_str(), result.reason.as_str()),
                ("merged", "approved")
            );
        }
    }
}

#[test]
fn account_finalize_rolls_back_only_applied_paths() {
    let verifier = Fixture::new();
    verifier.compile("ok", "int main(void) { return 0; }");
    for persist_fails in [false, true] {
        let seed = Seed::new();
        let root = &seed.root;
        let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(root, &handle).unwrap();
        let tree = &handle.path;
        write_fixture(tree, "new-file", "new content");
        write_fixture(tree, "tracked", "provider edit");
        write_fixture(tree, "zz-new-file", "source content");
        seed_evidence(tree);
        let index_before = seed.git(&["ls-files", "--stage"]);
        let destination = root.join("tasks/dispatch").join(ID);
        let mut review = |_: &DispatchWorktree, _: &[String]| Ok(verdict(true));
        let observe = |step| match step {
            AccountFinalizeStep::ReviewerWritten => {
                write_fixture(tree, ".mir-dispatch/reviewer.json", "{\"tampered\":true}\n");
            }
            AccountFinalizeStep::BeforeRecheck => {}
            AccountFinalizeStep::AfterRollback => {
                assert_eq!(seed.git(&["ls-files", "--stage"]), index_before);
                assert!(!destination.exists());
                assert!(
                    FinalizeLock::acquire(root, Duration::ZERO)
                        .unwrap()
                        .is_none()
                );
            }
            _ => panic!("blocked apply entered cleanup"),
        };
        let mut merge = |phase, path: &str| {
            if phase == MergePhase::BeforeEntry && path == "zz-new-file" {
                assert_eq!(fs::read(root.join("tracked")).unwrap(), b"provider edit");
                assert_eq!(fs::read(root.join("new-file")).unwrap(), b"new content");
                write_new(root.join(path), b"unapplied foreign content");
                if persist_fails {
                    write_fixture(tree, ".mir-dispatch/status.json", "invalid JSON");
                }
                return Err(AccountWorktreeFailure::Finalize(
                    executor_finalize::Error::Invalid("apply failed".into()),
                ));
            }
            Ok(())
        };
        let result = finalize_account_dispatch_with(
            &held,
            root,
            ID,
            &outcome("completed", None),
            &tracked_finalize_options(),
            &ok_config(&verifier),
            &verifier.home,
            super::account_worktree_tests::attempt_groups(&held),
            Some(&mut review),
            AccountFinalizeSeams {
                observe: Some(&observe),
                merge: Some(&mut merge),
            },
        )
        .unwrap();
        assert_eq!(
            result,
            executor_finalize::FinalizeResult::new("blocked", "merge-error:apply failed", vec![])
        );
        assert_eq!(seed.git(&["ls-files", "--stage"]), index_before);
        assert_eq!(
            fs::read(root.join("tracked")).unwrap(),
            b"original\0bytes\n"
        );
        assert!(!root.join("new-file").exists());
        assert_eq!(
            fs::read(root.join("zz-new-file")).unwrap(),
            b"unapplied foreign content"
        );
        let reviewer = render_evidence(
            Path::new("reviewer.json"),
            &render_reviewer(&verdict(true)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            fs::read(destination.join("reviewer.json")).unwrap(),
            reviewer.as_bytes()
        );
        assert_eq!(destination.join("status.json").is_file(), !persist_fails);
        assert!(tree.join(".git").is_file() && seed.admin().is_dir() && handle.scratch.is_dir());
        assert!(!seed.git(&["branch", "--list", BRANCH]).is_empty());
    }
}

#[test]
fn account_finalize_matches_legacy_nonzero_merge_checkout() {
    check_nonzero_merge_git(false, false);
}

// Account-only rollback diagnostic: legacy restores the existing file cleanly, the account reports the
// failed restore while keeping legacy's Git cause.
#[test]
fn account_finalize_reports_real_checkout_rollback_diagnostic() {
    check_nonzero_merge_git(false, true);
}

#[test]
fn account_finalize_matches_legacy_nonzero_merge_rm() {
    check_nonzero_merge_git(true, false);
}

fn check_nonzero_merge_git(remove: bool, existing: bool) {
    let verifier = Fixture::new();
    verifier.compile("ok", "int main(void) { return 0; }");
    let seed = Seed::new();
    let root = &seed.root;
    if fs::metadata(root).unwrap().uid() == 0 {
        return;
    }
    let target = "pkg/a.py";
    write_fixture(root, "pkg/keep.py", "keep = 1\n");
    if remove || existing {
        write_fixture(root, target, "a = 1\n");
    }
    let original = fs::read(root.join(target)).ok();
    seed.git(&["add", "pkg"]);
    seed.git(&["commit", "-qm", "merge fixture"]);
    write_fixture(
        root,
        "config/mir-executor.local.json",
        serde_json::to_string(ok_config(&verifier).raw()).unwrap(),
    );
    let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
    let tree = &handle.path;
    let evidence = tree.join(".mir-dispatch");
    let legacy = DispatchWorktree {
        repo: DispatchPath::root(root).unwrap(),
        tree: DispatchPath::root(tree).unwrap(),
        dispatch_id: ID.into(),
        main_repo_root: root.clone(),
        path: tree.clone(),
        branch: BRANCH.into(),
        base_commit: handle.base_commit.clone(),
        brief_path: evidence.join("brief.md"),
        status_path: evidence.join("status.json"),
        result_path: evidence.join("result.json"),
        artifact_selection: None,
        tree_identity: directory_identity(tree).unwrap(),
        auto_temp_base: None,
    };
    if remove {
        fs::remove_file(tree.join(target)).unwrap();
    } else {
        write_fixture(tree, target, "a = 2\n");
    }
    // Both runs use the same caller path and source OID in the Git diagnostic.
    seed.git_text(Some(tree), &["add", "--all", "--", target]);
    seed.git_text(Some(tree), &["commit", "-qm", "provider edit"]);
    seed_evidence(tree);
    let before = seed.git(&["ls-files", "--stage"]);
    let mut options = tracked_finalize_options();
    options.gate.allowlist = vec!["pkg/".into()];
    let attempt = outcome("completed", None);
    let parent = root.join("pkg");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
    let expected = executor_finalize::finalize_dispatch(&legacy, &attempt, &options, None, None);
    let expected = expected.unwrap();
    let op = if remove { "rm" } else { "checkout" };
    assert_eq!(expected.action, "blocked", "{op}: {expected:?}");
    assert!(
        expected
            .reason
            .contains(&format!("'--literal-pathspecs', '{op}'")),
        "{op}: {expected:?}"
    );
    assert!(
        expected.reason.contains("returned non-zero exit status"),
        "{op}: {expected:?}"
    );
    assert_eq!(seed.git(&["ls-files", "--stage"]), before);
    assert_eq!(fs::read(root.join(target)).ok(), original);

    let held = recheck_account_worktree(root, &handle).unwrap();
    let actual = finalize_account_dispatch(
        &held,
        root,
        ID,
        &attempt,
        &options,
        &ok_config(&verifier),
        &verifier.home,
        super::account_worktree_tests::attempt_groups(&held),
        None,
    );
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    let actual = actual.unwrap();
    if existing {
        assert_eq!(
            (
                actual.action.as_str(),
                actual.reason.as_str(),
                &actual.merged_files
            ),
            (
                "blocked",
                format!(
                    "rollback-failed:{}; failures=['restore:{target}']",
                    expected.reason
                )
                .as_str(),
                &vec![]
            )
        );
        assert_eq!(seed.git(&["ls-files", "--stage"]), before);
        assert_eq!(fs::read(root.join(target)).ok(), original);
        assert!(tree.is_dir() && seed.admin().is_dir() && handle.scratch.is_dir());
        return;
    }
    assert_eq!(actual, expected, "{op}");
    assert_eq!(seed.git(&["ls-files", "--stage"]), before);
    assert_eq!(fs::read(root.join(target)).ok(), original);
    assert!(tree.is_dir() && seed.admin().is_dir() && handle.scratch.is_dir());
}

#[test]
fn account_finalize_matches_legacy_evidence_read_denial_after_review() {
    check_evidence_read_denial(false);
}

#[test]
fn account_finalize_matches_legacy_evidence_read_denial_after_merge() {
    check_evidence_read_denial(true);
}

fn check_evidence_read_denial(changed: bool) {
    let verifier = Fixture::new();
    verifier.compile("ok", "int main(void) { return 0; }");
    let mut results = Vec::new();
    for account in [false, true] {
        let seed = Seed::new();
        let root = &seed.root;
        if fs::metadata(root).unwrap().uid() == 0 {
            return;
        }
        let config = ok_config(&verifier);
        write_fixture(
            root,
            "config/mir-executor.local.json",
            serde_json::to_string(config.raw()).unwrap(),
        );
        let mut options = tracked_finalize_options();
        options.gate.expect_changes = changed;
        let attempt = outcome("completed", None);
        let prepare = |tree: &Path| {
            seed_evidence(tree);
            if changed {
                write_fixture(tree, "tracked", "provider edit");
            }
        };
        let denied = Cell::new(false);
        let mut review = |wt: &DispatchWorktree, _: &[String]| {
            let status = &wt.status_path;
            fs::set_permissions(status, fs::Permissions::from_mode(0o000)).unwrap();
            assert_eq!(
                fs::File::open(status).unwrap_err().raw_os_error(),
                Some(libc::EACCES)
            );
            denied.set(true);
            Ok(verdict(true))
        };
        let (result, tree) = if account {
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            prepare(&handle.path);
            let result = finalize_account_dispatch(
                &held,
                root,
                ID,
                &attempt,
                &options,
                &config,
                &verifier.home,
                super::account_worktree_tests::attempt_groups(&held),
                Some(&mut review),
            )
            .unwrap();
            assert!(seed.admin().exists() && handle.scratch.exists());
            (result, handle.path)
        } else {
            let base = seed.git(&["rev-parse", "HEAD"]);
            let legacy =
                create_dispatch_worktree(root, ID, &base, BRIEF, Some(seed.temp.path())).unwrap();
            prepare(&legacy.path);
            let result = executor_finalize::finalize_dispatch(
                &legacy,
                &attempt,
                &options,
                Some(&mut review),
                None,
            )
            .unwrap();
            (result, legacy.path)
        };
        assert!(denied.get());
        assert!(tree.is_dir());
        assert!(!seed.git(&["branch", "--list", BRANCH]).is_empty());
        let destination = snapshot(&root.join("tasks/dispatch").join(ID));
        assert_eq!(
            destination
                .iter()
                .map(|(path, _)| path.as_path())
                .collect::<Vec<_>>(),
            [Path::new("brief.md"), Path::new("reviewer.json")],
        );
        let (action, prefix, merged_files) = if changed {
            (
                "merged-but-cleanup-failed",
                "post-merge-error",
                vec!["tracked".into()],
            )
        } else {
            ("reviewed-but-cleanup-failed", "post-review-error", vec![])
        };
        let expected = executor_finalize::FinalizeResult::new(
            action,
            format!("{prefix}:{}", io::Error::from_raw_os_error(libc::EACCES)),
            merged_files,
        );
        if !account {
            assert_eq!(result, expected);
        }
        results.push((result, destination));
    }
    assert_eq!(results[1].0, results[0].0, "changed={changed}");
    assert_eq!(results[1].1, results[0].1, "changed={changed}");
}

#[test]
fn account_finalize_preserves_evidence_slot_write_denial() {
    let verifier = Fixture::new();
    verifier.compile("ok", "int main(void) { return 0; }");
    let mut results = Vec::new();
    for account in [false, true] {
        let seed = Seed::new();
        let root = &seed.root;
        if fs::metadata(root).unwrap().uid() == 0 {
            return;
        }
        let config = ok_config(&verifier);
        write_fixture(
            root,
            "config/mir-executor.local.json",
            serde_json::to_string(config.raw()).unwrap(),
        );
        let options = tracked_finalize_options();
        let attempt = outcome("completed", None);
        let destination = root.join("tasks/dispatch").join(ID);
        write_fixture(&destination, "status.json", "existing status");
        let status = destination.join("status.json");
        fs::set_permissions(&status, fs::Permissions::from_mode(0o400)).unwrap();
        let prepare = |tree: &Path| {
            write_fixture(tree, "tracked", "provider edit");
            seed_evidence(tree);
        };
        let result = if account {
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            prepare(&handle.path);
            let result = finalize_account_dispatch(
                &held,
                root,
                ID,
                &attempt,
                &options,
                &config,
                &verifier.home,
                super::account_worktree_tests::attempt_groups(&held),
                None,
            )
            .unwrap();
            assert!(handle.path.is_dir() && seed.admin().is_dir() && handle.scratch.is_dir());
            result
        } else {
            let base = seed.git(&["rev-parse", "HEAD"]);
            let legacy =
                create_dispatch_worktree(root, ID, &base, BRIEF, Some(seed.temp.path())).unwrap();
            prepare(&legacy.path);
            executor_finalize::finalize_dispatch(&legacy, &attempt, &options, None, None).unwrap()
        };
        // Legacy `secure_write_contained` names the slot with `path_io`; both runs share the caller path.
        assert_eq!(
            result,
            executor_finalize::FinalizeResult::new(
                "merged-but-cleanup-failed",
                format!(
                    "post-merge-error:{}",
                    path_io(io::Error::from_raw_os_error(libc::EACCES), &status)
                ),
                vec!["tracked".into()],
            ),
            "account={account}"
        );
        assert_eq!(fs::read(&status).unwrap(), b"existing status");
        assert!(!destination.join("result.json").exists());
        // The reason differs only by each seed's own slot path, asserted above.
        results.push((result.action, result.merged_files, snapshot(&destination)));
    }
    assert_eq!(results[1], results[0]);
}
