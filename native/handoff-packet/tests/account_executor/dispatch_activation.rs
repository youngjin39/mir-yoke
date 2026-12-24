use super::*;

#[test]
fn account_dispatch_old_version_is_readable_but_never_launched() {
    let case = DispatchFixture::new();
    case.seed_resume();
    case.set_brief_version(1);
    for background in [false, true] {
        case.refuses_before_launch(&[], background, 2, COMPAT);
    }
    let f = &case.fixture;
    let before = sweep_snapshot(&f.project);
    for verb in ["status", "result"] {
        let mut command = f.invocation(&f.project, &[verb, "--job-id=sample-job"]);
        case.command(&mut command);
        let output = command.output().unwrap();
        assert!(output.status.success(), "{verb}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("sample-job"));
    }
    assert_eq!(sweep_snapshot(&f.project), before);
    case.untouched();
}

const ARGS: &[&str] = &[
    "execute",
    "--dispatch",
    "--dispatch-brief=brief.json",
    "--execution-backend=codex",
    "--model=fixture",
    "--reasoning-effort=low",
    "--timeout=15",
    "--max-codex-attempts=2",
];
const CONFIG: &str = "config/mir-executor.local.json";
const VERIFIER: &str = "executor-verifier-git-diff-check";
const COMPAT: &str = "mir executor: execute --dispatch requires Python compatibility; use the existing project executor\n";

// Inject a disposable passwd home for the legacy oracle too. The constructor
// can remove one supply input only after the installed query re-execs itself.
pub(super) const PROBE: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pwd.h>
#ifdef __APPLE__
#include <crt_externs.h>
#define HOME_LOOKUP fixture_getpwuid_r
#else
#define HOME_LOOKUP getpwuid_r
#endif
int HOME_LOOKUP(uid_t uid, struct passwd *pwd, char *buf, size_t len,
                struct passwd **result) {
    const char *home = getenv("FIXTURE_ACCOUNT_HOME");
    if (!home || strlen(home) >= len) abort();
    memset(pwd, 0, sizeof(*pwd));
    strcpy(buf, home);
    pwd->pw_dir = buf;
    pwd->pw_uid = uid;
    *result = pwd;
    const char *marker = getenv("FIXTURE_PASSWD_MARKER");
    if (marker) {
        FILE *seen = fopen(marker, "a");
        if (!seen || fclose(seen)) abort();
    }
    return 0;
}
#ifdef __APPLE__
__attribute__((used, section("__DATA,__interpose")))
static const void *const interpose[] = { &fixture_getpwuid_r, &getpwuid_r };
#endif

__attribute__((constructor))
#ifdef __APPLE__
static void child_started(void) {
    int argc = *_NSGetArgc();
    char **argv = *_NSGetArgv();
#else
static void child_started(int argc, char **argv) {
#endif
    if (argc <= 5 || strcmp(argv[5], "--account-background-child")) return;
    const char *from = getenv("FIXTURE_SWAP_FROM");
    const char *to = getenv("FIXTURE_SWAP_TO");
    const char *replacement = getenv("FIXTURE_SWAP_REPLACEMENT");
    if (from && (!to || rename(from, to))) abort();
    if (replacement && (!from || rename(replacement, from))) abort();
}
"#;

struct DispatchFixture {
    fixture: Fixture,
    probe: PathBuf,
    provider: PathBuf,
    verifier: PathBuf,
}

impl DispatchFixture {
    fn new() -> Self {
        Self::with_image(None)
    }

    fn with_image(image: Option<&Path>) -> Self {
        let fixture = Fixture::new();
        let path = fixture.root.join("path");
        for program in ["codex", "claude"] {
            let decoy = path.join(program);
            fs::write(
                &decoy,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' {program} >> '{}'\nexit 97\n",
                    fixture.root.join("decoy-ran").display(),
                ),
            )
            .unwrap();
            fs::set_permissions(decoy, fs::Permissions::from_mode(0o755)).unwrap();
        }
        symlink("/usr/bin/git", path.join("git")).unwrap();
        let probe = build_query_probe(&fixture, PROBE);
        let provider = fixture.home.join(BIN).join("codex");
        let verifier = provider.with_file_name(VERIFIER);
        if let Some(image) = image {
            // A copy: the product refuses an account program that has a second link.
            fs::copy(image, &provider).unwrap();
        } else {
            let source = fixture.root.join("dispatch-provider.c");
            fs::write(&source, include_str!("../fixtures/account_provider.c")).unwrap();
            let result = fixture
                .command("/usr/bin/cc")
                .args(["-DACTIVATION_FIXTURE", "-o"])
                .arg(&provider)
                .arg(source)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
        // A copy for the same reason.
        fs::copy(&provider, &verifier).unwrap();
        fs::create_dir_all(fixture.home.join("provider-home/.codex")).unwrap();
        let mut receipt = fixture.receipt();
        for (name, path) in [("codex", &provider), (VERIFIER, &verifier)] {
            let bytes = fs::read(path).unwrap();
            receipt["native_artifacts"][name] = json!({
                "plugin":"mir-lifecycle-hooks", "install_path":format!("bin/{name}"),
                "targets":{(target_triple().unwrap()):{"size":bytes.len(),"sha256":sha256_bytes(&bytes)}},
            });
        }
        fixture.write_receipt(&receipt);
        let this = Self {
            fixture,
            probe,
            provider,
            verifier,
        };
        this.configure(json!({}));
        fs::create_dir_all(this.fixture.project.join(".claude/agents")).unwrap();
        fs::write(
            this.fixture.project.join(".claude/agents/sample-agent.md"),
            "---\nexecution_backend: codex\n---\nFixture agent.\n",
        )
        .unwrap();
        fs::write(this.fixture.project.join("brief.json"), json!({
            "version":2,"task_id":"sample","slice_id":"first","target_agent":"sample-agent",
            "user_intent":"Sample request","expanded_goal":"fixture prompt","owned_scope":["nested/"],
            "verification_ids":["git-diff-check"],"stop_conditions":["done"],
            "resume_state_ref":"tasks/dispatch/sample/first.json",
            "source_refs":{"task_spec":"spec.md","phase":"phase.md"}
        }).to_string()).unwrap();
        this
    }

    fn configure(&self, mut patch: Value) {
        use handoff_packet::executor_policy::merge;
        let mut config = json!({
            "native_policy":{"version":1,"brief_profile":{"name":"base_v1"},
                "brief_controls":{"mode":"brief_owned"},
                "result_policy":{"attempt_artifact":"result_json"}},
            "verifiers":{"git-diff-check":[self.verifier]},
            "timeout_seconds_range":[1,60],"require_review":true,
        });
        if let Some(native) = patch.as_object_mut().unwrap().remove("native_policy") {
            config["native_policy"] = merge(&config["native_policy"], &native);
        }
        let config = merge(&config, &patch);
        fs::create_dir_all(self.fixture.project.join("config")).unwrap();
        fs::write(self.fixture.project.join(CONFIG), config.to_string()).unwrap();
    }

    fn command(&self, command: &mut Command) {
        let dir = self.fixture.root.join("session");
        command
            .env("PATH", self.fixture.root.join("path"))
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("XDG_CACHE_HOME", &dir)
            .env("XDG_DATA_HOME", &dir)
            .env("FIXTURE_ACCOUNT_HOME", &dir)
            .env("FIXTURE_PASSWD_MARKER", dir.join("passwd-used"))
            .env("CODEX_BIN", &self.provider);
        self.fixture.set_query_probe(command, &self.probe);
    }

    fn refuses_in_parent(&self, extra: &[&str], code: i32, stderr: &str) {
        self.refuses_before_launch(extra, true, code, stderr);
    }

    fn refuses_before_launch(&self, extra: &[&str], background: bool, code: i32, stderr: &str) {
        let f = &self.fixture;
        let before = sweep_snapshot(&f.project);
        let waiting = f.root.join("waiting-for-child");
        let moved = f.root.join("unexpected-child");
        fs::write(&waiting, []).unwrap();
        let mut args = [ARGS, extra].concat();
        if background {
            args.push("--background");
        }
        let mut command = f.invocation(&f.project, &args);
        self.command(&mut command);
        let output = command
            .env("FIXTURE_SWAP_FROM", &waiting)
            .env("FIXTURE_SWAP_TO", &moved)
            .output()
            .unwrap();
        assert!(!moved.exists(), "{args:?}: parent re-executed");
        assert!(
            sweep_snapshot(&f.project) == before,
            "{args:?}: checkout changed"
        );
        self.untouched();
        assert_eq!(String::from_utf8_lossy(&output.stderr), stderr, "{args:?}");
        refusal(output, code, stderr);
    }

    fn untouched(&self) {
        assert!(!self.provider.with_file_name("launches").exists());
        assert!(!self.fixture.root.join("decoy-ran").exists());
        self.fixture.untouched();
    }

    fn set_brief_version(&self, version: u32) {
        let path = self.fixture.project.join("brief.json");
        let mut brief: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        brief["version"] = json!(version);
        fs::write(path, brief.to_string()).unwrap();
    }

    fn seed_edit(&self) {
        let f = &self.fixture;
        let text = f.project.join("nested/text");
        fs::create_dir(text.parent().unwrap()).unwrap();
        fs::write(&text, "tracked text\n").unwrap();
        f.sweep_git(&["add", "nested/text"]);
        f.sweep_commit();
    }
}

#[test]
fn account_dispatch_unsupported_precedes_unreadable_profile_and_foreign_scope() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    let other = f.root.join("target");
    f.checkout(&other, "other");
    let foreign = sweep_snapshot(&other);
    fs::create_dir(f.project.join(".mir")).unwrap();
    let profile = f.project.join(".mir/repo-profile.toml");
    fs::write(&profile, "[repo]\n").unwrap();
    // A checked profile read refuses a multiply linked input.
    fs::hard_link(&profile, f.root.join("profile-link")).unwrap();
    let args = &["--repo-root=../target"];
    for background in [false, true] {
        case.refuses_before_launch(args, background, 2, SCOPE);
        case.set_brief_version(1);
        case.refuses_before_launch(args, background, 2, COMPAT);
        case.set_brief_version(2);
    }
    assert_eq!(sweep_snapshot(&other), foreign);
}

#[test]
fn account_dispatch_unsupported_precedes_invalid_config() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    fs::write(f.project.join(CONFIG), "{").unwrap();
    case.set_brief_version(1);
    for background in [false, true] {
        case.refuses_before_launch(&[], background, 2, COMPAT);
        case.refuses_before_launch(&["--repo-root=../target"], background, 2, COMPAT);
    }
}

