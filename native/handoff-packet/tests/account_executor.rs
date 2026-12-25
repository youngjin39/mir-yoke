#![cfg(unix)]

use handoff_packet::{
    account_executor::target_triple, executor_registry::JobRegistry,
    user_runtime_install::sha256_bytes,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const BIN: &str = "active/plugins/mir-lifecycle-hooks/bin";
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[path = "account_executor/dispatch_activation.rs"]
mod dispatch_activation;
#[path = "support/shared_program.rs"]
mod shared_program;
const SUPPLY: &str = "mir: account executor unavailable; sync Mir capabilities for this account\n";
const SCOPE: &str = "mir executor: account project scope refused\n";
const STATUS: &[&str] = &["status", "--job-id=sample-job"];
const DENIAL: &str = r#"{"native_policy":{"version":1,"target_admission":{
    "authorize_target":true,"repository_local":{"kind":"ValueError","message":"checkout denied"}
}}}"#;
const RECORDER: &str = r#"#!/bin/sh
{
    printf '%s\n' "$PWD" "$@"
    printf 'owned=%s decline=%s\n' "${MIR_EXECUTOR_OWNED_RECEIPT+x}" "${MIR_EXECUTOR_DECLINE_TRACE+x}"
    cat
} > "$TMPDIR/query-record"
printf 'recorded stdout\n'
printf 'recorded stderr\n' >&2
exit 43
"#;
const AUTHORIZATION: &str = r#"{"native_policy":{"version":1,"target_admission":{
    "authorize_target":true,"family":{"mode":"reject","failure":{"kind":"ValueError","message":"unsupported family"}}
}}}"#;

struct Fixture {
    _tree: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path().canonicalize().unwrap();
        assert!(root.ancestors().all(|parent| matches!(
            fs::symlink_metadata(parent.join(".git")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        )));
        let home = root.join("capabilities");
        let project = root.join("project");
        let bin = home.join(BIN);
        fs::create_dir_all(&bin).unwrap();
        for (name, source) in [
            ("mir", env!("CARGO_BIN_EXE_mir")),
            ("executor-query", env!("CARGO_BIN_EXE_executor-query")),
        ] {
            shared_program::link(source, bin.join(name));
        }
        for directory in ["session", "tmp", "path"] {
            fs::create_dir(root.join(directory)).unwrap();
        }
        fs::write(root.join("routing.json"), "{}").unwrap();
        let fixture = Self {
            _tree: tree,
            root,
            home,
            project,
        };
        fixture.write_receipt(&fixture.receipt());
        for name in ["codex", "claude"] {
            let path = fixture.root.join("path").join(name);
            fs::write(
                &path,
                "#!/bin/sh\n: > \"$TMPDIR/provider-decoy-ran\"\nexit 97\n",
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            build_named_query_probe(&fixture, dispatch_activation::PROBE, "account-home");
        }
        fixture.checkout(&fixture.project, "invoking-output");
        fixture
    }

    fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut cmd = Command::new(program.as_ref());
        cmd.env_clear()
            .env("MIR_CAPABILITY_HOME", &self.home)
            .env("HOME", self.root.join("session"))
            .env("XDG_CONFIG_HOME", self.root.join("session"))
            .env("XDG_CACHE_HOME", self.root.join("session"))
            .env("XDG_DATA_HOME", self.root.join("session"))
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("TMPDIR", self.root.join("tmp"))
            .env(
                "PATH",
                std::env::join_paths([self.root.join("path"), "/usr/bin".into(), "/bin".into()])
                    .unwrap(),
            )
            .env("MIR_SUB_AGENT_POLICY", self.root.join("routing.json"))
            .current_dir(&self.root);
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            let probe = self.root.join("account-home.so");
            if probe.is_file() {
                self.set_query_probe(&mut cmd, probe);
                cmd.env("FIXTURE_ACCOUNT_HOME", self.root.join("session"));
            }
        }
        cmd
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    fn set_query_probe(&self, command: &mut Command, libraries: impl AsRef<std::ffi::OsStr>) {
        #[cfg(target_os = "macos")]
        {
            let program = Path::new(command.get_program());
            let relative = command
                .get_current_dir()
                .filter(|_| {
                    program.is_relative() && program.as_os_str().as_encoded_bytes().contains(&b'/')
                })
                .map(|cwd| cwd.join(program));
            if !fixture_mach_o(&self.root, relative.as_deref().unwrap_or(program)) {
                return;
            }
        }
        command.env(query_probe_variable(), libraries);
    }

    fn checkout(&self, project: &Path, stdout: &str) {
        fs::create_dir_all(project.join("tasks")).unwrap();
        let git = self
            .command("/usr/bin/git")
            .arg("init")
            .arg("-q")
            .arg(project)
            .output()
            .unwrap();
        assert!(git.status.success(), "{git:?}");
        let registry = JobRegistry::open(&project.join("tasks/jobs.db")).unwrap();
        registry.connection().execute(
            "INSERT INTO jobs (job_id,change_id,category,repo_root,codex_args,timeout_seconds,status,exit_code,stdout,stderr,started_at,completed_at) VALUES ('sample-job','sample-change','unit',?,'[]',1,'completed',0,?,'sample-stderr','2026-01-01','2026-01-02')",
            [project.to_str().unwrap(), stdout],
        ).unwrap();
    }

    fn pin_query(&self) -> PathBuf {
        let path = self.project.join(".mir/bin/executor-query");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        shared_program::link(env!("CARGO_BIN_EXE_executor-query"), &path);
        path
    }

    fn running_job(&self, project: &Path) -> PathBuf {
        let db = project.join("tasks/jobs.db");
        JobRegistry::open(&db)
            .unwrap()
            .connection()
            .execute("UPDATE jobs SET status='running', completed_at=NULL", [])
            .unwrap();
        db
    }

    fn seed_execute(&self) -> PathBuf {
        let ledger = self.project.join("tasks/tdd.json");
        fs::write(
            &ledger,
            r#"{"changes":[{"id":"sample-change","categories":{"unit":{"status":"planned"}}}]}"#,
        )
        .unwrap();
        let provider = self.root.join("provider");
        fs::write(
            &provider,
            r#"#!/bin/sh
test "$1" = app-server || exit 1
: > "$TMPDIR/provider-ran"
while IFS= read -r request; do
    case "$request" in
        *'"method":"initialize"'*)
            printf '%s\n' '{"id":1,"result":{"userAgent":"sample-provider/1"}}';;
        *'"method":"thread/start"'*)
            printf '%s\n' '{"id":2,"result":{"thread":{"id":"sample-thread"}}}';;
        *'"method":"turn/start"'*)
            printf '%s\n' '{"id":3,"result":{"turn":{"id":"sample-turn"}}}'
            printf '%s\n' '{"method":"turn/completed","params":{"threadId":"sample-thread","turn":{"id":"sample-turn","status":"completed","items":[{"id":"sample-item","type":"agentMessage","text":"sample output"}]}}}';;
    esac
done
"#,
        )
        .unwrap();
        fs::set_permissions(provider, fs::Permissions::from_mode(0o755)).unwrap();
        ledger
    }

    fn provider(&self, mut command: Command) -> Command {
        command
            .env("MIR_CODEX_MAIN", "1")
            .env("CODEX_BIN", self.root.join("provider"));
        command
    }

    fn pinned(&self, args: &[&str]) -> Command {
        let mut command = self.command(self.pin_query());
        command
            .current_dir(&self.project)
            .arg("--home-root")
            .arg(&self.project)
            .args(args);
        command
    }

    fn receipt(&self) -> Value {
        let artifact = |name: &str| {
            let bytes = fs::read(self.home.join(BIN).join(name)).unwrap();
            json!({
                "plugin":"mir-lifecycle-hooks",
                "install_path":format!("bin/{name}"),
                "targets":{(target_triple().unwrap()):{"size":bytes.len(),"sha256":sha256_bytes(&bytes)}},
            })
        };
        json!({
            "schema_version":2,
            "commit":"a".repeat(40),
            "materialized_root":self.home.join("active"),
            "native_artifacts":{"mir":artifact("mir"),"executor-query":artifact("executor-query")},
        })
    }

    fn set_authorization(&self, policy: &str) {
        let config = self.project.join("config/mir-executor.local.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(config, policy).unwrap();
    }

    fn install_recorder(&self) -> PathBuf {
        let query = self.home.join(BIN).join("executor-query");
        fs::remove_file(&query).unwrap(); // A link: the script gets a file of its own.
        fs::write(&query, RECORDER).unwrap();
        fs::set_permissions(&query, fs::Permissions::from_mode(0o755)).unwrap();
        self.write_receipt(&self.receipt());
        query
    }

    fn record(&self) -> PathBuf {
        self.root.join("tmp/query-record")
    }

    fn supply_refusal(&self, output: Output) {
        refusal(output, 127, SUPPLY);
        self.untouched();
        assert!(!self.record().exists());
    }

    fn direct_query(&self) -> Command {
        let mut command = self.command(self.home.join(BIN).join("executor-query"));
        command.current_dir(&self.project);
        command
    }

    fn write_receipt(&self, value: &Value) {
        fs::write(self.home.join("active.json"), value.to_string()).unwrap();
    }

    fn invocation(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut cmd = self.command(self.home.join(BIN).join("mir"));
        cmd.current_dir(cwd).arg("executor").args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.invocation(&self.project, args).output().unwrap()
    }

    fn stub(&self, path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            b"#!/bin/sh\nprintf 'unexpected child\n' > \"$TMPDIR/child-ran\"\nexit 99\n",
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn decoys(&self) {
        self.stub(&self.home.join(BIN).join("python"));
        for dir in [
            self.root.join("path"),
            self.project.clone(),
            self.project.join(".mir/bin"),
        ] {
            for name in ["python", "python3", "executor-query", "codex"] {
                self.stub(&dir.join(name));
            }
        }
    }

    fn untouched(&self) {
        assert!(!self.root.join("tmp/child-ran").exists());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert!(!self.root.join("tmp/provider-decoy-ran").exists());
        }
    }
}

fn refusal(output: Output, code: i32, stderr: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(output.stderr, stderr.as_bytes());
}

fn success(output: Output, expected: &str) -> String {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains(expected), "{stdout}");
    stdout
}

#[test]
fn account_executor_status_without_project_pin() {
    let fixture = Fixture::new();
    success(fixture.run(STATUS), "sample-job");
}

#[test]
fn account_executor_launches_verified_sibling_with_exact_handoff() {
    let fixture = Fixture::new();
    fixture.install_recorder();
    let nested = fixture.project.join("working directory");
    fs::create_dir(&nested).unwrap();
    let args = ["status", "--job-id", "sample job", "--", ""];
    let mut child = fixture
        .invocation(&nested, &args)
        .env("MIR_EXECUTOR_OWNED_RECEIPT", "synthetic-receipt")
        .env("MIR_EXECUTOR_DECLINE_TRACE", "synthetic-trace")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"stdin sample\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(43), "{output:?}");
    assert_eq!(output.stdout, b"recorded stdout\n");
    assert_eq!(output.stderr, b"recorded stderr\n");
    let mut expected = vec![
        nested.to_str().unwrap(),
        "--account-executor",
        fixture.home.to_str().unwrap(),
        "--home-root",
        fixture.project.to_str().unwrap(),
    ];
    expected.extend(args);
    expected.extend(["owned= decline=", "stdin sample", ""]);
    assert_eq!(
        fs::read_to_string(fixture.record()).unwrap(),
        expected.join("\n")
    );
}

#[test]
fn account_executor_supply_refusals() {
    let fixture = Fixture::new();
    fixture.decoys();
    let query = fixture.install_recorder();
    let receipt = fixture.receipt();
    let active_receipt = fixture.home.join("active.json");
    // The supply failure must win even when the action is unknown.
    let check = || fixture.supply_refusal(fixture.run(&["unknown"]));

    fs::remove_file(&query).unwrap();
    check();
    fs::write(&query, RECORDER.replace("exit 43", "exit 44")).unwrap();
    fs::set_permissions(&query, fs::Permissions::from_mode(0o755)).unwrap();
    check();
    fs::write(&query, RECORDER).unwrap();
    fs::remove_file(&active_receipt).unwrap();
    check();
    fs::write(fixture.root.join("receipt-copy"), receipt.to_string()).unwrap();
    symlink(fixture.root.join("receipt-copy"), &active_receipt).unwrap();
    check();
    fs::remove_file(&active_receipt).unwrap();
    let other_target =
        receipt["native_artifacts"]["executor-query"]["targets"][&target_triple().unwrap()].clone();
    for (pointer, value) in [
        ("/schema_version", json!(1)),
        ("/materialized_root", json!("/wrong/active")),
        (
            "/native_artifacts/executor-query/targets",
            json!({"wrong-target":other_target}),
        ),
        ("/native_artifacts/mir", Value::Null),
        ("/commit", json!("A".repeat(40))),
    ] {
        let mut invalid = receipt.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        fixture.write_receipt(&invalid);
        check();
    }
}

fn wrong_digest(name: &str) {
    let fixture = Fixture::new();
    fixture.decoys();
    fixture.install_recorder();
    let mut receipt = fixture.receipt();
    receipt["native_artifacts"][name]["targets"][&target_triple().unwrap()]["sha256"] =
        json!("0".repeat(64));
    fixture.write_receipt(&receipt);
    fixture.supply_refusal(fixture.run(STATUS));
}

#[test]
fn account_executor_rejects_query_digest() {
    wrong_digest("executor-query");
}

#[test]
fn account_executor_rejects_console_digest() {
    wrong_digest("mir");
}

#[test]
fn account_executor_rejects_wrong_plugin() {
    let fixture = Fixture::new();
    fixture.decoys();
    fixture.install_recorder();
    let mut receipt = fixture.receipt();
    receipt["native_artifacts"]["executor-query"]["plugin"] = json!("other-plugin");
    fixture.write_receipt(&receipt);
    fixture.supply_refusal(fixture.run(STATUS));
}

#[test]
fn account_executor_rejects_wrong_install_path() {
    let fixture = Fixture::new();
    fixture.decoys();
    fixture.install_recorder();
    let mut receipt = fixture.receipt();
    receipt["native_artifacts"]["executor-query"]["install_path"] = json!("bin/other-query");
    fixture.write_receipt(&receipt);
    fixture.supply_refusal(fixture.run(STATUS));
}

#[test]
fn account_executor_rejects_zero_size() {
    let fixture = Fixture::new();
    fixture.decoys();
    fixture.install_recorder();
    let mut receipt = fixture.receipt();
    receipt["native_artifacts"]["executor-query"]["targets"][&target_triple().unwrap()]["size"] =
        json!(0);
    fixture.write_receipt(&receipt);
    fixture.supply_refusal(fixture.run(STATUS));
}

#[test]
fn account_executor_rejects_mir_row_for_other_target() {
    let fixture = Fixture::new();
    fixture.decoys();
    fixture.install_recorder();
    let mut receipt = fixture.receipt();
    let targets = &mut receipt["native_artifacts"]["mir"]["targets"];
    let running_target = target_triple().unwrap();
    let other_target = if running_target == "aarch64-apple-darwin" {
        "x86_64-apple-darwin"
    } else {
        "aarch64-apple-darwin"
    };
    let row = targets[&running_target].take();
    *targets = json!({(other_target): row});
    fixture.write_receipt(&receipt);
    fixture.supply_refusal(fixture.run(STATUS));
}

#[test]
fn account_executor_rejects_nonexecutable_sibling_before_launch() {
    let fixture = Fixture::new();
    fixture.decoys();
    let query = fixture.install_recorder();

    // Observe the exec call itself on dynamically linked builds. The kernel
    // would otherwise reject the same file even without the pre-launch check.
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    let mut command = {
        let library = build_named_query_probe(
            &fixture,
            r#"
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

static int refused(void) {
    FILE *marker = fopen(getenv("EXEC_PROBE_RECORD"), "w");
    if (marker) fclose(marker);
    errno = EACCES;
    return -1;
}

#ifdef __APPLE__
#define FIXTURE_REFUSE_EXEC refused
#else
int execve(const char *path, char *const argv[], char *const envp[]) { return refused(); }
int execvp(const char *path, char *const argv[]) { return refused(); }
#endif
"#,
            "exec-probe",
        );
        let attempted = fixture.root.join("tmp/exec-attempted");
        let mut command = fixture.invocation(&fixture.project, STATUS);
        fixture.set_query_probe(&mut command, library);
        command.env("EXEC_PROBE_RECORD", &attempted);
        fixture.supply_refusal(command.output().unwrap());
        assert!(
            attempted.is_file(),
            "the probe must see an exec attempt with mode 0755"
        );
        fs::remove_file(&attempted).unwrap();
        command
    };
    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    let mut command = fixture.invocation(&fixture.project, STATUS);

    fs::set_permissions(&query, fs::Permissions::from_mode(0o644)).unwrap();
    fixture.supply_refusal(command.output().unwrap());
    assert!(
        !fixture.root.join("tmp/exec-attempted").exists(),
        "exec called for a nonexecutable sibling"
    );
}

#[test]
fn account_executor_rejects_linked_sibling() {
    let fixture = Fixture::new();
    fixture.decoys();
    let query = fixture.install_recorder();
    let endpoint = fixture.root.join("recording-sibling");
    fs::rename(&query, &endpoint).unwrap();
    symlink(endpoint, query).unwrap();
    fixture.supply_refusal(fixture.run(STATUS));
}

#[test]
fn account_executor_rejects_apply_lock() {
    let fixture = Fixture::new();
    fixture.decoys();
    fixture.install_recorder();
    fs::create_dir(fixture.home.join(".apply.lock")).unwrap();
    fixture.supply_refusal(fixture.run(STATUS));
}

#[test]
fn account_executor_rejects_unsafe_home_spelling() {
    let fixture = Fixture::new();
    fixture.decoys();
    fixture.install_recorder();
    let linked = fixture.root.join("linked");
    symlink(&fixture.home, &linked).unwrap();
    for home in [Path::new("capabilities"), linked.as_path()] {
        fixture.supply_refusal(
            fixture
                .invocation(&fixture.project, STATUS)
                .env("MIR_CAPABILITY_HOME", home)
                .output()
                .unwrap(),
        );
    }
}

#[test]
fn account_executor_rejects_linked_bin_with_mismatched_home_spelling() {
    let fixture = Fixture::new();
    fixture.decoys();
    fixture.install_recorder();
    let alternate = fixture.root.join("alternate");
    fs::create_dir_all(alternate.join(BIN).parent().unwrap()).unwrap();
    symlink(fixture.home.join(BIN), alternate.join(BIN)).unwrap();
    fixture.supply_refusal(
        fixture
            .command(alternate.join(BIN).join("mir"))
            .current_dir(&fixture.project)
            .env("MIR_CAPABILITY_HOME", &alternate)
            .arg("executor")
            .args(STATUS)
            .output()
            .unwrap(),
    );
}

