use super::*;
use crate::{
    account_executor::admission_checks::{Check, capture},
    executor_admission::{Request, admit_account_dispatch},
    executor_dispatch_provider::AFTER_SUPPLY_RECHECK,
    executor_verifier::{
        ACCOUNT_PROVIDER_CONFIRMATIONS, ACCOUNT_PROVIDER_PROBE_FAILS,
        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT, account_verifier_tests::Fixture,
    },
    executor_worktree::{DispatchWorktree, account_worktree_fixture::Seed},
};
use std::io;

const VERIFIER: &str = "git-diff-check";
const CONFIG: &str = "config/mir-executor.local.json";
const BUDGET: i64 = 2;

#[test]
fn account_resume_fresh_dispatch_collision_preserves_existing_job() {
    if !isolated_oracle("account_resume_fresh_dispatch_collision_preserves_existing_job") {
        return;
    }
    let fixture = supply();
    for warning_failure in [false, true] {
        let (seed, scope, mut target) = setup(&fixture, json!({}));
        let db = target.jobs_db.clone();
        let mut before = Vec::new();
        let warning = "[mir policy] fixture warning\n";
        if warning_failure {
            target.route_warning.clear();
            target.policy_warning = warning.into();
        }
        let result = run_with_preflight(
            &scope,
            target,
            DispatchStart::Fresh,
            |text, _| {
                if warning_failure && text == warning {
                    Err(io::Error::other("fixture warning write failed"))
                } else {
                    Ok(())
                }
            },
            |id| {
                JobRegistry::open(&db)
                    .unwrap()
                    .insert(&json!({
                        "job_id":id,"change_id":"collision","category":"unit","repo_root":seed.root,
                        "codex_args":[],"timeout_seconds":10,"status":"cancelled","started_at":"prior",
                        "completed_at":"prior-terminal","cancel_requested":true,"resume_count":4,
                        "allow_harness_self_modify":false
                    }))
                    .unwrap();
                before = fs::read(&db).unwrap();
            },
            &mut false,
            (
                |_: &Path| panic!("collision must stop before allocation"),
                |_: &Path, _: &str| panic!("collision must stop before any attempt"),
            ),
        );
        assert!(
            fs::read(&db).unwrap() == before,
            "collision overwrote the existing row (warning_failure={warning_failure})"
        );
        if warning_failure {
            assert!(
                matches!(result, Err(AccountDispatchError::Projection(error, projection))
                if matches!(*error, AccountDispatchError::Output(_))
                    && matches!(*projection, AccountDispatchError::Registry(_)))
            );
        } else {
            assert!(matches!(result, Err(AccountDispatchError::Registry(_))));
        }
        assert!(!seed.root.join("tasks/dispatch").exists());
    }
}

fn setup(fixture: &Fixture, args: Value) -> (Seed, Scope, AccountDispatchTarget) {
    setup_with(Seed::new(), fixture, args, |_| {})
}

fn setup_with(
    seed: Seed,
    fixture: &Fixture,
    args: Value,
    configure: impl FnOnce(&mut Value),
) -> (Seed, Scope, AccountDispatchTarget) {
    let root = &seed.root;
    fs::create_dir_all(root.join("config")).unwrap();
    fs::create_dir_all(root.join(".claude/agents")).unwrap();
    if !root.join(".claude/agents/worker.md").exists() {
        fs::write(
            root.join(".claude/agents/worker.md"),
            "---\nexecution_backend: codex\n---\nFixture worker.\n",
        )
        .unwrap();
    }
    let mut config = json!({
        "native_policy":{"version":1,"brief_profile":{"name":"base_v1"}},
        "verifiers":{(VERIFIER):[fixture.path(VERIFIER)]},
        "timeout_seconds_range":[1,60],"require_review":true
    });
    configure(&mut config);
    fs::write(root.join(CONFIG), config.to_string()).unwrap();
    fs::write(root.join("brief.json"), json!({
        "version":2,"task_id":"sample","slice_id":"first","target_agent":"worker",
        "user_intent":"Sample request","expanded_goal":"fixture prompt","owned_scope":["nested/"],
        "verification_ids":[VERIFIER],"stop_conditions":["done"],
        "resume_state_ref":"tasks/dispatch/sample/first.json",
        "source_refs":{"task_spec":"spec.md","phase":"phase.md"}
    }).to_string()).unwrap();
    let request = Request {
        argv: &[],
        cwd: root,
        invoking_home: root,
        environment: &Default::default(),
        interpreter: Path::new(""),
        bridge_script: Path::new(""),
    };
    let args = executor_policy::merge(
        &json!({
            "dispatch":true,"dispatch_brief":"brief.json","model":"fixture","reasoning_effort":"low"
        }),
        &args,
    );
    let target = admit_account_dispatch(&request, args, root, &fixture.home, || {}).unwrap();
    let scope = Scope::from_test_checkout(&fixture.home, root);
    (seed, scope, target)
}

fn supply() -> Fixture {
    let fixture = Fixture::new();
    fixture.compile(VERIFIER, "int main(void) { return 0; }");
    fixture.codex();
    fixture
}

