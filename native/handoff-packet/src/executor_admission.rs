//! Library admission only: no database access, provider launch, or CLI dispatch.
//! Dynamic target options decline after hello, before any target hook call.
use crate::executor_command_hooks::{CommandHooks, TeardownOutcome};
use crate::executor_local::LocalConfig;
use crate::executor_target_policy::{NativePolicy, PolicyFailure};
use crate::local_bridge::{BridgeConfig, BridgeError, LocalBridge};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub struct Request<'a> {
    pub argv: &'a [String],
    pub cwd: &'a Path,
    /// Package repository, independent of cwd and HOME.
    pub invoking_home: &'a Path,
    pub environment: &'a BTreeMap<OsString, OsString>,
    pub interpreter: &'a Path,
    pub bridge_script: &'a Path,
}
#[derive(Debug)]
pub enum Admission {
    Admitted {
        root: PathBuf,
        cross_target: bool,
        args: Value,
        // Boxed: the child handle makes this variant large on Windows.
        bridge: Option<Box<CommandHooks>>,
        /// Present only for command admission; the owner exits this lease.
        writer_handle: Option<String>,
    },
    Refused {
        code: i32,
        stderr: Vec<u8>,
    },
    Decline {
        code: i32,
        reason: &'static str,
    },
}
fn decline(reason: &'static str) -> Admission {
    Admission::Decline { code: 64, reason }
}
pub(crate) fn resolved(path: &Path, cwd: &Path) -> io::Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path)
    };
    match fs::canonicalize(&path) {
        // Python's resolve() never returns the Windows verbatim prefix.
        Ok(path) => Ok(crate::supply::plain(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let Some(parent) = path.parent() else {
                return Err(e);
            };
            let Some(name) = path.file_name() else {
                return Err(e);
            };
            Ok(resolved(parent, cwd)?.join(name))
        }
        Err(e) => Err(e),
    }
}
pub(crate) fn lexical(path: &Path) -> PathBuf {
    let result = path.components().collect::<PathBuf>();
    if result.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        result
    }
}
pub(crate) fn path_value(path: &Path) -> Option<Value> {
    #[cfg(unix)]
    if path.to_str().is_none() {
        use std::os::unix::ffi::OsStrExt;
        return Some(
            json!({"$type":"path","value":crate::executor_text::os_text(path.as_os_str()),
            "__native_os_bytes":path.as_os_str().as_bytes()}),
        );
    }
    Some(json!({"$type":"path","value":path.to_str()?}))
}
pub(crate) fn from_path_value(value: &Value) -> Option<PathBuf> {
    #[cfg(unix)]
    if let Some(bytes) = value.get("__native_os_bytes").and_then(Value::as_array) {
        use std::os::unix::ffi::OsStringExt;
        let bytes = bytes
            .iter()
            .map(|byte| u8::try_from(byte.as_u64()?).ok())
            .collect::<Option<Vec<_>>>()?;
        return Some(PathBuf::from(OsString::from_vec(bytes)));
    }
    value
        .get("value")
        .and_then(Value::as_str)
        .or_else(|| value.as_str())
        .map(PathBuf::from)
}
pub(crate) fn git(
    request: &Request<'_>,
    root: &Path,
    flag: &str,
) -> io::Result<std::process::Output> {
    Command::new("git")
        .args(["-C"])
        .arg(root)
        .args(["rev-parse", flag])
        .current_dir(request.cwd)
        .env_clear()
        .envs(request.environment)
        .output()
}
fn refusal(message: String) -> Admission {
    Admission::Refused {
        code: 1,
        stderr: format!("[mir_executor] {message}\n").into_bytes(),
    }
}
// Admission may fail after entering the outer CLI lease. Closing the transport
// kills its child, so release the context explicitly before that happens.
struct WriterLease {
    bridge: Option<CommandHooks>,
    handle: Option<String>,
}
impl std::ops::Deref for WriterLease {
    type Target = Option<CommandHooks>;
    fn deref(&self) -> &Self::Target {
        &self.bridge
    }
}
impl std::ops::DerefMut for WriterLease {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.bridge
    }
}
impl Drop for WriterLease {
    fn drop(&mut self) {
        if let (Some(bridge), Some(handle)) = (self.bridge.as_mut(), self.handle.take()) {
            bridge.teardown_outcome(if std::thread::panicking() {
                TeardownOutcome::Uncertain
            } else {
                TeardownOutcome::Unclean
            });
            let _ = bridge.call(
                "writer_scope.exit",
                vec![Value::Null],
                json!({"handles":{"0":handle}}),
            );
        }
    }
}
/// Malformed/unknown argv is left untouched for Python's argparse diagnostics.
/// Target imports occur only after the first home authorization.
pub fn admit(request: Request<'_>) -> Result<Admission, BridgeError> {
    admit_inner(request, false, None, None)
}
/// Enter the command's writer lease before preparation, matching the Python CLI.
pub fn admit_execute(request: Request<'_>) -> Result<Admission, BridgeError> {
    admit_inner(request, true, None, None)
}

