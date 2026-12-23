//! Shared ADR-85 delegation decision. One function decides the mode for the hook, the direct gate
//! and the executor: the project's own value, else the account-wide file, else the default.
#![forbid(unsafe_code)]
use crate::plugin_pre_tool_entry::{read_harness_object, read_object_file};
use crate::project_policy::{Family, read_family};
use serde_json::{Map, Value};
use std::{
    env,
    path::{Path, PathBuf},
};

const LAUNCHER_DENIAL: &str = "[mir BLOCKED] delegation.claude_sub_agent_codex_launch=forbidden: Codex work is never started through a Claude sub-agent (agent codex:codex-rescue, command /codex:rescue). Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...\n";
const BLOCK: &str = "[mir BLOCKED] sub-agent-policy mode=force_codex: A Claude sub-agent is not a delegation backend. Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ... (with policy --model/--effort) or use 'python -m tools.mir_executor execute --dispatch --dispatch-brief <brief.json> --background' (codex app-server) for in-repo code/TDD/review writes. Raw codex exec is banned by ADR-69. To temporarily allow a Claude sub-agent set MIR_R3_FALLBACK=1.";
pub const MALFORMED: (u8, &str) = (
    2,
    "[PreToolUse BLOCK] Malformed PreToolUse payload for filter: .tool_name\n",
);
const ADVISORY: &str = "[mir ADVISORY] force_codex Agent/Task escape via MIR_R3_FALLBACK=1\n";
pub(crate) const PROJECT_FILE: &str = "harness/project-policy.json";
pub(crate) const DEFAULT_MODE: &str = "unrestricted";
const MODES: [&str; 6] = [
    "force_codex",
    "force_claude",
    "select",
    "per_project",
    "unrestricted",
    "user_command_priority",
];

/// What a PreToolUse process prints and returns for one event.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub status: u8,
    pub stdout: String,
    pub stderr: String,
}

impl From<(u8, &str)> for Answer {
    fn from((status, stderr): (u8, &str)) -> Self {
        Self {
            status,
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }
}

fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false))
}

// jq's object lookup accepts null, but errors on other non-object values.
fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => Some(map.get(key).unwrap_or(&Value::Null)),
        Value::Null => Some(&Value::Null),
        _ => None,
    }
}

// Bash command substitution removes NUL bytes and trailing newlines.
fn shell_output(value: &str) -> String {
    value.replace('\0', "").trim_end_matches('\n').to_owned()
}

pub fn is_delegation_tool(name: &str) -> bool {
    matches!(shell_output(name).as_str(), "Agent" | "Task")
}

/// The account-wide file below an account home; one change there reaches every project.
pub(crate) fn account_file_in(home: &Path) -> PathBuf {
    home.join(".mir")
        .join("model-routing")
        .join("sub-agent-policy.json")
}

/// The invoking account's file. Its home comes from the account, never from HOME: agent sessions
/// run with another one.
pub fn account_file() -> Option<PathBuf> {
    #[cfg(unix)]
    let home = crate::account_home::get();
    #[cfg(windows)]
    let home = env::var("USERPROFILE").ok().and_then(|profile| {
        crate::executor_policy::windows_account_home(&[("USERPROFILE".to_owned(), profile)].into())
            .ok()
    });
    home.as_deref().map(account_file_in)
}

/// The mode of one project, who set it, and what only the account can allow.
pub(crate) struct Delegation {
    pub(crate) mode: &'static str,
    /// The file that set the mode; `None` for the default.
    pub(crate) source: Option<String>,
    pub(crate) codex_launch_allowed: bool,
    /// `<file> (delegation): <reason>` for each layer that was skipped as invalid.
    pub(crate) warnings: Vec<String>,
}

