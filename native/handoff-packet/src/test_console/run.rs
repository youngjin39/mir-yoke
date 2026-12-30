//! One bounded child of this host. Only the declared argv runs, in the project itself.
use super::{
    Project, Reply,
    child::{self, Ended},
    contract::{self, Check},
    record::Run,
    resolver, verdict,
};
use crate::{
    executor_worktree::redact_secret_like_content, mir_core::capabilities::mcp::closed_json_bytes,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    v: u8,
    kind: String,
    pub project: String,
    contract: String,
    // Null as in the view: there is no snapshot and no host policy to name.
    input: (),
    policy: (),
    source: Value,
    level: String,
    pub ids: Vec<String>,
    test: Option<String>,
    /// Only and always in a `prove`.
    #[serde(rename = "break", default, skip_serializing_if = "Option::is_none")]
    pub defect: Option<Defect>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Defect {
    Revert {
        revert: Vec<String>,
        base: Option<String>,
    },
    Patch {
        patch: String,
    },
}

pub(super) fn parse(input: &[u8], kind: &str) -> Option<Request> {
    let value = closed_json_bytes(input)?;
    let request: Request = serde_json::from_value(value.clone()).ok()?;
    (request.v == 1
        && request.kind == kind
        && request.defect.is_some() == (kind == "prove")
        && contract::valid_source(&request.source)
        && serde_json::to_value(&request).ok()? == value)
        .then_some(request)
}

/// Adds one test name where the framework takes an exact name. A declaration that already
/// selects tests, or hides the framework behind a wrapper, has no such place.
fn exact(
    check: &Check,
    cwd: &Path,
    argv: &mut Vec<String>,
    name: &str,
) -> Result<(), &'static str> {
    // pytest reads arguments from a file for `@name`.
    if name.is_empty()
        || name.starts_with(['-', '@'])
        || name.chars().count() > 512
        || name.chars().any(char::is_control)
    {
        return Err("invalid-test");
    }
    let after = |word: &str, from: usize| {
        let is = |a: &String| resolver::program(a) == Some(word);
        Some(from + argv.get(from..)?.iter().position(is)? + 1)
    };
    let free = match check.adapter.as_str() {
        "pytest" => after("pytest", 0).filter(|&at| {
            let selects =
                |a: &String| !a.starts_with('-') && (a.contains("::") || cwd.join(a).exists());
            name.contains("::") && !argv[at..].iter().any(selects)
        }),
        "unittest" => after("unittest", 0)
            .filter(|&at| at > 1 && argv[at - 2] == "-m")
            .filter(|&at| argv[at..].iter().all(|a| a.starts_with('-'))),
        "cargo" => after("cargo", 0).and_then(|at| after("test", at)),
        "flutter" => after("flutter", 0)
            .or_else(|| after("dart", 0))
            .and_then(|at| after("test", at))
            .filter(|&at| {
                let named = ["--name", "--plain-name", "-n", "-N"];
                let selects = |a: &String| {
                    named.iter().any(|flag| a.starts_with(flag))
                        || !a.starts_with('-') && (a.contains(".dart") || cwd.join(a).exists())
                };
                let file = name.split_once("::").map(|(file, _)| file);
                file.is_some_and(|file| file.ends_with(".dart")) && !argv[at..].iter().any(selects)
            }),
        _ => None,
    };
    let at = free.ok_or("no-exact-test")?;
    let mut test = name;
    if check.adapter == "cargo" {
        let end = argv[at..].iter().position(|a| a == "--");
        let end = end.map_or(argv.len(), |i| at + i);
        if end == argv.len() {
            argv.push("--".into());
        }
        argv.push("--exact".into());
        // `target/path` builds one target; the name of a doc test also holds a slash.
        if let Some((target, path)) = name.split_once('/')
            && !target.is_empty()
            && target
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
            && !path.starts_with('-')
            && !path.is_empty()
            && !path.contains(['/', '.', ' '])
        {
            test = path;
            let selected = match target {
                "lib" => vec!["--lib".into()],
                _ => vec!["--test".into(), target.into()],
            };
            argv.splice(end..end, selected);
        }
    } else if check.adapter == "flutter"
        && let Some((file, full)) = name.split_once("::")
    {
        // The option takes a pattern and looks for it anywhere in the full name.
        argv.extend(["--name".into(), format!("^{}$", regex::escape(full))]);
        test = file;
    }
    argv.push(test.into());
    Ok(())
}

