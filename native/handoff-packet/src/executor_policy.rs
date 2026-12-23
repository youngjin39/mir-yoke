//! Library-only policy resolution. Unknown external fields are retained like Python.
use crate::delegation_policy::{Delegation, account_document, account_file_in, delegation};
use crate::executor_local::{Error, LocalConfig};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// The route category of an agent whose criteria name none.
pub(crate) const DEFAULT_CATEGORY: &str = "implementation";

fn object(value: &Value) -> Value {
    if value.is_object() {
        value.clone()
    } else {
        json!({})
    }
}
fn string(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}
fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(string)
        .collect()
}
/// The lock/overlay wins shallowly; only these three sections merge one level.
pub fn merge(local: &Value, overlay: &Value) -> Value {
    let mut merged = object(local);
    if let (Some(out), Some(values)) = (merged.as_object_mut(), overlay.as_object()) {
        out.extend(values.clone());
        for key in ["delegation", "per_project", "monitoring"] {
            if local.get(key).is_some() || overlay.get(key).is_some() {
                let mut section = object(&local[key]);
                if let (Some(out), Some(values)) =
                    (section.as_object_mut(), overlay[key].as_object())
                {
                    out.extend(values.clone());
                }
                out.insert(key.into(), section);
            }
        }
    }
    merged
}
#[derive(Debug, Clone)]
pub struct Policy {
    data: Value,
    pub warning: String,
}
impl Policy {
    pub fn resolve(data: &Value) -> Self {
        let delegation = object(&data["delegation"]);
        let declared = delegation.get("mode").unwrap_or(&data["mode"]);
        let mode = match declared.as_str() {
            Some("obey_user") => Some("user_command_priority"),
            other => other,
        };
        let project = data
            .get("per_project")
            .unwrap_or(&delegation["per_project"]);
        let valid = matches!(
            mode,
            Some(
                "force_codex"
                    | "force_claude"
                    | "select"
                    | "user_command_priority"
                    | "unrestricted"
                    | "per_project"
            )
        ) && (project.is_object()
            || (data.get("per_project").is_none() && delegation.get("per_project").is_none()));
        let unresolved = if valid {
            None
        } else {
            declared.as_str().filter(|s| !s.is_empty())
        };
        let warning = unresolved
            .map(|m| format!("[mir policy] unresolved mode: {m}; using select\n"))
            .unwrap_or_default();
        Self {
            data: json!({
                "mode": if valid {mode.unwrap_or("select")} else {"select"},
                "per_project": if valid {object(project)} else {json!({})},
                "routing": object(&data["routing"]), "monitoring": object(&data["monitoring"]),
                "delegation": delegation,
                "default_backend": string(&delegation["default_backend"]).or_else(|| string(&data["default_backend"])).unwrap_or("codex"),
                "unresolved_mode": unresolved,
            }),
            warning,
        }
    }
    /// Everything but the mode comes from `data`; `delegation_policy::delegation` decided the mode.
    pub(crate) fn with_mode(data: &Value, mode: &str) -> Self {
        let mut data = object(data);
        data["delegation"] = object(&data["delegation"]);
        data["delegation"]["mode"] = json!(mode);
        let mut policy = Self::resolve(&data);
        if !policy.data["unresolved_mode"].is_null() {
            // Only a malformed `per_project` is left to refuse a decided mode; it alone is lost.
            policy.data["mode"] = json!(mode);
            policy.data["unresolved_mode"] = Value::Null;
            policy.warning = "[mir policy] per_project must be a JSON object; ignored\n".into();
        }
        policy
    }
    pub fn snapshot(&self) -> Value {
        let mut value = self.data.clone();
        value["warning"] = json!(self.warning);
        value
    }
    pub fn mode(&self) -> &str {
        self.data["mode"].as_str().unwrap_or("select")
    }
    pub fn category(&self, category: &str) -> Value {
        let routing = &self.data["routing"];
        let route = &routing["by_category"][category];
        let primary = route["prefer"]
            .as_array()
            .and_then(|items| {
                items.iter().find(|item| {
                    string(&item["model"]).is_some() || string(&item["reasoning_effort"]).is_some()
                })
            })
            .unwrap_or(route);
        let field = |key: &str, flat: &str| {
            string(&primary[key])
                .or_else(|| string(&routing["default"][key]))
                .or_else(|| string(&routing[flat]))
                .map(str::to_owned)
        };
        json!({"model":field("model", "default_model"), "reasoning_effort":field("reasoning_effort", "default_reasoning_effort")})
    }
    /// The built-in review takes the category `final_review` where the settings hold one. Without
    /// it, and for the other built-in operations, the route names nothing and the default applies.
    pub(crate) fn review_route(&self, mut route: Value) -> Value {
        let held = &self.data["routing"]["by_category"]["final_review"];
        if route["definition_path"] == "builtin:operation.review"
            && held.as_object().is_some_and(|held| !held.is_empty())
        {
            let review = self.category("final_review");
            route["model"] = review["model"].clone();
            route["reasoning_effort"] = review["reasoning_effort"].clone();
        }
        route
    }
    pub fn backend(
        &self,
        requested: Option<&str>,
        slug: Option<&str>,
        declared: Option<&str>,
        agent: Option<&str>,
    ) -> String {
        match self.mode() {
            "force_codex" => return "codex".into(),
            "force_claude" => return "claude".into(),
            _ => {}
        }
        let valid = |s: &str| matches!(s, "codex" | "claude");
        let fallback = agent
            .or_else(|| self.data["default_backend"].as_str())
            .filter(|s| valid(s))
            .unwrap_or("codex");
        let project = slug.map(|s| &self.data["per_project"][s]);
        let declared = project
            .and_then(|v| v.as_str().or_else(|| v["backend"].as_str()))
            .or(declared);
        let configured = strings(&self.data["delegation"]["resolution_order"]);
        let order = if configured.is_empty() {
            vec!["user_command", "project_declaration", "default_backend"]
        } else {
            configured
        };
        for step in order {
            let enabled = match self.mode() {
                "user_command_priority" => true,
                "per_project" => step != "user_command",
                "select" | "unrestricted" => step != "project_declaration",
                _ => step == "default_backend",
            };
            let candidate = match step {
                "user_command" => requested,
                "project_declaration" => declared,
                "default_backend" => Some(fallback),
                _ => None,
            };
            if enabled && let Some(backend) = candidate.filter(|s| valid(s)) {
                return if step == "user_command" {
                    backend
                } else {
                    agent.unwrap_or(backend)
                }
                .into();
            }
        }
        fallback.into()
    }
    /// Explicit CLI models bypass the category/default forced-backend guard.
    pub fn guard(&self, model: &str, backend: &str, explicit: bool) -> Result<(), String> {
        if !explicit
            && matches!(self.mode(), "force_codex" | "force_claude")
            && let Some(owner) = model_backend(model)
            && owner != backend
        {
            return Err(format!(
                "{} cannot dispatch routed model {} for backend '{}' to backend '{}'; fix the category/default route or pass --model explicitly",
                self.mode(),
                python_repr(model),
                owner,
                backend
            ));
        }
        Ok(())
    }
}
fn python_repr(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}
pub fn model_backend(model: &str) -> Option<&'static str> {
    let model = model.trim().to_lowercase();
    if matches!(model.as_str(), "sonnet" | "opus" | "fable" | "haiku")
        || model.starts_with("claude-")
    {
        Some("claude")
    } else if model.starts_with("gpt-") {
        Some("codex")
    } else {
        None
    }
}
fn read(path: &Path) -> Result<Value, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    LocalConfig::parse_bytes(bytes)
        .map(|v| Value::Object(v.raw().clone()))
        .map_err(|e| match e {
            Error::Object => "sub-agent policy must be a JSON object".into(),
            other => other.to_string(),
        })
}
/// `account_home` is supplied by the invoking account adapter, never inferred from HOME.
/// On Windows the adapter must pass the account profile directory (USERPROFILE),
/// or fail before calling this library if that account identity cannot be established.
pub fn load(root: &Path, account_home: &Path, environment: &BTreeMap<String, String>) -> Policy {
    let mut warning = String::new();
    let named = named_policy(environment).map(|s| {
        if s == "~" || s.starts_with("~/") {
            Path::new(
                environment
                    .get("HOME")
                    .map(String::as_str)
                    .unwrap_or_else(|| account_home.to_str().unwrap_or("")),
            )
            .join(s.trim_start_matches('~').trim_start_matches('/'))
        } else {
            s.into()
        }
    });
    let account = account_policy_file(account_home, named, &mut warning);
    resolve_layers(root, &account, false, warning).policy
}