fn terminal_status(seed: &Seed) -> (String, Option<String>) {
    JobRegistry::open(&seed.root.join("tasks/jobs.db"))
        .unwrap()
        .connection()
        .query_row("SELECT status,stderr FROM jobs", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
}

#[test]
fn account_dispatch_refuses_late_registry_redirect_before_handoff() {
    let fixture = supply();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let (seed, scope, target) = setup(&fixture, json!({"background":true}));
        let outside = seed.temp.path().join("outside.db");
        let path = target.jobs_db.with_file_name(format!("jobs.db{suffix}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        let mut handed_off = false;
        let code = execute_account_dispatch(&scope, target, || handed_off = true);
        assert_eq!(code, 2);
        assert!(!handed_off, "handed off with redirected {path:?}");
        assert_eq!(fs::read_link(&path).unwrap(), outside);
        assert!(!outside.exists());
        assert!(!seed.root.join("tasks/dispatch").exists());
    }
}

// The legacy Git commands (including the unborn-HEAD probe) use process
// environment, independently of the environment passed to the provider.
fn isolated_oracle(test: &str) -> bool {
    const CHILD: &str = "MIR_DISPATCH_ORACLE_CHILD";
    let git_settings = [
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ];
    if let Some(root) = std::env::var_os(CHILD) {
        for (key, dir) in [
            ("HOME", "home"),
            ("XDG_CONFIG_HOME", "xdg"),
            ("XDG_CACHE_HOME", "xdg"),
            ("XDG_DATA_HOME", "xdg"),
            ("TMPDIR", "tmp"),
        ] {
            assert_eq!(
                PathBuf::from(std::env::var_os(key).unwrap()),
                Path::new(&root).join(dir)
            );
        }
        assert_eq!(
            std::env::var_os("PATH").unwrap(),
            std::env::join_paths([
                Path::new(&root).join("path"),
                "/usr/bin".into(),
                "/bin".into()
            ])
            .unwrap()
        );
        let mut inherited: Vec<_> = std::env::vars()
            .filter(|(key, _)| key.starts_with("GIT_"))
            .collect();
        inherited.sort();
        assert_eq!(inherited, git_settings.map(|(k, v)| (k.into(), v.into())));
        return true;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    for dir in ["home", "xdg", "tmp", "path"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    use std::os::unix::fs::PermissionsExt;
    for name in ["codex", "claude"] {
        let decoy = root.join("path").join(name);
        fs::write(&decoy, "#!/bin/sh\n: > \"$TMPDIR/decoy-ran\"\nexit 97\n").unwrap();
        fs::set_permissions(decoy, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("{}::{test}", module_path!().split_once("::").unwrap().1),
        ])
        .current_dir(&root)
        .env_clear()
        .env(CHILD, &root)
        .env(
            "PATH",
            std::env::join_paths([root.join("path"), "/usr/bin".into(), "/bin".into()]).unwrap(),
        )
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("xdg"))
        .env("XDG_CACHE_HOME", root.join("xdg"))
        .env("XDG_DATA_HOME", root.join("xdg"))
        .env("TMPDIR", root.join("tmp"))
        .envs(git_settings)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert!(!root.join("tmp/decoy-ran").exists());
    false
}

#[test]
fn account_resume_imports_s5_saved_null_controls() {
    const TEST: &str = "account_resume_imports_s5_saved_null_controls";
    if !isolated_oracle(TEST) {
        return;
    }
    let fixture = supply();
    let (seed, scope, target) = setup_with(Seed::new(), &fixture, json!({}), |config| {
        config["timeout_seconds_range"] = json!([1, 600]);
    });
    let db = target.jobs_db.clone();
    run_account_dispatch(&scope, target, |tree| modes(tree, &["rpc-fail"])).unwrap();
    let registry = JobRegistry::open(&db).unwrap();
    let (id, saved): (String, String) = registry
        .connection()
        .query_row(
            "SELECT job_id, dispatch_options_json FROM jobs WHERE status='failed'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let options: serde_json::Map<String, Value> = serde_json::from_str(&saved).unwrap();
    let mut non_null = options.clone();
    non_null.retain(|_, value| !value.is_null());
    let null_keys: Vec<_> = options
        .keys()
        .filter(|key| !non_null.contains_key(*key))
        .collect();
    assert_eq!(
        null_keys,
        [
            "artifacts_dir",
            "category",
            "change_id",
            "expect_changes",
            "finalize_lock_timeout",
            "max_codex_attempts",
            "stall_timeout",
            "timeout",
        ]
    );
    let mut cases = vec![("exact S5 row", saved)];
    for key in null_keys {
        let mut single_null = non_null.clone();
        single_null.insert(key.clone(), Value::Null);
        cases.push((key.as_str(), serde_json::to_string(&single_null).unwrap()));
    }
    let mut failures = Vec::new();
    for (case, saved) in cases {
        if case != "exact S5 row" {
            registry
                .connection()
                .execute("UPDATE jobs SET dispatch_options_json=?1", [&saved])
                .unwrap();
        }
        let flags = ["--job-id".into(), id.as_str().into()];
        match crate::executor_resume_cli::read_account_resume(&flags, &seed.root, &db) {
            Ok(imported) => {
                let args = imported.args;
                assert_eq!(args["expect_changes"], true, "{case}");
                assert_eq!(args["max_codex_attempts"], 1, "{case}");
                assert_eq!(args["finalize_lock_timeout"], 30, "{case}");
                assert_eq!(args["stall_timeout"], Value::Null, "{case}");
                if matches!(case, "exact S5 row" | "timeout") {
                    assert_eq!(args["timeout"], Value::Null, "{case}");
                }
            }
            Err(error) => failures.push(format!("{case}: {error:?}")),
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn account_dispatch_matches_pin_registry_rows() {
    if !isolated_oracle("account_dispatch_matches_pin_registry_rows") {
        return;
    }
    let fixture = supply();
    for (mode, stall) in [
        ("dispatch-edit", Value::Null),
        ("dispatch-edit", json!(30)),
        ("rpc-fail", Value::Null),
        ("unborn", Value::Null),
    ] {
        let compare = |account| {
            let seed = Seed::new();
            fs::create_dir(seed.root.join("tasks")).unwrap();
            fs::write(
                seed.root.join("tasks/tdd.json"),
                r#"{"sample":{"categories":{"test":{}}}}"#,
            )
            .unwrap();
            let mut args = json!({
                "change_id":"sample", "category":"test", "execution_backend":"codex",
            });
            if !stall.is_null() {
                args["stall_timeout"] = stall.clone();
            }
            let (seed, scope, target) = setup_with(seed, &fixture, args, |config| {
                config["native_policy"]["job_identity"] = json!({"name":"scope_capabilities_v1"});
            });
            let root = &seed.root;
            let digest = target.brief.sha256().to_owned();
            let registry = JobRegistry::open(&target.jobs_db).unwrap();
            for n in [1, 2] {
                registry.connection().execute(
                    "INSERT INTO jobs(job_id,change_id,category,repo_root,codex_args,timeout_seconds,cancel_requested,status,started_at) VALUES(?1,?1,'test',?2,'[]',600,0,'failed',?1)",
                    [format!("sample-{n}"), root.display().to_string()],
                ).unwrap();
            }
            let code = if mode == "dispatch-edit" { 0 } else { 1 };
            if account {
                let (outcome, _) = run_account_dispatch(&scope, target, |tree| {
                    modes(tree, &[mode, "dispatch-usage"])
                })
                .unwrap();
                if code == 1 {
                    assert_eq!(outcome.blocked_reason.as_deref(), Some("codex-outage"));
                }
            } else {
                if mode == "unborn" {
                    seed.git(&["symbolic-ref", "HEAD", "refs/heads/fixture-unborn"]);
                }
                let tmp = seed.temp.path().join("native-provider");
                fs::create_dir(&tmp).unwrap();
                let native_mode = if mode == "dispatch-edit" {
                    "native-dispatch-edit"
                } else {
                    mode
                };
                for name in [native_mode, "dispatch-usage"] {
                    fs::write(tmp.join(name), []).unwrap();
                }
                let env = BTreeMap::from([
                    (
                        "CODEX_BIN".into(),
                        fixture
                            .path("worker")
                            .with_file_name("codex")
                            .into_os_string(),
                    ),
                    (
                        "HOME".into(),
                        fixture.home.join("provider-home").into_os_string(),
                    ),
                    ("TMPDIR".into(), tmp.into_os_string()),
                ]);
                let mut hooks = CommandHooks::start_native(
                    crate::local_bridge::BridgeConfig {
                        interpreter: PathBuf::new(),
                        target_root: root.clone(),
                        bridge_script: PathBuf::new(),
                        environment: env.clone(),
                        timeout: Duration::from_secs(10),
                    },
                    root,
                )
                .unwrap()
                .map(Box::new);
                let mut args = target.args;
                // The native CLI accepts its validated-brief cache at the dispatch boundary.
                args["__native_brief"] = json!({
                    "path":target.brief.path(), "sha256":target.brief.sha256(),
                    "value":{"target_agent":target.brief.target_agent()},
                });
                assert_eq!(
                    dispatch_with_policy(root, &args, None, root, &env, &mut hooks, || {
                        Ok(executor_policy::load(root, &fixture.home, &BTreeMap::new()))
                    })
                    .unwrap(),
                    code
                );
            }
            let mut sql = registry
                .connection()
                .prepare("SELECT * FROM jobs WHERE change_id='sample'")
                .unwrap();
            let columns = sql
                .column_names()
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>();
            sql.query_row([], |row| {
                assert_eq!(row.get::<_, Option<String>>("target_agent")?, Some("worker".into()));
                assert!(row.get::<_, Option<String>>("agent_definition_path")?.is_some());
                assert!(row.get::<_, Option<String>>("agent_definition_sha256")?.is_some());
                let id: String = row.get("job_id")?;
                let options: String = row.get("dispatch_options_json")?;
                let options = options.replace(root.to_str().unwrap(), "<root>")
                    .replace(&digest, "<digest>");
                let expected = r#"{"allow_paths": ["nested/"], "artifacts_dir": null, "brief_sha256": "<digest>", "category": "test", "change_id": "sample", "dispatch_brief": "<root>/brief.json", "execution_backend": "codex", "expect_changes": null, "finalize_lock_timeout": null, "max_codex_attempts": null, "model": "fixture", "reasoning_effort": "low", "stall_timeout": <stall>, "timeout": null, "verify_cmds": ["git-diff-check"]}"#;
                assert_eq!(options, expected.replace("<stall>", &stall.to_string()), "{account} {mode}");
                if mode == "unborn" {
                    let reason: String = row.get("stderr")?;
                    assert!(reason.contains("'rev-parse', 'HEAD'"), "{reason}");
                }
                columns
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        use rusqlite::types::Value as Sql;
                        Ok(match row.get::<_, Sql>(i)? {
                            Sql::Text(text)
                                if ["started_at", "completed_at"].contains(&name.as_str()) =>
                            {
                                assert_eq!(text.len(), 32);
                                assert!(text.ends_with("+00:00"));
                                Sql::Text("<timestamp>".into())
                            }
                            Sql::Text(text) => Sql::Text(
                                text.replace(&id, "<id>")
                                    .replace(root.to_str().unwrap(), "<root>"),
                            ),
                            value => value,
                        })
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
        };
        if mode == "unborn" {
            compare(false);
        } else {
            assert_eq!(compare(true), compare(false), "{mode}");
        }
    }
}

#[test]
fn account_dispatch_checks_db_at_use_and_before_projection() {
    use std::os::unix::fs::symlink;
    let fixture = supply();
    for suffix in ["-journal", "-wal", "-shm"] {
        for after_open in [false, true] {
            let (seed, scope, target) = setup(&fixture, json!({}));
            let slot = seed.root.join(format!("tasks/jobs.db{suffix}"));
            let outside = seed.temp.path().join("untouched");
            fs::write(&outside, b"outside").unwrap();
            let mut running_db = None;
            let db = target.jobs_db.clone();
            let result = if after_open {
                run_account_dispatch(&scope, target, |_| {
                    running_db = Some(fs::read(&db).unwrap());
                    symlink(&outside, &slot).unwrap();
                })
            } else {
                fs::create_dir_all(slot.parent().unwrap()).unwrap();
                symlink(&outside, &slot).unwrap();
                run_account_dispatch(&scope, target, |_| panic!("allocated with an unsafe DB"))
            };
            assert!(result.is_err());
            assert_eq!(fs::read_link(slot).unwrap(), outside);
            assert_eq!(fs::read(outside).unwrap(), b"outside");
            assert_eq!(fs::read(db).ok(), running_db);
        }
    }
}

#[test]
fn account_dispatch_registry_reads_refuse_drift() {
    use std::os::unix::fs::symlink;
    let fixture = supply();
    for drift in ["sidecar", "database", "parent"] {
        let (seed, _, target) = setup(&fixture, json!({}));
        let path = &target.jobs_db;
        let registry = AccountRegistry::open(&seed.root, path).unwrap();
        assert!(!registry.job_exists("missing").unwrap());
        assert_eq!(registry.prior_failures("sample").unwrap(), 0);
        match drift {
            "sidecar" => symlink(path, path.with_file_name("jobs.db-wal")).unwrap(),
            "database" => {
                fs::rename(path, path.with_file_name("original.db")).unwrap();
                fs::write(path, "").unwrap();
            }
            "parent" => {
                let parent = path.parent().unwrap();
                fs::rename(parent, seed.root.join("original-tasks")).unwrap();
                fs::create_dir(parent).unwrap();
                fs::rename(seed.root.join("original-tasks/jobs.db"), path).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(
            matches!(
                registry.job_exists("missing"),
                Err(AccountDispatchError::Gate(DispatchGateError::Scope))
            ),
            "{drift}"
        );
        assert!(
            matches!(
                registry.prior_failures("sample"),
                Err(AccountDispatchError::Gate(DispatchGateError::Scope))
            ),
            "{drift}"
        );
    }
}

#[test]
fn account_dispatch_warning_failure_follows_legacy_phase() {
    if !isolated_oracle("account_dispatch_warning_failure_follows_legacy_phase") {
        return;
    }
    use crate::executor_resume_cli::{AccountResumeRefusal, read_account_resume};

    let fixture = supply();
    for policy in [false, true] {
        let (seed, scope, mut target) = setup(&fixture, json!({}));
        if policy {
            target.route_warning.clear();
            target.policy_warning = "[mir policy] fixture warning\n".into();
        }
        let warning = if policy {
            target.policy_warning.clone()
        } else {
            target.route_warning = "[mir_executor] fixture route warning\n".into();
            target.route_warning.clone()
        };
        let mut stream = Vec::new();
        let result = run_account_dispatch_with_output(
            &scope,
            target,
            |text, error| {
                assert!(error);
                stream.push(text.to_owned());
                if stream.len() == 1 {
                    assert_eq!(text, warning);
                    assert_eq!(seed.root.join("tasks/jobs.db").exists(), policy);
                    return Err(io::Error::other("fixture warning write failed"));
                }
                Ok(())
            },
            |_| panic!("warning failure must stop before allocation"),
            |_, _| {},
        );
        assert!(matches!(result, Err(AccountDispatchError::Output(_))));
        if policy {
            assert_eq!(
                stream[1],
                "[mir_executor] dispatch failed: fixture warning write failed\n"
            );
            assert_eq!(
                terminal_status(&seed),
                ("failed".into(), Some("fixture warning write failed".into()))
            );
            let db = seed.root.join("tasks/jobs.db");
            let connection = rusqlite::Connection::open(&db).unwrap();
            let (id, saved): (String, String) = connection
                .query_row(
                    "SELECT job_id, dispatch_options_json FROM jobs
                     WHERE execution_backend IS NULL AND resolved_model IS NULL
                       AND resolved_reasoning_effort IS NULL",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            let mut options: Value = serde_json::from_str(&saved).unwrap();
            assert_eq!(options["execution_backend"], "codex");
            let flags = ["--job-id".into(), id.into()];
            let imported = read_account_resume(&flags, &seed.root, &db).unwrap();
            for key in ["execution_backend", "model", "reasoning_effort"] {
                assert_eq!(imported.args[key], options[key], "{key}");
            }
            // Keep the real row and change only its backend selectors.
            for (row_backend, saved_backend) in [
                (Some("claude"), Some("codex")),
                (Some("codex"), Some("claude")),
                (None, Some("claude")),
                (None, None),
            ] {
                if let Some(backend) = saved_backend {
                    options["execution_backend"] = json!(backend);
                } else {
                    options.as_object_mut().unwrap().remove("execution_backend");
                }
                connection
                    .execute(
                        "UPDATE jobs SET execution_backend=?1, dispatch_options_json=?2",
                        rusqlite::params![row_backend, options.to_string()],
                    )
                    .unwrap();
                assert_eq!(
                    read_account_resume(&flags, &seed.root, &db).unwrap_err(),
                    AccountResumeRefusal::Compatibility,
                    "{row_backend:?}, {saved_backend:?}"
                );
            }
        } else {
            assert_eq!(stream.len(), 1);
            assert!(!seed.root.join("tasks/jobs.db").exists());
        }
    }
}

#[test]
fn account_dispatch_blocked_hint_precedes_status_write() {
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({}));
    let db = target.jobs_db.clone();
    let mut stream = Vec::new();
    let result = run_account_dispatch_with_output(
        &scope,
        target,
        |text, error| {
            assert!(error);
            if text.starts_with("[DISPATCH] blocked;") {
                let (status, metadata): (String, String) = rusqlite::Connection::open(&db)
                    .unwrap()
                    .query_row("SELECT status, ai_run_metadata FROM jobs", [], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .unwrap();
                assert_eq!(status, "running");
                assert!(metadata.contains("\"mcp_protocol\""));
            }
            stream.push(text.to_owned());
            Ok(())
        },
        |tree| {
            modes(tree, &["rpc-fail"]);
            rusqlite::Connection::open(&db)
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER refuse_terminal BEFORE UPDATE ON jobs
                 WHEN NEW.stdout LIKE 'artifacts=%' BEGIN
                   SELECT RAISE(FAIL, 'fixture status write failed');
                 END;",
                )
                .unwrap();
        },
        |_, _| {},
    );
    assert!(matches!(result, Err(AccountDispatchError::Registry(_))));
    assert_eq!(stream.len(), 2);
    assert!(stream[0].starts_with("[DISPATCH] blocked; inspect the job artifacts"));
    assert!(stream[1].contains("dispatch failed: fixture status write failed"));
    assert_eq!(terminal_status(&seed).0, "failed");
}

#[test]
fn account_dispatch_pending_interrupt_preserves_registry_tail_writes() {
    use crate::executor_process_unix::TEST_INTERRUPTION;
    if !isolated_oracle("account_dispatch_pending_interrupt_preserves_registry_tail_writes") {
        return;
    }
    let fixture = supply();
    for refuse_status in [false, true] {
        let (seed, scope, target) = setup(&fixture, json!({}));
        let db = target.jobs_db.clone();
        let mut frames = Vec::new();
        let result = run_account_dispatch_with_output(
            &scope,
            target,
            |text, error| {
                if text.starts_with("[DISPATCH] blocked;") {
                    TEST_INTERRUPTION.set(Some(libc::SIGINT));
                }
                frames.push((text.to_owned(), error));
                Ok(())
            },
            |tree| {
                modes(tree, &["rpc-fail"]);
                if refuse_status {
                    rusqlite::Connection::open(&db)
                        .unwrap()
                        .execute_batch(
                            "CREATE TRIGGER refuse_terminal BEFORE UPDATE ON jobs
                         WHEN NEW.stdout LIKE 'artifacts=%' BEGIN
                           SELECT RAISE(FAIL, 'fixture status write failed');
                         END;",
                        )
                        .unwrap();
                }
            },
            |_, _| {},
        );
        TEST_INTERRUPTION.set(None);
        assert!(frames[0].0.starts_with("[DISPATCH] blocked;"));
        if refuse_status {
            assert!(
                matches!(result, Err(AccountDispatchError::Interrupted)),
                "{result:?}"
            );
            assert_eq!(frames.len(), 1);
            assert_eq!(terminal_status(&seed), ("running".into(), None));
            let registry = JobRegistry::open(&db).unwrap();
            let metadata: String = registry
                .connection()
                .query_row("SELECT ai_run_metadata FROM jobs", [], |row| row.get(0))
                .unwrap();
            assert!(metadata.contains("\"mcp_protocol\""));
        } else {
            assert!(result.is_ok(), "{result:?}");
            assert_eq!(frames.len(), 3);
            assert_eq!(terminal_status(&seed).0, "failed");
        }
    }
}

#[test]
fn account_dispatch_summary_stops_after_failed_write() {
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({}));
    let mut summaries = 0;
    let result = run_account_dispatch_with_output(
        &scope,
        target,
        |_, error| {
            if error {
                return Ok(());
            }
            summaries += 1;
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        },
        |tree| modes(tree, &["dispatch-edit"]),
        |_, _| {},
    );
    assert!(
        matches!(result, Err(AccountDispatchError::SummaryOutput)),
        "{result:?}"
    );
    assert_eq!(summaries, 1);
    assert_eq!(terminal_status(&seed).0, "completed");
}

#[test]
fn account_dispatch_verifier_lost_proof_blocks_registry_projection() {
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({}));
    // The provider probe also uses this seam. Arm it only after the worker
    // has been confirmed, at the transition to codex_completed.
    let result = run_account_dispatch_with_output(
        &scope,
        target,
        |_, _| Ok(()),
        |tree| modes(tree, &["dispatch-edit", "count-spawns"]),
        |_, state| {
            if state == "codex_completed" {
                ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(true);
            }
        },
    );
    ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(false);
    assert!(
        matches!(
            result,
            Err(AccountDispatchError::Worktree(
                AccountWorktreeFailure::GroupUnconfirmed
            ))
        ),
        "{result:?}"
    );
    assert_eq!(
        terminal_status(&seed),
        ("blocked".into(), Some("group-unconfirmed".into()))
    );
    assert!(!seed.root.join("tasks/dispatch").exists());
    let tree = fs::read_dir(seed.root.join(".mir/dispatch-worktrees"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read(tree.join(".mir-dispatch/tmp/transport-spawns")).unwrap(),
        b"spawn\n"
    );
    assert!(!tree.join(".mir-dispatch/reviewer.json").exists());
    assert!(
        fs::read_dir(seed.root.join(".mir/dispatch-verify"))
            .unwrap()
            .next()
            .is_some()
    );
    assert_eq!(
        fs::read(seed.root.join("nested/text")).unwrap(),
        b"tracked text\n"
    );
}

fn modes(tree: &Path, modes: &[&str]) {
    let tmp = tree.join(".mir-dispatch/tmp");
    fs::create_dir_all(&tmp).unwrap();
    for mode in modes {
        fs::write(tmp.join(mode), "").unwrap();
    }
}

fn refused_before_allocation(
    seed: &Seed,
    scope: &Scope,
    target: AccountDispatchTarget,
) -> AccountDispatchError {
    let registered = seed.git(&["worktree", "list", "--porcelain"]);
    let branches = seed.git(&["for-each-ref", "refs/heads/mir-dispatch"]);
    let error =
        run_account_dispatch(scope, target, |_| panic!("allocated on refusal")).unwrap_err();
    assert_eq!(seed.git(&["worktree", "list", "--porcelain"]), registered);
    assert_eq!(
        seed.git(&["for-each-ref", "refs/heads/mir-dispatch"]),
        branches
    );
    for path in [
        ".mir/dispatch-worktrees",
        ".mir/dispatch-verify",
        "tasks/dispatch",
        "tasks/jobs.db",
        "tasks/jobs.db-journal",
        "tasks/jobs.db-wal",
        "tasks/jobs.db-shm",
    ] {
        assert!(seed.root.join(path).symlink_metadata().is_err(), "{path}");
    }
    error
}

#[test]
fn account_dispatch_refuses_invalid_options_before_allocation() {
    let fixture = supply();
    for args in [
        json!({"timeout":61}),
        json!({"max_codex_attempts":0}),
        json!({"max_codex_attempts":3}),
    ] {
        let (seed, scope, target) = setup_with(Seed::new(), &fixture, args, |config| {
            config["max_codex_attempts_cap"] = json!(2);
        });
        assert!(matches!(
            refused_before_allocation(&seed, &scope, target),
            AccountDispatchError::Dispatch(executor_dispatch::Error::Local(_))
        ));
    }
    for key in ["model", "reasoning_effort"] {
        let (seed, scope, mut target) = setup(&fixture, json!({}));
        target.args[key] = json!(" ");
        assert!(matches!(
            refused_before_allocation(&seed, &scope, target),
            AccountDispatchError::Gate(DispatchGateError::Policy(message))
                if message.contains("explicit model and reasoning effort")
        ));
    }
}

#[test]
fn account_dispatch_refuses_provider_supply_before_allocation() {
    for missing_image in [true, false] {
        let fixture = supply();
        let (seed, scope, target) = setup(&fixture, json!({}));
        if missing_image {
            fs::remove_file(fixture.path("worker").with_file_name("codex")).unwrap();
        } else {
            fs::remove_dir(fixture.home.join("provider-home/.codex")).unwrap();
        }
        assert!(matches!(
            refused_before_allocation(&seed, &scope, target),
            AccountDispatchError::Gate(DispatchGateError::Supply)
        ));
    }
}

#[test]
fn account_dispatch_refuses_stale_verifier_before_allocation() {
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({}));
    let verifier = fixture.path(VERIFIER);
    let mut bytes = fs::read(&verifier).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(verifier, bytes).unwrap();
    assert!(matches!(
        refused_before_allocation(&seed, &scope, target),
        AccountDispatchError::Gate(DispatchGateError::Supply)
    ));
}

#[test]
fn account_dispatch_refuses_unavailable_review_before_allocation() {
    let fixture = supply();
    for setting in [None, Some(json!(false)), Some(json!("true"))] {
        let (seed, scope, mut target) = setup(&fixture, json!({}));
        // Exercise the runtime guard with a target that bypassed form admission.
        let path = seed.root.join(CONFIG);
        let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        if let Some(setting) = setting {
            config["require_review"] = setting;
        } else {
            config.as_object_mut().unwrap().remove("require_review");
        }
        fs::write(path, config.to_string()).unwrap();
        target.local = crate::executor_target_policy::dispatch_config(&seed.root).unwrap();
        assert!(matches!(
            refused_before_allocation(&seed, &scope, target),
            AccountDispatchError::Gate(DispatchGateError::Policy(reason)) if reason == "reviewer-missing"
        ));
    }
}

#[test]
fn account_dispatch_preparation_reports_malformed_config_as_policy() {
    let seed = Seed::new();
    fs::create_dir(seed.root.join("config")).unwrap();
    fs::write(seed.root.join(CONFIG), "[]").unwrap();
    assert!(matches!(
        crate::executor_target_policy::dispatch_config(&seed.root),
        Err(DispatchGateError::Policy(message)) if message.contains("JSON object")
    ));
}

#[test]
fn account_dispatch_refuses_pointer_drift_before_allocation() {
    let fixture = supply();
    let seed = Seed::separate();
    let admin = seed.temp.path().join("common");
    let second = Seed::new();
    let (seed, scope, target) = setup_with(seed, &fixture, json!({}), |_| {});
    let marker = seed.root.join(".git");
    let identity = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&marker).unwrap());
    fs::write(
        &marker,
        format!("gitdir: {}\n", second.root.join(".git").display()),
    )
    .unwrap();
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(&fs::metadata(&marker).unwrap()),
        identity
    );
    assert!(matches!(
        refused_before_allocation(&seed, &scope, target),
        AccountDispatchError::Gate(DispatchGateError::Scope)
    ));
    assert!(!admin.join("worktrees").exists());
}

#[test]
fn account_dispatch_refuses_checkout_drift_after_worker() {
    let fixture = supply();
    let seed = Seed::separate();
    let (seed, scope, target) = setup_with(seed, &fixture, json!({}), |_| {});
    // Both spellings resolve to the same Git directory, so the allocated
    // handle still matches. The admission stamp must catch the new bytes.
    let (result, checks) = capture(|| {
        run_account_dispatch(&scope, target, |tree| {
            let marker = seed.root.join(".git");
            let text = fs::read_to_string(&marker).unwrap();
            fs::write(marker, text.strip_suffix('\n').unwrap()).unwrap();
            modes(tree, &["dispatch-edit"]);
        })
    });
    assert!(matches!(
        result,
        Err(AccountDispatchError::Gate(DispatchGateError::Scope))
    ));
    assert!(!checks.contains(&Check::Read(seed.root.join(CONFIG))));
    assert!(!seed.root.join("tasks/dispatch").exists());
}

#[test]
fn account_dispatch_refuses_status_growth_before_write() {
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({}));
    let tree = std::cell::OnceCell::new();
    let status = format!(r#"{{"state":"created","text":"{}"}}"#, "a".repeat(65_500));
    assert!(status.len() < 65_536);
    let result = run_account_dispatch(&scope, target, |path| {
        tree.set(path.to_owned()).unwrap();
        fs::write(path.join(".mir-dispatch/status.json"), &status).unwrap();
    });
    assert!(matches!(
        result,
        Err(AccountDispatchError::Worktree(AccountWorktreeFailure::Io(error)))
            if error.kind() == io::ErrorKind::FileTooLarge
    ));
    assert_eq!(
        fs::read_to_string(tree.get().unwrap().join(".mir-dispatch/status.json")).unwrap(),
        status
    );
    assert!(!seed.root.join("tasks/dispatch").exists());
}

fn assert_created(tree: &Path) {
    let id = tree.file_name().unwrap().to_str().unwrap();
    let status = fs::read_to_string(tree.join(".mir-dispatch/status.json")).unwrap();
    let base = serde_json::from_str::<Value>(&status).unwrap()["base_commit"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(base.len(), 40);
    assert_eq!(
        status,
        format!(
            "{{\n  \"dispatch_id\": \"{id}\",\n  \"state\": \"created\",\n  \"base_commit\": \"{base}\"\n}}\n"
        )
    );
}

fn normalize_durations(mut text: String) -> String {
    let mut offset = 0;
    let field = "\"duration_s\": ";
    while let Some(found) = text[offset..].find(field) {
        let start = offset + found + field.len();
        let end = start + text[start..].find(',').unwrap();
        let duration: f64 = text[start..end].parse().unwrap();
        assert!(duration.is_finite() && duration >= 0.0);
        text.replace_range(start..end, "0");
        offset = start + 1;
    }
    text
}

fn assert_terminal_frames(archived: &Path, wt: &DispatchWorktree, mode: &str) {
    const RPC_PROGRESS: &str = r#"{"transport": "app-server", "event": "progress", "duration_s": 0, "method": "sample/progress"}"#;
    const RPC_FAILURE: &str = r#"{"exit_code": 1, "duration_s": 0, "error_sig": "05d9e1df1eb3", "transport": "app-server", "threadId": null, "lane_unavailable": false}"#;
    const INIT_FAILURE: &str = r#"{"exit_code": 1, "duration_s": 0, "error_sig": "a427b5a09c26", "transport": "app-server", "lane_unavailable": false}"#;
    const USAGE: &str = r#"{"transport": "app-server", "event": "progress", "duration_s": 0, "method": "thread/tokenUsage/updated"}"#;
    const TURN: &str = r#"{"transport": "app-server", "event": "progress", "duration_s": 0, "method": "turn/completed"}"#;
    const SUCCESS: &str = r#"{"exit_code": 0, "duration_s": 0, "error_sig": "", "transport": "app-server", "threadId": "sample-thread", "lane_unavailable": false}"#;
    const RPC_FAILED: &str = r#"{"kind": "codex_failure", "dispatch_id": "<id>", "attempt": 1, "exit_code": 1, "error_sig": "05d9e1df1eb3", "lane_unavailable": false, "retryable": true}"#;
    const INIT_FAILED: &str = r#"{"kind": "codex_failure", "dispatch_id": "<id>", "attempt": 1, "exit_code": 1, "error_sig": "a427b5a09c26", "lane_unavailable": false, "retryable": true}"#;
    const EXHAUSTED: &str = r#"{"kind": "retry_exhausted", "dispatch_id": "<id>", "attempts": 1}"#;
    const DONE: &str = r#"{"kind": "codex_success", "dispatch_id": "<id>", "attempt": 1}"#;
    const RETRIED: &str = r#"{"kind": "codex_success", "dispatch_id": "<id>", "attempt": 2}"#;
    const BLOCKED: &str = r#"{"dispatch_id": "<id>", "state": "blocked", "base_commit": "<commit>", "attempts": 1, "reason": "retry-exhausted"}"#;
    const COMPLETED: &str = r#"{"dispatch_id": "<id>", "state": "codex_completed", "base_commit": "<commit>", "attempt": 1}"#;
    const COMPLETED_RETRY: &str = r#"{"dispatch_id": "<id>", "state": "codex_completed", "base_commit": "<commit>", "attempt": 2}"#;
    let (status, provider, dispatch): (_, &[_], &[_]) = match mode {
        "rpc-fail" => (
            BLOCKED,
            &[RPC_PROGRESS, RPC_FAILURE],
            &[RPC_FAILED, EXHAUSTED],
        ),
        "initialize-error" => (BLOCKED, &[INIT_FAILURE], &[INIT_FAILED, EXHAUSTED]),
        "retry" => (
            COMPLETED_RETRY,
            &[RPC_PROGRESS, RPC_FAILURE, TURN, SUCCESS],
            &[RPC_FAILED, RETRIED],
        ),
        _ => (COMPLETED, &[USAGE, TURN, SUCCESS], &[DONE]),
    };
    let read = |name| fs::read_to_string(archived.join(name)).unwrap();
    let normalize = |text: String| {
        text.replace(&wt.dispatch_id, "<id>")
            .replace(&wt.base_commit, "<commit>")
    };
    assert_eq!(
        normalize(read("status.json")),
        format!("{status}\n"),
        "{mode}"
    );
    assert_eq!(
        normalize_durations(read("events.jsonl")),
        provider.join("\n") + "\n",
        "{mode}"
    );
    assert_eq!(
        normalize(read("dispatch-events.jsonl")),
        dispatch.join("\n") + "\n",
        "{mode}"
    );
}

#[test]
fn account_dispatch_matches_pin_terminal_tree_and_finalize() {
    if !isolated_oracle("account_dispatch_matches_pin_terminal_tree_and_finalize") {
        return;
    }
    let fixture = supply();
    for (mode, reason) in [
        ("dispatch-edit", "approved"),
        ("dispatch-long-progress", "approved"),
        ("rpc-fail", "retry-exhausted"),
        ("initialize-error", "retry-exhausted"),
        ("none", "empty-diff fail-closed"),
        ("review-negative", "fixture-rejected"),
    ] {
        let setup_case = || {
            setup_with(Seed::new(), &fixture, json!({}), |config| {
                if mode == "rpc-fail" {
                    config["native_policy"]["result_policy"] =
                        json!({"attempt_artifact":"result_json"});
                }
            })
        };
        let (seed, scope, target) = setup_case();
        let digest = crate::digest::sha256(&fs::read(target.brief.path()).unwrap());
        fs::write(target.brief.path(), b"changed after admission").unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let (pin_seed, _, pin_target) = setup_case();
        let pin_root = &pin_target.root;
        let root = &seed.root;
        let setup_tree = |tree: &Path| {
            assert_created(tree);
            modes(tree, &[mode, "dispatch-usage"]);
            if matches!(mode, "review-negative" | "dispatch-long-progress") {
                modes(tree, &["dispatch-edit"]);
            }
        };
        let mut raw_status = Vec::new();
        let (actual, finalized) = run_account_dispatch_with_output(
            &scope,
            target,
            |text, error| {
                let stream = if error { &mut stderr } else { &mut stdout };
                stream
                    .extend(crate::executor_text::encode(text, error, stream.is_empty()).unwrap());
                Ok(())
            },
            setup_tree,
            |path, state| {
                if matches!(state, "codex_completed" | "codex_failed" | "blocked") {
                    raw_status.push((state.to_owned(), fs::read_to_string(path).unwrap()));
                }
            },
        )
        .unwrap();
        let actual_wt = actual.worktree.as_ref().unwrap();
        let id = &actual_wt.dispatch_id;
        let suffixes = if matches!(mode, "rpc-fail" | "initialize-error") {
            vec![
                ("codex_failed", ",\n  \"attempts\": 1"),
                (
                    "blocked",
                    ",\n  \"attempts\": 1,\n  \"reason\": \"retry-exhausted\"",
                ),
            ]
        } else {
            vec![("codex_completed", ",\n  \"attempt\": 1")]
        };
        let expected: Vec<_> = suffixes.iter().map(|(state, suffix)| {
            ((*state).to_owned(), format!(
                "{{\n  \"dispatch_id\": \"{id}\",\n  \"state\": \"{state}\",\n  \"base_commit\": \"{}\"{suffix}\n}}\n",
                actual_wt.base_commit
            ))
        }).collect();
        assert_eq!(raw_status, expected, "{mode}");
        assert_eq!(id.len(), 32);
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        let executable = fixture.path("worker").with_file_name("codex");
        let command = |tree: &Path| {
            let mut cmd = Command::new(&executable);
            cmd.arg("app-server")
                .current_dir(tree)
                .env_clear()
                .env("HOME", fixture.home.join("provider-home"))
                .env("TMPDIR", tree.join(".mir-dispatch/tmp"));
            cmd
        };
        let mut options = DispatchOptions::new(pin_root, id);
        options.brief_text = pin_target.brief.prompt().into();
        options.worktrees_root = Some(pin_seed.temp.path().to_owned());
        let pin =
            executor_dispatch::run_dispatch(&options, &mut DispatchContext::default(), |wt, _| {
                setup_tree(&wt.path);
                let mut request = CodexRequest::new(&options.brief_text, &wt.path);
                request.model = Some("fixture");
                request.reasoning_effort = Some("low");
                provider::codex_attempt(
                    command(&wt.path),
                    provider::codex_call_options(pin_root, &request).unwrap(),
                    Duration::from_secs(15),
                    Duration::from_secs(1),
                    Some(&wt.path.join(".mir-dispatch/events.jsonl")),
                )
                .map_err(|error| executor_dispatch::Error::Runner(error.to_string()))
            })
            .unwrap();
        let pin_final = executor_finalize::finalize_dispatch(
            pin.worktree.as_ref().unwrap(),
            &pin,
            &FinalizeOptions {
                gate: GateOptions {
                    allowlist: vec!["nested/".into()],
                    verification_commands: vec![VERIFIER.into()],
                    ..Default::default()
                },
                ..Default::default()
            },
            Some(&mut |wt, changed| {
                executor_review::review(
                    command(&wt.path),
                    pin_root,
                    &wt.path,
                    changed,
                    None,
                    &mut |attempt, _| Ok(attempt),
                )
                .map(|review| review.evidence)
                .map_err(|error| executor_finalize::Error::Invalid(error.to_string()))
            }),
            None,
        )
        .unwrap();
        assert_eq!(
            (
                &actual.status,
                actual.exit_code,
                &actual.stdout,
                &actual.model_id,
                &actual.tokens_used,
                &actual.stderr,
                actual.attempts,
                &actual.blocked_reason,
                &actual.mcp_protocol,
                actual.fell_back,
            ),
            (
                &pin.status,
                pin.exit_code,
                &pin.stdout,
                &pin.model_id,
                &pin.tokens_used,
                &pin.stderr,
                pin.attempts,
                &pin.blocked_reason,
                &pin.mcp_protocol,
                pin.fell_back,
            ),
            "{mode}"
        );
        assert_eq!(
            (
                &finalized.action,
                &finalized.reason,
                &finalized.merged_files
            ),
            (
                &pin_final.action,
                &pin_final.reason,
                &pin_final.merged_files
            ),
            "{mode}"
        );
        assert!(finalized.reason.contains(reason), "{mode}: {finalized:?}");
        let path = |root: &Path, name: &str| root.join("tasks/dispatch").join(id).join(name);
        let merged = matches!(mode, "dispatch-edit" | "dispatch-long-progress");
        if mode == "dispatch-long-progress" {
            for root in [root, pin_root] {
                let log = fs::read_to_string(path(root, "events.jsonl")).unwrap();
                assert!(log.len() > 1024 * 1024);
                assert_eq!(
                    log.matches("\"method\": \"sample/progress\"").count(),
                    12_000
                );
            }
        } else {
            assert_terminal_frames(&root.join("tasks/dispatch").join(id), actual_wt, mode);
        }
        for name in [
            "status.json",
            "events.jsonl",
            "dispatch-events.jsonl",
            "brief.md",
        ] {
            let read = |root: &Path, base: &str| {
                let content = fs::read_to_string(path(root, name)).unwrap();
                if name == "events.jsonl" {
                    normalize_durations(content)
                } else {
                    content.replace(base, "<commit>")
                }
            };
            assert_eq!(
                read(root, &actual_wt.base_commit),
                read(pin_root, &pin.worktree.as_ref().unwrap().base_commit),
                "{mode} {name}"
            );
        }
        let db = root.join("tasks/jobs.db");
        assert!(db.is_file(), "missing terminal row for {mode}");
        let registry = JobRegistry::open(&db).unwrap();
        let (options, metadata, started, completed, route): (String, String, String, String, String) =
            registry.connection().query_row(
                "SELECT dispatch_options_json,ai_run_metadata,started_at,completed_at,execution_backend||':'||resolved_model||':'||resolved_reasoning_effort FROM jobs WHERE job_id=?",
                [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            ).unwrap();
        assert_eq!(route, "codex:fixture:low");
        assert!(started.ends_with("+00:00") && completed >= started);
        assert_eq!(
            serde_json::from_str::<Value>(&options).unwrap()["brief_sha256"],
            digest
        );
        assert_eq!(
            serde_json::from_str::<Value>(&metadata).unwrap()["dispatch_ids"],
            json!([id])
        );
        let row = registry
            .connection()
            .query_row(
                "SELECT status, exit_code, stdout FROM jobs WHERE job_id=?",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i32>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            row,
            (
                if merged { "completed" } else { "failed" }.into(),
                if merged { 0 } else { 1 },
                format!("artifacts=tasks/dispatch/{id}"),
            )
        );
        assert!(!pin_root.join("tasks/jobs.db").exists());
        let warning = "";
        if merged {
            assert_eq!(stdout, b"[DISPATCH] status=completed attempts=1 fell_back=False reason=None\n[FINALIZE] action=merged reason='approved' merged=['nested/text']\n");
            assert_eq!(stderr, warning.as_bytes());
        } else if mode == "rpc-fail" {
            assert_eq!(stdout, b"[DISPATCH] status=blocked attempts=1 fell_back=False reason='retry-exhausted'\n[FINALIZE] action=preserved reason='retry-exhausted' merged=[]\n");
            assert_eq!(stderr, format!("{warning}[DISPATCH] blocked; inspect the job artifacts under tasks/dispatch/{id} for the failing step\n").into_bytes());
            let reason: String = registry
                .connection()
                .query_row("SELECT stderr FROM jobs", [], |r| r.get(0))
                .unwrap();
            assert_eq!(reason.as_bytes(), b"dispatch_status=blocked dispatch_reason=retry-exhausted finalize_action=preserved finalize_reason=retry-exhausted blocked_reason=retry-exhausted");
        }
        let reviewer = |root| path(root, "reviewer.json");
        if merged || mode == "review-negative" {
            assert_eq!(
                fs::read(reviewer(root)).unwrap(),
                fs::read(reviewer(pin_root)).unwrap()
            );
        } else {
            for root in [root, pin_root] {
                let error = fs::read(reviewer(root)).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::NotFound, "{mode}");
            }
        }
        if mode == "rpc-fail" {
            let archived = fs::read(path(root, "result.json")).unwrap();
            assert_eq!(archived, fs::read(path(pin_root, "result.json")).unwrap());
            assert_eq!(
                fs::read(&actual_wt.result_path).unwrap(),
                fs::read(&pin.worktree.as_ref().unwrap().result_path).unwrap()
            );
        }
    }
}

#[test]
fn account_dispatch_matches_pin_confirms_retry_or_retains_uncertainty() {
    let fixture = supply();
    for uncertain in [true, false] {
        let (seed, scope, target) = setup(&fixture, json!({"max_codex_attempts":BUDGET}));
        let tree = std::cell::OnceCell::new();
        ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
        ACCOUNT_PROVIDER_PROBE_FAILS.set(uncertain);
        AFTER_SUPPLY_RECHECK.set(Some(|_| {
            assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), 0);
            AFTER_SUPPLY_RECHECK.set(Some(|_| {
                assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), 1)
            }));
        }));
        let outcome = run_account_dispatch(&scope, target, |path| {
            assert_created(path);
            tree.set(path.to_owned()).unwrap();
            modes(path, &["count-spawns", "rpc-fail-once"]);
        });
        ACCOUNT_PROVIDER_PROBE_FAILS.set(false);
        AFTER_SUPPLY_RECHECK.set(None);
        if uncertain {
            assert!(matches!(
                outcome,
                Err(AccountDispatchError::Worker(
                    AccountWorkerError::GroupUnconfirmed(..)
                ))
            ));
            let tree = tree.into_inner().unwrap();
            assert_eq!(
                fs::read_to_string(tree.join(".mir-dispatch/tmp/transport-spawns")).unwrap(),
                "spawn\n"
            );
            assert!(!tree.join(".mir-dispatch/dispatch-events.jsonl").exists());
            assert!(!seed.root.join("tasks/dispatch").exists());
        } else {
            let (outcome, _) = outcome.unwrap();
            assert_eq!(outcome.attempts, 2);
            assert_eq!(outcome.status, "completed");
            let wt = outcome.worktree.unwrap();
            assert_terminal_frames(
                &seed.root.join("tasks/dispatch").join(&wt.dispatch_id),
                &wt,
                "retry",
            );
        }
        if uncertain {
            assert_eq!(
                terminal_status(&seed),
                ("blocked".into(), Some("group-unconfirmed".into()))
            );
        }
    }
}

#[test]
fn account_dispatch_refuses_config_drift() {
    let fixture = supply();
    for drift in ["replaced", "rewritten", "removed"] {
        let (seed, scope, target) = setup(&fixture, json!({}));
        let config = seed.root.join(CONFIG);
        let (result, checks) = capture(|| {
            run_account_dispatch(&scope, target, |_| match drift {
                "replaced" => {
                    let replacement = config.with_extension("replacement");
                    fs::write(&replacement, fs::read(&config).unwrap()).unwrap();
                    fs::rename(replacement, &config).unwrap();
                }
                "rewritten" => {
                    use std::os::unix::fs::MetadataExt;
                    let inode = fs::metadata(&config).unwrap().ino();
                    let mut bytes = fs::read(&config).unwrap();
                    bytes.push(b'\n');
                    fs::write(&config, bytes).unwrap();
                    assert_eq!(fs::metadata(&config).unwrap().ino(), inode);
                }
                "removed" => fs::remove_file(&config).unwrap(),
                _ => unreachable!(),
            })
        });
        assert!(
            matches!(
                result,
                Err(AccountDispatchError::Gate(DispatchGateError::Policy(reason)))
                    if reason == "dispatch config changed after admission"
            ),
            "{drift}"
        );
        assert_eq!(
            checks
                .iter()
                .filter(|check| **check == Check::Read(config.clone()))
                .count(),
            1
        );
        assert!(!seed.root.join("tasks/dispatch").exists());
        assert_eq!(
            terminal_status(&seed),
            (
                "failed".into(),
                Some("dispatch config changed after admission".into())
            )
        );
    }
}

#[test]
fn account_dispatch_output_error_keeps_witness_without_finalizing() {
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({}));
    let head = seed.git(&["rev-parse", "HEAD"]);
    ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
    let (result, checks) = capture(|| {
        run_account_dispatch(&scope, target, |tree| {
            modes(
                tree,
                &[
                    "dispatch-edit",
                    "dispatch-progress-fail",
                    "dispatch-progress",
                ],
            );
        })
    });
    let Err(AccountDispatchError::Worker(AccountWorkerError::Output(_, witness))) = result else {
        panic!("expected a witnessed output failure, got {result:?}");
    };
    let config = LocalConfig::load_account_snapshot(&seed.root, &witness).unwrap();
    assert!(config.require_review());
    assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), 1);
    assert!(!checks.contains(&Check::Read(seed.root.join(CONFIG))));
    assert!(!seed.root.join("tasks/dispatch").exists());
    assert_eq!(terminal_status(&seed).0, "failed");
    assert_eq!(seed.git(&["rev-parse", "HEAD"]), head);
}

