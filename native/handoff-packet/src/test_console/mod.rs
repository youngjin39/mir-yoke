//! Read-only project test discovery. No host admission or runner is installed here.
#![forbid(unsafe_code)]
pub(crate) mod contract;
pub(crate) mod files;
pub(crate) mod resolver;

use crate::{adoption_fs, digest::Sha256};
use contract::{Contract, KEYS};
use files::{FILE, KIT, read};
use resolver::{Kit, resolve};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    path::Path,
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

fn refusal(op: &str, reason: &str, gaps: Vec<String>) -> Reply {
    let (code, status) = match reason {
        "invalid-request" | "invalid-contract" | "invalid-kit" | "too-large" => (2, "invalid"),
        "unreadable" | "output-limit" => (4, "error"),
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

fn inspect() -> Result<Reply, &'static str> {
    let mut input = Vec::new();
    io::stdin()
        .take(65537)
        .read_to_end(&mut input)
        .map_err(|_| "unreadable")?;
    if input.len() > 65536 {
        return Err("too-large");
    }
    let source = contract::source(&input).ok_or("invalid-request")?;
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
    let Some(contract) = contract else {
        return Ok(refusal(
            "inspect",
            "missing-contract",
            suggestions(&root, kit.as_ref()),
        ));
    };
    let hash = digest(&[
        b"contract-v1",
        bytes.as_deref().unwrap_or_default(),
        kit_bytes.as_deref().unwrap_or_default(),
    ]);
    let mut gaps = vec!["no-snapshot", "no-host-policy", "backend-unavailable"];
    if contract.checks.is_empty() {
        gaps.push("no-checks");
    }
    let rows: Vec<_> = contract
        .checks
        .iter()
        .map(|check| {
            let (resolved, reason) = match resolve(&contract.project, check, kit.as_ref()) {
                Ok(argv) => {
                    let reason = resolver::reason(&root, check, &argv[0]);
                    (Some(argv), reason)
                }
                Err(reason) => (None, reason),
            };
            json!({"check":check,"resolved":resolved,"effective":"blocked","reason":reason})
        })
        .collect();
    Ok((
        0,
        json!({"v":1,"kind":"view","project":contract.project,"source":source,"contract":hash,
        "input":null,"policy":null,"backend":null,"checks":rows,"gaps":gaps}),
    ))
}

pub fn console(args: &[OsString]) -> i32 {
    let op = args.first().and_then(|a| a.to_str()).unwrap_or("");
    let (code, reply) = match op {
        "inspect" if args.len() == 1 => {
            inspect().unwrap_or_else(|reason| refusal(op, reason, vec![]))
        }
        "run" | "show" => refusal(op, "not-built-in-this-version", vec![]),
        _ => refusal("inspect", "invalid-request", vec![]),
    };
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