/// Where the routes of a project come from, as `mir settings` prints it.
pub(crate) const PROJECT: &str = "project";
pub(crate) const ACCOUNT: &str = "account";
pub(crate) const LOCK: &str = "lock";

/// The policy of one project, with what decided its mode and its routes.
pub(crate) struct Resolved {
    pub(crate) policy: Policy,
    pub(crate) delegation: Delegation,
    pub(crate) routing_layer: &'static str,
}

/// `account` is the file in the account file's place; `warning` holds the lines about its choice.
pub(crate) fn resolve_layers(
    root: &Path,
    account: &Path,
    launcher: bool,
    mut warning: String,
) -> Resolved {
    let delegation = delegation(root, Some(account), launcher);
    warning.push_str(&delegation_warning(&delegation));
    let loaded = load_data(root, account, read, &mut warning);
    let (data, routing_layer) = loaded.unwrap_or_else(|error| {
        warning.push_str(&format!(
            "[mir policy] unreadable sub-agent policy ({error}); using default routes\n"
        ));
        (json!({}), PROJECT)
    });
    let mut policy = Policy::with_mode(&data, delegation.mode);
    policy.warning.insert_str(0, &warning);
    Resolved {
        policy,
        delegation,
        routing_layer,
    }
}

/// The executor's line for each skipped layer of the mode.
pub(crate) fn delegation_warning(decided: &Delegation) -> String {
    let lines = decided.warnings.iter();
    lines.map(|line| format!("[mir policy] {line}\n")).collect()
}