#[test]
fn account_executor_other_read_actions() {
    let fixture = Fixture::new();
    let result = success(
        fixture.run(&["result", "--job-id=sample-job"]),
        "invoking-output",
    );
    assert!(result.contains("sample-stderr"), "{result}");
    success(fixture.run(&["list-jobs"]), "sample-job");
    fs::write(
        fixture.root.join("routing.json"),
        r#"{"routing":{"default":{"model":"sample-model"}}}"#,
    )
    .unwrap();
    success(
        fixture.run(&["policy-resolve", "--category=unit"]),
        "sample-model",
    );
}

#[test]
fn account_executor_cross_root_requires_invoking_authorization() {
    let fixture = Fixture::new();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    // A project pin must never be opened as the selected query.
    fixture.stub(&target.join(".mir/bin/executor-query"));
    fs::write(
        target.join(".mir/bin/executor-query.json"),
        "malformed decoy",
    )
    .unwrap();
    fixture.stub(&fixture.root.join("path/git"));
    let args = &["result", "--job-id=sample-job", "--repo-root=../target"];
    refusal(fixture.run(args), 2, SCOPE);
    fixture.set_authorization(AUTHORIZATION);
    let output = fixture
        .invocation(&fixture.project, args)
        .env("GIT_DIR", fixture.root.join("absent-git-directory"))
        .output()
        .unwrap();
    assert!(!success(output, "target-output").contains("invoking-output"));
    fs::create_dir(target.join("config")).unwrap();
    fs::write(
        target.join("config/sub-agent-policy.json"),
        r#"{"routing":{"default":{"model":"target-model"}}}"#,
    )
    .unwrap();
    success(
        fixture.run(&["policy-resolve", "--category=unit", "--repo-root=../target"]),
        "target-model",
    );
    // The copy in the target's lock does not count beside a file in the account file's place.
    fs::write(target.join("config/model-routing.lock.json"), "{").unwrap();
    success(
        fixture.run(&["policy-resolve", "--category=unit", "--repo-root=../target"]),
        "target-model",
    );
    fs::write(target.join("config/sub-agent-policy.json"), "{").unwrap();
    refusal(
        fixture.run(&["policy-resolve", "--category=unit", "--repo-root=../target"]),
        2,
        "[mir policy] unsupported native policy input or environment; no routing result\n",
    );
    fixture.untouched();
}

#[test]
fn account_executor_refuses_unsafe_scope() {
    let fixture = Fixture::new();
    let nested = fixture.project.join("nested");
    fs::create_dir(&nested).unwrap();
    success(
        fixture.invocation(&nested, STATUS).output().unwrap(),
        "sample-job",
    );
    refusal(
        fixture.invocation(&fixture.root, STATUS).output().unwrap(),
        2,
        SCOPE,
    );
    refusal(
        fixture.run(&[
            "--jobs-db=../missing/jobs.db",
            "status",
            "--job-id=sample-job",
        ]),
        2,
        SCOPE,
    );
    symlink(&fixture.root, fixture.project.join("linked")).unwrap();
    refusal(
        fixture.run(&[
            "--jobs-db=linked/future/jobs.db",
            "status",
            "--job-id=sample-job",
        ]),
        2,
        SCOPE,
    );
    let tasks = fixture.project.join("tasks");
    let outside_tasks = fixture.root.join("outside-tasks");
    fs::rename(&tasks, &outside_tasks).unwrap();
    symlink(outside_tasks, tasks).unwrap();
    refusal(fixture.run(STATUS), 2, SCOPE);
}

#[test]
fn account_executor_refuses_authorized_target_inside_capability_home() {
    let fixture = Fixture::new();
    fixture.set_authorization(AUTHORIZATION);
    let target = fixture.home.join("target");
    fixture.checkout(&target, "in-home-output");
    symlink(&target, fixture.project.join("target-alias")).unwrap();
    for target in ["../capabilities/target", "target-alias"] {
        refusal(
            fixture.run(&["result", "--job-id=sample-job", "--repo-root", target]),
            2,
            SCOPE,
        );
    }
}

#[test]
fn account_executor_refuses_cwd_inside_home_with_outside_git_marker() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.root.join(".git")).unwrap();
    let outside = fixture.root.join("outside");
    fs::create_dir(&outside).unwrap();
    // Both working directories resolve to the same nearest Git marker.
    let args = ["status", "--job-id=sample-job", "--help"];
    success(
        fixture.invocation(&outside, &args).output().unwrap(),
        "usage:",
    );
    refusal(
        fixture.invocation(&fixture.home, &args).output().unwrap(),
        2,
        SCOPE,
    );
}

#[test]
fn account_executor_refuses_authorized_target_without_git_marker() {
    let fixture = Fixture::new();
    fixture.set_authorization(AUTHORIZATION);
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let args = ["result", "--job-id=sample-job", "--repo-root=../target"];
    success(fixture.run(&args), "target-output");
    fs::remove_dir_all(target.join(".git")).unwrap();
    refusal(fixture.run(&args), 2, SCOPE);
}

#[test]
fn account_executor_refuses_target_denied_by_applicable_native_policy() {
    let fixture = Fixture::new();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let args = ["result", "--job-id=sample-job", "--repo-root=../target"];
    fixture.set_authorization(AUTHORIZATION);
    success(fixture.run(&args), "target-output");
    fixture.set_authorization(DENIAL);
    refusal(fixture.run(&args), 2, SCOPE);
}

#[test]
fn account_executor_accepts_direct_first_prefix() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.home.join("active.json")).unwrap();
    success(
        fixture
            .direct_query()
            .arg("--account-executor")
            .arg(&fixture.home)
            .arg("--home-root")
            .arg(&fixture.project)
            .args(STATUS)
            .output()
            .unwrap(),
        "sample-job",
    );
}

#[test]
fn account_executor_rejects_repeated_or_late_internal_prefix() {
    let fixture = Fixture::new();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let target_text = target.to_str().unwrap();
    let home_text = fixture.home.to_str().unwrap();
    let mut repeated = fixture.direct_query();
    repeated
        .arg("--account-executor")
        .arg(&fixture.home)
        .arg("--home-root")
        .arg(&fixture.project)
        .args(["--account-executor", home_text, "--home-root", target_text])
        .args(STATUS);
    refusal(
        repeated.output().unwrap(),
        2,
        "mir executor: expected a supported executor subcommand\n",
    );
    let mut late = fixture.direct_query();
    late.arg("--home-root").arg(&fixture.project).args(STATUS);
    let mut control = fixture.direct_query();
    let late_args = ["--account-executor", home_text, "--home-root", target_text];
    control
        .arg("--home-root")
        .arg(&fixture.project)
        .args(STATUS)
        .args(["--unknown-argument", home_text, "--home-root", target_text]);
    let actual = late.args(late_args).output().unwrap();
    assert_eq!(actual.status.code(), Some(2), "{actual:?}");
    assert!(actual.stdout.is_empty(), "{actual:?}");
    let expected = control.output().unwrap();
    assert_eq!(actual.status, expected.status);
    assert_eq!(actual.stdout, expected.stdout);
    let stderr = String::from_utf8(actual.stderr).unwrap();
    let expected_err = String::from_utf8(expected.stderr).unwrap();
    assert_eq!(
        stderr.replace("--account-executor", "--unknown-argument"),
        expected_err
    );
}

#[test]
fn account_executor_caller_home_root_cannot_rebind_invoking_root() {
    let fixture = Fixture::new();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let output = fixture
        .direct_query()
        .arg("--account-executor")
        .arg(&fixture.home)
        .arg("--home-root")
        .arg(&fixture.project)
        .args(STATUS)
        .arg("--home-root")
        .arg(target)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("unrecognized arguments: --home-root")
    );
}

fn compatibility(output: Output, action: &str) {
    refusal(
        output,
        2,
        &format!(
            "mir executor: {action} requires Python compatibility; use the existing project executor\n"
        ),
    );
}

fn cancel_requested(db: &Path) -> i32 {
    JobRegistry::open(db)
        .unwrap()
        .connection()
        .query_row("SELECT cancel_requested FROM jobs", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn account_executor_cancel_records_request() {
    let fixture = Fixture::new();
    fixture.decoys();
    let db = fixture.running_job(&fixture.project);
    let seed = fs::read(&db).unwrap();
    let args = ["cancel", "--job-id=sample-job"];
    let expected = fixture.pinned(&args).output().unwrap();
    assert_eq!(cancel_requested(&db), 1);
    let pinned_db = fs::read(&db).unwrap();
    fs::write(&db, seed).unwrap();
    let actual = fixture.run(&args);
    assert_eq!(actual.status, expected.status, "{actual:?}");
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
    assert_eq!(cancel_requested(&db), 1);
    assert_eq!(fs::read(&db).unwrap(), pinned_db);
    fixture.untouched();
}

#[test]
fn account_executor_cancel_refuses_other_root() {
    let fixture = Fixture::new();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let db = fixture.running_job(&target);
    let before = fs::read(&db).unwrap();
    let args = ["cancel", "--job-id=sample-job", "--repo-root=../target"];
    refusal(fixture.run(&args), 2, SCOPE);
    fixture.set_authorization(AUTHORIZATION);
    refusal(fixture.run(&args), 2, SCOPE);
    assert_eq!(fs::read(db).unwrap(), before);
}

#[test]
fn account_executor_cancel_refuses_outside_database() {
    let fixture = Fixture::new();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let db = fixture.running_job(&target);
    let before = fs::read(&db).unwrap();
    symlink(target.join("tasks"), fixture.project.join("linked")).unwrap();
    refusal(
        fixture.run(&["--jobs-db=linked/jobs.db", "cancel", "--job-id=sample-job"]),
        2,
        SCOPE,
    );
    assert_eq!(fs::read(db).unwrap(), before);
}

const EXECUTE: &[&str] = &[
    "execute",
    "--change-id=sample-change",
    "--category=unit",
    "--codex-args=exec 'sample prompt'",
];

#[test]
fn account_executor_native_execute_parity() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let seed = fs::read(&ledger).unwrap();
    let pinned = fixture.provider(fixture.pinned(EXECUTE)).output().unwrap();
    let pinned_ledger = fs::read(&ledger).unwrap();
    fs::write(&ledger, &seed).unwrap();
    let account = fixture
        .provider(fixture.invocation(&fixture.project, EXECUTE))
        .output()
        .unwrap();
    assert_eq!(account.status, pinned.status, "{account:?} vs {pinned:?}");
    assert_eq!(account.stderr, pinned.stderr);
    let duration =
        regex::Regex::new(r"(?m)^(\[RESULT\] codex exit_code=0 duration=)[0-9]+\.[0-9]{2}s$")
            .unwrap();
    let account = success(account, "[STDOUT] 'sample output'");
    let pinned = success(pinned, "[STDOUT] 'sample output'");
    for output in [&account, &pinned] {
        assert_eq!(output.matches("duration=").count(), 1, "{output}");
        assert_eq!(duration.find_iter(output).count(), 1, "{output}");
    }
    assert_eq!(
        duration.replace(&account, "${1}<elapsed>"),
        duration.replace(&pinned, "${1}<elapsed>"),
    );
    let account_ledger = fs::read(&ledger).unwrap();
    let parsed: Value = serde_json::from_slice(&account_ledger).unwrap();
    let unit = &parsed["changes"][0]["categories"]["unit"];
    assert_eq!(unit["status"], "pass");
    assert_eq!(unit["notes"], "P0-J auto: rc=0, stderr first 200 chars: ''");
    assert_eq!(account_ledger, pinned_ledger);

    // The default target is the invoking checkout. Other relative arguments
    // still resolve at the caller's working directory.
    fs::write(&ledger, seed).unwrap();
    let nested = fixture.project.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("prompt.txt"), "exec 'sample prompt'\n").unwrap();
    let args = [
        EXECUTE.split_last().unwrap().1,
        &["--codex-args-file=prompt.txt"],
    ]
    .concat();
    success(
        fixture
            .provider(fixture.invocation(&nested, &args))
            .output()
            .unwrap(),
        "[STDOUT] 'sample output'",
    );
    assert_eq!(fs::read(ledger).unwrap(), pinned_ledger);

    for args in [&["execute"][..], &["execute", "--codex-args=--dispatch"]] {
        refusal(
            fixture.run(args),
            1,
            "[mir_executor] --change-id and --category are required\n",
        );
    }
}

/// `mir executor` runs one direct change. What only a dispatch read is an unknown option.
#[test]
fn account_executor_has_no_dispatch_option() {
    const USAGE: &str = "usage: mir executor [--jobs-db PATH]\n                    {execute,status,result,cancel,resume,list-jobs,sweep} ...\n";
    let fixture = Fixture::new();
    fixture.seed_execute();
    fixture.decoys();
    let before = sweep_snapshot(&fixture.project);
    for extra in [
        &["--dispatch"][..],
        &["--dispatc"],
        &["--dispatch", "--dispatch-brief=brief.json"],
        &["--dispatch", "--background", "--repo-root=../target"],
        &["--dispatch-brief=brief.json"],
        &["--artifacts-dir=elsewhere"],
        &["--max-codex-attempts=2"],
        &["--finalize-lock-timeout=1"],
        &["--execution-backend=codex"],
        &["--expect-changes"],
        &["--no-expect-changes"],
        &["--allow-harness-self-modify"],
        &["--allow-path=src"],
        &["--verify-cmd=true"],
    ] {
        // The options of a direct run stay known.
        let unknown: Vec<_> = extra
            .iter()
            .filter(|option| !matches!(**option, "--background" | "--repo-root=../target"))
            .copied()
            .collect();
        for args in [
            [EXECUTE, extra].concat(),
            [&["execute"][..], extra].concat(),
        ] {
            refusal(
                fixture.run(&args),
                2,
                &format!(
                    "{USAGE}mir executor: error: unrecognized arguments: {}\n",
                    unknown.join(" ")
                ),
            );
        }
    }
    for args in [&["execute", "--help"][..], &["--help", "execute"]] {
        let help = success(fixture.run(args), "usage: mir executor ");
        for gone in ["--dispatch", "backend", "python"] {
            assert!(!help.contains(gone), "{args:?}: {gone}: {help}");
        }
    }
    assert_eq!(sweep_snapshot(&fixture.project), before);
    fixture.untouched();
}

#[test]
fn account_executor_background_execute_uses_account_query() {
    let fixture = Fixture::new();
    fixture.seed_execute();
    fixture.decoys();
    let args = [EXECUTE, &["--background"]].concat();
    success(
        fixture
            .provider(fixture.invocation(&fixture.project, &args))
            .output()
            .unwrap(),
        "[BACKGROUND] job_id=",
    );
    let registry = JobRegistry::open(&fixture.project.join("tasks/jobs.db")).unwrap();
    let job: (String, String) = registry
        .connection()
        .query_row(
            "SELECT status, stdout FROM jobs WHERE change_id='sample-change' AND job_id!='sample-job'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(job, ("completed".into(), "sample output".into()));
    fixture.untouched();
}

#[test]
fn account_executor_execute_refuses_other_root_and_redirect() {
    let fixture = Fixture::new();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let ledger = fixture.seed_execute();
    let hook = target.join("tools/hook-host");
    fixture.stub(&hook);
    fs::create_dir(target.join("config")).unwrap();
    fs::write(
        target.join("config/mir-executor.local.json"),
        json!({"native_policy":{"version":1,"hooks":{
            "executable":"tools/hook-host", "argv":[],
            "sha256":sha256_bytes(&fs::read(hook).unwrap()), "hooks":["writer_scope"]
        }}})
        .to_string(),
    )
    .unwrap();
    fixture.decoys();
    let watched = [
        ledger,
        fixture.project.join("tasks/jobs.db"),
        target.join("tasks/jobs.db"),
    ];
    let before = watched.each_ref().map(|path| fs::read(path).unwrap());
    let check = |extra: &str| {
        let args = [EXECUTE, &["--background", extra]].concat();
        refusal(
            fixture
                .provider(fixture.invocation(&fixture.project, &args))
                .output()
                .unwrap(),
            2,
            SCOPE,
        );
        assert_eq!(
            watched.each_ref().map(|path| fs::read(path).unwrap()),
            before
        );
        assert!(!target.join("tasks/tdd.json").exists());
        fixture.untouched();
    };
    check("--repo-root=../target");
    fixture.set_authorization(
        &json!({"native_policy":{"version":1,"target_admission":{
            "family":{"mode":"alias_map","aliases":{"sample":target},
                      "unknown":{"kind":"ValueError","message":"unknown family"}}
        }}})
        .to_string(),
    );
    check("--family=sample");
}

#[test]
fn account_executor_execute_refuses_outside_write_paths() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let db = fixture.running_job(&fixture.project);
    let outside = fixture.root.join("outside");
    fs::create_dir(&outside).unwrap();
    let before = fs::read(&db).unwrap();
    let args = [EXECUTE, &["--background", "--jobs-db=../outside/jobs.db"]].concat();
    let run = |args: &[&str]| {
        fixture
            .provider(fixture.invocation(&fixture.project, args))
            .output()
            .unwrap()
    };
    refusal(run(&args), 2, SCOPE);
    assert!(!outside.join("jobs.db").exists());
    assert_eq!(fs::read(db).unwrap(), before);

    let external = outside.join("tdd.json");
    fs::rename(&ledger, &external).unwrap();
    symlink(&external, &ledger).unwrap();
    let before = fs::read(&external).unwrap();
    refusal(run(EXECUTE), 2, SCOPE);
    assert_eq!(fs::read(external).unwrap(), before);
}

#[test]
fn account_executor_execute_refuses_external_ledger_parent() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let inside = fixture.project.join("saved-ledger.json");
    fs::rename(&ledger, &inside).unwrap();
    let outside = fixture.root.join("other-tasks");
    fs::rename(fixture.project.join("tasks"), &outside).unwrap();
    symlink(&inside, outside.join("tdd.json")).unwrap();
    symlink(&outside, fixture.project.join("tasks")).unwrap();
    let seed = fs::read(&inside).unwrap();

    refusal(
        fixture
            .provider(fixture.invocation(&fixture.project, EXECUTE))
            .output()
            .unwrap(),
        2,
        SCOPE,
    );
    assert_eq!(fs::read_link(outside.join("tdd.json")).unwrap(), inside);
    assert_eq!(fs::read(inside).unwrap(), seed);
    assert!(!fixture.root.join("tmp/provider-ran").exists());
}