#[test]
fn account_dispatch_unsupported_precedes_hard_linked_git_marker() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    fs::rename(f.project.join(".git"), f.project.join("git-admin")).unwrap();
    let marker = f.project.join(".git");
    fs::write(&marker, "gitdir: git-admin\n").unwrap();
    let link = f.root.join("git-marker-link");
    fs::hard_link(&marker, &link).unwrap();
    for background in [false, true] {
        case.refuses_before_launch(&[], background, 2, SCOPE);
        case.set_brief_version(1);
        case.refuses_before_launch(&[], background, 2, COMPAT);
        case.set_brief_version(2);
    }
    assert_eq!(fs::read(link).unwrap(), b"gitdir: git-admin\n");
}

#[test]
fn account_dispatch_expanded_goal_bound_precedes_scope() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    let other = f.root.join("target");
    f.checkout(&other, "other");
    let foreign = sweep_snapshot(&other);
    case.configure(
        json!({"native_policy":{"brief_profile":{"name":"base_v1","input_bound":"expanded_goal"}},
                          "input_limit_bytes":-1}),
    );
    for background in [false, true] {
        case.refuses_before_launch(&[], background, 2, COMPAT);
        case.refuses_before_launch(&["--repo-root=../target"], background, 2, COMPAT);
    }
    assert_eq!(sweep_snapshot(&other), foreign);
}

#[test]
fn account_dispatch_exact_flag_is_required() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    case.seed_edit();
    let valid_options = &ARGS[2..];
    for spelling in [
        &["--dispatc"][..],
        &["--", "--dispatch"],
        &["--codex-args=--dispatch"],
    ] {
        let args = [&["execute"], valid_options, spelling].concat();
        let mut pinned = f.pinned(&args);
        case.command(&mut pinned);
        let expected = pinned.output().unwrap();
        let mut account = f.invocation(&f.project, &args);
        case.command(&mut account);
        let actual = account.output().unwrap();
        assert_eq!(actual.status, expected.status, "{args:?}");
        assert_eq!(actual.stdout, expected.stdout, "{args:?}");
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
        case.untouched();
    }
    let mut account = f.invocation(&f.project, ARGS);
    case.command(&mut account);
    let output = account.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("merged"),
        "{output:?}"
    );
    assert_eq!(
        fs::read(f.project.join("nested/text")).unwrap(),
        b"fixture edit\n"
    );
    assert!(!f.root.join("decoy-ran").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn account_dispatch_loader_audit_stays_inside_fixture() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    case.seed_edit();
    let audit = f.root.join("loader-audit");
    let mut status = f.invocation(&f.project, STATUS);
    case.command(&mut status);
    success(
        status.env("FIXTURE_LOADER_AUDIT", &audit).output().unwrap(),
        "sample-job",
    );

    // The pinned dispatch path inherits the environment for its Git probes.
    let path = f.project.join(CONFIG);
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let policy = config["native_policy"].as_object_mut().unwrap();
    policy.remove("brief_profile");
    policy.remove("brief_controls");
    fs::write(path, config.to_string()).unwrap();
    let args = [
        ARGS,
        &["--allow-path=nested/", "--verify-cmd=git-diff-check"],
    ]
    .concat();
    let mut command = f.pinned(&args);
    case.command(&mut command);
    let output = command
        .env("FIXTURE_LOADER_AUDIT", &audit)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let mut injected = 0;
    let mut uninjected = 0;
    let mut outside = Vec::new();
    let entries = fs::read_to_string(audit).unwrap();
    for line in entries.lines() {
        let fields: Vec<_> = line.splitn(3, '\t').collect();
        let [entry, state, target] = fields.as_slice() else {
            panic!("invalid loader audit line: {line}");
        };
        match *state {
            "1" if fixture_mach_o(&f.root, Path::new(target)) => injected += 1,
            "1" => outside.push((*entry, *target)),
            "0" => uninjected += 1,
            _ => panic!("invalid loader audit state: {line}"),
        }
    }
    eprintln!(
        "loader audit: allowlisted nonempty={injected}, empty or absent={uninjected}, \
         outside nonempty={}: {outside:?}",
        outside.len()
    );
    assert!(
        injected > 0,
        "a fixture executable must receive the library"
    );
    assert!(
        uninjected > 0,
        "the dispatch must also exercise filtered launches"
    );
    assert!(
        outside.is_empty(),
        "outside the fixture allowlist: {outside:?}"
    );
}

#[test]
fn account_dispatch_failed_summary_write_keeps_completed_row() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    case.seed_edit();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut command = f.invocation(&f.project, ARGS);
    let output = {
        case.command(&mut command);
        command.stdout(Stdio::from(writer)).output().unwrap()
    };
    assert!(!f.root.join("decoy-ran").exists());
    assert_eq!(
        fs::read(f.project.join("nested/text")).unwrap(),
        b"fixture edit\n"
    );
    let registry = JobRegistry::open(&f.project.join("tasks/jobs.db")).unwrap();
    let row: (String, i64) = registry
        .connection()
        .query_row(
            "SELECT status,exit_code FROM jobs WHERE job_id != 'sample-job'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(row, ("completed".into(), 0));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
}

