//! Project tests: what is declared, one bounded run of a declared check, its record, and
//! whether the check notices a defect.
#![forbid(unsafe_code)]
mod child;
pub(crate) mod contract;
pub(crate) mod files;
#[cfg(unix)]
mod pending;
#[cfg(unix)]
mod prove;
mod record;
pub(crate) mod resolver;
mod run;
mod verdict;

use crate::mir_cli::argparse::{names, parent_help};
use crate::{adoption_fs, digest::Sha256};
use contract::{Check, Contract, KEYS};
use files::{FILE, KIT, read};
use resolver::{Kit, resolve};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) fn digest(fields: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for field in fields {
        h.update(&(field.len() as u64).to_be_bytes());
        h.update(field);
    }
    h.finish()
}

type Reply = (i32, Value);
type Verb = fn(&[u8]) -> Result<Reply, &'static str>;
/// Every command with its line in the help, and in the same order what answers it.
const COMMANDS: [(&str, &str); 4] = [
    ("inspect", "show the declared checks"),
    ("run", "run one declared check in the working tree"),
    ("show", "read the record of a run again"),
    ("prove", "say whether a check notices a defect"),
];
#[cfg(unix)]
const VERBS: [Verb; COMMANDS.len()] = [inspect, run::run, record::show, prove::prove];
/// Nobody has shown on Windows that the files of the project come back after the console is ended
/// in the middle, so `prove` breaks none there.
#[cfg(not(unix))]
const VERBS: [Verb; COMMANDS.len()] = {
    const CLOSED: Verb = |_| {
        let gaps = vec!["no-shown-restore".into()];
        Ok(refusal("prove", "platform-not-built", gaps))
    };
    [inspect, run::run, record::show, CLOSED]
};
const ABOUT: &str = "Reads one JSON request from standard input and answers with one line of JSON.";
/// In the order of the commands: a request that works after the names are filled in.
const EXAMPLES: [&str; COMMANDS.len()] = [
    r#"{"v":1,"kind":"inspect","source":{"working":true,"add":[]}}"#,
    r#"{"v":1,"kind":"run","project":"<project>","contract":"<contract>","input":null,"policy":null,"source":{"working":true,"add":[]},"level":"unit","ids":["<check>"],"test":null}"#,
    r#"{"v":1,"kind":"show","run":null}"#,
    r#"{"v":1,"kind":"prove","project":"<project>","contract":"<contract>","input":null,"policy":null,"source":{"working":true,"add":[]},"level":"unit","ids":["<check>"],"test":null,"break":{"revert":["<file>"],"base":null}}"#,
];
const NAMES: &str =
    "The answer of `mir test inspect` names the project, its contract and the checks.";
const GAPS: [&str; 3] = ["no-snapshot", "no-host-policy", "backend-unavailable"];

fn refusal(op: &str, reason: &str, gaps: Vec<String>) -> Reply {
    let (code, status) = match reason {
        "invalid-request" | "invalid-test" | "invalid-contract" | "invalid-kit" | "too-large"
        | "invalid-patch" => (2, "invalid"),
        "unreadable" | "output-limit" | "spawn-failed" | "record-unavailable"
        | "unfinished-run" | "unreadable-record" | "log-changed" => (4, "error"),
        _ => (3, "blocked"),
    };
    (
        code,
        json!({"v":1,"kind":"refusal","op":op,"status":status,"reason":reason,"field":null,"gaps":gaps}),
    )
}

pub(crate) fn suggestions(root: &Path, kit: Option<&Kit>) -> Vec<String> {
    let mut ids: Vec<_> = KEYS
        .iter()
        .filter(|key| kit.is_some_and(|k| k.recipe(key).is_ok()))
        .map(|k| format!("kit.{k}"))
        .collect();
    for (path, id) in [
        ("scripts/verify.sh", "verify"),
        ("scripts/verify_repository.sh", "verify-repository"),
        ("scripts/run_validation_gates.sh", "validation-gates"),
        (".github/workflows/validate.yml", "ci.validate"),
        (".mir/repo-profile.toml", "review-profile"),
    ] {
        if adoption_fs::parent(root, &root.join(path))
            .and_then(|p| p.identity())
            .is_ok_and(|v| v.is_some())
        {
            ids.push(id.into());
        }
    }
    ids
}

fn input() -> Result<Vec<u8>, &'static str> {
    let mut input = Vec::new();
    io::stdin()
        .take(65537)
        .read_to_end(&mut input)
        .map_err(|_| "unreadable")?;
    if input.len() > 65536 {
        return Err("too-large");
    }
    Ok(input)
}

/// The declaration in the current directory and the digest that binds it.
struct Project {
    root: PathBuf,
    contract: Option<Contract>,
    kit: Option<Kit>,
    hash: String,
}

