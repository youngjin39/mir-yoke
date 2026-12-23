//! A review without a role file takes the category `final_review` of the settings. The portable
//! reader proves the same cases of `fixtures/review-route.json` in its `test_review_route.py`.
use handoff_packet::executor_policy::{agent_route, load};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, path::PathBuf};

#[path = "support/account_home.rs"]
mod account_home;
use account_home::AccountHome;

struct Case {
    spec: Value,
    account: AccountHome,
    root: PathBuf,
    _temp: tempfile::TempDir,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn cases() -> Vec<Case> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/review-route.json")).unwrap();
    let specs = fixture["cases"].as_array().unwrap().iter();
    let seed = |spec: &Value| {
        let account = AccountHome::new();
        let temp = tempfile::tempdir().unwrap();
        // As in AccountHome: a canonical Windows path carries a verbatim prefix.
        let root = if cfg!(windows) {
            temp.path().to_owned()
        } else {
            temp.path().canonicalize().unwrap()
        };
        let files = spec.get("files").unwrap_or(&fixture["files"]);
        for (path, content) in files.as_object().unwrap() {
            let text = content.as_str().map(str::to_owned);
            let text = text.unwrap_or_else(|| content.to_string());
            match path.as_str() {
                "account" => account.set(Some(&text)),
                path => write(&root.join(path), &text),
            }
        }
        if spec["hook"] == true {
            // The native form of a project's own route reads a definition of that name.
            write(
                &root.join("config/mir-executor.local.json"),
                r#"{"native_policy":{"version":1,"agent_route":{"source":"claude",
                    "criteria":"declared","backend":"codex","sandbox":"unset","invalid_lock":"empty"}}}"#,
            );
            write(
                &root.join(".claude/agents/operation.review.md"),
                "---\nexecution_backend: codex\n---\nProject route.\n",
            );
        }
        Case {
            spec: spec.clone(),
            account,
            root,
            _temp: temp,
        }
    };
    specs.map(seed).collect()
}

/// Every case is checked before the first difference is reported.
fn report(wrong: Vec<String>) {
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

fn compare(wrong: &mut Vec<String>, case: &Case, field: &str, actual: Value) {
    let expected = &case.spec[field];
    if actual != *expected {
        let name = &case.spec["name"];
        wrong.push(format!("{name}: {field} is {actual}, expected {expected}"));
    }
}

#[test]
fn the_route_names_model_and_effort_of_the_review() {
    let mut wrong = Vec::new();
    for case in cases() {
        let policy = load(&case.root, case.account.path(), &BTreeMap::new());
        let target = case.spec["target"].as_str().unwrap();
        let named = |route: Option<Value>| {
            let route = route.unwrap();
            json!([route["model"], route["reasoning_effort"]])
        };
        let (route, _) = agent_route(&case.root, target, &policy).unwrap();
        compare(&mut wrong, &case, "route", named(route));
        #[cfg(unix)]
        {
            use handoff_packet::executor_dispatch_provider::account_agent_route;
            use handoff_packet::executor_local::LocalConfig;
            let local = LocalConfig::load(&case.root).unwrap();
            let native = local.native_policy().unwrap();
            let route = account_agent_route(
                &case.root,
                target,
                &policy,
                native.as_ref(),
                None,
                None,
                None,
            );
            compare(&mut wrong, &case, "route", named(route.unwrap().0));
        }
    }
    report(wrong);
}

/// A `git` that ends when the test library reaches it, as the system's own does on a host that
/// hands the loader variable on. Without it the defect shows on a hosted runner only.
#[cfg(unix)]
fn strict_git() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("git.c");
    let text = r#"
#include <stdlib.h>
#include <unistd.h>
int main(int argc, char **argv) {
    if (getenv("DYLD_INSERT_LIBRARIES") || getenv("LD_PRELOAD")) abort();
    return execv("/usr/bin/git", argv);
}
"#;
    write(&source, text);
    let mut compiler = std::process::Command::new("/usr/bin/cc");
    let built = compiler
        .arg(&source)
        .arg("-o")
        .arg(dir.path().join("git"))
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    dir
}

#[cfg(unix)]
#[test]
fn a_dispatch_records_what_the_caller_and_the_route_name() {
    use handoff_packet::executor_registry::JobRegistry;
    use std::process::Command;
    let git_dir = strict_git();
    let path = format!("{}:/usr/bin:/bin", git_dir.path().display());
    let mut wrong = Vec::new();
    for case in cases() {
        let root = &case.root;
        write(
            &root.join("tasks/tdd.json"),
            r#"{"changes":[{"id":"sample","categories":{"unit":{"status":"planned"}}}]}"#,
        );
        write(
            &root.join("brief.json"),
            &json!({"expanded_goal":"Review the change.","target_agent":case.spec["target"]})
                .to_string(),
        );
        let clean = |program: &str| {
            let mut command = Command::new(program);
            command
                .current_dir(root)
                .env_clear()
                .env("PATH", &path)
                .env("HOME", case.account.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("CODEX_BIN", root.join("no-codex"))
                .env("MIR_EXECUTOR_PYTHON", root.join("no-python"));
            command
        };
        let git = clean("git").args(["init", "-q"]).status().unwrap();
        assert!(git.success());
        let mut command = clean(env!("CARGO_BIN_EXE_executor-query"));
        command.arg("--home-root").arg(root);
        command.args(["execute", "--dispatch", "--dispatch-brief", "brief.json"]);
        let arguments = case.spec["arguments"].as_array().into_iter().flatten();
        command.args(arguments.map(|argument| argument.as_str().unwrap()));
        let output = case.account.apply_to_child_only(&mut command);
        let output = output.output().unwrap();
        // The repository has no commit: the job ends after its route, before any provider.
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let registry = JobRegistry::open(&root.join("tasks/jobs.db")).unwrap();
        let row = registry.connection().query_row(
            "SELECT json_array(resolved_model, resolved_reasoning_effort) FROM jobs",
            [],
            |row| row.get::<_, String>(0),
        );
        let row = row.unwrap_or_else(|error| panic!("{error}: {output:?}"));
        compare(
            &mut wrong,
            &case,
            "job",
            serde_json::from_str(&row).unwrap(),
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        if stderr.contains("[mir policy]") != (case.spec["invalid_file"] == true) {
            wrong.push(format!("{}: {stderr}", case.spec["name"]));
        }
    }
    report(wrong);
}
