//! Finite repository-selected DispatchBrief contracts; no consumer imports.
use crate::{
    executor_brief_render::{ValidationIssue, python_value_repr, render_errors},
    executor_local::{Error, LocalConfig},
    executor_target_policy::PolicyFailure,
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

#[cfg(unix)]
pub(crate) const ACCOUNT_BRIEF_LIMIT: u64 = 1_048_576;

#[cfg(unix)]
use crate::account_executor::{DispatchGateError, read_dispatch_brief_input};

#[cfg(unix)]
#[derive(Debug)]
pub struct AccountBrief {
    path: std::path::PathBuf,
    prompt: String,
    sha256: String,
    target_agent: String,
    pub(crate) controls: Value,
}

#[cfg(unix)]
impl AccountBrief {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn target_agent(&self) -> &str {
        &self.target_agent
    }

    pub(crate) fn accepts_dispatch_controls(&self, args: &Value) -> bool {
        ["allow_paths", "verify_cmds"].into_iter().all(|key| {
            args[key].is_null() || args[key] == json!([]) || args[key] == self.controls[key]
        })
    }
}

/// Prepare the brief from effective options without consulting a bridge or the job store.
#[cfg(unix)]
pub fn prepare_account_brief(
    root: &Path,
    cwd: &Path,
    args: &Value,
    local: &LocalConfig,
) -> Result<AccountBrief, DispatchGateError> {
    prepare_account_brief_with_reader(root, cwd, args, local, read_account_brief)
}

#[cfg(all(unix, test))]
pub(crate) fn prepare_account_resume_brief(
    root: &Path,
    saved_path: &Path,
    args: &Value,
    local: &LocalConfig,
) -> Result<AccountBrief, DispatchGateError> {
    if saved_path.as_os_str().is_empty() || saved_path == Path::new(".") {
        return Err(DispatchGateError::Compatibility);
    }
    prepare_account_brief_with_reader(root, root, args, local, |root, options_path, limit| {
        let saved = read_account_brief(root, &root.join(saved_path), limit)?;
        let options = read_account_brief(root, options_path, limit)?;
        if saved.path != options.path {
            return Err(DispatchGateError::Compatibility);
        }
        Ok(saved)
    })
}

#[cfg(unix)]
pub(crate) fn account_brief_path(args: &Value) -> Result<std::path::PathBuf, DispatchGateError> {
    if [
        "codex_args",
        "codex_args_file",
        "artifacts_dir",
        "resume_job_id",
        "resume_dispatch_id",
        "approval_policy",
        "approvals",
    ]
    .iter()
    .any(|key| !args[key].is_null())
        || args["allow_harness_self_modify"] == true
        || args["use_async"] == true
    {
        return Err(DispatchGateError::Compatibility);
    }
    crate::executor_admission::from_path_value(&args["dispatch_brief"])
        .filter(|path| !path.as_os_str().is_empty() && path != Path::new("."))
        .ok_or(DispatchGateError::Compatibility)
}

#[cfg(unix)]
fn prepare_account_brief_with_reader(
    root: &Path,
    cwd: &Path,
    args: &Value,
    local: &LocalConfig,
    read: impl FnOnce(&Path, &Path, u64) -> Result<CheckedAccountBrief, DispatchGateError>,
) -> Result<AccountBrief, DispatchGateError> {
    let path = account_brief_path(args)?;
    let policy = local
        .native_policy()
        .map_err(local_failure)
        .map_err(DispatchGateError::Brief)?;
    let profile = policy
        .as_ref()
        .and_then(|policy| policy.brief_profile.as_ref())
        .filter(|profile| profile.contract == Contract::BaseV1)
        .ok_or(DispatchGateError::Compatibility)?;
    let local_limit = match local.raw().get("input_limit_bytes") {
        Some(Value::Bool(value)) if *value || profile.goal_bound => Some(u64::from(*value)),
        // A negative goal bound is left to the native comparison and its diagnostic.
        Some(Value::Number(number)) if profile.goal_bound => {
            number.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64)
        }
        Some(Value::Number(number)) => number.as_u64().filter(|n| *n > 0),
        _ => None,
    };
    let limit = [profile.input_limit_bytes, local_limit]
        .into_iter()
        .flatten()
        .fold(ACCOUNT_BRIEF_LIMIT, u64::min);
    read(root, &cwd.join(path), limit)?.prepare(profile, local, limit)
}

#[cfg(unix)]
struct CheckedAccountBrief {
    path: std::path::PathBuf,
    bytes: Vec<u8>,
}

#[cfg(unix)]
fn read_account_brief(
    root: &Path,
    path: &Path,
    limit: u64,
) -> Result<CheckedAccountBrief, DispatchGateError> {
    let (path, bytes) = read_dispatch_brief_input(root, path, limit)?.ok_or_else(|| {
        DispatchGateError::Brief(read_failure(
            std::io::Error::from_raw_os_error(libc::ENOENT),
            path,
        ))
    })?;
    Ok(CheckedAccountBrief { path, bytes })
}

/// Check bounds and version that do not depend on a readable local policy.
#[cfg(unix)]
pub(crate) fn check_account_brief_header(
    root: &Path,
    cwd: &Path,
    args: &Value,
) -> Result<(), DispatchGateError> {
    let path = account_brief_path(args)?;
    let brief = read_account_brief(root, &cwd.join(path), ACCOUNT_BRIEF_LIMIT)?;
    let profile = BriefProfile {
        contract: Contract::BaseV1,
        input_limit_bytes: None,
        goal_bound: false,
        python_file_input: false,
    };
    brief.decode_v2(&profile).map(|_| ())
}

#[cfg(unix)]
impl CheckedAccountBrief {
    fn decode_v2(&self, profile: &BriefProfile) -> Result<(Value, InputReprs), DispatchGateError> {
        let (payload, reprs) = profile
            .decode_bytes(&self.bytes)
            .map_err(DispatchGateError::Brief)?;
        let version = payload.get("version").and_then(|value| {
            integer(
                value,
                reprs
                    .values
                    .get(&vec!["version".into()])
                    .map(String::as_str),
            )
            .ok()
        });
        // A number decoded to a tagged object is not a mapping; the validator reports it.
        let mapping = payload.is_object()
            && issue(Vec::new(), "", "", &payload, &reprs)
                .input_type
                .is_none();
        if version.as_ref().is_some_and(|version| *version != 2)
            || (mapping && payload.get("version").is_none())
        {
            return Err(DispatchGateError::Compatibility);
        }
        Ok((payload, reprs))
    }

