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
#[path = "support/executable.rs"]
mod executable;
#[path = "support/quiet_git.rs"]
mod quiet_git;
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
        quiet_git::quiet(&project.join(".git"));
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
        executable::write(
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
        executable::write(&query, RECORDER).unwrap();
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
    // Beside a file in the account file's place a lock adds its own routes; an unreadable one is named.
    fs::write(target.join("config/model-routing.lock.json"), "{").unwrap();
    let output = fixture.run(&["policy-resolve", "--category=unit", "--repo-root=../target"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("target-model"));
    let line = String::from_utf8(output.stderr).unwrap();
    assert!(
        line.ends_with("model-routing.lock.json (routes): cannot be read as one JSON object\n")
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
    const USAGE: &str = "usage: mir executor [--jobs-db PATH]\n                    {execute,status,result,cancel,list-jobs} ...\n";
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
        for gone in ["--dispatch", "backend", "python", "resume", "sweep"] {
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
    executable::copy(fixture.home.join(BIN).join("executor-query"), &copy).unwrap();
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
    let fixture = Fixture::new();
    fixture.decoys();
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
    fixture.decoys();
    for args in [
        &[][..],
        &["unknown"][..],
        &["--jobs-db", "status"][..],
        &["resume"][..],
        &["resume", "--job-id=sample-job"][..],
        &["resume", "--job-id=sample-job", "--timeout=15"][..],
        &["resume", "--help"][..],
        &["--jobs-db=tasks/jobs.db", "resume", "--job-id=sample-job"][..],
        &["sweep"][..],
        &["sweep", "--apply"][..],
        &["sweep", "--help"][..],
        &["--jobs-db=tasks/jobs.db", "sweep", "--grace-seconds=1"][..],
    ] {
        refusal(
            fixture.run(args),
            2,
            "mir executor: expected a supported executor subcommand\n",
        );
    }
    fixture.untouched();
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
        "mir: this mir has no executor; the one of an account is bin/mir of the installed plugin mir-lifecycle-hooks\n",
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
        "mir: this mir has no executor; the one of an account is bin/mir of the installed plugin mir-lifecycle-hooks\n",
    );
}

const SWEEP_RUNNING: &str = "11111111111111111111111111111111";
const SWEEP_EXPIRED: &str = "22222222222222222222222222222222";

impl Fixture {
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

fn sweep_report(output: Output) -> Value {
    serde_json::from_str(&success(output, "\"terminal_artifacts\"")).unwrap()
}

fn supply_bound(output: Output, member: &str, bound: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(member) && stderr.contains(bound),
        "{stderr}"
    );
}

#[test]
fn account_executor_stops_at_nearest_git_marker() {
    let fixture = Fixture::new();
    let nested = fixture.project.join("nested");
    fs::create_dir(&nested).unwrap();
    let marker = nested.join(".git");
    symlink(fixture.project.join(".git"), &marker).unwrap();
    let run = || fixture.invocation(&nested, STATUS).output().unwrap();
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
fn account_executor_bounds_the_supply() {
    let fixture = Fixture::new();
    let receipt = fixture.receipt();
    let mut padded = serde_json::to_vec(&receipt).unwrap();
    padded.resize(1_048_577, b' ');
    fs::write(fixture.home.join("active.json"), padded).unwrap();
    supply_bound(fixture.run(STATUS), "active.json", "1048576");
    let mut oversized = receipt.clone();
    oversized["native_artifacts"]["executor-query"]["targets"][target_triple().unwrap()]["size"] =
        json!(268_435_457);
    fixture.write_receipt(&oversized);
    supply_bound(fixture.run(STATUS), "executor-query", "268435456");
    fixture.write_receipt(&receipt);
    success(fixture.run(STATUS), "job_id=sample-job");
}

/// The account command has no `sweep`; this is the program of a project's own copy.
#[test]
fn project_sweep_orders_tied_artifact_diagnostics() {
    let fixture = Fixture::new();
    fixture.sweep_job(SWEEP_RUNNING, &fixture.project, "completed", Some("bad"));
    fixture.sweep_job(SWEEP_EXPIRED, &fixture.project, "completed", Some("bad"));
    let db = rusqlite::Connection::open(fixture.project.join("tasks/jobs.db")).unwrap();
    for schema in [
        "CREATE INDEX diagnostic_order ON jobs(repo_root, started_at DESC, job_id DESC);",
        "DROP INDEX diagnostic_order;",
    ] {
        db.execute_batch(schema).unwrap();
        assert_eq!(
            sweep_report(fixture.pinned(&["sweep"]).output().unwrap())["terminal_artifacts"]["errors"],
            json!([
                format!("unparseable completed_at for {SWEEP_EXPIRED}"),
                format!("unparseable completed_at for {SWEEP_RUNNING}")
            ])
        );
    }
}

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
