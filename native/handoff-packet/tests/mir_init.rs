use std::ffi::OsStr;
use std::fs;
use std::process::{Command, Output};
use tempfile::TempDir;

const USAGE: &str = concat!(
    "usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json] [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests] [--renew]\n",
    "       mir-init apply <target> [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests [--tests-plan <sha256>]] [--renew --renew-plan <sha256>]\n",
    "       mir-init guide [<target>] [--except <job>]...\n",
    "       mir-init account <plan|apply|restore> ... (see mir-init account --help)\n",
);
const REVISION: &str = "abcdef0123456789abcdef0123456789abcdef01";
const REVISION_64: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
const OPT_IN_TEXT: &str = concat!(
    "conversion: convertible\n",
    "operation: mkdir harness\n",
    "operation: write harness/project-hooks.json\n",
    "operation: write .gitignore\n",
);
const OPT_IN_JSON: &str = concat!(
    r#"{"state":"convertible","operations":["#,
    r#"{"op":"mkdir","path":"harness"},"#,
    r#"{"op":"write","path":"harness/project-hooks.json","sha256":"43c323033ad43fc838580c7d18c9d869e8cc8c301ae4a9799bc41036016e2329"},"#,
    r#"{"op":"write","path":".gitignore","sha256":"008a476f5d364818ba002998ab1d86dc51219de9fd746971721178c290df055e"}"#,
    r#"],"refusals":[],"notes":[]}"#,
);
const EMPTY_TEXT: &str = "case: empty\nroute: new-project\ngit: root\n";
const MISSING_TEXT: &str = "case: blocked\nreason: missing\ngit: none\n";

fn run(tree: &TempDir, args: &[impl AsRef<OsStr>]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .env("MIR_CAPABILITY_HOME", tree.path().join("capabilities"))
        .args(args)
        .output()
        .unwrap()
}

fn check(output: Output, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(output.stdout, stdout.as_bytes());
    assert_eq!(output.stderr, stderr.as_bytes());
}

fn git_root(tree: &TempDir, target: &str) {
    fs::create_dir_all(tree.path().join(target).join(".git")).unwrap();
}

fn opt_in_json(prefix: &str) -> String {
    let knowledge = r#"{"claude":"unset","codex":"unset","binding":"absent"}"#;
    format!("{prefix}{OPT_IN_JSON},\"knowledge\":{knowledge}}}\n")
}

fn check_plan(tree: &TempDir, args: &[&str], code: i32, text: &str, json: &str) {
    let plain = run(tree, args);
    let json_output = run(tree, &[args, &["--json"]].concat());
    check(plain, code, text, "");
    check(json_output, code, json, "");
}

#[test]
fn empty() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    check_plan(
        &tree,
        &["plan", "target"],
        0,
        &(EMPTY_TEXT.to_owned() + OPT_IN_TEXT),
        &opt_in_json(
            r#"{"schema":"mir.init-plan@1","case":"empty","reason":null,"git":"root","route":"new-project","channels":[],"managed":[],"attention":[],"conversion":"#,
        ),
    );
}

#[test]
fn existing() {
    let tree = tempfile::tempdir().unwrap();
    let target = "project \u{00e9}";
    git_root(&tree, target);
    fs::write(tree.path().join(target).join("README.md"), "project\n").unwrap();
    check_plan(
        &tree,
        &["plan", target],
        0,
        &("case: existing\nroute: restructure\ngit: root\n".to_owned() + OPT_IN_TEXT),
        &opt_in_json(
            r#"{"schema":"mir.init-plan@1","case":"existing","reason":null,"git":"root","route":"restructure","channels":[],"managed":[],"attention":[],"conversion":"#,
        ),
    );
}