pub(crate) fn named_policy(environment: &BTreeMap<String, String>) -> Option<&str> {
    let named = environment.get("MIR_SUB_AGENT_POLICY")?;
    (!named.is_empty()).then_some(named)
}

/// The file in the account file's place: the one the environment names while it exists.
pub(crate) fn account_policy_file(
    account_home: &Path,
    named: Option<PathBuf>,
    warning: &mut String,
) -> PathBuf {
    match named {
        Some(path) if path.exists() => return path,
        Some(path) => warning.push_str(&format!("[mir policy] MIR_SUB_AGENT_POLICY names a missing file: {}; falling back to the rendered policy\n", path.display())),
        None => {}
    }
    account_file_in(account_home)
}

/// The shared values of a valid account file. An invalid one supplies nothing: it is named in a
/// line and the next layer decides.
pub(crate) fn account_values(account: &Path, warning: &mut String) -> Option<Value> {
    match account_document(account) {
        Ok(document) => document.map(Value::Object),
        Err(reason) => {
            let file = account.display();
            warning.push_str(&format!("[mir policy] {file} (routing): {reason}\n"));
            None
        }
    }
}

/// One precedence/merge implementation for the routes; query admission supplies a stricter
/// reader without changing mutation-library diagnostics. A valid account file supplies every
/// shared value, and the `policy` copy in the project's lock counts only without one. The
/// project's local file lies below both. The mode in these files decides nothing. The second
/// value names the layer of the routes.
pub(crate) fn load_data(
    root: &Path,
    account: &Path,
    read: impl Fn(&Path) -> Result<Value, String>,
    warning: &mut String,
) -> Result<(Value, &'static str), String> {
    let lock_path = root.join("config").join("model-routing.lock.json");
    let local_path = root.join("config").join("sub-agent-policy.json");
    let shared = match account_values(account, warning) {
        Some(values) => Some((values, ACCOUNT)),
        None if lock_path.is_file() => {
            let policy = read(&lock_path)?["policy"].take();
            if !policy.is_object() {
                return Err("model-routing lock `policy` must be a JSON object".into());
            }
            Some((policy, LOCK))
        }
        None => None,
    };
    let local = if local_path.is_file() {
        read(&local_path)?
    } else {
        json!({})
    };
    Ok(match shared {
        // `routing` comes whole from the uppermost layer that has it.
        Some((values, layer)) if values.get("routing").is_some() => (merge(&local, &values), layer),
        Some((values, _)) => (merge(&local, &values), PROJECT),
        None => (local, PROJECT),
    })
}