#[test]
fn account_executor_starts_codex_in_the_main_worktree_only_for_the_main_process() {
    let fixture = Fixture::new();
    fixture.seed_execute();
    let started = fixture.root.join("tmp/provider-ran");
    for main in [None, Some("0"), Some("")] {
        let mut command = fixture.provider(fixture.invocation(&fixture.project, EXECUTE));
        match main {
            None => command.env_remove("MIR_CODEX_MAIN"),
            Some(value) => command.env("MIR_CODEX_MAIN", value),
        };
        refusal(
            command.output().unwrap(),
            1,
            "RuntimeError: Codex refused in the main worktree (ADR-60 section 16 D3). Start it in a linked Git worktree, or set MIR_CODEX_MAIN=1 for the main process itself.\n",
        );
        assert!(!started.exists(), "{main:?}");
    }
    let command = fixture.provider(fixture.invocation(&fixture.project, EXECUTE));
    success({ command }.output().unwrap(), "sample output");
    assert!(started.exists());
}

fn checkout_entries(root: &Path) -> Vec<PathBuf> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        entries.push(entry.path());
        if entry.file_type().unwrap().is_dir() {
            entries.extend(checkout_entries(&entry.path()));
        }
    }
    entries.sort();
    entries
}

impl Fixture {
    fn nested_checkout(&self) -> PathBuf {
        let ledger = self.seed_execute();
        let nested = self.project.join("deps/nested");
        self.checkout(&nested, "nested-output");
        self.running_job(&nested);
        fs::copy(ledger, nested.join("tasks/tdd.json")).unwrap();
        nested
    }

    fn nested_scope_refusal(&self, nested: &Path, args: &[&str]) {
        let entries = checkout_entries(&self.project);
        let ledger = nested.join("tasks/tdd.json");
        let db = nested.join("tasks/jobs.db");
        let ledger_before = fs::read(&ledger).unwrap();
        let db_before = fs::read(&db).unwrap();
        let output = self
            .provider(self.invocation(&self.project, args))
            .output()
            .unwrap();
        refusal(output, 2, SCOPE);
        assert_eq!(checkout_entries(&self.project), entries);
        assert_eq!(fs::read(ledger).unwrap(), ledger_before);
        assert_eq!(fs::read(db).unwrap(), db_before);
        assert!(!self.root.join("tmp/provider-ran").exists());
    }
}

#[test]
fn account_executor_cancel_refuses_nested_checkout_database() {
    let fixture = Fixture::new();
    let nested = fixture.nested_checkout();
    let ordinary = fixture.project.join("sub/tasks/jobs.db");
    fs::create_dir_all(ordinary.parent().unwrap()).unwrap();
    fs::copy(nested.join("tasks/jobs.db"), &ordinary).unwrap();
    success(
        fixture.run(&[
            "--jobs-db=sub/tasks/jobs.db",
            "cancel",
            "--job-id=sample-job",
        ]),
        "[CANCEL] cancel_requested=True for job_id=sample-job",
    );
    assert_eq!(cancel_requested(&ordinary), 1);

    fixture.nested_scope_refusal(
        &nested,
        &[
            "--jobs-db=deps/nested/tasks/jobs.db",
            "cancel",
            "--job-id=sample-job",
        ],
    );
}

#[test]
fn account_executor_background_refuses_nested_checkout_database() {
    let fixture = Fixture::new();
    let nested = fixture.nested_checkout();
    for db_arg in [
        "--jobs-db=deps/nested/tasks/jobs.db",
        "--jobs-db=deps/nested/tasks/new/jobs.db",
    ] {
        let args = [EXECUTE, &["--background", db_arg]].concat();
        fixture.nested_scope_refusal(&nested, &args);
    }
}

#[test]
fn account_executor_execute_refuses_ledger_inside_nested_checkout() {
    let fixture = Fixture::new();
    let nested = fixture.nested_checkout();
    let tasks = fixture.project.join("tasks");
    fs::rename(&tasks, fixture.root.join("original-tasks")).unwrap();
    symlink(nested.join("tasks"), &tasks).unwrap();

    fixture.nested_scope_refusal(&nested, EXECUTE);
    let args = [EXECUTE, &["--background", "--jobs-db=local/jobs.db"]].concat();
    fixture.nested_scope_refusal(&nested, &args);
}

#[test]
fn account_executor_nested_marker_kinds_are_all_refused() {
    let fixture = Fixture::new();
    let nested = fixture.nested_checkout();
    let marker = nested.join(".git");
    let db = nested.join("jobs.db");
    fs::copy(nested.join("tasks/jobs.db"), &db).unwrap();
    let db_before = fs::read(&db).unwrap();
    let args = [
        "--jobs-db=deps/nested/jobs.db",
        "cancel",
        "--job-id=sample-job",
    ];

    fixture.nested_scope_refusal(&nested, &args);
    assert_eq!(fs::read(&db).unwrap(), db_before);
    fs::rename(&marker, fixture.root.join("original-git")).unwrap();
    fs::write(&marker, "gitdir: sample-git-dir\n").unwrap();
    fixture.nested_scope_refusal(&nested, &args);
    assert_eq!(fs::read(&db).unwrap(), db_before);
    fs::remove_file(&marker).unwrap();
    symlink("absent-git-dir", &marker).unwrap();
    fixture.nested_scope_refusal(&nested, &args);
    assert_eq!(fs::read(&db).unwrap(), db_before);
}

#[test]
fn account_executor_mutation_refuses_git_marker_read_error() {
    let fixture = Fixture::new();
    let nested = fixture.nested_checkout();
    let tasks = fixture.project.join("tasks");
    fs::rename(&tasks, fixture.root.join("original-tasks")).unwrap();
    let file = fixture.project.join("regular-file");
    fs::write(&file, "").unwrap();
    symlink(&file, &tasks).unwrap();
    assert_eq!(
        fs::symlink_metadata(file.join(".git")).unwrap_err().kind(),
        std::io::ErrorKind::NotADirectory,
    );

    fixture.nested_scope_refusal(&nested, EXECUTE);
}

#[test]
fn account_executor_background_uses_checked_database_path() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let db = target.join("tasks/jobs.db");
    let seed = fs::read(&db).unwrap();
    let original = fs::read(&ledger).unwrap();
    symlink(target.join("tasks"), fixture.project.join("linked")).unwrap();
    let run = |db_arg| {
        let args = [EXECUTE, &["--background", db_arg]].concat();
        fixture
            .provider(fixture.invocation(&fixture.project, &args))
            .output()
            .unwrap()
    };

    refusal(run("--jobs-db=linked/new/jobs.db"), 2, SCOPE);
    assert!(!target.join("tasks/new").exists());
    assert_eq!(fs::read(&ledger).unwrap(), original);
    assert!(!fixture.root.join("tmp/provider-ran").exists());

    success(
        run("--jobs-db=linked/skipped/../../../project/tasks/checked/jobs.db"),
        "[BACKGROUND] job_id=",
    );
    assert!(!target.join("tasks/skipped").exists());
    assert!(fixture.project.join("tasks/checked/jobs.db").is_file());
    assert_eq!(fs::read(db).unwrap(), seed);
}

#[test]
fn account_executor_mutations_refuse_hard_linked_database() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "target-output");
    let db = fixture.running_job(&target);
    let local = fixture.project.join("tasks/jobs.db");
    fs::remove_file(&local).unwrap();
    fs::hard_link(&db, &local).unwrap();
    let seed = fs::read(&db).unwrap();
    let original = fs::read(&ledger).unwrap();

    let cancel = fixture.run(&["cancel", "--job-id=sample-job"]);
    let args = [EXECUTE, &["--background"]].concat();
    let execute = fixture
        .provider(fixture.invocation(&fixture.project, &args))
        .output()
        .unwrap();
    assert_eq!(
        [cancel.status.code(), execute.status.code()],
        [Some(2), Some(2)],
        "cancel={cancel:?}, execute={execute:?}"
    );
    for output in [cancel, execute] {
        refusal(output, 2, SCOPE);
    }
    assert_eq!(fs::read(db).unwrap(), seed);
    assert_eq!(fs::read(ledger).unwrap(), original);
    assert!(!fixture.root.join("tmp/provider-ran").exists());
}

#[test]
fn account_executor_console_refuses_background_marker() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let seed = fs::read(&ledger).unwrap();
    let hook = fixture.project.join("tools/mir_executor/local.py");
    fixture.stub(&hook);
    let args = [
        &["--account-background-child"][..],
        EXECUTE,
        &["--background"],
    ]
    .concat();
    let actual = fixture.run(&args);
    assert_eq!(actual.status.code(), Some(2), "{actual:?}");
    assert!(actual.stdout.is_empty(), "{actual:?}");
    let stderr = String::from_utf8(actual.stderr).unwrap();
    assert!(stderr.starts_with("usage: "), "{stderr}");
    assert!(
        stderr.ends_with("error: unrecognized arguments: --account-background-child\n"),
        "{stderr}"
    );
    assert_eq!(fs::read(ledger).unwrap(), seed);
    fixture.untouched();
}

#[test]
fn account_executor_background_marker_keeps_legacy_hook_refusal() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let seed = fs::read(&ledger).unwrap();
    let db = fixture.project.join("tasks/jobs.db");
    let jobs = fs::read(&db).unwrap();
    fixture.stub(&fixture.project.join("tools/mir_executor/local.py"));
    let mut query = fixture.direct_query();
    query.args(["--account-executor"]).arg(&fixture.home);
    query.arg("--home-root").arg(&fixture.project);
    query
        .arg("--account-background-child")
        .args(EXECUTE)
        .arg("--background");
    compatibility(fixture.provider(query).output().unwrap(), "execute");
    assert_eq!(fs::read(ledger).unwrap(), seed);
    assert_eq!(fs::read(db).unwrap(), jobs);
    assert!(!fixture.root.join("tmp/provider-ran").exists());
    fixture.untouched();
}

#[test]
fn account_executor_background_marker_refuses_unverified_image() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let seed = fs::read(&ledger).unwrap();
    let copy = fixture.root.join("query-copy");
    // A copy: the subject is another file with the bytes of the verified one.
    fs::copy(fixture.home.join(BIN).join("executor-query"), &copy).unwrap();
    let mut query = fixture.command(copy);
    query.current_dir(&fixture.project);
    query.arg("--account-executor").arg(&fixture.home);
    query.arg("--home-root").arg(&fixture.project);
    query
        .arg("--account-background-child")
        .args(EXECUTE)
        .arg("--background");
    fixture.supply_refusal(fixture.provider(query).output().unwrap());
    assert_eq!(fs::read(ledger).unwrap(), seed);
    assert!(!fixture.root.join("tmp/provider-ran").exists());
}

#[test]
fn account_executor_malformed_mutation_prints_its_usage() {
    let fixture = Fixture::new();
    fixture.stub(&fixture.project.join("tools/mir_executor/local.py"));
    for (args, usage, error) in [
        (
            &["execute", "--timeout"][..],
            "usage: mir executor execute [--change-id ID] ",
            "\nmir executor execute: error: argument --timeout: expected one argument\n",
        ),
        (
            &["cancel", "--job-id=sample-job", "--unknown-option"],
            "usage: mir executor [-h] [--jobs-db PATH]\n",
            "\nmir executor: error: unrecognized arguments: --unknown-option\n",
        ),
    ] {
        let actual = fixture.run(args);
        assert_eq!(actual.status.code(), Some(2), "{actual:?}");
        assert!(actual.stdout.is_empty(), "{actual:?}");
        let stderr = String::from_utf8(actual.stderr).unwrap();
        assert!(stderr.starts_with(usage), "{stderr}");
        assert!(stderr.ends_with(error), "{stderr}");
    }
    fixture.untouched();
}

#[test]
fn account_executor_mutations_refuse_unsupported_streams() {
    let fixture = Fixture::new();
    fixture.seed_execute();
    for (args, action) in [
        (EXECUTE, "execute"),
        (&["cancel", "--job-id=sample-job"][..], "cancel"),
    ] {
        compatibility(
            fixture
                .provider(fixture.invocation(&fixture.project, args))
                .env("PYTHONIOENCODING", "cp437")
                .env("MIR_EXECUTOR_STDOUT_ENCODING", "utf-8")
                .env("MIR_EXECUTOR_STDERR_ENCODING", "utf-8")
                .output()
                .unwrap(),
            action,
        );
    }
    assert!(!fixture.root.join("tmp/provider-ran").exists());
}