fn project() -> Result<Project, &'static str> {
    let root = std::env::current_dir().map_err(|_| "unreadable")?;
    let bytes = read(&root, FILE)?;
    let contract = bytes
        .as_deref()
        .map(|b| Contract::parse(b).ok_or("invalid-contract"))
        .transpose()?;
    let kit_bytes = if contract.as_ref().is_none_or(Contract::references_kit) {
        read(&root, KIT)?
    } else {
        None
    };
    let kit = kit_bytes
        .as_deref()
        .map(|b| Kit::parse(b).ok_or("invalid-kit"))
        .transpose()?;
    let hash = digest(&[
        b"contract-v1",
        bytes.as_deref().unwrap_or_default(),
        kit_bytes.as_deref().unwrap_or_default(),
    ]);
    Ok(Project {
        root,
        contract,
        kit,
        hash,
    })
}

impl Project {
    /// What `run` starts for a check, or why it refuses. The request has no override.
    fn admit(&self, check: &Check) -> Result<(Vec<String>, PathBuf), &'static str> {
        match check.admission.as_str() {
            "auto" => {}
            "off" => return Err("disabled"),
            _ => return Err("approval-required"),
        }
        if check.adapter == "steps" {
            return Err("adapter-not-built");
        }
        let contract = self.contract.as_ref().ok_or("missing-contract")?;
        let argv = resolve(&contract.project, check, self.kit.as_ref())?;
        let tool = resolver::tool(&self.root, check, &argv[0])?;
        Ok((argv, tool))
    }
}

fn inspect(input: &[u8]) -> Result<Reply, &'static str> {
    let source = contract::source(input).ok_or("invalid-request")?;
    let project = project()?;
    let Some(contract) = &project.contract else {
        return Ok(refusal(
            "inspect",
            "missing-contract",
            suggestions(&project.root, project.kit.as_ref()),
        ));
    };
    let mut gaps = GAPS.to_vec();
    if contract.checks.is_empty() {
        gaps.push("no-checks");
    }
    let rows: Vec<_> = contract
        .checks
        .iter()
        .map(|check| {
            let (resolved, reason) = match resolve(&contract.project, check, project.kit.as_ref()) {
                Ok(argv) => {
                    let reason = resolver::reason(&project.root, check, &argv[0]);
                    (Some(argv), reason)
                }
                Err(reason) => (None, reason),
            };
            let admitted = contract::working(&source).and_then(|()| project.admit(check));
            let refusal = admitted.as_ref().err();
            let tool = admitted
                .as_ref()
                .ok()
                .map(|(_, tool)| tool.to_string_lossy());
            let effective = if tool.is_some() { "auto" } else { "blocked" };
            json!({"check":check,"resolved":resolved,"effective":effective,"reason":reason,
                "runnable":refusal.is_none(),"refusal":refusal,"tool":tool})
        })
        .collect();
    Ok((
        0,
        json!({"v":1,"kind":"view","project":contract.project,"source":source,"contract":project.hash,
        "input":null,"policy":null,"backend":null,"checks":rows,"gaps":gaps}),
    ))
}

pub fn console(args: &[OsString]) -> i32 {
    let op = args.first().and_then(|a| a.to_str()).unwrap_or("");
    if ["-h", "--help"].contains(&op) {
        let (names, commands) = (names(&COMMANDS, ","), parent_help(&COMMANDS));
        let text = format!("usage: mir test [-h] {{{names}}} ...\n\n{ABOUT}\n{commands}");
        let written = io::stdout().write_all(text.as_bytes());
        return if written.is_err() { 4 } else { 0 };
    }
    let verb = COMMANDS.iter().position(|command| command.0 == op);
    let help = |a: &OsString| a == "-h" || a == "--help";
    if let (Some(i), [_, option]) = (verb, args)
        && help(option)
    {
        let text = format!(
            "usage: mir test {op} [-h]\n\n{}\n\n{ABOUT}\n{NAMES}\n\nexample, from the project root:\n  \
             printf '%s\\n' '{}' | mir test {op}\n\noptions:\n  \
             -h, --help            show this help message and exit\n",
            COMMANDS[i].1, EXAMPLES[i]
        );
        let written = io::stdout().write_all(text.as_bytes());
        return if written.is_err() { 4 } else { 0 };
    }
    let (op, verb) = verb.map_or(("inspect", None), |i| (op, Some(VERBS[i])));
    let verb = verb.filter(|_| args.len() == 1).ok_or("invalid-request");
    #[cfg(unix)]
    let restored = prove::recover();
    let reply = verb.and_then(|verb| verb(&input()?));
    #[cfg_attr(not(unix), allow(unused_mut))]
    let (code, mut reply) = reply.unwrap_or_else(|reason| refusal(op, reason, vec![]));
    #[cfg(unix)]
    if let Some(restored) = restored {
        reply["restored"] = restored;
    }
    let body = reply.to_string();
    let (code, body) = if body.len() >= 2 * 1024 * 1024 {
        let (code, error) = refusal("inspect", "output-limit", vec![]);
        (code, error.to_string())
    } else {
        (code, body)
    };
    let mut stdout = io::stdout().lock();
    if writeln!(stdout, "{body}")
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return 4;
    }
    code
}
