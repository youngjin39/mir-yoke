//! Process-level sweep parity on disposable repositories.
#[cfg(unix)]
#[test]
fn cli_preserves_unique_and_dirty_orphans() {
    let fixture = Fixture::new();
    let setup = Command::new(python())
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/generate_executor_sweep.py"),
        )
        .arg("setup")
        .arg(&fixture.0)
        .arg("run-mixed")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    let output = fixture.native(&[
        "sweep",
        "--apply",
        "--jobs-db",
        fixture.0.join("jobs.db").to_str().unwrap(),
    ]);
    assert!(output.status.success(), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    for (name, reason) in [
        ("unique", "unique-commit"),
        ("tracked", "worktree-dirty"),
        ("staged", "worktree-dirty"),
        ("untracked", "worktree-dirty"),
    ] {
        let tree = fixture.0.join(format!("wt-{name}"));
        assert!(tree.join(".git").is_file(), "{name}: {result}");
        assert!(
            result["preserved_worktrees"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["path"] == serde_json::json!(tree)
                    && entry["reasons"]
                        .as_array()
                        .unwrap()
                        .contains(&serde_json::json!(reason))),
            "{name}: {result}"
        );
    }
    assert!(!fixture.0.join("wt-clean").exists(), "{result}");
}

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

#[cfg(unix)]
#[test]
fn cli_rechecks_orphans_before_removal() {
    use std::os::unix::fs::PermissionsExt;
    for state in ["unique", "tracked", "staged", "untracked"] {
        let fixture = Fixture::new();
        let setup = Command::new(python())
            .arg(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/generate_executor_sweep.py"),
            )
            .arg("setup")
            .arg(&fixture.0)
            .arg("run-mixed")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        assert!(setup.status.success(), "{setup:?}");
        let bin = fixture.0.join("bin");
        fs::create_dir(&bin).unwrap();
        let shim = bin.join("git");
        fs::write(&shim, r#"#!/bin/sh
case "$*" in
  *wt-clean*status*porcelain*)
    /usr/bin/git "$@"
    result=$?
    if test -f "$COUNT"; then
      if test ! -f "$CHANGED"; then
        : > "$CHANGED"
        case "$STATE" in
          unique)
            printf 'unique\n' > "$TREE/tracked.txt"
            /usr/bin/git -C "$TREE" -c user.name=Test -c user.email=test@example.invalid commit -qam unique;;
          tracked) printf 'changed\n' > "$TREE/tracked.txt";;
          staged)
            printf 'staged\n' > "$TREE/new"
            /usr/bin/git -C "$TREE" add new;;
          untracked) printf 'new\n' > "$TREE/new";;
        esac
      fi
    else
      : > "$COUNT"
    fi
    exit "$result";;
esac
exec /usr/bin/git "$@"
"#).unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_executor-query"))
            .arg("--home-root")
            .arg(fixture.repo())
            .args(["sweep", "--apply", "--jobs-db"])
            .arg(fixture.0.join("jobs.db"))
            .current_dir(fixture.repo())
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("TREE", fixture.0.join("wt-clean"))
            .env("STATE", state)
            .env("COUNT", fixture.0.join("count"))
            .env("CHANGED", fixture.0.join("changed"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{state}: {output:?}");
        assert!(
            fixture.0.join("changed").is_file(),
            "shim did not run: {output:?}"
        );
        assert!(
            fixture.0.join("wt-clean/.git").is_file(),
            "{state}: {output:?}"
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            result["preserved_worktrees"]
                .as_array()
                .unwrap()
                .iter()
                .any(
                    |entry| entry["path"] == serde_json::json!(fixture.0.join("wt-clean"))
                        && entry["reasons"]
                            .as_array()
                            .unwrap()
                            .contains(&serde_json::json!("apply-time-drift"))
                ),
            "{state}: {result}"
        );
    }
}

