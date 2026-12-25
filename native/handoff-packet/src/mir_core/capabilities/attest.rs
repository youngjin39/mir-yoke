//! `attest` and `finalize`: what an operator saw a runtime load, and the end of an activation.
//!
//! With `--apply` they write below the guard folder of the capability home: `attest` the receipt,
//! `finalize` the lock of the project and then the receipt. Nothing is taken back: a stop between
//! the two leaves a lock that is active beside a receipt without the finalization.
#![forbid(unsafe_code)]
use super::enrollment::{self, State};
use super::files::{object, refused, rows, text, texts};
use super::reader::{Reader, Request, elsewhere};
use super::{mcp, status};
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::{Value, python_strip};
use std::{collections::BTreeSet, env, path::Path};

/// What the operator saw in a new session of one runtime.
pub struct Seen<'a> {
    pub runtime: &'a str,
    pub skills: Vec<&'a str>,
    pub hooks: Vec<&'a str>,
    pub server: Value,
}

pub fn attest(
    request: &Request,
    seen: &Seen,
    apply: bool,
    host: &mut impl Host,
) -> Result<Value, Error> {
    let reader = Reader::open(request, host)?;
    if apply {
        reader.guarded(host, |reader, host| attested(reader, seen, true, host))
    } else {
        reader.settled(
            request,
            ("attest", "ready_to_attest"),
            host,
            |reader, host| attested(reader, seen, false, host),
        )
    }
}
pub fn finalize(
    request: &Request,
    restarted: bool,
    apply: bool,
    host: &mut impl Host,
) -> Result<Value, Error> {
    let reader = Reader::open(request, host)?;
    if apply {
        reader.guarded(host, |reader, host| {
            finalized(reader, restarted, true, host)
        })
    } else {
        let names = ("finalize", "ready_to_finalize");
        reader.settled(request, names, host, |reader, host| {
            finalized(reader, restarted, false, host)
        })
    }
}

/// The lock of the project and the state of the account, when the provider is the one of the lock.
fn synced<'a>(reader: &'a Reader, before: &str) -> Result<(Value, State<'a>), Error> {
    let message = || refused(format!("capabilities must be synced before {before}"));
    let lock = reader.lock()?.ok_or_else(message)?;
    let state = State::read(reader)?;
    if state.older() {
        return Err(elsewhere());
    }
    let plugins: Vec<_> = rows(lock.get("plugins"))
        .map(|row| row.0.to_owned())
        .collect();
    if !state.active_integrity(Some(&lock), &plugins)? {
        let message = "active capability provider failed current validation";
        return Err(refused(message));
    }
    Ok((lock, state))
}

fn attested(
    reader: &Reader,
    seen: &Seen,
    apply: bool,
    host: &mut impl Host,
) -> Result<Value, Error> {
    let (lock, state) = synced(reader, "runtime attestation")?;
    let (runtime, commit) = (seen.runtime, enrollment::commit(lock.get("source")));
    if state.receipt["commit"] != *commit {
        let message = "active provider receipt does not match the project lock";
        return Err(refused(message));
    }
    let (skills, hooks) = status::expected(&reader.config, &lock)?;
    let names = |names: &[&'_ str]| -> BTreeSet<String> {
        let names = names.iter().map(|name| python_strip(name).to_owned());
        names.filter(|name| !name.is_empty()).collect()
    };
    let (seen_skills, seen_hooks) = (names(&seen.skills), names(&seen.hooks));
    let missing_skills: Vec<_> = skills
        .difference(&seen_skills)
        .map(String::as_str)
        .collect();
    let missing_hooks: Vec<_> = hooks.difference(&seen_hooks).map(String::as_str).collect();
    let session = session(runtime)?;
    let session = session.as_deref();
    let valid = session.is_some_and(status::session_id);
    let installation = &state.receipt["installation_sessions"][reader.key.as_str()][runtime];
    let new = valid && installation.as_str() != session;
    let activation = state.activation(&lock["plugins"], &lock["registration"], false, host)?;
    let evidence = &activation["runtimes"][runtime];
    let installed = evidence["verified"] == Value::Bool(true);
    let server = state.observed(&lock, runtime, session, &seen.server, Some(evidence), host)?;
    let kind = if lock["plugins"].get(mcp::NAME).is_some() {
        status::WITH_SERVER
    } else {
        status::WITH_HOOKS
    };
    let ready = missing_skills.is_empty() && missing_hooks.is_empty() && installed && new && server;
    let mut result = object([
        ("operation", text("attest")),
        ("dry_run", Value::Bool(!apply)),
        ("runtime", text(runtime)),
        ("session_id", session.map_or(Value::Null, text)),
        ("missing_skills", texts(missing_skills.iter().copied())),
        ("missing_hooks", texts(missing_hooks.iter().copied())),
        ("runtime_verified", Value::Bool(installed)),
        ("new_session", Value::Bool(new)),
        ("attestation_kind", text(kind)),
        ("mcp_verified", Value::Bool(server)),
        ("ready_to_attest", Value::Bool(ready)),
    ]);
    if !apply {
        return Ok(result);
    }
    let missing = |what: &str, names: &[&str]| {
        let names = names.join(", ");
        format!("runtime {what} discovery is missing expected {what}s: {names}")
    };
    let fault = if !missing_skills.is_empty() {
        Some(missing("skill", &missing_skills))
    } else if !missing_hooks.is_empty() {
        Some(missing("hook", &missing_hooks))
    } else if !server {
        Some("MCP runtime evidence is missing, incomplete or stale".into())
    } else if !valid {
        let message = "runtime attestation requires a valid session id exposed by the current \
            runtime environment";
        Some(message.into())
    } else if !new {
        Some("runtime attestation requires a new runtime session".into())
    } else if !installed {
        Some("runtime plugin installation could not be verified".into())
    } else {
        None
    };
    if let Some(fault) = fault {
        return Err(refused(fault));
    }

    let mut discovery = member(&state.receipt, "discovery")
        .ok_or_else(|| refused("active provider discovery receipt is invalid"))?;
    let mut own = member(&discovery, &reader.key)
        .ok_or_else(|| refused("consumer discovery receipt is invalid"))?;
    let time = text(&host.now_iso()?);
    let plugins = rows(lock.get("plugins"));
    let plugins = plugins.map(|(name, row)| (name, row["sha256"].clone()));
    let mut row = object([
        ("commit", commit.clone()),
        ("plugins", object(plugins)),
        ("session_id", session.map_or(Value::Null, text)),
        (
            "observed_skills",
            texts(seen_skills.iter().map(String::as_str)),
        ),
        (
            "observed_hooks",
            texts(seen_hooks.iter().map(String::as_str)),
        ),
        ("attestation_kind", text(kind)),
        ("attested_at", time.clone()),
    ]);
    if seen.server.truthy() {
        set(&mut row, "observed_mcp", seen.server.clone());
    }
    set(&mut own, runtime, row);
    set(&mut discovery, &reader.key, own);
    let mut receipt = state.receipt.clone();
    set(&mut receipt, "discovery", discovery);
    set(&mut receipt, "updated_at", time.clone());
    write(reader, &reader.receipt_path(), &receipt, host)?;
    set(&mut result, "dry_run", Value::Bool(false));
    set(&mut result, "status", text("attested"));
    set(&mut result, "attested_at", time);
    Ok(result)
}

