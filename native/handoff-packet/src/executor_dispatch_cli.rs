//! CLI composition of isolated attempts, merge admission, review and finalization.
use crate::{
    executor_command_hooks::CommandHooks,
    executor_dispatch::{self, CodexAttempt, DispatchContext, DispatchOptions},
    executor_dispatch_provider::{self as provider, ClaudeOptions, CodexRequest},
    executor_execute::{
        Result, diagnostic, emit, hook, line, list_repr, namespace, path, prompt, repr,
        resolve_args, unique_id, utc_now, validate_ledger, value_path,
    },
    executor_finalize::{self, FinalizeOptions},
    executor_local::LocalConfig,
    executor_policy,
    executor_registry::{self, JobRegistry},
    executor_review,
    executor_text::IoOperation,
    executor_verifier::GateOptions,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

// Resume defers uncaught diagnostics until its writer scope has exited.
fn resume_uncaught(args: &Value, error: String) -> String {
    if args["resume_job_id"].is_null() {
        error
    } else {
        let error = error.strip_prefix("\0uncaught:").unwrap_or(&error);
        format!("\0resume_uncaught:{error}")
    }
}

// Validated briefs may be project-owned objects. Preserve their bridge handle
// through rendering and target extraction rather than requiring a JSON object.
fn brief_call(
    bridge: &mut Option<Box<CommandHooks>>,
    name: &str,
    args: Vec<Value>,
    handles: Value,
) -> Result<Value> {
    let Some(bridge) = bridge.as_mut() else {
        return Ok(json!({"result":null}));
    };
    let reply = bridge
        .call(name, args, json!({"handles":handles}))
        .map_err(|e| e.to_string())?;
    if reply["ok"] != true {
        let kind = reply["error"]["type"].as_str().unwrap_or("Error");
        let message = reply["error"]["message"].as_str().unwrap_or("");
        let uncaught = name == "render_brief" && kind == "RuntimeError";
        return Err(format!(
            "{}{kind}: {message}",
            if uncaught { "\0uncaught:" } else { "" }
        ));
    }
    Ok(reply)
}
fn read_brief(path: &Path) -> Result<crate::python_json::Value> {
    let bytes =
        fs::read(path).map_err(|e| crate::executor_text::io_error(e, path, IoOperation::Read))?;
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    crate::python_json::parse(&text.replace("\r\n", "\n").replace('\r', "\n"))
        .map_err(|e| e.to_string())
}

#[cfg(all(test, windows))]
#[test]
fn windows_executor_brief_read_errors() {
    use crate::executor_text::windows_frozen_error;
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    assert_eq!(fs::read(&missing).unwrap_err().raw_os_error(), Some(2));
    assert_eq!(
        read_brief(&missing).unwrap_err(),
        windows_frozen_error("read-missing", &missing)
    );
    let locked = temp.path().join("locked");
    fs::write(&locked, b"{}").unwrap();
    let _lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&locked)
        .unwrap();
    assert_eq!(fs::read(&locked).unwrap_err().raw_os_error(), Some(32));
    assert_eq!(
        read_brief(&locked).unwrap_err(),
        windows_frozen_error("crt-lock-read", &locked)
    );
}
fn resolved(value: &Value, cwd: &Path) -> Result<PathBuf> {
    let p = value_path(value, cwd);
    // Path.resolve(strict=False), including a missing leaf.
    if p.exists() {
        return fs::canonicalize(p)
            .map(crate::supply::plain)
            .map_err(|e| e.to_string());
    }
    let parent = p.parent().ok_or("invalid path")?;
    let name = p.file_name().ok_or("invalid path")?;
    Ok(resolved(&json!(parent), cwd)?.join(name))
}
fn duration(v: &Value) -> Result<Option<Duration>> {
    v.as_f64()
        .map(|n| Duration::try_from_secs_f64(n.max(0.0)).map_err(|e| e.to_string()))
        .transpose()
}
fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
fn emit_event(
    bridge: &mut Option<Box<CommandHooks>>,
    name: &str,
    payload: Value,
    errors: Option<&mut Vec<String>>,
) -> Result<()> {
    match hook(bridge, "on_job_event", vec![json!(name), payload]) {
        Ok(_) => Ok(()),
        Err(e) => {
            if let Some(errors) = errors {
                let message = format!("on_job_event {name}: {e}");
                diagnostic(&message);
                errors.push(message);
                Ok(())
            } else {
                Err(e)
            }
        }
    }
}
fn command(
    binary: &str,
    cwd: &Path,
    environment: &BTreeMap<OsString, OsString>,
    local: &LocalConfig,
    session: &str,
    events: &Path,
) -> Command {
    let mut cmd = Command::new(binary);
    cmd.current_dir(cwd).env_clear();
    const KEYS: &[&str] = &[
        "CODEX_BIN",
        "CODEX_EVENTS_FILE",
        "CODEX_HOME",
        "CODEX_REAL_BIN",
        "COLORTERM",
        "HOME",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LOGNAME",
        "NO_COLOR",
        "PATH",
        "SHELL",
        "TERM",
        "TMPDIR",
        "USER",
        "MIR_CODEX_SESSION_ID",
        "MIR_CODEX_MAIN",
        "MIR_DISPATCH_FALLBACK_DEPTH",
        "MIR_SUB_AGENT_POLICY",
    ];
    for (k, v) in environment {
        if !local.child_env_filter()
            || k.to_str().is_some_and(|key| {
                KEYS.contains(&key)
                    || local
                        .raw()
                        .get("child_env_extra_keys")
                        .and_then(Value::as_array)
                        .is_some_and(|a| a.iter().any(|v| v == key))
            })
        {
            cmd.env(k, v);
        }
    }
    cmd.env("MIR_CODEX_SESSION_ID", session)
        .env("CODEX_EVENTS_FILE", events);
    cmd
}
fn project(root: &Path, policy: &executor_policy::Policy) -> (Option<String>, Option<String>) {
    let profile = fs::read_to_string(root.join(".mir").join("repo-profile.toml"))
        .ok()
        .and_then(|s| s.parse::<toml::Value>().ok());
    let spec = &policy.snapshot()["delegation"]["project_declaration"];
    let declaration =
        fs::read_to_string(root.join(spec["path"].as_str().unwrap_or(".mir/repo-profile.toml")))
            .ok()
            .and_then(|s| s.parse::<toml::Value>().ok());
    project_from_profile(profile.as_ref(), declaration.as_ref(), spec)
}
pub(crate) fn project_from_profile(
    profile: Option<&toml::Value>,
    declaration: Option<&toml::Value>,
    spec: &Value,
) -> (Option<String>, Option<String>) {
    let slug = profile
        .and_then(|p| p.get("repo")?.get("slug")?.as_str())
        .map(|s| s.trim().to_owned());
    let section = declaration.and_then(|d| d.get(spec["section"].as_str().unwrap_or("execution")));
    let fields = spec["fields"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| vec![json!("backend"), json!("delegated_execution_contract")]);
    let mut found = Vec::new();
    for field in fields {
        if let Some(s) = field.as_str().and_then(|f| section?.get(f)?.as_str()) {
            for token in s
                .to_lowercase()
                .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
            {
                if matches!(token, "codex" | "claude") && !found.iter().any(|v| v == token) {
                    found.push(token.to_owned());
                }
            }
        }
    }
    (slug, if found.len() == 1 { found.pop() } else { None })
}
fn load_policy(
    root: &Path,
    environment: &BTreeMap<OsString, OsString>,
) -> Result<executor_policy::Policy> {
    let env_text = environment
        .iter()
        .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.to_str()?.to_owned())))
        .collect();
    #[cfg(unix)]
    let account = crate::account_home::get().ok_or("account home unavailable")?;
    #[cfg(windows)]
    let account = environment
        .get(&OsString::from("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or("account home unavailable")?;
    Ok(executor_policy::load(root, &account, &env_text))
}

pub fn dispatch(
    root: &Path,
    args: &Value,
    codex_args: Option<Vec<String>>,
    cwd: &Path,
    environment: &BTreeMap<OsString, OsString>,
    bridge: &mut Option<Box<CommandHooks>>,
) -> Result<i32> {
    dispatch_with_policy(root, args, codex_args, cwd, environment, bridge, || {
        load_policy(root, environment)
    })
}

/// A definite missing definition only; other name errors keep their place.
fn missing_definition(root: &Path, name: &str) -> Result<()> {
    match executor_policy::require_agent_definition(root, name) {
        Err(error) if error.starts_with("no definition for target agent ") => Err(error),
        _ => Ok(()),
    }
}

/// The rule judges the effective target: the name dispatch routes after any
/// validator has returned. A resume never runs under a changed saved identity.
fn refuse_effective_target(root: &Path, args: &Value, target: &Value) -> Result<()> {
    match target
        .as_str()
        .map(|name| executor_policy::require_agent_definition(root, name))
    {
        Some(Err(error)) if error.starts_with("no definition for target agent ") => {
            return Err(error);
        }
        // Other name and type errors keep their own place, after render.
        Some(Err(_)) => return Ok(()),
        None if !target.is_null() => return Ok(()),
        _ => {}
    }
    if args["resume_job_id"]
        .as_str()
        .is_some_and(|id| !id.is_empty())
        && let Some(saved) = args["target_agent"].as_str()
        && target.as_str() != Some(saved)
    {
        return Err("resume target agent changed; refusing resume".into());
    }
    Ok(())
}

fn dispatch_with_policy(
    root: &Path,
    args: &Value,
    codex_args: Option<Vec<String>>,
    cwd: &Path,
    environment: &BTreeMap<OsString, OsString>,
    bridge: &mut Option<Box<CommandHooks>>,
    policy: impl Fn() -> Result<executor_policy::Policy>,
) -> Result<i32> {
    let local = LocalConfig::load(root).map_err(|e| format!("{}: {e}", e.kind()))?;
    if local.raw().contains_key("timeout_seconds_range") {
        for key in ["timeout", "stall_timeout", "finalize_lock_timeout"] {
            local
                .validate_timeout(args.get(key))
                .map_err(|e| format!("argument parse error: {e}"))?;
        }
    }
    let codex_args = match codex_args {
        Some(args) => args,
        None if args["codex_args"].is_null()
            && args["codex_args_file"].is_null()
            && !args["dispatch_brief"].is_null() =>
        {
            vec![]
        }
        None => {
            resolve_args(args, cwd, &local).map_err(|e| format!("argument parse error: {e}"))?
        }
    };
    let brief = if args["dispatch_brief"].is_null() {
        None
    } else {
        Some(resolved(&args["dispatch_brief"], cwd)?)
    };
    let prepared = (|| -> Result<(String, String, Option<Value>)> {
        let mut validated = if let Some(p) = &brief {
            let cache = &args["__native_brief"];
            let bytes =
                fs::read(p).map_err(|e| crate::executor_text::io_error(e, p, IoOperation::Read))?;
            if cache["path"] == json!(p) && cache["sha256"] == crate::digest::sha256(&bytes) {
                json!({"result":cache["value"],"handle":null})
            } else {
                brief_call(
                    bridge,
                    "validate_brief",
                    vec![path(p), path(root)],
                    json!({}),
                )?
            }
        } else {
            json!({"result":null})
        };
        let mut text = prompt(&codex_args);
        if text.is_empty()
            && let Some(p) = &brief
        {
            let data = read_brief(p)?;
            text = data["expanded_goal"]
                .as_str()
                .ok_or("DispatchBrief expanded_goal must be a string")?
                .trim()
                .into();
        }
        if text.is_empty() {
            if codex_args.is_empty() {
                return Err("DispatchBrief expanded_goal must be non-empty".into());
            }
            text = provider::CLAUDE_PROMPT.into();
        }
        if brief.is_none()
            && bridge.as_ref().is_some_and(|b| {
                b.hello()["hooks"]
                    .as_array()
                    .is_some_and(|h| h.iter().any(|h| h == "render_brief"))
            })
        {
            validated = brief_call(
                bridge,
                "validate_brief",
                vec![json!(text), path(root)],
                json!({}),
            )?;
        }
        let handles = validated["handle"]
            .as_str()
            .map_or_else(|| json!({}), |h| json!({"0":h}));
        // Read the effective target once, before render: a missing definition
        // is refused right after validation; other target errors keep their
        // place after render.
        let target = (|| -> Result<Value> {
            let mut target = brief_call(
                bridge,
                "bridge.target_agent",
                vec![validated["result"].clone()],
                handles.clone(),
            )?["result"]
                .clone();
            if target.is_null()
                && let Some(p) = &brief
            {
                let data = read_brief(p)?;
                target = match &data["target_agent"] {
                    crate::python_json::Value::Null => Value::Null,
                    value => json!(
                        value
                            .as_str()
                            .ok_or("DispatchBrief target_agent must be a non-empty string")?
                    ),
                };
            }
            Ok(target)
        })();
        if let Ok(target) = &target {
            refuse_effective_target(root, args, target)?;
        }
        let rendered = brief_call(
            bridge,
            "render_brief",
            vec![validated["result"].clone(), path(root)],
            handles,
        )?;
        if !rendered["handle"].is_null() && rendered["result"].is_null() {
            return Err("render_brief must return str or None".into());
        }
        let rendered = &rendered["result"];
        let brief_text = if rendered.is_null() {
            text.clone()
        } else {
            rendered
                .as_str()
                .ok_or("render_brief must return str or None")?
                .into()
        };
        let target = target?;
        let agent = if target.is_null() {
            None
        } else {
            let name = target
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("DispatchBrief target_agent must be a non-empty string")?;
            missing_definition(root, name)?;
            let native = local.native_policy().map_err(|e| e.to_string())?;
            let route =
                if let Some(selection) = native.as_ref().and_then(|p| p.agent_route.as_ref()) {
                    let policy = policy()?;
                    let (slug, declared) = project(root, &policy);
                    selection
                        .resolve(
                            root,
                            name,
                            &policy,
                            args["execution_backend"].as_str(),
                            slug.as_deref(),
                            declared.as_deref(),
                        )?
                        .map(|route| json!({"$type":"agent_route","value":route}))
                        .unwrap_or(Value::Null)
                } else {
                    hook(bridge, "resolve_agent_route", vec![path(root), json!(name)])?
                };
            if route.is_null() {
                // Local hooks may change policy; the reference reads it here.
                let policy = policy()?;
                let (agent, warning) = executor_policy::agent_route(root, name, &policy)?;
                if agent
                    .as_ref()
                    .is_some_and(|a| a["execution_backend"] == "codex")
                    && !policy.warning.is_empty()
                {
                    emit(&policy.warning, true).map_err(|e| e.to_string())?;
                }
                if !warning.is_empty() {
                    emit(&warning, true).map_err(|e| e.to_string())?;
                }
                agent
            } else {
                if route["$type"] != "agent_route" || !route["value"].is_object() {
                    return Err(format!("invalid route for target agent: {}", repr(name)));
                }
                let route =
                    executor_policy::narrow_agent_route(root, name, route["value"].clone())?;
                Some(policy()?.review_route(route))
            }
        };
        Ok((text, brief_text, agent))
    })();
    let (text, brief_text, agent) = match prepared {
        Ok(v) => v,
        Err(e) => {
            if e.starts_with("\0uncaught:") {
                return Err(resume_uncaught(args, e));
            }
            diagnostic(&format!("DispatchBrief error: {}", strip_class(&e)));
            return Ok(1);
        }
    };
    if let Some(change) = args["change_id"].as_str() {
        validate_ledger(
            &root.join("tasks").join("tdd.json"),
            change,
            args["category"].as_str().unwrap_or(""),
        )
        .map_err(|error| {
            // _handle_dispatch catches only FileNotFoundError, KeyError and
            // ValueError (including JSON/Unicode subclasses) at this boundary.
            if [
                "FileNotFoundError:",
                "KeyError:",
                "ValueError:",
                "JSONDecodeError:",
                "UnicodeDecodeError:",
                "UnicodeEncodeError:",
            ]
            .iter()
            .any(|kind| error.starts_with(kind))
            {
                error
            } else {
                resume_uncaught(args, error)
            }
        })?;
    }
    let db = if args["jobs_db"].is_null() {
        root.join("tasks").join("jobs.db")
    } else {
        resolved(&args["jobs_db"], cwd)?
    };
    let id = args["resume_job_id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(unique_id);
    let dispatch_id = if args["resume_job_id"].is_null() {
        id.clone()
    } else {
        unique_id()
    };
    let change = args["change_id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("dispatch-{id}"));
    let prior = executor_dispatch::count_consecutive_codex_failures(&db, &change).map_err(|e| {
        let text = match e {
            executor_dispatch::Error::Registry(e) => crate::executor_text::registry_error(e, &db),
            e => e.to_string(),
        };
        format!("\0uncaught:{text}")
    })?;
    let registry =
        JobRegistry::open(&db).map_err(|e| crate::executor_text::registry_error(e, &db))?;
    let previous = executor_registry::saved_dispatch_metadata(registry.connection(), &id)
        .map_err(|e| resume_uncaught(args, e))?;
    let mut metadata = executor_registry::saved_dict(
        previous
            .as_ref()
            .map_or(&crate::python_json::Value::Null, |(m, _)| m),
    )
    .map_err(|e| resume_uncaught(args, e))?;
    let mut ids = metadata["dispatch_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    if let Some(old) = metadata["dispatch_id"].as_str()
        && !ids.iter().any(|s| s == old)
    {
        ids.push(old.into());
    }
    if !ids.contains(&dispatch_id) {
        ids.push(dispatch_id.clone());
    }
    if let crate::python_json::Value::Object(object) = &mut metadata {
        object.insert(
            "dispatch_id".into(),
            crate::python_json::Value::from(&json!(dispatch_id)),
        );
        object.insert(
            "dispatch_ids".into(),
            crate::python_json::Value::from(&json!(ids)),
        );
    }
    let mut pending = json!({"job_id":id,"change_id":change,"category":args["category"].as_str().unwrap_or("unclassified"),"family":args["family"],"repo_root":root,"codex_args":codex_args,"dispatch_brief_path":brief,"allow_harness_self_modify":args["allow_harness_self_modify"]==true,"timeout_seconds":args["timeout"].as_i64().unwrap_or(600),"status":"running","started_at":utc_now(),"cancel_requested":false,"resume_count":0});
    if let Some(agent) = &agent {
        pending["target_agent"] = agent["target_agent"].clone();
        pending["agent_definition_path"] = agent["definition_path"].clone();
        pending["agent_definition_sha256"] = agent["definition_sha256"].clone();
    }
    let mut errors = Vec::new();
    let work = (|| -> Result<_> {
        let policy = policy()?;
        if !policy.warning.is_empty() {
            emit(&policy.warning, true).map_err(|e| e.to_string())?;
        }
        let route = policy.category(args["category"].as_str().unwrap_or(""));
        let mut model = args["model"].as_str().or_else(|| route["model"].as_str());
        let mut effort = args["reasoning_effort"]
            .as_str()
            .or_else(|| route["reasoning_effort"].as_str());
        let (slug, declared) = project(root, &policy);
        let backend = policy.backend(
            args["execution_backend"].as_str(),
            slug.as_deref(),
            declared.as_deref(),
            agent.as_ref().and_then(|a| a["execution_backend"].as_str()),
        );
        if let Some(agent) = &agent
            && agent["execution_backend"] == backend
        {
            model = args["model"]
                .as_str()
                .or_else(|| agent["model"].as_str().filter(|s| !s.is_empty()))
                .or(model);
            effort = args["reasoning_effort"]
                .as_str()
                .or_else(|| agent["reasoning_effort"].as_str().filter(|s| !s.is_empty()))
                .or(effort);
        }
        if let Some(model) = model {
            policy.guard(model, &backend, !args["model"].is_null())?;
        }
        if !args["resume_job_id"].is_null() {
            let saved = previous
                .as_ref()
                .and_then(|(_, s)| s.as_ref())
                .map(crate::python_json::Value::to_serde);
            emit_event(
                bridge,
                "job_resumed",
                json!({"job_id":id,"path":"resume","args":namespace(args),"repo_root":path(root),"jobs_db":path(&db),"dispatch_options":saved}),
                None,
            )?;
            registry
                .mark_resumed(&id, &utc_now())
                .map_err(|e| crate::executor_text::registry_error(e, &db))?;
        } else {
            let identity = brief_call(
                bridge,
                "job_identity",
                vec![namespace(args), path(root), json!(text), json!(model)],
                json!({}),
            )?;
            pending["identity_json"] = identity["result"].clone();
            if !identity["handle"].is_null() {
                return Err(format!(
                    "\0uncaught:{}",
                    executor_registry::unsupported_binding("identity_json", "object")
                ));
            }
            let mut options = dispatch_option_fields(args);
            options["dispatch_brief"] = json!(brief);
            options["brief_sha256"] = brief
                .as_ref()
                .map(|p| fs::read(p).map(|b| json!(crate::digest::sha256(&b))))
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or(Value::Null);
            options["model"] = json!(model);
            options["reasoning_effort"] = json!(effort);
            options["execution_backend"] = json!(backend);
            options["stall_timeout"] = args["stall_timeout"].clone();
            options["artifacts_dir"] = if args["artifacts_dir"].is_null() {
                Value::Null
            } else {
                json!(resolved(&args["artifacts_dir"], cwd)?)
            };
            let mut encoded = executor_registry::json(&options, true)
                .map_err(|e| crate::executor_text::registry_error(e, &db))?;
            for key in ["model", "reasoning_effort"] {
                if let Some(points) = crate::executor_execute::argument_codepoints(args, key) {
                    let before = executor_registry::json(&options[key], true);
                    let after = executor_registry::quoted_points(&points);
                    let (before, after) = before
                        .and_then(|a| after.map(|b| (a, b)))
                        .map_err(|e| crate::executor_text::registry_error(e, &db))?;
                    encoded = encoded.replacen(
                        &format!("\"{key}\": {before}"),
                        &format!("\"{key}\": {after}"),
                        1,
                    );
                }
            }
            pending["dispatch_options_json"] = json!(encoded);
            registry
                .insert(&pending)
                .map_err(|e| crate::executor_text::registry_error(e, &db))?;
            emit_event(
                bridge,
                "job_inserted",
                json!({"job_id":id,"path":"dispatch","args":namespace(args),"repo_root":path(root),"jobs_db":path(&db)}),
                None,
            )?;
        }
        registry
            .update_python_metadata(&id, &metadata)
            .map_err(|e| crate::executor_text::registry_error(e, &db))?;
        for key in ["model", "reasoning_effort"] {
            if let Some(points) = crate::executor_execute::argument_codepoints(args, key)
                && let Some(error) = crate::executor_execute::utf8_error(&points)
            {
                return Err(error);
            }
        }
        registry
            .update_route_metadata(&id, &json!(backend), &json!(model), &json!(effort))
            .map_err(|e| crate::executor_text::registry_error(e, &db))?;
        if backend == "codex"
            && (model.is_none_or(|m| m.trim().is_empty())
                || effort.is_none_or(|e| e.trim().is_empty()))
        {
            return Err("Codex dispatch requires an explicit model and reasoning effort".into());
        }
        local
            .validate_timeout(args.get("timeout"))
            .map_err(|e| e.to_string())?;
        if backend == "codex" {
            local
                .validate_timeout(args.get("stall_timeout"))
                .map_err(|e| e.to_string())?;
        }
        let timeout = duration(&args["timeout"])?;
        let stall = duration(&args["stall_timeout"])?;
        let artifacts = if args["artifacts_dir"].is_null() {
            None
        } else {
            Some(value_path(&args["artifacts_dir"], cwd))
        };
        let mut options = DispatchOptions::new(root, &dispatch_id);
        options.brief_text = brief_text.clone();
        options.max_codex_attempts = args["max_codex_attempts"].as_i64().unwrap_or(1);
        options.prior_consecutive_codex_failures = prior as i64;
        options.artifacts_root = artifacts.clone();
        let provider_prompt = if backend == "claude" {
            provider::CLAUDE_PROMPT
        } else {
            &text
        };
        let mut provider_uncertain = false;
        let mut context = DispatchContext {
            bridge: bridge
                .as_deref_mut()
                .map(|b| b as &mut dyn crate::executor_command_hooks::HookClient),
            registry: Some((&registry, &id)),
            writer_scope_held: true,
            caller_projects_result: true,
            provider_options: Some(
                json!({"prompt":provider_prompt,"model":if backend=="claude" && agent.is_none(){None}else{model},"reasoning_effort":if backend=="claude" && agent.is_none(){None}else{effort}}),
            ),
            ..Default::default()
        };
        let outcome = executor_dispatch::run_dispatch(&options, &mut context, |wt, _| {
            let events = wt.path.join(".mir-dispatch").join("events.jsonl");
            if backend == "claude" {
                let bin = environment
                    .get(&OsString::from("CLAUDE_BIN"))
                    .and_then(|s| s.to_str())
                    .unwrap_or("claude");
                provider::claude_attempt(
                    command(
                        bin,
                        &wt.path,
                        environment,
                        &local,
                        &dispatch_id,
                        &root.join("tasks").join("codex-exec-events.jsonl"),
                    ),
                    &ClaudeOptions {
                        cwd: wt.path.clone(),
                        timeout,
                        target_agent: agent
                            .as_ref()
                            .and_then(|a| a["target_agent"].as_str())
                            .map(str::to_owned),
                        model: agent.as_ref().and(model).map(str::to_owned),
                        reasoning_effort: agent.as_ref().and(effort).map(str::to_owned),
                    },
                )
            } else {
                let bin = crate::codex_binary::resolve(environment);
                let mut cmd = command(&bin, cwd, environment, &local, &dispatch_id, &events);
                cmd.arg("app-server");
                let mut request = CodexRequest::new(&text, &wt.path);
                request.agent_route = agent.as_ref();
                request.model = model;
                request.reasoning_effort = effort;
                request.timeout = timeout;
                request.stall_timeout = stall;
                let call = provider::codex_call_options(root, &request)
                    .map_err(|e| executor_dispatch::Error::Runner(e.to_string()))?;
                provider::codex_attempt_with_teardown(
                    cmd,
                    call,
                    Duration::from_secs(15),
                    Duration::from_secs(1),
                    Some(&events),
                    &mut |uncertain| provider_uncertain |= uncertain,
                )
            }
            .map_err(|e| executor_dispatch::Error::Runner(e.to_string()))
        })
        .map_err(|e| {
            // An unborn admitted root fails before a worktree exists. Diagnose
            // it after the original failure so brief/cap refusals keep precedence.
            if let executor_dispatch::Error::Worktree(crate::executor_worktree::Error::Git {
                code,
                ..
            }) = &e
                && Command::new("git")
                    .arg("-C")
                    .arg(root)
                    .args(["rev-parse", "HEAD"])
                    .output()
                    .is_ok_and(|out| !out.status.success())
            {
                let command = vec![
                    "git".into(),
                    "-C".into(),
                    root.display().to_string(),
                    "rev-parse".into(),
                    "HEAD".into(),
                ];
                return format!(
                    "CalledProcessError: Command '{}' returned non-zero exit status {}.",
                    list_repr(&command),
                    code.unwrap_or(1)
                );
            }
            format!("{}: {e}", e.kind())
        });
        errors.append(&mut context.event_errors);
        drop(context);
        if let Some(bridge) = bridge.as_mut() {
            bridge.provider_teardown(provider_uncertain);
        }
        let outcome = outcome?;
        let final_result = if let Some(wt) = &outcome.worktree {
            let mut reviewer = |wt: &crate::executor_worktree::DispatchWorktree,
                                changed: &[String]| {
                let bin = crate::codex_binary::resolve(environment);
                let mut cmd = command(
                    &bin,
                    cwd,
                    environment,
                    &local,
                    &format!("{dispatch_id}-review"),
                    &root.join("tasks").join("codex-exec-events.jsonl"),
                );
                cmd.arg("app-server");
                executor_review::review_with_teardown(
                    cmd,
                    root,
                    &wt.path,
                    changed,
                    timeout,
                    &mut |attempt, meta| {
                        let attempt = local
                            .native_policy()
                            .map_err(|e| provider::Error::Output(e.to_string()))?
                            .and_then(|policy| policy.result_policy)
                            .map(|policy| policy.after_provider_call(&attempt))
                            .transpose()
                            .map_err(|e| provider::Error::Output(e.to_string()))?
                            .flatten()
                            .unwrap_or(attempt);
                        let replacement = hook(
                            bridge,
                            "bridge.dispatch_provider_call",
                            vec![
                                json!({"$type":"codex_attempt","value":attempt.to_value()}),
                                meta.clone(),
                            ],
                        )
                        .map_err(provider::Error::Output)?;
                        if replacement.is_null() {
                            Ok(attempt)
                        } else {
                            CodexAttempt::from_value(if replacement["$type"] == "codex_attempt" {
                                &replacement["value"]
                            } else {
                                &replacement
                            })
                            .map_err(|e| provider::Error::Output(e.to_string()))
                        }
                    },
                    &mut |uncertain| provider_uncertain |= uncertain,
                )
                .map(|r| r.evidence)
                .map_err(|e| executor_finalize::Error::Invalid(e.to_string()))
            };
            let final_options = FinalizeOptions {
                gate: GateOptions {
                    allowlist: strings(&args["allow_paths"]),
                    verification_commands: strings(&args["verify_cmds"]),
                    allow_harness_self_modify: args["allow_harness_self_modify"] == true,
                    expect_changes: agent.as_ref().map_or_else(
                        || args["expect_changes"].as_bool().unwrap_or(true),
                        |a| a["sandbox"] != "read-only",
                    ),
                    source_env: environment
                        .iter()
                        .filter_map(|(k, v)| Some((k.to_str()?.into(), v.to_str()?.into())))
                        .collect(),
                    ..Default::default()
                },
                finalize_lock_timeout: duration(&args["finalize_lock_timeout"])?
                    .unwrap_or(Duration::from_secs(30)),
                require_review: None,
                artifacts_root: artifacts.clone(),
            };
            let required = local.raw().get("require_review") == Some(&json!(true));
            let final_result = executor_finalize::finalize_dispatch(
                wt,
                &outcome,
                &final_options,
                if required { Some(&mut reviewer) } else { None },
                None,
            );
            if let Some(bridge) = bridge.as_mut() {
                bridge.provider_teardown(provider_uncertain);
            }
            let final_result = final_result.map_err(|e| e.to_string())?;
            #[cfg(unix)]
            if crate::executor_process_unix::interruption() != 0 {
                return Err("\0interrupted".into());
            }
            let review = fs::read(
                artifacts
                    .clone()
                    .unwrap_or_else(|| root.join("tasks").join("dispatch"))
                    .join(&dispatch_id)
                    .join("reviewer.json"),
            )
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
            emit_event(
                bridge,
                "dispatch_finalized",
                json!({"job_id":id,"dispatch_id":dispatch_id,"status":outcome.status,"finalize_action":final_result.action,"merged_files":final_result.merged_files,"reason":final_result.reason,"review_evidence":review}),
                Some(&mut errors),
            )?;
            Some(final_result)
        } else {
            None
        };
        // The initial write preserves the previous attempt's context; the
        // completed attempt replaces it with only its result and dispatch IDs.
        let metadata = json!({
            "model_id": outcome.model_id.as_ref().map_or(json!(model), |v| json!(v)),
            "tokens_used": outcome.tokens_used.iter().cloned().collect::<BTreeMap<_, _>>(),
            "mcp_protocol": outcome.mcp_protocol,
            "dispatch_id": dispatch_id,
            "dispatch_ids": ids,
        });
        registry
            .update_ai_run_metadata(&id, &metadata)
            .map_err(|e| crate::executor_text::registry_error(e, &db))?;
        let artifact = args["artifacts_dir"]["value"]
            .as_str()
            .or_else(|| args["artifacts_dir"].as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("tasks").join("dispatch"))
            .join(&dispatch_id);
        if outcome.status == "blocked" {
            diagnostic_dispatch(&artifact);
        }
        let (status, code, reason) = dispatch_terminal(&outcome, final_result.as_ref());
        let stderr = reason
            .into_iter()
            .chain(errors.iter().cloned())
            .collect::<Vec<_>>()
            .join("; ");
        registry.update_status(&id,status,&json!({"exit_code":code,"stdout":format!("artifacts={}",artifact.display()),"stderr":if stderr.is_empty(){None}else{Some(stderr)},"completed_at":utc_now()})).map_err(|e|crate::executor_text::registry_error(e, &db))?;
        Ok((outcome, final_result, code))
    })();
    match work {
        Ok((outcome, final_result, code)) => {
            line(&dispatch_summary(&outcome));
            if let Some(f) = final_result {
                line(&finalize_summary(&f));
            }
            Ok(code)
        }
        Err(e) => {
            #[cfg(unix)]
            if crate::executor_process_unix::interruption() != 0 {
                return Err("\0interrupted".into());
            }
            if e.starts_with("\0uncaught:") {
                return Err(e);
            }
            let exists = registry
                .connection()
                .query_row("SELECT 1 FROM jobs WHERE job_id=?", [&id], |r| {
                    r.get::<_, i64>(0)
                })
                .is_ok();
            if !exists {
                registry.insert(&pending).map_err(|e| {
                    resume_uncaught(args, crate::executor_text::registry_error(e, &db))
                })?;
            }
            let (kind, message) = e
                .split_once(": ")
                .filter(|(k, _)| k.ends_with("Error"))
                .unwrap_or(("ValueError", &e));
            emit_event(
                bridge,
                "dispatch_failed",
                json!({"job_id":id,"dispatch_id":dispatch_id,"error_type":kind.strip_prefix("sqlite3.").unwrap_or(kind),"message":message}),
                Some(&mut errors),
            )?;
            let stderr = std::iter::once(message.to_owned())
                .chain(errors)
                .collect::<Vec<_>>()
                .join("; ");
            registry
                .update_status(
                    &id,
                    "failed",
                    &json!({"exit_code":1,"stderr":stderr,"completed_at":utc_now()}),
                )
                .map_err(|e| resume_uncaught(args, crate::executor_text::registry_error(e, &db)))?;
            diagnostic(&format!("dispatch failed: {message}"));
            Ok(1)
        }
    }
}
fn dispatch_option_fields(args: &Value) -> Value {
    let mut options = json!({});
    for key in [
        "allow_paths",
        "verify_cmds",
        "expect_changes",
        "change_id",
        "category",
        "max_codex_attempts",
        "finalize_lock_timeout",
        "timeout",
        "stall_timeout",
    ] {
        options[key] = args[key].clone();
    }
    options
}

fn dispatch_terminal(
    outcome: &executor_dispatch::DispatchOutcome,
    final_result: Option<&executor_finalize::FinalizeResult>,
) -> (&'static str, i32, Option<String>) {
    let merged = final_result.is_some_and(|f| {
        matches!(
            f.action.as_str(),
            "merged" | "merged-but-cleanup-failed" | "reviewed" | "reviewed-but-cleanup-failed"
        )
    });
    let code = if merged {
        0
    } else {
        outcome.exit_code.filter(|c| *c != 0).unwrap_or(1)
    };
    let reason = if let Some(f) = final_result
        && f.action == "merged-but-cleanup-failed"
    {
        Some(format!(
            "dispatch_status={} finalize_action={} finalize_reason={}",
            outcome.status, f.action, f.reason
        ))
    } else if !merged {
        Some(format!(
            "dispatch_status={} dispatch_reason={} finalize_action={} finalize_reason={} blocked_reason={}",
            outcome.status,
            outcome.blocked_reason.as_deref().unwrap_or("None"),
            final_result.map_or("None", |f| &f.action),
            final_result.map_or("None", |f| &f.reason),
            final_result.map_or_else(
                || outcome
                    .blocked_reason
                    .as_deref()
                    .unwrap_or("no-finalize-result"),
                |f| &f.reason
            )
        ))
    } else {
        None
    };
    (if merged { "completed" } else { "failed" }, code, reason)
}

fn dispatch_summary(outcome: &executor_dispatch::DispatchOutcome) -> String {
    format!(
        "[DISPATCH] status={} attempts={} fell_back={} reason={}",
        outcome.status,
        outcome.attempts,
        if outcome.fell_back { "True" } else { "False" },
        outcome
            .blocked_reason
            .as_ref()
            .map_or("None".into(), |r| repr(r))
    )
}

fn finalize_summary(result: &executor_finalize::FinalizeResult) -> String {
    format!(
        "[FINALIZE] action={} reason={} merged={}",
        result.action,
        repr(&result.reason),
        list_repr(&result.merged_files)
    )
}

fn strip_class(s: &str) -> &str {
    s.split_once(": ")
        .filter(|(k, _)| k.ends_with("Error"))
        .map_or(s, |(_, v)| v)
}
fn blocked_artifact_hint(path: &Path) -> String {
    format!(
        "[DISPATCH] blocked; inspect the job artifacts under {} for the failing step\n",
        path.display()
    )
}
fn diagnostic_dispatch(path: &Path) {
    let _ = emit(&blocked_artifact_hint(path), true);
}

#[cfg(unix)]
pub(crate) mod account_dispatch;
