use handoff_packet::delegation_policy::decide;
use handoff_packet::init_plan::plan_for_host;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

const POLICY: &str = "harness/project-policy.json";
const DECLARATION: &str = "harness/project-hooks.json";
const WRAPPER: &str = "scripts/mir.sh";
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const NOTE: &str = "note: prompt-submit-silent scripts/mir.sh\n";
// The pinned opt-in plan of an empty Git root, as tests/mir_init.rs pins it.
const EMPTY_TEXT: &str = concat!(
    "case: empty\nroute: new-project\ngit: root\n",
    "conversion: convertible\n",
    "operation: mkdir harness\n",
    "operation: write harness/project-hooks.json\n",
    "operation: write .gitignore\n",
);
const EMPTY_JSON: &str = concat!(
    r#"{"schema":"mir.init-plan@1","case":"empty","reason":null,"git":"root","route":"new-project","channels":[],"managed":[],"attention":[],"conversion":"#,
    r#"{"state":"convertible","operations":["#,
    r#"{"op":"mkdir","path":"harness"},"#,
    r#"{"op":"write","path":"harness/project-hooks.json","sha256":"43c323033ad43fc838580c7d18c9d869e8cc8c301ae4a9799bc41036016e2329"},"#,
    r#"{"op":"write","path":".gitignore","sha256":"008a476f5d364818ba002998ab1d86dc51219de9fd746971721178c290df055e"}"#,
    r#"],"refusals":[],"notes":[]},"knowledge":{"claude":"unset","codex":"unset","binding":"absent"}}"#,
    "\n",
);
const EXISTING: &str = "case: existing\nroute: restructure\ngit: root\n";
const FAMILIES: [&str; 12] = [
    "stop_audit",
    "prompt_submit",
    "pre_compact",
    "session_end",
    "post_edit_check",
    "post_edit_memory_sync",
    "merge_gate",
    "delegation",
    "memory_write",
    "plan_cursor",
    "context_pull",
    "documents",
];

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn unadopted() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    (tree, target)
}

fn with_policy(text: &str) -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    write(&target, POLICY, text);
    (tree, target)
}