/// An invalid layer blocks nothing: it is named in a warning and the next one decides. The account
/// file is read only when the project sets no mode, or for the `launcher` permission.
pub(crate) fn delegation(project: &Path, account: Option<&Path>, launcher: bool) -> Delegation {
    let mut warnings = Vec::new();
    let own = match read_harness_object(project, "project-policy.json") {
        Ok(bytes) => read_family(bytes.as_deref(), "delegation", &["mode"], |fields| {
            family_mode(&fields)
        }),
        Err(reason) => Family::Invalid(reason),
    };
    let mut decided = match own {
        Family::Valid(mode) => mode.map(|mode| (mode, PROJECT_FILE.to_owned())),
        Family::Absent => None,
        Family::Invalid(reason) => {
            warnings.push(format!("{PROJECT_FILE} (delegation): {reason}"));
            None
        }
    };
    let mut codex_launch_allowed = false;
    if decided.is_none() || launcher {
        let file = account.unwrap_or(Path::new("account file")).display();
        match account.map_or(Err("account home unavailable"), account_policy) {
            Ok((mode, allowed)) => {
                codex_launch_allowed = allowed;
                decided = decided.or_else(|| mode.map(|mode| (mode, file.to_string())));
            }
            Err(reason) => warnings.push(format!("{file} (delegation): {reason}")),
        }
    }
    let (mode, source) = decided.unzip();
    Delegation {
        mode: mode.unwrap_or(DEFAULT_MODE),
        source,
        codex_launch_allowed,
        warnings,
    }
}

fn known_mode(value: &Value) -> Result<&'static str, &'static str> {
    MODES
        .into_iter()
        .find(|mode| value.as_str() == Some(*mode))
        .ok_or("invalid mode")
}

/// The value rule of the project's `delegation` family, whose only key is `mode`.
pub(crate) fn family_mode(
    fields: &Map<String, Value>,
) -> Result<Option<&'static str>, &'static str> {
    fields.get("mode").map(known_mode).transpose()
}

/// The account file as one JSON object without a repeated key; `None` when there is no file.
pub(crate) fn account_document(file: &Path) -> Result<Option<Map<String, Value>>, &'static str> {
    let Some(bytes) = read_object_file(file)? else {
        return Ok(None);
    };
    let data = serde_json::from_slice(&bytes).map_err(|_| "invalid JSON object")?;
    if !has_unique_keys(&bytes).ok_or("invalid JSON object")? {
        return Err("duplicate key");
    }
    Ok(Some(data))
}

/// The mode and the launch permission of the account file: `delegation.mode`, else the older
/// top-level `mode`. An absent file sets neither.
fn account_policy(file: &Path) -> Result<(Option<&'static str>, bool), &'static str> {
    let Some(data) = account_document(file)? else {
        return Ok((None, false));
    };
    let delegation = data.get("delegation").unwrap_or(&Value::Null);
    if data.get("delegation").is_some() && !delegation.is_object() {
        return Err("delegation must be an object");
    }
    let mode = delegation
        .get("mode")
        .or_else(|| data.get("mode"))
        .map(|mode| match mode.as_str() {
            Some("obey_user") => Ok("user_command_priority"),
            _ => known_mode(mode),
        })
        .transpose()?;
    let allowed = delegation["claude_sub_agent_codex_launch"] == "allowed";
    Ok((mode, allowed))
}

fn has_unique_keys(bytes: &[u8]) -> Option<bool> {
    use crate::python_json::{self, Value};

    // Value has already validated strict JSON. Use the existing duplicate-aware
    // parser to detect decoded key collisions before trusting the serde map.
    let data = python_json::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    let mut pending = vec![&data];
    let mut unique = true;
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(fields) => {
                if fields.has_duplicate_keys() {
                    unique = false;
                    break;
                }
                pending.extend(fields.iter().map(|(_, value)| value));
            }
            Value::Array(values) => pending.extend(values),
            _ => {}
        }
    }
    python_json::discard(data);
    Some(unique)
}

/// An undecodable tool name leaves the caller's existing malformed-input path in charge.
/// `account` names the account-wide file; it is asked for only for a delegation tool.
pub fn decide(
    input: &[u8],
    project: &Path,
    account: impl FnOnce() -> Option<PathBuf>,
) -> Option<Answer> {
    let escape = env::var("MIR_R3_FALLBACK").as_deref() == Ok("1");
    answer(input, project, account, escape)
}