#[test]
fn adopted_with_two_channels() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let target = tree.path().join("target");
    fs::create_dir(target.join(".mir")).unwrap();
    fs::write(
        target.join(".mir/capability-lock.json"),
        format!(r#"{{"source":{{"commit":"{REVISION}"}}}}"#),
    )
    .unwrap();
    fs::write(target.join("HARNESS.md"), "# Harness\n").unwrap();
    let text = format!(
        "case: adopted\nroute: update\ngit: root\n\
         channel: capability-lock .mir/capability-lock.json {REVISION} same\n\
         channel: starter HARNESS.md - unknown\n"
    );
    let json = opt_in_json(concat!(
        r#"{"schema":"mir.init-plan@1","case":"adopted","reason":null,"git":"root","route":"update","channels":["#,
        r#"{"channel":"capability-lock","marker":".mir/capability-lock.json","revision":"REVISION","relation":"same"},"#,
        r#"{"channel":"starter","marker":"HARNESS.md","revision":null,"relation":"unknown"}],"managed":[],"attention":[],"conversion":"#,
    ))
    .replace("REVISION", REVISION);
    check_plan(
        &tree,
        &["plan", "target", "--provider-revision", REVISION],
        0,
        &(text + OPT_IN_TEXT),
        &json,
    );
}

#[test]
fn blocked_missing() {
    let tree = tempfile::tempdir().unwrap();
    check_plan(
        &tree,
        &["plan", "missing"],
        3,
        MISSING_TEXT,
        concat!(
            r#"{"schema":"mir.init-plan@1","case":"blocked","reason":"missing","git":"none","route":null,"channels":[],"managed":[],"attention":[],"conversion":null}"#,
            "\n"
        ),
    );
}

#[test]
fn usage_errors() {
    let tree = tempfile::tempdir().unwrap();
    let short = &REVISION[..39];
    let uppercase = REVISION.to_ascii_uppercase();
    let cases: &[&[&str]] = &[
        &[],
        &["unknown"],
        &["plan", "first", "second"],
        &["plan", "--unknown"],
        &["plan", "--provider-revision"],
        &["plan", "--provider-revision", short],
        &["plan", "--provider-revision", &uppercase],
        &[
            "plan",
            "--provider-revision",
            REVISION,
            "--provider-revision",
            REVISION,
        ],
        &["plan", "--json", "--json"],
        &["--help", "plan"],
        &["-h", "plan"],
        &["--version", "plan"],
    ];
    for args in cases {
        let output = run(&tree, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        assert_eq!(output.stderr, USAGE.as_bytes(), "{args:?}");
    }
}

#[test]
fn help_and_version() {
    let tree = tempfile::tempdir().unwrap();
    check(run(&tree, &["--help"]), 0, USAGE, "");
    check(run(&tree, &["-h"]), 0, USAGE, "");
    check(run(&tree, &["--version"]), 0, "mir-init 0.1.0\n", "");
}

#[test]
fn option_order() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let before = run(
        &tree,
        &[
            "plan",
            "--json",
            "--provider-revision",
            REVISION_64,
            "target",
        ],
    );
    let after = run(
        &tree,
        &[
            "plan",
            "target",
            "--provider-revision",
            REVISION_64,
            "--json",
        ],
    );
    assert!(!before.stdout.is_empty());
    assert_eq!(before.status.code(), Some(0));
    assert_eq!(after.status.code(), Some(0));
    assert_eq!(before.stdout, after.stdout);
    assert!(before.stderr.is_empty() && after.stderr.is_empty());
}

#[test]
fn default_target_is_working_directory() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, ".");
    check(
        run(&tree, &["plan"]),
        0,
        &(EMPTY_TEXT.to_owned() + OPT_IN_TEXT),
        "",
    );
}

#[cfg(unix)]
#[test]
fn non_utf8_arguments() {
    use std::os::unix::ffi::OsStrExt;

    let tree = tempfile::tempdir().unwrap();
    let plan = OsStr::new("plan");
    let target = OsStr::from_bytes(b"target-\xff");
    // A lossy conversion would resolve to an existing target.
    git_root(&tree, "target-\u{fffd}");
    check(run(&tree, &[plan, target]), 3, MISSING_TEXT, "");
    check(
        run(&tree, &[plan, OsStr::from_bytes(b"--\xff")]),
        2,
        "",
        USAGE,
    );
}

