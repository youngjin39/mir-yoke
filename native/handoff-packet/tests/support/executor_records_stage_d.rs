//! `execute --dispatch` and `resume`: a real repository, an offline provider and local hooks.
use super::{
    Rows, Scratch, chmod, executable, first_difference, git, hex, load, mode_text, os, package,
    python, real_git, relative, replay, rows_of, run, selectors, system_path, unhex, walk,
};
use handoff_packet::user_runtime_install::sha256_bytes as sha256;
use regex::Regex;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

const DISPATCH: Rows = &[
    ("success", "the whole way: worktree, provider, gates, merge"),
    (
        "relative_artifacts",
        "a relative folder for evidence belongs to the root",
    ),
    ("claude_success", "the other provider"),
    (
        "claude_invalid_timeout",
        "a bad time is refused before a worktree",
    ),
    ("review_reject", "the reviewer says no"),
    ("hook_failure", "a hook after the run fails"),
    ("finalize_rollback", "a broken merge is taken back"),
    ("provider-failure", "the provider ends with an error"),
    (
        "provider-timeout",
        "the provider takes too long and keeps its own exit code",
    ),
    ("provider-retry-success", "the second attempt succeeds"),
    ("provider-no-change", "an expected change is missing"),
    ("verify-fail", "a verifier says no"),
    ("no-expect-changes", "no change was expected"),
    ("default-artifacts", "the folder that nobody named"),
    ("artifacts-file", "a file where the evidence must go"),
    ("artifacts-symlink", "evidence behind a link"),
    ("brief-missing", "no brief"),
    ("brief-target-invalid", "a brief with a wrong field"),
    ("render-invalid", "a hook renders no text"),
    ("validate-failure", "a hook refuses the brief"),
    ("pre-execute-refusal", "a hook refuses the command"),
    ("writer-refusal", "a hook refuses the writer"),
    ("event-failure", "a hook refuses the job"),
    (
        "local-disabled",
        "switched-off hooks are not called and need no interpreter",
    ),
    ("crossroot", "another repository without a commit"),
    (
        "crossroot-deny",
        "a refusal of another root comes before its hooks are imported",
    ),
    ("db-update-abort", "the database refuses the end of the job"),
    ("argv-bad-backend", "a provider that does not exist"),
    ("argv-unknown-change", "a change that the ledger lacks"),
    ("argv-identity", "a change of the ledger is moved"),
    ("argv-nonutf8", "an argument that is no text"),
    ("fault-worktree-add", "git refuses the worktree"),
    (
        "fault-private-evidence-directory",
        "the place of the brief is taken",
    ),
    (
        "fault-cleanup-remove",
        "the worktree stays, the merge counts",
    ),
    ("fault-cleanup-branch", "the branch stays, the merge counts"),
    (
        "fault-verification-cleanup",
        "the worktree of the verifiers stays",
    ),
    (
        "fault-finalize-lock-timeout",
        "somebody else merges at the time",
    ),
    ("fault-review-pass", "the reviewer says yes"),
    ("fault-provider-hook-blocked", "a hook blocks the result"),
    (
        "fault-provider-hook-invalid",
        "a hook gives back a foreign object",
    ),
    (
        "fault-parser-extension-computed",
        "a hook adds an option under a computed name",
    ),
    ("fault-parser-extension-refusal", "the parser hook fails"),
    (
        "fault-late-event",
        "a hook that fails after the merge is only reported",
    ),
    ("fault-identity-refusal", "the identity hook fails"),
    ("fault-identity-invalid", "the identity is no text"),
    ("fault-render-exception", "a hook fails while it renders"),
    (
        "fault-artifacts-parent-swap-to-outside",
        "evidence never leaves the folder that was checked",
    ),
];
const RESUME: Rows = &[
    ("dispatch-review_reject", "a review after a resume"),
    (
        "dispatch-artifacts-file",
        "a file where the evidence must go",
    ),
    ("dispatch-brief-missing", "the saved brief is gone"),
    (
        "dispatch-validate-failure",
        "a hook refuses the saved brief",
    ),
    ("dispatch-pre-execute-refusal", "a hook refuses the resume"),
    ("dispatch-writer-refusal", "a hook refuses the writer"),
    (
        "dispatch-fault-branch-collision",
        "no job is made, so no job event is sent",
    ),
    (
        "dispatch-fault-parser-extension-refusal",
        "the parser hook fails before the job is read",
    ),
    (
        "dispatch-fault-identity-refusal",
        "the identity is not asked again",
    ),
    (
        "dispatch-fault-artifacts-parent-swap-to-outside",
        "evidence never leaves the folder that was checked",
    ),
    ("v2", "a job with saved options"),
    ("legacy", "a job from the time before saved options"),
    ("missing-job", "no such job"),
    ("missing-brief-path", "a job that was no dispatch"),
    ("cancel-requested", "an old cancellation is cleared"),
    ("stale-lease", "an old worktree is left alone"),
    ("saved-root-gone", "the saved root is gone"),
    (
        "saved-backend-invalid",
        "a provider that does not exist gives way to the policy",
    ),
    ("options-malformed", "saved options that are no JSON"),
    ("options-array", "saved options that are no object"),
    ("options-digest-missing", "a saved brief without a digest"),
    ("options-digest-invalid", "a brief that has changed"),
    ("options-path-number", "a saved folder that is a number"),
    ("options-timeout-invalid", "a saved time that is no number"),
    ("options-allow-null", "a saved list that is nothing"),
    ("timeout-override", "the time of the command line wins"),
    ("brief-relative", "a relative brief belongs to the root"),
    ("ledger-valid", "the ledger of the saved change is moved"),
    ("ledger-missing", "the ledger is gone"),
    ("ledger-array", "the ledger is no object"),
    (
        "ledger-revalidation",
        "the ledger is read again after the provider",
    ),
    ("crossroot-saved", "the job runs in its saved root"),
    ("crossroot-denied", "a refusal of the saved root"),
    ("config-malformed", "a configuration that is no JSON"),
    ("local-source-directory", "a folder in place of the hooks"),
    ("native-policy-invalid", "a policy of another version"),
    (
        "native-policy-base",
        "a policy checks the brief without Python",
    ),
    ("db-readonly-directory", "a read-only folder"),
    ("db-update-abort", "the database refuses the new attempt"),
    ("db-symlink", "a database behind a link"),
    ("db-parent-file", "a file where a folder must be"),
    ("argv-missing-id", "the identity is needed"),
    ("argv-missing-value", "the identity has no value"),
    ("argv-unknown", "an unknown option"),
    ("argv-nonutf8-id", "an identity that is no text"),
    ("argv-duplicate-id", "the last identity counts"),
    ("argv-bad-timeout", "a time that is no number"),
    ("argv-root-missing", "a root that is not there"),
    ("argv-root-file", "a root that is a file"),
    (
        "argv-trailing-db",
        "the database is named before the command",
    ),
    (
        "argv-preliminary-job-after-invalid",
        "a missing value is told before a bad one",
    ),
    (
        "argv-preliminary-root-abbrev",
        "a short form of the root option",
    ),
    (
        "argv-preliminary-db-equals",
        "a short form with its value goes on to the next check",
    ),
];