fn finalized(
    reader: &Reader,
    restarted: bool,
    apply: bool,
    host: &mut impl Host,
) -> Result<Value, Error> {
    let (mut lock, state) = synced(reader, "activation can be finalized")?;
    let mut activation = state.activation(&lock["plugins"], &lock["registration"], false, host)?;
    let discovery = state.discovery(&lock, &reader.key, host)?;
    let verified = |evidence: &Value| evidence["status"].as_str() == Some("verified");
    let (installed, observed) = (verified(&activation), verified(&discovery));
    if apply {
        let fault = if !restarted {
            Some("finalize --apply requires --after-restart attestation")
        } else if !installed {
            Some("runtime plugin installation could not be verified")
        } else if !observed {
            Some("required runtime skill discovery receipts are incomplete")
        } else {
            None
        };
        if let Some(fault) = fault {
            return Err(refused(fault));
        }
        let time = text(&host.now_iso()?);
        let mut registration = lock["registration"].clone();
        set(&mut registration, "status", text("active"));
        set(&mut registration, "finalized_at", time.clone());
        set(&mut lock, "registration", registration);
        let mut receipt = state.receipt.clone();
        set(&mut receipt, "activation", activation["runtimes"].clone());
        set(&mut receipt, "finalized_at", time);
        write(reader, &reader.lock_path(), &lock, host)?;
        write(reader, &reader.receipt_path(), &receipt, host)?;
        set(&mut activation, "status", text("active"));
    }
    let mut result = object([
        ("operation", text("finalize")),
        ("dry_run", Value::Bool(!apply)),
        ("after_restart", Value::Bool(restarted)),
        ("activation", activation),
        ("discovery", discovery),
    ]);
    if !apply {
        set(
            &mut result,
            "ready_to_finalize",
            Value::Bool(installed && observed),
        );
    }
    Ok(result)
}

/// The name that the runtime gives its running session.
fn session(runtime: &str) -> Result<Option<String>, Error> {
    let names = if runtime == "claude-code" {
        ["CLAUDE_SESSION_ID", "CLAUDE_CODE_SESSION_ID"]
    } else {
        ["CODEX_THREAD_ID", "CODEX_SESSION_ID"]
    };
    let found = names
        .iter()
        .filter_map(env::var_os)
        .find(|name| !name.is_empty());
    found
        .map(|name| name.into_string().map_err(|_| elsewhere()))
        .transpose()
}
/// An object inside a document; a new one where the document has none.
fn member(document: &Value, key: &str) -> Option<Value> {
    let member = document.get(key).cloned().unwrap_or_else(|| object([]));
    member.is_object().then_some(member)
}
fn set(document: &mut Value, key: &str, value: Value) {
    if let Value::Object(fields) = document {
        fields.insert(key.into(), value);
    }
}
/// Replaces a state document at once. From the first write on, a fault is a refusal: the Python
/// program must not start on what is half written.
fn write(
    reader: &Reader,
    path: &Path,
    document: &Value,
    host: &mut impl Host,
) -> Result<(), Error> {
    if crate::executor_process_unix::interruption() != 0 {
        return Err(refused("interrupted"));
    }
    reader.safe()?;
    let written = host.atomic_write_json(path, document);
    written.map_err(|error| refused(error.message))
}