pub(crate) fn admit_execute_args(
    request: Request<'_>,
    args: Value,
) -> Result<Admission, BridgeError> {
    admit_inner(request, true, Some(args), None)
}

pub(crate) struct AccountExecutePaths {
    pub ledger: PathBuf,
    pub jobs_db: Option<PathBuf>,
}

#[cfg(unix)]
fn account_dispatch_option_form(args: &Value) -> bool {
    args["dispatch"] == true
        && crate::executor_brief_profile::account_brief_path(args).is_ok()
        && args["execution_backend"]
            .as_str()
            .is_none_or(|backend| backend == "codex")
        && args["sandbox"] != "danger-full-access"
}

/// Staged entry for an explicitly parsed dispatch from a verified account scope.
#[cfg(unix)]
pub(crate) fn admit_account_dispatch(
    request: &Request<'_>,
    args: Value,
    root: &Path,
    account_home: &Path,
    #[cfg(test)] before_recheck: impl FnOnce(),
) -> Result<crate::executor_target_policy::AccountDispatchTarget, Admission> {
    use crate::{account_executor::DispatchGateError, executor_target_policy as target};
    let refusal = |message: &str| refusal(message.into());
    let gate = |error: DispatchGateError| {
        if error.unsupported_form() {
            return account_compatibility_refusal("execute --dispatch");
        }
        if let Some((_, stderr, code)) = error.refusal_output() {
            return Admission::Refused {
                code,
                stderr: stderr.into_bytes(),
            };
        }
        match error {
            DispatchGateError::Brief(error) => {
                refusal(&format!("DispatchBrief error: {}", error.message))
            }
            DispatchGateError::Policy(message)
                if message.starts_with("no definition for target agent ") =>
            {
                refusal(&format!("DispatchBrief error: {message}"))
            }
            DispatchGateError::Policy(message) | DispatchGateError::VerifierReason(message) => {
                refusal(&message)
            }
            DispatchGateError::Provider(error) => refusal(&error.to_string()),
            other => refusal(&format!("account dispatch refused: {other:?}")),
        }
    };
    let no_python = || {
        if !request.interpreter.as_os_str().is_empty()
            || !request.bridge_script.as_os_str().is_empty()
            || crate::executor_execute::interpreter(request.environment, request.cwd).is_some()
            || !fs::symlink_metadata(root.join("tools/mir_executor/local.py"))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return Err(refusal("Python bridges and interpreters are unsupported"));
        }
        Ok(())
    };
    let requested_root = || {
        if root != request.invoking_home
            || from_path_value(&args["repo_root"])
                .is_some_and(|raw| resolved(&raw, request.cwd).as_deref().ok() != Some(root))
        {
            return Err(account_scope_refusal());
        }
        Ok(())
    };
    let config_refusal = |error| {
        if crate::executor_brief_profile::check_account_brief_header(root, request.cwd, &args)
            .as_ref()
            .is_err_and(DispatchGateError::unsupported_form)
        {
            return account_compatibility_refusal("execute --dispatch");
        }
        requested_root()
            .and_then(|_| no_python())
            .err()
            .unwrap_or(error)
    };
    if !account_dispatch_option_form(&args) {
        return Err(gate(DispatchGateError::Compatibility));
    }
    let profile = target::dispatch_profile(root);
    if profile
        .as_ref()
        .ok()
        .and_then(|profile| profile.get("repo"))
        .and_then(|repo| repo.get("repository_type"))
        .and_then(toml::Value::as_str)
        == Some("meta_harness")
    {
        return Err(gate(DispatchGateError::Compatibility));
    }
    let local = target::dispatch_config(root).map_err(|error| config_refusal(gate(error)))?;
    if !local.require_review()
        || local
            .raw()
            .get("codex_sandbox_default")
            .is_some_and(|value| value == "danger-full-access")
    {
        return Err(gate(DispatchGateError::Compatibility));
    }
    let native = local
        .native_policy()
        .map_err(|error| config_refusal(refusal(&error.to_string())))?;
    // Capture the stamp before reading the form, but defer its diagnostic until
    // the checked form has had a chance to prove that the invocation is unsupported.
    let stamp = crate::account_executor::Scope::dispatch_checkout_stamp(root, request.cwd);
    let form = target::inspect_account_dispatch(
        root,
        request.cwd,
        account_home,
        &args,
        &local,
        native.as_ref(),
        profile.as_ref().ok(),
    );
    if let Err(error) = &form
        && error.unsupported_form()
    {
        return Err(account_compatibility_refusal("execute --dispatch"));
    }
    let marker = root.join(".git");
    let anchor = crate::adoption_fs::parent(root, &marker).map_err(|_| account_scope_refusal())?;
    let check_root = || {
        requested_root()?;
        if anchor.verify_parent(root, &marker).is_err() {
            return Err(account_scope_refusal());
        }
        if let Some(native) = &native {
            native
                .check_dispatch_alias(root, request.cwd, &args)
                .map_err(gate)?;
        }
        Ok(())
    };
    check_root()?;
    no_python()?;
    if native.as_ref().is_some_and(|policy| policy.hooks.is_some()) {
        return Err(refusal("executable command hooks are unsupported"));
    }
    let stamp = stamp.map_err(gate)?;
    let prepared = profile
        .and_then(|profile| {
            target::prepare_account_dispatch(
                root,
                request.cwd,
                account_home,
                args.clone(),
                local,
                profile,
                form?,
            )
        })
        .map_err(gate);
    #[cfg(test)]
    before_recheck();
    no_python()?;
    check_root()?;
    let prepared = prepared?;
    if stamp != prepared.checkout_stamp
        || crate::account_executor::Scope::dispatch_checkout_stamp(root, request.cwd)
            .map_err(gate)?
            != stamp
    {
        return Err(account_scope_refusal());
    }
    if native
        .and_then(|policy| policy.result_policy)
        .is_some_and(|policy| policy.covered_hooks().contains(&"after_provider_call"))
    {
        return Err(gate(DispatchGateError::Provider(
            crate::executor_dispatch_provider::Error::Local(crate::executor_local::Error::Invalid(
                "after_provider_call result policy is unsupported".into(),
            )),
        )));
    }
    Ok(prepared)
}

