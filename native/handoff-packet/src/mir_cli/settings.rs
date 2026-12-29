//! `mir settings`: the shared values of the current project, each with the layer it comes from,
//! and the account file beside the defaults of the installed release. Read-only.
use crate::closing_check;
use crate::delegation_policy::{PROJECT_FILE, account_document};
use crate::executor_policy::{ACCOUNT, PROJECT, resolve_layers};
use crate::global_settings::{RELEASE, defaults};
use crate::mir_cli::context::limits;
use crate::plugin_pre_tool_entry::{find_git_root, read_harness_object};
use crate::repo_kind::plugin_version;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

const USAGE: &str = "usage: mir settings [--diff-release]\n";
const HELP: &str = "\nShows the shared settings that hold in this project, each with the layer it comes from:\n\
delegation, model routes, closing check, limits. Reads only.\n\n  \
--diff-release  the account file beside the defaults of the installed release\n";

/// Exit code, stdout and stderr. `account` is asked for only when there is something to show.
pub fn main(argv: &[&str], account: impl FnOnce() -> Option<PathBuf>) -> (i32, String, String) {
    let failed = |reason: &str| (1, String::new(), format!("[mir settings] {reason}\n"));
    match argv {
        ["--help" | "-h"] => return (0, format!("{USAGE}{HELP}"), String::new()),
        [] | ["--diff-release"] => {}
        _ => return (2, String::new(), USAGE.to_owned()),
    }
    let Some(file) = account() else {
        return failed("account home unavailable");
    };
    if argv.is_empty() {
        return match std::env::current_dir() {
            Ok(cwd) => show(&find_git_root(&cwd).unwrap_or(cwd), &file),
            Err(error) => failed(&error.to_string()),
        };
    }
    match diff(&file) {
        Ok(text) => (0, text, String::new()),
        Err(reason) => failed(&format!("{}: {reason}", file.display())),
    }
}

fn show(project: &Path, file: &Path) -> (i32, String, String) {
    let mut warning = String::new();
    if std::env::var_os("MIR_SUB_AGENT_POLICY").is_some_and(|named| !named.is_empty()) {
        warning.push_str("[mir settings] MIR_SUB_AGENT_POLICY is set: the executor reads the file it names in place of the account file\n");
    }
    let resolved = resolve_layers(project, file, true, warning);
    let (policy, decided) = (&resolved.policy, &resolved.delegation);
    let mode_layer = match decided.source.as_deref() {
        None => RELEASE,
        Some(PROJECT_FILE) => PROJECT,
        Some(_) => ACCOUNT,
    };
    // Only the account file can set the permission, and only `allowed` allows.
    let account = account_document(file).ok().flatten().map(Value::Object);
    let launch = account.map(|data| data["delegation"]["claude_sub_agent_codex_launch"].clone());
    let launch_layer = match launch {
        Some(value) if !value.is_null() => ACCOUNT,
        _ => RELEASE,
    };
    let launch = ["forbidden", "allowed"][usize::from(decided.codex_launch_allowed)];
    let route = |name: &str, category: &str| {
        let route = policy.category(category);
        let field = |key: &str| route[key].as_str().unwrap_or("-").to_owned();
        let (model, effort) = (field("model"), field("reasoning_effort"));
        if (model.as_str(), effort.as_str()) == ("-", "-") {
            return format!("{name}: not set\n");
        }
        let layer = if resolved.own.contains(category) {
            PROJECT
        } else {
            resolved.routing_layer
        };
        format!("{name}: {model} {effort} ({layer})\n")
    };
    let mut out = format!(
        "project: {}\naccount: {}\nrelease: {}\ndelegation.mode: {} ({mode_layer})\ndelegation.claude_sub_agent_codex_launch: {launch} ({launch_layer})\n",
        project.display(),
        file.display(),
        plugin_version(),
        policy.mode(),
    );
    out.push_str(&route("routing.default", ""));
    let routing = &policy.snapshot()["routing"]["by_category"];
    for category in routing.as_object().into_iter().flat_map(|map| map.keys()) {
        out.push_str(&route(&format!("routing.by_category.{category}"), category));
    }
    let mut warning = policy.warning.clone();
    let own = read_harness_object(project, "project-policy.json");
    let own = own.as_ref().map(Option::as_deref).map_err(|reason| *reason);
    match closing_check::settings(own, || Some(file.to_owned())) {
        Ok(values) => {
            let ((mode, mode_layer), (files, files_layer)) = (values.mode, values.files);
            out.push_str(&format!(
                "closing_check.mode: {} ({mode_layer})\nclosing_check.files: {files} ({files_layer})\n",
                mode.name()
            ));
            if let Some(reason) = values.warning {
                warning.push_str(&format!("[mir settings] {reason}\n"));
            }
        }
        Err(reason) => warning.push_str(&format!("[mir settings] {reason}\n")),
    }
    // Only the project sets these, so without a value there is no line.
    match limits::read(project) {
        Ok((_, values)) => {
            for key in limits::KEYS {
                if let Some(value) = values.get(key).and_then(Value::as_str) {
                    out.push_str(&format!("context_pull.{key}: {value} ({PROJECT})\n"));
                }
            }
        }
        Err(reason) => warning.push_str(&format!("[mir settings] {reason}\n")),
    }
    (0, out, warning)
}

fn diff(file: &Path) -> Result<String, &'static str> {
    let version = plugin_version();
    let shown = file.display();
    let Some(mut account) = account_document(file)? else {
        return Ok(format!(
            "{shown} does not exist; release {version} writes its defaults there in the next session of a project that opted in\n"
        ));
    };
    let writer = match account.remove(RELEASE) {
        Some(release) => format!("release {}", release["version"].as_str().unwrap_or("?")),
        None => "no release".to_owned(),
    };
    let mut lines = String::new();
    let mut release = defaults();
    // These defaults stand in the program and not in the file that a release writes.
    if let Some(member) = account.get(closing_check::FAMILY) {
        let values = closing_check::release_values(member);
        release.insert(closing_check::FAMILY.to_owned(), values);
    }
    let (account, release) = (Value::Object(account), Value::Object(release));
    compare("", Some(&account), Some(&release), &mut lines);
    if lines.is_empty() {
        lines.push_str("no difference\n");
    }
    Ok(format!(
        "{shown} (written by {writer}) and the defaults of release {version}:\n{lines}"
    ))
}

/// One line for each value that differs, named by its path.
fn compare(name: &str, account: Option<&Value>, release: Option<&Value>, lines: &mut String) {
    if account == release {
        return;
    }
    if let (Some(Value::Object(account)), Some(Value::Object(release))) = (account, release) {
        let keys: BTreeSet<_> = account.keys().chain(release.keys()).collect();
        for key in keys {
            let name = format!("{name}.{key}");
            compare(&name, account.get(key), release.get(key), lines);
        }
        return;
    }
    let text = |value: Option<&Value>| value.map_or("not set".to_owned(), Value::to_string);
    let (account, release) = (text(account), text(release));
    let name = name.strip_prefix('.').unwrap_or(name);
    lines.push_str(&format!("{name}: account {account}, release {release}\n"));
}
