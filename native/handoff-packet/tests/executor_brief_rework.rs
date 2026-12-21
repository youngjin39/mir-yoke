//! Project consumer-entry brief controls using an offline synthetic provider.
use std::{fs, path::PathBuf, process::Command};

fn python() -> PathBuf {
    ["python3", "python"]
        .into_iter()
        .find_map(|name| {
            let out = Command::new(name)
                .args(["-c", "import sys; print(sys.executable)"])
                .output()
                .ok()?;
            // An alias can succeed without printing a path: skip empty or
            // undecodable output and require the selected interpreter to run.
            let path = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
            (out.status.success()
                && Command::new(&path)
                    .args(["-c", "pass"])
                    .output()
                    .is_ok_and(|check| check.status.success()))
            .then_some(path)
        })
        .expect("Python is required for offline fixture setup")
}
// Removes a scratch directory this test created exclusively, also on a panic.
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn project(case: &str) {
    let root = PathBuf::from(
        std::env::var_os("MIR_NATIVE_TEST_SCRATCH").unwrap_or_else(|| std::env::temp_dir().into()),
    )
    .join(format!("brief-rework-{}-{case}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let cleanup = Cleanup(root.clone());
    let out=Command::new(python()).arg("-c").arg(r#"
import runpy,pathlib,sys,json,sqlite3,subprocess
crate,root=map(pathlib.Path,sys.argv[1:3]); binary=sys.argv[3]; case=sys.argv[4]
p=runpy.run_path(str(crate.parents[1]/'tests/fixtures/executor_brief_policy_support.py'))
root=root/'repo'; _,env,args=p['seed'](root,False)
payload=p['brief_payload']()
if case=='missing': payload.pop('version')
if case.startswith('v1'):
 payload.update(version=1, verification_ids=[], verification_commands=['check'])
(root/'brief.json').write_text(json.dumps(payload))
if case in ('saved','v1-resume'):
 args=p['DISPATCH']['resume'](root,'current')
 with sqlite3.connect(root/'tasks/jobs.db') as db:
  opts=json.loads(db.execute('SELECT dispatch_options_json FROM jobs').fetchone()[0]); opts['verify_cmds']=[] if case=='v1-resume' else ['python-tests']
  db.execute('UPDATE jobs SET codex_args=?, dispatch_options_json=?',(json.dumps(['exec','REPLACED RESUME PROMPT'] if case=='saved' else []),json.dumps(opts)))
if case=='v1-background': args+=['--background']
out=subprocess.run([binary,'--home-root',str(root),*args],env=env,cwd=root,capture_output=True,text=True)
print(out.stdout); print(out.stderr)
assert out.returncode==(0 if case=='missing' else 2 if case=='saved' else 1), (case,out.returncode,out.stdout,out.stderr)
assert (root/'provider-methods').exists()==(case=='missing')
if case=='saved': assert 'requires Python compatibility' in out.stderr
if case.startswith('v1'): assert 'diagnostic-only' in out.stderr
"#).arg(env!("CARGO_MANIFEST_DIR")).arg(&root).arg(env!("CARGO_BIN_EXE_executor-query")).arg(case).output().unwrap();
    drop(cleanup);
    assert!(
        out.status.success(),
        "{case}: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
#[test]
fn project_saved_prompt_refused() {
    project("saved");
}
#[test]
fn project_missing_version_defaults_to_v2() {
    project("missing");
}
#[test]
fn project_v1_foreground_refused() {
    project("v1-foreground");
}
#[test]
fn project_v1_background_refused() {
    project("v1-background");
}
#[test]
fn project_v1_resume_refused() {
    project("v1-resume");
}
// The child sees only the stub PATH. A successful alias that prints nothing,
// undecodable bytes or a path that does not run must not be selected, a
// failed alias falls through, and with neither interpreter the fixed setup
// message remains.
#[cfg(unix)]
#[test]
fn python_discovery_skips_empty_successful_alias() {
    use std::os::unix::fs::PermissionsExt;
    const RECORD: &str = "MIR_PYTHON_DISCOVERY_RECORD";
    if let Some(record) = std::env::var_os(RECORD) {
        fs::write(record, python().as_os_str().as_encoded_bytes()).unwrap();
        return;
    }
    let real = python();
    let probe = Command::new(&real)
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let expected = String::from_utf8(probe.stdout).unwrap().trim().to_owned();
    let root = PathBuf::from(
        std::env::var_os("MIR_NATIVE_TEST_SCRATCH").unwrap_or_else(|| std::env::temp_dir().into()),
    )
    .join(format!("python-discovery-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let working = format!("exec '{}' \"$@\"", real.display());
    let mut outcomes = vec![];
    for (case, python3, python) in [
        ("empty-success", "exit 0", working.as_str()),
        ("undecodable", "printf '\\377\\n'", working.as_str()),
        ("not-runnable", "echo \"$0.absent\"", working.as_str()),
        ("failed-alias", "echo \"${0%3}\"; exit 49", working.as_str()),
        ("none", "exit 1", "exit 1"),
    ] {
        let bin = root.join(case);
        fs::create_dir_all(&bin).unwrap();
        for (name, body) in [("python3", python3), ("python", python)] {
            fs::write(bin.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let record = root.join(format!("{case}.selected"));
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "python_discovery_skips_empty_successful_alias"])
            .env(RECORD, &record)
            .env("PATH", &bin)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&child.stdout) + String::from_utf8_lossy(&child.stderr);
        outcomes.push((
            case,
            child.status.success(),
            fs::read_to_string(&record).ok(),
            text.lines()
                .any(|line| line == "Python is required for offline fixture setup"),
        ));
    }
    assert_eq!(
        outcomes,
        [
            ("empty-success", true, Some(expected.clone()), false),
            ("undecodable", true, Some(expected.clone()), false),
            ("not-runnable", true, Some(expected.clone()), false),
            ("failed-alias", true, Some(expected), false),
            ("none", false, None, true),
        ]
    );
}
