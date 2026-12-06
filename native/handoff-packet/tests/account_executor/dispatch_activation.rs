use super::*;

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
const PROBE: &str = r#"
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
static const void *interpose[] = { &fixture_getpwuid_r, &getpwuid_r };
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
            .env(query_probe_variable(), &self.probe)
            .env("CODEX_BIN", &self.provider);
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
fn account_dispatch_preserves_ordinary_execute_and_resume() {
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
            compatibility(resume.output().unwrap(), "resume");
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
