//! Independent read-only review evidence for an embedding finalizer.
use crate::{
    executor_dispatch::CodexAttempt,
    executor_dispatch_provider::{Error, Result, codex_attempt_with_teardown},
    executor_transport::CallOptions,
};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

pub const BASE_INSTRUCTIONS: &str = "Perform an independent review in a separate read-only Mir session. Read .mir-dispatch/brief.md and inspect the current git diff. Check correctness, scope, security, tests, and regressions. Return only strict JSON with keys verdict ('pass' or 'fail'), reason (string), and findings (array of strings).";
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewEvidence {
    pub passed: bool,
    pub reason: String,
    pub content: String,
    pub provider: String,
}
impl ReviewEvidence {
    pub fn to_value(&self) -> Value {
        json!({"passed":self.passed,"reason":self.reason,"content":self.content,"provider":self.provider})
    }
}

pub(crate) fn render_reviewer(evidence: &ReviewEvidence) -> std::result::Result<String, String> {
    crate::executor_ledger_json::render(
        r#"{"passed":null,"reason":null,"content":null,"provider":null}"#,
        &evidence.to_value(),
    )
}

#[derive(Debug)]
pub struct ReviewOutput {
    pub evidence: ReviewEvidence,
    pub attempt: CodexAttempt,
    pub metadata: Value,
}
/// The first whitespace-delimited diagnostic value wins, including an empty value.
pub fn diagnostic_token<'a>(payload: Option<&'a str>, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}=");
    payload
        .unwrap_or_default()
        .split_whitespace()
        .find_map(|token| token.strip_prefix(&prefix))
}
pub fn evidence(attempt: Option<&CodexAttempt>) -> ReviewEvidence {
    let mut result = ReviewEvidence {
        passed: false,
        reason: "reviewer-missing".into(),
        content: String::new(),
        provider: crate::executor_policy::Operation::Review.target().into(),
    };
    let Some(attempt) = attempt else {
        return result;
    };
    result.content = attempt.stdout.clone();
    if attempt.exit_code != 0 {
        result.reason = attempt
            .blocked_reason
            .clone()
            .unwrap_or_else(|| "reviewer-provider-failed".into());
        if result.content.is_empty() {
            result.content = attempt.stderr.clone();
        }
        return result;
    }
    result.reason = "reviewer-malformed".into();
    let Ok(Value::Object(payload)) = serde_json::from_str::<Value>(&attempt.stdout) else {
        return result;
    };
    if payload.len() != 3 {
        return result;
    }
    let (Some(Value::String(verdict)), Some(Value::String(reason)), Some(Value::Array(findings))) = (
        payload.get("verdict"),
        payload.get("reason"),
        payload.get("findings"),
    ) else {
        return result;
    };
    if !matches!(verdict.as_str(), "pass" | "fail") || !findings.iter().all(Value::is_string) {
        return result;
    }
    result.passed = verdict == "pass" && findings.is_empty();
    result.reason = if reason.is_empty() {
        if result.passed {
            "approved"
        } else {
            "reviewer-rejected"
        }
        .into()
    } else {
        reason.clone()
    };
    result
}
// Match json.dumps' default ensure_ascii=True, including UTF-16 surrogate pairs.
fn json_string(text: &str) -> String {
    let encoded = json!(text).to_string();
    let mut result = String::new();
    for c in encoded.chars() {
        if c.is_ascii() && c != '\u{7f}' {
            result.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                result.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    result
}
/// Explicit command and hook only; no executable discovery, target imports or CLI wiring.
pub fn review(
    command: Command,
    main_repo_root: &Path,
    cwd: &Path,
    changed_files: &[String],
    timeout: Option<Duration>,
    after_provider_call: &mut dyn FnMut(CodexAttempt, &Value) -> Result<CodexAttempt>,
) -> Result<ReviewOutput> {
    review_with_teardown(
        command,
        main_repo_root,
        cwd,
        changed_files,
        timeout,
        after_provider_call,
        &mut |_| {},
    )
}

pub fn review_with_teardown(
    command: Command,
    main_repo_root: &Path,
    cwd: &Path,
    changed_files: &[String],
    timeout: Option<Duration>,
    after_provider_call: &mut dyn FnMut(CodexAttempt, &Value) -> Result<CodexAttempt>,
    teardown: &mut dyn FnMut(bool),
) -> Result<ReviewOutput> {
    crate::executor_local::LocalConfig::load(main_repo_root)
        .map_err(Error::Local)?
        .validate_timeout(timeout.map(|value| json!(value.as_secs_f64())).as_ref())
        .map_err(Error::Local)?;
    let options = review_options(cwd, changed_files, timeout)?;
    let prompt_hash = crate::digest::sha256(options.prompt.as_bytes());
    let started = Instant::now();
    let mut attempt = codex_attempt_with_teardown(
        command,
        options,
        Duration::from_secs(15),
        Duration::from_secs(1),
        None,
        teardown,
    )?;
    label_provider_failure(&mut attempt);
    let tokens = attempt
        .tokens_used
        .iter()
        .cloned()
        .collect::<std::collections::BTreeMap<_, _>>();
    let metadata = json!({"prompt_sha256":prompt_hash,"model":attempt.model_id,"reasoning_effort":null,"tool_version":attempt.tool_version,"attempt":1,"elapsed_seconds":started.elapsed().as_secs_f64(),"token_usage":if tokens.is_empty(){Value::Null}else{json!(tokens)}});
    let attempt = after_provider_call(attempt, &metadata)?;
    Ok(ReviewOutput {
        evidence: evidence(Some(&attempt)),
        attempt,
        metadata,
    })
}

fn review_options(
    cwd: &Path,
    changed_files: &[String],
    timeout: Option<Duration>,
) -> Result<CallOptions> {
    let files = changed_files
        .iter()
        .map(|s| json_string(s))
        .collect::<Vec<_>>()
        .join(", ");
    let prompt = format!(
        "Review the completed delegated change. Read .mir-dispatch/brief.md and run read-only inspection commands as needed. Changed files: [{files}]"
    );
    let cwd = crate::supply::plain(cwd.to_path_buf());
    let cwd = cwd
        .to_str()
        .ok_or_else(|| Error::Output("review cwd is not UTF-8".into()))?;
    let mut options = CallOptions::new(&prompt, cwd);
    options.sandbox = "read-only".into();
    options.base_instructions = Some(BASE_INSTRUCTIONS.into());
    options.timeout = timeout;
    Ok(options)
}

/// Apply the same evidence contract to a review dispatched as the primary operation.
pub(crate) fn checked_attempt(mut attempt: CodexAttempt) -> CodexAttempt {
    label_provider_failure(&mut attempt);
    let verdict = evidence(Some(&attempt));
    if !verdict.passed {
        if attempt.exit_code == 0 {
            attempt.exit_code = 1;
        }
        attempt.retryable = false;
        attempt.blocked_reason = Some(verdict.reason);
    }
    attempt
}

fn label_provider_failure(attempt: &mut CodexAttempt) {
    if attempt.exit_code != 0 {
        attempt.blocked_reason = Some(
            if attempt.exit_code == 124 {
                "reviewer-timeout"
            } else {
                "reviewer-unavailable"
            }
            .into(),
        );
    }
}

#[cfg(unix)]
pub struct AccountReviewer<'a> {
    pub provider: &'a crate::account_executor::VerifiedCodex,
    pub session: &'a str,
    pub timeout: Option<Duration>,
}

#[cfg(unix)]
impl AccountReviewer<'_> {
    pub fn run(
        &self,
        root: &Path,
        cwd: &Path,
        held: &crate::executor_worktree::RecheckedWorktree,
        config: &crate::executor_local::LocalConfig,
        changed: &[String],
    ) -> std::result::Result<
        (
            ReviewEvidence,
            crate::executor_verifier::ProviderGroupConfirmed,
        ),
        crate::executor_dispatch_provider::AccountWorkerError,
    > {
        use crate::{
            account_executor::DispatchGateError,
            executor_dispatch_provider::{
                AccountWorkerError, account_codex_command, finish_codex_attempt,
            },
            executor_transport::account,
        };

        let local_refusal =
            |error| AccountWorkerError::Refused(DispatchGateError::Provider(Error::Local(error)));
        if config
            .native_policy()
            .map_err(local_refusal)?
            .and_then(|policy| policy.result_policy)
            .is_some_and(|policy| policy.covered_hooks().contains(&"after_provider_call"))
        {
            return Err(local_refusal(crate::executor_local::Error::Invalid(
                "account reviewer does not support the after_provider_call result policy".into(),
            )));
        }
        config
            .validate_timeout(
                self.timeout
                    .map(|value| json!(value.as_secs_f64()))
                    .as_ref(),
            )
            .map_err(local_refusal)?;
        let options = review_options(cwd, changed, self.timeout)
            .map_err(|error| AccountWorkerError::Refused(DispatchGateError::Provider(error)))?;
        let sinks = held
            .provider_sinks(root, cwd)
            .map_err(|_| AccountWorkerError::Refused(DispatchGateError::Scope))?;
        let command = account_codex_command(self.provider, &sinks, self.session)?;
        let started = Instant::now();
        let turn = account::run(
            command,
            options,
            Duration::from_secs(15),
            Duration::from_secs(1),
            &mut |_, _| Ok(()),
        )
        .map_err(AccountWorkerError::from)?;
        let mut attempt = match finish_codex_attempt(
            turn.result,
            turn.initialized,
            None,
            None,
            started,
            &mut None,
        ) {
            Ok(attempt) => attempt,
            Err(error) => return Err(AccountWorkerError::Output(error, turn.group)),
        };
        label_provider_failure(&mut attempt);
        Ok((evidence(Some(&attempt)), turn.group))
    }
}