#[test]
fn account_dispatch_reports_terminal_failure_once() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    case.seed_edit();
    fs::create_dir(f.project.join(".mir")).unwrap();
    fs::write(f.project.join(".mir/dispatch-worktrees"), "occupied").unwrap();
    let mut command = f.invocation(&f.project, ARGS);
    case.command(&mut command);
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let registry = JobRegistry::open(&f.project.join("tasks/jobs.db")).unwrap();
    let (status, reason): (String, String) = registry
        .connection()
        .query_row(
            "SELECT status,stderr FROM jobs WHERE job_id != 'sample-job'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "failed");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.ends_with(&format!("[mir_executor] dispatch failed: {reason}\n")),
        "{stderr}"
    );
    assert_eq!(stderr.matches(&reason).count(), 1, "{stderr}");
    case.untouched();
}

#[test]
fn account_dispatch_unsupported_forms_precede_scope() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    let other = f.root.join("target");
    f.checkout(&other, "other");
    let foreign = sweep_snapshot(&other);
    let check = |extra: &[&str]| {
        case.refuses_in_parent(&[&["--repo-root=../target"], extra].concat(), 2, COMPAT);
    };
    for extra in [
        "--dispatch-brief=",
        "--execution-backend=claude",
        "--async",
        "--codex-args=direct",
        "--codex-args-file=prompt.txt",
        "--artifacts-dir=elsewhere",
        "--allow-harness-self-modify",
        "--sandbox=danger-full-access",
        "--approval-policy=always",
        "--resume-dispatch-id=old",
    ] {
        check(&[extra]);
    }
    for config in [
        json!({"require_review":false}),
        json!({"codex_sandbox_default":"danger-full-access"}),
        json!({"native_policy":{"brief_profile":{"name":"capability_v1"}}}),
        json!({"verifiers":{"git-diff-check":[case.verifier, "legacy-argument"]}}),
    ] {
        case.configure(config);
        check(&[]);
    }
    case.configure(json!({}));
    let definition = f.project.join(".claude/agents/sample-agent.md");
    fs::create_dir_all(definition.parent().unwrap()).unwrap();
    fs::write(
        &definition,
        "---\nexecution_backend: claude\n---\nFixture\n",
    )
    .unwrap();
    check(&[]);
    fs::remove_file(definition).unwrap();
    fs::create_dir_all(f.project.join(".mir")).unwrap();
    let profile = f.project.join(".mir/repo-profile.toml");
    fs::write(&profile, "[repo]\nrepository_type = 'meta_harness'\n").unwrap();
    check(&[]);
    fs::remove_file(profile).unwrap();
    let brief = f.project.join("brief.json");
    let original = fs::read(&brief).unwrap();
    let mut old: Value = serde_json::from_slice(&original).unwrap();
    old["version"] = json!(1);
    fs::write(&brief, old.to_string()).unwrap();
    check(&[]);
    fs::write(&brief, vec![b' '; 1_048_577]).unwrap();
    for background in [false, true] {
        for args in [&[][..], &["--repo-root=../target"][..]] {
            case.refuses_before_launch(args, background, 2, COMPAT);
        }
    }
    fs::write(brief, original).unwrap();
    assert_eq!(sweep_snapshot(&other), foreign);
}

#[test]
fn account_dispatch_checks_parent_before_background_handoff() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    // Cover both absent and previously populated registries.
    fs::remove_file(f.project.join("tasks/jobs.db")).unwrap();
    let deny = |extra: &[&str], code, diagnostic| case.refuses_in_parent(extra, code, diagnostic);
    for image in [&case.provider, &case.verifier] {
        let parked = image.with_extension("parked");
        fs::rename(image, &parked).unwrap();
        deny(&[], 127, SUPPLY);
        fs::write(image, b"invalid fixture image").unwrap();
        deny(&[], 127, SUPPLY);
        fs::rename(parked, image).unwrap();
    }
    deny(
        &["--model= "],
        1,
        "[mir_executor] Codex dispatch requires an explicit model and reasoning effort\n",
    );
    deny(
        &["--change-id=sample"],
        1,
        "[mir_executor] --change-id and --category must be supplied together\n",
    );
    deny(&["--jobs-db=../outside.db"], 2, SCOPE);
    deny(
        &["--timeout=61"],
        1,
        "[mir_executor] timeout must be within timeout_seconds_range [1, 60]\n",
    );
    deny(
        &["--max-codex-attempts=9223372036854775808"],
        1,
        "[mir_executor] attempt budget must be positive and representable\n",
    );
    case.configure(json!({"max_codex_attempts_cap":1}));
    deny(
        &[],
        1,
        "[mir_executor] max_codex_attempts exceeds local cap\n",
    );
    case.configure(json!({"require_review":"true"}));
    deny(&[], 1, "[mir_executor] reviewer-missing\n");
    case.configure(json!({}));
    let sidecar = f.project.join("tasks/jobs.db-wal");
    symlink(f.root.join("outside.db"), &sidecar).unwrap();
    deny(&[], 2, SCOPE);
    fs::remove_file(sidecar).unwrap();
    case.configure(json!({"verifiers":{}}));
    deny(&[], 1, "[mir_executor] unknown-verifier:git-diff-check\n");
    case.configure(json!({}));
    let routing = f.project.join("config/model-routing.lock.json");
    fs::write(&routing, "[]").unwrap();
    deny(
        &[],
        1,
        "[mir_executor] routing policy must be a JSON object\n",
    );
    fs::remove_file(routing).unwrap();
    case.configure(json!({"native_policy":{"hooks":{
        "executable": "hook", "argv": [], "hooks":["writer_scope"], "sha256":"0".repeat(64)
    }}}));
    deny(
        &[],
        1,
        "[mir_executor] executable command hooks are unsupported\n",
    );
    assert!(!f.root.join("outside.db").exists());
}

#[test]
fn account_dispatch_refuses_late_python_and_root_redirect() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    let other = f.root.join("target");
    f.checkout(&other, "other");
    let foreign = sweep_snapshot(&other);
    case.refuses_in_parent(&["--repo-root=../target"], 2, SCOPE);
    case.configure(json!({
        "native_policy":{"target_admission":{"family":{"mode":"alias_map",
            "aliases":{"other":"../target"},
            "unknown":{"kind":"ValueError","message":"unknown family"}}}}
    }));
    case.refuses_in_parent(&["--family=other"], 2, SCOPE);
    assert_eq!(sweep_snapshot(&other), foreign);
    case.configure(json!({}));
    let python = f.project.join("tools/mir_executor/local.py");
    f.stub(&python);
    const PYTHON: &str = "[mir_executor] Python bridges and interpreters are unsupported\n";
    case.refuses_in_parent(&["--repo-root=../target"], 2, SCOPE);
    case.refuses_in_parent(
        &["--repo-root=../target", "--execution-backend=claude"],
        2,
        "mir executor: execute --dispatch requires Python compatibility; use the existing project executor\n",
    );
    case.refuses_in_parent(&[], 1, PYTHON);
    let parked = f.root.join("parked-python");
    fs::rename(&python, &parked).unwrap();
    let before = sweep_snapshot(&f.project);
    let mut command = f.invocation(&f.project, &[ARGS, &["--background"]].concat());
    case.command(&mut command);
    let output = command
        .env("FIXTURE_SWAP_FROM", &parked)
        .env("FIXTURE_SWAP_TO", &python)
        .output()
        .unwrap();
    assert!(python.is_file());
    refusal(output, 1, PYTHON);
    fs::remove_file(python).unwrap();
    assert_eq!(sweep_snapshot(&f.project), before);
    case.untouched();
}

#[test]
fn account_dispatch_background_reverifies_supply() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    let before = sweep_snapshot(&f.project);
    let receipt = f.home.join("active.json");
    let changed = f.root.join("query-receipt");
    let mut pin: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    pin["native_artifacts"]["executor-query"]["targets"][target_triple().unwrap()]["sha256"] =
        json!("0".repeat(64));
    fs::write(&changed, pin.to_string()).unwrap();
    for (path, replacement) in [
        (&receipt, Some(&changed)),
        (&receipt, None),
        (&case.provider, None),
        (&case.verifier, None),
    ] {
        let moved = f.root.join("child-started");
        let mut command = f.invocation(&f.project, &[ARGS, &["--background"]].concat());
        case.command(&mut command);
        command
            .env("FIXTURE_SWAP_FROM", path)
            .env("FIXTURE_SWAP_TO", &moved);
        if let Some(replacement) = replacement {
            command.env("FIXTURE_SWAP_REPLACEMENT", replacement);
        }
        let output = command.output().unwrap();
        assert!(
            moved.is_file(),
            "background child did not start: {output:?}"
        );
        refusal(output, 127, SUPPLY);
        fs::rename(moved, path).unwrap();
        assert_eq!(sweep_snapshot(&f.project), before);
        case.untouched();
    }
}

