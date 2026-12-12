use super::*;
use crate::account_executor::admission_checks::{Check, capture};
use std::os::unix::fs::PermissionsExt;

const ATTEMPT: &str = "11111111111111111111111111111111";
const CONTENDER: &str = "22222222222222222222222222222222";

fn claim_fixture(status: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap().join("checkout");
    let db = root.join("tasks/jobs.db");
    let brief = json!({
        "version":2,"task_id":"sample","slice_id":"first","target_agent":"worker",
        "user_intent":"Sample request","expanded_goal":"fixture prompt","owned_scope":["src/"],
        "verification_ids":["git-diff-check"],"stop_conditions":["done"],
        "resume_state_ref":"tasks/dispatch/sample/first.json",
        "source_refs":{"task_spec":"spec.md","phase":"phase.md"}
    })
    .to_string();
    fs::create_dir_all(root.join("config")).unwrap();
    fs::write(
        root.join("config/mir-executor.local.json"),
        json!({
            "native_policy":{"version":1,"brief_profile":{"name":"base_v1"}},
            "timeout_seconds_range":[1,60],
            "verifiers":{"git-diff-check":[root.join("unused-verifier")]}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(root.join("brief.json"), &brief).unwrap();
    JobRegistry::open(&db).unwrap().insert(&json!({
        "job_id":"saved","change_id":"persisted-change","category":"unit","repo_root":root,
        "codex_args":[],"dispatch_brief_path":root.join("brief.json"),
        "dispatch_options_json":json!({"dispatch_brief":"brief.json",
            "brief_sha256":crate::digest::sha256(brief.as_bytes()),
            "execution_backend":"codex","change_id":null,"category":null,
            "allow_paths":["src/"],"verify_cmds":["git-diff-check"],"expect_changes":false,
            "artifacts_dir":null,"model":"fixture","reasoning_effort":"low",
            "max_codex_attempts":1,"timeout":5,"stall_timeout":2.5,"finalize_lock_timeout":30}).to_string(),
        "execution_backend":"codex","resolved_model":"old","resolved_reasoning_effort":"low",
        "ai_run_metadata":{"dispatch_id":"previous","dispatch_ids":["first","second",42,"first"],
            "model_id":"old","tokens_used":42,"mcp_protocol":"fixture","custom":{"kept":true}},
        "timeout_seconds":10,"status":status,"resume_count":1,"last_resumed_at":"old-time",
        "allow_harness_self_modify":false,
        "started_at":"first-start","completed_at":"terminal-time","cancel_requested":true,
        "exit_code":1,"stdout":"old output","stderr":"old error","duration_seconds":2.0
    })).unwrap();
    fs::set_permissions(&db, fs::Permissions::from_mode(0o640)).unwrap();
    (scratch, root, db)
}

fn contender(root: &Path, db: &Path) -> executor_resume::PreparedAccountResume {
    contender_for(root, db, "saved")
}

fn contender_for(root: &Path, db: &Path, id: &str) -> executor_resume::PreparedAccountResume {
    read_account_resume(
        &["--job-id", id, "--timeout", "7"].map(OsString::from),
        root,
        db,
    )
    .unwrap()
}

#[test]
fn account_resume_claims_terminal_job_once() {
    use executor_resume::AccountResumeClaim;
    for terminal_again in [false, true] {
        let (_scratch, root, db) = claim_fixture(if terminal_again {
            "failed"
        } else {
            "cancelled"
        });
        // Both contenders finish independent locking reads before either opens to claim.
        let winner = contender(&root, &db);
        let stale = contender(&root, &db);
        let writer = Connection::open(&db).unwrap();
        let options: String = writer
            .query_row("SELECT dispatch_options_json FROM jobs", [], |row| {
                row.get(0)
            })
            .unwrap();
        let AccountResumeClaim::Claimed(claim) = winner
            .claim(&root, &db, ATTEMPT, "new-time", "effective", "high")
            .unwrap()
        else {
            panic!("first contender lost")
        };
        assert_eq!(claim.job_id, "saved");
        assert_eq!(claim.attempt_id, ATTEMPT);
        assert_eq!(claim.resume_count, 2);
        let running: String = writer
            .query_row(
                "SELECT json_array(job_id,change_id,started_at,dispatch_options_json,
                status,resume_count,last_resumed_at,exit_code,stdout,stderr,duration_seconds,
                completed_at,cancel_requested,execution_backend,resolved_model,
                resolved_reasoning_effort,json(ai_run_metadata)) FROM jobs",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&running).unwrap(),
            json!([
                "saved","persisted-change","first-start",options,"running",2,"new-time",
                null,null,null,null,null,0,"codex","effective","high",
                {"dispatch_id":ATTEMPT,"dispatch_ids":["first","second","first","previous",ATTEMPT],
                    "model_id":"old","tokens_used":42,"mcp_protocol":"fixture","custom":{"kept":true}}
            ])
        );
        if terminal_again {
            writer
                .execute(
                    "UPDATE jobs SET status='failed',completed_at='terminal-time'",
                    [],
                )
                .unwrap();
        }
        let before = snapshot(&root);
        assert!(matches!(
            stale
                .claim(&root, &db, CONTENDER, "stale-time", "other", "low")
                .unwrap(),
            AccountResumeClaim::Lost
        ));
        assert_eq!(snapshot(&root), before);
        assert_eq!(
            fs::metadata(&db).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
}

#[test]
fn account_resume_rejects_job_and_historical_attempt_ids() {
    use crate::executor_dispatch_cli::account_dispatch::AccountDispatchError;

    let (_scratch, root, db) = claim_fixture("failed");
    Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE jobs SET job_id=?, ai_run_metadata=?",
            rusqlite::params![
                ATTEMPT,
                json!({"dispatch_id":CONTENDER,"dispatch_ids":["33333333333333333333333333333333"]})
                    .to_string()
            ],
        )
        .unwrap();
    let before = snapshot(&root);
    for reused in [ATTEMPT, CONTENDER, "33333333333333333333333333333333"] {
        assert!(
            matches!(
                contender_for(&root, &db, ATTEMPT)
                    .claim(&root, &db, reused, "new-time", "effective", "high"),
                Err(AccountDispatchError::Registry(message))
                    if message == "invalid account resume generation or attempt"
            ),
            "accepted reused ID {reused}"
        );
        assert_eq!(snapshot(&root), before);
    }
}

#[test]
fn account_resume_claim_keeps_reservation_across_processes() {
    use executor_resume::AccountResumeClaim;
    use std::process::Stdio;

    let (scratch, root, db) = claim_fixture("failed");
    let stale = contender(&root, &db);
    let ready = scratch.path().join("reserved");
    let release = scratch.path().join("commit");
    let child = claim_child(scratch.path(), "account_resume_claim_holder_child")
        .env("MIR_TEST_CLAIM_DB", &db)
        .env("MIR_TEST_CLAIM_READY", &ready)
        .env("MIR_TEST_CLAIM_RELEASE", &release)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let reserved = wait_for_claim_signal(&ready);
    let competing_begin = reserved.then(|| {
        let writer = Connection::open(&db).unwrap();
        writer.busy_timeout(std::time::Duration::ZERO).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE")
    });
    fs::write(release, b"").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(reserved && output.status.success(), "{output:?}");
    assert!(!scratch.path().join("home/decoy-ran").exists());
    assert!(
        matches!(
            competing_begin,
            Some(Err(rusqlite::Error::SqliteFailure(error, _)))
                if error.code == rusqlite::ErrorCode::DatabaseBusy
        ),
        "contender acquired a reservation while the claimant was paused: {competing_begin:?}"
    );
    assert!(matches!(
        stale
            .claim(&root, &db, CONTENDER, "stale-time", "other", "low")
            .unwrap(),
        AccountResumeClaim::Lost
    ));
}

fn claim_child(scratch: &Path, test: &str) -> std::process::Command {
    let home = scratch.join("home");
    let xdg = scratch.join("xdg");
    let bin = scratch.join("bin");
    for directory in [&home, &xdg, &bin] {
        fs::create_dir_all(directory).unwrap();
    }
    for name in ["codex", "claude"] {
        let path = bin.join(name);
        fs::write(&path, "#!/bin/sh\n: > \"$HOME/decoy-ran\"\nexit 97\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--ignored",
            "--exact",
            &format!("executor_resume_cli::account_resume_tests::{test}"),
        ])
        .env_clear()
        .env("PATH", &bin)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("XDG_DATA_HOME", &xdg)
        .env("XDG_CACHE_HOME", &xdg)
        .env("TMPDIR", scratch)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    command
}

#[test]
#[ignore = "subprocess-only fixture entry"]
fn account_resume_busy_holder_child() {
    let db = std::env::var_os("MIR_TEST_CLAIM_DB").unwrap();
    let mode = std::env::var("MIR_TEST_BUSY_MODE").unwrap();
    let ready = PathBuf::from(std::env::var_os("MIR_TEST_CLAIM_READY").unwrap());
    let release = PathBuf::from(std::env::var_os("MIR_TEST_CLAIM_RELEASE").unwrap());
    let reader = Connection::open(db).unwrap();
    reader
        .execute_batch(if mode == "busy-start" {
            "BEGIN IMMEDIATE"
        } else {
            "BEGIN"
        })
        .unwrap();
    reader
        .query_row("SELECT status FROM jobs", [], |row| row.get::<_, String>(0))
        .unwrap();
    fs::write(ready, b"").unwrap();
    assert!(
        wait_for_claim_signal(&release),
        "busy holder release timed out"
    );
}

fn wait_for_claim_signal(path: &Path) -> bool {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    path.exists()
}

#[test]
#[ignore = "subprocess-only fixture entry"]
fn account_resume_claim_holder_child() {
    use crate::executor_registry::claim_test_hooks::AFTER_CHECKS;
    use executor_resume::AccountResumeClaim;

    let fixture_path = |key| PathBuf::from(std::env::var_os(key).unwrap());
    let db = fixture_path("MIR_TEST_CLAIM_DB");
    let ready = fixture_path("MIR_TEST_CLAIM_READY");
    let release = fixture_path("MIR_TEST_CLAIM_RELEASE");
    let root = db.parent().unwrap().parent().unwrap();
    let winner = contender(root, &db);
    AFTER_CHECKS.set(Some(Box::new(move || {
        fs::write(ready, b"").unwrap();
        assert!(wait_for_claim_signal(&release), "claim release timed out");
    })));
    assert!(matches!(
        winner
            .claim(root, &db, ATTEMPT, "new-time", "effective", "high")
            .unwrap(),
        AccountResumeClaim::Claimed(_)
    ));
}

#[test]
fn account_resume_claim_rolls_back_if_open_db_moves_before_commit() {
    use crate::executor_registry::claim_test_hooks::BEFORE_COMMIT;

    let (_scratch, root, db) = claim_fixture("failed");
    let pending = contender(&root, &db);
    let parked = db.with_file_name("parked.db");
    let before = snapshot(&root);
    let source = db.clone();
    let destination = parked.clone();
    BEFORE_COMMIT.set(Some(Box::new(move || {
        fs::rename(source, destination).unwrap()
    })));
    let result = pending.claim(&root, &db, ATTEMPT, "new-time", "effective", "high");
    fs::rename(parked, db).unwrap();
    assert!(result.is_err(), "{result:?}");
    assert_eq!(snapshot(&root), before);
}

#[test]
fn account_resume_claim_refuses_swaps_legacy_schema_and_busy_commit() {
    use crate::{
        account_executor::DispatchGateError,
        executor_dispatch_cli::account_dispatch::AccountDispatchError,
    };
    use std::os::unix::fs::symlink;
    for case in [
        "db",
        "parent",
        "journal",
        "wal",
        "shm",
        "trigger",
        "legacy",
        "busy-start",
        "busy-commit",
    ] {
        let (scratch, root, db) = claim_fixture("failed");
        let pending = contender(&root, &db);
        let mut lock = None;
        match case {
            "db" => {
                fs::rename(&db, root.join("original.db")).unwrap();
                fs::copy(root.join("original.db"), &db).unwrap();
            }
            "parent" => {
                fs::rename(root.join("tasks"), root.join("original-tasks")).unwrap();
                fs::create_dir(root.join("tasks")).unwrap();
                fs::rename(root.join("original-tasks/jobs.db"), &db).unwrap();
            }
            "journal" => {
                symlink(root.join("outside"), db.with_file_name("jobs.db-journal")).unwrap()
            }
            "wal" | "shm" => {
                fs::write(db.with_file_name(format!("jobs.db-{case}")), b"sidecar").unwrap()
            }
            "trigger" | "legacy" => {
                let writer = Connection::open(&db).unwrap();
                writer
                    .execute_batch(if case == "trigger" {
                        "CREATE TRIGGER resume_trigger AFTER UPDATE ON jobs BEGIN SELECT 1; END"
                    } else {
                        "ALTER TABLE jobs DROP COLUMN resolved_model"
                    })
                    .unwrap();
            }
            "busy-start" | "busy-commit" => {
                let ready = scratch.path().join("busy-ready");
                let release = scratch.path().join("busy-release");
                let child = claim_child(scratch.path(), "account_resume_busy_holder_child")
                    .env("MIR_TEST_CLAIM_DB", &db)
                    .env("MIR_TEST_BUSY_MODE", case)
                    .env("MIR_TEST_CLAIM_READY", &ready)
                    .env("MIR_TEST_CLAIM_RELEASE", &release)
                    .spawn()
                    .unwrap();
                let reserved = wait_for_claim_signal(&ready);
                lock = Some((child, release, reserved));
            }
            _ => unreachable!(),
        }
        let before = snapshot(&root);
        let start = std::time::Instant::now();
        let result = pending.claim(&root, &db, ATTEMPT, "new-time", "effective", "high");
        if matches!(case, "db" | "parent") {
            assert!(
                matches!(
                    result,
                    Err(AccountDispatchError::Gate(DispatchGateError::Scope))
                ),
                "{case}: {result:?}"
            );
        } else {
            assert!(result.is_err(), "{case}");
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(3),
            "{case} waited on lock"
        );
        assert_eq!(
            snapshot(&root),
            before,
            "{case} changed files or permissions"
        );
        if let Some((mut child, release, reserved)) = lock {
            fs::write(release, b"").unwrap();
            assert!(child.wait().unwrap().success() && reserved);
            assert!(!scratch.path().join("home/decoy-ran").exists());
        }
    }
}

#[test]
fn account_resume_writable_open_requires_existing_db() {
    let scratch = tempfile::tempdir().unwrap();
    let db = scratch.path().join("absent.db");
    assert!(JobRegistry::open_resume_existing(&db).is_err());
    assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 0);
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
    fn walk(path: &Path, entries: &mut BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let mode = metadata.permissions().mode();
        if metadata.is_dir() {
            entries.insert(path.into(), (mode, None));
            for child in fs::read_dir(path).unwrap() {
                walk(&child.unwrap().path(), entries);
            }
        } else {
            let bytes = if metadata.is_symlink() {
                fs::read_link(path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else {
                fs::read(path).unwrap()
            };
            entries.insert(path.into(), (mode, Some(bytes)));
        }
    }
    let mut entries = BTreeMap::new();
    walk(root, &mut entries);
    entries
}

#[test]
fn account_resume_refuses_legacy_and_foreign_rows_before_write() {
    check_resume_cases(&[
        "missing-db",
        "missing-row",
        "old-columns",
        "options-blob",
        "args-blob",
        "invalid-utf8",
        "nonempty-args",
        "legacy-controls",
        "foreign",
        "relative-root",
        "running",
        "completed",
        "blocked",
        "paths",
        "digest",
        "non-codex",
        "wrong-option-backend",
        "allow-paths",
        "symlink-db",
        "too-large",
        "lower-cap",
        "failed",
        "cancelled",
    ]);
}

#[test]
fn account_resume_checks_saved_row_spelling() {
    check_resume_cases(&["missing-row-brief-parent"]);
}

#[test]
fn account_resume_checks_saved_option_spelling() {
    check_resume_cases(&["missing-option-brief-parent", "existing-brief-parent"]);
}

#[test]
fn account_resume_checks_effective_model() {
    check_resume_cases(&["blank-model", "overlaid-model"]);
}

#[test]
fn account_resume_checks_effective_effort() {
    check_resume_cases(&["blank-effort", "overlaid-effort"]);
}

#[test]
fn account_resume_checks_effective_lock_timeout() {
    check_resume_cases(&["lock-fallback", "lock-explicit"]);
}

#[test]
fn account_resume_accepts_in_range_lock_fallback() {
    check_resume_cases(&["lock-fallback-in-range"]);
}

#[test]
fn account_resume_refuses_unknown_controls() {
    check_resume_cases(&["unknown-control"]);
}

#[test]
fn account_resume_refuses_conflicting_agent() {
    check_resume_cases(&["conflicting-agent"]);
}

#[test]
fn account_resume_refuses_triggers() {
    check_resume_cases(&["trigger"]);
}

fn check_resume_cases(cases: &[&str]) {
    for &case in cases {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let root = base.join("checkout");
        let decoy = root.join("decoy.json");
        let brief = root.join("brief.json");
        let db = root.join("tasks/jobs.db");
        fs::create_dir_all(root.join("config")).unwrap();
        let mut profile = json!({"name":"base_v1"});
        if case == "lower-cap" {
            profile["input_limit_bytes"] = json!(64);
        }
        fs::write(
            root.join("config/mir-executor.local.json"),
            json!({
                "native_policy":{"version":1,"brief_profile":profile},
                "timeout_seconds_range":match case {
                    "lock-fallback-in-range" => [1,30],
                    "lock-fallback" | "lock-explicit" => [1,29],
                    _ => [1,60],
                },
                "verifiers":{"git-diff-check":[root.join("unused-verifier")]}
            })
            .to_string(),
        )
        .unwrap();
        let mut payload = json!({
            "version":2,"task_id":"sample","slice_id":"first","target_agent":"worker",
            "user_intent":"Sample request","expanded_goal":"fixture prompt","owned_scope":["src/"],
            "verification_ids":["git-diff-check"],"stop_conditions":["done"],
            "resume_state_ref":"tasks/dispatch/sample/first.json",
            "source_refs":{"task_spec":"spec.md","phase":"phase.md"}
        })
        .to_string();
        if case == "too-large" {
            payload.push_str(&" ".repeat(1024 * 1024));
        }
        fs::write(&brief, &payload).unwrap();
        fs::write(&decoy, &payload).unwrap();
        if case == "old-columns" {
            fs::create_dir_all(db.parent().unwrap()).unwrap();
            Connection::open(&db)
                .unwrap()
                .execute_batch(
                    "CREATE TABLE jobs(job_id TEXT PRIMARY KEY, status TEXT);
                 INSERT INTO jobs VALUES('saved', 'failed');",
                )
                .unwrap();
        } else if case != "missing-db" {
            let registry = JobRegistry::open(&db).unwrap();
            let mut options = json!({
                "dispatch_brief":if case == "foreign" {json!(decoy)} else {json!("brief.json")},
                "brief_sha256":if case == "digest" {"0".repeat(64)} else {crate::digest::sha256(payload.as_bytes())},
                "allow_paths":["src/"],"verify_cmds":["git-diff-check"],"expect_changes":false,
                "change_id":null,"category":null,"artifacts_dir":null,
                "max_codex_attempts":1,"timeout":5,"stall_timeout":2.5,
                "finalize_lock_timeout":30,"execution_backend":"codex",
                "model":"fixture","reasoning_effort":"low"
            });
            match case {
                "legacy-controls" => options["artifacts_dir"] = json!(decoy),
                "wrong-option-backend" => options["execution_backend"] = json!("claude"),
                "allow-paths" => options["allow_paths"] = json!(["elsewhere/"]),
                "missing-option-brief-parent" | "existing-brief-parent" => {
                    options["dispatch_brief"] = json!(if case == "existing-brief-parent" {
                        "config/../brief.json"
                    } else {
                        "absent/../brief.json"
                    });
                }
                "blank-model" => {
                    options.as_object_mut().unwrap().remove("model");
                }
                "blank-effort" => {
                    options.as_object_mut().unwrap().remove("reasoning_effort");
                }
                "lock-fallback" | "lock-fallback-in-range" => {
                    options["finalize_lock_timeout"] = Value::Null;
                }
                "lock-explicit" => options["finalize_lock_timeout"] = json!(29),
                "unknown-control" => options["approval_policy"] = Value::Null,
                _ => {}
            }
            let row_path = match case {
                "paths" | "foreign" => decoy.clone(),
                "missing-row-brief-parent" => root.join("absent/../brief.json"),
                _ => brief.clone(),
            };
            if case != "missing-row" {
                registry
                    .insert(&json!({
                        "job_id":"saved","change_id":"dispatch-saved","category":"unclassified",
                        "repo_root":match case {
                            "foreign" => json!(base.join("foreign")),
                            "relative-root" => json!("checkout"),
                            _ => json!(root),
                        },
                        "codex_args":if case == "nonempty-args" {json!(["exec"])} else {json!([])},
                        "dispatch_brief_path":row_path,"dispatch_options_json":options.to_string(),
                        "resolved_model":if matches!(case, "blank-model" | "overlaid-model") {"  "} else {"fixture"},
                        "resolved_reasoning_effort":if matches!(case, "blank-effort" | "overlaid-effort") {"\t"} else {"low"},
                        "target_agent":if case == "conflicting-agent" {"other"} else {"worker"},
                        "execution_backend":if case == "non-codex" {"claude"} else {"codex"},
                        "timeout_seconds":12,"status":match case {
                            "running" | "completed" | "blocked" | "cancelled" => case,
                            _ => "failed",
                        },
                        "started_at":"fixture","allow_harness_self_modify":false,
                        "resume_count":0,"cancel_requested":false
                    }))
                    .unwrap();
            }
            let database = registry.connection();
            let sql = match case {
                "options-blob" => {
                    "UPDATE jobs SET dispatch_options_json=CAST(dispatch_options_json AS BLOB)"
                }
                "args-blob" => "UPDATE jobs SET codex_args=CAST(codex_args AS BLOB)",
                "invalid-utf8" => "UPDATE jobs SET dispatch_options_json=CAST(x'ff' AS TEXT)",
                "trigger" => "CREATE TRIGGER jobs_update AFTER UPDATE ON jobs BEGIN SELECT 1; END",
                _ => "",
            };
            database.execute_batch(sql).unwrap();
            drop(registry);
            if case == "symlink-db" {
                let other = base.join("outside.db");
                fs::rename(&db, &other).unwrap();
                std::os::unix::fs::symlink(other, &db).unwrap();
            }
        }
        if fs::symlink_metadata(&db).is_ok_and(|m| m.is_file()) {
            fs::set_permissions(&db, fs::Permissions::from_mode(0o640)).unwrap();
        }
        let before = snapshot(&base);
        let flags = ["--job-id", "saved", "--timeout", "7"].map(OsString::from);
        let (result, checks) = capture(|| {
            if matches!(case, "lock-fallback" | "lock-fallback-in-range") {
                use crate::executor_dispatch_cli::account_dispatch::AccountRegistry;
                let (row, identity) = AccountRegistry::read_resume(&root, &db, |registry| {
                    executor_resume::SavedAccountResume::read(registry, "saved")
                })
                .unwrap()
                .unwrap();
                let mut args = defaults(&root, &db).unwrap();
                // Exercise S5's fallback independently of the resume parser's defaults.
                args.as_object_mut()
                    .unwrap()
                    .remove("finalize_lock_timeout");
                return row
                    .unwrap()
                    .import_args("saved", &root, args, Some(7), identity)
                    .and_then(|imported| imported.prepare(&root))
                    .ok_or(AccountResumeRefusal::Compatibility);
            }
            read_account_resume(&flags, &root, &db)
        });
        assert_eq!(
            snapshot(&base),
            before,
            "{case} changed files or permissions"
        );
        match case {
            "missing-db" | "missing-row" => {
                assert_eq!(
                    result.unwrap_err(),
                    AccountResumeRefusal::NotFound,
                    "{case}"
                );
                assert_eq!(
                AccountResumeRefusal::NotFound.diagnostic(),
                (
                    1,
                    "[mir_executor] resume requires an existing job with a dispatch_brief_path\n"
                        .into()
                )
            );
            }
            "failed"
            | "cancelled"
            | "overlaid-model"
            | "overlaid-effort"
            | "lock-fallback-in-range"
            | "lock-explicit"
            | "existing-brief-parent" => {
                let imported = result.unwrap_or_else(|error| panic!("{case}: {error:?}"));
                assert_eq!(imported.job_id, "saved");
                assert_eq!(imported.args["timeout"], 7);
                assert_eq!(imported.args["model"], "fixture");
                assert_eq!(imported.args["reasoning_effort"], "low");
                assert_eq!(
                    imported.args["finalize_lock_timeout"],
                    match case {
                        "lock-explicit" => json!(29),
                        "lock-fallback-in-range" => Value::Null,
                        _ => json!(30),
                    }
                );
                assert_eq!(imported.args["stall_timeout"], 2.5);
                assert_eq!(imported.args["expect_changes"], false);
                assert_eq!(imported.args["allow_paths"], json!(["src/"]));
                assert_eq!(imported.args["verify_cmds"], json!(["git-diff-check"]));
                assert!(imported.args["change_id"].is_null());
                assert!(imported.args["category"].is_null());
                assert!(imported.args["resume_job_id"].is_null());
                assert_eq!(imported.brief.path(), brief);
                assert_eq!(
                    imported.brief.sha256(),
                    crate::digest::sha256(payload.as_bytes())
                );
            }
            _ => assert_eq!(
                result.unwrap_err(),
                AccountResumeRefusal::Compatibility,
                "{case}"
            ),
        }
        if case == "foreign" {
            assert!(!checks.contains(&Check::Leaf(decoy.clone())));
            assert!(!checks.contains(&Check::Read(decoy)));
            assert!(!checks.iter().any(|check| matches!(check, Check::Read(_))));
        }
    }
}

#[test]
fn account_resume_registry_enables_query_only() {
    let scratch = tempfile::tempdir().unwrap();
    let db = scratch.path().canonicalize().unwrap().join("jobs.db");
    drop(JobRegistry::open(&db).unwrap());
    let registry = JobRegistry::open_resume_read_only(&db).unwrap();
    let connection = registry.connection();
    assert!(connection.is_readonly("main").unwrap());
    let query_only: bool = connection
        .query_row("PRAGMA query_only", [], |row| row.get(0))
        .unwrap();
    assert!(query_only);
}

#[test]
fn account_resume_registry_refuses_each_sidecar_on_rollback_db() {
    use crate::account_executor::DispatchGateError;
    use crate::executor_dispatch_cli::account_dispatch::{AccountDispatchError, AccountRegistry};

    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let db = root.join("jobs.db");
    drop(JobRegistry::open(&db).unwrap());
    assert_eq!(&fs::read(&db).unwrap()[18..20], &[1, 1]);
    for suffix in ["-journal", "-wal", "-shm"] {
        let sidecar = root.join(format!("jobs.db{suffix}"));
        fs::write(&sidecar, b"untouched").unwrap();
        let before = snapshot(&root);
        let result = AccountRegistry::read_resume(&root, &db, |_| Ok(()));
        assert_eq!(snapshot(&root), before, "{suffix}");
        assert!(
            matches!(
                result,
                Err(AccountDispatchError::Gate(DispatchGateError::Scope))
            ),
            "{suffix}: {result:?}"
        );
        fs::remove_file(sidecar).unwrap();
    }
}

#[test]
#[ignore = "subprocess-only fixture entry"]
fn account_resume_hot_journal_child() {
    let db = std::env::var_os("MIR_TEST_HOT_JOURNAL_DB").unwrap();
    let writer = Connection::open(db).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE fixture (page);
             INSERT INTO fixture SELECT zeroblob(4096)
                 FROM json_each('[0,1,2,3,4,5,6,7]');
             PRAGMA cache_size=1;
             PRAGMA synchronous=FULL;
             BEGIN IMMEDIATE;
             UPDATE fixture SET page=randomblob(4096);",
        )
        .unwrap();
    // Exit with the spilled transaction still open so SQLite cannot clean up the journal.
    std::process::exit(0);
}

#[test]
fn account_resume_registry_refuses_wal_hot_journal_and_busy_rollback() {
    for case in ["wal-header", "wal-sidecars", "hot-journal", "busy-rollback"] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let db = root.join("jobs.db");
        let journal = root.join("jobs.db-journal");
        let wal = root.join("jobs.db-wal");
        let shm = root.join("jobs.db-shm");
        drop(JobRegistry::open(&db).unwrap());
        let _writer = match case {
            "wal-header" | "wal-sidecars" => {
                let writer = Connection::open(&db).unwrap();
                writer.execute_batch("PRAGMA journal_mode=WAL").unwrap();
                if case == "wal-sidecars" {
                    writer.execute_batch("CREATE TABLE fixture (n)").unwrap();
                }
                (case == "wal-sidecars").then_some(writer)
            }
            "hot-journal" => {
                let output = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--ignored",
                        "--exact",
                        concat!(
                            "executor_resume_cli::account_resume_tests::",
                            "account_resume_hot_journal_child"
                        ),
                    ])
                    .env("MIR_TEST_HOT_JOURNAL_DB", &db)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
                let hot = fs::read(&journal).unwrap();
                assert_eq!(&hot[..8], &[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
                None
            }
            "busy-rollback" => {
                let writer = Connection::open(&db).unwrap();
                writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
                Some(writer)
            }
            _ => unreachable!(),
        };
        let header = if case.starts_with("wal-") {
            [2, 2]
        } else {
            [1, 1]
        };
        assert_eq!(&fs::read(&db).unwrap()[18..20], &header, "{case}");
        assert_eq!(wal.exists(), case == "wal-sidecars", "{case}");
        assert_eq!(shm.exists(), case == "wal-sidecars", "{case}");
        assert_eq!(journal.exists(), case == "hot-journal", "{case}");
        let before = snapshot(&root);
        let flags = ["--job-id", "saved"].map(OsString::from);
        assert_eq!(
            read_account_resume(&flags, &root, &db).unwrap_err(),
            AccountResumeRefusal::Compatibility,
            "{case}"
        );
        assert_eq!(snapshot(&root), before, "{case}");
    }
}