#[test]
fn adopted_with_two_managed_paths() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let target = tree.path().join("target");
    fs::create_dir(target.join("harness")).unwrap();
    fs::write(target.join("harness/project-agent-kit.json"), "{}").unwrap();
    fs::write(target.join("harness/project-hooks.json"), "{}").unwrap();
    fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../templates/common-harness/harness_a.toml"),
        target.join("harness_a.toml"),
    )
    .unwrap();

    check_plan(
        &tree,
        &["plan", "target"],
        0,
        concat!(
            "case: adopted\nroute: update\ngit: root\n",
            "channel: project-agent-kit harness/project-agent-kit.json - unknown\n",
            "managed: harness/project-hooks.json changed\n",
            "managed: harness_a.toml shipped\n",
            "conversion: refused\n",
            "refusal: record format\n",
            "refusal: declaration-changed\n",
        ),
        concat!(
            r#"{"schema":"mir.init-plan@1","case":"adopted","reason":null,"git":"root","route":"update","channels":["#,
            r#"{"channel":"project-agent-kit","marker":"harness/project-agent-kit.json","revision":null,"relation":"unknown"}],"managed":["#,
            r#"{"path":"harness/project-hooks.json","state":"changed"},{"path":"harness_a.toml","state":"shipped"}],"attention":[],"conversion":{"state":"refused","operations":[],"refusals":[{"code":"record","detail":"format"},{"code":"declaration-changed"}],"notes":[]},"knowledge":{"claude":"unset","codex":"unset","binding":"absent"}}"#,
            "\n"
        ),
    );
}

#[test]
fn declared_jobs_and_unknown_names_follow_managed_copies() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let target = tree.path().join("target");
    fs::create_dir(target.join("harness")).unwrap();
    fs::write(
        target.join("harness/project-hooks.json"),
        concat!(
            r#"{"schema_version":4,"delivery":"plugin","#,
            r#""jobs":["pre-compact","unknown-z","post-compact","unknown-a"],"#,
            r#""except":["pre-compact","unknown-b","unknown-z"]}"#,
            "\n",
        ),
    )
    .unwrap();
    fs::write(target.join("harness_a.toml"), "# Project configuration\n").unwrap();
    fs::write(target.join(".gitignore"), ".mir/\n").unwrap();

    check_plan(
        &tree,
        &["plan", "target"],
        0,
        concat!(
            "case: existing\nroute: restructure\ngit: root\n",
            "managed: harness/project-hooks.json declared\n",
            "managed: harness_a.toml changed\n",
            "declared: pre-compact not-served\n",
            "declared: post-compact served\n",
            "declared: compact-resume not-served\n",
            "declared: stop-audit not-served\n",
            "declared: stop-failure-audit not-served\n",
            "declared: prompt-submit not-served\n",
            "declared: session-end not-served\n",
            "declared: post-edit-check not-served\n",
            "declared: post-edit-memory-sync not-served\n",
            "declared-unknown: unknown-z\n",
            "declared-unknown: unknown-a\n",
            "declared-unknown: unknown-b\n",
            "conversion: converted\n",
        ),
        concat!(
            r#"{"schema":"mir.init-plan@1","case":"existing","reason":null,"git":"root","route":"restructure","channels":[],"managed":["#,
            r#"{"path":"harness/project-hooks.json","state":"declared"},{"path":"harness_a.toml","state":"changed"}],"declared":{"jobs":["#,
            r#"{"job":"pre-compact","served":false},{"job":"post-compact","served":true},{"job":"compact-resume","served":false},"#,
            r#"{"job":"stop-audit","served":false},{"job":"stop-failure-audit","served":false},{"job":"prompt-submit","served":false},{"job":"session-end","served":false},"#,
            r#"{"job":"post-edit-check","served":false},{"job":"post-edit-memory-sync","served":false}],"unknown":["unknown-z","unknown-a","unknown-b"]},"#,
            r#""attention":[],"conversion":{"state":"converted","operations":[],"refusals":[],"notes":[]},"knowledge":{"claude":"unset","codex":"unset","binding":"absent"}}"#,
            "\n",
        ),
    );
}