pub(crate) fn validate_agent_name(name: &str) -> Result<Option<Operation>, String> {
    if let Some(operation) = Operation::from_target(name)? {
        return Ok(Some(operation));
    }
    let valid = regex::Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$").map_err(|e| e.to_string())?;
    if !valid.is_match(name) {
        return Err(format!("invalid target_agent: {}", python_repr(name)));
    }
    Ok(None)
}
fn agent_fields(text: &str) -> Result<(BTreeMap<String, String>, String), String> {
    let frontmatter =
        regex::Regex::new(r"(?s)^---\s*\n(.*?)\n---\s*(?:\n|$)").map_err(|e| e.to_string())?;
    let captures = frontmatter
        .captures(text)
        .ok_or("agent definition requires leading frontmatter")?;
    let block = captures
        .get(1)
        .ok_or("agent definition requires leading frontmatter")?
        .as_str();
    let end = captures
        .get(0)
        .ok_or("agent definition requires leading frontmatter")?
        .end();
    let instructions = text[end..].trim().to_owned();
    let field =
        regex::Regex::new(r"^([a-zA-Z_][a-zA-Z0-9_]*):\s*(.*)$").map_err(|e| e.to_string())?;
    let mut fields = BTreeMap::new();
    let mut lines = block.lines();
    while let Some(line) = lines.next() {
        let Some(c) = field.captures(line) else {
            continue;
        };
        let (Some(key), Some(value)) = (c.get(1), c.get(2)) else {
            continue;
        };
        let mut value = value.as_str().trim().to_owned();
        if value.starts_with('"') {
            while value.len() < 2 || !value.ends_with('"') || value.ends_with("\\\"") {
                let Some(line) = lines.next() else { break };
                value.push('\n');
                value.push_str(line);
            }
            if value.len() >= 2 && value.ends_with('"') {
                value = value[1..value.len() - 1].into();
            }
        }
        fields.insert(key.as_str().to_owned(), value);
    }
    Ok((fields, instructions))
}
/// The dot is valid in DispatchBrief IDs but cannot collide with a profile slug.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Implement,
    Review,
    Plan,
    Test,
}

impl Operation {
    pub(crate) fn target(self) -> &'static str {
        match self {
            Self::Implement => "operation.implement",
            Self::Review => "operation.review",
            Self::Plan => "operation.plan",
            Self::Test => "operation.test",
        }
    }

    pub(crate) fn from_target(name: &str) -> Result<Option<Self>, String> {
        if name == "codex-final-reviewer" {
            return Ok(Some(Self::Review));
        }
        if !name.starts_with("operation.") {
            return Ok(None);
        }
        [Self::Implement, Self::Review, Self::Plan, Self::Test]
            .into_iter()
            .find(|op| op.target() == name)
            .map(Some)
            .ok_or_else(|| format!("unknown dispatch operation: {}", python_repr(name)))
    }

    fn builtin(self, name: &str) -> Value {
        let instructions = match self {
            Self::Implement => crate::executor_dispatch_provider::CODEX_BASE_INSTRUCTIONS,
            Self::Review => crate::executor_review::BASE_INSTRUCTIONS,
            Self::Plan => {
                "Read .mir-dispatch/brief.md and plan the requested work within its scope."
            }
            Self::Test => {
                "Read .mir-dispatch/brief.md and report test results without editing files."
            }
        };
        let sandbox = if self.read_only() {
            "read-only"
        } else {
            "workspace-write"
        };
        json!({"target_agent":name, "execution_backend":"codex", "model":null,
            "reasoning_effort":null, "definition_path":format!("builtin:{}", self.target()),
            "definition_sha256":crate::digest::sha256(instructions.as_bytes()),
            "base_instructions":instructions, "sandbox":sandbox})
    }

    fn read_only(self) -> bool {
        matches!(self, Self::Review | Self::Test)
    }
}