fn legacy_dispatch(
    seed: &Seed,
    fixture: &Fixture,
    target: AccountDispatchTarget,
    tmp: &Path,
) -> super::super::Result<i32> {
    let root = &seed.root;
    let env = BTreeMap::from([
        (
            "CODEX_BIN".into(),
            fixture
                .path("worker")
                .with_file_name("codex")
                .into_os_string(),
        ),
        (
            "HOME".into(),
            fixture.home.join("provider-home").into_os_string(),
        ),
        ("TMPDIR".into(), tmp.as_os_str().to_owned()),
    ]);
    let mut hooks = CommandHooks::start_native(
        crate::local_bridge::BridgeConfig {
            interpreter: PathBuf::new(),
            target_root: root.clone(),
            bridge_script: PathBuf::new(),
            environment: env.clone(),
            timeout: Duration::from_secs(10),
        },
        root,
    )
    .unwrap()
    .map(Box::new);
    let mut args = target.args;
    args["__native_brief"] = json!({
        "path":target.brief.path(), "sha256":target.brief.sha256(),
        "value":{"target_agent":target.brief.target_agent()},
    });
    dispatch_with_policy(root, &args, None, root, &env, &mut hooks, || {
        Ok(executor_policy::load(root, &fixture.home, &BTreeMap::new()))
    })
}

