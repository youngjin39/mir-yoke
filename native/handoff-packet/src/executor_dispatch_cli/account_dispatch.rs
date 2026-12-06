use super::*;
use crate::{
    account_executor::{DispatchGateError, Scope, VerifiedCodex},
    executor_dispatch::{
        AttemptProjection, DispatchOutcome, bounded_attempts, render_attempt_event,
    },
    executor_dispatch_provider::{AccountCodexRun, AccountWorkerError, RetainedTransport},
    executor_review::AccountReviewer,
    executor_target_policy::{AccountDispatchTarget, checked_dispatch_db},
    executor_verifier::{AttemptGroups, Error as VerifierError, timeout_duration},
    executor_worktree::{
        AccountWorktreeError, AccountWorktreeFailure, VerifierSupply,
        create_account_dispatch_worktree, finalize_account_dispatch_with_supply,
        recheck_account_worktree,
    },
};
use std::os::unix::fs::MetadataExt;
use std::result::Result;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub(crate) enum AccountDispatchError {
    Gate(DispatchGateError),
    Dispatch(executor_dispatch::Error),
    Allocate(AccountWorktreeError),
    Worktree(AccountWorktreeFailure),
    Worker(AccountWorkerError),
    ReviewerGroupUnconfirmed(RetainedTransport),
    Interrupted,
    Output(std::io::Error),
    SummaryOutput,
    Timeout(VerifierError),
    Registry(String),
    Projection(Box<Self>, Box<Self>),
}

impl From<executor_dispatch::Error> for AccountDispatchError {
    fn from(error: executor_dispatch::Error) -> Self {
        Self::Dispatch(error)
    }
}

impl AccountDispatchError {
    fn message(&self) -> String {
        match self {
            Self::Gate(DispatchGateError::Policy(message)) | Self::Registry(message) => {
                strip_class(message).to_owned()
            }
            Self::Dispatch(error) => error.to_string(),
            Self::Allocate(error) => error.cause.to_string(),
            Self::Worktree(error) => error.to_string(),
            Self::Worker(AccountWorkerError::Output(error, _)) => error.to_string(),
            Self::Worker(AccountWorkerError::BeforeSpawn(error)) => error.to_string(),
            Self::ReviewerGroupUnconfirmed(transport) => {
                format!("ReviewerGroupUnconfirmed({transport:?})")
            }
            Self::Projection(error, projection) => {
                format!("Projection({error:?}, {projection:?})")
            }
            Self::Timeout(error) => error.to_string(),
            Self::Output(error) => error.to_string(),
            _ => format!("{self:?}"),
        }
    }
}

struct AccountRegistry<'a> {
    db: JobRegistry,
    root: &'a Path,
    path: &'a Path,
    identities: [(u64, u64); 2],
}

impl<'a> AccountRegistry<'a> {
    fn open(root: &'a Path, path: &'a Path) -> Result<Self, AccountDispatchError> {
        Self::check(root, path)?;
        let db = JobRegistry::open(path).map_err(|e| Self::error(path, e))?;
        Ok(Self {
            db,
            root,
            path,
            identities: Self::identities(path)?,
        })
    }

    fn check(root: &Path, path: &Path) -> Result<(), AccountDispatchError> {
        if checked_dispatch_db(root, path).map_err(AccountDispatchError::Gate)? != path {
            return Err(AccountDispatchError::Gate(DispatchGateError::Scope));
        }
        Ok(())
    }

    fn identities(path: &Path) -> Result<[(u64, u64); 2], AccountDispatchError> {
        let identity = |path: &Path| {
            fs::symlink_metadata(path)
                .map(|metadata| (metadata.dev(), metadata.ino()))
                .map_err(|_| AccountDispatchError::Gate(DispatchGateError::Scope))
        };
        let parent = path
            .parent()
            .ok_or(AccountDispatchError::Gate(DispatchGateError::Scope))?;
        Ok([identity(path)?, identity(parent)?])
    }

    fn error(path: &Path, error: executor_registry::Error) -> AccountDispatchError {
        AccountDispatchError::Registry(crate::executor_text::registry_error(error, path))
    }

    fn check_live(&self) -> Result<(), AccountDispatchError> {
        Self::check(self.root, self.path)?;
        if Self::identities(self.path)? != self.identities {
            return Err(AccountDispatchError::Gate(DispatchGateError::Scope));
        }
        Ok(())
    }

    fn access<T>(
        &self,
        operation: impl FnOnce(&JobRegistry) -> executor_registry::Result<T>,
    ) -> Result<T, AccountDispatchError> {
        self.check_live()?;
        operation(&self.db).map_err(|error| Self::error(self.path, error))
    }

    fn prior_failures(&self, change: &str) -> Result<usize, AccountDispatchError> {
        self.check_live()?;
        Ok(executor_dispatch::consecutive_failures(&self.db, change)?)
    }