#[cfg(all(test, unix))]
mod account_dispatch_tests;

#[cfg(all(test, unix))]
thread_local! {
    static TEST_POLICY_DISPATCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(unix)]
pub(crate) fn admit_account_execute(
    request: Request<'_>,
    args: Value,
    target: PathBuf,
    paths: &mut Option<AccountExecutePaths>,
) -> Result<Admission, BridgeError> {
    admit_inner(request, true, Some(args), Some((target, paths)))
}

#[cfg(unix)]
fn account_scope_refusal() -> Admission {
    let (_, stderr, code) = crate::account_executor::scope_output();
    Admission::Refused {
        code,
        stderr: stderr.into_bytes(),
    }
}

#[cfg(unix)]
fn account_compatibility_refusal(action: &str) -> Admission {
    Admission::Refused {
        code: 2,
        stderr: crate::account_executor::compatibility_text(action).into_bytes(),
    }
}

fn admit_inner(
    request: Request<'_>,
    command_scope: bool,
    parsed: Option<Value>,
    account_target: Option<(PathBuf, &mut Option<AccountExecutePaths>)>,
) -> Result<Admission, BridgeError> {
    let Some(command) = request.argv.first() else {
        return Ok(decline("help"));
    };
    if command == "resume" {
        return Ok(decline("saved target requires Python resume"));
    }
    let schema: Value = serde_json::from_str(include_str!(
        "../tests/fixtures/executor_admission_schema.json"
    ))?;
    let Some(options) = schema[command].as_array() else {
        return Ok(decline("unsupported command"));
    };
    let parsed = if parsed.is_none()
        && command == "execute"
        && !request.argv.iter().any(|arg| arg == "--dispatch")
    {
        let raw = request.argv.iter().map(OsString::from).collect::<Vec<_>>();
        match crate::executor_execute_parser::parse(&raw, request.cwd) {
            crate::executor_execute_parser::Parsed::Args(args) => Some(args),
            crate::executor_execute_parser::Parsed::Output { .. } => {
                return Ok(decline("execute parser"));
            }
        }
    } else {
        parsed
    };
    let mut args = if let Some(args) = parsed {
        args
    } else {
        let mut args = json!({"subcommand":command, "jobs_db":null});
        for option in options {
            if option["default"] != "==SUPPRESS==" {
                args[option["dest"].as_str().unwrap_or("")] =
                    if option["default"]["value"] == "$cwd" {
                        let Some(value) = path_value(request.cwd) else {
                            return Ok(decline("non UTF-8 path"));
                        };
                        value
                    } else {
                        option["default"].clone()
                    };
            }
        }
        let mut index = 1;
        while index < request.argv.len() {
            let token = &request.argv[index];
            let (flag, inline) = token
                .split_once('=')
                .map(|(a, b)| (a, Some(b)))
                .unwrap_or((token.as_str(), None));
            let Some(option) = options.iter().find(|o| {
                o["flags"]
                    .as_array()
                    .is_some_and(|f| f.iter().any(|v| v == flag))
            }) else {
                return Ok(decline("unknown option"));
            };
            let Some(dest) = option["dest"].as_str() else {
                return Ok(decline("unknown destination"));
            };
            let value = match option["kind"].as_str() {
                Some("_StoreTrueAction" | "BooleanOptionalAction") => {
                    if inline.is_some() {
                        return Ok(decline("boolean value"));
                    };
                    json!(!flag.starts_with("--no-"))
                }
                Some("_StoreAction" | "_AppendAction") => {
                    let raw = if let Some(raw) = inline {
                        raw
                    } else {
                        index += 1;
                        let Some(raw) = request.argv.get(index) else {
                            return Ok(decline("missing option value"));
                        };
                        if raw.starts_with('-') {
                            return Ok(decline("ambiguous option value"));
                        };
                        raw
                    };
                    match option["type"].as_str() {
                        Some("Path") => json!({"$type":"path","value":raw}),
                        Some("int" | "_positive_int" | "_nonnegative_int") => {
                            let Ok(n) = raw.parse::<i64>() else {
                                return Ok(decline("integer syntax"));
                            };
                            if (option["type"] == "_positive_int" && n < 1)
                                || (option["type"] == "_nonnegative_int" && n < 0)
                            {
                                return Ok(decline("integer bounds"));
                            };
                            json!(n)
                        }
                        Some("float") => {
                            let Ok(n) = raw.parse::<f64>() else {
                                return Ok(decline("float syntax"));
                            };
                            if !n.is_finite() {
                                return Ok(decline("nonfinite float"));
                            };
                            json!(n)
                        }
                        _ => json!(raw),
                    }
                }
                _ => return Ok(decline("unsupported action")),
            };
            if let Some(choices) = option["choices"].as_array()
                && !choices.contains(&value)
            {
                return Ok(decline("invalid choice"));
            };
            if option["kind"] == "_AppendAction" {
                if args.get(dest).is_none() {
                    args[dest] = json!([])
                }
                if let Some(values) = args[dest].as_array_mut() {
                    values.push(value)
                }
            } else {
                args[dest] = value
            }
            index += 1;
        }
        for option in options {
            if option["required"] == true && args[option["dest"].as_str().unwrap_or("")].is_null() {
                return Ok(decline("missing required option"));
            }
        }
        if !args["codex_args"].is_null() && !args["codex_args_file"].is_null() {
            return Ok(decline("mutually exclusive options"));
        }
        args
    };
    let parse_pending = args["__native_parse_pending"] == true;
    if let Some(values) = args.as_object_mut() {
        values.remove("__native_parse_pending");
    }
    let account = account_target.is_some();
    let (mut root, account_paths) = if let Some((target, paths)) = account_target {
        (target, Some(paths))
    } else {
        let root_arg =
            from_path_value(&args["repo_root"]).unwrap_or_else(|| request.cwd.to_owned());
        (resolved(&root_arg, request.cwd)?, None)
    };
    #[cfg(not(unix))]
    let _ = account_paths;
    let home = resolved(request.invoking_home, request.cwd)?;
    if !command_scope && (root.to_str().is_none() || home.to_str().is_none()) {
        return Ok(decline("non UTF-8 path"));
    }
    let initial_root = root.clone();
    let policy = match native_policy(&initial_root) {
        Ok(policy) => policy,
        Err(error) => return Ok(refusal(error)),
    };
    let mut home_bridge = None;
    if command_scope && !account {
        crate::executor_protocol::claim();
    }
    if !account
        && let Some(refused) = authorize(&request, &home, &root, &args, &mut home_bridge, false)?
    {
        return Ok(refused);
    }
    if command == "execute"
        && let Some(policy) = &policy
    {
        // Resolve only successful aliases here. Legacy refusals stay at the
        // pre_execute boundary; redirected targets are authorized before locks.
        if let Ok(selected) = policy.resolve_alias(&initial_root, request.cwd, &root, &mut args)
            && selected != root
        {
            #[cfg(unix)]
            if account && selected != home {
                return Ok(account_scope_refusal());
            }
            if !account
                && let Some(refused) =
                    authorize(&request, &home, &selected, &args, &mut home_bridge, true)?
            {
                return Ok(refused);
            }
            root = selected;
            if let Err(error) = native_policy(&root) {
                return Ok(refusal(error));
            }
            // The selected policy checks its own command hooks. Only initial
            // declarative coverage also applies to the selected local.py.
            if let Err(error) = check_policy_hooks(&root, policy, false) {
                return Ok(refusal(error));
            }
        }
    }
    #[cfg(unix)]
    if let Some(paths) = account_paths {
        // An explicit dispatch takes the verified account route before this function.
        if args["dispatch"] == true {
            return Ok(account_compatibility_refusal("execute --dispatch"));
        }
        match crate::account_executor::legacy_hooks(&root) {
            Ok(legacy) if legacy || !crate::account_executor::facade_streams_supported() => {
                return Ok(account_compatibility_refusal("execute"));
            }
            Ok(_) => {}
            Err(error) => return Ok(refusal(error)),
        }
        // A concurrent process of the same user can still replace a parent
        // after this check. Keep the checked parent for the temp file and rename.
        let Ok(parent) = crate::supply::resolve(&root.join("tasks")) else {
            return Ok(account_scope_refusal());
        };
        let ledger = parent.join("tdd.json");
        if !crate::account_executor::mutation_parent_allowed(&parent, &root)
            || !crate::supply::resolve(&ledger).is_ok_and(|leaf| leaf.starts_with(&root))
        {
            return Ok(account_scope_refusal());
        }
        let jobs_db = if args["background"] == true {
            let raw = if args["jobs_db"].is_null() {
                root.join("tasks/jobs.db")
            } else {
                crate::executor_execute::value_path(&args["jobs_db"], request.cwd)
            };
            let Ok(db) = crate::supply::resolve(&raw) else {
                return Ok(account_scope_refusal());
            };
            if !crate::executor_registry::JobRegistry::account_path_allowed(&db, &root) {
                return Ok(account_scope_refusal());
            }
            Some(db)
        } else {
            None
        };
        *paths = Some(AccountExecutePaths { ledger, jobs_db });
    }
    let start = if account {
        CommandHooks::start_native
    } else if parse_pending {
        CommandHooks::start_with_parser
    } else {
        CommandHooks::start_in
    };
    let mut bridge = match start(bridge_config(&request, &root), request.cwd) {
        Ok(bridge) => bridge,
        Err(error) if command_scope => return Ok(refusal(error.to_string())),
        Err(_) => return Ok(decline("target bridge failed before hello")),
    };
    if let (Some(policy), Some(local)) = (&policy, &bridge) {
        for hook in policy.covered_hooks() {
            // Command hosts are owned by the selected target, while initial
            // declarative admission retains its existing cross-root coverage.
            if root != initial_root && matches!(hook, "writer_scope" | "on_job_event") {
                continue;
            }
            if local.python_exports(hook) {
                return Ok(refusal(format!(
                    "native local policy configuration error: {hook} is also present in local.py"
                )));
            }
        }
    }
    if !account && command_scope && parse_pending {
        let dynamic = policy.is_none()
            && bridge
                .as_ref()
                .is_some_and(|b| b.hello()["register_execute_options"] == true);
        if dynamic {
            if let Some(local) = bridge.as_mut() {
                let reply = local.call(
                    "bridge.parse_execute",
                    vec![
                        json!(request.argv),
                        path_value(&root).ok_or(BridgeError::Protocol("invalid parser root"))?,
                    ],
                    json!({}),
                )?;
                let output = &reply["result"];
                for (key, error) in [("stdout", false), ("stderr", true)] {
                    crate::executor_execute::emit(output[key].as_str().unwrap_or(""), error)?;
                }
                if reply["result"]["args"].is_object() {
                    let points = args["__native_arg_codepoints"].clone();
                    args = reply["result"]["args"].clone();
                    if !points.is_null() {
                        args["__native_arg_codepoints"] = points;
                    }
                } else {
                    let output = &reply["result"];
                    return Ok(Admission::Refused {
                        code: output["code"].as_i64().unwrap_or(1) as i32,
                        stderr: vec![],
                    });
                }
            }
        } else {
            let raw = request.argv.iter().map(OsString::from).collect::<Vec<_>>();
            match crate::executor_execute_parser::parse(&raw, request.cwd) {
                crate::executor_execute_parser::Parsed::Args(_) => {}
                crate::executor_execute_parser::Parsed::Output {
                    text, code, error, ..
                } => {
                    if !error {
                        let _ = crate::executor_execute::emit(&text, false);
                    }
                    return Ok(Admission::Refused {
                        code,
                        stderr: if error { text.into_bytes() } else { vec![] },
                    });
                }
            }
        }
        let selected = resolved(
            &from_path_value(&args["repo_root"]).unwrap_or_else(|| request.cwd.to_owned()),
            request.cwd,
        )?;
        if selected != root {
            let declared = match fs::read(selected.join("config/mir-executor.local.json")) {
                Ok(bytes) => policy_declared(&bytes),
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            };
            if declared {
                return Ok(refusal(format!(
                    "{} declares native_policy; the native executor is required",
                    selected.display()
                )));
            }
        }
        if let Some(refused) =
            authorize(&request, &home, &selected, &args, &mut home_bridge, false)?
        {
            return Ok(refused);
        }
        if selected != root {
            root = selected;
            bridge = CommandHooks::start_in(bridge_config(&request, &root), request.cwd)?;
        }
    } else if bridge
        .as_ref()
        .is_some_and(|b| b.hello()["register_execute_options"] == true)
    {
        if command_scope {
            return Ok(refusal("local import dynamically registered execute options; native ownership is final, invoke Python explicitly".into()));
        }
        return Ok(decline("target registers execute options"));
    }
    if !account
        && let Some(refused) = authorize(&request, &home, &root, &args, &mut home_bridge, false)?
    {
        return Ok(refused);
    }
    let mut writer_handle = None;
    if command_scope && let Some(local) = bridge.as_mut() {
        let reply = local.call(
            "writer_scope",
            vec![path_value(&root).ok_or(BridgeError::Protocol("non UTF-8 path"))?],
            json!({}),
        )?;
        if reply["ok"] == false {
            return Ok(refusal(format!(
                "{}: {}",
                reply["error"]["type"].as_str().unwrap_or(""),
                reply["error"]["message"].as_str().unwrap_or("")
            )));
        }
        if let Some(handle) = reply["handle"].as_str() {
            writer_handle = Some(handle.to_owned());
            let entered = local.call(
                "writer_scope.enter",
                vec![Value::Null],
                json!({"handles":{"0":handle}}),
            )?;
            if entered["ok"] == false {
                return Ok(Admission::Refused {
                    code: 1,
                    stderr: format!(
                        "{}{}: {}\n",
                        if handle != "native-writer" && entered["error"]["type"] == "ValueError" {
                            ""
                        } else {
                            "[mir_executor] "
                        },
                        entered["error"]["type"].as_str().unwrap_or(""),
                        entered["error"]["message"].as_str().unwrap_or("")
                    )
                    .into_bytes(),
                });
            }
        }
    }
    let mut bridge = WriterLease {
        bridge,
        handle: writer_handle,
    };
    if command_scope {
        let change = !args["change_id"].is_null();
        let category = !args["category"].is_null();
        if change != category {
            return Ok(refusal(
                "--change-id and --category must be supplied together".into(),
            ));
        }
        if !change && args["dispatch"] != true {
            return Ok(refusal(
                "--change-id and --category are required outside --dispatch".into(),
            ));
        }
    }
    if command == "execute" {
        if !account
            && let Some(refused) = authorize(&request, &home, &root, &args, &mut home_bridge, true)?
        {
            return Ok(refused);
        }
        if let Some(policy) = &policy
            && let Err(error) = policy.pre_execute(
                &initial_root,
                request.cwd,
                &initial_root,
                &mut args,
                request.environment,
            )
        {
            return Ok(policy_refusal(error, false, &root, true));
        }
        #[cfg(all(test, unix))]
        if account && TEST_POLICY_DISPATCH.with(|dispatch| dispatch.replace(false)) {
            args["dispatch"] = json!(true);
        }
        #[cfg(unix)]
        if account && args["dispatch"] == true {
            // Policy cannot grant the explicit dispatch authority carried by argv.
            return Ok(account_compatibility_refusal("execute --dispatch"));
        }
        if let Some(local) = bridge.as_mut()
            && let Err(error) = local.bind_instruction(&root, request.cwd, &args, None)
        {
            return Ok(policy_refusal(error, false, &root, true));
        }
        if !policy
            .as_ref()
            .is_some_and(|p| p.covered_hooks().contains(&"pre_execute"))
            && let Some(local) = bridge.as_mut()
        {
            let reply = local.call(
                "pre_execute",
                vec![
                    json!({"$type":"namespace","value":args}),
                    path_value(&root).ok_or(BridgeError::Protocol("non UTF-8 path"))?,
                ],
                json!({}),
            )?;
            if reply["ok"] == false {
                let error = &reply["error"];
                let message = error["message"].as_str().unwrap_or("");
                return Ok(refusal(if reply["error_category"] == "value_error" {
                    format!("argument parse error: {message}")
                } else {
                    format!("{}: {message}", error["type"].as_str().unwrap_or(""))
                }));
            }
            args = reply["args"][0]["value"].clone();
            if !args.is_object() {
                return Err(BridgeError::Protocol("missing post-hook namespace"));
            }
            if command_scope
                && request.argv.iter().all(|arg| arg != "--dispatch")
                && (args["dispatch"] == true
                    || args["execution_backend"]
                        .as_str()
                        .is_some_and(|backend| backend != "codex")
                    || !args["target_agent"].is_null()
                    || !args["dispatch_brief"].is_null())
            {
                return Ok(refusal(
                    "pre_execute selected an unsupported native execution path".into(),
                ));
            }
        }
        let redirected = from_path_value(&args["repo_root"])
            .ok_or(BridgeError::Protocol("invalid post-hook repo_root"))?;
        let redirected = resolved(&redirected, request.cwd)?;
        if redirected != root {
            #[cfg(unix)]
            if account {
                return Ok(account_scope_refusal());
            }
            let guard: &mut Option<LocalBridge> = if root == home {
                &mut bridge
                    .bridge
                    .as_mut()
                    .ok_or(BridgeError::Protocol("missing target hooks"))?
                    .python
            } else {
                &mut home_bridge
            };
            if let Some(refused) = authorize(&request, &home, &redirected, &args, guard, true)? {
                return Ok(refused);
            }
            if command_scope {
                return Ok(refusal(
                    "pre_execute redirected the native execution root; refusing after admission"
                        .into(),
                ));
            }
        }
        root = redirected;
    }
    if command == "execute" {
        let output = git(&request, &root, "--is-inside-work-tree")?;
        if !output.status.success() || output.stdout.trim_ascii() != b"true" {
            return Ok(refusal(format!(
                "argument parse error: repo root is not a git repository: {}",
                root.display()
            )));
        }
        let Some(value) = path_value(&root) else {
            return Ok(decline("non UTF-8 path"));
        };
        args["repo_root"] = value;
    }
    Ok(Admission::Admitted {
        cross_target: root != home,
        root,
        args,
        bridge: bridge.bridge.take().map(Box::new),
        writer_handle: bridge.handle.take(),
    })
}