fn retained_tree(seed: &Seed) -> PathBuf {
    let registrations = seed.git(&["worktree", "list", "--porcelain"]);
    let trees: Vec<_> = registrations
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .filter(|tree| tree != &seed.root)
        .collect();
    assert_eq!(trees.len(), 1, "{registrations}");
    assert!(trees[0].join(".git").is_file());
    trees[0].clone()
}

fn one_launch(tmp: &Path) {
    assert_eq!(fs::read(tmp.join("transport-spawns")).unwrap(), b"spawn\n");
}

fn assert_no_finalization(seed: &Seed, tree: &Path, state: &str) -> String {
    assert!(!seed.root.join("tasks/dispatch").exists());
    assert!(!tree.join(".mir-dispatch/reviewer.json").exists());
    let raw = fs::read_to_string(tree.join(".mir-dispatch/status.json")).unwrap();
    let status: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(status["state"], state);
    assert_eq!(
        fs::read(seed.root.join("nested/text")).unwrap(),
        b"tracked text\n"
    );
    raw.replace(status["dispatch_id"].as_str().unwrap(), "<id>")
        .replace(status["base_commit"].as_str().unwrap(), "<commit>")
}

fn dispatch_row(seed: &Seed) -> Vec<rusqlite::types::Value> {
    use rusqlite::types::Value as Sql;
    let registry = JobRegistry::open(&seed.root.join("tasks/jobs.db")).unwrap();
    let mut query = registry.connection().prepare("SELECT * FROM jobs").unwrap();
    let columns = query
        .column_names()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut rows = query.query([]).unwrap();
    let row = rows.next().unwrap().unwrap();
    let id: String = row.get("job_id").unwrap();
    let values = columns
        .iter()
        .enumerate()
        .map(|(i, name)| match row.get(i).unwrap() {
            Sql::Text(text) if matches!(name.as_str(), "started_at" | "completed_at") => {
                assert_eq!(text.len(), 32);
                assert!(text.ends_with("+00:00"));
                Sql::Text("<timestamp>".into())
            }
            Sql::Text(text) => Sql::Text(
                text.replace(&id, "<id>")
                    .replace(seed.root.to_str().unwrap(), "<root>"),
            ),
            value => value,
        })
        .collect();
    assert!(rows.next().unwrap().is_none());
    values
}