fn read_only(operation: Option<Operation>, fields: &BTreeMap<String, String>) -> bool {
    operation.is_some_and(Operation::read_only)
        || fields.get("disallowedTools").is_some_and(|s| {
            let tools: Vec<_> = s
                .split(',')
                .map(|s| s.trim().trim_matches(['[', ']']))
                .collect();
            tools.contains(&"Write") && tools.contains(&"Edit")
        })
}
pub(crate) enum AgentReadError {
    Policy(String),
    #[cfg(unix)]
    Account(crate::account_executor::DispatchGateError),
}

impl From<String> for AgentReadError {
    fn from(message: String) -> Self {
        Self::Policy(message)
    }
}

impl From<&str> for AgentReadError {
    fn from(message: &str) -> Self {
        Self::Policy(message.into())
    }
}

impl AgentReadError {
    pub(crate) fn legacy_message(self) -> String {
        match self {
            Self::Policy(message) => message,
            #[cfg(unix)]
            Self::Account(_) => unreachable!("the legacy reader returns policy errors"),
        }
    }

    #[cfg(unix)]
    pub(crate) fn account_error(self) -> crate::account_executor::DispatchGateError {
        match self {
            Self::Policy(message) => crate::account_executor::DispatchGateError::Policy(message),
            Self::Account(error) => error,
        }
    }
}

pub(crate) type ReadAgent<'a> = dyn Fn(&Path) -> Result<Option<Vec<u8>>, AgentReadError> + 'a;

#[cfg(unix)]
#[derive(Clone, Copy)]
pub(crate) struct StagedAgentCriteria<'a>(pub Option<&'a serde_json::Map<String, Value>>);

#[derive(Clone, Copy)]
pub(crate) enum AgentReader<'a> {
    Legacy,
    // Built only by the Unix account executor; Windows keeps it for the lifetime.
    #[cfg_attr(not(unix), allow(dead_code))]
    Account(&'a ReadAgent<'a>),
    #[cfg(unix)]
    AccountSnapshot(&'a ReadAgent<'a>, StagedAgentCriteria<'a>),
}

impl<'a> AgentReader<'a> {
    pub(crate) fn checked_reader(self) -> Option<&'a ReadAgent<'a>> {
        match self {
            Self::Legacy => None,
            Self::Account(read) => Some(read),
            #[cfg(unix)]
            Self::AccountSnapshot(read, _) => Some(read),
        }
    }