fn check_except_usage(jobs: &[&str], reason: &str) {
    let tree = tempfile::tempdir().unwrap();
    for verb in ["plan", "apply"] {
        let mut args = vec![verb, "target"];
        for job in jobs {
            args.extend(["--except", job]);
        }
        let output = run(&tree, &args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("[--except <job>]"), "{stderr}");
        assert_eq!(
            stderr.lines().filter(|line| line.contains(reason)).count(),
            1,
            "{stderr}",
        );
    }
}

#[test]
fn except_rejects_an_unknown_job() {
    check_except_usage(&["unknown"], "unknown job 'unknown'");
}

#[test]
fn except_rejects_a_repeated_job() {
    check_except_usage(
        &["pre-compact", "pre-compact"],
        "repeated job 'pre-compact'",
    );
}

#[test]
fn except_rejects_all_nine_jobs() {
    check_except_usage(
        &[
            "post-edit-check",
            "post-edit-memory-sync",
            "compact-resume",
            "pre-compact",
            "post-compact",
            "stop-audit",
            "stop-failure-audit",
            "prompt-submit",
            "session-end",
        ],
        "cannot except all jobs",
    );
}

#[test]
fn except_orders_the_written_jobs_and_matches_the_existing_served_set() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let path = tree.path().join("target/harness/project-hooks.json");
    check(
        run(
            &tree,
            &[
                "apply",
                "--except",
                "compact-resume",
                "target",
                "--except",
                "pre-compact",
            ],
        ),
        0,
        concat!(
            "applied: mkdir harness\n",
            "applied: write harness/project-hooks.json\n",
            "applied: write .gitignore\n",
            "conversion: converted\n",
            "host: plugin jobs of this project run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v2\n",
            "receipt: issued\n",
        ),
        "",
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"pre-compact\", \"compact-resume\"]}\n",
    );

    let declaration = concat!(
        r#"{"schema_version":4,"delivery":"plugin","jobs":["post-compact","stop-audit","#,
        r#""stop-failure-audit","prompt-submit","session-end","post-edit-check","#,
        r#""post-edit-memory-sync"],"except":["future-job"]}"#,
    );
    fs::write(&path, declaration).unwrap();
    let plain = run(&tree, &["plan", "target", "--json"]);
    let excepted = run(
        &tree,
        &[
            "plan",
            "--except",
            "pre-compact",
            "target",
            "--except",
            "compact-resume",
            "--json",
        ],
    );
    assert!(plain.status.success(), "{plain:?}");
    assert!(excepted.status.success(), "{excepted:?}");
    assert_eq!(excepted.stdout, plain.stdout);
    assert!(excepted.stderr.is_empty());
    check(
        run(
            &tree,
            &[
                "apply",
                "target",
                "--except",
                "compact-resume",
                "--except",
                "pre-compact",
            ],
        ),
        0,
        // The written list names no pre-tool-use job, so the guard is not served.
        "conversion: converted\nreceipt: not issued (guard-excepted)\n",
        "",
    );
    assert_eq!(fs::read_to_string(path).unwrap(), declaration);
}

#[test]
fn except_accepts_the_four_new_jobs() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let output = run(
        &tree,
        &[
            "apply",
            "target",
            "--except",
            "session-end",
            "--except",
            "prompt-submit",
            "--except",
            "stop-failure-audit",
            "--except",
            "stop-audit",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let path = tree.path().join("target/harness/project-hooks.json");
    let declaration: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        declaration["except"],
        serde_json::json!([
            "stop-audit",
            "stop-failure-audit",
            "prompt-submit",
            "session-end"
        ])
    );
}