/// The crate's own grammar for secret names, and names that hold such a word anywhere.
fn credential(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let line = format!("{name}=x");
    ["TOKEN", "SECRET", "PASSWORD", "CREDENTIAL", "API_KEY"]
        .iter()
        .any(|word| upper.contains(word))
        || redact_secret_like_content(&line).map_or(true, |clean| clean != line)
}

/// What one start of the check showed. Nothing of it is saved yet.
pub(super) struct Seen {
    pub ended: Ended,
    pub status: &'static str,
    /// Only `prove` asks for it.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub tested: bool,
    pub result: Value,
}

pub(super) fn run(input: &[u8]) -> Result<Reply, &'static str> {
    let request = parse(input, "run").ok_or("invalid-request")?;
    let project = super::project()?;
    let start = admit(&request, &project)?;
    #[cfg(unix)]
    let _shared = super::record::lock(&project.root, false)?;
    let record = Run::create(&request.project)?;
    let seen = start(&record).inspect_err(|_| record.discard())?;
    Ok(record.finish(&seen.ended, seen.status, seen.result))
}

/// Admits the one check that a request names. The answer starts it once per call.
pub(super) fn admit<'a>(
    request: &'a Request,
    project: &'a Project,
) -> Result<impl Fn(&Run) -> Result<Seen, &'static str> + 'a, &'static str> {
    contract::working(&request.source)?;
    let contract = project.contract.as_ref().ok_or("missing-contract")?;
    if contract.project != request.project {
        return Err("project-mismatch");
    }
    if project.hash != request.contract {
        return Err("contract-changed");
    }
    let mut chosen = contract.checks.iter().filter(|check| {
        check.level == request.level && (request.ids.is_empty() || request.ids.contains(&check.id))
    });
    let check = chosen.next().ok_or("unknown-check")?;
    if request.ids.len() > 1 || chosen.next().is_some() {
        return Err("one-check-per-run");
    }
    let (mut argv, tool) = project.admit(check)?;
    let cwd = resolver::cwd(&project.root, check);
    if let Some(name) = &request.test {
        exact(check, &cwd, &mut argv, name)?;
    }
    Ok(move |record: &Run| {
        let removed: Vec<OsString> = std::env::vars_os()
            .map(|(name, _)| name)
            .filter(|name| credential(&name.to_string_lossy()))
            .collect();
        let mut command = resolver::start(&tool);
        command
            .args(&argv[1..])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in &removed {
            command.env_remove(name);
        }
        let started = Instant::now();
        let limit = Duration::from_secs(check.timeout_s.into());
        let ended = child::run(&mut command, limit).map_err(|_| "spawn-failed")?;
        let duration = started.elapsed().as_millis() as u64;
        let verdict = verdict::judge(&check.adapter, &cwd, &ended);
        let mut gaps = super::GAPS.to_vec();
        if !argv[0].contains('/') {
            gaps.push("tool-unpinned");
        }
        if !record.prune() {
            gaps.push("old-runs-kept");
        }
        let mut removed: Vec<_> = removed.iter().map(|n| n.to_string_lossy()).collect();
        removed.sort_unstable();
        let result = json!({
            "v":1,"kind":"result","run":record.id,"project":contract.project,"root":project.root.to_string_lossy(),
            "contract":project.hash,"input":null,"policy":null,"backend":null,"source":request.source,
            "check":check.id,"level":check.level,"claim":check.claim,"adapter":check.adapter,"test":request.test,
            "argv":argv,"tool":tool.to_string_lossy(),"cwd":check.cwd,"env_removed":removed,
            "status":verdict.status,"observed":verdict.observed,"exit":ended.exit,"signal":ended.signal,
            "ended_by":ended.by,"group_ended":ended.group_ended,"timeout_s":check.timeout_s,
            "start_ms":record.start_ms,"duration_ms":duration,"counts":verdict.counts,
            "failures":verdict.failures,"more_failures":verdict.more,
            "logs":{"stdout":ended.stdout.log(&record.dir.join("stdout.log")),
                "stderr":ended.stderr.log(&record.dir.join("stderr.log"))},
            "gaps":gaps
        });
        Ok(Seen {
            ended,
            status: verdict.status,
            tested: verdict.tested,
            result,
        })
    })
}
