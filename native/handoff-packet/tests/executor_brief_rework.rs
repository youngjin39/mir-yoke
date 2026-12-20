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
            out.status
                .success()
                .then(|| PathBuf::from(String::from_utf8(out.stdout).unwrap().trim()))
        })
        .expect("Python is required for offline fixture setup")
}
fn project(case: &str) {
    let root = PathBuf::from(
        std::env::var_os("MIR_NATIVE_TEST_SCRATCH").unwrap_or_else(|| std::env::temp_dir().into()),
    )
    .join(format!("brief-rework-{}-{case}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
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
    let _ = fs::remove_dir_all(&root);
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