#[cfg(unix)]
#[path = "support/executable.rs"]
mod executable;
#[cfg(windows)]
#[path = "support/executor_text.rs"]
mod executor_text;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!(
                "e12b-sweep-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
        fs::create_dir_all(&root).unwrap();
        // Resolve filesystem aliases before setup, including macOS firmlinks
        // that pathlib.resolve does not collapse. Keep ordinary Windows paths.
        let output = Command::new(python())
            .args([
                "-c",
                "from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve())",
            ])
            .arg(fs::canonicalize(root).unwrap())
            .output()
            .unwrap();
        assert!(output.status.success());
        // SQLite URI mode treats a verbatim drive prefix as authority "%3F".
        Self(handoff_packet::supply::plain(PathBuf::from(
            String::from_utf8(output.stdout).unwrap().trim(),
        )))
    }
    fn repo(&self) -> PathBuf {
        self.0.join("repo")
    }
    fn native(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_executor-query"));
        windows_path_only(&mut command);
        command
            .arg("--home-root")
            .arg(self.repo())
            .args(args)
            .current_dir(self.repo())
            .env("MIR_EXECUTOR_OWNED_RECEIPT", self.0.join("receipt"))
            .env(
                "MIR_EXECUTOR_DECLINE_TRACE",
                self.0.join("decline-trace.log"),
            )
            .output()
            .unwrap()
    }
    fn setup(&self) {
        let out = Command::new(python())
            .args(["-c", SETUP])
            .arg(env!("CARGO_MANIFEST_DIR"))
            .arg(&self.0)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "native decline trace ({}):\n{}",
                self.0.join("decline-trace.log").display(),
                fs::read_to_string(self.0.join("decline-trace.log"))
                    .unwrap_or_else(|_| "<no declines>".into())
            );
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn python() -> PathBuf {
    ["python3", "python"]
        .into_iter()
        .find_map(|name| {
            let output = Command::new(name)
                .args(["-c", "import sys; print(sys.executable)"])
                .output()
                .ok()?;
            output
                .status
                .success()
                .then(|| PathBuf::from(String::from_utf8(output.stdout).unwrap().trim()))
        })
        .expect("Python fixture setup required")
}
const SETUP: &str = r#"
import importlib.util, pathlib, sys
crate, root = map(pathlib.Path, sys.argv[1:])
spec = importlib.util.spec_from_file_location('fixture', crate / 'tests' / 'fixtures' / 'generate_executor_sweep.py')
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
fixture.setup(root, 'artifact')
"#;
fn normalize(value: serde_json::Value, root: &std::path::Path) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) => {
            // Match cc468eee's generator: only synthetic root/path aliases.
            let plain = |path: &str| {
                let path = path.replace('\\', "/");
                match path.strip_prefix("//?/") {
                    Some(candidate) if candidate.as_bytes().get(1..3) == Some(b":/") => {
                        candidate.to_owned()
                    }
                    _ => path,
                }
            };
            let root = plain(root.to_str().unwrap());
            let candidate = plain(&s);
            serde_json::json!(if candidate == root {
                "$ROOT".to_owned()
            } else if let Some(tail) = candidate.strip_prefix(&(root + "/")) {
                format!("$ROOT/{tail}")
            } else {
                s
            })
        }
        serde_json::Value::Array(a) => {
            serde_json::Value::Array(a.into_iter().map(|v| normalize(v, root)).collect())
        }
        serde_json::Value::Object(o) => serde_json::Value::Object(
            o.into_iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        if k == "swept_at" {
                            serde_json::json!("$NOW")
                        } else {
                            normalize(v, root)
                        },
                    )
                })
                .collect(),
        ),
        v => v,
    }
}
#[test]
fn normalize_only_synthetic_root_aliases() {
    for root in [r"C:\fixture", r"\\?\C:\fixture"] {
        for (input, expected) in [
            (r"C:\fixture", "$ROOT"),
            (r"\\?\C:\fixture\repo\job", "$ROOT/repo/job"),
            (r"C:\fixture\repo\job", "$ROOT/repo/job"),
            ("C:/fixture/repo/job", "$ROOT/repo/job"),
            (r"C:\fixture-other\job", r"C:\fixture-other\job"),
            (r"prefix C:\fixture\job", r"prefix C:\fixture\job"),
            (r"D:\elsewhere\job", r"D:\elsewhere\job"),
        ] {
            assert_eq!(
                normalize(serde_json::json!(input), std::path::Path::new(root)),
                serde_json::json!(expected),
                "root={root:?}, input={input:?}"
            );
        }
    }
}
fn parity(apply: bool) {
    let fixture = Fixture::new();
    fixture.setup();
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/g6/sweep.json")).unwrap();
    let expected = &corpus["cli"][apply.to_string()];
    let db = fixture.0.join("jobs.db");
    let mut args = vec!["sweep", "--jobs-db", db.to_str().unwrap()];
    if apply {
        args.push("--apply");
    }
    let ledger = fs::read(&db).unwrap();
    let native = fixture.native(&args);
    if !apply {
        assert_eq!(fs::read(&db).unwrap(), ledger, "a dry run wrote its ledger");
    }
    assert_eq!(
        native.status.code(),
        expected["status"].as_i64().map(|v| v as i32),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    #[cfg(windows)]
    let windows_record = executor_text::record("sweep", &apply.to_string());
    #[cfg(windows)]
    assert_eq!(
        native.status.code(),
        windows_record["exit"].as_i64().map(|v| v as i32)
    );
    #[cfg(windows)]
    let expected_stderr = executor_text::bytes(&windows_record, "stderr");
    #[cfg(not(windows))]
    let expected_stderr = expected["stderr"].as_str().unwrap().as_bytes();
    assert_eq!(
        native.stderr, expected_stderr,
        "sweep stderr bytes, apply={apply}"
    );
    assert_eq!(native.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    let escaped_root = fixture.0.to_str().unwrap().replace('\\', "\\\\");
    let stdout = String::from_utf8(native.stdout.clone())
        .unwrap()
        .replace(&escaped_root, "$ROOT");
    #[cfg(windows)]
    let expected_stdout = executor_text::bytes(&windows_record, "stdout");
    #[cfg(not(windows))]
    let expected_stdout = expected["stdout"].as_str().unwrap().as_bytes();
    assert_eq!(
        stdout.as_bytes(),
        expected_stdout,
        "sweep stdout bytes, apply={apply}"
    );
    let result = serde_json::from_slice(&native.stdout).unwrap();
    assert_eq!(normalize(result, &fixture.0), expected["result"]);
    assert_eq!(fs::read(fixture.0.join("receipt")).unwrap(), b"owned");
    // The ownership receipt is a caller transport effect, separate from sweep effects.
    fs::remove_file(fixture.0.join("receipt")).unwrap();
    let snapshot = Command::new(python())
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/generate_executor_sweep.py"),
        )
        .arg("snapshot")
        .arg(&fixture.0)
        .arg("artifact")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(snapshot.status.success(), "snapshot: {snapshot:?}");
    assert_eq!(
        normalize(
            serde_json::from_slice(&snapshot.stdout).unwrap(),
            &fixture.0
        ),
        expected["state"]
    );
}
#[test]
fn dry_run_matches_frozen_python_result() {
    parity(false);
}
#[test]
fn apply_composes_native_library() {
    parity(true);
}
#[test]
fn unsupported_declines_without_receipt_or_output() {
    let fixture = Fixture::new();
    fixture.setup();
    for args in [
        vec!["sweep", "--unknown"],
        vec!["sweep", "--retention-days", "1"],
        vec!["sweep", "--grace-seconds", "9999999999999999999999999999"],
    ] {
        let output = fixture.native(&args);
        assert_eq!(output.status.code(), Some(64));
        assert!(output.stdout.is_empty());
        assert!(output.stderr.is_empty());
        assert!(!fixture.0.join("receipt").exists());
    }
}
#[test]
fn local_hook_declines_before_import() {
    let fixture = Fixture::new();
    fixture.setup();
    let local = fixture.repo().join("tools").join("mir_executor");
    fs::create_dir_all(&local).unwrap();
    fs::write(
        local.join("local.py"),
        "def register_execute_options(parser):\n    raise RuntimeError('must not import')\n",
    )
    .unwrap();
    let output = fixture.native(&["sweep"]);
    assert_eq!(output.status.code(), Some(64));
    assert!(!fixture.0.join("receipt").exists());
}

#[test]
fn stock_local_import_uses_bridge_after_receipt_without_execution_hooks() {
    let fixture = Fixture::new();
    fixture.setup();
    let local = fixture.repo().join("tools").join("mir_executor");
    fs::create_dir_all(&local).unwrap();
    fs::write(local.join("local.py"), "def validate_brief(brief, repo_root):\n    raise RuntimeError('sweep must not call this')\n").unwrap();
    fs::write(local.join("local_bridge.py"), r#"
import json, os, pathlib, runpy, sys
root = pathlib.Path(sys.argv[1])
assert pathlib.Path(os.environ['MIR_EXECUTOR_OWNED_RECEIPT']).read_bytes() == b'owned'
runpy.run_path(str(root / 'tools' / 'mir_executor' / 'local.py'))
(root / 'imported').write_text('once', encoding='utf-8')
print(json.dumps(dict(version='mir-executor.local@1', hooks=['validate_brief'], register_execute_options=False)), flush=True)
for line in sys.stdin:
    raise RuntimeError('sweep must not invoke hooks')
"#).unwrap();
    let output = fixture.native(&["sweep"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    assert_eq!(fs::read(fixture.repo().join("imported")).unwrap(), b"once");
}

#[test]
fn missing_ledger_dry_run_and_apply_ownership() {
    let fixture = Fixture::new();
    fixture.setup();
    let db = fixture.repo().join("tasks").join("jobs.db");
    assert!(!db.exists());
    assert_eq!(fixture.native(&["sweep"]).status.code(), Some(0));
    assert!(!db.exists());
    assert_eq!(fixture.native(&["sweep", "--apply"]).status.code(), Some(0));
    assert!(db.exists());
}

#[test]
fn failed_ownership_receipt_prevents_registry_creation() {
    let fixture = Fixture::new();
    fixture.setup();
    fs::create_dir(fixture.0.join("receipt")).unwrap();
    let output = fixture.native(&["sweep", "--apply"]);
    assert_eq!(output.status.code(), Some(64));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    assert!(!fixture.repo().join("tasks").join("jobs.db").exists());
}

#[test]
fn invalid_config_and_ledger_decline_without_receipt() {
    let fixture = Fixture::new();
    fixture.setup();
    let config = fixture.repo().join("config");
    fs::create_dir_all(&config).unwrap();
    let config = config.join("mir-executor.local.json");
    fs::write(&config, r#"{"artifact_retention_days":true}"#).unwrap();
    assert_eq!(fixture.native(&["sweep"]).status.code(), Some(64));
    assert!(!fixture.0.join("receipt").exists());
    fs::remove_file(config).unwrap();
    let db = fixture.0.join("invalid.db");
    fs::write(&db, "not sqlite").unwrap();
    assert_eq!(
        fixture
            .native(&["--jobs-db", db.to_str().unwrap(), "sweep"])
            .status
            .code(),
        Some(64)
    );
    assert!(!fixture.0.join("receipt").exists());
}

#[cfg(unix)]
#[test]
fn parent_alias_resolves_but_final_database_symlink_declines() {
    let fixture = Fixture::new();
    fixture.setup();
    let alias = fixture.0.join("parent-alias");
    std::os::unix::fs::symlink(&fixture.0, &alias).unwrap();
    let database = alias.join("jobs.db");
    let repo = alias.join("repo");
    let worktree = Command::new("git")
        .arg("-C")
        .arg(fixture.repo())
        .args(["worktree", "add", "-q", "-b", "mir-dispatch/orphan"])
        .arg(alias.join("orphan"))
        .arg("HEAD")
        .output()
        .unwrap();
    assert!(
        worktree.status.success(),
        "{}",
        String::from_utf8_lossy(&worktree.stderr)
    );
    let output = fixture.native(&[
        "sweep",
        "--repo-root",
        repo.to_str().unwrap(),
        "--jobs-db",
        database.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        payload["orphan_worktrees"],
        serde_json::json!([fixture.0.join("orphan")])
    );
    assert!(
        !String::from_utf8(output.stdout)
            .unwrap()
            .contains("parent-alias")
    );
    fs::remove_file(fixture.0.join("receipt")).unwrap();
    let linked = fixture.0.join("linked.db");
    std::os::unix::fs::symlink(fixture.0.join("jobs.db"), &linked).unwrap();
    let output = fixture.native(&["sweep", "--jobs-db", linked.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(64));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    assert!(!fixture.0.join("receipt").exists());
}

fn windows_path_only(command: &mut Command) {
    #[cfg(windows)]
    {
        let path = std::env::var_os("PATH").or_else(|| std::env::var_os("Path"));
        command.env_remove("MIR_EXECUTOR_PYTHON").env_remove("PATH");
        if let Some(path) = path {
            command.env("Path", path);
        }
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[test]
fn cross_root_policy_admission_and_legacy_decline() {
    let fixture = Fixture::new();
    fixture.setup();
    let home = fixture.0.join("home");
    fs::create_dir_all(home.join("config")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&home)
            .status()
            .unwrap()
            .success()
    );
    let run = |cwd: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_executor-query"))
            .arg("--home-root")
            .arg(&home)
            .args(["sweep", "--repo-root"])
            .arg(fixture.repo())
            .args(["--jobs-db"])
            .arg(fixture.0.join("jobs.db"))
            .current_dir(cwd)
            .output()
            .unwrap()
    };
    assert_eq!(run(&fixture.repo()).status.code(), Some(64));
    fs::write(home.join("config/mir-executor.local.json"), r#"{"native_policy":{"version":1,"target_admission":{"authorize_target":true,"family":{"mode":"reject","failure":{"kind":"ValueError","message":"no families"}},"repository_local":{"kind":"ValueError","message":"current Git root only"}}}}"#).unwrap();
    let admitted = run(&fixture.repo());
    assert_eq!(
        admitted.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&admitted.stderr)
    );
    let refused = run(&home);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(refused.stderr).unwrap(),
        format!(
            "[mir_executor] authorize_target refused {}: ValueError: current Git root only\n",
            handoff_packet::supply::plain(fixture.repo()).display()
        )
        .replace('\n', if cfg!(windows) { "\r\n" } else { "\n" })
    );
}

#[test]
fn family_option_still_declines_before_effects() {
    let fixture = Fixture::new();
    fixture.setup();
    let output = fixture.native(&["sweep", "--family", "rejected"]);
    assert_eq!(output.status.code(), Some(64));
    assert!(output.stdout.is_empty());
    assert!(!fixture.0.join("receipt").exists());
}

#[cfg(unix)]
fn hidden_sweep(case: &str, late: bool) {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let out = Command::new(python())
        .arg("-c")
        .arg(
            r#"
import runpy,sys,pathlib
crate,root=map(pathlib.Path,sys.argv[1:])
runpy.run_path(str(crate/'tests/fixtures/generate_executor_sweep.py'))['setup'](root,'run-mixed')
"#,
        )
        .arg(env!("CARGO_MANIFEST_DIR"))
        .arg(&fixture.0)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let bin = fixture.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let script = fixture.0.join("proxy.py");
    fs::write(&script,r#"
import os,sys,subprocess,pathlib,signal
args=sys.argv[1:]; out=subprocess.run(['/usr/bin/git',*args],capture_output=True)
sys.stdout.buffer.write(out.stdout); sys.stdout.flush(); sys.stderr.buffer.write(out.stderr)
root=pathlib.Path(os.environ['PROBE_ROOT']); tree=root/'wt-clean'
case=os.environ['PROBE_CASE']; late=os.environ['PROBE_LATE']=='true'
def change():
 if case in ('assume','skip'):
  subprocess.run(['/usr/bin/git','-C',str(tree),'update-index','--assume-unchanged' if case=='assume' else '--skip-worktree','tracked.txt'],check=True)
  (tree/'tracked.txt').write_text('valuable hidden bytes')
 elif case in ('empty','directory'):
  (tree/'untracked-empty').mkdir()
  if case=='directory': (tree/'untracked-empty/data').write_text('valuable directory data')
 elif case=='ignored': (tree/'late.ignored').write_text('valuable late data')
 elif case=='commit':
  (tree/'tracked.txt').write_text('late commit')
  subprocess.run(['/usr/bin/git','-C',str(tree),'-c','user.name=T','-c','user.email=t@example.invalid','commit','-qam','late'],check=True)
 (root/'changed').touch()
if '--initial' in args: change(); sys.exit(0)
if late and 'status' in args and any('wt-clean' in a or '.mir-sweep-quarantine-clean-' in a for a in args):
 count=root/'count'; n=int(count.read_text())+1 if count.exists() else 1; count.write_text(str(n))
 if n==(4 if late else 1) and case!='crash': change()
if 'move' in args and case=='crash' and out.returncode==0:
 (root/'changed').touch(); os.kill(os.getppid(),signal.SIGKILL)
sys.exit(out.returncode)
"#).unwrap();
    if !late {
        let initial = Command::new(python())
            .arg(&script)
            .arg("--initial")
            .env("PROBE_ROOT", &fixture.0)
            .env("PROBE_CASE", case)
            .env("PROBE_LATE", "false")
            .output()
            .unwrap();
        assert!(initial.status.success(), "{initial:?}");
    }
    let shim = bin.join("git");
    fs::write(
        &shim,
        format!(
            "#!/bin/sh\nexec '{}' '{}' \"$@\"\n",
            python().display(),
            script.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_executor-query"))
        .arg("--home-root")
        .arg(fixture.repo())
        .args(["sweep", "--apply", "--jobs-db"])
        .arg(fixture.0.join("jobs.db"))
        .current_dir(fixture.repo())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("PROBE_ROOT", &fixture.0)
        .env("PROBE_CASE", case)
        .env("PROBE_LATE", late.to_string())
        .output()
        .unwrap();
    assert!(
        fixture.0.join("changed").exists(),
        "probe did not fire: {case} {output:?}"
    );
    if case == "crash" {
        assert!(!output.status.success());
        let quarantine = fs::read_dir(&fixture.0)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".mir-sweep-quarantine-")
            })
            .expect("recoverable quarantine");
        assert!(quarantine.join("tracked.txt").exists());
        fs::write(quarantine.join("late.ignored"), "crash data").unwrap();
        let next = fixture.native(&[
            "sweep",
            "--apply",
            "--jobs-db",
            fixture.0.join("jobs.db").to_str().unwrap(),
        ]);
        assert!(next.status.success(), "{next:?}");
        assert!(
            String::from_utf8_lossy(&next.stdout).contains("quarantine-recovery-required"),
            "{next:?}"
        );
        assert_eq!(
            fs::read(quarantine.join("late.ignored")).unwrap(),
            b"crash data"
        );
        return;
    }
    assert!(output.status.success(), "{output:?}");
    assert!(
        fixture.0.join("wt-clean/.git").exists(),
        "{case} {output:?}"
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    if late && case == "directory" {
        assert_eq!(
            fs::read_to_string(fixture.0.join("count")).unwrap(),
            "6",
            "quarantine must be inspected"
        );
    }
    let reason = if late && case == "directory" {
        "apply-time-drift:remove-refused"
    } else if late {
        "apply-time-drift"
    } else {
        match case {
            "assume" | "skip" => "index-flags-present",
            "empty" => "untracked-tree-entry",
            _ => "worktree-dirty",
        }
    };
    assert!(
        result["preserved_worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |e| e["path"] == serde_json::json!(fixture.0.join("wt-clean"))
                    && e["reasons"]
                        .as_array()
                        .unwrap()
                        .contains(&serde_json::json!(reason))
            ),
        "{case}: {result}"
    );
    if case == "assume" || case == "skip" {
        assert_eq!(
            fs::read(fixture.0.join("wt-clean/tracked.txt")).unwrap(),
            b"valuable hidden bytes"
        );
    }
    if case == "ignored" {
        assert_eq!(
            fs::read(fixture.0.join("wt-clean/late.ignored")).unwrap(),
            b"valuable late data"
        );
    }
    if case == "empty" || case == "directory" {
        assert!(fixture.0.join("wt-clean/untracked-empty").is_dir());
    }
    if case == "directory" {
        assert_eq!(
            fs::read(fixture.0.join("wt-clean/untracked-empty/data")).unwrap(),
            b"valuable directory data"
        );
    }
}
#[cfg(unix)]
macro_rules! sweep_case {
    ($name:ident,$case:literal,$late:literal) => {
        #[test]
        fn $name() {
            hidden_sweep($case, $late);
        }
    };
}
#[cfg(unix)]
sweep_case!(hidden_assume, "assume", false);
#[cfg(unix)]
sweep_case!(hidden_skip, "skip", false);
#[cfg(unix)]
sweep_case!(hidden_empty, "empty", false);
#[cfg(unix)]
sweep_case!(hidden_ignored, "ignored", false);
#[cfg(unix)]
sweep_case!(hidden_late_assume, "assume", true);
#[cfg(unix)]
sweep_case!(hidden_late_skip, "skip", true);
#[cfg(unix)]
sweep_case!(hidden_late_empty, "empty", true);
#[cfg(unix)]
sweep_case!(hidden_late_ignored, "ignored", true);
#[cfg(unix)]
sweep_case!(hidden_late_commit, "commit", true);
#[cfg(unix)]
sweep_case!(hidden_crash, "crash", true);

#[cfg(unix)]
sweep_case!(hidden_directory, "directory", false);
#[cfg(unix)]
sweep_case!(hidden_late_directory, "directory", true);

// A fake read-only Git isolates walk reasons from Git's own inspection.
#[cfg(unix)]
fn walk_root_case(case: &str) {
    use serde_json::{Value, json};
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let repo = fixture.repo();
    fs::create_dir(&repo).unwrap();
    let tree = fixture.0.join("orphan");
    match case {
        "absent" => (),
        // Introduce the loop after listing so the walk, rather than listing's
        // independent path admission, observes ELOOP.
        "loop" => fs::create_dir(&tree).unwrap(),
        "unreadable" => {
            fs::create_dir_all(tree.join("tracked")).unwrap();
            fs::write(tree.join("tracked/file"), "valuable bytes").unwrap();
            fs::set_permissions(tree.join("tracked"), fs::Permissions::from_mode(0o000)).unwrap();
            assert!(fs::read_dir(tree.join("tracked")).is_err());
        }
        _ => panic!("unknown walk case"),
    }
    let bin = fixture.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    fs::write(&git, r#"#!/bin/sh
shift 2
case "$*" in
 'worktree list --porcelain -z') printf 'worktree %s\000branch refs/heads/mir-dispatch/orphan\000\000' "$WALK_TREE" ;;
 'ls-files -v -z')
   if test "$WALK_CASE" = loop; then
     /bin/rmdir "$WALK_TREE" || exit 98
     /bin/ln -s orphan "$WALK_TREE" || exit 98
   fi
   printf 'H tracked/file\000' ;;
 'rev-parse mir-dispatch/orphan') printf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n' ;;
 'merge-base --is-ancestor aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa HEAD') exit 0 ;;
 status*) exit 0 ;;
 *) exit 97 ;;
esac
"#).unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_executor-query"))
        .arg("--home-root")
        .arg(&repo)
        .args(["sweep", "--repo-root"])
        .arg(&repo)
        .arg("--jobs-db")
        .arg(fixture.0.join("absent.db"))
        .env("PATH", &bin)
        .env("WALK_TREE", &tree)
        .env("WALK_CASE", case)
        .output()
        .unwrap();
    if case == "unreadable" {
        fs::set_permissions(tree.join("tracked"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            fs::read_to_string(tree.join("tracked/file")).unwrap(),
            "valuable bytes"
        );
    }
    assert!(out.status.success(), "{out:?}");
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    if case == "unreadable" {
        assert_eq!(
            value["preserved_worktrees"][0]["reasons"],
            json!(["inspection-failed:tree-walk"])
        );
        assert_eq!(value["removable_worktrees"], json!([]));
    } else {
        assert_eq!(value["preserved_worktrees"], json!([]));
        assert_eq!(value["removable_worktrees"], json!([tree]));
    }
}
#[cfg(unix)]
#[test]
fn walk_absent_root_adds_no_reason() {
    walk_root_case("absent");
}
#[cfg(unix)]
#[test]
fn walk_loop_root_adds_no_reason() {
    walk_root_case("loop");
}
#[cfg(unix)]
#[test]
fn walk_unreadable_subdirectory_is_preserved() {
    walk_root_case("unreadable");
}

// Exercise both move directions through the project CLI and a real Git proxy.
#[cfg(unix)]
fn move_collision(case: &str) {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let setup = Command::new(python())
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/generate_executor_sweep.py"),
        )
        .arg("setup")
        .arg(&fixture.0)
        .arg("run-mixed")
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    // Keep the other clean orphan out of this move-boundary scenario.
    fs::write(fixture.0.join("wt-finished/keep"), "unrelated data").unwrap();
    let bin = fixture.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let proxy = fixture.0.join("proxy.py");
    fs::write(&proxy, r#"
import os,sys,subprocess,pathlib
root=pathlib.Path(os.environ['PROBE_ROOT']); tree=root/'wt-clean'
case=os.environ['PROBE_CASE']; args=sys.argv[1:]
q=root/('.mir-sweep-quarantine-clean-'+str(os.getppid()))
def collide(dest):
 dest.mkdir(); (dest/'sentinel').write_text('keep collision data')
 (root/'changed').touch()
move=args[2:4]==['worktree','move']
if (root/'substituted').exists() and any('.mir-sweep-quarantine-clean-' in a or a==str(tree) or a=='mir-dispatch/clean' for a in args):
 with (root/'later').open('a') as f: f.write(repr(args)+'\n')
if case=='existing' and 'status' in args and str(tree) in args:
 count=root/'count'; n=int(count.read_text())+1 if count.exists() else 1; count.write_text(str(n))
 if n==4: collide(q)
if case=='race' and move and args[4]==str(tree): collide(pathlib.Path(args[5]))
if case.startswith('restore') and move and args[4]==str(tree):
 out=subprocess.run(['/usr/bin/git',*args],capture_output=True)
 if out.returncode==0:
  dest=pathlib.Path(args[5]); (dest/'late.ignored').write_text('preserve tree')
 sys.stdout.buffer.write(out.stdout); sys.stderr.buffer.write(out.stderr); sys.exit(out.returncode)
if case=='substitute' and move and args[4]==str(tree):
 out=subprocess.run(['/usr/bin/git',*args],capture_output=True)
 if out.returncode==0:
  dest=pathlib.Path(args[5]); dest.rename(root/'moved-original'); collide(dest); (root/'substituted').touch()
 sys.stdout.buffer.write(out.stdout); sys.stderr.buffer.write(out.stderr); sys.exit(out.returncode)
if case=='restore_existing' and 'status' in args and str(q) in args and not tree.exists(): collide(tree)
if case=='restore_race' and move and args[5]==str(tree): collide(tree)
with (root/'calls').open('a') as f: f.write(repr(args)+'\n')
out=subprocess.run(['/usr/bin/git',*args],capture_output=True)
sys.stdout.buffer.write(out.stdout); sys.stderr.buffer.write(out.stderr); sys.exit(out.returncode)
"#).unwrap();
    let shim = bin.join("git");
    fs::write(
        &shim,
        format!(
            "#!/bin/sh\nexec '{}' '{}' \"$@\"\n",
            python().display(),
            proxy.display()
        ),
    )
    .unwrap();
    fs::set_permissions(shim, fs::Permissions::from_mode(0o755)).unwrap();
    let original = ["tracked.txt", ".gitignore"]
        .map(|name| fs::read(fixture.0.join("wt-clean").join(name)).unwrap());
    let output = Command::new(env!("CARGO_BIN_EXE_executor-query"))
        .arg("--home-root")
        .arg(fixture.repo())
        .current_dir(fixture.repo())
        .args(["sweep", "--apply", "--jobs-db"])
        .arg(fixture.0.join("jobs.db"))
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("PROBE_ROOT", &fixture.0)
        .env("PROBE_CASE", case)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        fixture.0.join("changed").exists(),
        "probe did not fire: {output:?}"
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["removed_worktrees"],
        serde_json::json!([]),
        "{result}"
    );
    let tree = fixture.0.join("wt-clean");
    let quarantine = fs::read_dir(if case == "restore_race" {
        &tree
    } else {
        &fixture.0
    })
    .unwrap()
    .filter_map(Result::ok)
    .map(|e| e.path())
    .find(|p| {
        p.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".mir-sweep-quarantine-clean-")
    })
    .unwrap();
    let reason = if case == "existing" {
        "apply-time-drift:remove-refused"
    } else {
        "quarantine-recovery-required"
    };
    assert!(
        result["preserved_worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == serde_json::json!(tree)
                && e["reasons"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!(reason))),
        "{result}"
    );
    let kept = match case {
        "existing" => tree.clone(),
        "race" => quarantine.join("wt-clean"),
        "restore_existing" => quarantine.clone(),
        "restore_race" => tree.join(quarantine.file_name().unwrap()),
        "substitute" => fixture.0.join("moved-original"),
        _ => panic!("unknown move case"),
    };
    assert!(kept.join("tracked.txt").exists(), "{kept:?}: {result}");
    if case == "substitute" {
        // Only the post-move identity check stops this tree: the directory now
        // at the quarantine path is never inspected, removed or restored.
        let entry = result["preserved_worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["path"] == serde_json::json!(tree))
            .unwrap();
        assert_eq!(
            entry["reasons"],
            serde_json::json!(["apply-time-drift", "quarantine-recovery-required"]),
            "{result}"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("later")).unwrap_or_default(),
            "",
            "{result}"
        );
        let names: Vec<_> = fs::read_dir(&quarantine)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["sentinel"]);
        for (name, bytes) in ["tracked.txt", ".gitignore"].iter().zip(&original) {
            assert_eq!(&fs::read(kept.join(name)).unwrap(), bytes, "{name}");
        }
    }
    let sentinel = if case.starts_with("restore") {
        tree.join("sentinel")
    } else {
        quarantine.join("sentinel")
    };
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep collision data");
    if case.starts_with("restore") {
        assert_eq!(
            fs::read(kept.join("late.ignored")).unwrap(),
            b"preserve tree"
        );
    }
    let next = fixture.native(&[
        "sweep",
        "--apply",
        "--jobs-db",
        fixture.0.join("jobs.db").to_str().unwrap(),
    ]);
    assert!(next.status.success(), "{next:?}");
    let result: serde_json::Value = serde_json::from_slice(&next.stdout).unwrap();
    if case != "existing" {
        assert!(
            result["preserved_worktrees"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["reasons"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!("quarantine-recovery-required"))),
            "{result}"
        );
        assert_eq!(
            result["removed_worktrees"],
            serde_json::json!([]),
            "{result}"
        );
        assert!(kept.join("tracked.txt").exists());
    } else {
        assert_eq!(
            result["removed_worktrees"],
            serde_json::json!([tree]),
            "{result}"
        );
    }
    assert_eq!(fs::read(sentinel).unwrap(), b"keep collision data");
}