#[test]
fn account_executor_execute_never_starts_python() {
    let fixture = Fixture::new();
    fixture.seed_execute();
    fixture.decoys();
    let hook = fixture.project.join("tools/mir_executor/local.py");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let source = "import os\nopen(os.environ['TMPDIR'] + '/child-ran', 'w').close()\n";
    fs::write(&hook, source).unwrap();
    let run = || {
        fixture
            .provider(fixture.invocation(&fixture.project, EXECUTE))
            .env("MIR_EXECUTOR_PYTHON", fixture.project.join("python"))
            .output()
            .unwrap()
    };
    compatibility(run(), "execute");
    compatibility(fixture.run(&["cancel", "--job-id=sample-job"]), "cancel");
    fixture.set_authorization(r#"{"python_local_hooks":false}"#);
    success(run(), "sample output");
    fixture.set_authorization(r#"{"python_local_hooks":"invalid"}"#);
    refusal(
        run(),
        1,
        "[mir_executor] native local policy configuration error: python_local_hooks must be a boolean\n",
    );
    fixture.untouched();
}

#[cfg(target_os = "macos")]
const FIXTURE_LOADER_GUARD: &str = r#"
#ifdef __APPLE__
#include <crt_externs.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <mach-o/fat.h>
#include <mach-o/loader.h>
#include <pthread.h>
#include <spawn.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define FIXTURE_LOADER_KEY "DYLD_INSERT_LIBRARIES"
#define FIXTURE_ENV_SLOTS 512

// A contender inserts two probes. Both constructors must use the same saved
// value even when the first constructor has already emptied the environment.
struct fixture_loader_state {
    char *entry;
    pthread_key_t delegate;
};
__attribute__((visibility("default")))
struct fixture_loader_state mir_test_fixture_loader_state;
static struct fixture_loader_state *fixture_loader;
static char fixture_loader_root[PATH_MAX];
static const char *fixture_loader_audit_path;

__attribute__((constructor))
static void fixture_loader_init(void) {
    Dl_info info;
    char *separator = NULL;
    if (dladdr((const void *)fixture_loader_init, &info) &&
        realpath(info.dli_fname, fixture_loader_root))
        separator = strrchr(fixture_loader_root, '/');
    if (separator) *separator = '\0';
    else fixture_loader_root[0] = '\0';

    const char *audit = getenv("FIXTURE_LOADER_AUDIT");
    if (audit && *audit) fixture_loader_audit_path = strdup(audit);

    fixture_loader = dlsym(RTLD_DEFAULT, "mir_test_fixture_loader_state");
    if (!fixture_loader) abort();
    const char *value = getenv(FIXTURE_LOADER_KEY);
    if (!fixture_loader->entry && value && *value) {
        size_t size = sizeof(FIXTURE_LOADER_KEY "=") + strlen(value);
        fixture_loader->entry = malloc(size);
        if (!fixture_loader->entry || pthread_key_create(&fixture_loader->delegate, NULL))
            abort();
        strlcpy(fixture_loader->entry, FIXTURE_LOADER_KEY "=", size);
        strlcat(fixture_loader->entry, value, size);
    }
    if (value && setenv(FIXTURE_LOADER_KEY, "", 1)) abort();
}

static int fixture_loader_allowed(const char *target) {
    char path[PATH_MAX];
    size_t root_len = strlen(fixture_loader_root);
    if (!root_len || !strchr(target, '/') || !realpath(target, path) ||
        strncmp(path, fixture_loader_root, root_len) || path[root_len] != '/')
        return 0;

    int fd = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0) return 0;
    struct stat metadata;
    uint32_t magic = 0;
    int regular = !fstat(fd, &metadata) && S_ISREG(metadata.st_mode) &&
        read(fd, &magic, sizeof(magic)) == sizeof(magic);
    close(fd);
    return regular && (magic == MH_MAGIC || magic == MH_CIGAM ||
        magic == MH_MAGIC_64 || magic == MH_CIGAM_64 ||
        magic == FAT_MAGIC || magic == FAT_CIGAM ||
        magic == FAT_MAGIC_64 || magic == FAT_CIGAM_64);
}

static int fixture_loader_entry(const char *entry) {
    return !strncmp(entry, FIXTURE_LOADER_KEY "=", sizeof(FIXTURE_LOADER_KEY));
}

static char *const *fixture_loader_env(const char *target, char *const envp[],
                                      char *copy[FIXTURE_ENV_SLOTS]) {
    if (!fixture_loader || !fixture_loader->entry || !envp || !target ||
        pthread_getspecific(fixture_loader->delegate))
        return envp;
    int found = 0;
    size_t count = 0;
    for (; count < FIXTURE_ENV_SLOTS && envp[count]; count++) {
        copy[count] = envp[count];
        if (fixture_loader_entry(envp[count])) {
            copy[count] = fixture_loader->entry;
            found = 1;
        }
    }
    if (!found || count == FIXTURE_ENV_SLOTS || !fixture_loader_allowed(target))
        return envp;
    copy[count] = NULL;
    return copy;
}

static void fixture_loader_audit(const char *entry, const char *target, char *const envp[]) {
    if (!fixture_loader_audit_path) return;
    int nonempty = 0;
    for (size_t i = 0; envp && envp[i]; i++) {
        if (fixture_loader_entry(envp[i]) && envp[i][sizeof(FIXTURE_LOADER_KEY)]) {
            nonempty = 1;
            break;
        }
    }
    char line[PATH_MAX + 64];
    strlcpy(line, entry, sizeof(line));
    strlcat(line, nonempty ? "\t1\t" : "\t0\t", sizeof(line));
    strlcat(line, target ? target : "(null)", sizeof(line) - 1);
    strlcat(line, "\n", sizeof(line));
    int fd = open(fixture_loader_audit_path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    if (fd >= 0) {
        (void)write(fd, line, strlen(line));
        close(fd);
    }
}

// Darwin's search helpers can call another interposed entry point with a
// resolved path. Keep the first decision when the helper searches or falls
// back to a shell. Darwin's pthread-specific slots do not allocate here.
static int fixture_loader_begin_delegate(void) {
    if (!fixture_loader || !fixture_loader->entry ||
        pthread_getspecific(fixture_loader->delegate))
        return 0;
    if (pthread_setspecific(fixture_loader->delegate, fixture_loader)) _exit(125);
    return 1;
}

static int fixture_loader_end_delegate(int active, int result) {
    int saved = errno;
    if (active && pthread_setspecific(fixture_loader->delegate, NULL)) _exit(125);
    errno = saved;
    return result;
}

static char *const *fixture_loader_prepare(const char *entry, const char *target,
                                          char *const envp[], char *copy[FIXTURE_ENV_SLOTS]) {
    int saved = errno;
    char *const *child = fixture_loader_env(target, envp, copy);
    fixture_loader_audit(entry, target, child);
    errno = saved;
    return child;
}

static int fixture_loader_spawn(pid_t *pid, const char *target,
        const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *attr,
        char *const argv[], char *const envp[]) {
    char *copy[FIXTURE_ENV_SLOTS];
    char *const *child = fixture_loader_prepare("posix_spawn", target, envp, copy);
#ifdef FIXTURE_OBSERVE_SPAWN
    return FIXTURE_OBSERVE_SPAWN(pid, target, actions, attr, argv, child);
#else
    return posix_spawn(pid, target, actions, attr, argv, child);
#endif
}

static int fixture_loader_spawnp(pid_t *pid, const char *target,
        const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *attr,
        char *const argv[], char *const envp[]) {
    char *copy[FIXTURE_ENV_SLOTS];
    char *const *child = fixture_loader_prepare("posix_spawnp", target, envp, copy);
    if (child != envp) return posix_spawn(pid, target, actions, attr, argv, child);
    int active = fixture_loader_begin_delegate();
    return fixture_loader_end_delegate(active, posix_spawnp(pid, target, actions, attr, argv, child));
}

static int fixture_loader_execve(const char *target, char *const argv[], char *const envp[]) {
#ifdef FIXTURE_REFUSE_EXEC
    fixture_loader_audit("execve", target, NULL);
    return FIXTURE_REFUSE_EXEC();
#else
    char *copy[FIXTURE_ENV_SLOTS];
    return execve(target, argv, fixture_loader_prepare("execve", target, envp, copy));
#endif
}

static int fixture_loader_execv(const char *target, char *const argv[]) {
#ifdef FIXTURE_REFUSE_EXEC
    fixture_loader_audit("execv", target, NULL);
    return FIXTURE_REFUSE_EXEC();
#else
    char *copy[FIXTURE_ENV_SLOTS];
    return execve(target, argv, fixture_loader_prepare("execv", target, *_NSGetEnviron(), copy));
#endif
}

static int fixture_loader_execvp(const char *target, char *const argv[]) {
#ifdef FIXTURE_REFUSE_EXEC
    fixture_loader_audit("execvp", target, NULL);
    return FIXTURE_REFUSE_EXEC();
#else
    char *copy[FIXTURE_ENV_SLOTS];
    char **envp = *_NSGetEnviron();
    char *const *child = fixture_loader_prepare("execvp", target, envp, copy);
    if (child != envp) return execve(target, argv, child);
    int active = fixture_loader_begin_delegate();
    return fixture_loader_end_delegate(active, execvp(target, argv));
#endif
}

static int fixture_loader_execvP(const char *target, const char *search, char *const argv[]) {
#ifdef FIXTURE_REFUSE_EXEC
    (void)search;
    fixture_loader_audit("execvP", target, NULL);
    return FIXTURE_REFUSE_EXEC();
#else
    char *copy[FIXTURE_ENV_SLOTS];
    char **envp = *_NSGetEnviron();
    char *const *child = fixture_loader_prepare("execvP", target, envp, copy);
    if (child != envp) return execve(target, argv, child);
    int active = fixture_loader_begin_delegate();
    return fixture_loader_end_delegate(active, execvP(target, search, argv));
#endif
}

__attribute__((used, section("__DATA,__interpose")))
static const void *const fixture_loader_hooks[][2] = {
    {fixture_loader_spawn, posix_spawn}, {fixture_loader_spawnp, posix_spawnp},
    {fixture_loader_execve, execve}, {fixture_loader_execvp, execvp},
    {fixture_loader_execv, execv}, {fixture_loader_execvP, execvP},
};
#endif
"#;

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn build_query_probe(fixture: &Fixture, source: &str) -> PathBuf {
    build_named_query_probe(fixture, source, "query-probe")
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn build_named_query_probe(fixture: &Fixture, source: &str, name: &str) -> PathBuf {
    let probe = fixture.root.join(format!("{name}.c"));
    let library = fixture.root.join(format!("{name}.so"));
    #[cfg(target_os = "macos")]
    let source = format!("{source}\n{FIXTURE_LOADER_GUARD}");
    fs::write(&probe, source).unwrap();
    let mut compiler = fixture.command("/usr/bin/cc");
    if cfg!(target_os = "macos") {
        compiler.arg("-dynamiclib");
    } else {
        compiler.args(["-shared", "-fPIC"]);
        if name != "exec-probe" {
            compiler.arg("-ldl");
        }
    }
    let compiled = compiler
        .arg(probe)
        .arg("-o")
        .arg(&library)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    library
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn query_probe_variable() -> &'static str {
    if cfg!(target_os = "macos") {
        "DYLD_INSERT_LIBRARIES"
    } else {
        "LD_PRELOAD"
    }
}

#[cfg(target_os = "macos")]
fn fixture_mach_o(root: &Path, program: &Path) -> bool {
    use std::io::Read;

    if !program.as_os_str().as_encoded_bytes().contains(&b'/') {
        return false;
    }
    let Ok(path) = program.canonicalize() else {
        return false;
    };
    if !path.starts_with(root) || !path.is_file() {
        return false;
    }
    let mut magic = [0; 4];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok()
        && matches!(
            u32::from_be_bytes(magic),
            0xfeedface
                | 0xcefaedfe
                | 0xfeedfacf
                | 0xcffaedfe
                | 0xcafebabe
                | 0xbebafeca
                | 0xcafebabf
                | 0xbfbafeca
        )
}

#[cfg(target_os = "macos")]
#[test]
fn account_executor_sets_loader_only_for_fixture_mach_o() {
    let fixture = Fixture::new();
    let mir = fixture.home.join(BIN).join("mir");
    let linked_git = fixture.root.join("path/git");
    let library = fixture.root.join("account-home.so");
    symlink("/usr/bin/git", &linked_git).unwrap();
    for (target, expected) in [
        (Path::new("/usr/bin/git"), false),
        (Path::new("/usr/bin/cc"), false),
        (Path::new("git"), false),
        (linked_git.as_path(), false),
        (fixture.root.join("path/codex").as_path(), false),
        (mir.as_path(), true),
    ] {
        let command = fixture.command(target);
        assert_eq!(
            command
                .get_envs()
                .find_map(|(key, value)| (key == query_probe_variable())
                    .then_some(value)
                    .flatten()),
            expected.then_some(library.as_os_str()),
            "{target:?}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn account_executor_fixture_loader_rejects_missing_library() {
    use std::os::unix::process::ExitStatusExt;

    let fixture = Fixture::new();
    let mut command = fixture.invocation(&fixture.project, STATUS);
    success(command.output().unwrap(), "sample-job");
    let missing = fixture.root.join("missing-probe.so");
    fixture.set_query_probe(&mut command, missing);
    let bad = command.output().unwrap();
    assert_eq!(bad.status.signal(), Some(libc::SIGABRT), "{bad:?}");
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("missing-probe.so"),
        "{bad:?}"
    );
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[test]
fn account_executor_background_reverifies_supply_at_child_start() {
    let fixture = Fixture::new();
    let ledger = fixture.seed_execute();
    let seed = fs::read(&ledger).unwrap();
    let db = fixture.project.join("tasks/jobs.db");
    let jobs = fs::read(&db).unwrap();
    let receipt = fixture.home.join("active.json");
    let moved = fixture.home.join("child-started.json");
    let library = build_query_probe(
        &fixture,
        r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef __APPLE__
#include <crt_externs.h>
#endif

__attribute__((constructor))
#ifdef __APPLE__
static void child_started(void) {
    int argc = *_NSGetArgc();
    char **argv = *_NSGetArgv();
#else
static void child_started(int argc, char **argv) {
#endif
    if (argc > 5 && !strcmp(argv[5], "--account-background-child")) {
        const char *receipt = getenv("FIXTURE_RECEIPT");
        const char *moved = getenv("FIXTURE_MOVED");
        if (receipt && moved)
            rename(receipt, moved);
    }
}
"#,
    );
    let args = [EXECUTE, &["--background"]].concat();
    let mut command = fixture.provider(fixture.invocation(&fixture.project, &args));
    fixture.set_query_probe(&mut command, library);
    let output = command
        .env("FIXTURE_RECEIPT", &receipt)
        .env("FIXTURE_MOVED", &moved)
        .output()
        .unwrap();
    assert!(moved.is_file(), "probe must run at child start: {output:?}");
    assert!(!receipt.exists());
    fixture.supply_refusal(output);
    assert_eq!(fs::read(ledger).unwrap(), seed);
    assert_eq!(fs::read(db).unwrap(), jobs);
    assert!(!fixture.root.join("tmp/provider-ran").exists());
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[test]
fn account_executor_execute_ignores_late_python_hook() {
    let fixture = Fixture::new();
    fixture.seed_execute();
    fixture.decoys();
    let hook = fixture.project.join("tools/mir_executor/local.py");
    let pending = hook.with_extension("pending");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &pending,
        "import os\nopen(os.environ['TMPDIR'] + '/child-ran', 'w').close()\n",
    )
    .unwrap();
    let library = build_query_probe(
        &fixture,
        r#"
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

static int after_probe(const char *path, int result) {
    int saved = errno;
    const char *hook = getenv("FIXTURE_HOOK");
    if (result == -1 && saved == ENOENT && hook && !strcmp(hook, path))
        rename(getenv("FIXTURE_PENDING"), hook);
    errno = saved;
    return result;
}

#ifdef __APPLE__
static int probe_stat(const char *path, struct stat *buf) {
    return after_probe(path, stat(path, buf));
}
__attribute__((used, section("__DATA,__interpose")))
static const struct { const void *replacement; const void *original; } hooks[] = {
    {probe_stat, stat},
};
#else
int statx(int dirfd, const char *path, int flags, unsigned mask, struct statx *buf) {
    int (*next)(int, const char *, int, unsigned, struct statx *) = dlsym(RTLD_NEXT, "statx");
    return after_probe(path, next(dirfd, path, flags, mask, buf));
}
int stat64(const char *path, struct stat64 *buf) {
    int (*next)(const char *, struct stat64 *) = dlsym(RTLD_NEXT, "stat64");
    return after_probe(path, next(path, buf));
}
#endif
"#,
    );

    // The probe has to reach the child processes of the entry. Where the loader also keeps the injection for
    // the system git and that git cannot start with it, the run would fail for a reason outside this test.
    // On macOS the harness never sets the variable for a system executable, so the check passes there.
    let mut git = fixture.command("/usr/bin/git");
    fixture.set_query_probe(&mut git, &library);
    let git_starts = git
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if !git_starts {
        eprintln!("skipped: the system git does not start with the probe injected on this host");
        return;
    }
    let mut command = fixture.provider(fixture.invocation(&fixture.project, EXECUTE));
    fixture.set_query_probe(&mut command, library);
    let actual = command
        .env("FIXTURE_HOOK", &hook)
        .env("FIXTURE_PENDING", pending)
        .output()
        .unwrap();
    assert!(hook.is_file(), "the probe must install the late hook");
    success(actual, "sample output");
    fixture.untouched();
}

#[test]
fn account_executor_refuses_unsupported_facade_forms() {
    // Resolve the staged finalizer from the normal library build while exercising the public refusals.
    let _finalizer = handoff_packet::executor_worktree::finalize_account_dispatch;
    let fixture = Fixture::new();
    fixture.decoys();
    for (args, action) in [
        (&["resume"][..], "resume"),
        (
            &["resume", "--job-id=sample-job", "--background"][..],
            "resume",
        ),
    ] {
        compatibility(fixture.run(args), action);
    }
    for encoding in ["cp437", "utf-8:custom_error"] {
        compatibility(
            fixture
                .invocation(&fixture.project, STATUS)
                .env("PYTHONIOENCODING", encoding)
                .output()
                .unwrap(),
            "status",
        );
    }
    let hook = fixture.project.join("tools/mir_executor/local.py");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        hook,
        "import os\nopen(os.environ['TMPDIR'] + '/child-ran', 'w').close()\n",
    )
    .unwrap();
    compatibility(fixture.run(STATUS), "status");
    fixture.untouched();
    fs::create_dir(fixture.project.join("config")).unwrap();
    let config = fixture.project.join("config/mir-executor.local.json");
    fs::write(&config, r#"{"python_local_hooks":false}"#).unwrap();
    success(fixture.run(STATUS), "sample-job");
    fs::write(&config, r#"{"python_local_hooks":"invalid"}"#).unwrap();
    refusal(
        fixture.run(STATUS),
        1,
        "[mir_executor] native local policy configuration error: python_local_hooks must be a boolean\n",
    );
}

#[test]
fn account_executor_status_refuses_codec_hidden_by_native_overrides() {
    let fixture = Fixture::new();
    for (args, action) in [
        (STATUS, "status"),
        (&["result", "--job-id=sample-job"][..], "result"),
        (&["list-jobs"][..], "list-jobs"),
    ] {
        compatibility(
            fixture
                .invocation(&fixture.project, args)
                .env("PYTHONIOENCODING", "cp437")
                .env("MIR_EXECUTOR_STDOUT_ENCODING", "utf-8")
                .env("MIR_EXECUTOR_STDERR_ENCODING", "utf-8")
                .output()
                .unwrap(),
            action,
        );
    }
    compatibility(
        fixture
            .invocation(&fixture.project, STATUS)
            .env("PYTHONIOENCODING", "utf-8:namereplace")
            .env("MIR_EXECUTOR_STDOUT_ERRORS", "strict")
            .output()
            .unwrap(),
        "status",
    );
}

#[test]
fn account_executor_policy_refuses_non_utf8_stream() {
    let fixture = Fixture::new();
    let args = ["policy-resolve", "--category=unit"];
    for encoding in ["latin-1", "utf-8:namereplace"] {
        compatibility(
            fixture
                .invocation(&fixture.project, &args)
                .env("PYTHONIOENCODING", encoding)
                .output()
                .unwrap(),
            "policy-resolve",
        );
    }
    success(
        fixture
            .invocation(&fixture.project, &args)
            .env("PYTHONIOENCODING", "utf_8")
            .env("MIR_EXECUTOR_STDOUT_ENCODING", "cp437")
            .output()
            .unwrap(),
        r#""model": null"#,
    );
}

#[test]
fn account_executor_unknown_action() {
    let fixture = Fixture::new();
    for args in [&[][..], &["unknown"][..], &["--jobs-db", "status"][..]] {
        refusal(
            fixture.run(args),
            2,
            "mir executor: expected a supported executor subcommand\n",
        );
    }
}

#[test]
fn account_executor_non_account_control() {
    let fixture = Fixture::new();
    let console = fixture.root.join("mir");
    shared_program::link(env!("CARGO_BIN_EXE_mir"), &console);
    refusal(
        fixture
            .command(console)
            .current_dir(&fixture.project)
            .arg("executor")
            .args(STATUS)
            .output()
            .unwrap(),
        127,
        "mir: account executor unavailable; sync Mir capabilities for this account\n",
    );
}

#[test]
fn account_shaped_link_to_non_account_console_is_refused_like_the_console() {
    let fixture = Fixture::new();
    let console = fixture.root.join("mir");
    shared_program::link(env!("CARGO_BIN_EXE_mir"), &console);
    let alias = fixture.root.join("alternate").join(BIN).join("mir");
    fs::create_dir_all(alias.parent().unwrap()).unwrap();
    symlink(&console, &alias).unwrap();
    let capture = |path| {
        fixture
            .command(path)
            .current_dir(&fixture.project)
            .arg("executor")
            .args(STATUS)
            .output()
            .unwrap()
    };
    let expected = capture(console);
    let actual = capture(alias);
    assert_eq!(actual.status, expected.status);
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
    refusal(
        expected,
        127,
        "mir: account executor unavailable; sync Mir capabilities for this account\n",
    );
}

const SWEEP_RUNNING: &str = "11111111111111111111111111111111";
const SWEEP_EXPIRED: &str = "22222222222222222222222222222222";
const SWEEP_FRESH: &str = "33333333333333333333333333333333";
const SWEEP_TREE: &str = "44444444444444444444444444444444";
const SWEEP_FOREIGN: &str = "55555555555555555555555555555555";

impl Fixture {
    fn sweep_query(&self, args: &[&str]) -> Command {
        let mut command = self.direct_query();
        command
            .arg("--account-executor")
            .arg(&self.home)
            .arg("--home-root")
            .arg(&self.project)
            .args(args);
        command
    }

    fn sweep_git(&self, args: &[&str]) {
        let output = self
            .command("/usr/bin/git")
            .current_dir(&self.project)
            .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn sweep_commit(&self) {
        self.sweep_git(&[
            "-c",
            "user.name=Sample",
            "-c",
            "user.email=sample@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture",
        ]);
    }

    fn sweep_worktree(&self, path: &Path, id: &str) {
        self.sweep_git(&[
            "worktree",
            "add",
            "-qb",
            &format!("mir-dispatch/{id}"),
            path.to_str().unwrap(),
        ]);
    }

    fn sweep_artifact(&self, id: &str) -> PathBuf {
        let path = self.project.join("tasks/dispatch").join(id);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("sample.txt"), "artifact").unwrap();
        path
    }

    fn sweep_job(&self, id: &str, root: &Path, status: &str, completed: Option<&str>) {
        let db = JobRegistry::open(&self.project.join("tasks/jobs.db")).unwrap();
        db.connection()
            .execute(
                "INSERT INTO jobs (job_id,change_id,category,repo_root,codex_args,timeout_seconds,status,started_at,completed_at) VALUES (?,'sample-change','unit',?,'[]',1,?,'2000-01-01T00:00:00Z',?)",
                rusqlite::params![id, root.to_str().unwrap(), status, completed],
            )
            .unwrap();
    }
}

fn sweep_snapshot(root: &Path) -> Vec<(PathBuf, u32, Vec<u8>, Option<std::time::SystemTime>)> {
    checkout_entries(root)
        .into_iter()
        .map(|path| {
            let metadata = fs::symlink_metadata(&path).unwrap();
            let bytes = if metadata.is_file() {
                fs::read(&path).unwrap()
            } else if metadata.is_symlink() {
                fs::read_link(&path)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec()
            } else {
                vec![]
            };
            let git_mtime = (metadata.is_file()
                && path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .any(|part| part.as_os_str() == ".git"))
            .then(|| metadata.modified().unwrap());
            (path, metadata.permissions().mode(), bytes, git_mtime)
        })
        .collect()
}

fn split_sweep_index(fixture: &Fixture, tree: &Path, git_dir: &Path) {
    fixture.sweep_git(&[
        "-C",
        tree.to_str().unwrap(),
        "update-index",
        "--split-index",
    ]);
    let shared: Vec<_> = fs::read_dir(git_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .as_encoded_bytes()
                .starts_with(b"sharedindex.")
        })
        .collect();
    assert_eq!(shared.len(), 1);
    fs::File::open(&shared[0])
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800))
        .unwrap();
}

fn sweep_report(output: Output) -> Value {
    serde_json::from_str(&success(output, "\"terminal_artifacts\"")).unwrap()
}

#[test]
fn account_sweep_preview_parity() {
    let fixture = Fixture::new();
    fixture.sweep_commit();
    let tree = fixture
        .project
        .join(".mir/dispatch-worktrees")
        .join(SWEEP_TREE);
    fixture.sweep_worktree(&tree, SWEEP_TREE);
    fixture.sweep_job(SWEEP_RUNNING, &fixture.project, "running", None);
    fixture.sweep_job(
        SWEEP_EXPIRED,
        &fixture.project,
        "completed",
        Some("2000-01-01"),
    );
    fixture.sweep_job(SWEEP_FRESH, &fixture.project, "failed", Some("9999-01-01"));
    fixture.sweep_artifact(SWEEP_EXPIRED);
    fixture.sweep_artifact(SWEEP_FRESH);
    fixture.set_authorization(r#"{"artifact_retention_days":7}"#);
    let mut pinned = fixture.pinned(&["sweep"]);
    let db = fixture.project.join("tasks/jobs.db");
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
    let seed = fs::read(&db).unwrap();
    let before = sweep_snapshot(&fixture.project);
    let expected = pinned.output().unwrap();
    let actual = sweep_observed(&fixture, &["sweep"], None, Some(&db));
    assert_eq!(actual.status, expected.status, "{actual:?} vs {expected:?}");
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(actual.stderr, expected.stderr);
    let report = sweep_report(actual);
    assert_eq!(report["stale_jobs"], json!([SWEEP_RUNNING]));
    assert_eq!(report["reaped_jobs"], json!([]));
    assert_eq!(report["removable_worktrees"], json!([tree]));
    assert_eq!(report["terminal_artifacts"]["retention_days"], 7);
    assert_eq!(
        report["terminal_artifacts"]["expired"],
        json!([SWEEP_EXPIRED])
    );
    assert_eq!(sweep_report(fixture.run(&["sweep"])), report);
    let below = fixture.project.join("tasks");
    assert_eq!(
        sweep_report(
            fixture
                .invocation(&below, &["--jobs-db=jobs.db", "sweep", "--repo-root", ".."])
                .output()
                .unwrap()
        ),
        report
    );
    assert_eq!(fs::read(&db).unwrap(), seed);
    assert_eq!(sweep_snapshot(&fixture.project), before);

    // A readable pre-metadata schema stays byte-identical, and a missing ledger
    // produces no job or artifact entries.
    let old = fixture.project.join("tasks/old.db");
    let connection = rusqlite::Connection::open(&old).unwrap();
    connection.execute_batch(
        "CREATE TABLE jobs(job_id TEXT, repo_root TEXT, status TEXT, started_at TEXT, completed_at TEXT, timeout_seconds INTEGER);"
    ).unwrap();
    connection
        .execute(
            "INSERT INTO jobs VALUES (?1,?2,'running','2000-01-01',NULL,1)",
            rusqlite::params![SWEEP_RUNNING, fixture.project.to_str().unwrap()],
        )
        .unwrap();
    drop(connection);
    let wal = fixture.project.join("tasks/wal ?#.db");
    fs::copy(&old, &wal).unwrap();
    let connection = rusqlite::Connection::open(&wal).unwrap();
    let journal: String = connection
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal, "wal");
    drop(connection);
    let before = sweep_snapshot(&fixture.project);
    let wal_report = sweep_report(fixture.run(&["--jobs-db=tasks/wal ?#.db", "sweep"]));
    assert_eq!(wal_report["stale_jobs"], json!([SWEEP_RUNNING]));
    let old_report = sweep_report(fixture.run(&["--jobs-db=tasks/old.db", "sweep"]));
    assert_eq!(old_report["stale_jobs"], json!([SWEEP_RUNNING]));
    let missing = sweep_report(fixture.run(&["--jobs-db=new/absent.db", "sweep"]));
    assert_eq!(missing["stale_jobs"], json!([]));
    assert_eq!(missing["terminal_artifacts"]["expired"], json!([]));
    assert_eq!(sweep_snapshot(&fixture.project), before);
}

#[test]
fn account_sweep_excludes_split_worktree_index_without_touching_git_metadata() {
    let fixture = Fixture::new();
    fixture.sweep_commit();
    let tree = fixture
        .project
        .join(".mir/dispatch-worktrees")
        .join(SWEEP_TREE);
    fixture.sweep_worktree(&tree, SWEEP_TREE);
    assert_eq!(
        sweep_report(fixture.run(&["sweep"]))["removable_worktrees"],
        json!([tree])
    );
    let registration = fixture.project.join(".git/worktrees").join(SWEEP_TREE);
    split_sweep_index(&fixture, &tree, &registration);
    let before = sweep_snapshot(&fixture.project);
    let output = fixture.run(&["sweep"]);
    assert!(
        sweep_snapshot(&fixture.project) == before,
        "Git metadata changed"
    );
    assert_eq!(sweep_report(output)["orphan_worktrees"], json!([]));
}

#[test]
fn account_sweep_refuses_split_root_index_without_touching_git_metadata() {
    let fixture = Fixture::new();
    fixture.sweep_commit();
    split_sweep_index(&fixture, &fixture.project, &fixture.project.join(".git"));
    let before = sweep_snapshot(&fixture.project);
    let output = fixture.run(&["sweep"]);
    assert!(
        sweep_snapshot(&fixture.project) == before,
        "Git metadata changed"
    );
    refusal(output, 2, SCOPE);
}

#[test]
fn account_sweep_preview_fences_git_and_db() {
    let fixture = Fixture::new();
    fixture.sweep_commit();
    let target = fixture.root.join("target");
    fixture.checkout(&target, "foreign");
    fixture.sweep_job(SWEEP_FOREIGN, &target, "running", None);
    fixture.sweep_job(SWEEP_EXPIRED, &target, "completed", Some("2000-01-01"));
    fixture.sweep_artifact(SWEEP_EXPIRED);

    let external = target.join("trees").join(SWEEP_FOREIGN);
    fs::create_dir(external.parent().unwrap()).unwrap();
    fixture.sweep_worktree(&external, SWEEP_FOREIGN);
    let reserved = fixture.project.join(".mir/dispatch-worktrees");
    let nested = reserved.join(SWEEP_TREE);
    fixture.sweep_worktree(&nested, SWEEP_TREE);
    fixture.checkout(&nested.join("nested"), "nested");
    let before = sweep_snapshot(&target);

    let args = ["sweep"];
    let report = sweep_report(sweep_observed(&fixture, &args, Some(&target), None));
    assert_eq!(report["stale_jobs"], json!([]));
    assert_eq!(report["orphan_worktrees"], json!([]));
    assert_eq!(report["terminal_artifacts"]["expired"], json!([]));

    let moved = fixture.root.join("moved");
    fs::rename(&reserved, &moved).unwrap();
    symlink(&moved, &reserved).unwrap();
    fs::remove_dir_all(moved.join(SWEEP_TREE).join("nested")).unwrap();
    assert_eq!(
        sweep_report(fixture.run(&args))["orphan_worktrees"],
        json!([])
    );
    fs::remove_file(&reserved).unwrap();
    fs::rename(moved, &reserved).unwrap();

    // The Git child must ignore caller redirection and project config.
    fixture.stub(&fixture.root.join("path/git"));
    let redirected = fixture
        .sweep_query(&args)
        .env("GIT_DIR", target.join(".git"))
        .env("GIT_WORK_TREE", &target)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_0", fixture.root.join("path/git"))
        .output()
        .unwrap();
    assert_eq!(
        sweep_report(redirected)["removable_worktrees"],
        json!([nested])
    );
    fixture.untouched();
    let config = fixture.project.join(".git/config");
    let original = fs::read_to_string(&config).unwrap();
    let marker = fixture.root.join("git-config-ran");
    let command = fixture.root.join("config-hook");
    fs::write(&command, format!("#!/bin/sh\n: > '{}'\n", marker.display())).unwrap();
    fs::set_permissions(&command, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        &config,
        format!("{original}\n[core]\n\tfsmonitor = {}\n", command.display()),
    )
    .unwrap();
    refusal(fixture.run(&args), 2, SCOPE);
    assert!(!marker.exists());
    fs::write(config, original).unwrap();

    for root in ["--repo-root=../target", "--repo-root=../missing"] {
        refusal(fixture.run(&["sweep", root]), 2, SCOPE);
        fixture.set_authorization(AUTHORIZATION);
        refusal(fixture.run(&["sweep", root]), 2, SCOPE);
    }
    let nested_db = fixture.project.join("deps/nested");
    fixture.checkout(&nested_db, "nested");
    symlink(target.join("tasks"), fixture.project.join("outside-db")).unwrap();
    let db = fixture.project.join("tasks/jobs.db");
    fs::hard_link(&db, fixture.root.join("hardlink")).unwrap();
    for db_arg in [
        "--jobs-db=deps/nested/tasks/jobs.db",
        "--jobs-db=outside-db/jobs.db",
        "--jobs-db=tasks/jobs.db",
    ] {
        refusal(fixture.run(&[db_arg, "sweep"]), 2, SCOPE);
    }
    assert_eq!(sweep_snapshot(&target), before);
}

#[test]
fn account_sweep_checks_supply_before_scope() {
    let fixture = Fixture::new();
    let other = fixture.root.join("other");
    fixture.checkout(&other, "foreign");
    fs::remove_file(fixture.home.join("active.json")).unwrap();
    for (cwd, args) in [
        (&fixture.project, &["sweep", "--apply"][..]),
        (&fixture.project, &["sweep", "--repo-root=../other"][..]),
        (&other, &["sweep", "--apply", "--repo-root=../other"][..]),
        (&other, &["sweep", "--unknown"][..]),
    ] {
        fixture.supply_refusal(fixture.sweep_query(args).current_dir(cwd).output().unwrap());
    }
}

#[test]
fn account_sweep_apply_stays_refused() {
    let fixture = Fixture::new();
    fixture.sweep_job(
        SWEEP_EXPIRED,
        &fixture.project,
        "completed",
        Some("2000-01-01"),
    );
    fixture.sweep_artifact(SWEEP_EXPIRED);
    let before = sweep_snapshot(&fixture.project);
    for args in [
        &["sweep", "--apply"][..],
        &["--jobs-db=missing/jobs.db", "sweep", "--apply"][..],
        &["sweep", "--apply", "--repo-root=../outside"][..],
        &["sweep", "--app"][..],
        &["sweep", "--help"][..],
    ] {
        compatibility(fixture.sweep_query(args).output().unwrap(), "sweep");
    }
    assert_eq!(sweep_snapshot(&fixture.project), before);
}

#[test]
fn account_sweep_never_starts_python() {
    let fixture = Fixture::new();
    fixture.decoys();
    let hooks = fixture.project.join("tools/mir_executor");
    fs::create_dir_all(&hooks).unwrap();
    fixture.stub(&hooks.join("local.py"));
    fixture.stub(&hooks.join("local_bridge.py"));
    let run = || {
        fixture
            .sweep_query(&["sweep"])
            .env("MIR_EXECUTOR_PYTHON", fixture.project.join("python"))
            .output()
            .unwrap()
    };
    let with_hooks = run();
    fixture.untouched();
    compatibility(with_hooks, "sweep");
    fixture.set_authorization(r#"{"python_local_hooks":false}"#);
    sweep_report(run());
    for encoding in ["cp437", "latin-1", "utf-8:namereplace"] {
        compatibility(
            fixture
                .sweep_query(&["sweep"])
                .env("PYTHONIOENCODING", encoding)
                .output()
                .unwrap(),
            "sweep",
        );
    }
    fixture.untouched();
}

fn sweep_observed(
    fixture: &Fixture,
    args: &[&str],
    foreign: Option<&Path>,
    db: Option<&Path>,
) -> Output {
    sweep_observed_with(fixture, fixture.sweep_query(args), foreign, db)
}

fn sweep_observed_with(
    fixture: &Fixture,
    mut command: Command,
    foreign: Option<&Path>,
    db: Option<&Path>,
) -> Output {
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    {
        let library = build_query_probe(
            fixture,
            r#"
#define _GNU_SOURCE
#include <dirent.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void record(const char *name) {
    const char *tmp = getenv("TMPDIR");
    if (!tmp) return;
    char path[4096];
    if (snprintf(path, sizeof(path), "%s/%s", tmp, name) >= (int)sizeof(path)) return;
    FILE *file = fopen(path, "w");
    if (file) fclose(file);
}
static void foreign_access(const char *path) {
    const char *foreign = getenv("FIXTURE_FOREIGN");
    if (!foreign || !path) return;
    size_t len = strlen(foreign);
    if (!strncmp(path, foreign, len) && (path[len] == 0 || path[len] == '/'))
        record("foreign-access");
}
static void spawning(const char *program, char *const argv[]) {
    if (!argv) return;
    if (!strcmp(program, "/usr/bin/git") && getenv("FIXTURE_TRACE_GIT")) {
        char path[4096];
        const char *tmp = getenv("TMPDIR");
        if (tmp && snprintf(path, sizeof(path), "%s/git-argv", tmp) < (int)sizeof(path)) {
            FILE *file = fopen(path, "a");
            if (file) {
                for (char *const *arg = argv; *arg; arg++)
                    fprintf(file, "%s%s", arg == argv ? "" : "\t", *arg);
                fputc('\n', file);
                fclose(file);
            }
        }
    }
    const char *head = getenv("FIXTURE_DROP_HEAD");
    for (char *const *arg = argv; *arg; arg++) {
        foreign_access(*arg);
        if (head && !strcmp(*arg, "rev-parse") && !unlink(head))
            record("git-head-dropped");
    }
}
static int delay_git(char *const argv[]) {
    if (getenv("FIXTURE_DELAY_GIT") && argv)
        for (char *const *arg = argv; *arg; arg++)
            if (!strcmp(*arg, "rev-parse")) return 1;
    return 0;
}
static void record_pid(pid_t pid) {
    const char *tmp = getenv("TMPDIR");
    if (!tmp) return;
    char path[4096];
    if (snprintf(path, sizeof(path), "%s/git-child", tmp) >= (int)sizeof(path)) return;
    FILE *file = fopen(path, "w");
    if (file) {
        fprintf(file, "%d", (int)pid);
        fclose(file);
    }
}
static void opening(const char *path, int flags) {
    foreign_access(path);
    const char *db = getenv("FIXTURE_DB");
    if (db && path && !strcmp(path, db)) {
        record((flags & O_ACCMODE) == O_RDONLY ? "db-read-only" : "db-write-open");
        if (getenv("FIXTURE_GROW_DB") && !truncate(path, 268500992))
            record("db-grown");
    }
}

#ifdef __APPLE__
static char *observe_realpath(const char *path, char *resolved) {
    foreign_access(path);
    return realpath(path, resolved);
}
static ssize_t observe_readlink(const char *path, char *buf, size_t size) {
    foreign_access(path);
    return readlink(path, buf, size);
}
static int observe_open(const char *path, int flags, ...) {
    opening(path, flags);
    if (!(flags & O_CREAT)) return open(path, flags);
    va_list ap;
    va_start(ap, flags);
    int mode = va_arg(ap, int);
    va_end(ap);
    return open(path, flags, mode);
}
static int observe_spawn(pid_t *pid, const char *path, const posix_spawn_file_actions_t *actions,
                         const posix_spawnattr_t *attr, char *const argv[], char *const envp[]) {
    spawning(path, argv);
    if (delay_git(argv)) {
        char *sleep_args[] = {"/bin/sleep", "12", NULL};
        int result = posix_spawn(pid, sleep_args[0], actions, attr, sleep_args, envp);
        if (!result) record_pid(*pid);
        return result;
    }
    return posix_spawn(pid, path, actions, attr, argv, envp);
}
static DIR *observe_opendir(const char *path) {
    foreign_access(path);
    return opendir(path);
}
static int observe_stat(const char *path, struct stat *buf) {
    foreign_access(path);
    return stat(path, buf);
}
__attribute__((used, section("__DATA,__interpose")))
static const struct { const void *replacement; const void *original; } hooks[] = {
    {observe_open, open}, {observe_opendir, opendir}, {observe_stat, stat},
    {observe_realpath, realpath}, {observe_readlink, readlink},
};
#define FIXTURE_OBSERVE_SPAWN observe_spawn
#else
#define OBSERVE_OPEN(name) \
int name(const char *path, int flags, ...) { \
    int (*next)(const char *, int, ...) = dlsym(RTLD_NEXT, #name); \
    opening(path, flags); \
    if (!(flags & O_CREAT)) return next(path, flags); \
    va_list ap; \
    va_start(ap, flags); \
    int mode = va_arg(ap, int); \
    va_end(ap); \
    return next(path, flags, mode); \
}
OBSERVE_OPEN(open)
OBSERVE_OPEN(open64)
char *realpath(const char *path, char *resolved) {
    char *(*next)(const char *, char *) = dlsym(RTLD_NEXT, "realpath");
    foreign_access(path);
    return next(path, resolved);
}
ssize_t readlink(const char *path, char *buf, size_t size) {
    ssize_t (*next)(const char *, char *, size_t) = dlsym(RTLD_NEXT, "readlink");
    foreign_access(path);
    return next(path, buf, size);
}

int posix_spawn(pid_t *pid, const char *path, const posix_spawn_file_actions_t *actions,
                const posix_spawnattr_t *attr, char *const argv[], char *const envp[]) {
    int (*next)(pid_t *, const char *, const posix_spawn_file_actions_t *,
                const posix_spawnattr_t *, char *const [], char *const []) =
        dlsym(RTLD_NEXT, "posix_spawn");
    spawning(path, argv);
    if (delay_git(argv)) {
        char *sleep_args[] = {"/bin/sleep", "12", NULL};
        int result = next(pid, sleep_args[0], actions, attr, sleep_args, envp);
        if (!result) record_pid(*pid);
        return result;
    }
    return next(pid, path, actions, attr, argv, envp);
}
DIR *opendir(const char *path) {
    DIR *(*next)(const char *) = dlsym(RTLD_NEXT, "opendir");
    foreign_access(path);
    return next(path);
}
int statx(int dirfd, const char *path, int flags, unsigned mask, struct statx *buf) {
    int (*next)(int, const char *, int, unsigned, struct statx *) = dlsym(RTLD_NEXT, "statx");
    foreign_access(path);
    return next(dirfd, path, flags, mask, buf);
}
int stat64(const char *path, struct stat64 *buf) {
    int (*next)(const char *, struct stat64 *) = dlsym(RTLD_NEXT, "stat64");
    foreign_access(path);
    return next(path, buf);
}
#endif
"#,
        );
        fixture.set_query_probe(&mut command, library);
        if let Some(foreign) = foreign {
            command.env("FIXTURE_FOREIGN", foreign);
        }
        if let Some(db) = db {
            command.env("FIXTURE_DB", db);
        }
    }
    let output = command.output().unwrap();
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    {
        assert!(!fixture.root.join("tmp/foreign-access").exists());
        assert!(!fixture.root.join("tmp/db-write-open").exists());
        if db.is_some() && output.status.success() {
            assert!(fixture.root.join("tmp/db-read-only").is_file());
        }
    }
    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    let _ = (foreign, db);
    output
}

#[test]
fn account_sweep_confines_local_configuration() {
    let fixture = Fixture::new();
    fixture.set_authorization("{}");
    let config = fixture.project.join("config/mir-executor.local.json");
    let outside = fixture.root.join("outside.json");
    fs::write(&outside, "{}").unwrap();
    fs::remove_file(&config).unwrap();
    symlink(&outside, &config).unwrap();
    refusal(fixture.run(&["sweep"]), 2, SCOPE);
    fs::remove_file(&config).unwrap();
    fs::hard_link(&outside, &config).unwrap();
    refusal(fixture.run(&["sweep"]), 2, SCOPE);
    fs::remove_file(&config).unwrap();
    fs::write(&config, " ".repeat(65_537)).unwrap();
    sweep_bound(fixture.run(&["sweep"]), "mir-executor.local.json", "65536");
    fs::remove_file(&config).unwrap();
    assert!(
        fixture
            .command("/usr/bin/mkfifo")
            .arg(&config)
            .status()
            .unwrap()
            .success()
    );
    refusal(fixture.run(&["sweep"]), 2, SCOPE);
    fs::remove_file(config).unwrap();
    let tools = fixture.root.join("outside-tools");
    fs::create_dir_all(tools.join("mir_executor")).unwrap();
    symlink(&tools, fixture.project.join("tools")).unwrap();
    refusal(fixture.run(&["sweep"]), 2, SCOPE);
    fs::remove_file(fixture.project.join("tools")).unwrap();
    fs::write(fixture.project.join("config/.git"), "nested marker").unwrap();
    refusal(fixture.run(&["sweep"]), 2, SCOPE);
}

fn sweep_bound(output: Output, member: &str, bound: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(member) && stderr.contains(bound),
        "{stderr}"
    );
}

#[test]
fn account_sweep_requires_local_git_metadata() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.project.join(".git/HEAD")).unwrap();
    refusal(fixture.run(&["sweep"]), 2, SCOPE);
}

#[test]
fn account_sweep_rejects_git_registration_carriage_return() {
    let fixture = Fixture::new();
    fixture.sweep_commit();
    let tree = fixture
        .project
        .join(".mir/dispatch-worktrees")
        .join(SWEEP_TREE);
    fixture.sweep_worktree(&tree, SWEEP_TREE);
    let worktrees = fixture.project.join(".git/worktrees");
    let original = worktrees.join(SWEEP_TREE);
    let ambiguous = worktrees.join(format!("{SWEEP_TREE}\r"));
    fs::rename(&original, &ambiguous).unwrap();
    fs::write(
        tree.join(".git"),
        format!("gitdir: {}\n", ambiguous.display()),
    )
    .unwrap();
    let report = sweep_report(fixture.run(&["sweep"]));
    assert_eq!(report["orphan_worktrees"], json!([]));
}

#[test]
fn account_sweep_confines_resolution_steps() {
    let fixture = Fixture::new();
    let outside = fixture.root.join("outside");
    fixture.checkout(&outside, "outside");
    symlink(outside.join("tasks"), fixture.project.join("alias")).unwrap();
    for args in [
        vec!["sweep", "--repo-root", outside.to_str().unwrap()],
        vec!["sweep", "--repo-root=alias/../.."],
        vec!["sweep", "--jobs-db=alias/jobs.db"],
    ] {
        refusal(
            sweep_observed(&fixture, &args, Some(&outside), None),
            2,
            SCOPE,
        );
    }
    fs::remove_file(fixture.project.join("alias")).unwrap();
    symlink("tasks", fixture.project.join("alias")).unwrap();
    assert_eq!(
        sweep_report(fixture.run(&["sweep", "--jobs-db=alias/jobs.db"])),
        sweep_report(fixture.run(&["sweep"]))
    );
}

#[test]
fn account_sweep_stops_at_nearest_git_marker() {
    let fixture = Fixture::new();
    let nested = fixture.project.join("nested");
    fs::create_dir(&nested).unwrap();
    let marker = nested.join(".git");
    symlink(fixture.project.join(".git"), &marker).unwrap();
    let run = || fixture.invocation(&nested, &["sweep"]).output().unwrap();
    refusal(run(), 2, SCOPE);
    fs::remove_file(&marker).unwrap();
    assert!(
        fixture
            .command("/usr/bin/mkfifo")
            .arg(&marker)
            .status()
            .unwrap()
            .success()
    );
    refusal(run(), 2, SCOPE);
}

#[test]
fn account_sweep_bounds_the_jobs_reader() {
    let fixture = Fixture::new();
    let path = fixture.project.join("tasks/jobs.db");
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    let length = file.metadata().unwrap().len();
    file.set_len(268_435_457).unwrap();
    sweep_bound(fixture.run(&["sweep"]), "jobs.db", "268435456");
    file.set_len(length).unwrap();

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE jobs SET started_at=?1", ["x".repeat(65_537)])
        .unwrap();
    drop(db);
    sweep_bound(fixture.run(&["sweep"]), "started_at", "65536");

    fs::remove_file(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE stored(job_id TEXT, repo_root TEXT, status TEXT, started_at TEXT,
                             completed_at TEXT, timeout_seconds INTEGER);
         CREATE VIEW jobs AS SELECT * FROM stored;",
    )
    .unwrap();
    drop(db);
    compatibility(fixture.run(&["sweep"]), "sweep");
    fs::remove_file(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE jobs(job_id TEXT, repo_root TEXT, status TEXT, started_at TEXT,
                           completed_at TEXT, timeout_seconds INTEGER GENERATED ALWAYS AS (1));",
    )
    .unwrap();
    drop(db);
    compatibility(fixture.run(&["sweep"]), "sweep");
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[test]
fn account_sweep_bounds_database_that_grows_at_open() {
    use std::os::unix::fs::FileExt;

    let fixture = Fixture::new();
    let path = fixture.project.join("tasks/jobs.db");
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    // A zero header page count tells SQLite to derive it from the opened file.
    file.write_all_at(&[0; 4], 28).unwrap();
    assert!(file.metadata().unwrap().len() < 268_435_456);
    let mut command = fixture.sweep_query(&["sweep"]);
    command.env("FIXTURE_GROW_DB", "1");
    let output = sweep_observed_with(&fixture, command, None, Some(&path));
    assert!(fixture.root.join("tmp/db-grown").is_file());
    assert_eq!(file.metadata().unwrap().len(), 268_500_992);
    sweep_bound(output, "jobs.db", "268435456");
}

#[test]
fn account_sweep_bounds_scope_text_before_filtering() {
    let fixture = Fixture::new();
    let path = fixture.project.join("tasks/jobs.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    let query = "UPDATE jobs SET repo_root=?1";
    db.execute(query, ["\u{e9}".repeat(32_768)]).unwrap();
    assert_eq!(
        sweep_report(fixture.run(&["sweep"]))["stale_jobs"],
        json!([])
    );
    db.execute(query, [format!("{}x", "\u{e9}".repeat(32_768))])
        .unwrap();
    drop(db);
    sweep_bound(fixture.run(&["sweep"]), "repo_root", "65536");
}

#[test]
fn account_sweep_bounds_supply_and_git_metadata() {
    let fixture = Fixture::new();
    let receipt = fixture.receipt();
    let mut padded = serde_json::to_vec(&receipt).unwrap();
    padded.resize(1_048_577, b' ');
    fs::write(fixture.home.join("active.json"), padded).unwrap();
    sweep_bound(fixture.run(&["sweep"]), "active.json", "1048576");
    let mut oversized = receipt.clone();
    oversized["native_artifacts"]["executor-query"]["targets"][target_triple().unwrap()]["size"] =
        json!(268_435_457);
    fixture.write_receipt(&oversized);
    sweep_bound(fixture.run(&["sweep"]), "executor-query", "268435456");
    fixture.write_receipt(&receipt);

    let config = fixture.project.join(".git/config");
    let original = fs::read(&config).unwrap();
    let mut padded = original.clone();
    padded.resize(65_537, b' ');
    fs::write(&config, padded).unwrap();
    sweep_bound(fixture.run(&["sweep"]), ".git/config", "65536");
    fs::write(config, original).unwrap();

    fixture.sweep_commit();
    let tree = fixture
        .project
        .join(".mir/dispatch-worktrees")
        .join(SWEEP_TREE);
    fixture.sweep_worktree(&tree, SWEEP_TREE);
    let registration = fixture
        .project
        .join(".git/worktrees")
        .join(SWEEP_TREE)
        .join("gitdir");
    let original = fs::read(&registration).unwrap();
    let mut padded = original.clone();
    padded.resize(4097, b'\n');
    fs::write(&registration, padded).unwrap();
    sweep_bound(fixture.run(&["sweep"]), "gitdir", "4096");
    fs::write(registration, original).unwrap();
    let deep = tree.join("one/two/three/four/five");
    fs::create_dir_all(&deep).unwrap();
    sweep_bound(fixture.run(&["sweep"]), "five", "depth 4");
    fs::remove_dir_all(tree.join("one")).unwrap();

    let objects = fixture.project.join(".git/objects");
    for index in 0..10_001 {
        fs::write(objects.join(format!("entry-{index}")), "").unwrap();
    }
    sweep_bound(fixture.run(&["sweep"]), "entries", "10000");
}

#[test]
fn account_sweep_keeps_artifact_row_diagnostics_without_directory() {
    let fixture = Fixture::new();
    fixture.sweep_job(
        SWEEP_EXPIRED,
        &fixture.project,
        "completed",
        Some("invalid"),
    );
    let expected = fixture.pinned(&["sweep"]).output().unwrap();
    let actual = fixture.run(&["sweep"]);
    assert_eq!(actual.status, expected.status);
    assert_eq!(actual.stderr, expected.stderr);
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(
        sweep_report(actual)["terminal_artifacts"]["errors"],
        json!([format!("unparseable completed_at for {SWEEP_EXPIRED}")])
    );
}

#[test]
fn account_sweep_orders_tied_artifact_diagnostics_in_both_routes() {
    let fixture = Fixture::new();
    fixture.sweep_job(SWEEP_RUNNING, &fixture.project, "completed", Some("bad"));
    fixture.sweep_job(SWEEP_EXPIRED, &fixture.project, "completed", Some("bad"));
    let db = rusqlite::Connection::open(fixture.project.join("tasks/jobs.db")).unwrap();
    let pinned = || fixture.pinned(&["sweep"]).output().unwrap();
    for schema in [
        "CREATE INDEX diagnostic_order ON jobs(repo_root, started_at DESC, job_id DESC);",
        "DROP INDEX diagnostic_order;",
    ] {
        db.execute_batch(schema).unwrap();
        let expected = pinned();
        let actual = fixture.run(&["sweep"]);
        assert_eq!(actual.status, expected.status);
        assert_eq!(actual.stderr, expected.stderr);
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(
            sweep_report(actual)["terminal_artifacts"]["errors"],
            json!([
                format!("unparseable completed_at for {SWEEP_EXPIRED}"),
                format!("unparseable completed_at for {SWEEP_RUNNING}")
            ])
        );
    }
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[test]
fn account_sweep_git_cannot_discover_enclosing_repository() {
    let mut fixture = Fixture::new();
    fixture.sweep_commit();
    fixture.sweep_git(&["branch", &format!("mir-dispatch/{SWEEP_TREE}")]);
    let outer = fixture.project.clone();
    fixture.project = outer.join("inner");
    fixture.checkout(&fixture.project, "inner");
    fixture.sweep_commit();
    let tree = fixture
        .project
        .join(".mir/dispatch-worktrees")
        .join(SWEEP_TREE);
    fixture.sweep_worktree(&tree, SWEEP_TREE);

    let log = fixture.root.join("tmp/git-argv");
    let root_git = fixture.project.join(".git");
    let linked_git = root_git.join("worktrees").join(SWEEP_TREE);
    let trace = |expected: &[&str]| {
        let calls = fs::read_to_string(&log).unwrap();
        let mut seen = Vec::new();
        for line in calls.lines() {
            let args: Vec<_> = line.split('\t').collect();
            assert_eq!(args[0], "/usr/bin/git");
            let position = args
                .iter()
                .position(|arg| *arg == "--git-dir")
                .unwrap_or_else(|| panic!("Git child is missing --git-dir: {args:?}"));
            let action = args[position + 4];
            let (git_dir, worktree) = if action == "status" {
                (&linked_git, &tree)
            } else {
                (&root_git, &fixture.project)
            };
            assert_eq!(
                &args[position..position + 4],
                [
                    "--git-dir",
                    git_dir.to_str().unwrap(),
                    "--work-tree",
                    worktree.to_str().unwrap()
                ]
            );
            seen.push(action);
        }
        assert_eq!(seen, expected);
        fs::remove_file(&log).unwrap();
    };
    let command = || {
        let mut command = fixture.sweep_query(&["sweep"]);
        command.env("FIXTURE_TRACE_GIT", "1");
        command
    };
    let baseline = sweep_report(sweep_observed_with(&fixture, command(), None, None));
    trace(&["config", "rev-parse", "merge-base", "status", "status"]);
    assert_eq!(baseline["removable_worktrees"], json!([tree]));

    let mut interrupted = command();
    interrupted.env("FIXTURE_DROP_HEAD", root_git.join("HEAD"));
    let output = sweep_observed_with(&fixture, interrupted, None, None);
    assert!(fixture.root.join("tmp/git-head-dropped").is_file());
    trace(&["config", "rev-parse", "status", "status"]);

    // Positive control: discovery from the inner cwd finds the outer repository.
    let discovery = |cwd: &Path| {
        fixture
            .command("/usr/bin/git")
            .current_dir(cwd)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .unwrap()
    };
    let enclosing = discovery(&outer);
    let fallback = discovery(&fixture.project);
    assert!(enclosing.status.success() && fallback.status.success());
    assert_eq!(fallback.stdout, enclosing.stdout);
    assert!(
        String::from_utf8(fallback.stdout)
            .unwrap()
            .trim()
            .ends_with("/project")
    );

    let report = sweep_report(output);
    assert_eq!(report["removable_worktrees"], json!([]));
    assert_eq!(
        report["preserved_worktrees"][0]["reasons"],
        json!(["inspection-failed:branch-tip"])
    );
}

#[test]
fn account_sweep_refuses_oversized_git_output() {
    let fixture = Fixture::new();
    fixture.sweep_commit();
    let tree = fixture
        .project
        .join(".mir/dispatch-worktrees")
        .join(SWEEP_TREE);
    fixture.sweep_worktree(&tree, SWEEP_TREE);
    let prefix = "sample".repeat(32);
    for index in 0..5_500 {
        fs::write(tree.join(format!("{prefix}-{index:04}")), "").unwrap();
    }
    sweep_bound(fixture.run(&["sweep"]), "git output", "1048576");
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[test]
fn account_sweep_reaps_timed_out_git() {
    let fixture = Fixture::new();
    fixture.sweep_commit();
    let tree = fixture
        .project
        .join(".mir/dispatch-worktrees")
        .join(SWEEP_TREE);
    fixture.sweep_worktree(&tree, SWEEP_TREE);
    let mut command = fixture.sweep_query(&["sweep"]);
    command.env("FIXTURE_DELAY_GIT", "1");
    let output = sweep_observed_with(&fixture, command, None, None);
    let pid = fs::read_to_string(fixture.root.join("tmp/git-child")).unwrap();
    assert!(pid.parse::<u32>().is_ok_and(|pid| pid > 0));
    let check = fixture
        .command("/bin/kill")
        .args(["-0", &pid])
        .output()
        .unwrap();
    assert!(!check.status.success(), "Git child is still present: {pid}");
    sweep_bound(output, "git", "10 seconds");
}

mod dispatch_gate {
    use super::*;
    use handoff_packet::{
        account_executor::{DispatchGateError, VerifiedCodex},
        executor_brief_profile::prepare_account_brief,
        executor_dispatch::CodexAttempt,
        executor_dispatch_provider::{
            AccountCodexRun, AccountWorkerError, CodexRequest, account_agent_route,
            account_codex_attempt,
        },
        executor_local::LocalConfig,
        executor_policy::Policy,
        executor_verifier::ProviderGroupConfirmed,
        executor_worktree::{
            CheckedWorktree, RecheckedWorktree, create_account_dispatch_worktree,
            recheck_account_worktree,
        },
    };
    use std::{collections::BTreeMap, time::Duration};

    const COMPATIBILITY: &str = "mir executor: execute --dispatch requires Python compatibility; use the existing project executor\n";
    const LIMIT: usize = 1_048_576;
    const SAMPLE: &str = r#"{"version":2,"task_id":"sample","slice_id":"first","target_agent":"sample-agent","user_intent":"Sample request","expanded_goal":"  Sample goal.  ","owned_scope":["src"],"verification_ids":["git-diff-check"],"stop_conditions":["done"],"resume_state_ref":"tasks/dispatch/sample/first.json","source_refs":{"task_spec":"spec.md","phase":"phase.md"}}"#;
    const PROVIDER: &str = include_str!("fixtures/account_provider.c");

    #[test]
    fn synthetic_project_pin_is_restored_on_each_call() {
        let fixture = Fixture::new();
        let pin = fixture.pin_query();
        let expected = fs::read(&pin).unwrap();
        fs::remove_file(&pin).unwrap(); // A link: the change must not reach the shared program.
        fs::write(&pin, b"changed pin").unwrap();
        assert!(
            fs::read(fixture.pin_query()).unwrap() == expected,
            "a second call must restore the synthetic query bytes"
        );
    }

    fn provision(fixture: &Fixture) -> (PathBuf, Value) {
        let codex = fixture.home.join(BIN).join("codex");
        let file = fixture.root.join("provider.c");
        fs::write(&file, PROVIDER).unwrap();
        let output = fixture
            .command("/usr/bin/cc")
            .arg(file)
            .arg("-o")
            .arg(&codex)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        fs::create_dir_all(fixture.home.join("provider-home/.codex")).unwrap();
        let mut receipt = fixture.receipt();
        let bytes = fs::read(&codex).unwrap();
        receipt["native_artifacts"]["codex"] = json!({
            "plugin":"mir-lifecycle-hooks", "install_path":"bin/codex",
            "targets":{(target_triple().unwrap()):{"size":bytes.len(),"sha256":sha256_bytes(&bytes)}}
        });
        fixture.write_receipt(&receipt);
        (codex, receipt)
    }

    fn refused<T>(result: Result<T, DispatchGateError>, code: i32, stderr: &str) {
        assert_eq!(
            result.err().expect("expected a refusal").refusal_output(),
            Some((String::new(), stderr.to_owned(), code))
        );
    }

    fn allocate(fixture: &Fixture) -> CheckedWorktree {
        fixture.sweep_commit();
        create_account_dispatch_worktree(&fixture.project, SWEEP_TREE, "Sample goal.").unwrap()
    }

    fn run(
        root: &Path,
        provider: &VerifiedCodex,
        request: &CodexRequest<'_>,
        held: &RecheckedWorktree<'_>,
        backend: &str,
        approvals: Option<&str>,
        session: &str,
    ) -> Result<(CodexAttempt, ProviderGroupConfirmed), DispatchGateError> {
        account_codex_attempt(
            provider,
            root,
            request,
            &AccountCodexRun {
                backend,
                approvals,
                session,
                worktree: held,
                initialize_timeout: Duration::from_secs(5),
                kill_timeout: Duration::from_secs(1),
            },
        )
        .map_err(|error| match error {
            AccountWorkerError::Refused(gate) => gate,
            other => panic!("unexpected worker error: {other:?}"),
        })
    }

    #[test]
    fn account_provider_rejects_unpinned_or_changed_binary() {
        let fixture = Fixture::new();
        fixture.decoys();
        let (codex, receipt) = provision(&fixture);
        let target = target_triple().unwrap();
        let verify = || VerifiedCodex::verify(&fixture.home);
        for (field, invalid) in [("size", json!(1)), ("sha256", json!("0".repeat(64)))] {
            let mut changed = receipt.clone();
            changed["native_artifacts"]["codex"]["targets"][&target][field] = invalid;
            fixture.write_receipt(&changed);
            refused(verify(), 127, SUPPLY);
        }
        let mut missing = receipt.clone();
        missing["native_artifacts"]
            .as_object_mut()
            .unwrap()
            .remove("codex");
        fixture.write_receipt(&missing);
        refused(verify(), 127, SUPPLY);
        let output = fixture_child(&fixture, "unpinned")
            .env("CODEX_BIN", fixture.root.join("path/codex"))
            .output()
            .unwrap();
        assert_fixture_child_passed(&output);
        fixture.untouched();
        fixture.write_receipt(&receipt);
        refused(
            VerifiedCodex::verify(Path::new("relative-capabilities")),
            127,
            SUPPLY,
        );

        let backup = fixture.root.join("codex-copy");
        fs::rename(&codex, &backup).unwrap();
        symlink(&backup, &codex).unwrap();
        refused(verify(), 127, SUPPLY);
        fs::remove_file(&codex).unwrap();
        fs::rename(&backup, &codex).unwrap();
        fs::set_permissions(&codex, fs::Permissions::from_mode(0o644)).unwrap();
        refused(verify(), 127, SUPPLY);
        fs::set_permissions(&codex, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn account_dispatch_sinks_refuse_unsafe_slots() {
        let fixture = Fixture::new();
        provision(&fixture);
        let provider = VerifiedCodex::verify(&fixture.home).unwrap();
        let job = allocate(&fixture);
        let held = recheck_account_worktree(&fixture.project, &job).unwrap();
        let request = CodexRequest::new("Sample goal.", &job.path);
        let dispatch = job.path.join(".mir-dispatch");
        let events = dispatch.join("events.jsonl");
        let tmp = dispatch.join("tmp");
        let parked = dispatch.join("parked");
        let outside = fixture.root.join("canary");
        fs::write(&outside, b"canary").unwrap();
        fs::write(tmp.join("count-spawns"), "").unwrap();

        for kind in ["symlink", "directory", "hardlink", "tmp", "replaced-tmp"] {
            match kind {
                "symlink" => symlink(&outside, &events).unwrap(),
                "directory" => fs::create_dir(&events).unwrap(),
                "hardlink" => fs::hard_link(&outside, &events).unwrap(),
                "tmp" => {
                    fs::rename(&tmp, &parked).unwrap();
                    symlink(&parked, &tmp).unwrap();
                }
                "replaced-tmp" => {
                    fs::rename(&tmp, &parked).unwrap();
                    fs::create_dir(&tmp).unwrap();
                    fs::write(tmp.join("count-spawns"), "").unwrap();
                }
                _ => unreachable!(),
            }
            let result = account_codex_attempt(
                &provider,
                &fixture.project,
                &request,
                &AccountCodexRun {
                    backend: "codex",
                    approvals: None,
                    session: "sample",
                    worktree: &held,
                    initialize_timeout: Duration::from_secs(5),
                    kill_timeout: Duration::from_secs(1),
                },
            );
            assert!(!tmp.join("transport-spawns").exists(), "{kind}");
            assert!(
                matches!(
                    result,
                    Err(AccountWorkerError::Refused(DispatchGateError::Scope))
                ),
                "{kind}"
            );
            assert_eq!(fs::read(&outside).unwrap(), b"canary");
            match kind {
                "directory" => fs::remove_dir(&events).unwrap(),
                "tmp" => {
                    fs::remove_file(&tmp).unwrap();
                    fs::rename(&parked, &tmp).unwrap();
                }
                "replaced-tmp" => {
                    fs::remove_file(tmp.join("count-spawns")).unwrap();
                    fs::remove_dir(&tmp).unwrap();
                    fs::rename(&parked, &tmp).unwrap();
                }
                _ => fs::remove_file(&events).unwrap(),
            }
        }
    }

    #[test]
    fn account_worker_refuses_replaced_supply_before_spawn() {
        let fixture = Fixture::new();
        let (codex, _) = provision(&fixture);
        let provider = VerifiedCodex::verify(&fixture.home).unwrap();
        let job = allocate(&fixture);
        let held = recheck_account_worktree(&fixture.project, &job).unwrap();
        let request = CodexRequest::new("Sample goal.", &job.path);
        let tmp = job.path.join(".mir-dispatch/tmp");
        fs::write(tmp.join("count-spawns"), "").unwrap();
        for path in [fixture.home.join("active.json"), codex] {
            let backup = path.with_extension("saved");
            fs::rename(&path, &backup).unwrap();
            for replaced in [false, true] {
                if replaced {
                    fs::copy(&backup, &path).unwrap();
                }
                refused(
                    run(
                        &fixture.project,
                        &provider,
                        &request,
                        &held,
                        "codex",
                        None,
                        "sample-attempt",
                    ),
                    127,
                    SUPPLY,
                );
                assert!(!tmp.join("transport-spawns").exists());
            }
            fs::rename(&backup, &path).unwrap();
            let original = fs::read(&path).unwrap();
            let mut edited = original.clone();
            *edited.last_mut().unwrap() ^= 1;
            fs::write(&path, edited).unwrap();
            refused(
                run(
                    &fixture.project,
                    &provider,
                    &request,
                    &held,
                    "codex",
                    None,
                    "sample-attempt",
                ),
                127,
                SUPPLY,
            );
            assert!(!tmp.join("transport-spawns").exists());
            fs::write(&path, original).unwrap();
        }
        assert!(!job.path.join(".mir-dispatch/events.jsonl").exists());
    }

    #[test]
    fn account_provider_rejects_pinned_script_and_hard_link() {
        let fixture = Fixture::new();
        let (codex, mut receipt) = provision(&fixture);
        let alias = fixture.root.join("provider-alias");
        fs::hard_link(&codex, &alias).unwrap();
        refused(VerifiedCodex::verify(&fixture.home), 127, SUPPLY);
        fs::remove_file(alias).unwrap();
        let script = b"#!/bin/sh\nexit 0\n";
        fs::write(codex, script).unwrap();
        receipt["native_artifacts"]["codex"]["targets"][target_triple().unwrap()] =
            json!({"size":script.len(),"sha256":sha256_bytes(script)});
        fixture.write_receipt(&receipt);
        refused(VerifiedCodex::verify(&fixture.home), 127, SUPPLY);
    }

    #[test]
    fn account_provider_rejects_wrong_target_and_malformed_pin() {
        let fixture = Fixture::new();
        let (_, receipt) = provision(&fixture);
        let target = target_triple().unwrap();
        let mut wrong_target = receipt.clone();
        let targets = &mut wrong_target["native_artifacts"]["codex"]["targets"];
        let row = targets.as_object_mut().unwrap().remove(&target).unwrap();
        targets["sample-other-target"] = row;
        fixture.write_receipt(&wrong_target);
        refused(VerifiedCodex::verify(&fixture.home), 127, SUPPLY);

        for (field, invalid) in [
            ("size", json!(0)),
            ("size", json!(-1)),
            ("size", json!("1")),
            ("sha256", json!("A".repeat(64))),
            ("sha256", json!("abcd")),
            ("sha256", json!("g".repeat(64))),
        ] {
            let mut changed = receipt.clone();
            changed["native_artifacts"]["codex"]["targets"][&target][field] = invalid;
            fixture.write_receipt(&changed);
            refused(VerifiedCodex::verify(&fixture.home), 127, SUPPLY);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn account_provider_rejects_pinned_truncated_native_image() {
        let fixture = Fixture::new();
        let (codex, mut receipt) = provision(&fixture);
        let bytes = fs::read(&codex).unwrap();
        #[cfg(target_os = "macos")]
        let header_size = {
            assert_eq!(&bytes[..4], &[0xcf, 0xfa, 0xed, 0xfe]);
            32
        };
        #[cfg(target_os = "linux")]
        let header_size = {
            assert_eq!(&bytes[..5], b"\x7fELF\x02");
            64
        };
        let image = &bytes[..header_size];
        fs::write(codex, image).unwrap();
        receipt["native_artifacts"]["codex"]["targets"][target_triple().unwrap()] =
            json!({"size":image.len(),"sha256":sha256_bytes(image)});
        fixture.write_receipt(&receipt);
        refused(VerifiedCodex::verify(&fixture.home), 127, SUPPLY);
    }

    #[test]
    fn account_provider_rejects_linked_supply_ancestor() {
        let fixture = Fixture::new();
        provision(&fixture);
        for path in [&fixture.home, &fixture.home.join(BIN)] {
            let moved = fixture.root.join("moved");
            fs::rename(path, &moved).unwrap();
            symlink(&moved, path).unwrap();
            refused(VerifiedCodex::verify(&fixture.home), 127, SUPPLY);
            fs::remove_file(path).unwrap();
            fs::rename(moved, path).unwrap();
        }
    }

    fn fixture_child(fixture: &Fixture, mode: &str) -> Command {
        let mut child = fixture.command(std::env::current_exe().unwrap());
        child
            .args([
                "--ignored",
                "--exact",
                "dispatch_gate::account_provider_fixture_child",
            ])
            .env("MIR_SYNTHETIC_CHILD_MODE", mode);
        child
    }

    fn assert_fixture_child_passed(output: &Output) {
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
    }

    #[test]
    #[ignore = "subprocess-only fixture entry"]
    fn account_provider_fixture_child() {
        let mode = std::env::var("MIR_SYNTHETIC_CHILD_MODE").unwrap();
        assert!(matches!(mode.as_str(), "unpinned" | "environment"));
        let cwd = std::env::current_dir().unwrap();
        let scratch = std::env::temp_dir();
        assert!(
            scratch == cwd.join("tmp")
                && scratch.canonicalize().unwrap() == scratch
                && scratch.ancestors().all(|parent| matches!(
                    fs::symlink_metadata(parent.join(".git")),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound
                )),
            "child requires canonical fixture scratch"
        );
        // Each child creates its own fixture and compiles the provider it may run.
        let fixture = Fixture::new();
        assert_eq!(fixture.root.parent(), Some(scratch.as_path()));
        provision(&fixture);
        if mode == "unpinned" {
            // The caller binary and the project pin are present and must not be consulted.
            assert!(std::env::var_os("CODEX_BIN").is_some());
            fixture.decoys();
            fixture.write_receipt(&fixture.receipt());
            refused(VerifiedCodex::verify(&fixture.home), 127, SUPPLY);
            fixture.untouched();
            return;
        }
        let provider = VerifiedCodex::verify(&fixture.home).unwrap();
        let job = allocate(&fixture);
        let held = recheck_account_worktree(&fixture.project, &job).unwrap();
        let request = CodexRequest::new("Sample goal.", &job.path);
        let (attempt, _group) = run(
            &fixture.project,
            &provider,
            &request,
            &held,
            "codex",
            None,
            "sample-review",
        )
        .unwrap();
        assert_eq!(attempt.exit_code, 0, "{:?}", attempt.stderr);
        assert_eq!(attempt.stdout, "sample output");
        let tmp = job.path.join(".mir-dispatch/tmp");
        let observed = fs::read_to_string(tmp.join("provider-env")).unwrap();
        let mut lines = observed.lines();
        assert_eq!(lines.next(), job.path.to_str());
        let home = fixture.home.join("provider-home");
        let config = home.join(".codex");
        let expected = BTreeMap::from([
            ("PATH", "/usr/bin:/bin".to_owned()),
            ("LC_ALL", "C".into()),
            ("HOME", home.display().to_string()),
            ("CODEX_HOME", config.display().to_string()),
            ("TMPDIR", tmp.display().to_string()),
            ("MIR_CODEX_SESSION_ID", "sample-review".into()),
            (
                "CODEX_EVENTS_FILE",
                job.path
                    .join(".mir-dispatch/events.jsonl")
                    .display()
                    .to_string(),
            ),
        ]);
        assert_eq!(lines.clone().count(), expected.len());
        assert_eq!(
            lines
                .map(|line| line.split_once('=').unwrap())
                .collect::<BTreeMap<_, _>>(),
            expected
                .iter()
                .map(|(k, v)| (*k, v.as_str()))
                .collect::<BTreeMap<_, _>>()
        );
        fixture.untouched();
    }

    #[test]
    fn account_provider_child_rejects_nonfixture_scratch() {
        let fixture = Fixture::new();
        let link = fixture.root.join("tmp-link");
        symlink(fixture.root.join("tmp"), &link).unwrap();
        let output = fixture_child(&fixture, "environment")
            .env("TMPDIR", link)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("child requires canonical fixture scratch"),
            "{output:?}"
        );
    }

    #[test]
    fn account_provider_child_env_is_closed() {
        let fixture = Fixture::new();
        fixture.decoys();
        fixture.stub(&fixture.root.join("path/claude"));
        provision(&fixture);
        let output = fixture_child(&fixture, "environment")
            .env("CODEX_HOME", fixture.root.join("decoy"))
            .env("CODEX_BIN", fixture.root.join("path/codex"))
            .env("CLAUDE_BIN", fixture.root.join("path/claude"))
            .env("GIT_DIR", "decoy-git-dir")
            .env("GIT_CONFIG_COUNT", "0")
            .env("DYLD_LIBRARY_PATH", fixture.root.join("decoy"))
            .env("LD_LIBRARY_PATH", fixture.root.join("decoy"))
            .env("SAMPLE_CREDENTIAL", "fake")
            .output()
            .unwrap();
        assert_fixture_child_passed(&output);
        let home = fixture.home.join("provider-home");
        let config = home.join(".codex");
        let verify = || VerifiedCodex::verify(&fixture.home);
        let verified = verify().unwrap();
        let job = allocate(&fixture);
        let held = recheck_account_worktree(&fixture.project, &job).unwrap();
        let request = CodexRequest::new("Sample goal.", &job.path);
        for directory in [home, config] {
            let backup = fixture.root.join("directory-backup");
            fs::rename(&directory, &backup).unwrap();
            refused(verify(), 127, SUPPLY);
            refused(
                run(
                    &fixture.project,
                    &verified,
                    &request,
                    &held,
                    "codex",
                    None,
                    "sample-review",
                ),
                127,
                SUPPLY,
            );
            assert!(!directory.exists());
            symlink(&backup, &directory).unwrap();
            refused(verify(), 127, SUPPLY);
            assert!(fs::symlink_metadata(&directory).unwrap().is_symlink());
            fs::remove_file(&directory).unwrap();
            fs::rename(&backup, &directory).unwrap();
            for mode in [0o775, 0o757] {
                fs::set_permissions(&directory, fs::Permissions::from_mode(mode)).unwrap();
                refused(verify(), 127, SUPPLY);
                assert_eq!(
                    fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                    mode
                );
            }
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn account_provider_refuses_unsupported_route() {
        let fixture = Fixture::new();
        provision(&fixture);
        let provider = VerifiedCodex::verify(&fixture.home).unwrap();
        let job = allocate(&fixture);
        let held = recheck_account_worktree(&fixture.project, &job).unwrap();
        let mut request = CodexRequest::new("Sample goal.", &job.path);
        for backend in ["claude", "alternate"] {
            refused(
                run(
                    &fixture.project,
                    &provider,
                    &request,
                    &held,
                    backend,
                    None,
                    "sample-attempt",
                ),
                2,
                COMPATIBILITY,
            );
        }
        for approvals in ["never", "on-request"] {
            refused(
                run(
                    &fixture.project,
                    &provider,
                    &request,
                    &held,
                    "codex",
                    Some(approvals),
                    "sample-attempt",
                ),
                2,
                COMPATIBILITY,
            );
        }
        let danger = json!({"sandbox":"danger-full-access"});
        request.agent_route = Some(&danger);
        refused(
            run(
                &fixture.project,
                &provider,
                &request,
                &held,
                "codex",
                None,
                "sample-attempt",
            ),
            2,
            COMPATIBILITY,
        );
        request.agent_route = None;
        fixture.set_authorization(r#"{"codex_sandbox_default":"danger-full-access"}"#);
        refused(
            run(
                &fixture.project,
                &provider,
                &request,
                &held,
                "codex",
                None,
                "sample-attempt",
            ),
            2,
            COMPATIBILITY,
        );
        fixture.set_authorization(
            r#"{"codex_sandbox_default":"danger-full-access","timeout_seconds_range":[1,2]}"#,
        );
        request.timeout = Some(Duration::from_secs(3));
        refused(
            run(
                &fixture.project,
                &provider,
                &request,
                &held,
                "codex",
                None,
                "sample-attempt",
            ),
            2,
            COMPATIBILITY,
        );
        assert!(!job.path.join(".mir-dispatch/events.jsonl").exists());
    }

    fn local(profile: Value, mut config: Value) -> LocalConfig {
        config["native_policy"] = json!({"version":1,"brief_profile":profile});
        LocalConfig::parse(&config.to_string()).unwrap()
    }

    #[test]
    fn account_dispatch_brief_is_bounded_and_digest_bound() {
        let fixture = Fixture::new();
        let root = &fixture.project;
        let brief = root.join("brief.json");
        let options = json!({"dispatch_brief":"brief.json"});
        let bounded = local(json!({"name":"base_v1","input_limit_bytes":512}), json!({}));
        let default = local(json!({"name":"base_v1"}), json!({}));
        let prepare =
            |args: &Value, config: &LocalConfig| prepare_account_brief(root, root, args, config);
        for (limit, config) in [(512, &bounded), (LIMIT, &default)] {
            let mut raw = SAMPLE.as_bytes().to_vec();
            raw.resize(limit, b' ');
            fs::write(&brief, &raw).unwrap();
            let checked = prepare(&options, config).unwrap();
            raw.push(b' ');
            fs::write(&brief, &raw).unwrap();
            assert_eq!(checked.prompt(), "Sample goal.");
            assert_eq!(checked.sha256(), sha256_bytes(&raw[..limit]));
            assert!(
                matches!(prepare(&options, config), Err(DispatchGateError::BriefLimit(error)) if error.kind == "ValueError")
            );
        }

        fs::write(&brief, SAMPLE).unwrap();
        for (key, value) in [
            ("dispatch_brief", Value::Null),
            ("codex_args", json!("sample override")),
            ("codex_args_file", json!("arguments.txt")),
            ("artifacts_dir", json!("elsewhere")),
            ("allow_harness_self_modify", json!(true)),
            ("use_async", json!(true)),
            ("resume_job_id", json!("sample-job")),
            ("resume_dispatch_id", json!("sample-attempt")),
        ] {
            let mut args = options.clone();
            args[key] = value;
            refused(prepare(&args, &default), 2, COMPATIBILITY);
        }
        refused(
            prepare(&json!({"codex_args":"prompt"}), &default),
            2,
            COMPATIBILITY,
        );
        refused(
            prepare(&json!({"codex_args_file":"arguments.txt"}), &default),
            2,
            COMPATIBILITY,
        );
        for name in [
            "capability_v1",
            "closed_verifier_v2",
            "execution_v1",
            "development_packet_v1",
        ] {
            refused(
                prepare(&options, &local(json!({"name":name}), json!({}))),
                2,
                COMPATIBILITY,
            );
        }
        refused(prepare(&options, &LocalConfig::default()), 2, COMPATIBILITY);
        let v1 = SAMPLE
            .replace("\"version\":2", "\"version\":1")
            .replace("verification_ids", "verification_commands");
        for old in [
            v1.clone(),
            v1.replace("\"version\":1,", ""),
            SAMPLE.replace("\"version\":2", "\"version\":1"),
            SAMPLE.replace("\"version\":2,", ""),
        ] {
            fs::write(&brief, old).unwrap();
            refused(prepare(&options, &default), 2, COMPATIBILITY);
        }
        fs::write(&brief, SAMPLE.replace("Sample goal.", "")).unwrap();
        assert!(
            matches!(prepare(&options, &default), Err(DispatchGateError::Brief(error)) if error.message == "DispatchBrief expanded_goal must be non-empty")
        );
        for (invalid, kind) in [
            ("[]".to_owned(), "TypeError"),
            ("1e400".to_owned(), "TypeError"),
            (
                SAMPLE.replace("\"version\":2", "\"version\":null"),
                "ValidationError",
            ),
        ] {
            fs::write(&brief, invalid).unwrap();
            assert!(
                matches!(prepare(&options, &default), Err(DispatchGateError::Brief(error)) if error.kind == kind)
            );
        }
        fs::write(&brief, b"\xff").unwrap();
        assert!(
            matches!(prepare(&options, &default), Err(DispatchGateError::Brief(error)) if error.kind == "UnicodeDecodeError")
        );

        fs::write(&brief, SAMPLE).unwrap();
        let lower = local(
            json!({"name":"base_v1","input_limit_bytes":4096}),
            json!({"input_limit_bytes":100}),
        );
        assert!(
            matches!(prepare(&options, &lower), Err(DispatchGateError::BriefLimit(error)) if error.kind == "ValueError")
        );
        let negative = local(
            json!({"name":"base_v1","input_bound":"expanded_goal"}),
            json!({"input_limit_bytes":-1}),
        );
        assert!(
            matches!(prepare(&options, &negative), Err(DispatchGateError::BriefLimit(error)) if error.message == "delegated input exceeds -1 bytes (16); refusing rather than truncating"),
            "{:?}",
            prepare(&options, &negative).err()
        );
        symlink(&brief, root.join("linked.json")).unwrap();
        let nested = root.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join(".git"), "synthetic marker").unwrap();
        fs::write(nested.join("brief.json"), SAMPLE).unwrap();
        symlink(&nested, root.join("linked-dir")).unwrap();
        for path in [
            "linked.json",
            "linked-dir/brief.json",
            "nested/brief.json",
            "nested/../brief.json",
            "../outside.json",
        ] {
            refused(prepare(&json!({"dispatch_brief":path}), &default), 2, SCOPE);
        }

        let agent = root.join(".claude/agents/sample-agent.md");
        fs::create_dir_all(agent.parent().unwrap()).unwrap();
        let policy = Policy::resolve(&json!({}));
        let route = || account_agent_route(root, "sample-agent", &policy, None, None, None, None);
        symlink(&brief, &agent).unwrap();
        refused(route(), 2, SCOPE);
        fs::remove_file(&agent).unwrap();
        fs::write(&agent, " ".repeat(LIMIT + 1)).unwrap();
        assert!(
            matches!(route(), Err(DispatchGateError::Brief(error)) if error.kind == "ValueError")
        );
        fs::write(root.join(".claude/.git"), "synthetic marker").unwrap();
        refused(route(), 2, SCOPE);
    }

    #[test]
    fn account_route_reads_only_selected_definitions() {
        let fixture = Fixture::new();
        let root = &fixture.project;
        let claude = root.join(".claude/agents/sample-agent.md");
        let codex = root.join(".codex/agents/sample-agent.toml");
        for path in [&claude, &codex] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        let definition = b"---\r\nexecution_backend: claude\r\ndisallowedTools: [Write, Edit]\r\n---\r\nSample.\r\n";
        fs::write(&claude, definition).unwrap();
        symlink(&claude, &codex).unwrap();
        let native = LocalConfig::parse(r#"{"native_policy":{"version":1,"agent_route":{
            "source":"claude","criteria":"default","backend":"codex","sandbox":"unset","invalid_lock":"empty"
        }}}"#).unwrap().native_policy().unwrap().unwrap();
        let policy = Policy::resolve(&json!({}));
        for (selection, backend) in [(None, "claude"), (Some(&native), "codex")] {
            let (route, _) =
                account_agent_route(root, "sample-agent", &policy, selection, None, None, None)
                    .unwrap();
            let route = route.unwrap();
            assert_eq!(route["execution_backend"], backend);
            assert_eq!(route["sandbox"], "read-only");
            assert_eq!(route["definition_sha256"], sha256_bytes(definition));
        }

        fs::remove_file(&codex).unwrap();
        fs::write(&codex, "developer_instructions = 'Sample.'").unwrap();
        fs::remove_file(&claude).unwrap();
        symlink(&codex, &claude).unwrap();
        let native = LocalConfig::parse(r#"{"native_policy":{"version":1,"agent_route":{
            "source":"codex","criteria":"default","backend":"codex","sandbox":"read_only","invalid_lock":"empty"
        }}}"#).unwrap().native_policy().unwrap().unwrap();
        refused(
            account_agent_route(
                root,
                "sample-agent",
                &policy,
                Some(&native),
                None,
                None,
                None,
            ),
            2,
            SCOPE,
        );

        // The double opt-in route hashes normalized newlines, as the legacy reader does.
        fs::remove_file(&codex).unwrap();
        fs::write(&codex, "developer_instructions = 'Sample.'\r\n").unwrap();
        fs::remove_file(&claude).unwrap();
        fs::write(&claude, definition).unwrap();
        let native = LocalConfig::parse(r#"{"native_policy":{"version":1,"agent_route":{
            "source":"codex","criteria":"default","backend":"codex","sandbox":"double_opt_in","invalid_lock":"empty"
        }}}"#).unwrap().native_policy().unwrap().unwrap();
        let (route, _) = account_agent_route(
            root,
            "sample-agent",
            &policy,
            Some(&native),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            route.unwrap()["definition_sha256"],
            sha256_bytes(b"developer_instructions = 'Sample.'\n")
        );

        // An absent declarative definition falls back before the lock is parsed.
        fs::remove_file(&codex).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join("config/model-routing.lock.json"), "{").unwrap();
        let native = LocalConfig::parse(r#"{"native_policy":{"version":1,"agent_route":{
            "source":"codex","criteria":"default","backend":"codex","sandbox":"read_only","invalid_lock":"error"
        }}}"#).unwrap().native_policy().unwrap().unwrap();
        let (route, _) = account_agent_route(
            root,
            "sample-agent",
            &policy,
            Some(&native),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(route.unwrap()["execution_backend"], "claude");
    }

    #[test]
    fn account_route_invalid_agent_keeps_native_diagnostic() {
        let fixture = Fixture::new();
        let policy = Policy::resolve(&json!({}));
        let name = "sample\u{00a0}agent";
        let native = handoff_packet::executor_policy::agent_route(&fixture.project, name, &policy)
            .unwrap_err();
        assert_eq!(native, "invalid target_agent: 'sample\u{00a0}agent'");
        assert!(matches!(
            account_agent_route(&fixture.project, name, &policy, None, None, None, None),
            Err(DispatchGateError::Policy(error)) if error == native
        ));
    }

    #[test]
    fn account_worker_attempt_carries_group_witness() {
        let plain = local(json!({"name":"base_v1"}), json!({}));
        let policy = Policy::resolve(&json!({}));
        let options = json!({"dispatch_brief":"brief.json"});
        for (goal, definition) in [
            ("  Sample goal.  ", None),
            (
                " \tSample \u{2603}\nsecond line.\r\n ",
                Some(
                    "---\nexecution_backend: codex\ndisallowedTools: [Write, Edit]\n---\nSample instructions.\n",
                ),
            ),
        ] {
            let fixture = Fixture::new();
            fixture.decoys();
            let root = &fixture.project;
            let (codex, _) = provision(&fixture);
            let provider = VerifiedCodex::verify(&fixture.home).unwrap();
            let commit = fixture
                .command("/usr/bin/git")
                .current_dir(root)
                .args([
                    "-c",
                    "user.name=Sample",
                    "-c",
                    "user.email=sample@example.invalid",
                    "commit",
                    "--allow-empty",
                    "-qm",
                    "Synthetic seed",
                ])
                .output()
                .unwrap();
            assert!(commit.status.success(), "{commit:?}");
            let mut seed: Value = serde_json::from_str(SAMPLE).unwrap();
            seed["expanded_goal"] = json!(goal);
            if let Some(definition) = definition {
                let agent = root.join(".claude/agents/sample-agent.md");
                fs::create_dir_all(agent.parent().unwrap()).unwrap();
                fs::write(&agent, definition).unwrap();
            }
            let brief_path = root.join("brief.json");
            fs::write(&brief_path, seed.to_string()).unwrap();
            let native = plain.native_policy().unwrap().unwrap();
            let rejection = native.brief_profile.unwrap().load(&brief_path).unwrap_err();
            assert!(
                rejection.message.contains("verification_commands"),
                "{rejection:?}"
            );

            // The legacy native route's plain brief path accepts this v2 file
            // and feeds the stripped goal to both rendering and transport.
            let routing = fixture.root.join("routing.json");
            let policy_warning = format!(
                "[mir policy] {} (delegation): invalid mode",
                routing.display()
            );
            fs::write(&routing, r#"{"mode":"sample-parity-policy"}"#).unwrap();
            assert_eq!(routing.canonicalize().unwrap(), routing);
            assert!(fs::symlink_metadata(&routing).unwrap().is_file());
            assert!(!root.join("config/model-routing.lock.json").exists());
            let pin = fixture.root.join("parity-query");
            shared_program::link(env!("CARGO_BIN_EXE_executor-query"), &pin);
            let registry_before = fs::read(root.join("tasks/jobs.db")).unwrap();
            let output = fixture
                .command(pin)
                .current_dir(root)
                .arg("--home-root")
                .arg(root)
                .args([
                    "execute",
                    "--dispatch",
                    "--dispatch-brief=brief.json",
                    "--no-expect-changes",
                    "--model=sample-model",
                    "--reasoning-effort=medium",
                ])
                .env("MIR_SUB_AGENT_POLICY", &routing)
                .env("CODEX_BIN", &codex)
                .env("MIR_CODEX_MAIN", "1")
                .env("MIR_EXECUTOR_PYTHON", fixture.root.join("path/python"))
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            if definition.is_none() {
                assert!(output.stdout.is_empty(), "{output:?}");
                assert_eq!(output.stderr, b"[mir_executor] DispatchBrief error: no definition for target agent 'sample-agent'\n");
                assert_eq!(
                    fs::read(root.join("tasks/jobs.db")).unwrap(),
                    registry_before
                );
                assert!(!fixture.root.join("tmp/provider-wire").exists());
                continue;
            }
            assert_eq!(
                output.stdout,
                b"[DISPATCH] status=completed attempts=1 fell_back=False reason=None\n\
                  [FINALIZE] action=blocked reason='no-verification-commands (fail-closed)' merged=[]\n"
            );
            let stderr = format!("{policy_warning}\n{policy_warning}\n");
            assert_eq!(output.stderr, stderr.as_bytes(), "{output:?}");
            let expected = fs::read(fixture.root.join("tmp/provider-wire"))
                .unwrap_or_else(|error| panic!("{error}: {output:?}"));
            let messages: Vec<_> = expected
                .split(|&byte| byte == b'\n')
                .filter(|line| !line.is_empty())
                .map(|line| serde_json::from_slice::<Value>(line).unwrap())
                .collect();
            let message = |method| {
                messages
                    .iter()
                    .find(|item| item["method"] == method)
                    .unwrap()
            };
            message("initialize");
            message("turn/start");
            let thread = message("thread/start");
            assert_eq!(
                thread["params"]["sandbox"],
                if definition.is_some() {
                    "read-only"
                } else {
                    "workspace-write"
                }
            );
            let job_tree = Path::new(thread["params"]["cwd"].as_str().unwrap());
            assert!(job_tree.starts_with(fixture.root.join("tmp")));
            let artifacts: Vec<_> = fs::read_dir(root.join("tasks/dispatch"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            assert_eq!(artifacts.len(), 1);
            let legacy_prompt = fs::read(artifacts[0].join("brief.md")).unwrap();

            let checked = prepare_account_brief(root, root, &options, &plain).unwrap();
            assert_eq!(checked.prompt().as_bytes(), legacy_prompt);
            let (route, _) = account_agent_route(
                root,
                checked.target_agent(),
                &policy,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let job = create_account_dispatch_worktree(root, SWEEP_TREE, checked.prompt()).unwrap();
            let held = recheck_account_worktree(root, &job).unwrap();
            let tmp = job.path.join(".mir-dispatch/tmp");
            fs::write(tmp.join("count-spawns"), "").unwrap();
            let mut request = CodexRequest::new(checked.prompt(), &job.path);
            request.agent_route = route.as_ref();
            request.model = Some("sample-model");
            request.reasoning_effort = Some("medium");
            let (attempt, _group) = run(
                root,
                &provider,
                &request,
                &held,
                "codex",
                None,
                "sample-attempt",
            )
            .unwrap();
            assert_eq!(
                fs::read_to_string(tmp.join("provider-wire")).unwrap(),
                String::from_utf8(expected)
                    .unwrap()
                    .replace(job_tree.to_str().unwrap(), job.path.to_str().unwrap())
            );
            assert_eq!(
                fs::read_to_string(tmp.join("transport-spawns")).unwrap(),
                "spawn\n"
            );
            assert_matches_legacy(&fixture, &codex, &request, &attempt);
            fixture.untouched();
        }
    }

    fn assert_matches_legacy(
        fixture: &Fixture,
        codex: &Path,
        request: &CodexRequest<'_>,
        attempt: &CodexAttempt,
    ) {
        use handoff_packet::executor_dispatch_provider::{codex_attempt, codex_call_options};
        let mut command = fixture.command(codex);
        command
            .arg("app-server")
            .current_dir(request.cwd)
            .env("TMPDIR", request.cwd.join(".mir-dispatch/tmp"));
        let oracle = request.cwd.join(".mir-dispatch/oracle.jsonl");
        let expected = codex_attempt(
            command,
            codex_call_options(&fixture.project, request).unwrap(),
            Duration::from_secs(5),
            Duration::from_secs(1),
            Some(&oracle),
        )
        .unwrap();
        assert_eq!(attempt, &expected);
        let frames = |path: &Path| {
            let raw = fs::read_to_string(path).unwrap();
            assert!(raw.ends_with('\n'));
            raw.split_inclusive('\n')
                .map(|line| {
                    let (head, tail) = line.split_once("\"duration_s\": ").unwrap();
                    let (duration, tail) = tail.split_once(',').unwrap();
                    assert!(serde_json::from_str::<Value>(duration).unwrap().is_number());
                    format!("{head}\"duration_s\": 0,{tail}")
                })
                .collect::<String>()
        };
        let actual = frames(&request.cwd.join(".mir-dispatch/events.jsonl"));
        assert_eq!(actual, frames(&oracle));
        let literal = if request.cwd.join(".mir-dispatch/tmp/rpc-fail").exists() {
            concat!(
                r#"{"transport": "app-server", "event": "progress", "duration_s": 0, "method": "sample/progress"}"#,
                "\n",
                r#"{"exit_code": 1, "duration_s": 0, "error_sig": "05d9e1df1eb3", "transport": "app-server", "threadId": null, "lane_unavailable": false}"#,
                "\n",
            )
        } else {
            concat!(
                r#"{"transport": "app-server", "event": "progress", "duration_s": 0, "method": "turn/completed"}"#,
                "\n",
                r#"{"exit_code": 0, "duration_s": 0, "error_sig": "", "transport": "app-server", "threadId": "sample-thread", "lane_unavailable": false}"#,
                "\n",
            )
        };
        assert_eq!(actual, literal);
    }

    #[test]
    fn account_dispatch_sink_frames_match_legacy() {
        let fixture = Fixture::new();
        let (codex, _) = provision(&fixture);
        let provider = VerifiedCodex::verify(&fixture.home).unwrap();
        let job = allocate(&fixture);
        let held = recheck_account_worktree(&fixture.project, &job).unwrap();
        fs::write(job.path.join(".mir-dispatch/tmp/rpc-fail"), "").unwrap();
        let request = CodexRequest::new("Sample goal.", &job.path);
        let (attempt, _group) = run(
            &fixture.project,
            &provider,
            &request,
            &held,
            "codex",
            None,
            "sample-attempt",
        )
        .unwrap();
        assert_eq!(attempt.exit_code, 1);
        assert_eq!(attempt.stderr, "sample RPC failure");
        assert_matches_legacy(&fixture, &codex, &request, &attempt);
    }
}