#[test]
fn account_dispatch_preserves_ordinary_execute_and_refuses_legacy_resume() {
    let image = DispatchFixture::new();
    let run = |account| {
        let case = DispatchFixture::with_image(Some(&image.provider));
        let f = &case.fixture;
        fs::remove_file(f.project.join(CONFIG)).unwrap();
        let ledger = f.seed_execute();
        let mut cmd = if account {
            f.invocation(&f.project, EXECUTE)
        } else {
            f.pinned(EXECUTE)
        };
        case.command(&mut cmd);
        let output = cmd.env("MIR_CODEX_MAIN", "1").output().unwrap();
        let stdout = success(output, "[STDOUT] 'sample output'");
        let timing =
            regex::Regex::new(r"(?m)^(\[RESULT\] codex exit_code=0 duration=)[0-9]+\.[0-9]{2}s$")
                .unwrap();
        assert_eq!(timing.find_iter(&stdout).count(), 1);
        assert!(!f.root.join("decoy-ran").exists());
        let provider = case.provider.to_str().unwrap();
        let ledger = fs::read_to_string(ledger).unwrap();
        assert_eq!(stdout.matches(provider).count(), 1);
        assert_eq!(ledger.matches(provider).count(), 1);
        if account {
            let before = sweep_snapshot(&f.project);
            let mut resume = f.invocation(&f.project, &["resume", "--job-id=sample-job"]);
            case.command(&mut resume);
            refusal(resume.output().unwrap(), 2, RESUME_COMPAT);
            assert_eq!(sweep_snapshot(&f.project), before);
        }
        (
            timing
                .replace(&stdout, "${1}<elapsed>")
                .replace(provider, "<provider>"),
            ledger.replace(provider, "<provider>"),
        )
    };
    assert_eq!(run(true), run(false));
}

const RESUME: &[&str] = &["resume", "--job-id=sample-job", "--timeout=15"];
const RESUME_COMPAT: &str =
    "mir executor: resume requires Python compatibility; use the existing project executor\n";
const RESUME_MISSING: &str =
    "[mir_executor] resume requires an existing job with a dispatch_brief_path\n";
const OLD_ID: &str = "00000000000000000000000000000001";
const OLD_ATTEMPT: &str = "00000000000000000000000000000002";

impl DispatchFixture {
    fn seed_resume(&self) -> PathBuf {
        self.seed_edit();
        let root = &self.fixture.project;
        let db = root.join("tasks/jobs.db");
        let brief = root.join("brief.json");
        let options = json!({
            "dispatch_brief":brief, "brief_sha256":sha256_bytes(&fs::read(&brief).unwrap()),
            "execution_backend":"codex","model":"fixture","reasoning_effort":"low",
            "allow_paths":["nested/"],"verify_cmds":["git-diff-check"],"max_codex_attempts":1,
        });
        let history = json!({"dispatch_id":OLD_ATTEMPT,"dispatch_ids":[OLD_ID,OLD_ATTEMPT]});
        rusqlite::Connection::open(&db).unwrap().execute(
            "UPDATE jobs SET status='failed', dispatch_brief_path=?, dispatch_options_json=?,
             execution_backend='codex', resolved_model='fixture', resolved_reasoning_effort='low',
             target_agent='sample-agent', ai_run_metadata=?, cancel_requested=1 WHERE job_id='sample-job'",
            rusqlite::params![brief.to_str(), options.to_string(), history.to_string()],
        ).unwrap();
        db
    }

    fn resume(&self, args: &[&str], account: bool) -> Command {
        let f = &self.fixture;
        let mut command = if account {
            f.invocation(&f.project, args)
        } else {
            f.pinned(args)
        };
        self.command(&mut command);
        command
    }

    fn assert_resume_launches(&self) {
        assert_eq!(
            fs::read(self.provider.with_file_name("launches")).unwrap(),
            b"provider\nverify\nprovider\n"
        );
        assert!(!self.fixture.root.join("decoy-ran").exists());
        self.fixture.untouched();
    }
}

fn resume_projection(db: &Path) -> (String, Value) {
    let db = rusqlite::Connection::open(db).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM jobs", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    db.query_row(
        "SELECT job_id, status, resume_count, started_at, last_resumed_at, completed_at,
                exit_code, cancel_requested, stdout, stderr, ai_run_metadata FROM jobs", [],
        |r| {
            let metadata: Value = serde_json::from_str(&r.get::<_, String>(10)?).unwrap();
            let id = metadata["dispatch_id"].as_str().unwrap().to_owned();
            assert!(regex::Regex::new("^[0-9a-f]{32}$").unwrap().is_match(&id));
            assert_ne!(id, OLD_ID);
            assert_ne!(id, OLD_ATTEMPT);
            assert_eq!(metadata["dispatch_ids"], json!([OLD_ID, OLD_ATTEMPT, id]));
            let utc = regex::Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:\+00:00|Z)$").unwrap();
            for col in [4, 5] {
                assert!(utc.is_match(&r.get::<_, String>(col)?), "{:?}", r.get::<_, String>(col)?);
            }
            let stdout: String = r.get(8)?;
            assert_eq!(stdout, format!("artifacts=tasks/dispatch/{id}"));
            let (job, status, count, start, exit, cancel): (String, String, i64, String, i64, i64) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(6)?, r.get(7)?);
            assert_eq!((job.as_str(), status.as_str(), count, start.as_str(), exit, cancel),
                ("sample-job", "completed", 1, "2026-01-01", 0, 0));
            Ok((id.clone(), json!({
                "stderr":r.get::<_, Option<String>>(9)?,
                "metadata": metadata.to_string().replace(&id, "<attempt>"),
            })))
        },
    ).unwrap()
}