#[test]
fn new_events_report_only_shipped_local_commands_for_served_jobs() {
    use serde_json::{Value, json};

    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let target = tree.path().join("target");
    for directory in ["harness", ".claude", ".codex"] {
        fs::create_dir(target.join(directory)).unwrap();
    }
    let declaration = target.join("harness/project-hooks.json");
    fs::write(
        &declaration,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["stop-audit"]}"#,
    )
    .unwrap();
    let mut hooks = serde_json::Map::new();
    for (event, script) in [
        ("Stop", "mir-stop.sh"),
        ("StopFailure", "stop-failure-audit.sh"),
        ("UserPromptSubmit", "user-prompt-submit.sh"),
        ("SessionEnd", "session-end.sh"),
    ] {
        hooks.insert(event.to_owned(), json!([{"hooks": [
            {"type":"command", "command":format!("bash \"$project_root/.claude/hooks/{script}\"")},
            {"type":"command", "command":"bash scripts/extra.sh"}
        ]}]));
    }
    fs::write(
        target.join(".claude/settings.local.json"),
        json!({"hooks":hooks}).to_string(),
    )
    .unwrap();
    fs::write(
        target.join(".codex/hooks.json"),
        json!({"hooks":{"Stop":[{"hooks":[
            {"type":"command","command":"bash scripts/extra.sh"},
            {"type":"command","command":"bash .claude/hooks/mir-stop.sh.backup"}
        ]}]}})
        .to_string(),
    )
    .unwrap();
    for (except, events) in [
        (true, &["StopFailure", "UserPromptSubmit", "SessionEnd"][..]),
        (
            false,
            &["Stop", "StopFailure", "UserPromptSubmit", "SessionEnd"][..],
        ),
    ] {
        if !except {
            fs::write(
                &declaration,
                include_bytes!(
                    "../../../recipes/project-agent-kit/central/harness/project-hooks.json"
                ),
            )
            .unwrap();
        }
        let output = run(&tree, &["plan", "target", "--json"]);
        assert!(output.status.success(), "{output:?}");
        let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
        let expected: Vec<_> = events.iter().map(|event| {
            json!({"kind":"duplicate-delivery","path":".claude/settings.local.json","event":event})
        }).collect();
        assert_eq!(plan["attention"], json!(expected));
    }
}