    fn job_exists(&self, id: &str) -> Result<bool, AccountDispatchError> {
        self.access(|db| {
            Ok(db.connection().query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE job_id=?)",
                [id],
                |row| row.get(0),
            )?)
        })
    }
}

pub(crate) fn execute_account_dispatch(
    scope: &Scope,
    target: AccountDispatchTarget,
    before_start: impl FnOnce(),
) -> i32 {
    let mut reported = false;
    let result = run_with_preflight(
        scope,
        target,
        emit,
        before_start,
        &mut reported,
        #[cfg(test)]
        |_| {},
        #[cfg(test)]
        |_, _| {},
    );
    match result {
        Ok((outcome, result)) => dispatch_terminal(&outcome, Some(&result)).1,
        Err(AccountDispatchError::SummaryOutput) => 1,
        Err(AccountDispatchError::Interrupted) => {
            128 + crate::executor_process_unix::interruption()
        }
        Err(error) => {
            if !reported {
                if let AccountDispatchError::Gate(gate) = &error
                    && let Some((_, stderr, code)) = gate.refusal_output()
                {
                    return crate::executor_execute::account_dispatch_refusal(
                        code,
                        stderr.as_bytes(),
                    );
                }
                diagnostic(&error.message());
            }
            1
        }
    }
}

#[cfg(test)]
pub(crate) fn run_account_dispatch(
    scope: &Scope,
    target: AccountDispatchTarget,
    after_allocation: impl FnOnce(&Path),
) -> Result<(DispatchOutcome, executor_finalize::FinalizeResult), AccountDispatchError> {
    run_account_dispatch_with_output(scope, target, emit, after_allocation, |_, _| {})
}

#[cfg(test)]
fn run_account_dispatch_with_output(
    scope: &Scope,
    target: AccountDispatchTarget,
    output: impl FnMut(&str, bool) -> std::io::Result<()>,
    after_allocation: impl FnOnce(&Path),
    observe_status: impl FnMut(&Path, &str),
) -> Result<(DispatchOutcome, executor_finalize::FinalizeResult), AccountDispatchError> {
    run_with_preflight(
        scope,
        target,
        output,
        || {},
        &mut false,
        after_allocation,
        observe_status,
    )
}