#[test]
fn account_resume_matches_pin_for_modern_python_row() {
    let image = DispatchFixture::new();
    let run = |account: bool| {
        let case = DispatchFixture::with_image(Some(&image.provider));
        let db = case.seed_resume();
        let f = &case.fixture;
        let root = &f.project;
        if !account {
            // The pinned parser takes the bound controls from the saved row.
            let path = root.join(CONFIG);
            let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let policy = config["native_policy"].as_object_mut().unwrap();
            policy.remove("brief_profile");
            policy.remove("brief_controls");
            policy.insert("target_admission".into(), json!({}));
            fs::write(path, config.to_string()).unwrap();
        }
        let artifacts = root.join("tasks/dispatch");
        let trees = root.join(".mir/dispatch-worktrees");
        for old in [artifacts.join(OLD_ATTEMPT), trees.join(OLD_ATTEMPT)] {
            fs::create_dir_all(&old).unwrap();
            fs::write(old.join("sentinel"), b"old attempt").unwrap();
        }
        let output = case.resume(RESUME, account).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        case.assert_resume_launches();
        if !account {
            assert!(f.root.join("session/passwd-used").is_file());
        }
        let (id, row) = resume_projection(&db);
        assert!(!trees.join(&id).exists());
        for old in [artifacts.join(OLD_ATTEMPT), trees.join(OLD_ATTEMPT)] {
            assert_eq!(fs::read(old.join("sentinel")).unwrap(), b"old attempt");
            assert_eq!(fs::read_dir(old).unwrap().count(), 1);
        }
        assert_eq!(
            fs::read(root.join("nested/text")).unwrap(),
            b"fixture edit\n"
        );
        let archive = artifacts.join(&id);
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("[FINALIZE] action=merged"), "{stdout}");
        let normalize = |s: String| s.replace(&id, "<attempt>");
        let mut status: Value =
            serde_json::from_slice(&fs::read(archive.join("status.json")).unwrap()).unwrap();
        let commit = status["base_commit"].as_str().unwrap();
        assert!(matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(status["dispatch_id"], id);
        status["base_commit"] = json!("<base>");
        status["dispatch_id"] = json!("<attempt>");
        let review = fs::read(archive.join("reviewer.json")).unwrap();
        let receipt: Value = serde_json::from_slice(&review).unwrap();
        assert_eq!(receipt["passed"], true);
        assert_eq!(receipt["reason"], "approved");
        let read = |name| normalize(fs::read_to_string(archive.join(name)).unwrap());
        (
            normalize(stdout),
            normalize(String::from_utf8(output.stderr).unwrap()),
            row,
            status,
            read("brief.md"),
            read("dispatch-events.jsonl"),
            read("result.json"),
            review,
        )
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn account_resume_uses_checkout_registry_from_subdirectory() {
    let case = DispatchFixture::new();
    let db = case.seed_resume();
    let cwd = case.fixture.project.join("nested");
    let decoy = cwd.join("tasks/jobs.db");
    fs::create_dir(decoy.parent().unwrap()).unwrap();
    drop(JobRegistry::open(&decoy).unwrap());
    let before = fs::read(&decoy).unwrap();

    let output = case.resume(RESUME, true).current_dir(cwd).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "expected resume from the checkout registry: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.starts_with(b"[RESUME] job_id=sample-job "));
    resume_projection(&db);
    assert_eq!(fs::read(&decoy).unwrap(), before);
    case.assert_resume_launches();
}

#[test]
fn account_resume_refuses_legacy_and_foreign_rows_before_write() {
    let case = DispatchFixture::new();
    let f = &case.fixture;
    let db = case.seed_resume();
    let other = f.root.join("other");
    f.checkout(&other, "foreign");
    let foreign = sweep_snapshot(&other);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let options: String = conn
        .query_row("SELECT dispatch_options_json FROM jobs", [], |r| r.get(0))
        .unwrap();
    for (sql, code, diagnostic) in [
        (
            "UPDATE jobs SET dispatch_options_json=NULL",
            2,
            RESUME_COMPAT,
        ),
        (
            "UPDATE jobs SET repo_root=?1, dispatch_options_json=?2",
            2,
            RESUME_COMPAT,
        ),
        ("DELETE FROM jobs", 1, RESUME_MISSING),
    ] {
        if sql.contains("?1") {
            conn.execute(sql, [other.to_str().unwrap(), &options])
                .unwrap();
        } else {
            conn.execute(sql, []).unwrap();
        }
        let before = sweep_snapshot(&f.project);
        refusal(
            case.resume(RESUME, true).output().unwrap(),
            code,
            diagnostic,
        );
        assert_eq!(sweep_snapshot(&f.project), before);
        assert_eq!(sweep_snapshot(&other), foreign);
        case.untouched();
    }
}

// Pause both processes after their read snapshots have closed, at SQLite's
// first writable open. Order only the commits so the loser sees a stale row
// generation with neither a busy lock nor a hot rollback journal.
const RESUME_GATE: &str = r#"
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void gate(const char *path, int flags) {
    const char *db = getenv("FIXTURE_RESUME_DB");
    if (!db || (flags & O_ACCMODE) != O_RDWR || strcmp(db, path)) return;
    const char *ready = getenv("FIXTURE_RESUME_READY");
    const char *go = getenv("FIXTURE_RESUME_GO");
    FILE *file = fopen(ready, "w");
    if (!file || fclose(file)) abort();
    // Hang detector only: cover the Rust waits before the loser is released.
    for (unsigned i = 0; i < 30000; i++) {
        if (access(go, F_OK) == 0) return;
        usleep(10000);
    }
    _exit(98);
}

#define HOOK(name, target) \
int name(const char *path, int flags, ...) { \
    unsigned int mode = 0; \
    if (flags & O_CREAT) { \
        va_list args; \
        va_start(args, flags); \
        mode = va_arg(args, unsigned int); \
        va_end(args); \
    } \
    gate(path, flags); \
    return target(path, flags, mode); \
}
#ifdef __APPLE__
HOOK(fixture_open, open)
__attribute__((used, section("__DATA,__interpose")))
static const void *const hooks[][2] = {{fixture_open, open}};
#else
#define NEXT(name) ((int (*)(const char *, int, ...))dlsym(RTLD_NEXT, name))
HOOK(open, NEXT("open"))
HOOK(open64, NEXT("open64"))
#endif
"#;

struct ResumeContender {
    child: std::process::Child,
    ready: PathBuf,
    go: PathBuf,
}

impl ResumeContender {
    fn start(case: &DispatchFixture, db: &Path, label: &str, probe: &Path) -> Self {
        let ready = case.fixture.root.join(format!("{label}-ready"));
        let go = case.fixture.root.join(format!("{label}-go"));
        let mut command = case.resume(RESUME, true);
        case.fixture.set_query_probe(
            &mut command,
            std::env::join_paths([case.probe.as_path(), probe]).unwrap(),
        );
        let child = command
            .env("FIXTURE_RESUME_DB", db)
            .env("FIXTURE_RESUME_READY", &ready)
            .env("FIXTURE_RESUME_GO", &go)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self { child, ready, go }
    }

    fn wait(mut self) -> Self {
        // Bounds only catch a hang; the full suite loads the host heavily.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !self.ready.exists() {
            if self.child.try_wait().unwrap().is_some() {
                panic!(
                    "exited before writable open: {:?}",
                    self.child.wait_with_output().unwrap()
                );
            }
            if std::time::Instant::now() >= end {
                self.child.kill().unwrap();
                panic!(
                    "timed out before writable open: {:?}",
                    self.child.wait_with_output().unwrap()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self
    }

    fn finish(mut self) -> Output {
        fs::write(&self.go, []).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while self.child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= end {
                self.child.kill().unwrap();
                panic!(
                    "timed out after writable open: {:?}",
                    self.child.wait_with_output().unwrap()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self.child.wait_with_output().unwrap()
    }
}

const CLAIM_LOST: &str = "[mir_executor] account resume claim was lost\n";

#[test]
fn account_resume_claims_terminal_job_once() {
    let case = DispatchFixture::new();
    let db = case.seed_resume();
    let probe = build_named_query_probe(&case.fixture, RESUME_GATE, "resume-gate");
    let winner = ResumeContender::start(&case, &db, "winner", &probe).wait();
    let loser = ResumeContender::start(&case, &db, "loser", &probe).wait();
    let won = winner.finish();
    assert_eq!(won.status.code(), Some(0), "{won:?}");
    assert!(won.stdout.starts_with(b"[RESUME] job_id=sample-job "));
    case.assert_resume_launches();
    let before = sweep_snapshot(&case.fixture.project);
    let lost = loser.finish();
    case.assert_resume_launches();
    refusal(lost, 1, CLAIM_LOST);
    assert_eq!(sweep_snapshot(&case.fixture.project), before);
    resume_projection(&db);
}

#[test]
fn account_resume_handles_interrupt_at_public_route() {
    let case = DispatchFixture::new();
    let db = case.seed_resume();
    let probe = build_named_query_probe(&case.fixture, RESUME_GATE, "resume-gate");
    let contender = ResumeContender::start(&case, &db, "interrupt", &probe).wait();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("DELETE FROM jobs", [])
        .unwrap();
    let before = sweep_snapshot(&case.fixture.project);
    assert_eq!(
        unsafe { libc::kill(contender.child.id() as libc::pid_t, libc::SIGINT) },
        0
    );
    refusal(contender.finish(), 130, CLAIM_LOST);
    assert_eq!(sweep_snapshot(&case.fixture.project), before);
    case.untouched();
}

#[test]
fn account_resume_refuses_unsupported_forms() {
    let case = DispatchFixture::new();
    case.seed_resume();
    let before = sweep_snapshot(&case.fixture.project);
    for args in [
        [RESUME, &["--background"]].concat(),
        [RESUME, &["--async"]].concat(),
        [RESUME, &["--repo-root=."]].concat(),
        ["--jobs-db=tasks/jobs.db"]
            .into_iter()
            .chain(RESUME.iter().copied())
            .collect(),
        vec!["resume", "--job-id="],
    ] {
        refusal(case.resume(&args, true).output().unwrap(), 2, RESUME_COMPAT);
        assert_eq!(sweep_snapshot(&case.fixture.project), before);
    }
    refusal(
        case.resume(RESUME, true)
            .env("PYTHONIOENCODING", "cp437")
            .output()
            .unwrap(),
        2,
        RESUME_COMPAT,
    );
    assert_eq!(sweep_snapshot(&case.fixture.project), before);
    refusal(
        case.resume(&[RESUME, &["--background"]].concat(), true)
            .env("PYTHONIOENCODING", "utf-16")
            .output()
            .unwrap(),
        2,
        RESUME_COMPAT,
    );
    assert_eq!(sweep_snapshot(&case.fixture.project), before);
    case.untouched();
}

#[test]
fn account_dispatch_matches_pin() {
    let image = DispatchFixture::new();
    for background in [false, true] {
        let run = |account| {
            let case = DispatchFixture::with_image(Some(&image.provider));
            let f = &case.fixture;
            let text = f.project.join("nested/text");
            case.seed_edit();
            if background {
                fs::write(case.provider.with_file_name("retry"), []).unwrap();
            }
            let mut args = if background {
                [ARGS, &["--background"]].concat()
            } else {
                ARGS.to_vec()
            };
            let mut command = if account {
                f.invocation(&f.project, &args)
            } else {
                // Feed the bound controls to the legacy oracle as the lib test
                // does. Its base_v1 CLI validator predates verification_ids.
                let path = f.project.join(CONFIG);
                let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                let policy = config["native_policy"].as_object_mut().unwrap();
                policy.remove("brief_profile");
                policy.remove("brief_controls");
                fs::write(path, config.to_string()).unwrap();
                args.extend(["--allow-path=nested/", "--verify-cmd=git-diff-check"]);
                f.pinned(&args)
            };
            case.command(&mut command);
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "account={account} background={background}: {output:?}"
            );
            assert!(!f.root.join("decoy-ran").exists());
            if !account {
                assert!(f.root.join("session/passwd-used").is_file());
            }
            assert_eq!(fs::read(&text).unwrap(), b"fixture edit\n");
            let launches = fs::read_to_string(case.provider.with_file_name("launches")).unwrap();
            assert_eq!(
                launches.matches("provider\n").count(),
                if background { 3 } else { 2 }
            );
            assert_eq!(launches.matches("verify\n").count(), 1);
            let artifacts = f.project.join("tasks/dispatch");
            let paths = fs::read_dir(artifacts)
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(paths.len(), 1);
            let id = paths[0].file_name();
            assert_eq!(id.len(), 32);
            assert!(id.to_str().unwrap().bytes().all(|b| b.is_ascii_hexdigit()));
            let result = fs::read(paths[0].path().join("result.json")).unwrap();
            let first = background
                .then(|| fs::read(case.provider.with_file_name("first-render.json")).unwrap());
            if let Some(first) = &first {
                assert_ne!(first, &result);
            }
            (output.stdout, output.stderr, first, result)
        };
        let account = run(true);
        let oracle = run(false);
        assert_eq!(account, oracle);
    }
}

#[test]
fn account_missing_version_is_refused() {
    let case = DispatchFixture::new();
    let path = case.fixture.project.join("brief.json");
    let mut brief: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    brief.as_object_mut().unwrap().remove("version");
    fs::write(&path, serde_json::to_vec(&brief).unwrap()).unwrap();
    case.refuses_before_launch(&[], false, 2, COMPAT);
}

const UNDEFINED: &str =
    "[mir_executor] DispatchBrief error: no definition for target agent 'sample-agent'\n";

fn enable_legacy_validation(case: &DispatchFixture) {
    let root = &case.fixture.project;
    fs::write(root.join(CONFIG), "{}").unwrap();
    let hooks = root.join("tools/mir_executor");
    fs::create_dir_all(&hooks).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/mir_executor");
    for entry in fs::read_dir(source).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "py") {
            fs::copy(&path, hooks.join(path.file_name().unwrap())).unwrap();
        }
    }
    fs::write(hooks.join("local.py"), "def validate_brief(*args):\n    return {'target_agent': 'sample-agent', 'expanded_goal': 'fixture prompt'}\n").unwrap();
    let python = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.venv/bin/python");
    let launcher = case.fixture.root.join("python-bridge");
    let quoted = python.to_str().unwrap().replace('\'', "'\\''");
    fs::write(&launcher, format!("#!/bin/sh\nexec '{quoted}' -B \"$@\"\n")).unwrap();
    fs::set_permissions(launcher, fs::Permissions::from_mode(0o755)).unwrap();
}

fn undefined_dispatch(background: bool, account: bool) {
    let case = DispatchFixture::new();
    if !account {
        enable_legacy_validation(&case);
    }
    let f = &case.fixture;
    let definition = f.project.join(".claude/agents/sample-agent.md");
    if definition.exists() {
        fs::remove_file(definition).unwrap();
    }
    fs::remove_file(f.project.join("tasks/jobs.db")).unwrap();
    let mut args = ARGS.to_vec();
    if background {
        args.push("--background");
    }
    let mut command = case.resume(&args, account);
    command.env("PYTHONDONTWRITEBYTECODE", "1");
    if !account {
        command.env(
            "MIR_EXECUTOR_PYTHON",
            case.fixture.root.join("python-bridge"),
        );
    }
    let before = sweep_snapshot(&f.project);
    refusal(command.output().unwrap(), 1, UNDEFINED);
    assert!(
        sweep_snapshot(&f.project) == before,
        "undefined agent changed checkout"
    );
    case.untouched();
}

#[test]
fn undefined_agent_foreground() {
    undefined_dispatch(false, true);
}
#[test]
fn undefined_agent_background() {
    undefined_dispatch(true, true);
}
fn undefined_resume(account: bool, old_schema: bool, cross_root: bool) {
    let case = DispatchFixture::new();
    if !account {
        enable_legacy_validation(&case);
    }
    case.seed_resume();
    let f = &case.fixture;
    let definition = f.project.join(".claude/agents/sample-agent.md");
    if !cross_root && definition.exists() {
        fs::remove_file(definition).unwrap();
    }
    let saved_root = f.root.join("saved-project");
    if cross_root {
        f.checkout(&saved_root, "saved output");
        let hooks = saved_root.join("tools/mir_executor");
        fs::create_dir_all(&hooks).unwrap();
        fs::write(hooks.join("local.py"), "def validate_brief(*args):\n    return {'target_agent': 'sample-agent', 'expanded_goal': 'fixture prompt'}\n").unwrap();
        rusqlite::Connection::open(f.project.join("tasks/jobs.db"))
            .unwrap()
            .execute(
                "UPDATE jobs SET repo_root=?",
                [saved_root.to_str().unwrap()],
            )
            .unwrap();
    }
    if old_schema {
        rusqlite::Connection::open(f.project.join("tasks/jobs.db"))
            .unwrap()
            .execute_batch("ALTER TABLE jobs DROP COLUMN target_agent; DROP TABLE artifact_sweeps;")
            .unwrap();
    }
    let mut command = case.resume(RESUME, account);
    command.env("PYTHONDONTWRITEBYTECODE", "1");
    if !account {
        command.env(
            "MIR_EXECUTOR_PYTHON",
            case.fixture.root.join("python-bridge"),
        );
    }
    let before = sweep_snapshot(&f.project);
    let saved_before = cross_root.then(|| sweep_snapshot(&saved_root));
    let output = command.output().unwrap();
    if account {
        refusal(output, 1, UNDEFINED);
        assert!(
            sweep_snapshot(&f.project) == before,
            "undefined resume changed checkout"
        );
    } else {
        // The target that would route is refused after the resume banner. With
        // no saved name, the registry steps that every resume refusal takes
        // change the registry.
        late_refusal(output, UNDEFINED);
        let registry = old_schema.then(|| f.project.join("tasks/jobs.db"));
        assert_eq!(
            changed_paths(&before, &sweep_snapshot(&f.project)),
            Vec::from_iter(registry)
        );
    }
    if let Some(saved_before) = saved_before {
        assert!(
            sweep_snapshot(&saved_root) == saved_before,
            "saved checkout changed"
        );
    }
    case.untouched();
}

#[test]
fn undefined_agent_resume() {
    undefined_resume(true, false, false);
}

#[test]
fn undefined_agent_legacy_foreground() {
    undefined_dispatch(false, false);
}

#[test]
fn undefined_agent_legacy_background() {
    undefined_dispatch(true, false);
}

#[test]
fn undefined_agent_legacy_resume() {
    undefined_resume(false, false, false);
}

#[test]
fn undefined_agent_legacy_old_schema_resume_refuses_after_validation() {
    undefined_resume(false, true, false);
}

#[test]
fn undefined_agent_legacy_cross_root_old_schema_resume_refuses_after_validation() {
    undefined_resume(false, true, true);
}

fn replay_identity_case(case_name: &str) {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    let f = &case.fixture;
    let brief = f.project.join("brief.json");
    let mut payload: Value = serde_json::from_slice(&fs::read(&brief).unwrap()).unwrap();
    payload["target_agent"] = if case_name.starts_with("alias") {
        Value::Null
    } else {
        json!("operation.implement")
    };
    fs::write(&brief, payload.to_string()).unwrap();
    let db = case.seed_resume();
    let connection = rusqlite::Connection::open(&db).unwrap();
    if case_name.starts_with("alias") {
        connection
            .execute("UPDATE jobs SET target_agent='codex-final-reviewer'", [])
            .unwrap();
        fs::write(
            f.project.join("tools/mir_executor/local.py"),
            "def validate_brief(*args):\n    return None\n",
        )
        .unwrap();
    } else {
        fs::remove_file(f.project.join(".claude/agents/sample-agent.md")).unwrap();
        connection
            .execute("UPDATE jobs SET target_agent='operation.implement'", [])
            .unwrap();
    }
    if case_name != "alias-modern" {
        connection
            .execute("UPDATE jobs SET dispatch_options_json=NULL", [])
            .unwrap();
    }
    if case_name == "validated-old" {
        connection
            .execute_batch("ALTER TABLE jobs DROP COLUMN target_agent;")
            .unwrap();
    }
    connection
        .execute_batch("DROP TABLE artifact_sweeps;")
        .unwrap();
    drop(connection);
    let mut command = case.resume(RESUME, false);
    command
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("MIR_EXECUTOR_PYTHON", f.root.join("python-bridge"));
    let before = sweep_snapshot(&f.project);
    let expected = if case_name.starts_with("alias") {
        "[mir_executor] DispatchBrief error: resume target agent changed; refusing resume\n"
    } else {
        UNDEFINED
    };
    // The effective target is judged after validation: past the resume banner
    // and the registry steps that every resume refusal takes.
    late_refusal(command.output().unwrap(), expected);
    assert_eq!(changed_paths(&before, &sweep_snapshot(&f.project)), [db]);
    case.untouched();
}

#[test]
fn replay_saved_builtin_checks_effective_target() {
    replay_identity_case("saved-brief");
}
#[test]
fn replay_old_schema_checks_validated_target() {
    replay_identity_case("validated-old");
}
#[test]
fn replay_modern_reviewer_never_widens() {
    replay_identity_case("alias-modern");
}
#[test]
fn replay_legacy_reviewer_never_widens() {
    replay_identity_case("alias-legacy");
}

#[test]
fn receipt_failure_declines_before_local_import() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    let f = &case.fixture;
    let local = f.project.join("tools/mir_executor/local.py");
    let mut source = fs::read_to_string(&local).unwrap();
    source.push_str("\nfrom pathlib import Path\n(Path(__file__).resolve().parents[2] / 'validation-imported').touch()\ndef writer_scope(*args):\n    raise AssertionError('writer entered')\ndef pre_execute(*args):\n    raise AssertionError('pre_execute entered')\n");
    fs::write(local, source).unwrap();
    let receipt = f.project.join("receipt");
    fs::create_dir(&receipt).unwrap();
    let db = f.project.join("tasks/jobs.db");
    let before = fs::read(&db).unwrap();
    let mut command = case.resume(ARGS, false);
    command
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("MIR_EXECUTOR_PYTHON", f.root.join("python-bridge"))
        .env("MIR_EXECUTOR_OWNED_RECEIPT", receipt);
    let output = command.output().unwrap();
    // The receipt is claimed before the bridge starts, so its failure still
    // declines to the Python fallback with no output and no import.
    assert_eq!(output.status.code(), Some(64), "{output:?}");
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "{output:?}"
    );
    assert!(!f.project.join("validation-imported").exists());
    assert_eq!(fs::read(db).unwrap(), before);
    case.untouched();
}

const RESUME_BANNER: &str = "[RESUME] job_id=sample-job allow_harness_self_modify=False\n";

/// A resume refusal at the effective-target point follows the resume banner.
fn late_refusal(output: Output, stderr: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.stdout, RESUME_BANNER.as_bytes(), "{output:?}");
    assert_eq!(output.stderr, stderr.as_bytes(), "{output:?}");
}