fn answer(
    input: &[u8],
    project: &Path,
    account: impl FnOnce() -> Option<PathBuf>,
    escape: bool,
) -> Option<Answer> {
    let mut names = Vec::new();
    let mut last_truthy = false;
    for data in serde_json::Deserializer::from_slice(input).into_iter::<Value>() {
        let data = data.ok()?;
        let name = field(&data, "tool_name")?;
        last_truthy = truthy(name);
        names.push(
            name.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| name.to_string()),
        );
    }
    if !last_truthy {
        return None;
    }
    if !is_delegation_tool(&names.join("\n")) {
        return Some(Answer::default());
    }
    // The reference's Python json.load requires one document, unlike jq's stream.
    let agent = serde_json::from_slice::<Value>(input)
        .ok()
        .and_then(|data| {
            data.pointer("/tool_input/subagent_type")
                .and_then(Value::as_str)
                .map(|agent| agent.trim().to_ascii_lowercase())
        });
    let launcher = agent
        .as_deref()
        .is_some_and(|agent| agent == "codex-rescue" || agent.ends_with(":codex-rescue"));
    let policy = delegation(project, account().as_deref(), launcher);
    let (status, message) = if launcher && !policy.codex_launch_allowed {
        (2, LAUNCHER_DENIAL.to_owned())
    } else if policy.mode != "force_codex" {
        (0, String::new())
    } else if escape {
        (0, ADVISORY.to_owned())
    } else {
        let source = policy.source.unwrap_or_default();
        let change = format!("The mode is set in {source} (delegation.mode); change it there.");
        (2, format!("{BLOCK} {change}\n"))
    };
    let mut answer = Answer::from((status, message.as_str()));
    if !policy.warnings.is_empty() {
        let warnings = policy.warnings.join("\n");
        if status == 0 {
            // The client shows stderr only for a refusal, and `systemMessage` for a pass.
            let warnings = Value::String(warnings);
            answer.stdout = format!("{{\"continue\": true, \"systemMessage\": {warnings}}}\n");
        } else {
            answer.stderr = format!("{warnings}\n{message}");
        }
    }
    Some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor_policy::load;
    use serde_json::json;
    use std::{collections::BTreeMap, fs};

    const ORDINARY: &str = "general-purpose";
    const LAUNCHER: &str = "codex:codex-rescue";
    // An account document that grants everything, so an invalid spelling of it must show.
    const ALLOWED: &str =
        r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}"#;

    /// A project whose old lock and old local file block every agent and allow the launcher, and
    /// an account home beside it.
    struct Fixture {
        _temp: tempfile::TempDir,
        project: PathBuf,
        home: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let fixture = Self {
                _temp: temp,
                project: root.join("project"),
                home: root.join("account"),
            };
            for dir in ["config", "harness"] {
                fs::create_dir_all(fixture.project.join(dir)).unwrap();
            }
            fs::create_dir_all(fixture.file().parent().unwrap()).unwrap();
            fixture.lock(Some("force_codex"));
            fs::write(
                fixture.project.join("config/sub-agent-policy.json"),
                ALLOWED.replace("select", "force_codex"),
            )
            .unwrap();
            fixture
        }

        fn file(&self) -> PathBuf {
            account_file_in(&self.home)
        }

        fn lock(&self, mode: Option<&str>) {
            let policy: Value = serde_json::from_str(ALLOWED).unwrap();
            let mut lock = json!({"policy": policy});
            lock["policy"]["delegation"]["mode"] = json!(mode);
            let path = self.project.join("config/model-routing.lock.json");
            put(&path, mode.map(|_| lock.to_string()).as_deref());
        }

        fn family(&self, family: Option<&str>) {
            let policy =
                family.map(|text| format!(r#"{{"schema_version":1,"delegation":{text}}}"#));
            put(&self.project.join(PROJECT_FILE), policy.as_deref());
        }

        fn account(&self, text: Option<&str>) {
            put(&self.file(), text);
        }

        fn mode(&self, mode: &str) {
            self.account(Some(&json!({"delegation": {"mode": mode}}).to_string()));
        }

        fn ask(&self, agent: &str) -> Answer {
            answer(&event(agent), &self.project, || Some(self.file()), false).unwrap()
        }
    }

    fn event(agent: &str) -> Vec<u8> {
        json!({"tool_name": "Agent", "tool_input": {"subagent_type": agent}})
            .to_string()
            .into_bytes()
    }

    fn put(path: &Path, text: Option<&str>) {
        match text {
            Some(text) => fs::write(path, text).unwrap(),
            None => {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// The pass that shows one line, as the client reads it.
    fn passes_with(line: &str) -> Answer {
        let line = Value::from(line);
        Answer {
            stdout: format!("{{\"continue\": true, \"systemMessage\": {line}}}\n"),
            ..Answer::default()
        }
    }

    fn refusal(message: &str) -> Answer {
        Answer::from((2, message))
    }

    fn assert_blocked_by(answer: &Answer, source: &str) {
        assert_eq!((answer.status, answer.stdout.as_str()), (2, ""));
        let change = format!(" The mode is set in {source} (delegation.mode); change it there.\n");
        assert!(answer.stderr.ends_with(&change), "{}", answer.stderr);
        assert!(!answer.stderr.contains("model-routing.lock.json"));
    }

    #[test]
    fn stale_lock_decides_nothing_and_one_account_change_reaches_the_project() {
        let fixture = Fixture::new();
        fixture.mode("unrestricted");
        assert_eq!(fixture.ask(ORDINARY), Answer::default());
        assert_eq!(fixture.ask(LAUNCHER), refusal(LAUNCHER_DENIAL));

        fixture.mode("force_codex");
        assert_blocked_by(&fixture.ask(ORDINARY), fixture.file().to_str().unwrap());
        assert_eq!(fixture.ask(LAUNCHER), refusal(LAUNCHER_DENIAL));
        let escaped = answer(
            &event(ORDINARY),
            &fixture.project,
            || Some(fixture.file()),
            true,
        );
        assert_eq!(escaped, Some(Answer::from((0, ADVISORY))));

        // Neither file: the default blocks no ordinary agent, whatever the lock says.
        fixture.account(None);
        assert_eq!(fixture.ask(ORDINARY), Answer::default());
        assert_eq!(fixture.ask(LAUNCHER), refusal(LAUNCHER_DENIAL));
    }

    #[test]
    fn project_mode_wins_over_the_account_mode() {
        let fixture = Fixture::new();
        fixture.mode("unrestricted");
        fixture.family(Some(r#"{"mode":"force_codex"}"#));
        assert_blocked_by(&fixture.ask(ORDINARY), PROJECT_FILE);

        fixture.mode("force_codex");
        fixture.family(Some(r#"{"mode":"unrestricted"}"#));
        assert_eq!(fixture.ask(ORDINARY), Answer::default());

        // A family without the key sets no mode.
        fixture.family(Some("{}"));
        assert_blocked_by(&fixture.ask(ORDINARY), fixture.file().to_str().unwrap());
    }

    #[test]
    fn only_the_account_allows_the_launcher() {
        let fixture = Fixture::new();
        fixture.family(Some(
            r#"{"mode":"select","claude_sub_agent_codex_launch":"allowed"}"#,
        ));
        let line = format!("{PROJECT_FILE} (delegation): unknown key");
        for account in [None, Some(r#"{"delegation":{"mode":"select"}}"#)] {
            fixture.account(account);
            let refused = format!("{line}\n{LAUNCHER_DENIAL}");
            assert_eq!(fixture.ask(LAUNCHER), refusal(&refused));
            assert_eq!(fixture.ask(ORDINARY), passes_with(&line));
        }

        // The account's permission holds beside a project's own mode, and the mode still blocks.
        fixture.account(Some(ALLOWED));
        fixture.family(Some(r#"{"mode":"per_project"}"#));
        assert_eq!(fixture.ask(LAUNCHER), Answer::default());
        fixture.family(Some(r#"{"mode":"force_codex"}"#));
        assert_blocked_by(&fixture.ask(LAUNCHER), PROJECT_FILE);
        fixture.family(None);
        for value in [
            json!("Allowed"),
            json!("forbidden"),
            json!(true),
            json!(null),
        ] {
            let mut data: Value = serde_json::from_str(ALLOWED).unwrap();
            data["delegation"]["claude_sub_agent_codex_launch"] = value;
            fixture.account(Some(&data.to_string()));
            assert_eq!(fixture.ask(LAUNCHER), refusal(LAUNCHER_DENIAL), "{data}");
        }
    }

    #[test]
    fn invalid_project_family_is_named_and_the_account_decides() {
        let fixture = Fixture::new();
        for (family, reason) in [
            (r#"{"mode":"later"}"#, "invalid mode"),
            (r#"{"mode":"obey_user"}"#, "invalid mode"),
            (r#"{"mode":null}"#, "invalid mode"),
            (r#"{"mode":"select","mode":"select"}"#, "duplicate key"),
            (r#"{"mode":"select","later":1}"#, "unknown key"),
            ("[]", "family values must be objects"),
            (
                r#"{"mode":"select"},"later":[]"#,
                "family values must be objects",
            ),
            ("{", "invalid JSON object"),
        ] {
            fixture.family(Some(family));
            let line = format!("{PROJECT_FILE} (delegation): {reason}");
            fixture.account(None);
            assert_eq!(fixture.ask(ORDINARY), passes_with(&line), "{family}");
            fixture.mode("force_codex");
            let blocked = fixture.ask(ORDINARY);
            assert_blocked_by(&blocked, fixture.file().to_str().unwrap());
            assert!(
                blocked
                    .stderr
                    .starts_with(&format!("{line}\n[mir BLOCKED]"))
            );
        }
    }

    // Each document would allow the launcher under a lenient reader.
    #[test]
    fn invalid_account_file_is_named_and_allows_nothing() {
        let fixture = Fixture::new();
        let file = fixture.file();
        let check = |reason: &str| {
            let line = format!("{} (delegation): {reason}", file.display());
            assert_eq!(fixture.ask(ORDINARY), passes_with(&line), "{reason}");
            let refused = format!("{line}\n{LAUNCHER_DENIAL}");
            assert_eq!(fixture.ask(LAUNCHER), refusal(&refused), "{reason}");
            // A project's own mode needs no account file, so an ordinary agent sees no line.
            fixture.family(Some(r#"{"mode":"select"}"#));
            assert_eq!(fixture.ask(ORDINARY), Answer::default(), "{reason}");
            fixture.family(None);
        };
        for (text, reason) in [
            (format!("{ALLOWED}{{"), "invalid JSON object"),
            (format!("{ALLOWED}{{}}"), "invalid JSON object"),
            (format!("[{ALLOWED}]"), "first non-space byte must be '{'"),
            (
                ALLOWED.replace("{\"mode\"", "{\"mode\":\"select\",\"mode\""),
                "duplicate key",
            ),
            (
                ALLOWED.replace("\"allowed\"", "\"allowed\",\"m\\u006fde\":\"select\""),
                "duplicate key",
            ),
            (
                ALLOWED.replacen('{', r#"{"later":[{"x":1,"x":2}],"#, 1),
                "duplicate key",
            ),
            (ALLOWED.replace("select", "later"), "invalid mode"),
            (ALLOWED.replace("\"select\"", "null"), "invalid mode"),
            (ALLOWED.replace("\"select\"", "false"), "invalid mode"),
            (
                r#"{"delegation":"allowed","mode":"select"}"#.into(),
                "delegation must be an object",
            ),
            (
                format!("{ALLOWED}{}", " ".repeat(65_537 - ALLOWED.len())),
                "file exceeds 65536 bytes",
            ),
        ] {
            fixture.account(Some(&text));
            check(reason);
        }
        fs::write(&file, [ALLOWED.as_bytes(), b"\xff"].concat()).unwrap();
        check("invalid JSON object");
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        check("file is not a regular file");
        fs::remove_dir(&file).unwrap();
        #[cfg(unix)]
        {
            let elsewhere = fixture.home.join("elsewhere.json");
            fs::write(&elsewhere, ALLOWED).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
            check("file is not a regular file");
            fs::remove_file(&file).unwrap();
        }

        // The largest valid file, the older top-level mode and its older spelling still count.
        let padded = format!("{ALLOWED}{}", " ".repeat(65_536 - ALLOWED.len()));
        for text in [
            padded.as_str(),
            r#"{"mode":"obey_user","delegation":{"claude_sub_agent_codex_launch":"allowed"}}"#,
        ] {
            fixture.account(Some(text));
            assert_eq!(fixture.ask(LAUNCHER), Answer::default());
        }
    }

    #[cfg(unix)]
    #[test]
    fn hook_reads_the_file_of_the_account_home() {
        use crate::plugin_pre_tool_entry::{delegation_decision, extract_tool_name};
        let fixture = Fixture::new();
        crate::account_home::FIXTURE_HOME.set(Some(fixture.home.clone()));
        let ask = || delegation_decision(&event(LAUNCHER), &fixture.project, extract_tool_name);
        fixture.account(Some(ALLOWED));
        assert_eq!(ask(), Some(Answer::default()));
        fixture.mode("select");
        assert_eq!(ask(), Some(refusal(LAUNCHER_DENIAL)));
        crate::account_home::FIXTURE_HOME.set(None);
    }

    #[test]
    fn unavailable_account_home_is_named_and_allows_nothing() {
        let fixture = Fixture::new();
        let line = "account file (delegation): account home unavailable";
        let ask = |agent| answer(&event(agent), &fixture.project, || None, false).unwrap();
        assert_eq!(ask(ORDINARY), passes_with(line));
        let refused = format!("{line}\n{LAUNCHER_DENIAL}");
        assert_eq!(ask(LAUNCHER), refusal(&refused));
    }

    #[test]
    fn hook_and_executor_agree_on_every_combination_of_layers() {
        let fixture = Fixture::new();
        // Each layer: absent, every value, and one invalid value. `None` as the mode: not set.
        let mut layers = vec![(None, None), (Some("later"), None)];
        layers.extend(MODES.map(|mode| (Some(mode), Some(mode))));
        for (own, own_mode) in &layers {
            fixture.family(own.map(|mode| json!({"mode": mode}).to_string()).as_deref());
            for (account, account_mode) in &layers {
                fixture.account(None);
                if let Some(mode) = account {
                    fixture.mode(mode);
                }
                for lock in [None, Some("force_codex"), Some("unrestricted")] {
                    fixture.lock(lock);
                    let label = format!("project={own:?} account={account:?} lock={lock:?}");
                    let expected = own_mode.or(*account_mode).unwrap_or("unrestricted");
                    let policy = load(&fixture.project, &fixture.home, &BTreeMap::new());
                    assert_eq!(policy.mode(), expected, "{label}");
                    let answer = fixture.ask(ORDINARY);
                    assert_eq!(answer.status == 2, expected == "force_codex", "{label}");
                    // Both name each invalid layer they had to skip.
                    let lines = [
                        (*own == Some("later")).then_some(PROJECT_FILE.to_owned()),
                        (own_mode.is_none() && *account == Some("later"))
                            .then(|| fixture.file().display().to_string()),
                    ];
                    for file in lines.into_iter().flatten() {
                        let line = format!("{file} (delegation): invalid mode");
                        let shown = format!("{}{}", answer.stdout, answer.stderr);
                        let shown = shown.replace("\\\\", "\\");
                        assert!(shown.contains(&line), "{label}: {shown}");
                        let warning = format!("[mir policy] {line}\n");
                        assert!(policy.warning.contains(&warning), "{label}");
                    }
                }
            }
        }
    }
}