#[test]
fn account_dispatch_interrupt_after_spawn_matches_legacy_projection() {
    use crate::{executor_execute::DISPATCH_FRAMES, executor_process_unix::TEST_INTERRUPTION};
    if !isolated_oracle("account_dispatch_interrupt_after_spawn_matches_legacy_projection") {
        return;
    }
    let fixture = supply();
    let compare = |account| {
        let (seed, scope, target) = setup(
            &fixture,
            json!({"max_codex_attempts": BUDGET, "execution_backend": "codex"}),
        );
        let head = seed.git(&["rev-parse", "HEAD"]);
        let native_tmp = seed.temp.path().join("native-provider");
        ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
        DISPATCH_FRAMES.set(Some(Vec::new()));
        crate::executor_dispatch_provider::BEFORE_PROGRESS_WRITE.set(Some(|method| {
            if method == "sample/progress" {
                TEST_INTERRUPTION.set(Some(libc::SIGINT));
            }
            Ok(())
        }));
        if account {
            let (result, checks) = capture(|| {
                run_account_dispatch(&scope, target, |tree| {
                    modes(
                        tree,
                        &["dispatch-progress", "count-spawns", "dispatch-edit"],
                    );
                })
            });
            assert!(!checks.contains(&Check::Read(seed.root.join(CONFIG))));
            assert!(
                matches!(result, Err(AccountDispatchError::Interrupted)),
                "{result:?}"
            );
        } else {
            fs::create_dir(&native_tmp).unwrap();
            for mode in ["dispatch-progress", "count-spawns", "native-dispatch-edit"] {
                fs::write(native_tmp.join(mode), []).unwrap();
            }
            assert_eq!(
                legacy_dispatch(&seed, &fixture, target, &native_tmp).unwrap_err(),
                "\0interrupted"
            );
        }
        TEST_INTERRUPTION.set(None);
        crate::executor_dispatch_provider::BEFORE_PROGRESS_WRITE.set(None);
        assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), usize::from(account));
        let tree = retained_tree(&seed);
        if account {
            one_launch(&tree.join(".mir-dispatch/tmp"));
            assert!(seed.root.join(".mir/dispatch-verify").is_dir());
        } else {
            one_launch(&native_tmp);
        }
        assert_no_finalization(&seed, &tree, "created");
        assert!(!tree.join(".mir-dispatch/dispatch-events.jsonl").exists());
        assert_eq!(seed.git(&["rev-parse", "HEAD"]), head);
        (
            DISPATCH_FRAMES.take().unwrap(),
            terminal_status(&seed),
            dispatch_row(&seed),
        )
    };
    let legacy = compare(false);
    assert!(legacy.0.is_empty());
    assert_eq!(legacy.1, ("running".into(), None));
    assert_eq!(compare(true), legacy);
}

#[test]
fn account_dispatch_progress_write_refusal_matches_legacy() {
    use crate::{
        executor_dispatch_provider::BEFORE_PROGRESS_WRITE, executor_execute::DISPATCH_FRAMES,
    };
    if !isolated_oracle("account_dispatch_progress_write_refusal_matches_legacy") {
        return;
    }
    const REFUSAL: &str = "fixture attempt progress write refused";
    let fixture = supply();
    let compare = |account| {
        let (seed, scope, target) = setup(
            &fixture,
            json!({"max_codex_attempts": BUDGET, "execution_backend": "codex"}),
        );
        let native_tmp = seed.temp.path().join("native-provider");
        ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
        DISPATCH_FRAMES.set(Some(Vec::new()));
        BEFORE_PROGRESS_WRITE.set(Some(|method| {
            if method == "sample/progress" {
                return Err(provider::Error::Output(REFUSAL.into()));
            }
            Ok(())
        }));
        if account {
            let result = run_account_dispatch(&scope, target, |tree| {
                modes(tree, &["dispatch-progress", "count-spawns"]);
            });
            assert!(
                matches!(result, Err(AccountDispatchError::Worker(AccountWorkerError::Output(provider::Error::Output(ref message), _))) if message == REFUSAL),
                "{result:?}"
            );
        } else {
            fs::create_dir(&native_tmp).unwrap();
            for mode in ["dispatch-progress", "count-spawns"] {
                fs::write(native_tmp.join(mode), []).unwrap();
            }
            assert_eq!(legacy_dispatch(&seed, &fixture, target, &native_tmp), Ok(1));
        }
        BEFORE_PROGRESS_WRITE.set(None);
        assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), usize::from(account));
        let tree = retained_tree(&seed);
        one_launch(&if account {
            tree.join(".mir-dispatch/tmp")
        } else {
            native_tmp
        });
        let status = assert_no_finalization(&seed, &tree, "created");
        assert!(!tree.join(".mir-dispatch/events.jsonl").exists());
        assert!(!tree.join(".mir-dispatch/dispatch-events.jsonl").exists());
        assert_eq!(
            terminal_status(&seed),
            ("failed".into(), Some(REFUSAL.into()))
        );
        (DISPATCH_FRAMES.take().unwrap(), status, dispatch_row(&seed))
    };
    let legacy = compare(false);
    assert_eq!(
        legacy.0,
        [(
            true,
            format!("[mir_executor] dispatch failed: {REFUSAL}\n").into_bytes()
        ),]
    );
    assert_eq!(compare(true), legacy);
}

#[test]
fn account_dispatch_reviewer_probe_fails_after_launch() {
    use crate::executor_verifier::ACCOUNT_PROVIDER_PROBE_FAIL_ON;
    if !isolated_oracle("account_dispatch_reviewer_probe_fails_after_launch") {
        return;
    }
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({"max_codex_attempts":BUDGET}));
    let head = seed.git(&["rev-parse", "HEAD"]);
    let index = fs::read(seed.root.join(".git/index")).unwrap();
    ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
    ACCOUNT_PROVIDER_PROBE_FAIL_ON.set(Some(2));
    let result = run_account_dispatch(&scope, target, |tree| {
        modes(tree, &["dispatch-edit", "count-spawns"]);
        AFTER_SUPPLY_RECHECK.set(Some(|_| {
            AFTER_SUPPLY_RECHECK.set(Some(|tree| {
                let verify = tree
                    .parent()
                    .unwrap()
                    .with_file_name("dispatch-verify")
                    .join(tree.file_name().unwrap())
                    .join("verify");
                assert!(
                    !verify.exists(),
                    "verifier checkout still present before reviewer spawn"
                );
                let root = tree.ancestors().nth(3).unwrap();
                assert!(
                    !root.join(".git/worktrees/verify").exists(),
                    "verifier registration still present before reviewer spawn"
                );
            }));
        }));
    });
    assert!(AFTER_SUPPLY_RECHECK.take().is_none());
    ACCOUNT_PROVIDER_PROBE_FAIL_ON.set(None);
    assert!(
        matches!(
            result,
            Err(AccountDispatchError::ReviewerGroupUnconfirmed(_))
        ),
        "{result:?}"
    );
    assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), 2);
    let tree = retained_tree(&seed); // Only the dispatch registration remains.
    let id = tree.file_name().unwrap();
    let scratch = seed.root.join(".mir/dispatch-verify").join(id);
    assert!(scratch.is_dir());
    assert!(!scratch.join("verify").exists()); // Verifier housekeeping completed before review.
    let tmp = tree.join(".mir-dispatch/tmp");
    assert_eq!(
        fs::read(tmp.join("transport-spawns")).unwrap(),
        b"spawn\nspawn\n"
    );
    assert!(
        fs::read_to_string(tmp.join("provider-wire"))
            .unwrap()
            .contains("Review the completed delegated change")
    );
    assert_no_finalization(&seed, &tree, "codex_completed");
    assert_eq!(seed.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(seed.root.join(".git/index")).unwrap(), index);
    assert_eq!(
        terminal_status(&seed),
        ("blocked".into(), Some("group-unconfirmed".into()))
    );
}

#[test]
fn account_dispatch_codex_fallback_warning_matches_legacy() {
    use crate::executor_execute::DISPATCH_FRAMES;
    if !isolated_oracle("account_dispatch_codex_fallback_warning_matches_legacy") {
        return;
    }
    let fixture = supply();
    let compare = |account| {
        let seed = Seed::new();
        let root = &seed.root;
        fs::create_dir_all(root.join(".claude/agents")).unwrap();
        fs::write(
            root.join(".claude/agents/worker.md"),
            "---\nname: worker\nexecution_backend: codex\n---\nFixture instructions.\n",
        )
        .unwrap();
        fs::create_dir_all(root.join(".codex/agents")).unwrap();
        fs::write(root.join(".codex/agents/worker.toml"), "developer_instructions = 'Codex fixture instructions.'\nsandbox_mode = 'workspace-write'\n").unwrap();
        fs::create_dir(root.join("config")).unwrap();
        fs::write(
            root.join("config/sub-agent-policy.json"),
            r#"{"mode":"fixture-invalid"}"#,
        )
        .unwrap();
        let (seed, scope, target) =
            setup_with(seed, &fixture, json!({"execution_backend":"codex"}), |_| {});
        let route = target.route.as_ref().expect("resolved Codex definition");
        assert_eq!(route["execution_backend"], "codex");
        assert_eq!(route["definition_path"], ".codex/agents/worker.toml");
        DISPATCH_FRAMES.set(Some(Vec::new()));
        if account {
            let db = target.jobs_db.clone();
            let mut warning_phases = Vec::new();
            run_account_dispatch_with_output(
                &scope,
                target,
                |text, error| {
                    if error {
                        warning_phases.push(db.exists());
                    }
                    emit(text, error)
                },
                |tree| modes(tree, &["dispatch-edit"]),
                |_, _| {},
            )
            .unwrap();
            assert_eq!(warning_phases, [false, true]);
        } else {
            let tmp = seed.temp.path().join("native-provider");
            fs::create_dir(&tmp).unwrap();
            fs::write(tmp.join("native-dispatch-edit"), []).unwrap();
            assert_eq!(legacy_dispatch(&seed, &fixture, target, &tmp), Ok(0));
        }
        DISPATCH_FRAMES
            .take()
            .unwrap()
            .into_iter()
            .filter(|(error, _)| *error)
            .collect::<Vec<_>>()
    };
    let legacy = compare(false);
    let warning = b"[mir policy] unresolved mode: fixture-invalid; using select\n".to_vec();
    assert_eq!(legacy, [(true, warning.clone()), (true, warning)]);
    assert_eq!(compare(true), legacy);
}