type Snapshot = Vec<(PathBuf, u32, Vec<u8>, Option<std::time::SystemTime>)>;

fn changed_paths(before: &Snapshot, after: &Snapshot) -> Vec<PathBuf> {
    let mut paths: Vec<_> = before
        .iter()
        .filter(|entry| !after.contains(entry))
        .chain(after.iter().filter(|entry| !before.contains(entry)))
        .map(|entry| entry.0.clone())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// Lifecycle hooks that log each call to `<checkout>-events`, outside the checkout.
const EVENT_HOOKS: &str = "from contextlib import contextmanager
from pathlib import Path
ROOT = Path(__file__).resolve().parents[2]
def record(name):
    with (ROOT.parent / (ROOT.name + '-events')).open('a') as stream:
        stream.write(name + '\\n')
@contextmanager
def writer_scope(*args):
    record('writer')
    try:
        yield
    finally:
        record('exit')
def pre_execute(*args):
    record('pre')
def render_brief(*args):
    record('render')
def resolve_agent_route(*args):
    record('route')
    raise ValueError('route refusal')
def on_job_event(*args):
    record('event')
";

fn events(f: &Fixture, checkout: &str) -> String {
    fs::read_to_string(f.root.join(format!("{checkout}-events"))).unwrap_or_default()
}

/// Dispatch with the logging hooks plus `validator`; report the hook log and
/// whether the checkout, including its registry, stayed byte-identical.
fn event_dispatch(case: &DispatchFixture, validator: &str) -> (Output, String, bool) {
    event_dispatch_with(case, validator, &[])
}

/// `event_dispatch` with `extra` arguments after the fixture's own.
fn event_dispatch_with(
    case: &DispatchFixture,
    validator: &str,
    extra: &[&str],
) -> (Output, String, bool) {
    let f = &case.fixture;
    fs::write(
        f.project.join("tools/mir_executor/local.py"),
        [EVENT_HOOKS, validator].concat(),
    )
    .unwrap();
    let mut command = case.resume(&[ARGS, extra].concat(), false);
    command
        .env("MIR_EXECUTOR_PYTHON", f.root.join("python-bridge"))
        .env("MIR_EXECUTOR_OWNED_RECEIPT", f.root.join("project-receipt"));
    let before = sweep_snapshot(&f.project);
    let output = command.output().unwrap();
    let unchanged = sweep_snapshot(&f.project) == before;
    (output, events(f, "project"), unchanged)
}

#[test]
fn undefined_brief_name_without_validator_refuses_after_pre_execute() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    fs::remove_file(case.fixture.project.join(".claude/agents/sample-agent.md")).unwrap();
    let (output, events, unchanged) = event_dispatch(&case, "");
    refusal(output, 1, UNDEFINED);
    // The receipt is claimed in its usual place; the name that would route is
    // judged after the writer and pre_execute hooks, before render.
    assert_eq!(
        fs::read(case.fixture.root.join("project-receipt")).unwrap(),
        b"owned"
    );
    assert_eq!(events, "writer\npre\nexit\n");
    assert!(unchanged, "undefined brief name changed checkout");
    case.untouched();
}

