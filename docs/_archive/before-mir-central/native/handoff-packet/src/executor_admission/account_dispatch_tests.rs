use super::*;
use crate::account_executor::admission_checks::{Check, capture};
use crate::executor_verifier::account_verifier_tests::Fixture;
use std::os::unix::fs::symlink;

const DEFINITION: &str = ".claude/agents/sample-agent.md";
const MARKDOWN: &str =
    "---\nexecution_backend: codex\ndisallowedTools: [Write, Edit]\n---\nFixture instructions.\n";

#[test]
fn account_execute_policy_dispatch_has_no_argv_authority() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path().canonicalize().unwrap();
    fs::create_dir(root.join(".git")).unwrap();
    fs::create_dir(root.join("tasks")).unwrap();
    let request = Request {
        argv: &["execute".into()],
        cwd: &root,
        invoking_home: &root,
        environment: &BTreeMap::new(),
        interpreter: Path::new(""),
        bridge_script: Path::new(""),
    };
    TEST_POLICY_DISPATCH.set(true);
    let (result, checks) = capture(|| {
        let args = json!({"dispatch":false,"change_id":"fixture","category":"unit"});
        admit_account_execute(request, args, root.clone(), &mut None)
    });
    assert!(!TEST_POLICY_DISPATCH.get(), "{result:?}");
    assert!(matches!(
        result,
        Ok(Admission::Refused { code: 2, stderr })
            if stderr == crate::account_executor::compatibility_text("execute --dispatch").as_bytes()
    ));
    assert!(!checks.contains(&Check::Command));
    assert_eq!(fs::read_dir(root.join("tasks")).unwrap().count(), 0);
}