#[cfg(unix)]
#[test]
fn move_collision_existing() {
    move_collision("existing");
}
#[cfg(unix)]
#[test]
fn move_collision_race() {
    move_collision("race");
}
#[cfg(unix)]
#[test]
fn move_collision_restore_existing() {
    move_collision("restore_existing");
}
#[cfg(unix)]
#[test]
fn move_collision_restore_race() {
    move_collision("restore_race");
}
#[cfg(unix)]
#[test]
fn move_collision_substitute() {
    move_collision("substitute");
}

// Every entry below a tree, without following links: directories as None.
#[cfg(unix)]
fn tree_bytes(root: &std::path::Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut entries = vec![];
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                pending.push(path.clone());
                entries.push((path, None));
            } else {
                let bytes = fs::read(&path).unwrap();
                entries.push((path, Some(bytes)));
            }
        }
    }
    entries.sort();
    entries
}

/// Puts `python -m tools.mir_executor` into `repo`, with this build as its pinned program.
#[cfg(unix)]
fn install_wrapper(repo: &std::path::Path) {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/mir_executor");
    let package = repo.join("tools/mir_executor");
    fs::create_dir_all(&package).unwrap();
    for name in ["__init__.py", "__main__.py", "entrypoint.py"] {
        fs::copy(source.join(name), package.join(name)).unwrap();
    }
    let query = env!("CARGO_BIN_EXE_executor-query");
    let pinned = repo.join(".mir/bin/executor-query");
    fs::create_dir_all(pinned.parent().unwrap()).unwrap();
    // The wrapper refuses a symbolic link; a hard link needs the same volume.
    fs::hard_link(query, &pinned)
        .or_else(|_| executable::copy(query, &pinned))
        .unwrap();
    let sha256 = handoff_packet::user_runtime_install::sha256_bytes(&fs::read(&pinned).unwrap());
    let pin = serde_json::json!({"path": ".mir/bin/executor-query", "sha256": sha256});
    fs::write(pinned.with_extension("json"), pin.to_string()).unwrap();
}