    fn prepare(
        self,
        profile: &BriefProfile,
        local: &LocalConfig,
        limit: u64,
    ) -> Result<AccountBrief, DispatchGateError> {
        let (payload, reprs) = self.decode_v2(profile)?;
        let validated = profile
            .validate(&payload, &reprs, true)
            .map_err(DispatchGateError::Brief)?;
        let goal = validated["expanded_goal"].as_str().unwrap_or_default();
        if let Some(limit_error) = profile
            .text_limit_error(goal, local)
            .map_err(DispatchGateError::Brief)?
        {
            return Err(DispatchGateError::BriefLimit(limit_error));
        }
        let prompt = account_prompt(goal, limit)?;
        let target_agent = validated["target_agent"].as_str().unwrap_or_default();
        if target_agent.trim().is_empty() {
            return Err(DispatchGateError::Brief(failure(
                "ValueError",
                "DispatchBrief target_agent must be a non-empty string",
            )));
        }
        Ok(AccountBrief {
            path: self.path,
            prompt: prompt.to_owned(),
            sha256: crate::digest::sha256(&self.bytes),
            target_agent: target_agent.into(),
            controls: json!({"allow_paths":validated["owned_scope"],"verify_cmds":validated["verification_ids"]}),
        })
    }
}

#[cfg(unix)]
fn account_prompt(goal: &str, limit: u64) -> Result<&str, DispatchGateError> {
    // This is the native dispatch prompt and render fallback for base_v1.
    let prompt = goal.trim();
    if prompt.is_empty() {
        return Err(DispatchGateError::Brief(failure(
            "ValueError",
            "DispatchBrief expanded_goal must be non-empty",
        )));
    }
    if prompt.len() as u64 > limit {
        return Err(DispatchGateError::BriefLimit(failure(
            "ValueError",
            "DispatchBrief rendered prompt exceeds configured input_limit_bytes",
        )));
    }
    Ok(prompt)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Contract {
    BaseV1,
    CapabilityV1,
    ClosedVerifierV2,
    ExecutionV1,
    DevelopmentPacketV1,
}
#[derive(Clone, Debug)]
pub struct BriefProfile {
    contract: Contract,
    input_limit_bytes: Option<u64>,
    goal_bound: bool,
    pub(crate) python_file_input: bool,
}
impl BriefProfile {
    pub fn parse(value: &Value) -> Result<Self, Error> {
        let data = value
            .as_object()
            .ok_or_else(|| invalid("brief_profile must be an object"))?;
        for key in data.keys() {
            if !["name", "input_limit_bytes", "input_bound"].contains(&key.as_str()) {
                return Err(invalid(format!("unknown brief_profile field: {key}")));
            }
        }
        let contract = match data.get("name").and_then(Value::as_str) {
            Some("base_v1") => Contract::BaseV1,
            Some("development_packet_v1") => Contract::DevelopmentPacketV1,
            Some("execution_v1") => Contract::ExecutionV1,
            Some("capability_v1") => Contract::CapabilityV1,
            Some("closed_verifier_v2") => Contract::ClosedVerifierV2,
            _ => {
                return Err(invalid(
                    "brief_profile.name must be base_v1, capability_v1, closed_verifier_v2, execution_v1 or development_packet_v1",
                ));
            }
        };
        let input_limit_bytes = data
            .get("input_limit_bytes")
            .map(|value| {
                value.as_u64().filter(|value| *value > 0).ok_or_else(|| {
                    invalid("brief_profile.input_limit_bytes must be a positive integer")
                })
            })
            .transpose()?;
        let goal_bound = match data.get("input_bound") {
            None => false,
            Some(Value::String(name))
                if name == "expanded_goal" && contract == Contract::BaseV1 =>
            {
                true
            }
            _ => {
                return Err(invalid(
                    "brief_profile.input_bound requires base_v1 and expanded_goal",
                ));
            }
        };
        Ok(Self {
            contract,
            input_limit_bytes,
            goal_bound,
            python_file_input: false,
        })
    }
    /// Bound the validated goal (or plain text), independently of raw file size.
    pub fn bound_text(&self, text: &str, root: &Path) -> Result<(), PolicyFailure> {
        if !self.goal_bound {
            return Ok(());
        }
        let config = LocalConfig::load(root).map_err(local_failure)?;
        self.text_limit_error(text, &config)?.map_or(Ok(()), Err)
    }
    fn text_limit_error(
        &self,
        text: &str,
        config: &LocalConfig,
    ) -> Result<Option<PolicyFailure>, PolicyFailure> {
        if !self.goal_bound {
            return Ok(None);
        }
        let limit = config
            .raw()
            .get("input_limit_bytes")
            .ok_or_else(|| failure("KeyError", "'input_limit_bytes'"))?;
        let comparison_limit = match limit {
            Value::Bool(value) => json!(u8::from(*value)),
            _ => limit.clone(),
        };
        if !matches!(comparison_limit, Value::Number(_))
            && comparison_limit.get(config.numeric_tag()).is_none()
        {
            return Err(failure(
                "TypeError",
                format!(
                    "'>' not supported between instances of 'int' and '{}'",
                    crate::executor_brief_render::python_type(limit)
                ),
            ));
        }
        let size = text.len() as u64;
        if config
            .compare(&json!(size), &comparison_limit)
            .map_err(local_failure)?
            == Some(std::cmp::Ordering::Greater)
        {
            let limit = match limit {
                Value::Bool(true) => "True".to_owned(),
                Value::Bool(false) => "False".to_owned(),
                _ => match config.numeric_repr(limit).as_str() {
                    "Infinity" => "inf".into(),
                    "-Infinity" => "-inf".into(),
                    "NaN" => "nan".into(),
                    value => value.to_owned(),
                },
            };
            return Ok(Some(failure(
                "ValueError",
                format!(
                    "delegated input exceeds {limit} bytes ({size}); refusing rather than truncating"
                ),
            )));
        }
        Ok(None)
    }
    pub fn packet(&self) -> bool {
        self.contract == Contract::DevelopmentPacketV1
    }
    pub fn execution(&self) -> bool {
        self.contract == Contract::ExecutionV1
    }
    pub fn capabilities(&self) -> bool {
        self.contract == Contract::CapabilityV1
    }
    pub fn load(&self, path: &Path) -> Result<Value, PolicyFailure> {
        self.load_cached(path).map(|(value, _)| value)
    }
    pub fn load_cached(&self, path: &Path) -> Result<(Value, String), PolicyFailure> {
        let file = fs::File::open(path).map_err(|error| read_failure(error, path))?;
        let mut bytes = Vec::new();
        match self.input_limit_bytes {
            Some(limit) => {
                file.take(limit.saturating_add(1))
                    .read_to_end(&mut bytes)
                    .map_err(|error| read_failure(error, path))?;
            }
            None => {
                let mut file = file;
                file.read_to_end(&mut bytes)
                    .map_err(|error| read_failure(error, path))?;
            }
        }
        let value = self.validate_bytes(&bytes)?;
        Ok((value, crate::digest::sha256(&bytes)))
    }
    pub fn validate_bytes(&self, bytes: &[u8]) -> Result<Value, PolicyFailure> {
        let (payload, reprs) = self.decode_bytes(bytes)?;
        self.validate(&payload, &reprs, false)
    }
    fn decode_bytes(&self, bytes: &[u8]) -> Result<(Value, InputReprs), PolicyFailure> {
        if self
            .input_limit_bytes
            .is_some_and(|limit| bytes.len() as u64 > limit)
        {
            return Err(failure(
                "ValueError",
                "DispatchBrief input exceeds configured input_limit_bytes",
            ));
        }
        let text = String::from_utf8(bytes.to_vec())
            .map_err(|error| local_failure(Error::Unicode(error)))?;
        let (payload, reprs) = if self.python_file_input {
            // Selected Yoke file hooks use Path.read_text universal newlines.
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            let parsed = crate::python_json::parse(&text)
                .map_err(|error| failure(error.exception, error.to_string()))?;
            profile_input(parsed)
        } else {
            let payload = LocalConfig::default()
                .parse_argument(&text)
                .map_err(local_failure)?;
            let mut reprs = InputReprs {
                legacy: true,
                ..InputReprs::default()
            };
            ReprCursor {
                text: &text,
                offset: 0,
                reprs: &mut reprs.values,
            }
            .value(&[]);
            (payload, reprs)
        };
        Ok((payload, reprs))
    }
    fn validate(
        &self,
        payload: &Value,
        reprs: &InputReprs,
        account_v2: bool,
    ) -> Result<Value, PolicyFailure> {
        let root_type = issue(Vec::new(), "", "", payload, reprs).input_type;
        let Some(data) = payload.as_object().filter(|_| root_type.is_none()) else {
            return Err(failure(
                "TypeError",
                format!(
                    "mir.core.contracts.dispatch_brief.DispatchBrief() argument after ** must be a mapping, not {}",
                    root_type
                        .as_deref()
                        .unwrap_or_else(|| crate::executor_brief_render::python_type(payload))
                ),
            ));
        };
        if let Some(key) = reprs.invalid_keys.get(&Vec::new()) {
            return Err(failure(
                "ValidationError",
                render_errors(&[unicode_key_issue(Vec::new(), key)]),
            ));
        }
        let mut output = Map::new();
        let mut issues = Vec::new();
        let typed = self.contract == Contract::ClosedVerifierV2 || account_v2;
        let mut fields = vec![
            "version",
            "task_id",
            "phase_id",
            "slice_id",
            "target_agent",
            "user_intent",
            "expanded_goal",
            "owned_scope",
            "out_of_scope",
        ];
        if self.capabilities() {
            fields.insert(8, "capabilities");
        }
        if typed {
            fields.push("verification_ids");
        }
        fields.extend([
            "verification_commands",
            "stop_conditions",
            "handoff_refs",
            "tdd_change_refs",
            "resume_state_ref",
            "source_refs",
        ]);
        for key in &fields {
            let location = vec![(*key).into()];
            let value = data.get(*key);
            match *key {
                "version" => match value {
                    None => {
                        output.insert(
                            (*key).into(),
                            json!(if self.contract == Contract::ClosedVerifierV2 {
                                2
                            } else {
                                1
                            }),
                        );
                    }
                    Some(value) if reprs.invalid_strings.contains(&location) => {
                        issues.push(issue(location, "Input should be a valid string, unable to parse raw data as a unicode string", "string_unicode", value, reprs));
                    }
                    Some(value) => {
                        match integer(value, reprs.values.get(&location).map(String::as_str)) {
                            Ok(parsed) => {
                                output.insert((*key).into(), parsed);
                            }
                            Err((message, code)) => {
                                issues.push(issue(location, message, code, value, reprs))
                            }
                        }
                    }
                },
                "phase_id" => {
                    if value.is_none_or(Value::is_null) {
                        output.insert((*key).into(), Value::Null);
                    } else if let Some(value) = value {
                        string_field(
                            value,
                            location.clone(),
                            false,
                            &mut output,
                            key,
                            &mut issues,
                            reprs,
                        );
                        if self.execution() {
                            execution_id(value, location, &mut issues, reprs);
                        }
                    }
                }
                "source_refs" => {
                    if let Some(value) = value {
                        if let Some(key) = reprs.invalid_keys.get(&location) {
                            issues.push(unicode_key_issue(location, key));
                            continue;
                        }
                        if let Some(source) = value.as_object().filter(|_| {
                            reprs
                                .values
                                .get(&location)
                                .is_none_or(|repr| repr.starts_with('{'))
                        }) {
                            let mut parsed = Map::new();
                            for source_key in ["task_spec", "plan", "phase"] {
                                let loc = vec![(*key).into(), source_key.into()];
                                match source.get(source_key) {
                                    Some(value) => string_field(
                                        value,
                                        loc,
                                        source_key != "plan",
                                        &mut parsed,
                                        source_key,
                                        &mut issues,
                                        reprs,
                                    ),
                                    None if source_key == "plan" => {
                                        parsed.insert(source_key.into(), json!("tasks/plan.md"));
                                    }
                                    None => issues.push(issue(
                                        loc,
                                        "Field required",
                                        "missing",
                                        value,
                                        reprs,
                                    )),
                                }
                            }
                            for extra in ordered_keys(source, &location, reprs) {
                                if !["task_spec", "plan", "phase"].contains(&extra.as_str()) {
                                    issues.push(issue(
                                        vec![(*key).into(), extra.clone()],
                                        "Extra inputs are not permitted",
                                        "extra_forbidden",
                                        &source[&extra],
                                        reprs,
                                    ));
                                }
                            }
                            output.insert((*key).into(), Value::Object(parsed));
                        } else {
                            issues.push(issue(location, "Input should be a valid dictionary or instance of DispatchBriefSourceRefs", "model_type", value, reprs));
                        }
                    } else {
                        issues.push(issue(location, "Field required", "missing", payload, reprs));
                    }
                }
                "owned_scope"
                | "capabilities"
                | "out_of_scope"
                | "verification_ids"
                | "verification_commands"
                | "stop_conditions"
                | "handoff_refs"
                | "tdd_change_refs" => {
                    let required = ["owned_scope", "stop_conditions"].contains(key)
                        || (*key == "verification_commands" && !typed);
                    match value {
                        None if required => issues.push(issue(
                            location,
                            "Field required",
                            "missing",
                            payload,
                            reprs,
                        )),
                        None => {
                            output.insert(
                                (*key).into(),
                                if *key == "capabilities" {
                                    json!(["bounded_review"])
                                } else {
                                    json!([])
                                },
                            );
                        }
                        Some(value) => {
                            if let Some(array) = value.as_array() {
                                let mut parsed = Vec::new();
                                for (index, item) in array.iter().enumerate() {
                                    if item.is_string() {
                                        parsed.push(item.clone());
                                    } else {
                                        issues.push(issue(
                                            vec![(*key).into(), index.to_string()],
                                            "Input should be a valid string",
                                            "string_type",
                                            item,
                                            reprs,
                                        ));
                                    }
                                }
                                if required && parsed.is_empty() {
                                    issues.push(issue(
                                        location,
                                        "Tuple should have at least 1 item after validation, not 0",
                                        "too_short",
                                        value,
                                        reprs,
                                    ));
                                }
                                output.insert((*key).into(), Value::Array(parsed));
                            } else {
                                issues.push(issue(
                                    location,
                                    "Input should be a valid tuple",
                                    "tuple_type",
                                    value,
                                    reprs,
                                ));
                            }
                        }
                    }
                }
                _ => match value {
                    Some(value) => {
                        string_field(
                            value,
                            location.clone(),
                            true,
                            &mut output,
                            key,
                            &mut issues,
                            reprs,
                        );
                        if self.execution()
                            && ["task_id", "slice_id", "target_agent"].contains(key)
                            && value.as_str().is_some_and(|text| !text.is_empty())
                        {
                            execution_id(value, location, &mut issues, reprs);
                        }
                    }
                    None => {
                        issues.push(issue(location, "Field required", "missing", payload, reprs))
                    }
                },
            }
        }
        for key in ordered_keys(data, &[], reprs) {
            if !fields.contains(&key.as_str()) {
                issues.push(issue(
                    vec![key.clone()],
                    "Extra inputs are not permitted",
                    "extra_forbidden",
                    &data[&key],
                    reprs,
                ));
            }
        }
        if issues.is_empty()
            && let Some(message) = contract_error(&output, typed).or_else(|| {
                if self.execution() {
                    return execution_contract_error(&output);
                }
                if !self.capabilities() {
                    return None;
                }
                let caps = output["capabilities"].as_array()?;
                if caps.is_empty() {
                    return Some("DispatchBrief.capabilities must be non-empty".into());
                }
                if caps.iter().filter_map(Value::as_str).any(|cap| {
                    cap.is_empty()
                        || !cap.bytes().all(|b| {
                            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                        })
                }) {
                    return Some("DispatchBrief.capabilities must contain canonical slugs".into());
                }
                None
            })
        {
            issues.push(issue(
                Vec::new(),
                &format!("Value error, {message}"),
                "value_error",
                payload,
                reprs,
            ));
        }
        if issues.is_empty() {
            Ok(Value::Object(output))
        } else {
            Err(failure("ValidationError", render_errors(&issues)))
        }
    }
}
fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

#[cfg(all(test, unix))]
mod account_tests {
    use super::*;

    #[test]
    fn account_dispatch_brief_rendered_limit() {
        for limit in [512, 1_048_576] {
            let goal = "x".repeat(limit);
            assert_eq!(account_prompt(&goal, limit as u64).unwrap(), goal);
            let over = format!("{goal}x");
            assert!(
                matches!(account_prompt(&over, limit as u64), Err(DispatchGateError::BriefLimit(error)) if error.kind == "ValueError")
            );
        }
    }

    #[test]
    fn account_prepare_enforces_rendered_limit() {
        // Leave JSON overhead outside this check so the raw gate cannot mask it.
        let root = Path::new("/sample-checkout");
        let options = json!({"dispatch_brief":"brief.json"});
        let local = LocalConfig::parse(
            r#"{"input_limit_bytes":512,"native_policy":{"version":1,"brief_profile":{"name":"base_v1"}}}"#,
        )
        .unwrap();
        for length in [512, 513] {
            let prepared = prepare_account_brief_with_reader(
                root,
                root,
                &options,
                &local,
                |_, path, limit| {
                    assert_eq!(limit, 512);
                    let bytes = serde_json::to_vec(&json!({
                    "version":2,"task_id":"sample","slice_id":"first","target_agent":"sample-agent",
                    "user_intent":"Sample request","expanded_goal":"x".repeat(length),"owned_scope":["src"],
                    "verification_ids":["git-diff-check"],"stop_conditions":["done"],
                    "resume_state_ref":"tasks/dispatch/sample/first.json",
                    "source_refs":{"task_spec":"spec.md","phase":"phase.md"}
                })).unwrap();
                    Ok(CheckedAccountBrief {
                        path: path.to_owned(),
                        bytes,
                    })
                },
            );
            if length == 512 {
                assert_eq!(prepared.unwrap().prompt().len(), length);
            } else {
                assert!(matches!(prepared, Err(DispatchGateError::BriefLimit(error))
                    if error.message == "DispatchBrief rendered prompt exceeds configured input_limit_bytes"));
            }
        }
    }

    #[test]
    fn account_dispatch_brief_digest_survives_replacement_between_read_and_render() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        assert!(root.ancestors().all(|path| {
            fs::symlink_metadata(path.join(".git"))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        }));
        let path = root.join("brief.json");
        let raw = br#"{"version":2,"task_id":"sample","slice_id":"first","target_agent":"sample-agent","user_intent":"Sample request","expanded_goal":"original goal","owned_scope":["src"],"verification_ids":["git-diff-check"],"stop_conditions":["done"],"resume_state_ref":"tasks/dispatch/sample/first.json","source_refs":{"task_spec":"spec.md","phase":"phase.md"}}"#;
        fs::write(&path, raw).unwrap();
        let local = LocalConfig::default();
        let profile = BriefProfile::parse(&json!({"name":"base_v1"})).unwrap();
        let checked = read_account_brief(&root, &path, 512).unwrap();
        fs::write(&path, b"replacement bytes").unwrap();
        let brief = checked.prepare(&profile, &local, 512).unwrap();
        assert_eq!(brief.prompt(), "original goal");
        assert_eq!(brief.sha256(), crate::digest::sha256(raw));
    }
}
fn failure(kind: &str, message: impl Into<String>) -> PolicyFailure {
    PolicyFailure {
        kind: kind.into(),
        message: message.into(),
        stderr: None,
    }
}
fn local_failure(error: Error) -> PolicyFailure {
    failure(error.kind(), error.to_string())
}
fn read_failure(error: std::io::Error, path: &Path) -> PolicyFailure {
    #[cfg(windows)]
    {
        if error.raw_os_error().is_none() {
            return io_failure(error, path);
        }
        failure(
            crate::adoption_fs::windows_crt_error(&error).0,
            python_read_error_message(&error, path, crate::executor_text::FilenameArgument::Path),
        )
    }
    #[cfg(not(windows))]
    io_failure(error, path)
}
pub(crate) fn io_failure(error: std::io::Error, path: &Path) -> PolicyFailure {
    let kind = match error.kind() {
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        std::io::ErrorKind::IsADirectory => "IsADirectoryError",
        std::io::ErrorKind::NotADirectory => "NotADirectoryError",
        _ => "OSError",
    };
    failure(kind, python_os_error_message(&error, path))
}
/// Python OSError text: `[Errno N] text: 'path'` when an errno is known.
pub(crate) fn python_os_error_message(error: &std::io::Error, path: &Path) -> String {
    let message = python_os_error_text(error);
    // Python reports C runtime errno text; on Windows Rust carries the Win32 code and text instead.
    let errno = match (cfg!(windows), error.kind()) {
        (true, std::io::ErrorKind::NotFound) => Some((2, "No such file or directory")),
        (true, std::io::ErrorKind::PermissionDenied) => Some((13, "Permission denied")),
        _ => error
            .raw_os_error()
            .map(|number| (number, message.as_str())),
    };
    match errno {
        Some((number, text)) => format!(
            "[Errno {number}] {text}: {}",
            crate::executor_text::repr_points(&crate::executor_text::os_points(path.as_os_str()))
        ),
        None => message,
    }
}