#[test]
fn account_dispatch_verifier_refusal_matches_legacy() {
    use crate::executor_execute::DISPATCH_FRAMES;
    if !isolated_oracle("account_dispatch_verifier_refusal_matches_legacy") {
        return;
    }
    let fixture = Fixture::new();
    fixture.compile(VERIFIER, "int main(void) { return 42; }");
    fixture.codex();
    for account in [false, true] {
        let (seed, scope, target) = setup(&fixture, json!({}));
        let head = seed.git(&["rev-parse", "HEAD"]);
        let native_tmp = seed.temp.path().join("native-provider");
        DISPATCH_FRAMES.set(Some(Vec::new()));
        if account {
            let (outcome, result) = run_account_dispatch(&scope, target, |tree| {
                modes(tree, &["dispatch-edit", "count-spawns"]);
            })
            .unwrap();
            assert_eq!(outcome.status, "completed");
            assert_eq!(result.action, "blocked");
            assert_eq!(result.reason, "verification-failed:git-diff-check");
        } else {
            fs::create_dir(&native_tmp).unwrap();
            for mode in ["native-dispatch-edit", "count-spawns"] {
                fs::write(native_tmp.join(mode), []).unwrap();
            }
            assert_eq!(legacy_dispatch(&seed, &fixture, target, &native_tmp), Ok(1));
        }
        let tree = retained_tree(&seed);
        one_launch(&if account {
            tree.join(".mir-dispatch/tmp")
        } else {
            native_tmp
        });
        let (status, reason) = terminal_status(&seed);
        assert_eq!(status, "failed");
        assert_eq!(
            reason.as_deref(),
            Some(
                "dispatch_status=completed dispatch_reason=None finalize_action=blocked finalize_reason=verification-failed:git-diff-check blocked_reason=verification-failed:git-diff-check"
            )
        );
        let archive = fs::read_dir(seed.root.join("tasks/dispatch"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(archive.join("status.json").is_file());
        assert!(!archive.join("reviewer.json").exists());
        assert!(!tree.join(".mir-dispatch/reviewer.json").exists());
        assert_eq!(seed.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(
            fs::read(seed.root.join("nested/text")).unwrap(),
            b"tracked text\n"
        );
        let frames = DISPATCH_FRAMES.take().unwrap();
        assert_eq!(
            frames.last(),
            Some(&(false, b"[FINALIZE] action=blocked reason='verification-failed:git-diff-check' merged=[]\n".to_vec()))
        );
    }
}

#[test]
fn account_dispatch_post_merge_proof_loss_reports_cleanup_failure() {
    use crate::{executor_execute::DISPATCH_FRAMES, executor_verifier::ACCOUNT_LOSE_REMOVAL_PROOF};
    if !isolated_oracle("account_dispatch_post_merge_proof_loss_reports_cleanup_failure") {
        return;
    }
    let fixture = supply();
    for account in [false, true] {
        let (seed, scope, target) = setup(&fixture, json!({}));
        let head = seed.git(&["rev-parse", "HEAD"]);
        DISPATCH_FRAMES.set(Some(Vec::new()));
        if account {
            ACCOUNT_LOSE_REMOVAL_PROOF.set(true);
            let (outcome, result) = run_account_dispatch(&scope, target, |tree| {
                modes(tree, &["dispatch-edit", "count-spawns"]);
            })
            .unwrap();
            assert!(!ACCOUNT_LOSE_REMOVAL_PROOF.take());
            assert_eq!(outcome.status, "completed");
            assert_eq!(result.action, "merged-but-cleanup-failed");
            assert_eq!(
                result.reason,
                "post-merge-error:dispatch-retained:group-not-confirmed-empty"
            );
            assert_eq!(result.merged_files, ["nested/text"]);
            let tree = retained_tree(&seed);
            let tmp = tree.join(".mir-dispatch/tmp");
            assert_eq!(
                fs::read(tmp.join("transport-spawns")).unwrap(),
                b"spawn\nspawn\n"
            );
            assert!(
                seed.root
                    .join(".mir/dispatch-verify")
                    .join(tree.file_name().unwrap())
                    .is_dir()
            );
        } else {
            let tmp = seed.temp.path().join("native-provider");
            fs::create_dir(&tmp).unwrap();
            fs::write(tmp.join("native-dispatch-edit"), []).unwrap();
            assert_eq!(legacy_dispatch(&seed, &fixture, target, &tmp), Ok(0));
            assert_eq!(
                seed.git(&["worktree", "list", "--porcelain"])
                    .lines()
                    .filter(|line| line.starts_with("worktree "))
                    .count(),
                1
            );
        }
        assert_eq!(seed.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(
            fs::read(seed.root.join("nested/text")).unwrap(),
            b"fixture edit\n"
        );
        let archive = fs::read_dir(seed.root.join("tasks/dispatch"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(archive.join("reviewer.json").is_file());
        let (status, reason) = terminal_status(&seed);
        assert_eq!(status, "completed");
        let expected_summary = if account {
            assert_eq!(
                reason.as_deref(),
                Some(
                    "dispatch_status=completed finalize_action=merged-but-cleanup-failed finalize_reason=post-merge-error:dispatch-retained:group-not-confirmed-empty"
                )
            );
            "[FINALIZE] action=merged-but-cleanup-failed reason='post-merge-error:dispatch-retained:group-not-confirmed-empty' merged=['nested/text']\n"
        } else {
            assert_eq!(reason, None);
            "[FINALIZE] action=merged reason='approved' merged=['nested/text']\n"
        };
        assert_eq!(
            DISPATCH_FRAMES.take().unwrap().last(),
            Some(&(false, expected_summary.as_bytes().to_vec()))
        );
    }
}

#[test]
fn account_dispatch_late_interruption_and_group_priority() {
    use crate::{
        executor_execute::DISPATCH_FRAMES,
        executor_process_unix::TEST_INTERRUPTION,
        executor_verifier::{ACCOUNT_PROVIDER_PROBE_FAIL_ON, BEFORE_ACCOUNT_GROUP_PROBE},
    };
    if !isolated_oracle("account_dispatch_late_interruption_and_group_priority") {
        return;
    }
    let fixture = supply();
    for (leg, unconfirmed) in [
        ("worker", true),
        ("verifier", true),
        ("verifier", false),
        ("reviewer", true),
        ("reviewer", false),
    ] {
        let (seed, scope, target) = setup(&fixture, json!({"max_codex_attempts": BUDGET}));
        let mut allocated = None;
        DISPATCH_FRAMES.set(Some(Vec::new()));
        ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
        ACCOUNT_PROVIDER_PROBE_FAIL_ON.set(match (leg, unconfirmed) {
            ("worker", true) => Some(1),
            ("reviewer", true) => Some(2),
            _ => None,
        });
        BEFORE_ACCOUNT_GROUP_PROBE.set(Some(match leg {
            "worker" => |_| TEST_INTERRUPTION.set(Some(libc::SIGINT)),
            "verifier" => |owner| {
                if owner == "verifier" {
                    TEST_INTERRUPTION.set(Some(libc::SIGINT));
                }
            },
            "reviewer" => |owner| {
                if owner == "provider" && ACCOUNT_PROVIDER_CONFIRMATIONS.get() == 2 {
                    TEST_INTERRUPTION.set(Some(libc::SIGINT));
                }
            },
            _ => unreachable!(),
        }));
        let result = run_account_dispatch_with_output(
            &scope,
            target,
            emit,
            |tree| {
                allocated = Some(tree.to_owned());
                modes(tree, &["dispatch-edit", "count-spawns"]);
            },
            |_, state| {
                if leg == "verifier" && unconfirmed && state == "codex_completed" {
                    ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(true);
                }
            },
        );
        TEST_INTERRUPTION.set(None);
        BEFORE_ACCOUNT_GROUP_PROBE.set(None);
        ACCOUNT_PROVIDER_PROBE_FAIL_ON.set(None);
        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(false);
        let frames = DISPATCH_FRAMES.take().unwrap();
        let tree = allocated.unwrap();
        let registrations = seed.git(&["worktree", "list", "--porcelain"]);
        assert!(
            registrations.lines().any(|line| {
                line.strip_prefix("worktree ").map(Path::new) == Some(tree.as_path())
            })
        );
        let id = tree.file_name().unwrap();
        let scratch = seed.root.join(".mir/dispatch-verify").join(id);
        let archive = seed.root.join("tasks/dispatch").join(id);
        assert_eq!(
            fs::read(seed.root.join("nested/text")).unwrap(),
            b"tracked text\n"
        );
        assert!(scratch.is_dir());
        assert_eq!(
            scratch.join("verify").exists(),
            leg == "verifier" && unconfirmed
        );
        assert_eq!(archive.exists(), !unconfirmed);
        let launches = if leg == "reviewer" { 2 } else { 1 };
        assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), launches);
        assert_eq!(
            fs::read(tree.join(".mir-dispatch/tmp/transport-spawns")).unwrap(),
            b"spawn\n".repeat(launches)
        );
        if unconfirmed {
            assert!(
                matches!(
                    (&result, leg),
                    (
                        Err(AccountDispatchError::Worker(
                            AccountWorkerError::GroupUnconfirmed(..)
                        )),
                        "worker"
                    ) | (
                        Err(AccountDispatchError::Worktree(
                            AccountWorktreeFailure::GroupUnconfirmed
                        )),
                        "verifier"
                    ) | (
                        Err(AccountDispatchError::ReviewerGroupUnconfirmed(_)),
                        "reviewer"
                    )
                ),
                "{leg}: {result:?}"
            );
            assert_eq!(
                terminal_status(&seed),
                ("blocked".into(), Some("group-unconfirmed".into()))
            );
            assert_eq!(
                frames,
                [(
                    true,
                    b"[mir_executor] dispatch blocked: group-unconfirmed\n".to_vec()
                )]
            );
        } else {
            assert!(
                matches!(result, Err(AccountDispatchError::Interrupted)),
                "{leg}: {result:?}"
            );
            assert_eq!(terminal_status(&seed), ("running".into(), None));
            assert!(frames.is_empty());
        }
    }
}

#[test]
fn account_dispatch_refuses_brief_drift_and_archives_admitted_bytes() {
    if !isolated_oracle("account_dispatch_refuses_brief_drift_and_archives_admitted_bytes") {
        return;
    }
    let fixture = supply();
    for (replace, same_bytes) in [(false, false), (true, false), (true, true)] {
        let (seed, scope, target) = setup(&fixture, json!({}));
        let expected =
            crate::executor_worktree::redact_secret_like_content(target.brief.prompt()).unwrap();
        let (_, result) = run_account_dispatch(&scope, target, |tree| {
            modes(tree, &["dispatch-edit", "count-spawns"]);
            if replace {
                fs::write(
                    tree.join(".mir-dispatch/tmp/brief-replacement"),
                    if same_bytes {
                        expected.as_bytes()
                    } else {
                        b"fixture brief\n"
                    },
                )
                .unwrap();
            } else {
                modes(tree, &["worker-brief-in-place"]);
            }
        })
        .unwrap();
        let tree = retained_tree(&seed);
        one_launch(&tree.join(".mir-dispatch/tmp"));
        let id = tree.file_name().unwrap();
        let scratch = seed.root.join(".mir/dispatch-verify").join(id);
        assert!(scratch.is_dir());
        assert!(!scratch.join("verify").exists());
        let archive = seed.root.join("tasks/dispatch").join(id);
        assert_eq!(
            fs::read(archive.join("brief.md")).unwrap(),
            expected.as_bytes()
        );
        assert!(!archive.join("reviewer.json").exists());
        assert_eq!(result.action, "blocked");
        assert_eq!(result.reason, "dispatch-brief-drift");
        assert_eq!(terminal_status(&seed), ("failed".into(), Some(
            "dispatch_status=completed dispatch_reason=None finalize_action=blocked finalize_reason=dispatch-brief-drift blocked_reason=dispatch-brief-drift".into()
        )));
        assert_eq!(
            fs::read(seed.root.join("nested/text")).unwrap(),
            b"tracked text\n"
        );
    }
}

#[test]
fn account_dispatch_omits_worker_result_without_policy() {
    if !isolated_oracle("account_dispatch_omits_worker_result_without_policy") {
        return;
    }
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({}));
    let (_, result) = run_account_dispatch(&scope, target, |tree| {
        modes(tree, &["worker-result", "count-spawns"]);
    })
    .unwrap();
    assert_eq!(result.reason, "empty-diff fail-closed");
    let tree = retained_tree(&seed);
    one_launch(&tree.join(".mir-dispatch/tmp"));
    assert_eq!(
        fs::read(tree.join(".mir-dispatch/result.json")).unwrap(),
        b"{\"fixture\":true}\n"
    );
    let archive = seed
        .root
        .join("tasks/dispatch")
        .join(tree.file_name().unwrap());
    assert!(archive.join("status.json").is_file());
    assert!(!archive.join("result.json").exists());
}

#[test]
fn account_dispatch_omits_worker_reviewer_evidence_before_review() {
    if !isolated_oracle("account_dispatch_omits_worker_reviewer_evidence_before_review") {
        return;
    }
    let fixture = supply();
    let (seed, scope, target) = setup(&fixture, json!({}));
    let (_, result) = run_account_dispatch(&scope, target, |tree| {
        modes(tree, &["worker-positive-review", "count-spawns"]);
    })
    .unwrap();
    assert_eq!(result.reason, "empty-diff fail-closed");
    let tree = retained_tree(&seed);
    one_launch(&tree.join(".mir-dispatch/tmp"));
    assert!(
        fs::read_to_string(tree.join(".mir-dispatch/reviewer.json"))
            .unwrap()
            .contains("worker-canary")
    );
    let archive = seed
        .root
        .join("tasks/dispatch")
        .join(tree.file_name().unwrap());
    assert!(archive.join("status.json").is_file());
    assert!(!archive.join("reviewer.json").exists());
}

#[test]
fn account_dispatch_archives_controller_result_after_verifier_overwrite() {
    if !isolated_oracle("account_dispatch_archives_controller_result_after_verifier_overwrite") {
        return;
    }
    let fixture = Fixture::new();
    let seed = Seed::new();
    let slot = seed.root.join("result-fixture-path");
    let saved = seed.root.join("result-fixture-render");
    fixture.compile(
        VERIFIER,
        &format!(
            r#"
#include <stdio.h>
int main(void) {{
    char path[4096], render[4096];
    FILE *slot = fopen({slot:?}, "r");
    if (!slot || !fgets(path, sizeof(path), slot) || fclose(slot)) return 1;
    FILE *result = fopen(path, "r");
    if (!result) return 2;
    size_t size = fread(render, 1, sizeof(render), result);
    if (!size || size == sizeof(render) || ferror(result) || fclose(result)) return 3;
    FILE *saved = fopen({saved:?}, "w");
    if (!saved || fwrite(render, 1, size, saved) != size || fclose(saved)) return 4;
    result = fopen(path, "w");
    if (!result || fputs("{{\"fixture\":true}}\n", result) < 0 || fclose(result)) return 5;
    return 0;
}}
"#
        ),
    );
    fixture.codex();
    let (seed, scope, target) = setup_with(seed, &fixture, json!({}), |config| {
        config["native_policy"]["result_policy"] = json!({"attempt_artifact":"result_json"});
    });
    let (_, result) = run_account_dispatch(&scope, target, |tree| {
        modes(tree, &["dispatch-edit", "review-negative"]);
        fs::write(
            &slot,
            tree.join(".mir-dispatch/result.json")
                .as_os_str()
                .as_encoded_bytes(),
        )
        .unwrap();
    })
    .unwrap();
    assert_eq!(result.reason, "fixture-rejected");
    let tree = retained_tree(&seed);
    assert_eq!(
        fs::read(tree.join(".mir-dispatch/result.json")).unwrap(),
        b"{\"fixture\":true}\n"
    );
    let render = fs::read_to_string(saved).unwrap();
    assert!(render.contains("sample output"));
    let archive = seed
        .root
        .join("tasks/dispatch")
        .join(tree.file_name().unwrap());
    let archived = fs::read_to_string(archive.join("result.json")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&archived).unwrap(),
        serde_json::from_str::<Value>(&render).unwrap()
    );
    assert_eq!(archived.lines().count(), 1);
}

#[test]
fn account_dispatch_counts_prior_failures_only_in_invoking_checkout() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let path = root.join("tasks/jobs.db");
    let registry = AccountRegistry::open(&root, &path).unwrap();
    for (i, (checkout, status)) in [
        (root.clone(), "completed"),
        (root.clone(), "failed"),
        (root.join("foreign"), "failed"),
        (root.clone(), "failed"),
        (root.join("foreign"), "failed"),
    ]
    .into_iter()
    .enumerate()
    {
        registry
            .db
            .insert(&json!({
                "job_id":i.to_string(), "repo_root":checkout, "change_id":"sample-change",
                "category":"unit", "codex_args":[], "timeout_seconds":1, "status":status,
                "started_at":i.to_string(), "allow_harness_self_modify":false,
                "cancel_requested":false, "resume_count":0
            }))
            .unwrap();
    }
    assert_eq!(
        executor_dispatch::count_consecutive_codex_failures(&path, "sample").unwrap(),
        4
    );
    assert_eq!(registry.prior_failures("sample").unwrap(), 2);
}

fn seed_facade_resume(
    target: &AccountDispatchTarget,
    status: &str,
    definition: Option<(&Path, &str)>,
) {
    let mut options = dispatch_option_fields(&target.args);
    options["dispatch_brief"] = json!(target.brief.path());
    options["brief_sha256"] = json!(target.brief.sha256());
    options["execution_backend"] = json!("codex");
    let registry = JobRegistry::open(&target.jobs_db).unwrap();
    registry.insert(&json!({
        "job_id":"saved","change_id":"persisted-change","category":"unclassified",
        "repo_root":target.root,"codex_args":[],"dispatch_brief_path":target.brief.path(),
        "dispatch_options_json":options.to_string(),"execution_backend":"codex",
        "resolved_model":"fixture","resolved_reasoning_effort":"low","target_agent":"worker",
        "agent_definition_path": definition.map(|(path, _)| path),
        "agent_definition_sha256": definition.map(|(_, digest)| digest),
        "ai_run_metadata":{"dispatch_id":"old-current","dispatch_ids":["old-first","old-current"],"custom":{"kept":true}},
        "timeout_seconds":5,"status":status,"resume_count":0,"started_at":"original-start",
        "completed_at":"old-completion",
        "stdout":"artifacts=/outside/old-evidence","stderr":"old error","cancel_requested":true,
        "allow_harness_self_modify":false
    })).unwrap();
}

fn resume_fixture(
    scope: &Scope,
    db: &Path,
    output: impl FnMut(&str, bool) -> io::Result<()>,
    allocate: impl FnOnce(&Path),
) -> i32 {
    crate::executor_resume_cli::execute_account_resume(
        &["--job-id", "saved", "--timeout", "7"].map(OsString::from),
        scope,
        db,
        &BTreeMap::new(),
        output,
        allocate,
    )
}

fn resumed_row(db: &Path) -> (String, i64, Value, Option<String>) {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(
            "SELECT status,resume_count,ai_run_metadata,stdout FROM jobs WHERE job_id='saved'",
            [],
            |row| {
                let metadata: String = row.get(2)?;
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    serde_json::from_str(&metadata).unwrap(),
                    row.get(3)?,
                ))
            },
        )
        .unwrap()
}