#[test]
fn undefined_brief_name_keeps_change_id_category_refusal() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    fs::remove_file(case.fixture.project.join(".claude/agents/sample-agent.md")).unwrap();
    let (output, events, unchanged) = event_dispatch_with(&case, "", &["--change-id=c-1"]);
    refusal(
        output,
        1,
        "[mir_executor] --change-id and --category must be supplied together\n",
    );
    assert_eq!(events, "writer\nexit\n");
    assert!(unchanged, "option refusal changed checkout");
    case.untouched();
}

/// The target that routes is the one in the brief `pre_execute` leaves.
#[test]
fn pre_execute_brief_swap_routes_defined_agent() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    let f = &case.fixture;
    case.seed_edit();
    // The finalize step commits; a CI runner has no Git identity of its own.
    f.sweep_git(&["config", "user.name", "Sample"]);
    f.sweep_git(&["config", "user.email", "sample@example.invalid"]);
    // The legacy oracle's base_v1 validator predates the bound controls; feed
    // them as flags, as account_dispatch_matches_pin does.
    case.configure(json!({}));
    let path = f.project.join(CONFIG);
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let policy = config["native_policy"].as_object_mut().unwrap();
    policy.remove("brief_profile");
    policy.remove("brief_controls");
    fs::write(path, config.to_string()).unwrap();
    let brief = f.project.join("brief.json");
    let mut payload: Value = serde_json::from_slice(&fs::read(&brief).unwrap()).unwrap();
    fs::write(f.project.join("brief2.json"), payload.to_string()).unwrap();
    payload["target_agent"] = json!("retired-agent");
    fs::write(&brief, payload.to_string()).unwrap();
    fs::write(
        f.project.join("tools/mir_executor/local.py"),
        "from pathlib import Path\ndef pre_execute(args, root):\n    args.dispatch_brief = Path(__file__).resolve().parents[2] / 'brief2.json'\n",
    )
    .unwrap();
    let args = [
        ARGS,
        &["--allow-path=nested/", "--verify-cmd=git-diff-check"],
    ]
    .concat();
    let mut command = f.pinned(&args);
    case.command(&mut command);
    command.env("MIR_EXECUTOR_PYTHON", f.root.join("python-bridge"));
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.starts_with("[DISPATCH] status=completed"),
        "{stdout}"
    );
    assert!(stdout.contains("[FINALIZE] action=merged"), "{stdout}");
    let agent: String = rusqlite::Connection::open(f.project.join("tasks/jobs.db"))
        .unwrap()
        .query_row(
            "SELECT target_agent FROM jobs WHERE job_id!='sample-job'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(agent, "sample-agent");
    assert_eq!(
        fs::read(f.project.join("nested/text")).unwrap(),
        b"fixture edit\n"
    );
    assert!(!f.root.join("decoy-ran").exists());
}