fn dispatch_records() -> &'static Value {
    static FOUND: OnceLock<Value> = OnceLock::new();
    FOUND.get_or_init(|| {
        load(
            include_str!("../../../../tests/fixtures/executor_dispatch_stage_d.json"),
            1,
        )
    })
}
fn resume_records() -> &'static Value {
    static FOUND: OnceLock<Value> = OnceLock::new();
    FOUND.get_or_init(|| {
        load(
            include_str!("../../../../tests/fixtures/executor_resume_stage_d.json"),
            1,
        )
    })
}
fn case_of(records: &'static Value, name: &str) -> &'static Value {
    records["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["name"] == name)
        .unwrap()
}
/// The offline provider: one of the records holds its text, because a target root is compared whole.
fn server() -> String {
    let files = &case_of(resume_records(), "crossroot-saved")["expected"]["effects"]["files"];
    let text = unhex(files["target/server.py"]["hex"].as_str().unwrap());
    String::from_utf8(text).unwrap()
}
/// A provider that answers every review in one way.
fn reviewer(answer: &str) -> String {
    let text = server();
    let start = text.find("        if review:\n").unwrap();
    let end = start + text[start..].find("        else:\n").unwrap();
    format!(
        "{}        if review:\n            text = '{answer}'\n{}",
        &text[..start],
        &text[end..]
    )
}
const CLAUDE: &str = "#!/usr/bin/env python3
import os
from pathlib import Path
root = Path(os.environ['EXECUTE_FIXTURE_ROOT'])
with (root / 'provider-methods').open('a') as stream:
    stream.write('claude-headless\\n')
Path('code.txt').write_text('delegated change\\n')
print('offline dispatch complete')
";
/// Every hook writes down that it was called; the receipt must be there before the first import.
const HOOKS: &str = r#"import json
import os
from pathlib import Path
from contextlib import contextmanager
ROOT = Path(__file__).resolve().parents[2]
assert Path(os.environ['MIR_EXECUTOR_OWNED_RECEIPT']).read_bytes() == b'owned'
def record(event, payload=None):
    with (ROOT / 'hook-events').open('a') as stream:
        stream.write(json.dumps([event, payload], default=str, sort_keys=True) + '\n')
def pre_execute(args, root):
    record('pre_execute')
@contextmanager
def writer_scope(root):
    record('writer_enter')
    try:
        yield
    finally:
        record('writer_exit')
def on_job_event(event, payload):
    record(event, {key: value for key, value in payload.items() if key != 'args'})
def after_run(worktree, attempt, result):
    if os.environ['DISPATCH_FIXTURE_MODE'] == 'hook_failure':
        raise RuntimeError('offline after_run failure')
def after_provider_call(result, metadata):
    with (ROOT / 'provider-diagnostics').open('a') as stream:
        stream.write(json.dumps({'stderr': result.stderr,
            'error_sig': getattr(result, 'error_sig', '')}) + '\n')
"#;
/// What the hooks of one row do in place of the text above.
fn hook(name: &str) -> &'static str {
    match name {
        "render-invalid" => "def render_brief(*args):\n    return 3\n",
        "validate-failure" => {
            "def validate_brief(*args):\n    raise ValueError('offline validation')\n"
        }
        "pre-execute-refusal" => {
            "def pre_execute(*args):\n    raise ValueError('offline refusal')\n"
        }
        "writer-refusal" => {
            "@contextmanager
def writer_scope(*args):
    raise ValueError('offline writer')
    yield
"
        }
        "event-failure" => "def on_job_event(*args):\n    raise ValueError('offline event')\n",
        "crossroot-deny" | "crossroot-denied" => {
            "def authorize_target(*args):\n    raise ValueError('offline target denied')\n"
        }
        "ledger-revalidation" => {
            "def after_provider_call(result, metadata):
    path = ROOT / 'tasks/tdd.json'
    data = json.loads(path.read_text())
    data['changes'][0]['categories']['unit']['status'] = 'not_applicable'
    path.write_text(json.dumps(data))
"
        }
        "fault-branch-collision" => {
            "_fault_event = on_job_event
def on_job_event(event, payload):
    _fault_event(event, payload)
    if event == 'job_inserted':
        raise ValueError('a resume has no new job')
"
        }
        "fault-finalize-lock-timeout" => {
            "@contextmanager
def writer_scope(root):
    import fcntl
    lock = ROOT / '.mir' / 'dispatch-finalize.lock'
    lock.parent.mkdir(exist_ok=True)
    with lock.open('a+') as stream:
        fcntl.flock(stream.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        (ROOT / 'fault-lock-held').touch()
        try:
            yield
        finally:
            fcntl.flock(stream.fileno(), fcntl.LOCK_UN)
"
        }
        "fault-provider-hook-blocked" => {
            "def after_provider_call(result, metadata):
    from dataclasses import replace
    return replace(result, exit_code=9, retryable=False, blocked_reason='offline budget')
"
        }
        "fault-provider-hook-invalid" => "def after_provider_call(*args):\n    return object()\n",
        "fault-parser-extension-computed" => {
            "def _offline_options(parser):
    parser.add_argument('--offline-option')
globals()['register_' + 'execute_options'] = _offline_options
"
        }
        "fault-parser-extension-refusal" => {
            "def register_execute_options(parser):\n    raise ValueError('offline parser')\n"
        }
        "fault-late-event" => {
            "_fault_event = on_job_event
def on_job_event(event, payload):
    _fault_event(event, payload)
    if event == 'dispatch_finalized':
        raise ValueError('offline late event')
"
        }
        "fault-identity-refusal" => {
            "def job_identity(*args):\n    raise ValueError('offline identity')\n"
        }
        "fault-identity-invalid" => "def job_identity(*args):\n    return object()\n",
        "fault-render-exception" => {
            "def render_brief(*args):\n    raise RuntimeError('offline render')\n"
        }
        "fault-artifacts-parent-swap-to-outside" => {
            "def after_run(worktree, attempt, result):
    parent = ROOT / 'artifact-container'
    parent.rmdir()
    parent.symlink_to(ROOT / 'fault-outside', target_is_directory=True)
    (ROOT / 'fault-parent-swapped').touch()
"
        }
        _ => "",
    }
}
/// A git that refuses one command, or puts something in the way of the next step.
const GIT_WRAPPER: &str = r#"#!/usr/bin/env python3
import json
import os
import subprocess
import sys
from pathlib import Path
root = Path(os.environ['EXECUTE_FIXTURE_ROOT'])
real = os.environ['DISPATCH_FAULT_REAL_GIT']
mode = os.environ['DISPATCH_FIXTURE_MODE']
args = sys.argv[1:]
command = list(args)
while command and command[0] == '-C':
    command = command[2:]
while command and command[0] == '--literal-pathspecs':
    command = command[1:]
def marker(event):
    with (root / 'fault-git-events').open('a') as stream:
        stream.write(json.dumps([event, command]) + '\n')
add = command[:2] == ['worktree', 'add'] and any(
    value.startswith('mir-dispatch/') for value in command)
remove = command[:2] == ['worktree', 'remove']
verify = any('mir-verify-' in value for value in command)
if (mode == 'fault-worktree-add' and add
        or mode == 'fault-cleanup-remove' and remove and not verify
        or mode == 'fault-verification-cleanup' and remove and verify
        or mode == 'fault-cleanup-branch' and command[:2] == ['branch', '-D']):
    marker('refused')
    print('offline git fault', file=sys.stderr)
    sys.exit(73)
if mode == 'fault-private-evidence-directory' and add:
    result = subprocess.run([real, *args], check=False)
    if result.returncode:
        sys.exit(result.returncode)
    evidence = Path(command[-2]) / '.mir-dispatch'
    evidence.mkdir(exist_ok=True)
    (evidence / 'brief.md').mkdir()
    marker('evidence-blocker')
    sys.exit(0)
os.execv(real, [real, *args])
"#;

/// One synthetic home and the command that runs in it.
struct Stage {
    home: PathBuf,
    env: BTreeMap<&'static str, OsString>,
    argv: Vec<OsString>,
    config: Value,
    provider: String,
    local: String,
}
fn script(path: &Path, text: &str) {
    executable::write(path, text).unwrap();
    chmod(path, 0o755);
}
/// A repository with a brief, a ledger, the hooks and the provider.
fn seed_repository(home: &Path) {
    fs::create_dir(home).unwrap();
    git(home, &["init", "-q"]);
    package(home);
    for folder in ["tasks", "config"] {
        fs::create_dir(home.join(folder)).unwrap();
    }
    for (name, text) in [
        ("offline-policy.json", "{}\n"),
        ("tasks/tdd.json", super::direct::LEDGER),
        ("prompt.txt", "offline fixture"),
        ("brief.json", "{\"expanded_goal\":\"offline fixture\"}"),
        (".gitignore", "*\n!code.txt\n!.gitignore\n"),
        ("code.txt", "initial\n"),
    ] {
        fs::write(home.join(name), text).unwrap();
    }
    for args in [
        &["config", "user.name", "Fixture"][..],
        &["config", "user.email", "fixture@example.invalid"],
        &["add", "code.txt", ".gitignore"],
        &["commit", "-qm", "offline fixture"],
    ] {
        git(home, args);
    }
}
fn write_programs(home: &Path, provider: &str, local: &str, config: &Value) {
    fs::write(home.join("server.py"), provider).unwrap();
    script(
        &home.join("fake-codex"),
        &format!("#!/usr/bin/env python3\n{provider}"),
    );
    let hooks = home.join("tools/mir_executor/local.py");
    fs::write(hooks, format!("{HOOKS}{local}")).unwrap();
    fs::write(
        home.join("config/mir-executor.local.json"),
        config.to_string(),
    )
    .unwrap();
}
fn verifiers(code: &str) -> Value {
    json!({"offline": [python(), "-c", code]})
}
impl Stage {
    /// The seed of a dispatch; `name` is also the mode of the provider.
    fn new(home: PathBuf, name: &str) -> Self {
        seed_repository(&home);
        let bin = home.join("fake-bin");
        fs::create_dir(&bin).unwrap();
        symlink(home.join("fake-codex"), bin.join("codex")).unwrap();
        script(&bin.join("claude"), "#!/bin/sh\nexit 99\n");
        let mut path = bin.clone().into_os_string();
        path.push(":");
        path.push(system_path());
        let folder = home.clone().into_os_string();
        let env = BTreeMap::from([
            ("PATH", path),
            ("HOME", folder.clone()),
            ("USERPROFILE", folder.clone()),
            ("PYTHONPATH", folder.clone()),
            ("EXECUTE_FIXTURE_ROOT", folder.clone()),
            ("EXECUTE_FIXTURE_MODE", "success".into()),
            ("DISPATCH_FIXTURE_MODE", name.into()),
            ("DISPATCH_FAULT_REAL_GIT", real_git().into()),
            ("TMPDIR", folder),
            ("CODEX_HOME", home.join("codex-home").into()),
            ("CODEX_BIN", home.join("fake-codex").into()),
            (
                "MIR_SUB_AGENT_POLICY",
                home.join("offline-policy.json").into(),
            ),
            ("MIR_CODEX_MAIN", "1".into()),
            ("MIR_EXECUTOR_PYTHON", python().into()),
            ("MIR_EXECUTOR_ARGPARSE_PROG", "-c".into()),
            ("PYTHONIOENCODING", "utf-8:strict".into()),
            ("PYTHONUTF8", "1".into()),
            ("PYTHONDONTWRITEBYTECODE", "1".into()),
            ("COLUMNS", "80".into()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ]);
        let mut argv: Vec<OsString> = ["execute", "--dispatch", "--dispatch-brief"]
            .map(OsString::from)
            .into();
        argv.push(home.join("brief.json").into());
        argv.extend(
            [
                "--model",
                "offline-fixture",
                "--reasoning-effort",
                "medium",
                "--allow-path",
                "code.txt",
                "--verify-cmd",
                "offline",
                "--artifacts-dir",
            ]
            .map(OsString::from),
        );
        argv.push(home.join("artifacts").into());
        let mut stage = Self {
            home,
            env,
            argv,
            config: json!({"verifiers": verifiers("pass"), "require_review": name == "review_reject"}),
            provider: server(),
            local: hook(name).into(),
        };
        stage.vary(name);
        stage
    }
    fn option(&mut self, flag: &str, value: impl Into<OsString>) {
        let at = self.argv.iter().position(|arg| arg == flag).unwrap();
        self.argv[at + 1] = value.into();
    }
    fn more(&mut self, args: &[&str]) {
        self.argv.extend(args.iter().map(OsString::from));
    }
    fn vary(&mut self, name: &str) {
        let home = self.home.clone();
        if name.starts_with("fault-") {
            fs::write(home.join("fault-setup"), format!("{name}\n")).unwrap();
            fs::create_dir(home.join("fault-outside")).unwrap();
            fs::write(
                home.join("fault-outside/canary"),
                "outside must remain unchanged\n",
            )
            .unwrap();
            script(&home.join("fake-bin/git"), GIT_WRAPPER);
        }
        match name {
            "relative_artifacts" => self.option("--artifacts-dir", "artifacts"),
            "claude_success" | "claude_invalid_timeout" => {
                fs::write(home.join("offline-policy.json"), "{\"mode\":\"select\"}").unwrap();
                script(&home.join("fake-claude"), CLAUDE);
                self.env
                    .insert("CLAUDE_BIN", home.join("fake-claude").into());
                self.more(&["--execution-backend", "claude"]);
                if name == "claude_invalid_timeout" {
                    self.more(&["--timeout=-1"]);
                }
            }
            // The checkout of the merge fails in the middle; the file must be put back.
            "finalize_rollback" => script(
                &home.join(".git/hooks/post-checkout"),
                "#!/usr/bin/env python3
from pathlib import Path
import sys
if Path('.git').is_dir() and not Path('checkout-failed').exists():
    Path('checkout-failed').touch()
    Path('code.txt').write_text('partial change\\n')
    sys.exit(1)
",
            ),
            "local-disabled" => {
                self.config["python_local_hooks"] = json!(false);
                self.local = "raise AssertionError('a switched-off hook was imported')\n".into();
                self.env
                    .insert("MIR_EXECUTOR_PYTHON", home.join("missing-python").into());
            }
            "verify-fail" => self.config["verifiers"] = verifiers("raise SystemExit(3)"),
            "no-expect-changes" => self.more(&["--no-expect-changes"]),
            "provider-timeout" => self.more(&["--timeout=1"]),
            "provider-retry-success" => self.more(&["--max-codex-attempts=2"]),
            "default-artifacts" => self.argv.truncate(self.argv.len() - 2),
            "artifacts-file" => fs::write(home.join("artifacts"), "blocker").unwrap(),
            "artifacts-symlink" => {
                fs::create_dir(home.join("outside")).unwrap();
                symlink(home.join("outside"), home.join("artifacts")).unwrap();
            }
            "brief-missing" => fs::remove_file(home.join("brief.json")).unwrap(),
            "brief-target-invalid" => fs::write(
                home.join("brief.json"),
                "{\"expanded_goal\":\"x\",\"target_agent\":3}",
            )
            .unwrap(),
            "crossroot" | "crossroot-deny" => {
                let target = home.join("target");
                fs::create_dir(&target).unwrap();
                git(&target, &["init", "-q"]);
                if name == "crossroot-deny" {
                    // The refused root must not run a line of its own.
                    fs::create_dir_all(target.join("tools/mir_executor")).unwrap();
                    fs::write(
                        target.join("tools/mir_executor/local.py"),
                        "from pathlib import Path\n\
                         Path(__file__).parents[2].joinpath('imported').touch()\n",
                    )
                    .unwrap();
                }
                self.argv.extend(["--repo-root".into(), target.into()]);
            }
            "fault-finalize-lock-timeout" => self.more(&["--finalize-lock-timeout", "0"]),
            "fault-review-pass" => {
                self.config["require_review"] = json!(true);
                self.provider = reviewer(
                    r#"{"findings": [], "reason": "offline approved", "verdict": "pass"}"#,
                );
            }
            "fault-artifacts-parent-swap-to-outside" => {
                fs::create_dir(home.join("artifact-container")).unwrap();
                self.option("--artifacts-dir", home.join("artifact-container/artifacts"));
            }
            _ => (),
        }
    }
    fn run(&self) -> super::Ran {
        write_programs(&self.home, &self.provider, &self.local, &self.config);
        self.launch(&self.home)
    }
    /// The binary claims every command here: the receipt is written, whatever comes next.
    fn launch(&self, home: &Path) -> super::Ran {
        let receipt = self.home.join(".mir/owned-receipt");
        fs::create_dir_all(&receipt).unwrap();
        chmod(&receipt, 0o700);
        let receipt = receipt.join("receipt");
        let mut command = Command::new(env!("CARGO_BIN_EXE_executor-query"));
        command.env_clear();
        selectors(&mut command);
        let ran = run(command
            .envs(&self.env)
            .env("MIR_EXECUTOR_OWNED_RECEIPT", &receipt)
            .arg("--home-root")
            .arg(home)
            .args(&self.argv)
            .current_dir(home));
        assert_eq!(
            fs::read(receipt).unwrap_or_default(),
            b"owned",
            "{}",
            ran.code
        );
        ran
    }
    fn outcome(&self, ran: &super::Ran) -> Value {
        json!({
            "exit": ran.code,
            "stdout_hex": hex(self.text(&ran.stdout).as_bytes()),
            "stderr_hex": hex(self.text(&ran.stderr).as_bytes()),
            "effects": self.snapshot(),
        })
    }
    fn text(&self, bytes: &[u8]) -> String {
        self.normal(std::str::from_utf8(bytes).unwrap())
    }
    /// Take out what changes from run to run: places, identities, times and the digests of
    /// provider errors that contain them.
    fn normal(&self, text: &str) -> String {
        static CLOCKS: OnceLock<Vec<(Regex, &str)>> = OnceLock::new();
        let rules = CLOCKS.get_or_init(|| {
            [
                (r"timed out after [\d.eE+-]+s", "timed out after <clock>s"),
                (r#"mir-wt-[^/\\\s"']+"#, "mir-wt-<temp>"),
                (r#"mir-verify-[^/\s"']+"#, "mir-verify-<temp>"),
                (r"\b[0-9a-f]{32}\b", "<id>"),
                (r"\b[0-9a-f]{40}\b", "<commit>"),
                (
                    r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)",
                    "<timestamp>",
                ),
                (
                    r#"("(?:duration_s|elapsed_seconds|duration_seconds)":\s*)[\d.eE+-]+"#,
                    "$1\"<duration>\"",
                ),
            ]
            .map(|(rule, to)| (Regex::new(rule).unwrap(), to))
            .into()
        });
        let home = self.home.to_str().unwrap();
        let mut text = text.to_owned();
        let calls = fs::read_to_string(self.home.join("provider-diagnostics")).unwrap_or_default();
        for call in calls.lines() {
            let call: Value = serde_json::from_str(call).unwrap();
            let lines: Vec<_> = call["stderr"].as_str().unwrap().lines().collect();
            let tail = lines[lines.len().saturating_sub(20)..].join("\n");
            let digest = &sha256(tail.as_bytes())[..12];
            if call["error_sig"] == digest {
                let plain = rules[0].0.replace_all(&tail, rules[0].1);
                let plain = plain.replace(home, "<root>");
                text = text.replace(digest, &sha256(plain.as_bytes())[..12]);
            }
        }
        text = rules[0].0.replace_all(&text, rules[0].1).into_owned();
        text = text.replace(home, "<root>").replace(python(), "<python>");
        for (rule, to) in &rules[1..] {
            text = rule.replace_all(&text, *to).into_owned();
        }
        text
    }
    fn project(&self, value: Value, key: &str) -> Value {
        match value {
            // The bytes of a file were made plain before they became hexadecimal.
            Value::String(text) if key != "hex" => json!(self.normal(&text)),
            Value::Array(items) => items.into_iter().map(|v| self.project(v, "")).collect(),
            Value::Object(items) => items
                .into_iter()
                .map(|(key, item)| (self.normal(&key), self.project(item, &key)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            Value::Number(_)
                if ["duration_s", "elapsed_seconds", "duration_seconds"].contains(&key) =>
            {
                json!("<duration>")
            }
            other => other,
        }
    }
    fn snapshot(&self) -> Value {
        let home = &self.home;
        let mut files = json!({});
        for path in walk(home) {
            let name = relative(&path, home);
            let parts: Vec<_> = name.split('/').collect();
            let tooling = [
                "tools",
                ".git",
                "config",
                "fake-bin",
                "__pycache__",
                "codex-home",
            ];
            let seeds = [
                "server.py",
                "fake-codex",
                "fake-claude",
                "claude-server.py",
                "offline-policy.json",
                "prompt.txt",
            ];
            if name == ".mir"
                || name.starts_with(".mir/owned-receipt")
                || parts.iter().any(|part| tooling.contains(part))
                || seeds.contains(&parts[0])
            {
                continue;
            }
            let metadata = fs::symlink_metadata(&path).unwrap();
            let mode = metadata.permissions().mode();
            files[&self.normal(name)] = if metadata.is_symlink() {
                json!({"link": self.normal(fs::read_link(&path).unwrap().to_str().unwrap())})
            } else if metadata.is_dir() {
                json!({"directory_mode": mode_text(mode)})
            } else {
                self.file(&path, mode)
            };
        }
        let lines = |text: String| text.lines().map(str::to_owned).collect::<Vec<_>>();
        let log = lines(git(home, &["log", "--all", "--format=%H%x00%P%x00%s"]));
        let commits: Vec<Vec<&str>> = log.iter().map(|l| l.split('\0').collect()).collect();
        let subjects: BTreeMap<_, _> = commits.iter().map(|c| (c[0], self.normal(c[2]))).collect();
        let mut graph: Vec<Value> = commits
            .iter()
            .map(|commit| {
                let parents: Vec<_> = commit[1]
                    .split_whitespace()
                    .map(|p| subjects.get(p).map_or("<external>", |s| s))
                    .collect();
                json!({"subject": subjects[commit[0]], "parents": parents})
            })
            .collect();
        graph.sort_by_key(Value::to_string);
        let format = "--format=%(refname:short) %(objectname)";
        let refs: serde_json::Map<_, _> = lines(git(home, &["for-each-ref", format, "refs/heads"]))
            .iter()
            .map(|line| line.split_once(' ').unwrap())
            .map(|(name, commit)| (self.normal(name), json!(subjects[commit])))
            .collect();
        self.project(
            json!({
                "files": files,
                "worktrees": git(home, &["worktree", "list", "--porcelain"]),
                "branches": git(home, &["branch", "--format=%(refname:short)"]),
                "diff": git(home, &["diff", "HEAD"]),
                "status": git(home, &["status", "--porcelain"]),
                "commit_graph": graph,
                "branch_commits": refs,
            }),
            "",
        )
    }
    fn file(&self, path: &Path, mode: u32) -> Value {
        let mut item = json!({"mode": mode_text(mode)});
        let mut raw = fs::read(path).unwrap();
        if path.extension().is_some_and(|e| e == "db") && raw.starts_with(b"SQLite format 3\0") {
            let db = Connection::open(path).unwrap();
            let mut empty = true;
            item["tables"] = json!({});
            for table in rows_of(&db, "sqlite_master").unwrap().1 {
                if table[0] != "table" {
                    continue;
                }
                let name = table[1].as_str().unwrap();
                let (columns, rows) = rows_of(&db, &format!("\"{name}\"")).unwrap();
                empty &= rows.is_empty();
                item["tables"][name] = rows
                    .into_iter()
                    .map(|row| columns.iter().cloned().zip(row).collect::<Value>())
                    .collect();
            }
            if empty {
                // Without a row every byte is known, up to the version of the library.
                raw[96..100].fill(0);
                item["hex"] = json!(hex(&raw));
            }
        } else {
            item["hex"] = json!(match std::str::from_utf8(&raw) {
                Ok(text) => hex(self.normal(text).as_bytes()),
                Err(_) => hex(&raw),
            });
        }
        item
    }
}

/// Two deliberate differences from the pinned Python executor, made from its own records.
fn expected(records: &'static Value, case: &Value) -> Value {
    let name = case["name"].as_str().unwrap();
    let (prefix, dispatch) = match name.strip_prefix("dispatch-") {
        Some(dispatch) => ("dispatch-", dispatch),
        None => ("", name),
    };
    let mut expected = case["expected"].clone();
    // Started as a module the program has another name in its own messages.
    for (key, value) in case["expected_by_route"]["module"]
        .as_object()
        .into_iter()
        .flatten()
    {
        expected[key] = value.clone();
    }
    if dispatch == "fault-artifacts-parent-swap-to-outside" {
        expected = contained_swap(records, case, &format!("{prefix}artifacts-file"));
    }
    // Evidence of a review names the operation, not the role of an agent. The number of places
    // is fixed, so a new place fails and a missing one, too.
    let places = match dispatch {
        "review_reject" => 3,
        "fault-review-pass" => 2,
        _ => 0,
    };
    let mut found = 0;
    for file in expected["effects"]["files"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        if let Some(text) = file["hex"].as_str() {
            let (old, new) = (
                hex(b"\"provider\": \"codex-final-reviewer\""),
                hex(b"\"provider\": \"operation.review\""),
            );
            found += text.matches(&old).count();
            file["hex"] = json!(text.replace(&old, &new));
        }
        if file["hex"].is_null() {
            file.as_object_mut().unwrap().remove("hex");
        }
    }
    assert_eq!(found, places, "{name}: places that name the reviewer");
    expected
}
/// Python followed a folder that was swapped for a link after its check. The binary refuses at the
/// same write as for a file in that place: only the error and the layout of the input differ.
fn contained_swap(records: &'static Value, case: &Value, refused: &str) -> Value {
    let mut expected = case_of(records, refused)["expected"].clone();
    let files = expected["effects"]["files"].as_object_mut().unwrap();
    files.remove("artifacts");
    for (name, value) in case["expected"]["effects"]["files"].as_object().unwrap() {
        if (name == "artifact-container" || name.starts_with("fault-"))
            && !name.starts_with("fault-outside/artifacts")
        {
            files.insert(name.clone(), value.clone());
        }
    }
    let message = "symlink/reparse point rejected: <root>/artifact-container";
    let events = String::from_utf8(unhex(files["hook-events"]["hex"].as_str().unwrap())).unwrap();
    let events = events
        .replace(
            "[Errno 20] Not a directory: '<root>/artifacts/<id>'",
            message,
        )
        .replace("NotADirectoryError", "ValueError")
        .replace("<root>/artifacts", "<root>/artifact-container/artifacts");
    files["hook-events"]["hex"] = json!(hex(events.as_bytes()));
    let job = &mut files["tasks/jobs.db"]["tables"]["jobs"][0];
    job["stderr"] = json!(message);
    let options = job["dispatch_options_json"].as_str().unwrap();
    job["dispatch_options_json"] =
        json!(options.replace("<root>/artifacts", "<root>/artifact-container/artifacts"));
    expected["stderr_hex"] = json!(hex(
        format!("[mir_executor] dispatch failed: {message}\n").as_bytes()
    ));
    expected
}
fn assert_contained(home: &Path) {
    assert!(home.join("fault-parent-swapped").exists(), "the swap ran");
    let outside: Vec<_> = walk(&home.join("fault-outside"));
    assert_eq!(outside, [home.join("fault-outside/canary")]);
}
fn template() -> &'static [u8] {
    static FOUND: OnceLock<Vec<u8>> = OnceLock::new();
    FOUND.get_or_init(|| {
        let text = include_str!("../../../../tests/fixtures/executor_direct.json");
        let record = load(text, 1);
        unhex(record["template_hex"].as_str().unwrap())
    })
}
fn refuse_updates(path: &Path, event: &str) {
    Connection::open(path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER fixture BEFORE {event} ON jobs
             BEGIN SELECT RAISE(ABORT,'offline fault'); END"
        ))
        .unwrap();
}

#[test]
fn dispatch_records_replay() {
    replay("dispatch", dispatch_records(), DISPATCH, |case, scratch| {
        let name = case["name"].as_str().unwrap();
        let mut stage = Stage::new(scratch.join("home"), name);
        if name == "db-update-abort" {
            let path = stage.home.join("tasks/jobs.db");
            fs::write(&path, template()).unwrap();
            refuse_updates(&path, "UPDATE OF status");
        }
        for extra in case["extra"].as_array().into_iter().flatten() {
            stage.argv.push(os(extra.as_str().unwrap()));
        }
        let ran = stage.run();
        if name.ends_with("swap-to-outside") {
            assert_contained(&stage.home);
        }
        (expected(dispatch_records(), case), stage.outcome(&ran))
    });
}

/// The job that is resumed, with the options that a dispatch saves.
struct Job {
    row: Vec<(&'static str, Value)>,
    options: Vec<(&'static str, Value)>,
}
impl Job {
    fn new(root: &Path) -> Self {
        let brief = root.join("brief.json");
        let digest = sha256(&fs::read(&brief).unwrap_or_else(|_| b"missing".into()));
        Self {
            row: vec![
                ("job_id", json!("resume-fixture")),
                ("change_id", json!("old-dispatch")),
                ("category", json!("unit")),
                ("repo_root", json!(root)),
                ("codex_args", json!("[\"offline fixture\"]")),
                ("timeout_seconds", json!(60)),
                ("status", json!("failed")),
                ("started_at", json!("2000-01-01T00:00:00Z")),
                ("cancel_requested", json!(0)),
                ("dispatch_brief_path", json!(brief)),
                ("execution_backend", json!("codex")),
                ("resolved_model", json!("offline-fixture")),
                ("resolved_reasoning_effort", json!("medium")),
                ("allow_harness_self_modify", json!(0)),
                ("resume_count", json!(0)),
            ],
            options: vec![
                ("dispatch_brief", json!(brief)),
                ("brief_sha256", json!(digest)),
                ("allow_paths", json!(["code.txt"])),
                ("verify_cmds", json!(["offline"])),
                ("expect_changes", json!(true)),
                ("model", json!("offline-fixture")),
                ("reasoning_effort", json!("medium")),
                ("artifacts_dir", json!(root.join("artifacts"))),
            ],
        }
    }
    fn set(&mut self, column: &str, value: Value) {
        put(&mut self.row, column, value);
    }
    fn option(&mut self, key: &'static str, value: Value) {
        if self.options.iter().any(|(name, _)| *name == key) {
            put(&mut self.options, key, value);
        } else {
            self.options.push((key, value));
        }
    }
    /// The saved text has Python's spelling, and a resume must not touch it.
    fn saved(&self) -> String {
        let pairs: Vec<_> = self
            .options
            .iter()
            .map(|(key, value)| format!("\"{key}\": {value}"))
            .collect();
        format!("{{{}}}", pairs.join(", "))
    }
    fn insert(&self, path: &Path, saved: Value) {
        let mut row = self.row.clone();
        row.push(("dispatch_options_json", saved));
        let names: Vec<_> = row.iter().map(|(name, _)| *name).collect();
        let marks = vec!["?"; row.len()].join(",");
        Connection::open(path)
            .unwrap()
            .execute(
                &format!("INSERT INTO jobs ({}) VALUES ({marks})", names.join(",")),
                rusqlite::params_from_iter(row.iter().map(|(_, value)| super::stored(value))),
            )
            .unwrap();
    }
}
fn put(pairs: &mut [(&'static str, Value)], key: &str, value: Value) {
    pairs.iter_mut().find(|(name, _)| *name == key).unwrap().1 = value;
}
/// The seed of a resume; `edit` changes the home and the saved job before they are written.
fn resume_stage(scratch: &Path, case: &Value) -> Stage {
    let name = case["name"].as_str().unwrap();
    let dispatch = case["dispatch"]["name"].as_str().unwrap_or("success");
    let mut stage = Stage::new(scratch.join("home"), dispatch);
    let home = stage.home.clone();
    let mut job = Job::new(&home);
    if dispatch == "fault-artifacts-parent-swap-to-outside" {
        let folder = home.join("artifact-container/artifacts");
        job.option("artifacts_dir", json!(folder));
    }
    stage.argv = vec!["resume".into(), "--job-id=resume-fixture".into()];
    stage.local += hook(name);
    match name {
        "missing-brief-path" => job.set("dispatch_brief_path", Value::Null),
        "cancel-requested" => job.set("cancel_requested", json!(1)),
        "stale-lease" => {
            let old = home.join("saved-worktree");
            let path = old.to_str().unwrap();
            git(
                &home,
                &["worktree", "add", "-qb", "mir-dispatch/saved", path],
            );
            job.row.push((
                "ai_run_metadata",
                json!(format!(
                    "{{\"worktree_path\": \"{path}\", \"branch\": \"mir-dispatch/saved\", \
                     \"lease_expires_at\": \"2000-01-01T00:00:00Z\"}}"
                )),
            ));
            job.set("status", json!("running"));
        }
        "saved-root-gone" => job.set("repo_root", json!(home.join("gone"))),
        "saved-backend-invalid" => job.set("execution_backend", json!("invalid")),
        "options-digest-missing" => job.option("brief_sha256", Value::Null),
        "options-digest-invalid" => job.option("brief_sha256", json!("0".repeat(64))),
        "options-path-number" => job.option("artifacts_dir", json!(7)),
        "options-timeout-invalid" => {
            stage.config["timeout_seconds_range"] = json!([1, 120]);
            job.option("timeout", json!("bad"));
        }
        "options-allow-null" => job.option("allow_paths", Value::Null),
        "timeout-override" => {
            job.option("timeout", json!(0));
            stage.more(&["--timeout=60"]);
        }
        "brief-relative" => job.option("dispatch_brief", json!("brief.json")),
        "native-policy-invalid" | "native-policy-base" => {
            stage.config["native_policy"] = if name == "native-policy-base" {
                json!({"version": 1, "brief_profile": {"name": "base_v1"}})
            } else {
                json!({"version": 2})
            };
            stage.config["python_local_hooks"] = json!(false);
        }
        _ => (),
    }
    if name.starts_with("ledger-") {
        job.option("change_id", json!("fixture"));
        job.option("category", json!("unit"));
        let ledger = home.join("tasks/tdd.json");
        match name {
            "ledger-missing" => fs::remove_file(ledger).unwrap(),
            "ledger-array" => fs::write(ledger, "[]").unwrap(),
            _ => (),
        }
    }
    if name.starts_with("crossroot-") {
        let target = home.join("target");
        seed_repository(&target);
        write_programs(&target, &stage.provider, "", &stage.config);
        // The saved options win over the column that still names the brief of the home.
        job.options = Job::new(&target).options;
        job.set("repo_root", json!(target));
    }
    let path = home.join("tasks/jobs.db");
    fs::write(&path, template()).unwrap();
    if name != "missing-job" {
        let saved = match name {
            "legacy" => Value::Null,
            "options-malformed" => json!("{"),
            "options-array" => json!("[]"),
            _ => json!(job.saved()),
        };
        job.insert(&path, saved);
    }
    match case["db"].as_str() {
        Some("update-abort") => refuse_updates(&path, "UPDATE"),
        Some("symlink") => {
            fs::rename(&path, home.join("tasks/linked.db")).unwrap();
            symlink(home.join("tasks/linked.db"), &path).unwrap();
        }
        Some("parent-file") => {
            fs::write(home.join("blocker"), "blocker").unwrap();
            let mut first = OsString::from("--jobs-db=");
            first.push(home.join("blocker/jobs.db"));
            stage.argv.insert(0, first);
        }
        _ => (),
    }
    if case["expected_by_route"]["module"].is_object() {
        stage
            .env
            .insert("MIR_EXECUTOR_ARGPARSE_PROG", "__main__.py".into());
    }
    if let Some(argv) = case["argv"].as_array() {
        let root = home.to_str().unwrap();
        stage.argv = argv
            .iter()
            .map(|arg| os(&arg.as_str().unwrap().replace("<ROOT>", root)))
            .collect();
    }
    stage
}
/// The pinned Python command refuses a home with a native policy; the binary goes on. A brief that
/// the policy refuses ends like a brief that a hook refuses, without a call of a hook.
fn policy_expected(case: &Value) -> Value {
    if case["name"] == "native-policy-invalid" {
        return case["expected"].clone();
    }
    let refused = case_of(resume_records(), "dispatch-validate-failure");
    let mut expected = refused["expected"].clone();
    let files = expected["effects"]["files"].as_object_mut().unwrap();
    files.remove("hook-events").unwrap();
    let text = include_str!("../../../../tests/fixtures/executor_resume_policy.json");
    let policy: Value = serde_json::from_str(text).unwrap();
    let error = format!(
        "[mir_executor] DispatchBrief error: {}\n",
        policy["message"].as_str().unwrap()
    );
    expected["stderr_hex"] = json!(hex(error.as_bytes()));
    expected
}

/// The pinned Python command let some errors end as a traceback, and the record keeps its last line.
/// The binary puts the mark of its messages in front of each of them. What the parser of a project
/// answers, its usage or its error, passes unchanged, as for `execute`.
const UNMARKED: [&str; 8] = [
    "dispatch-writer-refusal",
    "options-path-number",
    "ledger-array",
    "local-source-directory",
    "db-readonly-directory",
    "db-update-abort",
    "db-parent-file",
    "argv-root-file",
];

#[test]
fn resume_records_replay() {
    replay("resume", resume_records(), RESUME, |case, scratch| {
        let name = case["name"].as_str().unwrap();
        let stage = resume_stage(scratch, case);
        write_programs(&stage.home, &stage.provider, &stage.local, &stage.config);
        match name {
            "config-malformed" => {
                fs::write(stage.home.join("config/mir-executor.local.json"), "{").unwrap();
            }
            "local-source-directory" => {
                let local = stage.home.join("tools/mir_executor/local.py");
                fs::remove_file(&local).unwrap();
                fs::create_dir(local).unwrap();
            }
            "db-readonly-directory" => chmod(&stage.home.join("tasks"), 0o500),
            _ => (),
        }
        let ran = stage.launch(&stage.home);
        let mut actual = stage.outcome(&ran);
        if !name.starts_with("native-policy") {
            if name.ends_with("swap-to-outside") {
                assert_contained(&stage.home);
            }
            let mut expected = expected(resume_records(), case);
            if UNMARKED.contains(&name) {
                let line = expected["stderr_hex"].as_str().unwrap();
                expected["stderr_hex"] = json!(hex(b"[mir_executor] ") + line);
            }
            return (expected, actual);
        }
        let expected = policy_expected(case);
        if name == "native-policy-invalid" {
            // Only the exit code and the files are known from Python, not this text.
            let error = String::from_utf8(ran.stderr).unwrap();
            assert!(error.starts_with("[mir_executor] "), "{error}");
            assert!(error.contains("native_policy"), "{error}");
            actual["stderr_hex"] = expected["stderr_hex"].clone();
        }
        (expected, actual)
    });
}

/// A caller may name the home through a link. The work is the same: the job keeps the real place,
/// and the folder of the evidence is reported as the caller spelled it.
#[test]
fn a_linked_home_gives_the_same_work() {
    for name in ["success", "fault-cleanup-remove"] {
        let scratch = Scratch::new();
        let physical = scratch.0.join("physical");
        let linked = scratch.0.join("linked");
        fs::create_dir(&physical).unwrap();
        symlink(&physical, &linked).unwrap();
        let mut stage = Stage::new(physical.join("home"), name);
        let (from, to) = (physical.to_str().unwrap(), linked.to_str().unwrap());
        for arg in &mut stage.argv {
            *arg = arg.to_str().unwrap().replace(from, to).into();
        }
        for (key, value) in &mut stage.env {
            if !["MIR_EXECUTOR_PYTHON", "DISPATCH_FAULT_REAL_GIT"].contains(key) {
                *value = value.to_str().unwrap().replace(from, to).into();
            }
        }
        write_programs(&stage.home, &stage.provider, &stage.local, &stage.config);
        let ran = stage.launch(&linked.join("home"));
        let job = |column: &str| -> String {
            Connection::open(stage.home.join("tasks/jobs.db"))
                .unwrap()
                .query_row(&format!("SELECT {column} FROM jobs"), [], |row| row.get(0))
                .unwrap()
        };
        let brief = stage.home.join("brief.json");
        assert_eq!(
            job("dispatch_brief_path"),
            brief.to_str().unwrap(),
            "{name}"
        );
        let options = job("dispatch_options_json");
        let saved = format!("\"{}\"", stage.home.join("artifacts").display());
        assert!(options.contains(&saved), "{name}: {options}");
        let reported = format!("artifacts={}/", linked.join("home/artifacts").display());
        assert!(job("stdout").starts_with(&reported), "{name}: {reported}");
        let plain = |bytes: &[u8]| {
            let text = std::str::from_utf8(bytes).unwrap().replace(to, from);
            stage.normal(&text)
        };
        let case = &case_of(dispatch_records(), name)["expected"];
        let expected =
            |stream: &str| String::from_utf8(unhex(case[stream].as_str().unwrap())).unwrap();
        assert_eq!(ran.code, case["exit"], "{name}");
        assert_eq!(plain(&ran.stdout), expected("stdout_hex"), "{name}");
        assert_eq!(plain(&ran.stderr), expected("stderr_hex"), "{name}");
        let effects = super::spelled(
            stage.snapshot(),
            &[(to, from), (stage.home.to_str().unwrap(), "<root>")],
        );
        for key in ["branches", "commit_graph", "diff", "status"] {
            let difference = first_difference(&case["effects"][key], &effects[key], key);
            assert_eq!(difference, None, "{name}");
        }
    }
}

/// What a parser hook leaves behind when it ends the process, and what a provider hook gives back.
#[test]
fn hook_results_become_exit_codes_and_texts() {
    let parser = |ending: &str| {
        format!("def register_execute_options(parser):\n    raise SystemExit({ending})\n")
    };
    let provider = |result: &str| {
        format!("class Custom:\n    pass\ndef after_provider_call(*args):\n    return {result}\n")
    };
    let no_code = |kind: &str| {
        format!("[mir_executor] dispatch failed: '{kind}' object has no attribute 'exit_code'\n")
    };
    let done = String::from_utf8(unhex(
        case_of(dispatch_records(), "success")["expected"]["stdout_hex"]
            .as_str()
            .unwrap(),
    ))
    .unwrap();
    let rows = [
        // Without a status the end is good; numbers wrap like a process status, and a number
        // that no process can have is the last one; everything else is printed.
        (parser("None"), 0, String::new(), String::new()),
        (parser("7"), 7, String::new(), String::new()),
        (parser("-7"), 249, String::new(), String::new()),
        (parser("2**100"), 255, String::new(), String::new()),
        (
            parser("('offline', 42)"),
            1,
            String::new(),
            "('offline', 42)\n".into(),
        ),
        // The type is named as Python has it, not as JSON would.
        (provider("()"), 1, String::new(), no_code("tuple")),
        (provider("False"), 1, String::new(), no_code("bool")),
        (provider("set()"), 1, String::new(), no_code("set")),
        (provider("Custom()"), 1, String::new(), no_code("Custom")),
        (provider("None"), 0, done, String::new()),
    ];
    for (local, code, stdout, stderr) in rows {
        let scratch = Scratch::new();
        let mut stage = Stage::new(scratch.0.join("home"), "success");
        stage.local = local;
        let ran = stage.run();
        assert_eq!(
            (ran.code, stage.text(&ran.stdout), stage.text(&ran.stderr)),
            (code, stdout, stderr),
            "{}",
            stage.local
        );
    }
}
/// Outside of a dispatch a foreign result of the provider hook has a text of its own.
#[test]
fn a_foreign_result_of_a_direct_provider_hook_is_refused() {
    let scratch = Scratch::new();
    let mut stage = Stage::new(scratch.0.join("home"), "success");
    stage.local = "def after_provider_call(*args):\n    return set()\n".into();
    stage.argv = [
        "execute",
        "--change-id=fixture",
        "--category=unit",
        "--codex-args=exec offline",
    ]
    .map(OsString::from)
    .into();
    let ran = stage.run();
    assert_eq!(
        (ran.code, stage.text(&ran.stdout), stage.text(&ran.stderr)),
        (
            1,
            String::new(),
            "TypeError: after_provider_call returned an unsupported object\n".into()
        )
    );
}
/// The parser hook is imported once, keeps its state for the later hooks, may name another root
/// only if that root has no policy of its own, and comes after the options that the binary can
/// refuse by itself.
#[test]
fn the_parser_hook_shares_one_module_with_the_other_hooks() {
    const PARSER: &str = "ROOT.joinpath('parser-imports').open('a').write('import\\n')
_parsed = False
def register_execute_options(parser):
    global _parsed
    print('parser stdout')
    print('parser stderr', file=__import__('sys').stderr)
    _parsed = True
    parser.add_argument('--offline-option')
    parser.add_argument('--offline-target', dest='repo_root', type=Path)
_original_pre_execute = pre_execute
def pre_execute(args, root):
    assert _parsed, 'parser module state lost'
    return _original_pre_execute(args, root)
";
    let done = &case_of(dispatch_records(), "success")["expected"]["stdout_hex"];
    let done = String::from_utf8(unhex(done.as_str().unwrap())).unwrap();
    for (extra, code, imports, stdout, stderr) in [
        (
            "--offline-option=value",
            0,
            "import\n",
            format!("parser stdout\n{done}"),
            "parser stderr\n",
        ),
        (
            "--offline-unknown",
            2,
            "import\n",
            "parser stdout\n".into(),
            "error: unrecognized arguments: --offline-unknown\n",
        ),
        (
            "--offline-target=target",
            1,
            "import\n",
            "parser stdout\n".into(),
            "[mir_executor] <root>/target declares native_policy; the native executor is required\n",
        ),
        (
            "--timeout=not allowed with argument",
            2,
            "",
            String::new(),
            "error: argument --timeout: invalid int value: 'not allowed with argument'\n",
        ),
    ] {
        let scratch = Scratch::new();
        let mut stage = Stage::new(scratch.0.join("home"), "success");
        stage.local = PARSER.into();
        stage.more(&[extra]);
        let policy = stage.home.join("target/config");
        fs::create_dir_all(&policy).unwrap();
        fs::write(
            policy.join("mir-executor.local.json"),
            "{\"native_policy\":{\"version\":1}}",
        )
        .unwrap();
        let ran = stage.run();
        let error = stage.text(&ran.stderr);
        assert_eq!(ran.code, code, "{extra}: {error}");
        assert_eq!(stage.text(&ran.stdout), stdout, "{extra}");
        assert!(error.ends_with(stderr), "{extra}: {error}");
        let imported = stage.home.join("parser-imports");
        assert_eq!(
            fs::read_to_string(imported).unwrap_or_default(),
            imports,
            "{extra}"
        );
    }
}
/// A resume reads a saved path like Python does, and it leaves the writer exactly once.
#[test]
fn a_resume_reads_loose_paths_and_leaves_the_writer() {
    let v2 = &case_of(resume_records(), "v2")["expected"];
    let done = String::from_utf8(unhex(v2["stdout_hex"].as_str().unwrap())).unwrap();
    let started = done.split_inclusive('\n').next().unwrap();
    for spelling in [
        "./brief.json/",
        "<ROOT>//./brief.json/",
        "tools/..//./brief.json/",
    ] {
        let scratch = Scratch::new();
        let stage = resume_stage(&scratch.0, &json!({"name": "v2"}));
        let root = stage.home.to_str().unwrap();
        let db = Connection::open(stage.home.join("tasks/jobs.db")).unwrap();
        let brief = format!("\"dispatch_brief\": \"{root}/brief.json\"");
        let loose = format!(
            "\"dispatch_brief\": \"{}\"",
            spelling.replace("<ROOT>", root)
        );
        let changed = db
            .execute(
                "UPDATE jobs SET dispatch_options_json=replace(dispatch_options_json, ?, ?)
                 WHERE instr(dispatch_options_json, ?1) > 0",
                [&brief, &loose],
            )
            .unwrap();
        assert_eq!(changed, 1);
        drop(db);
        let ran = stage.run();
        assert_eq!(
            (ran.code, stage.text(&ran.stdout), stage.text(&ran.stderr)),
            (0, done.clone(), String::new()),
            "{spelling}"
        );
    }
    for (kind, ending, caught, last) in [
        // One that the command catches is reported first; one that it does not catch comes last;
        // a failure while leaving hides it.
        ("RuntimeError", "return False", "", "pre failed"),
        (
            "RuntimeError",
            "raise RuntimeError('exit failed')",
            "",
            "exit failed",
        ),
        (
            "ValueError",
            "raise RuntimeError('exit failed')",
            "[mir_executor] resume root error: pre failed\n",
            "exit failed",
        ),
    ] {
        let scratch = Scratch::new();
        let mut stage = resume_stage(&scratch.0, &json!({"name": "v2"}));
        stage.local = format!(
            "import sys
def pre_execute(*args):
    raise {kind}('pre failed')
class ResumeWriter:
    def __enter__(self):
        return self
    def __exit__(self, *args):
        print('EXIT-MARKER', file=sys.stderr, flush=True)
        {ending}
def writer_scope(*args):
    return ResumeWriter()
"
        );
        let ran = stage.run();
        assert_eq!(
            (ran.code, stage.text(&ran.stdout), stage.text(&ran.stderr)),
            (
                1,
                started.to_owned(),
                format!("{caught}EXIT-MARKER\n[mir_executor] RuntimeError: {last}\n")
            ),
            "{kind} {ending}"
        );
    }
}