#[test]
fn account_dispatch_refuses_late_python_and_root_redirect() {
    let fixture = Fixture::new();
    let marker = fixture.home.join("spawned");
    fixture.compile(
        "git-diff-check",
        &format!(
            r#"
        #include <stdio.h>
        int main(void) {{
            FILE *marker = fopen({}, "w");
            if (marker) fclose(marker);
            return 99;
        }}
    "#,
            serde_json::to_string(marker.to_str().unwrap()).unwrap()
        ),
    );
    let stand_in = fixture.path("git-diff-check");
    let account = crate::delegation_policy::account_file_in(&fixture.home);
    assert_eq!(
        std::process::Command::new(&stand_in)
            .env_clear()
            .status()
            .unwrap()
            .code(),
        Some(99)
    );
    assert!(marker.is_file(), "stand-in must mark a scrubbed spawn");
    fs::remove_file(&marker).unwrap();
    for (case, expected) in [
        (
            "python-only",
            "Python bridges and interpreters are unsupported",
        ),
        ("python", "Python bridges and interpreters are unsupported"),
        (
            "interpreter",
            "Python bridges and interpreters are unsupported",
        ),
        (
            "late-python",
            "Python bridges and interpreters are unsupported",
        ),
        (
            "late-interpreter",
            "Python bridges and interpreters are unsupported",
        ),
        ("bridge", "Python bridges and interpreters are unsupported"),
        (
            "bridge-result",
            "Python bridges and interpreters are unsupported",
        ),
        ("hook", "executable command hooks are unsupported"),
        ("alias", "scope"),
        ("root", "scope"),
        ("late-root", "scope"),
        ("lift", "compatibility"),
        ("profile-lift", "compatibility"),
        ("profile-utf8", "invalid .mir/repo-profile.toml"),
        ("profile-toml", "invalid .mir/repo-profile.toml"),
        ("brief-only", "missing brief"),
        ("brief", "missing brief"),
        ("routing-source", "routing policy must be a JSON object"),
        ("route-only", "routing policy must be a JSON object"),
        ("route", "routing policy must be a JSON object"),
        (
            "criteria-container",
            "model-routing lock `agent_criteria` must be a JSON object",
        ),
        (
            "criteria-entry",
            "model-routing lock `agent_criteria[sample-agent]` must be a JSON object",
        ),
        ("verifier", "unknown-verifier:git-diff-check"),
        ("result", "after_provider_call result policy is unsupported"),
        ("backend", "compatibility"),
        ("sandbox", "compatibility"),
        ("approvals", "compatibility"),
        ("async", "compatibility"),
        ("argv", "compatibility"),
        ("version", "compatibility"),
        ("contract", "compatibility"),
        ("unbound", "compatibility"),
        ("oversized", "compatibility"),
        ("prompt", "compatibility"),
        ("file", "compatibility"),
        ("artifacts", "compatibility"),
        ("resume", "compatibility"),
        ("config-link", "scope"),
        ("profile-link", "scope"),
        ("routing-link", "scope"),
        ("ledger-link", "scope"),
        ("db-link", "scope"),
        ("db-sidecar", "scope"),
        ("db-hard-link", "scope"),
        ("config-hard-link", "scope"),
        ("definition-hard-link", "scope"),
        ("supply", "supply"),
        (
            "absent-profile-and-definition",
            "DispatchBrief error: no definition for target agent 'sample-agent'",
        ),
        ("snapshot-admitted", ""),
        ("admitted", ""),
    ] {
        let tree = tempfile::tempdir().unwrap();
        let base = tree.path().canonicalize().unwrap();
        let root = base.join("checkout");
        for dir in [
            ".git",
            ".mir",
            "config",
            "tasks",
            "tools/mir_executor",
            "outside",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let environment = BTreeMap::from([("PATH".into(), root.clone().into_os_string())]);
        let mut args = json!({"dispatch":true,"repo_root":root,"dispatch_brief":"brief.json"});
        let mut config = json!({
            "native_policy":{"version":1,"brief_profile":{"name":"base_v1"}},
            "verifiers":{"git-diff-check":[stand_in]},
            "require_review":true,
        });
        let mut brief = json!({
            "version":2,"task_id":"sample","slice_id":"first","target_agent":"sample-agent",
            "user_intent":"Sample request","expanded_goal":"original goal","owned_scope":["src"],
            "verification_ids":["git-diff-check"],"stop_conditions":["done"],
            "resume_state_ref":"tasks/dispatch/sample/first.json",
            "source_refs":{"task_spec":"spec.md","phase":"phase.md"}
        });
        let mut route = json!({"policy":{}});
        let mut profile = "";
        let python = root.join("tools/mir_executor/local.py");
        let alias = root.join("alias");
        let outside = root.join("outside");
        let native = &mut config["native_policy"];
        match case {
            "python" | "python-only" => {
                fs::copy(&stand_in, &python).unwrap();
            }
            "interpreter" => {
                fs::copy(&stand_in, root.join("python3")).unwrap();
            }
            "bridge-result" => {
                fs::write(&python, "def dispatch_provider_call(*args):\n    pass\n").unwrap();
            }
            "alias" | "late-root" => {
                symlink(if case == "alias" { &outside } else { &root }, &alias).unwrap();
                native["target_admission"] = json!({"family":{
                    "mode":"alias_map","aliases":{"sample":alias},
                    "unknown":{"kind":"ValueError","message":"unknown family"}
                }});
                args["family"] = json!("sample");
            }
            "root" => args["repo_root"] = json!(outside),
            "lift" => args["allow_harness_self_modify"] = json!(true),
            "profile-lift" => profile = "[repo]\nrepository_type = 'meta_harness'\n",
            "profile-toml" => profile = "[repo",
            "brief-only" => args["dispatch_brief"] = json!("missing.json"),
            "route-only" => route = json!({"policy":false}),
            "routing-source" => {
                fs::write(root.join("config/sub-agent-policy.json"), "false").unwrap();
            }
            "criteria-container" => route["agent_criteria"] = json!(false),
            "criteria-entry" => route["agent_criteria"]["sample-agent"] = json!(false),
            "brief" | "route" | "verifier" => {
                config["verifiers"] = json!({});
                if case != "verifier" {
                    route = json!({"policy":false});
                }
                if case == "brief" {
                    args["dispatch_brief"] = json!("missing.json");
                }
            }
            "result" => {
                native["result_policy"] = json!({"provider_output":"sanitize_persisted_text"})
            }
            "backend" => {
                fs::create_dir(root.join("harness")).unwrap();
                fs::write(
                    root.join("harness/project-policy.json"),
                    r#"{"schema_version":1,"delegation":{"mode":"force_claude"}}"#,
                )
                .unwrap();
            }
            "sandbox" => config["codex_sandbox_default"] = json!("danger-full-access"),
            "approvals" => args["approval_policy"] = json!("on-request"),
            "async" => args["use_async"] = json!(true),
            "argv" => args["verify_cmds"] = json!(["git diff --check"]),
            "version" => brief["version"] = json!(1),
            "contract" => native["brief_profile"]["name"] = json!("closed_verifier_v2"),
            "unbound" => args["dispatch_brief"] = Value::Null,
            "oversized" => config["input_limit_bytes"] = json!(1),
            "prompt" => args["codex_args"] = json!("prompt"),
            "file" => args["codex_args_file"] = json!("prompt.txt"),
            "artifacts" => args["artifacts_dir"] = json!("elsewhere"),
            "resume" => args["resume_job_id"] = json!("prior"),
            "supply" => {
                config["verifiers"]["git-diff-check"] =
                    json!([outside.join(stand_in.strip_prefix(&fixture.home).unwrap())]);
            }
            "snapshot-admitted" | "absent-profile-and-definition" | "definition-hard-link" => {
                native["agent_route"] = json!({
                    "source":"claude","criteria":"declared","backend":"codex",
                    "sandbox":"unset","invalid_lock":"error"
                });
            }
            _ => {}
        }
        if case != "absent-profile-and-definition" {
            fs::create_dir_all(root.join(".claude/agents")).unwrap();
            fs::write(root.join(DEFINITION), MARKDOWN).unwrap();
        }
        if matches!(case, "admitted" | "snapshot-admitted") {
            profile = "[repo]\nslug = 'sample-checkout'\n";
            route["policy"]["routing"]["by_category"]["unit"]["model"] = json!("gpt-5.4");
            if case == "admitted" {
                // The account file supplies the routes, whatever the lock holds in their place.
                fs::create_dir_all(account.parent().unwrap()).unwrap();
                fs::write(&account, route["policy"].take().to_string()).unwrap();
            }
            route["agent_criteria"]["sample-agent"]["category"] = json!("unit");
            config["input_limit_bytes"] = json!(8192);
        }
        if matches!(case, "hook" | "python" | "interpreter" | "bridge-result") {
            config["native_policy"]["hooks"] = json!({
                "executable":"stand-in","argv":[],"hooks":["writer_scope"],
                "sha256":crate::digest::sha256(&fs::read(&stand_in).unwrap())
            });
        }
        for name in ["stand-in", "git", "codex", "claude"] {
            fs::copy(&stand_in, root.join(name)).unwrap();
        }
        for (label, path, value) in [
            (
                "config-link",
                "config/mir-executor.local.json",
                config.to_string(),
            ),
            ("profile-link", ".mir/repo-profile.toml", profile.into()),
            (
                "routing-link",
                "config/model-routing.lock.json",
                route.to_string(),
            ),
            ("ledger-link", "tasks/tdd.json", "{}".into()),
            ("db-link", "tasks/jobs.db", "".into()),
        ] {
            if case == label {
                fs::write(outside.join("input"), value).unwrap();
                symlink(outside.join("input"), root.join(path)).unwrap();
            } else if !matches!(label, "db-link" | "ledger-link") {
                fs::write(root.join(path), value).unwrap();
            }
        }
        if case == "profile-utf8" {
            fs::write(root.join(".mir/repo-profile.toml"), b"[repo]\n\xff").unwrap();
        }
        if case == "absent-profile-and-definition" {
            fs::remove_file(root.join(".mir/repo-profile.toml")).unwrap();
        }
        if let Some(path) = match case {
            "config-hard-link" => Some("config/mir-executor.local.json"),
            "definition-hard-link" => Some(DEFINITION),
            _ => None,
        } {
            let sibling = base.join("sibling");
            fs::create_dir_all(sibling.join(".git")).unwrap();
            let foreign = sibling.join(path);
            fs::create_dir_all(foreign.parent().unwrap()).unwrap();
            fs::rename(root.join(path), &foreign).unwrap();
            fs::hard_link(&foreign, root.join(path)).unwrap();
        }
        if case == "ledger-link" {
            args["change_id"] = json!("sample");
            args["category"] = json!("unit");
        }
        if case == "db-sidecar" {
            symlink(outside.join("uncreated"), root.join("tasks/jobs.db-wal")).unwrap();
        }
        if case == "db-hard-link" {
            let sibling = base.join("sibling");
            fs::create_dir_all(sibling.join(".git")).unwrap();
            fs::write(sibling.join("jobs.db"), b"").unwrap();
            fs::hard_link(sibling.join("jobs.db"), root.join("tasks/jobs.db")).unwrap();
        }
        if matches!(case, "admitted" | "snapshot-admitted") {
            fs::write(
                root.join("tasks/tdd.json"),
                r#"{"sample":{"categories":{"unit":{"status":"planned"}}}}"#,
            )
            .unwrap();
            args["change_id"] = json!("sample");
            args["category"] = json!("unit");
        }
        let raw = brief.to_string();
        fs::write(root.join("brief.json"), &raw).unwrap();
        let request = Request {
            argv: &["execute".into(), "--dispatch".into()],
            cwd: &root,
            invoking_home: &root,
            environment: &environment,
            interpreter: Path::new(""),
            bridge_script: if case == "bridge" {
                &stand_in
            } else {
                Path::new("")
            },
        };
        let home = if case == "supply" {
            &outside
        } else {
            &fixture.home
        };
        let (result, checks) = capture(|| {
            admit_account_dispatch(&request, args, &root, home, || {
                if case == "late-python" {
                    fs::copy(&stand_in, &python).unwrap();
                }
                if case == "late-interpreter" {
                    fs::copy(&stand_in, root.join("python3")).unwrap();
                }
                if case == "late-root" {
                    fs::remove_file(&alias).unwrap();
                    symlink(&outside, &alias).unwrap();
                }
                if matches!(case, "admitted" | "snapshot-admitted") {
                    for path in [
                        "brief.json",
                        "tasks/tdd.json",
                        "config/model-routing.lock.json",
                        "config/mir-executor.local.json",
                        ".mir/repo-profile.toml",
                        DEFINITION,
                    ] {
                        fs::remove_file(root.join(path)).unwrap();
                    }
                    assert_eq!(fs::remove_file(&account).is_ok(), case == "admitted");
                }
            })
        });
        assert!(
            !checks.contains(&Check::Command),
            "{case}: admission prepared a child command"
        );
        assert!(!marker.exists(), "{case}");
        if matches!(case, "admitted" | "snapshot-admitted") {
            let read = Check::Read(root.join(DEFINITION));
            assert_eq!(
                checks.iter().filter(|check| **check == read).count(),
                1,
                "{case}: definition read count"
            );
            let leaves: Vec<_> = checks
                .iter()
                .filter_map(|check| match check {
                    Check::Leaf(path) => Some(path.strip_prefix(&root).unwrap()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                leaves,
                [
                    "tasks/jobs.db",
                    "tasks/jobs.db-journal",
                    "tasks/jobs.db-wal",
                    "tasks/jobs.db-shm"
                ]
                .map(Path::new),
                "{case}: jobs DB leaf checks"
            );
        }
        if matches!(case, "admitted" | "snapshot-admitted") {
            let prepared = result.unwrap();
            assert_eq!(prepared.root, root);
            assert_eq!(prepared.brief.prompt(), "original goal");
            assert_eq!(
                prepared.brief.sha256(),
                crate::digest::sha256(raw.as_bytes())
            );
            assert_eq!(prepared.args["model"], "gpt-5.4");
            let route = prepared.route.unwrap();
            if case == "admitted" {
                assert_eq!(route["base_instructions"], "Fixture instructions.");
            }
            assert_eq!(
                route["definition_sha256"],
                crate::digest::sha256(MARKDOWN.as_bytes())
            );
            assert_eq!(route["sandbox"], "read-only");
            assert_eq!(prepared.args["allow_paths"], json!(["src"]));
            assert_eq!(prepared.args["verify_cmds"], json!(["git-diff-check"]));
            assert_eq!(
                prepared.profile["repo"]["slug"].as_str(),
                Some("sample-checkout")
            );
            assert_eq!(prepared.local.raw()["input_limit_bytes"], 8192);
            assert!(prepared.ledger.unwrap().get("sample").is_some());
            assert_eq!(prepared.jobs_db, root.join("tasks/jobs.db"));
            assert!(!prepared.jobs_db.exists());
            continue;
        }
        let error = result.expect_err(case);
        let (code, diagnostic) = match expected {
            "scope" => (2, "mir executor: account project scope refused\n".into()),
            "compatibility" => (2, "mir executor: execute --dispatch requires Python compatibility; use the existing project executor\n".into()),
            "supply" => (127, "mir: account executor unavailable; sync Mir capabilities for this account\n".into()),
            "missing brief" =>
                (1, format!("[mir_executor] DispatchBrief error: [Errno 2] No such file or directory: '{}'\n", root.join("missing.json").display())),
            _ => (1, format!("[mir_executor] {expected}\n")),
        };
        let Admission::Refused {
            code: actual,
            stderr,
        } = error
        else {
            panic!("{case}: {error:?}");
        };
        assert_eq!(
            (actual, String::from_utf8(stderr).unwrap()),
            (code, diagnostic),
            "{case}"
        );
        assert_eq!(
            fs::read_dir(root.join("tasks")).unwrap().count(),
            usize::from(matches!(
                case,
                "ledger-link" | "db-link" | "db-sidecar" | "db-hard-link"
            ))
        );
        assert!(!root.join(".mir/dispatch-worktrees").exists());
        assert!(fs::read_dir(root.join(".git")).unwrap().next().is_none());
    }
}