#[test]
fn validator_only_undefined_target_refuses_after_validation() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    let f = &case.fixture;
    let brief = f.project.join("brief.json");
    let mut payload: Value = serde_json::from_slice(&fs::read(&brief).unwrap()).unwrap();
    payload.as_object_mut().unwrap().remove("target_agent");
    fs::write(brief, payload.to_string()).unwrap();
    fs::remove_file(f.project.join(".claude/agents/sample-agent.md")).unwrap();
    let (output, events, unchanged) = event_dispatch(
        &case,
        "def validate_brief(*args):\n    record('validate')\n    return {'target_agent': 'sample-agent'}\n",
    );
    refusal(output, 1, UNDEFINED);
    assert_eq!(events, "writer\npre\nvalidate\nexit\n");
    assert!(unchanged, "validated undefined target changed checkout");
    case.untouched();
}

#[test]
fn effectful_validator_keeps_baseline_hook_order() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    let (output, events, unchanged) = event_dispatch(
        &case,
        "def validate_brief(*args):\n    record('validate')\n    return {'target_agent': 'sample-agent', 'expanded_goal': 'fixture prompt'}\n",
    );
    refusal(
        output,
        1,
        "[mir_executor] DispatchBrief error: route refusal\n",
    );
    assert_eq!(events, "writer\npre\nvalidate\nrender\nroute\nexit\n");
    assert!(unchanged, "route refusal changed checkout");
    case.untouched();
}

#[test]
fn failing_validator_runs_once_per_dispatch() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    let (output, events, unchanged) = event_dispatch(
        &case,
        "def validate_brief(*args):\n    record('validate')\n    raise ValueError('validator refusal')\n",
    );
    refusal(
        output,
        1,
        "[mir_executor] DispatchBrief error: validator refusal\n",
    );
    assert_eq!(events, "writer\npre\nvalidate\nexit\n");
    assert!(unchanged, "validator refusal changed checkout");
    case.untouched();
}

#[test]
fn cross_root_resume_validates_with_saved_root_bridge() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    let f = &case.fixture;
    fs::write(
        f.project.join("tools/mir_executor/local.py"),
        [
            EVENT_HOOKS,
            "def validate_brief(*args):\n    record('validate')\n    return None\ndef authorize_target(*args):\n    return None\n",
        ]
        .concat(),
    )
    .unwrap();
    let brief = f.project.join("brief.json");
    let mut payload: Value = serde_json::from_slice(&fs::read(&brief).unwrap()).unwrap();
    payload["target_agent"] = json!("operation.implement");
    fs::write(&brief, payload.to_string()).unwrap();
    let db = case.seed_resume();
    let saved_root = f.root.join("saved-project");
    f.checkout(&saved_root, "saved output");
    fs::create_dir_all(saved_root.join("config")).unwrap();
    fs::write(saved_root.join(CONFIG), "{}").unwrap();
    let hooks = saved_root.join("tools/mir_executor");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(
        hooks.join("local.py"),
        [
            EVENT_HOOKS,
            "def validate_brief(*args):\n    record('validate')\n    return {'target_agent': 'retired-agent'}\n",
        ]
        .concat(),
    )
    .unwrap();
    rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "UPDATE jobs SET repo_root=?, target_agent='operation.implement'",
            [saved_root.to_str().unwrap()],
        )
        .unwrap();
    let mut command = case.resume(RESUME, false);
    command.env("MIR_EXECUTOR_PYTHON", f.root.join("python-bridge"));
    late_refusal(
        command.output().unwrap(),
        "[mir_executor] DispatchBrief error: no definition for target agent 'retired-agent'\n",
    );
    // Only the saved root's hooks ran, in their usual order.
    assert_eq!(events(f, "saved-project"), "writer\npre\nvalidate\nexit\n");
    assert_eq!(events(f, "project"), "");
    case.untouched();
}

#[test]
fn defined_route_refusal_renders_before_route_hook() {
    let case = DispatchFixture::new();
    enable_legacy_validation(&case);
    let f = &case.fixture;
    fs::write(f.project.join("tools/mir_executor/local.py"), "from pathlib import Path\nROOT = Path(__file__).resolve().parents[2]\ndef validate_brief(*args):\n    return {'target_agent': 'sample-agent'}\ndef render_brief(*args):\n    (ROOT / 'rendered').touch()\ndef resolve_agent_route(*args):\n    if not (ROOT / 'rendered').exists():\n        raise ValueError('route ran before render')\n    raise ValueError('route refusal')\n").unwrap();
    let mut command = case.resume(ARGS, false);
    command.env("MIR_EXECUTOR_PYTHON", f.root.join("python-bridge"));
    refusal(
        command.output().unwrap(),
        1,
        "[mir_executor] DispatchBrief error: route refusal\n",
    );
    assert!(f.project.join("rendered").is_file());
}