// Project preview and apply keep these clean-tree forms with one exact reason.
// Returns what each run printed.
#[cfg(unix)]
fn conservative_project(
    case: &str,
    reason: &str,
    wrapper: bool,
) -> Vec<(serde_json::Value, Vec<u8>)> {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let setup = Command::new(python())
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/generate_executor_sweep.py"),
        )
        .arg("setup")
        .arg(&fixture.0)
        .arg("run-mixed")
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    // Keep the unrelated finished orphan out of apply removal.
    fs::write(fixture.0.join("wt-finished/keep"), "unrelated data").unwrap();
    let tree = fixture.0.join("wt-clean");
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    let bin = fixture.0.join("bin");
    fs::create_dir(&bin).unwrap();
    match case {
        "sparse" => git(
            &tree,
            &["sparse-checkout", "set", "--no-cone", ".gitignore"],
        ),
        "nested" => {
            fs::create_dir(tree.join("nested")).unwrap();
            fs::write(tree.join("nested/known"), "known").unwrap();
            git(&tree, &["add", "."]);
            git(&tree, &["commit", "-qm", "nested"]);
            git(
                &fixture.repo(),
                &["merge", "--ff-only", "mir-dispatch/clean"],
            );
            fs::write(tree.join("nested/.git"), "gitdir: nowhere\n").unwrap();
        }
        // Some filesystems refuse such names, so the index output carries one.
        "non-utf8" => {
            fs::write(
                bin.join("git"),
                "#!/bin/sh\nif test \"$1\" = -C && test \"$2\" = \"$TREE\" && test \"$3\" = ls-files; then\n  printf 'H raw-\\377\\000'\n  exit 0\nfi\nexec /usr/bin/git \"$@\"\n",
            )
            .unwrap();
            fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        _ => panic!("unknown clean-tree form"),
    }
    let before = tree_bytes(&tree);
    if wrapper {
        install_wrapper(&fixture.repo());
    }
    let mut answers = vec![];
    for apply in [false, true] {
        let mut command = Command::new(if wrapper {
            python()
        } else {
            env!("CARGO_BIN_EXE_executor-query").into()
        });
        if wrapper {
            command
                .args(["-m", "tools.mir_executor"])
                .env("PYTHONDONTWRITEBYTECODE", "1");
        } else {
            command.arg("--home-root").arg(fixture.repo());
        }
        command
            .current_dir(fixture.repo())
            .args(["sweep", "--jobs-db"])
            .arg(fixture.0.join("jobs.db"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("TREE", &tree);
        if apply {
            command.arg("--apply");
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let reasons = result["preserved_worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["path"] == serde_json::json!(tree))
            .map(|e| e["reasons"].clone());
        assert_eq!(
            reasons,
            Some(serde_json::json!([reason])),
            "apply={apply}: {result}"
        );
        for key in ["removable_worktrees", "removed_worktrees"] {
            assert!(
                !result[key]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!(tree)),
                "{result}"
            );
        }
        assert_eq!(tree_bytes(&tree), before, "apply={apply}");
        answers.push((normalize(result, &fixture.0), output.stderr));
    }
    answers
}
#[cfg(unix)]
#[test]
fn conservative_sparse_tree() {
    conservative_project("sparse", "index-flags-present", false);
}
#[cfg(unix)]
#[test]
fn conservative_nested_git_file() {
    conservative_project("nested", "untracked-tree-entry", false);
}
#[cfg(unix)]
#[test]
fn conservative_non_utf8_index_name() {
    conservative_project("non-utf8", "inspection-failed:index", false);
}
// This form also needs the caller's environment, which carries its Git.
#[cfg(unix)]
#[test]
fn conservative_wrapper_gives_the_native_answer() {
    let [native, wrapper] = [false, true]
        .map(|wrapper| conservative_project("non-utf8", "inspection-failed:index", wrapper));
    assert_eq!(wrapper, native);
}

// The account route is preview only and skips the project index and walk, so
// it lists an empty-directory tree that project preview and apply keep.
#[cfg(unix)]
#[test]
fn conservative_account_preview_empty_directory() {
    use handoff_packet::{account_executor::target_triple, user_runtime_install::sha256_bytes};
    use serde_json::{Value, json};
    let fixture = Fixture::new();
    let project = fixture.repo();
    let home = fixture.0.join("capabilities");
    let bin = home.join("active/plugins/mir-lifecycle-hooks/bin");
    fs::create_dir_all(&bin).unwrap();
    let mut artifacts = serde_json::Map::new();
    for (name, source) in [
        ("mir", env!("CARGO_BIN_EXE_mir")),
        ("executor-query", env!("CARGO_BIN_EXE_executor-query")),
    ] {
        fs::copy(source, bin.join(name)).unwrap();
        let bytes = fs::read(bin.join(name)).unwrap();
        artifacts.insert(
            name.into(),
            json!({
                "plugin": "mir-lifecycle-hooks",
                "install_path": format!("bin/{name}"),
                "targets": {(target_triple().unwrap()): {"size": bytes.len(), "sha256": sha256_bytes(&bytes)}},
            }),
        );
    }
    let receipt = json!({
        "schema_version": 2,
        "commit": "a".repeat(40),
        "materialized_root": home.join("active"),
        "native_artifacts": artifacts,
    });
    fs::write(home.join("active.json"), receipt.to_string()).unwrap();
    fs::create_dir_all(project.join("tasks")).unwrap();
    fs::create_dir(fixture.0.join("session")).unwrap();
    let command = |program: &std::path::Path| {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("MIR_CAPABILITY_HOME", &home)
            .env("HOME", fixture.0.join("session"))
            .env("TMPDIR", fixture.0.join("session"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&project);
        command
    };
    let git = |args: &[&str]| {
        let out = command("/usr/bin/git".as_ref())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Sample",
        "-c",
        "user.email=sample@example.invalid",
        "commit",
        "--allow-empty",
        "-qm",
        "fixture",
    ]);
    let id = "4".repeat(32);
    let tree = project.join(".mir/dispatch-worktrees").join(&id);
    fs::create_dir_all(tree.parent().unwrap()).unwrap();
    git(&[
        "worktree",
        "add",
        "-qb",
        &format!("mir-dispatch/{id}"),
        tree.to_str().unwrap(),
    ]);
    fs::create_dir(tree.join("empty-directory")).unwrap();
    let before = tree_bytes(&tree);
    let account = |extra: &[&str]| {
        command(&bin.join("executor-query"))
            .arg("--account-executor")
            .arg(&home)
            .arg("--home-root")
            .arg(&project)
            .arg("sweep")
            .args(extra)
            .output()
            .unwrap()
    };
    let preview = account(&[]);
    assert_eq!(preview.status.code(), Some(0), "{preview:?}");
    assert!(preview.stderr.is_empty(), "{preview:?}");
    let report: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(report["removable_worktrees"], json!([tree]), "{report}");
    assert_eq!(report["preserved_worktrees"], json!([]), "{report}");
    assert_eq!(tree_bytes(&tree), before);
    let refused = account(&["--apply"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    assert_eq!(
        refused.stderr,
        b"mir executor: sweep requires Python compatibility; use the existing project executor\n"
    );
    assert_eq!(tree_bytes(&tree), before);
    // Project routes run last: apply creates the ledger the account route reads.
    for apply in [false, true] {
        let mut route = command(env!("CARGO_BIN_EXE_executor-query").as_ref());
        route.arg("--home-root").arg(&project).arg("sweep");
        if apply {
            route.arg("--apply");
        }
        let output = route.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            result["preserved_worktrees"],
            json!([{"path": tree, "reasons": ["untracked-tree-entry"]}]),
            "apply={apply}: {result}"
        );
        assert_eq!(result["removable_worktrees"], json!([]), "{result}");
        assert_eq!(result["removed_worktrees"], json!([]), "{result}");
        assert_eq!(tree_bytes(&tree), before, "apply={apply}");
    }
}