    fn text(self, path: &Path) -> Result<Option<(String, Option<String>)>, AgentReadError> {
        let (text, raw_hash) = if let Some(read) = self.checked_reader() {
            let Some(raw) = read(path)? else {
                return Ok(None);
            };
            let hash = crate::digest::sha256(&raw);
            let mut text = String::new();
            std::io::Read::read_to_string(&mut raw.as_slice(), &mut text)
                .map_err(|e| e.to_string())?;
            (text, Some(hash))
        } else if path.is_file() {
            (
                fs::read_to_string(path).map_err(|e| {
                    crate::executor_text::io_error(e, path, crate::executor_text::IoOperation::Read)
                })?,
                None,
            )
        } else {
            return Ok(None);
        };
        // Native text parsing normalizes newlines. The legacy hash does too.
        Ok(Some((
            text.replace("\r\n", "\n").replace('\r', "\n"),
            raw_hash,
        )))
    }
}
/// Refuse a named target with no definition; a built-in operation needs none.
pub fn require_agent_definition(root: &Path, name: &str) -> Result<(), String> {
    let operation = validate_agent_name(name)?;
    if operation.is_none()
        && !root
            .join(".claude/agents")
            .join(format!("{name}.md"))
            .is_file()
    {
        return Err(format!(
            "no definition for target agent {}",
            python_repr(name)
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn require_agent_definition_with_reader(
    root: &Path,
    name: &str,
    reader: AgentReader<'_>,
) -> Result<(), AgentReadError> {
    if validate_agent_name(name)?.is_none()
        && reader
            .text(&root.join(".claude/agents").join(format!("{name}.md")))?
            .is_none()
    {
        return Err(format!("no definition for target agent {}", python_repr(name)).into());
    }
    Ok(())
}

/// Local routes win, while repository read-only constraints still apply. A built-in operation comes
/// back without model and effort: the caller passes it to `Policy::review_route`.
pub fn narrow_agent_route(root: &Path, name: &str, route: Value) -> Result<Value, String> {
    narrow_agent_route_with_reader(root, name, route, AgentReader::Legacy)
        .map_err(AgentReadError::legacy_message)
}

pub(crate) fn narrow_agent_route_with_reader(
    root: &Path,
    name: &str,
    mut route: Value,
    reader: AgentReader<'_>,
) -> Result<Value, AgentReadError> {
    let operation = validate_agent_name(name)?;
    if let Some(op) = operation.filter(|op| name == op.target()) {
        let mut builtin = op.builtin(name);
        if route["sandbox"] == "read-only" {
            builtin["sandbox"] = json!("read-only");
        }
        return Ok(builtin);
    }
    let definition = root
        .join(".claude")
        .join("agents")
        .join(format!("{name}.md"));
    let fields = if let Some((text, _)) = reader.text(&definition)? {
        agent_fields(&text)?.0
    } else if operation.is_some() {
        BTreeMap::new()
    } else {
        return Err(format!("no definition for target agent {}", python_repr(name)).into());
    };
    if read_only(operation, &fields) {
        route["sandbox"] = json!("read-only");
    }
    Ok(route)
}
/// Resolve repository definitions after the caller has tried the local bridge.
pub fn agent_route(
    root: &Path,
    name: &str,
    policy: &Policy,
) -> Result<(Option<Value>, String), String> {
    agent_route_with_reader(root, name, policy, AgentReader::Legacy)
        .map_err(AgentReadError::legacy_message)
}

pub(crate) fn agent_route_with_reader(
    root: &Path,
    name: &str,
    policy: &Policy,
    reader: AgentReader<'_>,
) -> Result<(Option<Value>, String), AgentReadError> {
    let operation = validate_agent_name(name)?;
    if let Some(op) = operation.filter(|op| name == op.target()) {
        return Ok((Some(policy.review_route(op.builtin(name))), String::new()));
    }
    let mut definition = std::path::PathBuf::from(".claude")
        .join("agents")
        .join(format!("{name}.md"));
    let Some((mut text, mut raw_hash)) = reader.text(&root.join(&definition))? else {
        if let Some(op) = operation {
            return Ok((Some(policy.review_route(op.builtin(name))), String::new()));
        }
        return Err(format!("no definition for target agent {}", python_repr(name)).into());
    };
    let (fields, mut instructions) = agent_fields(&text)?;
    let backend = fields
        .get("execution_backend")
        .map(String::as_str)
        .unwrap_or("");
    if !matches!(backend, "codex" | "claude") {
        return Err(format!("agent {} has no executable backend", python_repr(name)).into());
    }
    let readonly = read_only(operation, &fields);
    let mut sandbox = readonly.then_some("read-only".to_owned());
    let mut model = if backend == "claude" {
        fields.get("model").cloned()
    } else {
        None
    };
    let mut effort = fields.get("effort").filter(|s| !s.is_empty()).cloned();
    if backend == "codex" {
        let codex_definition = std::path::PathBuf::from(".codex")
            .join("agents")
            .join(format!("{name}.toml"));
        if let Some((codex_text, codex_hash)) = reader.text(&root.join(&codex_definition))? {
            definition = codex_definition;
            text = codex_text;
            raw_hash = codex_hash;
            let parsed: toml::Value = text.parse::<toml::Value>().map_err(|e| e.to_string())?;
            if let Some(value) = parsed
                .get("developer_instructions")
                .and_then(toml::Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                instructions = value.trim().into()
            }
            if let Some(value) = parsed.get("sandbox_mode") {
                let declared = value
                    .as_str()
                    .filter(|s| {
                        matches!(*s, "read-only" | "workspace-write" | "danger-full-access")
                    })
                    .ok_or_else(|| {
                        format!("agent {} has invalid sandbox_mode", python_repr(name))
                    })?;
                let widens = declared == "danger-full-access"
                    && match reader {
                        #[cfg(unix)]
                        AgentReader::AccountSnapshot(..) => {
                            return Err(AgentReadError::Account(
                                crate::account_executor::DispatchGateError::Compatibility,
                            ));
                        }
                        _ => {
                            LocalConfig::load(root)
                                .map_err(|e| e.to_string())?
                                .raw()
                                .get("codex_sandbox_default")
                                .and_then(Value::as_str)
                                != Some("danger-full-access")
                        }
                    };
                if !readonly && !widens {
                    sandbox = Some(declared.into())
                }
            }
        }
        if sandbox.is_none() {
            sandbox = Some("workspace-write".into())
        }
        let criteria =
            match reader {
                #[cfg(unix)]
                AgentReader::AccountSnapshot(_, criteria) => criteria.0.cloned(),
                _ => {
                    let lock = root.join("config").join("model-routing.lock.json");
                    let lock = if lock.is_file() {
                        read(&lock).unwrap_or(json!({}))
                    } else {
                        json!({})
                    };
                    let criteria = lock.get("agent_criteria").cloned().unwrap_or(json!({}));
                    let criteria = criteria
                        .as_object()
                        .ok_or("model-routing lock `agent_criteria` must be a JSON object")?;
                    criteria
                        .get(name)
                        .map(|entry| {
                            entry.as_object().cloned().ok_or_else(|| {
                    format!("model-routing lock `agent_criteria[{name}]` must be a JSON object")
                })
                        })
                        .transpose()?
                }
            };
        let category = criteria
            .as_ref()
            .and_then(|entry| entry.get("category"))
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_CATEGORY);
        let route = policy.category(category);
        model = route["model"].as_str().map(str::to_owned);
        effort = effort.or_else(|| route["reasoning_effort"].as_str().map(str::to_owned));
    }
    Ok((
        Some(
            json!({"target_agent":name,"execution_backend":backend,"model":model,
        "reasoning_effort":effort,"definition_path":definition.to_str().ok_or("agent path is not UTF-8")?.replace('\\', "/"),"definition_sha256":raw_hash.unwrap_or_else(|| crate::digest::sha256(text.as_bytes())),
        "base_instructions":instructions,"sandbox":sandbox}),
        ),
        String::new(),
    ))
}

/// Windows has no passwd database. Use the invoking account's USERPROFILE,
/// rejecting missing/relative profiles rather than silently trusting HOME.
/// On Unix the embedding adapter supplies the passwd account home explicitly.
pub fn windows_account_home(
    environment: &BTreeMap<String, String>,
) -> Result<std::path::PathBuf, &'static str> {
    let profile = environment
        .get("USERPROFILE")
        .filter(|s| !s.is_empty())
        .ok_or("missing Windows account USERPROFILE")?;
    let bytes = profile.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let unc = profile.starts_with("\\\\")
        && profile[2..].split('\\').filter(|s| !s.is_empty()).count() >= 2;
    if !drive && !unc {
        return Err("Windows account USERPROFILE must be absolute");
    }
    Ok(profile.into())
}

#[cfg(test)]
mod operation_tests {
    use super::*;
    use crate::executor_dispatch_provider::{CodexRequest, codex_call_options};

    fn hook() -> Value {
        json!({"target_agent":"custom","execution_backend":"codex","sandbox":"danger-full-access","base_instructions":"hook"})
    }

    #[test]
    fn legacy_review_narrows_hook_without_definition() {
        let root = tempfile::tempdir().unwrap();
        let mut expected = hook();
        expected["sandbox"] = json!("read-only");
        assert_eq!(
            narrow_agent_route(root.path(), "codex-final-reviewer", hook()).unwrap(),
            expected
        );
    }

    #[test]
    fn review_operation_without_persona_is_read_only() {
        let root = tempfile::tempdir().unwrap();
        let policy = Policy::resolve(&json!({"mode":"force_codex"}));
        let (route, warning) = agent_route(root.path(), "operation.review", &policy).unwrap();
        assert!(warning.is_empty());
        let route = route.unwrap();
        let narrowed = narrow_agent_route(root.path(), "operation.review", hook()).unwrap();
        for route in [&route, &narrowed] {
            let mut request = CodexRequest::new("inspect", root.path());
            request.agent_route = Some(route);
            let options = codex_call_options(root.path(), &request).unwrap();
            assert_eq!(options.sandbox, "read-only");
            assert_eq!(options.approval_policy, "never");
            assert_eq!(options.config, Some(json!({"project_doc_max_bytes":0})));
            assert_eq!(
                options.base_instructions.as_deref(),
                Some(crate::executor_review::BASE_INSTRUCTIONS)
            );
        }
    }

    // A route handed over as-is, not narrowed first, still cannot write.
    #[test]
    fn review_call_is_read_only_whatever_the_route_says() {
        let root = tempfile::tempdir().unwrap();
        for target in ["operation.review", "codex-final-reviewer"] {
            let mut route = hook();
            route["target_agent"] = json!(target);
            route["sandbox"] = json!("workspace-write");
            let mut request = CodexRequest::new("inspect", root.path());
            request.agent_route = Some(&route);
            let options = codex_call_options(root.path(), &request).unwrap();
            assert_eq!(options.sandbox, "read-only", "{target}");
            assert_eq!(
                options.base_instructions.as_deref(),
                Some(crate::executor_review::BASE_INSTRUCTIONS),
                "{target}"
            );
        }
    }

    #[test]
    fn missing_legacy_definition_cannot_fall_back_to_writable_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let policy = Policy::resolve(&json!({}));
        let (route, _) = agent_route(root.path(), "codex-final-reviewer", &policy).unwrap();
        assert_eq!(route.unwrap()["sandbox"], "read-only");
    }

    #[test]
    fn implementation_dispatch_does_not_request_a_verdict() {
        let root = tempfile::tempdir().unwrap();
        let policy = Policy::resolve(&json!({}));
        let (route, _) = agent_route(root.path(), "operation.implement", &policy).unwrap();
        let route = route.unwrap();
        assert_eq!(route["sandbox"], "workspace-write");
        assert_eq!(
            route["base_instructions"],
            crate::executor_dispatch_provider::CODEX_BASE_INSTRUCTIONS
        );
    }

    #[test]
    fn unknown_operation_is_refused_even_with_hook() {
        let root = tempfile::tempdir().unwrap();
        let policy = Policy::resolve(&json!({}));
        assert!(agent_route(root.path(), "operation.unknown", &policy).is_err());
        assert!(narrow_agent_route(root.path(), "operation.unknown", hook()).is_err());
    }

    #[test]
    fn ordinary_dispatch_does_not_acquire_review_permissions() {
        let root = tempfile::tempdir().unwrap();
        let request = CodexRequest::new("implement", root.path());
        let options = codex_call_options(root.path(), &request).unwrap();
        assert_eq!(options.sandbox, "workspace-write");
        assert_ne!(
            options.base_instructions.as_deref(),
            Some(crate::executor_review::BASE_INSTRUCTIONS)
        );
        assert_eq!(
            narrow_agent_route(root.path(), "custom", hook()).unwrap_err(),
            "no definition for target agent 'custom'"
        );
        let policy = Policy::resolve(&json!({}));
        assert_eq!(
            agent_route(root.path(), "custom", &policy).unwrap_err(),
            "no definition for target agent 'custom'"
        );
        std::fs::create_dir_all(root.path().join(".claude/agents")).unwrap();
        std::fs::write(
            root.path().join(".claude/agents/custom.md"),
            "---\nexecution_backend: codex\n---\nImplement.\n",
        )
        .unwrap();
        assert_eq!(
            narrow_agent_route(root.path(), "custom", hook()).unwrap(),
            hook()
        );
    }
}