// Runs mir-init with a disposable home and recording provider stand-ins first on PATH that
// must stay unused.
fn run(tree: &TempDir, args: &[&str]) -> Output {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().canonicalize().unwrap();
    let marker = home.join("provider-ran");
    let script = format!("#!/bin/sh\ntouch '{}'\nexit 97\n", marker.display());
    for name in ["bin/codex", "bin/claude"] {
        write(&home, name, &script);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(home.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let path = std::env::join_paths(std::iter::once(home.join("bin")).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .env("MIR_CAPABILITY_HOME", tree.path().join("capabilities"))
        .env("HOME", &home)
        .env("PATH", path)
        .args(args)
        .output()
        .unwrap();
    assert!(!marker.exists(), "a provider stand-in ran");
    output
}

fn stdout(tree: &TempDir, args: &[&str]) -> String {
    let output = run(tree, args);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn plan_json(target: &Path, except: &[&str]) -> Value {
    serde_json::to_value(plan_for_host(target, None, except, false)).unwrap()
}

fn plan_text(target: &Path) -> String {
    plan_for_host(target, None, &[], false).render_text()
}

fn policy_details(target: &Path) -> Vec<String> {
    let plan = plan_for_host(target, None, &[], false);
    plan.conversion()
        .unwrap()
        .refusals
        .iter()
        .filter(|refusal| refusal.code == "policy-invalid")
        .map(|refusal| {
            assert_eq!(refusal.path.as_deref(), Some(POLICY));
            refusal.detail.clone().unwrap()
        })
        .collect()
}

#[test]
fn absent_policy_keeps_plan_bytes() {
    let (tree, target) = unadopted();
    assert_eq!(stdout(&tree, &["plan", "target"]), EMPTY_TEXT);
    assert_eq!(stdout(&tree, &["plan", "target", "--json"]), EMPTY_JSON);
    // A harness folder without the file, and a harness that is a file: the jobs read no policy
    // there, so the plan has no policy member, lines or refusal.
    for harness_file in [false, true] {
        let (_tree, target) = unadopted();
        if harness_file {
            write(&target, "harness", "not a folder\n");
        } else {
            write(&target, "harness/notes.txt", "notes\n");
        }
        let json = plan_json(&target, &[]);
        assert!(json.get("policy").is_none(), "{json}");
        assert!(policy_details(&target).is_empty());
        let text = plan_text(&target);
        assert!(!text.contains("policy"), "{text}");
    }
    assert!(!target.join("harness").exists());
}

#[test]
fn valid_families_in_fixed_order() {
    // Written in reverse order with every value other than its default.
    let (tree, target) = with_policy(concat!(
        r#"{"documents":{"check_paths":["tasks/plan.md"],"memory_map_exclude":["docs/old/"]},"#,
        r#""context_pull":{"max_query_bytes":"2048","max_results":"20","#,
        r#""max_answer_bytes":"32768","fail_when_only_outdated":"true","facts":"linked_documents"},"#,
        r#""plan_cursor":{"section":"active"},"#,
        r#""memory_write":{"arguments":"strict"},"#,
        r#""delegation":{"mode":"force_codex"},"#,
        r#""merge_gate":{"mode":"pr_gate","missing_sanitize_list":"silent"},"#,
        r#""post_edit_memory_sync":{"scope":"adr_markdown","fact_scope":"decisions_markdown"},"#,
        r#""post_edit_check":{"credential_detail":"presence"},"#,
        r#""session_end":{"handoff":"preserve"},"#,
        r#""pre_compact":{"handoff":"preserve","recovery_file":"tasks/recovery.md"},"#,
        r#""prompt_submit":{"command":"uv run mir"},"#,
        r#""stop_audit":{"review":"off","non_object":"record","assistant_record":"length_sha256","#,
        r#""stop_failure_directory":"audit/failure","stop_directory":"audit/nested"},"#,
        r#""schema_version":1}"#,
    ));
    let lines: String = FAMILIES
        .iter()
        .map(|family| format!("policy: {family} valid\n"))
        .collect();
    assert_eq!(
        stdout(&tree, &["plan", "target"]),
        format!(
            "{EXISTING}{lines}conversion: convertible\n\
             operation: write harness/project-hooks.json\n\
             operation: write .gitignore\n"
        )
    );
    let json = stdout(&tree, &["plan", "target", "--json"]);
    let members: Vec<_> = FAMILIES
        .iter()
        .map(|family| json!({"family": family, "state": "valid"}))
        .collect();
    let plan: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(plan["policy"], json!(members));
    assert_eq!(plan["conversion"]["state"], "convertible");
    // The member sits after the declaration's place and before attention.
    assert!(
        json.contains(r#""managed":[],"policy":[{"family":"stop_audit","state":"valid"},"#),
        "{json}"
    );
    assert!(
        json.contains(r#"{"family":"documents","state":"valid"}],"attention":[]"#),
        "{json}"
    );
    assert!(target.join(POLICY).is_file());
}

#[test]
fn unknown_family_listed_not_refused() {
    // The jobs ignore a family they do not read, even one with a repeated key.
    let (_tree, target) = with_policy(
        r#"{"schema_version":1,"later":{"x":1,"x":2},"stop_audit":{},"a\tlater":{"x":1}}"#,
    );
    let text = plan_text(&target);
    assert!(
        text.contains(concat!(
            "policy: stop_audit valid\n",
            "policy: a\\tlater unknown\n",
            "policy: later unknown\n",
            "conversion: convertible\n",
        )),
        "{text}"
    );
    assert!(!text.contains("refusal:"), "{text}");
    let plan = plan_json(&target, &[]);
    assert_eq!(
        plan["policy"],
        json!([
            {"family": "stop_audit", "state": "valid"},
            {"family": "a\tlater", "state": "unknown"},
            {"family": "later", "state": "unknown"}
        ])
    );
    assert_eq!(plan["conversion"]["refusals"], json!([]));
}

#[test]
fn invalid_family_refuses_and_clears_operations() {
    let (tree, target) = with_policy(
        r#"{"schema_version":1,"prompt_submit":{},"stop_audit":{"assistant_record":"length-sha256"}}"#,
    );
    let refusal = "refusal: policy-invalid harness/project-policy.json stop_audit: invalid assistant_record\n";
    assert_eq!(
        stdout(&tree, &["plan", "target"]),
        format!(
            "{EXISTING}policy: stop_audit invalid\npolicy: prompt_submit valid\n\
             conversion: refused\n{refusal}"
        )
    );
    let plan: Value = serde_json::from_str(&stdout(&tree, &["plan", "target", "--json"])).unwrap();
    assert_eq!(
        plan["conversion"],
        json!({
            "state": "refused",
            "operations": [],
            "refusals": [{
                "code": "policy-invalid",
                "path": POLICY,
                "detail": "stop_audit: invalid assistant_record"
            }],
            "notes": []
        })
    );
    let output = run(&tree, &["apply", "target"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("conversion: refused\n{refusal}")
    );
    assert!(!target.join(DECLARATION).exists());
    assert!(!target.join(".gitignore").exists());
}

type Arrange = Box<dyn Fn(&Path, &Path)>;

#[test]
fn envelope_errors_refuse_without_family_lines() {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases: Vec<(Arrange, &str)> = vec![
        (
            Box::new(|_: &Path, target: &Path| {
                write(target, POLICY, r#"{"schema_version":2,"stop_audit":{}}"#)
            }),
            "schema_version must be integer 1",
        ),
        (
            Box::new(|_: &Path, target: &Path| {
                write(
                    target,
                    POLICY,
                    r#"{"schema_version":1,"stop_audit":{},"stop_audit":{}}"#,
                )
            }),
            "duplicate key",
        ),
        (
            Box::new(|_: &Path, target: &Path| {
                write(target, POLICY, r#"{"schema_version":1,"stop_audit":[]}"#)
            }),
            "family values must be objects",
        ),
        (
            Box::new(|_: &Path, target: &Path| write(target, POLICY, "[]")),
            "first non-space byte must be '{'",
        ),
        (
            Box::new(|_: &Path, target: &Path| write(target, POLICY, r#"{"schema_version":1"#)),
            "invalid JSON object",
        ),
        (
            Box::new(|_: &Path, target: &Path| {
                let text = r#"{"schema_version":1}"#;
                write(
                    target,
                    POLICY,
                    format!("{text}{}", " ".repeat(65_537 - text.len())),
                )
            }),
            "file exceeds 65536 bytes",
        ),
    ];
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        cases.push((
            Box::new(|tree: &Path, target: &Path| {
                write(tree, "elsewhere.json", r#"{"schema_version":1}"#);
                fs::create_dir_all(target.join("harness")).unwrap();
                symlink(tree.join("elsewhere.json"), target.join(POLICY)).unwrap();
            }),
            "file is not a regular file",
        ));
        cases.push((
            Box::new(|tree: &Path, target: &Path| {
                write(
                    tree,
                    "elsewhere/project-policy.json",
                    r#"{"schema_version":1}"#,
                );
                symlink(tree.join("elsewhere"), target.join("harness")).unwrap();
            }),
            "harness is not a real directory",
        ));
    }
    for (setup, reason) in cases {
        let (tree, target) = unadopted();
        setup(tree.path(), &target);
        let text = plan_text(&target);
        assert!(
            text.contains(&format!("refusal: policy-invalid {POLICY} {reason}\n")),
            "{reason}: {text}"
        );
        assert!(!text.contains("\npolicy: "), "{reason}: {text}");
        assert!(!text.contains("\noperation: "), "{reason}: {text}");
        let plan = plan_json(&target, &[]);
        assert!(plan.get("policy").is_none(), "{reason}: {plan}");
        assert_eq!(plan["conversion"]["state"], "refused", "{reason}");
        assert_eq!(policy_details(&target), [reason], "{reason}");
    }
}

// The reason in a job's decline line for this family, run directly against the project.
fn job_reason(root: &Path, job: &str, family: &str) -> String {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_project-hooks"))
        .arg(job)
        .current_dir(root)
        .env_clear()
        .env("HOME", home.path())
        .env("CLAUDE_PROJECT_DIR", root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{job}: {output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let prefix = format!("{POLICY} ({family}): ");
    let start = stdout
        .find(&prefix)
        .unwrap_or_else(|| panic!("{job} printed no decline: {stdout:?}"))
        + prefix.len();
    let rest = &stdout[start..];
    rest[..rest.find(['"', '\n']).unwrap()].to_owned()
}

// The PreToolUse hook's line for the delegation family. In process with an absent account file,
// because the hook itself would go on to the account file of the machine.
fn hook_reason(root: &Path) -> String {
    let event = br#"{"tool_name":"Agent","tool_input":{"subagent_type":"reviewer"}}"#;
    let answer = decide(event, root, || Some(root.join("no-account-file.json"))).unwrap();
    assert_eq!((answer.status, answer.stderr.as_str()), (0, ""));
    let line: Value = serde_json::from_str(&answer.stdout).unwrap();
    let message = line["systemMessage"].as_str().unwrap();
    message
        .strip_prefix(&format!("{POLICY} (delegation): "))
        .unwrap_or_else(|| panic!("{message}"))
        .to_owned()
}

#[test]
fn plan_reasons_match_job_declines() {
    let long = "a".repeat(256);
    let stop: &[&str] = &["stop-audit", "stop-failure-audit"];
    let prompt: &[&str] = &["prompt-submit"];
    let compact: &[&str] = &["pre-compact", "post-compact"];
    let session_end: &[&str] = &["session-end"];
    let check: &[&str] = &["post-edit-check"];
    let sync: &[&str] = &["post-edit-memory-sync"];
    let gate: &[&str] = &["pre-merge-gate"];
    let hook: &[&str] = &[];
    let rows: Vec<(&str, &[&str], String, &str)> =
        vec![
        ("stop_audit", stop, r#"{"stop_directory":""}"#.into(), "invalid stop_directory"),
        ("stop_audit", stop, r#"{"stop_directory":"a\\b"}"#.into(), "invalid stop_directory"),
        (
            "stop_audit",
            stop,
            r#"{"stop_failure_directory":"a/../b"}"#.into(),
            "invalid stop_failure_directory",
        ),
        (
            "stop_audit",
            stop,
            r#"{"stop_failure_directory":"/a"}"#.into(),
            "invalid stop_failure_directory",
        ),
        (
            "stop_audit",
            stop,
            format!(r#"{{"stop_failure_directory":"{long}"}}"#),
            "invalid stop_failure_directory",
        ),
        (
            "stop_audit",
            stop,
            r#"{"assistant_record":"length-sha256"}"#.into(),
            "invalid assistant_record",
        ),
        ("stop_audit", stop, r#"{"non_object":true}"#.into(), "invalid non_object"),
        ("stop_audit", stop, r#"{"review":"on"}"#.into(), "invalid review"),
        ("stop_audit", stop, r#"{"later_key":1}"#.into(), "unknown key"),
        ("stop_audit", stop, r#"{"review":{"a":1,"a":2}}"#.into(), "duplicate key"),
        // Two bad keys: the first reason in the job's own order.
        (
            "stop_audit",
            stop,
            r#"{"review":"on","stop_failure_directory":""}"#.into(),
            "invalid stop_failure_directory",
        ),
        (
            "stop_audit",
            stop,
            r#"{"non_object":"x","assistant_record":"x"}"#.into(),
            "invalid assistant_record",
        ),
        ("prompt_submit", prompt, r#"{"command":"mir"}"#.into(), "invalid command"),
        ("prompt_submit", prompt, r#"{"command":1}"#.into(), "invalid command"),
        (
            "prompt_submit",
            prompt,
            r#"{"command":"scripts/mir.sh","later_key":1}"#.into(),
            "unknown key",
        ),
        (
            "pre_compact",
            compact,
            r#"{"handoff":"keep"}"#.into(),
            "invalid handoff",
        ),
        (
            "pre_compact",
            compact,
            r#"{"recovery_file":"tasks/recovery.md"}"#.into(),
            "recovery_file requires handoff preserve",
        ),
        (
            "pre_compact",
            compact,
            r#"{"handoff":"preserve","recovery_file":"tasks/handoffs/session-handoff-LATEST.md"}"#
                .into(),
            "invalid recovery_file",
        ),
        (
            "pre_compact",
            compact,
            r#"{"handoff":"preserve","recovery_file":"../recovery.md"}"#.into(),
            "invalid recovery_file",
        ),
        (
            "pre_compact",
            compact,
            r#"{"handoff":"keep","recovery_file":"x"}"#.into(),
            "invalid handoff",
        ),
        ("session_end", session_end, r#"{"handoff":1}"#.into(), "invalid handoff"),
        (
            "session_end",
            session_end,
            r#"{"recovery_file":"tasks/recovery.md"}"#.into(),
            "unknown key",
        ),
        (
            "post_edit_check",
            check,
            r#"{"credential_detail":"all"}"#.into(),
            "invalid credential_detail",
        ),
        (
            "post_edit_memory_sync",
            sync,
            r#"{"scope":"all"}"#.into(),
            "invalid scope",
        ),
        (
            "post_edit_memory_sync",
            sync,
            r#"{"fact_scope":"native"}"#.into(),
            "invalid fact_scope",
        ),
        ("merge_gate", gate, r#"{"mode":"on"}"#.into(), "invalid mode"),
        (
            "merge_gate",
            gate,
            r#"{"missing_sanitize_list":"loud"}"#.into(),
            "invalid missing_sanitize_list",
        ),
        (
            "merge_gate",
            gate,
            r#"{"missing_sanitize_list":"loud","mode":"on"}"#.into(),
            "invalid mode",
        ),
        ("delegation", hook, r#"{"mode":"on"}"#.into(), "invalid mode"),
        ("delegation", hook, r#"{"mode":null}"#.into(), "invalid mode"),
        // The older spelling belongs to the account file only.
        ("delegation", hook, r#"{"mode":"obey_user"}"#.into(), "invalid mode"),
        (
            "delegation",
            hook,
            r#"{"mode":"select","claude_sub_agent_codex_launch":"allowed"}"#.into(),
            "unknown key",
        ),
        // No job reads this family: `memory insert` does.
        ("memory_write", &[], r#"{"arguments":"loose"}"#.into(), "invalid arguments"),
        ("memory_write", &[], r#"{"later_key":1}"#.into(), "unknown key"),
        // Nor this one: `mir loop` does, with the same reasons (tests/fixtures/move/lp.json).
        ("plan_cursor", &[], r#"{"section":"last"}"#.into(), "invalid section"),
        ("plan_cursor", &[], r#"{"section":"first","later":1}"#.into(), "unknown key"),
        // Nor this one: `context pull` does, with the same reasons (tests/fixtures/move/cp.json).
        ("context_pull", &[], r#"{"max_query_bytes":"0"}"#.into(), "invalid max_query_bytes"),
        ("context_pull", &[], r#"{"max_results":20}"#.into(), "invalid max_results"),
        ("context_pull", &[], r#"{"max_answer_bytes":"+9"}"#.into(), "invalid max_answer_bytes"),
        (
            "context_pull",
            &[],
            r#"{"fail_when_only_outdated":"yes"}"#.into(),
            "invalid fail_when_only_outdated",
        ),
        ("context_pull", &[], r#"{"facts":"none"}"#.into(), "invalid facts"),
        ("context_pull", &[], r#"{"max_hits":"20"}"#.into(), "unknown key"),
        // Nor this one: `check docs` does, with the same reasons (tests/fixtures/check_docs.json).
        ("documents", &[], r#"{"check_paths":"docs/a.md"}"#.into(), "invalid check_paths"),
        ("documents", &[], r#"{"check_paths":["/a.md"]}"#.into(), "invalid check_paths"),
        (
            "documents",
            &[],
            r#"{"memory_map_exclude":["docs/","../"]}"#.into(),
            "invalid memory_map_exclude",
        ),
        ("documents", &[], r#"{"promised":[]}"#.into(), "unknown key"),
        // `closing-check` gives the same reasons (tests/closing_check.rs).
        ("closing_check", &[], r#"{"mode":"on"}"#.into(), "invalid mode"),
        ("closing_check", &[], r#"{"files":"10"}"#.into(), "invalid files"),
        ("closing_check", &[], r#"{"files":10001}"#.into(), "invalid files"),
        ("closing_check", &[], r#"{"number":10}"#.into(), "unknown key"),
    ];
    for (family, jobs, value, reason) in rows {
        let (_tree, target) = with_policy(&format!(r#"{{"schema_version":1,"{family}":{value}}}"#));
        assert_eq!(
            policy_details(&target),
            [format!("{family}: {reason}")],
            "{family} {value}"
        );
        for job in jobs {
            assert_eq!(job_reason(&target, job, family), reason, "{job} {value}");
        }
        if family == "delegation" {
            assert_eq!(hook_reason(&target), reason, "{value}");
        }
    }
    // Envelope reasons carry no family in the plan; a job names its own family.
    for (text, reason) in [
        (
            r#"{"schema_version":2}"#,
            "schema_version must be integer 1",
        ),
        (
            r#"{"schema_version":1,"later":[]}"#,
            "family values must be objects",
        ),
        (
            r#"{"schema_version":1,"later":{},"later":{}}"#,
            "duplicate key",
        ),
        ("[]", "first non-space byte must be '{'"),
        (r#"{"schema_version":1"#, "invalid JSON object"),
    ] {
        let (_tree, target) = with_policy(text);
        assert_eq!(policy_details(&target), [reason], "{text}");
        for (job, family) in [
            ("stop-audit", "stop_audit"),
            ("pre-merge-gate", "merge_gate"),
        ] {
            assert_eq!(job_reason(&target, job, family), reason, "{job} {text}");
        }
        assert_eq!(hook_reason(&target), reason, "{text}");
    }
}

// The job accepts these values when it reads the policy and refuses them only when it writes the
// recovery file (tests/project_policy_compact.rs pins that), so the plan refuses them up front.
// The rule is the job's: ASCII case folded, the log itself, a path under it, or a folder above it.
#[test]
fn recovery_file_on_the_invocation_log_refused() {
    for (value, refused) in [
        (".mir/runtime/hook-invocations.jsonl", true),
        (".MIR/Runtime/Hook-Invocations.JSONL", true),
        (".mir/runtime/hook-invocations.jsonl/recovery.md", true),
        (".mir/runtime", true),
        (".mir", true),
        // Beside the log, not on it: the job writes these.
        (".mir/runtime/recovery.md", false),
        (".mir/runtime/hook-invocations.jsonl.md", false),
        (".mir/runtime-recovery.md", false),
    ] {
        let policy = json!({
            "schema_version": 1,
            "pre_compact": {"handoff": "preserve", "recovery_file": value}
        });
        let (_tree, target) = with_policy(&policy.to_string());
        let expected: Vec<String> = if refused {
            vec!["pre_compact: recovery_file conflicts with the invocation log".into()]
        } else {
            Vec::new()
        };
        assert_eq!(policy_details(&target), expected, "{value}");
    }
}

// As above: the job never writes into the repository or over the memory.
#[test]
fn recovery_file_in_the_repository_or_on_the_memory_refused() {
    for (value, refused) in [
        (".git", true),
        (".Git/info/recovery.md", true),
        (".mir/memory.db", true),
        (".mir/memory.db-wal", true),
        (".github/recovery.md", false),
        (".mir/memory.md", false),
    ] {
        let policy = json!({
            "schema_version": 1,
            "pre_compact": {"handoff": "preserve", "recovery_file": value}
        });
        let (_tree, target) = with_policy(&policy.to_string());
        let expected: Vec<String> = if refused {
            vec!["pre_compact: recovery_file is in the repository or on the memory".into()]
        } else {
            Vec::new()
        };
        assert_eq!(policy_details(&target), expected, "{value}");
    }
}

#[test]
fn prompt_submit_silent_note_only_without_wrapper() {
    fn noted(target: &Path, except: &[&str]) -> bool {
        plan_for_host(target, None, except, false)
            .render_text()
            .contains(NOTE)
    }
    let default = r#"{"schema_version":1,"stop_audit":{}}"#;
    let (_tree, target) = with_policy(default);
    assert!(noted(&target, &[]));
    assert_eq!(
        plan_json(&target, &[])["conversion"]["notes"],
        json!([{"kind": "prompt-submit-silent", "path": WRAPPER}])
    );
    // The job is not served, or not silent.
    assert!(!noted(&target, &["prompt-submit"]));
    write(&target, WRAPPER, "#!/bin/sh\n");
    assert!(!noted(&target, &[]));
    let (_tree, target) =
        with_policy(r#"{"schema_version":1,"prompt_submit":{"command":"scripts/mir.sh"}}"#);
    assert!(noted(&target, &[]));
    let (_tree, target) =
        with_policy(r#"{"schema_version":1,"prompt_submit":{"command":"uv run mir"}}"#);
    assert!(!noted(&target, &[]));
    // An invalid policy refuses instead, and without the file the plan keeps its bytes.
    let (_tree, target) = with_policy(r#"{"schema_version":1,"stop_audit":{"review":"on"}}"#);
    assert!(!noted(&target, &[]));
    let (_tree, target) = unadopted();
    assert!(!noted(&target, &[]));
    // A declaration already in place decides whether the job is served.
    for (declaration, served) in [
        (CENTRAL.to_vec(), true),
        (
            br#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["prompt-submit"]}"#
                .to_vec(),
            false,
        ),
    ] {
        let (_tree, target) = with_policy(default);
        write(&target, DECLARATION, declaration);
        write(&target, ".gitignore", ".mir/\n");
        assert_eq!(noted(&target, &[]), served, "{served}");
    }
}