fn bridge_config(request: &Request<'_>, root: &Path) -> BridgeConfig {
    BridgeConfig {
        interpreter: request.interpreter.into(),
        target_root: root.into(),
        bridge_script: request.bridge_script.into(),
        environment: request.environment.clone(),
        timeout: Duration::from_secs(10),
    }
}
pub(crate) fn authorize(
    request: &Request<'_>,
    home: &Path,
    root: &Path,
    args: &Value,
    bridge: &mut Option<LocalBridge>,
    preparation: bool,
) -> Result<Option<Admission>, BridgeError> {
    if root == home {
        return Ok(None);
    }
    let output = git(request, home, "--show-toplevel")?;
    if !output.status.success()
        || std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|s| {
                resolved(Path::new(crate::python_json::python_strip(s)), request.cwd).ok()
            })
            .as_deref()
            != Some(home)
    {
        return Ok(None);
    }
    match native_policy(home) {
        Err(error) => return Ok(Some(refusal(error))),
        Ok(Some(policy)) if policy.has_authorize_target() => {
            return Ok(policy
                .authorize(request.cwd, root, args, request.environment)
                .err()
                .map(|error| policy_refusal(error, true, root, preparation)));
        }
        _ => (),
    }
    if bridge.is_none() {
        *bridge = LocalBridge::start_in(bridge_config(request, home), request.cwd)?;
    }
    if let Some(bridge) = bridge {
        let reply = bridge.call(
            "authorize_target",
            vec![
                path_value(home).ok_or(BridgeError::Protocol("non UTF-8 home"))?,
                path_value(root).ok_or(BridgeError::Protocol("non UTF-8 root"))?,
                json!({"$type":"namespace","value":args}),
            ],
            json!({}),
        )?;
        if reply["ok"] == false {
            let prefix = if preparation {
                "argument parse error: "
            } else {
                ""
            };
            return Ok(Some(refusal(format!(
                "{prefix}authorize_target refused {}: {}: {}",
                root.display(),
                reply["error"]["type"].as_str().unwrap_or(""),
                reply["error"]["message"].as_str().unwrap_or("")
            ))));
        }
    }
    Ok(None)
}