#[test]
fn account_resume_matches_pin_for_modern_python_row() {
    if !isolated_oracle("account_resume_matches_pin_for_modern_python_row") {
        return;
    }
    use crate::executor_execute::DISPATCH_FRAMES;
    let fixture = supply();
    for status in ["failed", "cancelled"] {
        let run = |account: bool| {
            let (seed, scope, target) =
                setup(&fixture, json!({"timeout":600,"max_codex_attempts":1}));
            if !account {
                // The older CLI validator expects explicit bound controls from the saved options.
                let path = seed.root.join(CONFIG);
                let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                config["native_policy"]
                    .as_object_mut()
                    .unwrap()
                    .remove("brief_profile");
                config["native_policy"]["target_admission"] = json!({});
                fs::write(path, config.to_string()).unwrap();
                fs::write(seed.root.join("config/fixture-policy.json"), "{}").unwrap();
            }
            seed_facade_resume(&target, status, None);
            // An extra producer column carries a sentinel PID that resume never uses.
            rusqlite::Connection::open(&target.jobs_db)
                .unwrap()
                .execute_batch(
                    "ALTER TABLE jobs ADD COLUMN pid INTEGER; UPDATE jobs SET pid=2147483647",
                )
                .unwrap();

            let old = seed.root.join("tasks/dispatch/old-current");
            let old_tree = seed.root.join(".mir/dispatch-worktrees/old-current");
            for path in [&old, &old_tree] {
                fs::create_dir_all(path).unwrap();
                fs::write(path.join("sentinel"), b"keep").unwrap();
            }
            let db = &target.jobs_db;
            let mut history = vec![json!("old-first"), json!("old-current")];
            let mut runs = Vec::new();
            for generation in 1..=2 {
                let success = generation == 2;
                DISPATCH_FRAMES.set(Some(Vec::new()));
                let (code, checks) = capture(|| {
                    if account {
                        resume_fixture(&scope, db, emit, |tree| {
                            modes(
                                tree,
                                &[
                                    if success { "dispatch-edit" } else { "rpc-fail" },
                                    "dispatch-usage",
                                ],
                            );
                        })
                    } else {
                        let tmp = seed
                            .temp
                            .path()
                            .join(format!("legacy-provider-{generation}"));
                        fs::create_dir(&tmp).unwrap();
                        for flag in [
                            if success {
                                "native-dispatch-edit"
                            } else {
                                "rpc-fail"
                            },
                            "dispatch-usage",
                        ] {
                            fs::write(tmp.join(flag), []).unwrap();
                        }
                        crate::account_home::FIXTURE_HOME.replace(Some(fixture.home.clone()));
                        let code = crate::executor_resume_cli::run_with_environment(
                            &["resume", "--job-id", "saved", "--timeout", "7"].map(OsString::from),
                            &seed.root,
                            &seed.root,
                            || {
                                BTreeMap::from([
                                    (
                                        "CODEX_BIN".into(),
                                        fixture
                                            .path("worker")
                                            .with_file_name("codex")
                                            .into_os_string(),
                                    ),
                                    (
                                        "HOME".into(),
                                        fixture.home.join("provider-home").into_os_string(),
                                    ),
                                    ("TMPDIR".into(), tmp.into_os_string()),
                                    (
                                        "MIR_SUB_AGENT_POLICY".into(),
                                        seed.root
                                            .join("config/fixture-policy.json")
                                            .into_os_string(),
                                    ),
                                ])
                            },
                        );
                        crate::account_home::FIXTURE_HOME.replace(None);
                        code
                    }
                });
                let frames = DISPATCH_FRAMES.take().unwrap();
                assert_eq!(code, i32::from(!success), "{frames:?}");
                assert!(!checks.iter().any(|check| matches!(check, Check::Leaf(path) | Check::Read(path)
                    if path.starts_with(&old) || path.starts_with(&old_tree) || path.starts_with("/outside"))));
                let (state, count, mut metadata, stdout) = resumed_row(db);
                let attempt = metadata["dispatch_id"].as_str().unwrap().to_owned();
                assert_ne!(attempt, "saved");
                assert_eq!(
                    attempt.len(),
                    32,
                    "account={account}: {:?}",
                    frames
                        .iter()
                        .map(|(stderr, bytes)| (stderr, String::from_utf8_lossy(bytes)))
                        .collect::<Vec<_>>()
                );
                assert!(
                    attempt
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                );
                assert!(!history.contains(&json!(attempt)));
                history.push(json!(attempt));
                assert_eq!(
                    (state.as_str(), count),
                    (if success { "completed" } else { "failed" }, generation)
                );
                assert_eq!(metadata["dispatch_ids"], json!(history));
                assert_eq!(
                    stdout.unwrap(),
                    format!("artifacts=tasks/dispatch/{attempt}")
                );
                let archive = seed.root.join("tasks/dispatch").join(&attempt);
                let normalize = |text: String| text.replace(&attempt, "<attempt>");
                let read = |name: &str| normalize(fs::read_to_string(archive.join(name)).unwrap());
                let mut status: Value = serde_json::from_str(&read("status.json")).unwrap();
                let base = status["base_commit"].as_str().unwrap();
                assert!(
                    matches!(base.len(), 40 | 64) && base.bytes().all(|b| b.is_ascii_hexdigit())
                );
                assert_eq!(status["dispatch_id"], "<attempt>");
                status["base_commit"] = json!("<base>");
                let reviewer = success.then(|| read("reviewer.json"));
                let terminal = terminal_status(&seed);
                runs.push((
                    frames
                        .into_iter()
                        .map(|(err, bytes)| (err, normalize(String::from_utf8(bytes).unwrap())))
                        .collect::<Vec<_>>(),
                    status,
                    read("brief.md"),
                    read("dispatch-events.jsonl"),
                    reviewer,
                    terminal,
                    {
                        metadata["dispatch_id"] = json!("<attempt>");
                        metadata["dispatch_ids"][2] = json!("<first-attempt>");
                        if generation == 2 {
                            metadata["dispatch_ids"][3] = json!("<second-attempt>");
                        }
                        metadata
                    },
                ));
            }
            for path in [&old, &old_tree] {
                assert_eq!(fs::read(path.join("sentinel")).unwrap(), b"keep");
                assert_eq!(fs::read_dir(path).unwrap().count(), 1);
            }
            let connection = rusqlite::Connection::open(db).unwrap();
            let pinned = connection
                .query_row(
                    "SELECT COUNT(*), started_at, timeout_seconds, pid, change_id FROM jobs",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .unwrap();
            assert_eq!(
                pinned,
                (
                    1,
                    "original-start".into(),
                    5,
                    2147483647,
                    "persisted-change".into()
                )
            );
            assert_eq!(
                fs::read(seed.root.join("nested/text")).unwrap(),
                b"fixture edit\n"
            );
            runs
        };
        assert_eq!(run(true), run(false), "{status}");
    }
}

#[test]
fn account_resume_rejects_before_claim_and_fences_after_claim() {
    if !isolated_oracle("account_resume_rejects_before_claim_and_fences_after_claim") {
        return;
    }
    let compatibility = crate::account_executor::compatibility_text("resume");
    for case in [
        "digest",
        "config",
        "supply",
        "verifier",
        "review-gate",
        "git",
        "worker",
        "reviewer",
        "summary",
        "persisted-change",
        "fence",
    ] {
        let fixture = supply();
        let (seed, scope, target) = setup(&fixture, json!({"timeout":5,"max_codex_attempts":1}));
        let db = &target.jobs_db;
        seed_facade_resume(&target, "failed", None);
        match case {
            "digest" => {
                let brief = target.brief.path();
                let mut data = fs::read(brief).unwrap();
                data.push(b' ');
                fs::write(brief, data).unwrap();
            }
            "config" => fs::write(seed.root.join(CONFIG), "invalid JSON").unwrap(),
            "supply" => {
                let pin = fixture.home.join("active.json");
                let saved = fs::read(&pin).unwrap();
                let mut receipt: Value = serde_json::from_slice(&saved).unwrap();
                receipt["native_artifacts"]["codex"] = Value::Null;
                fs::write(pin, receipt.to_string()).unwrap();
            }
            "verifier" | "review-gate" => {
                let mut config: Value =
                    serde_json::from_slice(&fs::read(seed.root.join(CONFIG)).unwrap()).unwrap();
                if case == "verifier" {
                    config["verifiers"][VERIFIER] = json!([fixture.path("missing")]);
                } else {
                    config["require_review"] = json!(false);
                }
                fs::write(seed.root.join(CONFIG), config.to_string()).unwrap();
            }
            "git" => {
                seed.git(&["config", "include.path", "absent"]);
            }
            "persisted-change" => {
                let connection = rusqlite::Connection::open(db).unwrap();
                connection.execute(
                    "INSERT INTO jobs(job_id,change_id,category,repo_root,codex_args,timeout_seconds,status,started_at)
                     VALUES('historical','persisted-change/unit','unit',?,'[]',5,'failed','earlier')",
                    [seed.root.to_str().unwrap()],
                ).unwrap();
            }
            _ => {}
        }
        let before = fs::read(db).unwrap();
        let mut emitted = Vec::new();
        let mut fenced_row = None;
        let code = resume_fixture(
            &scope,
            db,
            |text, err| {
                emitted.push((text.to_owned(), err));
                if case == "summary" && text.starts_with("[DISPATCH]") {
                    return Err(io::Error::other("fixture stdout"));
                }
                Ok(())
            },
            |tree| match case {
                "worker" => {
                    ACCOUNT_PROVIDER_PROBE_FAILS.set(true);
                    modes(tree, &["dispatch-edit"]);
                }
                "reviewer" => {
                    ACCOUNT_PROVIDER_PROBE_FAILS.set(false);
                    ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
                    crate::executor_verifier::ACCOUNT_PROVIDER_PROBE_FAIL_ON.set(Some(2));
                    modes(tree, &["dispatch-edit"]);
                }
                "summary" => modes(tree, &["dispatch-edit"]),
                "persisted-change" => modes(tree, &["rpc-fail"]),
                "fence" => {
                    let connection = rusqlite::Connection::open(db).unwrap();
                    connection.execute_batch("UPDATE jobs SET resume_count=2, status='cancelled', stderr='later generation'").unwrap();
                    fenced_row = Some(fs::read(db).unwrap());
                    modes(tree, &["rpc-fail"]);
                }
                _ => panic!("{case} allocated a worktree"),
            },
        );
        match case {
            "config" | "supply" | "verifier" | "digest" | "git" | "review-gate" => {
                assert_ne!(code, 0, "{case}: {emitted:?}");
                assert_eq!(fs::read(db).unwrap(), before, "{case} claimed the row");
                assert!(!seed.root.join(".mir/dispatch-worktrees").exists());
                let expected = match case {
                    "config" => (
                        1,
                        "[mir_executor] Expecting value: line 1 column 1 (char 0)\n",
                    ),
                    "supply" => (
                        127,
                        "mir: account executor unavailable; sync Mir capabilities for this account\n",
                    ),
                    "digest" | "verifier" | "review-gate" => (2, compatibility.as_str()),
                    "git" => (
                        1,
                        "[mir_executor] dispatch requires compatibility: unsupported local Git config\n",
                    ),
                    _ => unreachable!(),
                };
                assert_eq!(
                    (code, emitted),
                    (expected.0, vec![(expected.1.into(), true)]),
                    "{case}"
                );
            }
            "worker" | "reviewer" => {
                ACCOUNT_PROVIDER_PROBE_FAILS.set(false);
                crate::executor_verifier::ACCOUNT_PROVIDER_PROBE_FAIL_ON.set(None);
                assert_eq!(code, 1, "{case}: {emitted:?}");
                assert_eq!(
                    terminal_status(&seed),
                    ("blocked".into(), Some("group-unconfirmed".into()))
                );
                assert!(retained_tree(&seed).is_dir());
                let metadata = resumed_row(db).2;
                let attempt = metadata["dispatch_id"].as_str().unwrap();
                assert_eq!(
                    metadata,
                    json!({
                        "dispatch_id":attempt, "dispatch_ids":["old-first","old-current",attempt],
                        "custom":{"kept":true}
                    })
                );
            }
            "summary" => {
                assert_eq!(code, 1, "{emitted:?}");
                assert_eq!(resumed_row(db).0, "completed");
                assert!(
                    !emitted
                        .iter()
                        .any(|(text, _)| text.starts_with("[FINALIZE]"))
                );
            }
            "fence" => {
                assert_eq!(code, 1, "{emitted:?}");
                assert_eq!(fs::read(db).unwrap(), fenced_row.unwrap());
                assert_eq!(
                    emitted.last().map(|(text, err)| (text.as_str(), *err)),
                    Some((
                        "[mir_executor] account resume projection failed: saved running generation no longer matches\n",
                        true
                    )),
                    "{emitted:?}"
                );
            }
            "persisted-change" => {
                assert_eq!(code, 1, "{emitted:?}");
                assert!(emitted.contains(&(
                    "[DISPATCH] status=blocked attempts=1 fell_back=False reason='codex-outage'\n".into(),
                    false,
                )), "{emitted:?}");
                assert_eq!(resumed_row(db).0, "failed");
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn account_resume_surfaces_projection_storage_error_after_banner_failure() {
    const TEST: &str = "account_resume_surfaces_projection_storage_error_after_banner_failure";
    if !isolated_oracle(TEST) {
        return;
    }
    let fixture = supply();
    let (_seed, scope, target) = setup(&fixture, json!({"timeout":5}));
    let db = &target.jobs_db;
    seed_facade_resume(&target, "failed", None);
    let mut locked = None;
    let mut running = Vec::new();
    let mut stderr = Vec::new();
    let code = resume_fixture(
        &scope,
        db,
        |text, err| {
            if err {
                stderr.push(text.to_owned());
                return Ok(());
            }
            assert_eq!(
                text,
                "[RESUME] job_id=saved allow_harness_self_modify=False\n"
            );
            let writer = rusqlite::Connection::open(db).unwrap();
            writer.execute_batch("BEGIN IMMEDIATE").unwrap();
            running = fs::read(db).unwrap();
            locked = Some(writer);
            Err(io::Error::other("fixture banner write failed"))
        },
        |_| panic!("banner write failed before allocation"),
    );
    locked.unwrap().execute_batch("ROLLBACK").unwrap();
    assert_eq!(fs::read(db).unwrap(), running);
    assert_eq!(resumed_row(db).0, "running");
    assert_eq!(code, 1);
    assert_eq!(
        stderr,
        [
            "[mir_executor] dispatch failed: fixture banner write failed\n",
            "[mir_executor] account resume projection failed: sqlite3.OperationalError: database is locked\n",
        ]
    );
}

#[test]
fn account_resume_refuses_empty_and_dot_option_brief_paths() {
    const TEST: &str = "account_resume_refuses_empty_and_dot_option_brief_paths";
    if !isolated_oracle(TEST) {
        return;
    }
    let fixture = supply();
    let actual = ["", "."].map(|path| {
        let (seed, scope, target) = setup(&fixture, json!({"timeout":5}));
        let db = &target.jobs_db;
        seed_facade_resume(&target, "failed", None);
        rusqlite::Connection::open(db).unwrap().execute(
            "UPDATE jobs SET dispatch_options_json=json_set(dispatch_options_json,'$.dispatch_brief',?)",
            [path],
        ).unwrap();
        let before = fs::read(db).unwrap();
        let mut emitted = Vec::new();
        let code = resume_fixture(
            &scope,
            db,
            |text, err| { emitted.push((text.to_owned(), err)); Ok(()) },
            |_| panic!("{path:?} must refuse before allocation"),
        );
        assert_eq!(fs::read(db).unwrap(), before);
        assert!(!seed.root.join(".mir/dispatch-worktrees").exists());
        (code, emitted)
    });
    let compatibility = crate::account_executor::compatibility_text("resume");
    assert_eq!(
        actual,
        ["", "."].map(|_| (2, vec![(compatibility.clone(), true)]))
    );
}

#[test]
fn account_resume_binds_saved_brief_and_definition_pins() {
    const TEST: &str = "account_resume_binds_saved_brief_and_definition_pins";
    if !isolated_oracle(TEST) {
        return;
    }
    let fixture = supply();
    for case in [
        "absolute",
        "relative",
        "dotdot",
        "brief-row-path",
        "brief-option-path",
        "brief-digest",
        "brief-no-option-path",
        "brief-no-digest",
        "definition-path",
        "definition-digest",
        "definition-no-path",
        "definition-no-digest",
    ] {
        let seed = Seed::new();
        let definition = seed.root.join(".claude/agents/worker.md");
        fs::create_dir_all(definition.parent().unwrap()).unwrap();
        fs::write(
            &definition,
            b"---\nname: worker\nexecution_backend: codex\ndisallowedTools: [Write, Edit]\n---\nFixture instructions.\n",
        ).unwrap();
        let (seed, scope, target) = setup_with(
            seed,
            &fixture,
            json!({"execution_backend":"codex","timeout":5}),
            |_| {},
        );
        let route = target.route.as_ref().unwrap();
        assert_eq!(route["sandbox"], "read-only");
        let digest = route["definition_sha256"].as_str().unwrap();
        seed_facade_resume(&target, "cancelled", Some((&definition, digest)));

        // The alternate files have the admitted bytes, so digest equality alone is insufficient.
        let alternate_brief = seed.root.join("alternate.json");
        let alternate_definition = seed.root.join(".claude/agents/alternate.md");
        fs::copy(target.brief.path(), &alternate_brief).unwrap();
        fs::copy(&definition, &alternate_definition).unwrap();
        let db = &target.jobs_db;
        let connection = rusqlite::Connection::open(db).unwrap();
        let saved: String = connection
            .query_row(
                "SELECT dispatch_options_json FROM jobs WHERE job_id='saved'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut options: Value = serde_json::from_str(&saved).unwrap();
        let mut row_path = target.brief.path();
        let mut definition_path = Some(definition.as_path());
        let mut definition_digest = Some(digest);
        let wrong_digest = "0".repeat(64);
        match case {
            "absolute" => {}
            "relative" | "dotdot" => {
                (row_path, definition_path) = if case == "relative" {
                    (
                        Path::new("brief.json"),
                        Some(Path::new(".claude/agents/worker.md")),
                    )
                } else {
                    (
                        Path::new("config/../brief.json"),
                        Some(Path::new(".claude/agents/../agents/worker.md")),
                    )
                };
                options["dispatch_brief"] = json!(row_path);
            }
            "brief-row-path" => row_path = &alternate_brief,
            "brief-option-path" => options["dispatch_brief"] = json!(alternate_brief),
            "brief-digest" => options["brief_sha256"] = json!(wrong_digest),
            "brief-no-option-path" => {
                options.as_object_mut().unwrap().remove("dispatch_brief");
            }
            "brief-no-digest" => {
                options.as_object_mut().unwrap().remove("brief_sha256");
            }
            "definition-path" => definition_path = Some(&alternate_definition),
            "definition-digest" => definition_digest = Some(&wrong_digest),
            "definition-no-path" => definition_path = None,
            "definition-no-digest" => definition_digest = None,
            _ => unreachable!(),
        }
        connection.execute(
            "UPDATE jobs SET dispatch_brief_path=?,dispatch_options_json=?,agent_definition_path=?,
                agent_definition_sha256=? WHERE job_id='saved'",
            rusqlite::params![
                row_path.to_str().unwrap(), options.to_string(),
                definition_path.map(|path| path.to_str().unwrap()), definition_digest,
            ],
        ).unwrap();
        let before = fs::read(db).unwrap();
        let mut allocated = false;
        let mut emitted = Vec::new();
        let code = resume_fixture(
            &scope,
            db,
            |text, err| {
                emitted.push((text.to_owned(), err));
                Ok(())
            },
            |tree| {
                allocated = true;
                // The admitted read-only route permits an empty diff.
                modes(tree, &["dispatch-usage"]);
            },
        );
        if matches!(case, "absolute" | "relative" | "dotdot") {
            assert!(allocated, "{case}: {emitted:?}");
            assert_eq!(code, 0, "{case}: {emitted:?}");
            let (state, generation, _, _) = resumed_row(db);
            assert_eq!((state.as_str(), generation), ("completed", 1), "{case}");
        } else {
            assert_eq!(
                (code, emitted),
                (
                    2,
                    vec![(crate::account_executor::compatibility_text("resume"), true)]
                ),
                "{case}"
            );
            assert!(!allocated, "{case}");
            assert_eq!(fs::read(db).unwrap(), before, "{case}");
            assert!(
                !seed.root.join(".mir/dispatch-worktrees").exists(),
                "{case}"
            );
        }
    }
}

fn assert_undefined_agent_admission(declarative: bool) {
    let fixture = supply();
    let (seed, _scope, _target) = setup(&fixture, json!({}));
    let definition = seed.root.join(".claude/agents/worker.md");
    if definition.exists() {
        fs::remove_file(definition).unwrap();
    }
    if declarative {
        let config = seed.root.join(CONFIG);
        let mut value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        value["native_policy"]["agent_route"] = json!({"source":"codex","criteria":"default","backend":"codex","sandbox":"read_only","invalid_lock":"empty"});
        fs::write(config, value.to_string()).unwrap();
        fs::create_dir_all(seed.root.join(".codex/agents")).unwrap();
        fs::write(seed.root.join(".codex/agents/worker.toml"), "invalid = [").unwrap();
    }
    let request = Request {
        argv: &[],
        cwd: &seed.root,
        invoking_home: &seed.root,
        environment: &Default::default(),
        interpreter: Path::new(""),
        bridge_script: Path::new(""),
    };
    let (result, checks) = capture(|| {
        admit_account_dispatch(
            &request,
            json!({"dispatch":true,"dispatch_brief":"brief.json","model":"fixture","reasoning_effort":"low"}),
            &seed.root,
            &fixture.home,
            || {},
        )
    });
    assert!(
        matches!(result, Err(crate::executor_admission::Admission::Refused { code: 1, stderr }) if stderr == b"[mir_executor] DispatchBrief error: no definition for target agent 'worker'\n")
    );
    assert!(!seed.root.join("tasks/jobs.db").exists());
    assert!(!seed.root.join("tasks/dispatch").exists());
    assert!(!checks.contains(&Check::Command));
}

#[test]
fn undefined_agent_account_admission() {
    assert_undefined_agent_admission(false);
}

#[test]
fn undefined_agent_account_declarative_admission() {
    assert_undefined_agent_admission(true);
}