#[test]
fn except_accepts_both_post_edit_jobs() {
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let output = run(
        &tree,
        &[
            "apply",
            "target",
            "--except",
            "post-edit-memory-sync",
            "--except",
            "post-edit-check",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let path = tree.path().join("target/harness/project-hooks.json");
    let declaration: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        declaration["except"],
        serde_json::json!(["post-edit-check", "post-edit-memory-sync"])
    );
}

#[test]
fn post_tool_use_duplicates_require_the_shipped_command_for_each_served_job() {
    use serde_json::{Value, json};

    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let target = tree.path().join("target");
    for directory in ["harness", ".claude", ".codex"] {
        fs::create_dir(target.join(directory)).unwrap();
    }
    let declaration = target.join("harness/project-hooks.json");
    let settings = target.join(".claude/settings.local.json");
    let write_commands = |path, commands: &[&str]| {
        let hooks: Vec<_> = commands
            .iter()
            .map(|command| json!({"type":"command","command":command}))
            .collect();
        fs::write(
            path,
            json!({"hooks":{"PostToolUse":[{"hooks":hooks}]}}).to_string(),
        )
        .unwrap();
    };
    write_commands(
        target.join(".codex/hooks.json"),
        &[
            "bash scripts/own.sh",
            "bash .claude/hooks/post-edit-check.sh.bak",
        ],
    );
    let check = "bash \"$project_root/.claude/hooks/post-edit-check.sh\"";
    let sync = "bash .claude/hooks/post-edit-self-ingest.sh";
    for (commands, except, count) in [
        (&[][..], &[][..], 0),
        (&[check][..], &["post-edit-check"][..], 0),
        (&[sync][..], &["post-edit-memory-sync"][..], 0),
        (&[check][..], &[][..], 1),
        (&[sync][..], &[][..], 1),
        (&[check, sync][..], &[][..], 2),
    ] {
        write_commands(settings.clone(), commands);
        fs::write(
            &declaration,
            json!({"schema_version":4,"delivery":"plugin","jobs":"all","except":except})
                .to_string(),
        )
        .unwrap();
        let output = run(&tree, &["plan", "target", "--json"]);
        assert!(output.status.success(), "{output:?}");
        let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
        let duplicate = json!({"kind":"duplicate-delivery","path":".claude/settings.local.json","event":"PostToolUse"});
        assert_eq!(
            plan["attention"],
            json!(vec![duplicate; count]),
            "{commands:?} {except:?}"
        );
    }
}

#[test]
fn cli_all_jobs_check_counts_only_plugin_jobs() {
    const EIGHT: [&str; 8] = [
        "post-edit-check",
        "post-edit-memory-sync",
        "compact-resume",
        "pre-compact",
        "post-compact",
        "stop-audit",
        "stop-failure-audit",
        "prompt-submit",
    ];
    let side = [
        "pre-tool-use",
        "session-start",
        "pre-merge-gate",
        "closing-check",
    ];
    // Eight plugin jobs and every side job leave one plugin job served.
    let tree = tempfile::tempdir().unwrap();
    git_root(&tree, "target");
    let mut args = vec!["plan", "target"];
    for job in side.iter().chain(&EIGHT) {
        args.extend(["--except", job]);
    }
    let output = run(&tree, &args);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("conversion: convertible\n"), "{text}");
    // The ninth plugin job still trips the check after the side jobs.
    let nine: Vec<_> = side
        .iter()
        .chain(&EIGHT)
        .chain(&["session-end"])
        .copied()
        .collect();
    check_except_usage(&nine, "cannot except all jobs");
}

/// The console on PATH reaches the same program, and prints commands that run there.
#[test]
fn mir_init_is_the_same_program_under_the_name_of_the_console() {
    let tree = TempDir::new().unwrap();
    // The name of the folder must not be rewritten with the commands.
    let target = "mir-init new";
    git_root(&tree, target);
    let console = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_mir"))
            .current_dir(tree.path())
            .env("MIR_CAPABILITY_HOME", tree.path().join("capabilities"))
            .arg("init")
            .args(args)
            .output()
            .unwrap()
    };
    let named = |bytes: Vec<u8>| {
        String::from_utf8(bytes)
            .unwrap()
            .replace(target, "TARGET")
            .replace("mir-init ", "mir init ")
            .replace("mir-init:", "mir init:")
            .replace("TARGET", target)
    };
    for args in [
        &["--help"][..],
        &["account", "--help"],
        &["account"],
        &["account", "apply", "profile"],
        &["other"],
        &["plan", target, "--except", "other"],
        &["plan", target],
        &["plan", target, "--json"],
        &["guide", target],
        &["guide", "missing"],
        &["apply", target, "--renew", "--tests-plan"],
    ] {
        let own = run(&tree, args);
        let through = console(args);
        assert_eq!(through.status.code(), own.status.code(), "{args:?}");
        assert_eq!(
            String::from_utf8(through.stdout).unwrap(),
            named(own.stdout),
            "{args:?}"
        );
        assert_eq!(
            String::from_utf8(through.stderr).unwrap(),
            named(own.stderr),
            "{args:?}"
        );
    }
    let guide = String::from_utf8(console(&["guide", target]).stdout).unwrap();
    assert!(
        guide.contains("    mir init apply 'mir-init new'\n"),
        "{guide}"
    );
    assert_eq!(console(&["apply", target]).status.code(), Some(0));
    let again = console(&["plan", target]);
    let again = String::from_utf8(again.stdout).unwrap();
    assert!(again.contains("conversion: converted\n"), "{again}");
}