/// Authorize both parser passes against another root using the invoking home.
/// Callers that can decline must establish native policy ownership before Git,
/// so a subsequent Python admission does not repeat speculative child effects.
pub fn authorize_command(
    home: &Path,
    cwd: &Path,
    root: &Path,
    family: Option<&str>,
    probe_unowned: bool,
    passes: usize,
) -> Result<bool, Vec<u8>> {
    let environment: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    let Some(home) = fs::canonicalize(home).ok().map(crate::supply::plain) else {
        return Ok(false);
    };
    let home_policy = native_policy(&home);
    // cli.main catches OSError during its native-policy guard; ordinary
    // authorize_target spawn failures instead escape to the final-line protocol.
    let guarded_spawn = home_policy.as_ref().is_ok_and(Option::is_some);
    if !probe_unowned
        && !home_policy
            .map_err(|error| format!("[mir_executor] {error}\n").into_bytes())?
            .is_some_and(|policy| policy.has_authorize_target())
    {
        return Ok(false);
    }
    let mut authorized = false;
    // cli.main calls authorize_target before and after its final argument parse.
    // check=False still decodes both captured streams, even on a nonzero exit.
    for _ in 0..passes {
        let output = Command::new("git")
            .arg("-C")
            .arg(&home)
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(cwd)
            .env_clear()
            .envs(&environment)
            .output()
            .map_err(|error| {
                let failure = crate::executor_brief_profile::io_failure(error, Path::new("git"));
                if guarded_spawn {
                    format!("[mir_executor] {}\n", failure.message).into_bytes()
                } else {
                    format!("{}: {}\n", failure.kind, failure.message).into_bytes()
                }
            })?;
        let decode = |bytes| {
            String::from_utf8(bytes).map_err(|error| {
                format!(
                    "[mir_executor] {}\n",
                    crate::executor_local::Error::Unicode(error)
                )
                .into_bytes()
            })
        };
        let stdout = decode(output.stdout)?;
        decode(output.stderr)?;
        if !output.status.success()
            || resolved(Path::new(crate::python_json::python_strip(&stdout)), cwd)
                .ok()
                .as_ref()
                != Some(&home)
        {
            continue;
        }
        let policy = native_policy(&home)
            .map_err(|error| format!("[mir_executor] {error}\n").into_bytes())?;
        let Some(policy) = policy.filter(|policy| policy.has_authorize_target()) else {
            continue;
        };
        policy
            .authorize(cwd, root, &json!({"family": family}), &environment)
            .map_err(|error| {
                let mut stderr = error.stderr.unwrap_or_default();
                stderr.push_str(&format!(
                    "[mir_executor] authorize_target refused {}: {}: {}\n",
                    root.display(),
                    error.kind,
                    error.message
                ));
                stderr.into_bytes()
            })?;
        authorized = true;
    }
    Ok(authorized)
}