/// Path.read_bytes/open failures use CRT errno on Windows, unlike stat/rename.
#[cfg(any(windows, test))]
pub(crate) fn python_read_error_message(
    error: &std::io::Error,
    path: &Path,
    argument: crate::executor_text::FilenameArgument,
) -> String {
    #[cfg(windows)]
    if error.raw_os_error().is_some() {
        return python_file_error_message(
            error,
            path,
            crate::executor_text::IoOperation::Read,
            argument,
        );
    }
    let _ = argument;
    python_os_error_message(error, path)
}

/// Operation-selected CPython filesystem error message, without the exception class.
#[cfg(windows)]
pub fn python_file_error_message(
    error: &std::io::Error,
    path: &Path,
    operation: crate::executor_text::IoOperation,
    argument: crate::executor_text::FilenameArgument,
) -> String {
    if error.raw_os_error().is_none() {
        return python_os_error_message(error, path);
    }
    let rendered = crate::adoption_fs::windows_error(error, Some(path), None, operation, argument);
    rendered
        .split_once(": ")
        .map_or(rendered.clone(), |(_, message)| message.to_owned())
}

/// Platform errno text without Rust's numeric suffix.
pub fn python_os_error_text(error: &std::io::Error) -> String {
    let message = error.to_string();
    if error.raw_os_error().is_some() {
        message
            .rsplit_once(" (os error ")
            .map_or(message.as_str(), |(message, _)| message)
            .to_owned()
    } else {
        message
    }
}
fn issue(
    location: Vec<String>,
    message: &str,
    code: &str,
    input: &Value,
    reprs: &InputReprs,
) -> ValidationIssue {
    let repr_location = if code == "missing" {
        &location[..location.len().saturating_sub(1)]
    } else {
        &location
    };
    let input_repr = reprs.values.get(repr_location).cloned();
    let input_type = input_repr
        .as_deref()
        .filter(|repr| input.is_object() && !repr.starts_with('{'))
        .map(|repr| {
            if repr.contains(['.', 'e', 'E']) || ["nan", "inf", "-inf"].contains(&repr) {
                "float"
            } else {
                "int"
            }
            .to_owned()
        });
    ValidationIssue {
        location: location.clone(),
        message: message.into(),
        code: code.into(),
        input: input.clone(),
        input_repr,
        input_type,
    }
}
fn string_field(
    value: &Value,
    location: Vec<String>,
    nonempty: bool,
    output: &mut Map<String, Value>,
    key: &str,
    issues: &mut Vec<ValidationIssue>,
    reprs: &InputReprs,
) {
    if nonempty && reprs.invalid_strings.contains(&location) {
        issues.push(issue(
            location,
            "Input should be a valid string, unable to parse raw data as a unicode string",
            "string_unicode",
            value,
            reprs,
        ));
    } else if let Some(text) = value.as_str() {
        if nonempty && text.is_empty() {
            issues.push(issue(
                location,
                "String should have at least 1 character",
                "string_too_short",
                value,
                reprs,
            ));
        } else {
            output.insert(key.into(), value.clone());
        }
    } else {
        issues.push(issue(
            location,
            "Input should be a valid string",
            "string_type",
            value,
            reprs,
        ));
    }
}
fn integer(value: &Value, raw: Option<&str>) -> Result<Value, (&'static str, &'static str)> {
    let bad = ("Input should be a valid integer", "int_type");
    match value {
        Value::Bool(value) => Ok(json!(u8::from(*value))),
        Value::Number(number) if number.is_i64() || number.is_u64() => Ok(value.clone()),
        Value::Number(number) => {
            let Some(number) = number.as_f64() else {
                return Err(bad);
            };
            if number.fract() != 0.0 {
                return Err((
                    "Input should be a valid integer, got a number with a fractional part",
                    "int_from_float",
                ));
            }
            if number >= i64::MIN as f64 && number < i64::MAX as f64 {
                Ok(json!(number as i64))
            } else {
                Err((
                    "Unable to parse input string as an integer, exceeded maximum size",
                    "int_parsing_size",
                ))
            }
        }
        Value::String(text) => {
            let text = text.trim();
            if text
                .strip_prefix(['+', '-'])
                .unwrap_or(text)
                .trim_start_matches('0')
                .bytes()
                .filter(u8::is_ascii_digit)
                .count()
                > 4300
            {
                return Err((
                    "Unable to parse input string as an integer, exceeded maximum size",
                    "int_parsing_size",
                ));
            }
            let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
            let head_valid = |head: &str| {
                !head.is_empty()
                    && head.split('_').all(|part| {
                        !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                    })
            };
            let valid = if let Some((head, tail)) = digits.split_once('.') {
                head_valid(head) && !tail.is_empty() && tail.bytes().all(|byte| byte == b'0')
            } else {
                head_valid(digits)
            };
            if !valid {
                return Err((
                    "Input should be a valid integer, unable to parse string as an integer",
                    "int_parsing",
                ));
            }
            let normalized = text.replace('_', "");
            let integral =
                normalized
                    .split_once('.')
                    .map_or(normalized.as_str(), |(head, tail)| {
                        if !tail.is_empty() && tail.chars().all(|ch| ch == '0') {
                            head
                        } else {
                            ""
                        }
                    });
            Ok(integral
                .parse::<i64>()
                .map(|value| json!(value))
                .unwrap_or_else(|_| value.clone()))
        }
        Value::Object(_) if raw.is_some_and(|raw| !raw.starts_with('{')) => {
            if raw.is_some_and(|raw| ["nan", "inf", "-inf"].contains(&raw)) {
                Err(("Input should be a finite number", "finite_number"))
            } else {
                Ok(value.clone())
            }
        }
        _ => Err(bad),
    }
}
fn execution_id(
    value: &Value,
    location: Vec<String>,
    issues: &mut Vec<ValidationIssue>,
    reprs: &InputReprs,
) {
    let Some(text) = value.as_str() else { return };
    let bytes = text.as_bytes();
    if !(1..=128).contains(&bytes.len())
        || !bytes[0].is_ascii_alphanumeric()
        || !bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
    {
        issues.push(issue(
            location,
            "String should match pattern '^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$'",
            "string_pattern_mismatch",
            value,
            reprs,
        ));
    }
}
fn execution_contract_error(output: &Map<String, Value>) -> Option<String> {
    for key in [
        "owned_scope",
        "out_of_scope",
        "verification_commands",
        "stop_conditions",
        "handoff_refs",
        "tdd_change_refs",
    ] {
        let values = output[key].as_array()?;
        if values
            .iter()
            .enumerate()
            .any(|(index, value)| values[..index].contains(value))
        {
            return Some(format!("DispatchBrief.{key} must not contain duplicates"));
        }
        if values.iter().filter_map(Value::as_str).any(|value| {
            value
                .trim_matches(crate::executor_brief_authority::python_space)
                .is_empty()
        }) {
            return Some(format!("DispatchBrief.{key} values must be non-empty"));
        }
    }
    let confined = |value: &str| {
        !value.starts_with('/')
            && !value.contains('\\')
            && !value.split('/').any(|part| part == "..")
    };
    for value in output["owned_scope"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
    {
        if value != "<unspecified>" && !confined(value.strip_suffix("/**").unwrap_or(value)) {
            return Some("DispatchBrief.owned_scope must be a confined relative path".into());
        }
    }
    if !confined(output["resume_state_ref"].as_str()?) {
        return Some("DispatchBrief.resume_state_ref must be a confined relative path".into());
    }
    for value in output["handoff_refs"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
    {
        if !confined(value) {
            return Some("DispatchBrief.handoff_refs must be a confined relative path".into());
        }
    }
    for value in output["tdd_change_refs"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
    {
        if value
            .strip_prefix("tasks/tdd.json#")
            .is_none_or(str::is_empty)
        {
            return Some(
                "DispatchBrief.tdd_change_refs must use tasks/tdd.json#<change_id>".into(),
            );
        }
    }
    None
}
fn contract_error(output: &Map<String, Value>, typed: bool) -> Option<String> {
    let version = output["version"].as_i64();
    if typed {
        let ids = output["verification_ids"].as_array()?;
        let commands = output["verification_commands"].as_array()?;
        match version {
            Some(2) => {
                if ids.is_empty() {
                    return Some("DispatchBrief v2 requires verification_ids".into());
                }
                let mut unknown = ids
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| {
                        ![
                            "python-tests",
                            "project-verification",
                            "ruff",
                            "mypy",
                            "spec-projections",
                            "git-diff-check",
                        ]
                        .contains(id)
                    })
                    .collect::<Vec<_>>();
                unknown.sort();
                unknown.dedup();
                if !unknown.is_empty() {
                    return Some(format!(
                        "DispatchBrief contains unknown verification_ids: [{}]",
                        unknown
                            .iter()
                            .map(|id| crate::executor_execute::repr(id))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if !commands.is_empty() {
                    return Some("DispatchBrief v2 forbids verification_commands".into());
                }
            }
            Some(1) => {
                if commands.is_empty() {
                    return Some("DispatchBrief v1 requires verification_commands".into());
                }
                if !ids.is_empty() {
                    return Some("DispatchBrief v1 forbids verification_ids".into());
                }
            }
            _ => return Some("DispatchBrief.version must be 1 or 2".into()),
        }
    } else if version != Some(1) {
        return Some("DispatchBrief.version must be 1".into());
    }
    let expected = format!(
        "tasks/dispatch/{}/{}.json",
        output["task_id"].as_str()?,
        output["slice_id"].as_str()?
    );
    if output["resume_state_ref"].as_str() != Some(&expected) {
        return Some(format!(
            "DispatchBrief.resume_state_ref must match {}",
            crate::executor_execute::repr(&expected)
        ));
    }
    if output["source_refs"]["plan"].as_str() != Some("tasks/plan.md") {
        return Some("DispatchBrief.source_refs.plan must be 'tasks/plan.md'".into());
    }
    None
}

// Keep Python-only input types until the finite schema checks them. The adapter
// consumes the tree iteratively so deeply nested invalid extras cannot overflow
// the native stack. Only schema-reachable paths need retained child values.
#[derive(Default)]
struct InputReprs {
    legacy: bool,
    values: BTreeMap<Vec<String>, String>,
    invalid_strings: BTreeSet<Vec<String>>,
    order: BTreeMap<Vec<String>, Vec<String>>,
    invalid_keys: BTreeMap<Vec<String>, String>,
}
fn unicode_key_issue(location: Vec<String>, key: &str) -> ValidationIssue {
    ValidationIssue {
        location,
        message: "Input should be a valid string, unable to parse raw data as a unicode string"
            .into(),
        code: "string_unicode".into(),
        input: Value::Null,
        input_repr: Some(key.into()),
        input_type: Some("str".into()),
    }
}
fn profile_input(input: crate::python_json::Value) -> (Value, InputReprs) {
    use crate::python_json::Value as Python;
    enum Work {
        Node(Python, Option<Vec<String>>),
        Array(usize, Option<Vec<String>>),
        Object(Vec<(String, String)>, Option<Vec<String>>),
    }
    let mut work = vec![Work::Node(input, Some(Vec::new()))];
    let mut output: Vec<(Value, String)> = Vec::new();
    let mut reprs = InputReprs::default();
    while let Some(item) = work.pop() {
        let (value, repr, path) = match item {
            Work::Node(Python::Array(items), path) => {
                let count = items.len();
                work.push(Work::Array(count, path.clone()));
                for (index, value) in items.into_iter().enumerate().rev() {
                    let child = path.as_ref().filter(|p| p.len() < 3).map(|p| {
                        let mut child = p.clone();
                        child.push(index.to_string());
                        child
                    });
                    work.push(Work::Node(value, child));
                }
                continue;
            }
            Work::Node(Python::Object(object), path) => {
                let entries = object.into_entries();
                let mut keys = Vec::new();
                let mut names = BTreeSet::new();
                for (key, _) in &entries {
                    if key.has_surrogates()
                        && let Some(path) = &path
                    {
                        reprs
                            .invalid_keys
                            .entry(path.clone())
                            .or_insert_with(|| key.repr());
                    }
                    let mut name = key.py_str();
                    while names.contains(&name) {
                        name.push('\0');
                    }
                    names.insert(name.clone());
                    keys.push((name, key.repr()));
                }
                if let Some(path) = &path {
                    reprs
                        .order
                        .insert(path.clone(), keys.iter().map(|(k, _)| k.clone()).collect());
                }
                work.push(Work::Object(keys.clone(), path.clone()));
                for ((_, value), (key, _)) in entries.into_iter().zip(keys).rev() {
                    let child = path.as_ref().filter(|p| p.len() < 3).map(|p| {
                        let mut child = p.clone();
                        child.push(key);
                        child
                    });
                    work.push(Work::Node(value, child));
                }
                continue;
            }
            Work::Node(value, path) => {
                let repr = value.repr();
                let value = match value {
                    Python::String(text) => {
                        if text.has_surrogates()
                            && let Some(path) = &path
                        {
                            reprs.invalid_strings.insert(path.clone());
                        }
                        json!(text.py_str())
                    }
                    Python::Number(number) => serde_json::from_str::<Value>(&number.token)
                        .ok()
                        .filter(|value| !number.is_integer() || !value.is_f64())
                        .unwrap_or_else(|| json!({"$python_number":number.token})),
                    Python::Null => Value::Null,
                    Python::Bool(value) => json!(value),
                    Python::Array(_) | Python::Object(_) => Value::Null,
                };
                (value, repr, path)
            }
            Work::Array(count, path) => {
                let children = output.split_off(output.len() - count);
                let repr = format!(
                    "[{}]",
                    children
                        .iter()
                        .map(|(_, r)| r.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                let value = if path.is_some() {
                    Value::Array(children.into_iter().map(|(v, _)| v).collect())
                } else {
                    json!([])
                };
                (value, repr, path)
            }
            Work::Object(keys, path) => {
                let children = output.split_off(output.len() - keys.len());
                let repr = format!(
                    "{{{}}}",
                    keys.iter()
                        .zip(&children)
                        .map(|((_, k), (_, r))| format!("{k}: {r}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                let value = if path.is_some() {
                    Value::Object(
                        keys.into_iter()
                            .zip(children)
                            .map(|((k, _), (v, _))| (k, v))
                            .collect(),
                    )
                } else {
                    json!({})
                };
                (value, repr, path)
            }
        };
        if let Some(path) = path {
            reprs.values.insert(path, repr.clone());
        }
        output.push((value, repr));
    }
    (output.pop().map_or(Value::Null, |(v, _)| v), reprs)
}
struct ReprCursor<'a, 'b> {
    text: &'a str,
    offset: usize,
    reprs: &'b mut BTreeMap<Vec<String>, String>,
}
impl ReprCursor<'_, '_> {
    fn whitespace(&mut self) {
        while self
            .text
            .as_bytes()
            .get(self.offset)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.offset += 1;
        }
    }
    fn string(&mut self) -> String {
        let start = self.offset;
        self.offset += 1;
        while let Some(byte) = self.text.as_bytes().get(self.offset) {
            self.offset += 1;
            if *byte == b'\\' {
                self.offset += 1;
            } else if *byte == b'"' {
                break;
            }
        }
        serde_json::from_str(&self.text[start..self.offset]).unwrap_or_default()
    }
    fn value(&mut self, path: &[String]) -> String {
        self.whitespace();
        let result = match self.text.as_bytes().get(self.offset) {
            Some(b'{') => {
                self.offset += 1;
                let mut entries = Vec::<(String, String)>::new();
                loop {
                    self.whitespace();
                    if self.text.as_bytes().get(self.offset) == Some(&b'}') {
                        self.offset += 1;
                        break;
                    }
                    let key = self.string();
                    self.whitespace();
                    self.offset += 1;
                    let mut child = path.to_vec();
                    child.push(key.clone());
                    let value = self.value(&child);
                    if let Some(existing) = entries.iter_mut().find(|(name, _)| name == &key) {
                        existing.1 = value;
                    } else {
                        entries.push((key, value));
                    }
                    self.whitespace();
                    if self.text.as_bytes().get(self.offset) == Some(&b',') {
                        self.offset += 1;
                    }
                }
                format!(
                    "{{{}}}",
                    entries
                        .iter()
                        .map(|(key, value)| format!(
                            "{}: {value}",
                            crate::executor_execute::repr(key)
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            Some(b'[') => {
                self.offset += 1;
                let mut values = Vec::new();
                loop {
                    self.whitespace();
                    if self.text.as_bytes().get(self.offset) == Some(&b']') {
                        self.offset += 1;
                        break;
                    }
                    let mut child = path.to_vec();
                    child.push(values.len().to_string());
                    values.push(self.value(&child));
                    self.whitespace();
                    if self.text.as_bytes().get(self.offset) == Some(&b',') {
                        self.offset += 1;
                    }
                }
                format!("[{}]", values.join(", "))
            }
            Some(b'"') => crate::executor_execute::repr(&self.string()),
            _ => {
                let start = self.offset;
                while self
                    .text
                    .as_bytes()
                    .get(self.offset)
                    .is_some_and(|byte| !b",}] \n\r\t".contains(byte))
                {
                    self.offset += 1;
                }
                let token = &self.text[start..self.offset];
                match token {
                    "NaN" => "nan".into(),
                    "Infinity" => "inf".into(),
                    "-Infinity" => "-inf".into(),
                    _ if token
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || byte == b'-') =>
                    {
                        token.into()
                    }
                    _ => serde_json::from_str::<Value>(token)
                        .map(|value| python_value_repr(&value))
                        .unwrap_or_else(|_| token.into()),
                }
            }
        };
        self.reprs.insert(path.to_vec(), result.clone());
        result
    }
}
fn ordered_keys(data: &Map<String, Value>, path: &[String], reprs: &InputReprs) -> Vec<String> {
    if reprs.legacy {
        let mut keys = data.keys().cloned().collect::<Vec<_>>();
        if let Some(repr) = reprs.values.get(path) {
            keys.sort_by_key(|key| {
                repr.find(&format!("{}: ", crate::executor_execute::repr(key)))
                    .unwrap_or(usize::MAX)
            });
        }
        return keys;
    }
    reprs
        .order
        .get(path)
        .cloned()
        .unwrap_or_else(|| data.keys().cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn python_os_error_formats_native_paths() {
        use std::{ffi::OsStr, io, os::unix::ffi::OsStrExt};

        let directory = io::Error::from_raw_os_error(libc::EISDIR);
        assert_eq!(
            python_os_error_message(&directory, Path::new("evidence")),
            format!("[Errno {}] Is a directory: 'evidence'", libc::EISDIR)
        );

        let missing = io::Error::from_raw_os_error(libc::ENOENT);
        assert_eq!(
            python_os_error_message(&missing, Path::new("verifier")),
            format!(
                "[Errno {}] No such file or directory: 'verifier'",
                libc::ENOENT
            )
        );
        let path = Path::new(OsStr::from_bytes(b"it's \"evidence\"\\\n\xff"));
        assert_eq!(
            python_os_error_message(&missing, path),
            format!(
                r#"[Errno {}] No such file or directory: 'it\'s "evidence"\\\n\udcff'"#,
                libc::ENOENT
            )
        );
    }

    #[test]
    fn python_profile_fixtures() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/executor_brief_profile.json"
        ))
        .unwrap();
        for name in ["base_v1", "closed_verifier_v2"] {
            let profile = BriefProfile::parse(&json!({"name":name})).unwrap();
            for case in fixtures[name].as_array().unwrap() {
                let result = profile.validate_bytes(case["text"].as_str().unwrap().as_bytes());
                if let Some(expected) = case.get("value") {
                    assert_eq!(result.unwrap(), *expected, "{name}/{}", case["name"]);
                } else {
                    let error = result.unwrap_err();
                    assert_eq!(error.kind, case["kind"], "{name}/{}", case["name"]);
                    assert_eq!(error.message, case["message"], "{name}/{}", case["name"]);
                }
            }
        }
    }
    #[test]
    fn execution_schema_matches_python_oracle() {
        let fixtures: Value =
            serde_json::from_str(include_str!("../tests/fixtures/executor_smd_profile.json"))
                .unwrap();
        let profile = BriefProfile::parse(&json!({"name":"execution_v1"})).unwrap();
        for case in fixtures["cases"].as_array().unwrap() {
            let result = profile.validate_bytes(case["text"].as_str().unwrap().as_bytes());
            if let Some(expected) = case.get("value") {
                assert_eq!(result.unwrap(), *expected, "{}", case["name"]);
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.kind, case["kind"], "{}", case["name"]);
                assert_eq!(error.message, case["message"], "{}", case["name"]);
            }
        }
    }
    #[test]
    fn extended_numeric_roots_are_not_mapping_inputs() {
        let profile = BriefProfile::parse(&json!({"name":"base_v1"})).unwrap();
        for (input, kind) in [
            ("NaN", "float"),
            ("10000000000000000000000000000000000000000", "int"),
        ] {
            let error = profile.validate_bytes(input.as_bytes()).unwrap_err();
            assert_eq!(error.kind, "TypeError");
            assert!(error.message.ends_with(&format!("mapping, not {kind}")));
        }
    }
    #[test]
    fn finite_configuration_and_input_bound() {
        for value in [
            json!({}),
            json!({"name":"unknown"}),
            json!({"name":"base_v1","extra":true}),
            json!({"name":"base_v1","input_limit_bytes":true}),
            json!({"name":"base_v1","input_limit_bytes":0}),
        ] {
            assert!(BriefProfile::parse(&value).is_err());
        }
        let profile =
            BriefProfile::parse(&json!({"name":"base_v1","input_limit_bytes":2})).unwrap();
        assert_eq!(
            profile.validate_bytes(b"{} ").unwrap_err().kind,
            "ValueError"
        );
        assert_eq!(
            profile.validate_bytes(b"{}").unwrap_err().kind,
            "ValidationError"
        );
        assert_eq!(
            profile.validate_bytes(&[0xff]).unwrap_err().kind,
            "UnicodeDecodeError"
        );
    }
    #[test]
    fn filesystem_errors_preserve_python_errno_and_filename() {
        let error = io_failure(
            std::io::Error::from_raw_os_error(2),
            Path::new("missing brief.json"),
        );
        assert_eq!(error.kind, "FileNotFoundError");
        assert_eq!(
            error.message,
            "[Errno 2] No such file or directory: 'missing brief.json'"
        );
    }
}