fn run_with_preflight(
    scope: &Scope,
    target: AccountDispatchTarget,
    mut output: impl FnMut(&str, bool) -> std::io::Result<()>,
    before_start: impl FnOnce(),
    reported: &mut bool,
    #[cfg(test)] after_allocation: impl FnOnce(&Path),
    #[cfg(test)] mut observe_status: impl FnMut(&Path, &str),
) -> std::result::Result<(DispatchOutcome, executor_finalize::FinalizeResult), AccountDispatchError>
{
    use AccountDispatchError as Error;
    let root = scope.invoking();
    let recheck = || {
        if target.root != root
            || Scope::dispatch_checkout_stamp(root, scope.cwd()).map_err(Error::Gate)?
                != target.checkout_stamp
        {
            return Err(Error::Gate(DispatchGateError::Scope));
        }
        Ok(())
    };
    recheck()?;
    let args = &target.args;
    let config = &target.local;
    if config.raw().get("require_review") != Some(&Value::Bool(true)) {
        return Err(Error::Gate(DispatchGateError::Policy(
            "reviewer-missing".into(),
        )));
    }
    let local_error = |error| Error::Dispatch(executor_dispatch::Error::Local(error));
    let timeout = |key: &str| {
        config
            .validate_timeout(args.get(key))
            .map_err(local_error)?;
        timeout_duration(args.get(key)).map_err(Error::Timeout)
    };
    let worker_timeout = timeout("timeout")?;
    let stall_timeout = timeout("stall_timeout")?;
    let lock_timeout = timeout("finalize_lock_timeout")?.unwrap_or(Duration::from_secs(30));
    if config.raw().contains_key("timeout_seconds_range") {
        config
            .validate_timeout(Some(&json!(lock_timeout.as_secs_f64())))
            .map_err(local_error)?;
    }
    let mut options = DispatchOptions::new(root, unique_id());
    let invalid_budget = || {
        Error::Dispatch(executor_dispatch::Error::Invalid(
            "attempt budget must be positive and representable".into(),
        ))
    };
    if let Some(value) = args.get("max_codex_attempts") {
        options.max_codex_attempts = value.as_i64().ok_or_else(invalid_budget)?;
    }
    let budget = usize::try_from(options.max_codex_attempts).map_err(|_| invalid_budget())?;
    config
        .validate_attempts(budget as u64)
        .map_err(local_error)?;
    let model = args["model"]
        .as_str()
        .filter(|text| !text.trim().is_empty());
    let effort = args["reasoning_effort"]
        .as_str()
        .filter(|text| !text.trim().is_empty());
    if model.is_none() || effort.is_none() {
        return Err(Error::Gate(DispatchGateError::Policy(
            "Codex dispatch requires an explicit model and reasoning effort".into(),
        )));
    }

    let id = options.dispatch_id.clone();
    let prompt = target.brief.prompt();
    let cwd = root.join(".mir/dispatch-worktrees").join(&id);
    let mut request = CodexRequest::new(prompt, &cwd);
    request.model = model;
    request.reasoning_effort = effort;
    request.agent_route = target.route.as_ref();
    request.timeout = worker_timeout;
    request.stall_timeout = stall_timeout;
    let call = provider::account_snapshot_options(config, &request).map_err(Error::Gate)?;
    let native = config.native_policy().map_err(local_error)?;
    let identity = native
        .as_ref()
        .and_then(|p| p.job_identity.as_ref())
        .filter(|identity| identity.enabled())
        .map(|identity| {
            identity
                .render_scope(args)
                .unwrap_or_else(|| json!(identity.render(true, prompt, model)))
        });
    let policy = native.and_then(|p| p.result_policy);
    let provider = VerifiedCodex::verify(scope.home()).map_err(Error::Gate)?;
    for pin in &target.verifiers {
        pin.recheck().map_err(Error::Gate)?;
    }
    let change = args["change_id"]
        .as_str()
        .map_or_else(|| format!("dispatch-{id}"), str::to_owned);
    let mut fields = dispatch_option_fields(args);
    fields["dispatch_brief"] = json!(target.brief.path());
    fields["brief_sha256"] = json!(target.brief.sha256());
    fields["model"] = json!(model);
    fields["reasoning_effort"] = json!(effort);
    fields["execution_backend"] = json!("codex");
    fields["artifacts_dir"] = Value::Null;
    let db = &target.jobs_db;
    let encoded =
        executor_registry::json(&fields, true).map_err(|e| AccountRegistry::error(db, e))?;
    recheck()?;
    AccountRegistry::check(root, db)?;
    before_start();
    if !target.route_warning.is_empty() {
        output(&target.route_warning, true).map_err(Error::Output)?;
    }
    let registry = AccountRegistry::open(root, db)?;
    options.prior_consecutive_codex_failures = registry.prior_failures(&change)? as i64;
    let history = json!({"dispatch_id":id,"dispatch_ids":[id]});
    let pending = json!({
        "job_id":id, "change_id":change, "category":args["category"].as_str().unwrap_or("unclassified"),
        "family":args["family"], "repo_root":root, "codex_args":[], "dispatch_brief_path":target.brief.path(),
        "allow_harness_self_modify":false, "timeout_seconds":args["timeout"].as_i64().unwrap_or(600),
        "status":"running", "started_at":utc_now(), "cancel_requested":false, "resume_count":0,
        "identity_json":identity, "dispatch_options_json":encoded,
    });
    let mut running = pending.clone();
    running["ai_run_metadata"] = history.clone();
    running["execution_backend"] = json!("codex");
    running["resolved_model"] = json!(model);
    running["resolved_reasoning_effort"] = json!(effort);
    let artifact = PathBuf::from("tasks/dispatch").join(&id);
    let work = || {
        if !target.policy_warning.is_empty() {
            output(&target.policy_warning, true).map_err(Error::Output)?;
        }
        registry.access(|db| db.insert(&running))?;
        let job = create_account_dispatch_worktree(root, &id, prompt).map_err(Error::Allocate)?;
        #[cfg(test)]
        after_allocation(&job.path);
        let held = recheck_account_worktree(root, &job).map_err(Error::Worktree)?;
        let worktree = held.attempt_worktree(&id);
        let run = AccountCodexRun {
            backend: "codex",
            approvals: None,
            session: &id,
            worktree: &held,
            initialize_timeout: Duration::from_secs(15),
            kill_timeout: Duration::from_secs(1),
        };
        let mut witness = None;
        let mut result_payload = None;
        let outcome = bounded_attempts(
            &options,
            &worktree,
            budget,
            &mut witness,
            |last, _| {
                let (attempt, confirmed) =
                    provider::account_codex_attempt_prepared(&provider, root, call.clone(), &run)
                        .map_err(|error| match &error {
                        AccountWorkerError::Output(provider::Error::Output(message), _)
                            if message == "\0interrupted" =>
                        {
                            Error::Interrupted
                        }
                        _ => Error::Worker(error),
                    })?;
                *last = Some(confirmed);
                if let Some(policy) = &policy
                    && let Some(text) = policy.render_attempt(&attempt)?
                {
                    let payload = result_payload.insert(text);
                    held.write_attempt_file("result.json", false, |_| Ok(payload.as_str()))
                        .map_err(Error::Worktree)?;
                }
                Ok::<_, Error>(attempt)
            },
            |_, projection| match projection {
                AttemptProjection::State(state, fields) => {
                    held.attempt_status(state, &fields)
                        .map_err(Error::Worktree)?;
                    #[cfg(test)]
                    observe_status(&worktree.status_path, state);
                    Ok(())
                }
                AttemptProjection::Event(event) => held
                    .attempt_event(&render_attempt_event(event)?)
                    .map_err(Error::Worktree),
            },
        )?;
        let witness = witness.ok_or(Error::Gate(DispatchGateError::Scope))?;
        recheck()?;
        let held = recheck_account_worktree(root, &job).map_err(Error::Worktree)?;
        let snapshot = LocalConfig::load_account_snapshot(root, &witness).map_err(Error::Gate)?;
        if !config.same_dispatch_config(&snapshot) {
            return Err(Error::Gate(DispatchGateError::Policy(
                "dispatch config changed after admission".into(),
            )));
        }
        let finalize = FinalizeOptions {
            gate: GateOptions {
                allowlist: strings(&args["allow_paths"]),
                verification_commands: strings(&args["verify_cmds"]),
                expect_changes: target.route.as_ref().map_or_else(
                    || args["expect_changes"].as_bool().unwrap_or(true),
                    |route| route["sandbox"] != "read-only",
                ),
                ..Default::default()
            },
            finalize_lock_timeout: lock_timeout,
            require_review: Some(true),
            ..Default::default()
        };
        let reviewer = AccountReviewer {
            provider: &provider,
            session: &format!("{id}-review"),
            timeout: worker_timeout,
        };
        let groups = AttemptGroups::new(witness, &held);
        let (result, retained) = finalize_account_dispatch_with_supply(
            &held,
            root,
            &id,
            &outcome,
            &finalize,
            &snapshot,
            VerifierSupply::Pinned(&target.verifiers),
            groups,
            Some(&reviewer),
            result_payload.as_deref(),
        )
        .map_err(Error::Worktree)?;
        if let Some(retained) = retained {
            return Err(Error::ReviewerGroupUnconfirmed(retained));
        }
        if crate::executor_process_unix::interruption() != 0 {
            return Err(Error::Interrupted);
        }
        let mut metadata = history;
        metadata["model_id"] = outcome.model_id.as_ref().map_or(json!(model), |v| json!(v));
        metadata["tokens_used"] = json!(
            outcome
                .tokens_used
                .iter()
                .cloned()
                .collect::<BTreeMap<_, _>>()
        );
        metadata["mcp_protocol"] = json!(outcome.mcp_protocol);
        registry.access(|db| db.update_ai_run_metadata(&id, &metadata))?;
        if outcome.status == "blocked" {
            let _ = output(&blocked_artifact_hint(&artifact), true);
        }
        let (status, code, reason) = dispatch_terminal(&outcome, Some(&result));
        registry.access(|db| {
            db.update_status(
                &id,
                status,
                &json!({
                    "exit_code":code, "stdout":format!("artifacts={}", artifact.display()),
                    "stderr":reason, "completed_at":utc_now(),
                }),
            )
        })?;
        Ok((outcome, result))
    };
    match work() {
        Ok((outcome, result)) => {
            // Like legacy `line`, a failed write suppresses the remaining summary.
            output(&format!("{}\n", dispatch_summary(&outcome)), false)
                .map_err(|_| Error::SummaryOutput)?;
            output(&format!("{}\n", finalize_summary(&result)), false)
                .map_err(|_| Error::SummaryOutput)?;
            Ok((outcome, result))
        }
        Err(error) => {
            let unconfirmed = matches!(
                error,
                Error::Worker(AccountWorkerError::GroupUnconfirmed(..))
                    | Error::ReviewerGroupUnconfirmed(_)
                    | Error::Worktree(AccountWorktreeFailure::GroupUnconfirmed)
            );
            if !unconfirmed
                && (matches!(error, Error::Interrupted)
                    || crate::executor_process_unix::interruption() != 0)
            {
                return Err(Error::Interrupted);
            }
            let (status, message) = if unconfirmed {
                ("blocked", "group-unconfirmed".into())
            } else {
                ("failed", error.message())
            };
            let projection = (|| {
                if !registry.job_exists(&id)? {
                    registry.access(|db| db.insert(&pending))?;
                }
                registry.access(|db| {
                    db.update_status(
                        &id,
                        status,
                        &json!({
                            "exit_code":1, "stderr":message, "completed_at":utc_now(),
                        }),
                    )
                })
            })();
            *reported = true;
            let _ = output(
                &format!("[mir_executor] dispatch {status}: {message}\n"),
                true,
            );
            match projection {
                Ok(()) => Err(error),
                Err(projection) => Err(Error::Projection(Box::new(error), Box::new(projection))),
            }
        }
    }
}