// Never import Python to decide which implementation owns admission. Reject
// references conservatively: aliases and conditional exports must not bypass
// duplicate ownership by avoiding a literal function definition.
fn policy_declared(bytes: &[u8]) -> bool {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(value) => value.get("native_policy").is_some(),
        Err(_) => bytes
            .windows(b"native_policy".len())
            .any(|w| w == b"native_policy"),
    }
}
pub(crate) fn native_policy(root: &Path) -> Result<Option<NativePolicy>, String> {
    crate::executor_local::python_local_hooks_disabled(root)?;
    let bytes = match fs::read(root.join("config").join("mir-executor.local.json")) {
        Ok(bytes) => bytes,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(format!("native local policy configuration error: {error}")),
    };
    // Only the new section is eager. Legacy malformed data must still fail at
    // its original lazy read point, after any preceding repository hooks.
    let declared = policy_declared(&bytes);
    if !declared {
        return Ok(None);
    }
    let policy = LocalConfig::load(root)
        .and_then(|config| config.native_policy())
        .map_err(|e| format!("native local policy configuration error: {e}"))?;
    if let Some(policy) = &policy {
        check_policy_hooks(root, policy, true)?;
    }
    Ok(policy)
}
fn check_policy_hooks(
    root: &Path,
    policy: &NativePolicy,
    include_command_hooks: bool,
) -> Result<(), String> {
    if crate::executor_local::python_local_hooks_disabled(root)? {
        return Ok(());
    }
    match fs::read_to_string(root.join("tools").join("mir_executor").join("local.py")) {
        Ok(source) => {
            for hook in policy.covered_hooks() {
                if !include_command_hooks && matches!(hook, "writer_scope" | "on_job_event") {
                    continue;
                }
                if source.contains(hook) {
                    return Err(format!(
                        "native local policy configuration error: {hook} is also present in local.py"
                    ));
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(format!("native local policy configuration error: {error}")),
    }
    Ok(())
}
fn policy_refusal(
    error: PolicyFailure,
    authorization: bool,
    root: &Path,
    preparation: bool,
) -> Admission {
    if let Some(stderr) = error.stderr {
        let _ = crate::executor_execute::emit(&stderr, true);
    }
    if authorization {
        let prefix = if preparation {
            "argument parse error: "
        } else {
            ""
        };
        refusal(format!(
            "{prefix}authorize_target refused {}: {}: {}",
            root.display(),
            error.kind,
            error.message
        ))
    } else if matches!(
        error.kind.as_str(),
        "ValueError" | "ValidationError" | "DispatchBriefPolicyError"
    ) {
        refusal(format!("argument parse error: {}", error.message))
    } else {
        refusal(format!("{}: {}", error.kind, error.message))
    }
}
