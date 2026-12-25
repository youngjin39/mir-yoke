use super::*;
use crate::{
    account_executor::{DispatchGateError, Scope, VerifiedCodex},
    executor_dispatch::{
        AttemptProjection, DispatchOutcome, bounded_attempts, render_attempt_event,
    },
    executor_dispatch_provider::{AccountCodexRun, AccountWorkerError, RetainedTransport},
    executor_resume::{AccountResumeClaim, ClaimedAccountResume, ImportedAccountResume},
    executor_review::AccountReviewer,
    executor_target_policy::{AccountDispatchTarget, checked_dispatch_db},
    executor_verifier::{AttemptGroups, Error as VerifierError, timeout_duration},
    executor_worktree::{
        AccountWorktreeError, AccountWorktreeFailure, VerifierSupply,
        check_account_dispatch_worktree, create_account_dispatch_worktree,
        finalize_account_dispatch_with_supply, recheck_account_worktree,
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
    ResumeLost,
    ResumeProjection(Box<Self>),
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
            Self::ResumeLost => "account resume claim was lost".into(),
            Self::ResumeProjection(error) => {
                let detail = match error.as_ref() {
                    Self::Registry(message) => message.clone(),
                    other => other.message(),
                };
                format!("account resume projection failed: {detail}")
            }
            Self::Timeout(error) => error.to_string(),
            Self::Output(error) => error.to_string(),
            _ => format!("{self:?}"),
        }
    }
}

pub(crate) struct AccountRegistry<'a> {
    db: JobRegistry,
    root: &'a Path,
    path: &'a Path,
    identities: [(u64, u64); 2],
}

#[derive(Debug)]
pub(crate) struct ResumeRegistryIdentity {
    path: PathBuf,
    identities: [(u64, u64); 2],
}

impl<'a> AccountRegistry<'a> {
    #[cfg(test)]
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

    pub(crate) fn read_resume<T>(
        root: &'a Path,
        path: &'a Path,
        read: impl FnOnce(&JobRegistry) -> executor_registry::Result<T>,
    ) -> Result<Option<(T, ResumeRegistryIdentity)>, AccountDispatchError> {
        Self::check_resume_path(root, path)?;
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(AccountDispatchError::Registry(error.to_string())),
            Ok(_) => {}
        }
        let identities = Self::identities(path)?;
        let db = JobRegistry::open_resume_read_only(path).map_err(|e| Self::error(path, e))?;
        let registry = Self {
            db,
            root,
            path,
            identities,
        };
        Self::check_resume_path(root, path)?;
        let result = registry.access(read)?;
        Self::check_resume_path(root, path)?;
        registry.check_live()?;
        Ok(Some((
            result,
            ResumeRegistryIdentity {
                path: path.into(),
                identities,
            },
        )))
    }

    pub(crate) fn root(&self) -> &Path {
        self.root
    }

    pub(crate) fn open_resume(
        root: &'a Path,
        path: &'a Path,
        identity: &ResumeRegistryIdentity,
    ) -> Result<Self, AccountDispatchError> {
        let check = || {
            Self::check_resume_path(root, path)?;
            if path != identity.path || Self::identities(path)? != identity.identities {
                return Err(AccountDispatchError::Gate(DispatchGateError::Scope));
            }
            JobRegistry::check_resume_header(path).map_err(|e| Self::error(path, e))?;
            Ok(())
        };
        check()?;
        let db = JobRegistry::open_resume_existing(path).map_err(|e| Self::error(path, e))?;
        check()?;
        Ok(Self {
            db,
            root,
            path,
            identities: identity.identities,
        })
    }

    pub(crate) fn claim_resume(
        &self,
        saved: &crate::executor_resume::SavedAccountResume,
        claim: ClaimedAccountResume,
        model: &str,
        effort: &str,
    ) -> Result<AccountResumeClaim, AccountDispatchError> {
        Self::check_resume_path(self.root, self.path)?;
        self.access(|db| db.claim_resume(saved, claim, model, effort))
    }

    fn project(
        &self,
        id: &str,
        claim: Option<&ClaimedAccountResume>,
        metadata: Option<&Value>,
        status: &str,
        fields: &Value,
    ) -> Result<(), AccountDispatchError> {
        if let Some(claim) = claim {
            Self::check_resume_path(self.root, self.path)
                .and_then(|()| {
                    self.access(|db| db.project_resume(self.root, claim, metadata, status, fields))
                })
                .map_err(|error| AccountDispatchError::ResumeProjection(Box::new(error)))
        } else {
            self.access(|db| db.update_status(id, status, fields))
        }
    }

    fn check_resume_path(root: &Path, path: &Path) -> Result<(), AccountDispatchError> {
        Self::check(root, path)?;
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            if !fs::symlink_metadata(sidecar)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                return Err(AccountDispatchError::Gate(DispatchGateError::Scope));
            }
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
        Ok(executor_dispatch::consecutive_failures(
            &self.db,
            change,
            Some(self.root),
        )?)
    }

    #[cfg(test)]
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

/// No command starts a fresh dispatch: only the tests of this engine do. `resume` uses the engine.
pub(crate) enum DispatchStart {
    #[cfg(test)]
    Fresh,
    Resume(Box<ImportedAccountResume>),
}

#[cfg(test)]
pub(crate) fn execute_account_dispatch(
    scope: &Scope,
    target: AccountDispatchTarget,
    before_start: impl FnOnce(),
) -> i32 {
    execute_with_output(
        scope,
        target,
        DispatchStart::Fresh,
        emit,
        |_| before_start(),
        #[cfg(test)]
        |_| {},
    )
}

pub(crate) fn execute_with_output(
    scope: &Scope,
    target: AccountDispatchTarget,
    start: DispatchStart,
    mut output: impl FnMut(&str, bool) -> std::io::Result<()>,
    before_start: impl FnOnce(&str),
    #[cfg(test)] after_allocation: impl FnOnce(&Path),
) -> i32 {
    #[cfg(test)]
    let fresh = matches!(start, DispatchStart::Fresh);
    let mut reported = false;
    let result = run_with_preflight(
        scope,
        target,
        start,
        &mut output,
        before_start,
        &mut reported,
        #[cfg(test)]
        (after_allocation, |_: &Path, _: &str| {}),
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
                    #[cfg(test)]
                    if fresh {
                        return crate::executor_execute::account_dispatch_refusal(
                            code,
                            stderr.as_bytes(),
                        );
                    }
                    let _ = output(&stderr, true);
                    return code;
                }
                let _ = output(&format!("[mir_executor] {}\n", error.message()), true);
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
        DispatchStart::Fresh,
        output,
        |_| {},
        &mut false,
        (after_allocation, observe_status),
    )
}

fn run_with_preflight(
    scope: &Scope,
    target: AccountDispatchTarget,
    start: DispatchStart,
    mut output: impl FnMut(&str, bool) -> std::io::Result<()>,
    before_start: impl FnOnce(&str),
    reported: &mut bool,
    #[cfg(test)] seams: (impl FnOnce(&Path), impl FnMut(&Path, &str)),
) -> std::result::Result<(DispatchOutcome, executor_finalize::FinalizeResult), AccountDispatchError>
{
    use AccountDispatchError as Error;
    #[cfg(test)]
    let (after_allocation, mut observe_status) = seams;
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
    let (Some(model), Some(effort)) = (model, effort) else {
        return Err(Error::Gate(DispatchGateError::Policy(
            "Codex dispatch requires an explicit model and reasoning effort".into(),
        )));
    };

    let id = options.dispatch_id.clone();
    let prompt = target.brief.prompt();
    let cwd = root.join(".mir/dispatch-worktrees").join(&id);
    let mut request = CodexRequest::new(prompt, &cwd);
    request.model = Some(model);
    request.reasoning_effort = Some(effort);
    request.agent_route = target.route.as_ref();
    request.timeout = worker_timeout;
    request.stall_timeout = stall_timeout;
    let call = provider::account_snapshot_options(config, &request).map_err(Error::Gate)?;
    let native = config.native_policy().map_err(local_error)?;
    #[cfg(test)]
    let identity = native
        .as_ref()
        .and_then(|p| p.job_identity.as_ref())
        .filter(|identity| identity.enabled())
        .map(|identity| {
            identity
                .render_scope(args)
                .unwrap_or_else(|| json!(identity.render(true, prompt, Some(model))))
        });
    let policy = native.and_then(|p| p.result_policy);
    let provider = VerifiedCodex::verify(scope.home()).map_err(Error::Gate)?;
    for pin in &target.verifiers {
        pin.recheck().map_err(Error::Gate)?;
    }
    let db = &target.jobs_db;
    recheck()?;
    AccountRegistry::check(root, db)?;
    let warn_route = |output: &mut dyn FnMut(&str, bool) -> std::io::Result<()>| {
        if !target.route_warning.is_empty() {
            output(&target.route_warning, true).map_err(Error::Output)?;
        }
        Ok::<(), Error>(())
    };
    let (registry, claim, pending, prior): (_, _, Option<Value>, _) = match start {
        #[cfg(test)]
        DispatchStart::Fresh => {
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
            let encoded = executor_registry::json(&fields, true)
                .map_err(|e| AccountRegistry::error(db, e))?;
            before_start(&id);
            warn_route(&mut output)?;
            let registry = AccountRegistry::open(root, db)?;
            let prior = registry.prior_failures(&change)?;
            let mut pending = json!({
                "job_id":id, "change_id":change, "category":args["category"].as_str().unwrap_or("unclassified"),
                "family":args["family"], "repo_root":root, "codex_args":[], "dispatch_brief_path":target.brief.path(),
                "allow_harness_self_modify":false, "timeout_seconds":args["timeout"].as_i64().unwrap_or(600),
                "status":"running", "started_at":utc_now(), "cancel_requested":false, "resume_count":0,
                "identity_json":identity, "dispatch_options_json":encoded,
            });
            if let Some(route) = &target.route {
                pending["target_agent"] = route["target_agent"].clone();
                pending["agent_definition_path"] = route["definition_path"].clone();
                pending["agent_definition_sha256"] = route["definition_sha256"].clone();
            }
            (registry, None, Some(pending), prior)
        }
        DispatchStart::Resume(imported) => {
            before_start(&id);
            check_account_dispatch_worktree(root, &id).map_err(Error::Allocate)?;
            let registry = AccountRegistry::open_resume(root, db, &imported.identity)?;
            registry.access(|db| JobRegistry::check_resume_schema(db.connection()))?;
            let prior = registry.prior_failures(imported.change_id())?;
            recheck()?;
            let claim = imported.claim_on(&registry, &id, &utc_now(), model, effort)?;
            let AccountResumeClaim::Claimed(claim) = claim else {
                return Err(Error::ResumeLost);
            };
            (registry, Some(claim), None, prior)
        }
    };
    options.prior_consecutive_codex_failures = prior as i64;
    let (job_id, id, history) = match &claim {
        Some(claim) => (
            claim.job_id.as_str(),
            claim.attempt_id.as_str(),
            claim.history.clone(),
        ),
        None => (
            id.as_str(),
            id.as_str(),
            json!({"dispatch_id": id, "dispatch_ids": [id]}),
        ),
    };
    let artifact = PathBuf::from("tasks/dispatch").join(id);
    let warning = (|| -> Result<(), Error> {
        if claim.is_some() {
            output(
                &format!("[RESUME] job_id={job_id} allow_harness_self_modify=False\n"),
                false,
            )
            .map_err(Error::Output)?;
            warn_route(&mut output)?;
        }
        if !target.policy_warning.is_empty() {
            output(&target.policy_warning, true).map_err(Error::Output)?;
        }
        Ok(())
    })();
    let owns_row = claim.is_some() || warning.is_ok();
    if let Some(pending) = &pending
        && owns_row
    {
        let mut running = pending.clone();
        running["ai_run_metadata"] = history.clone();
        running["execution_backend"] = json!("codex");
        running["resolved_model"] = json!(model);
        running["resolved_reasoning_effort"] = json!(effort);
        // An insert error grants no authority to project onto this ID.
        registry.access(|db| db.insert(&running))?;
    }
    let work = || {
        warning?;
        let job = create_account_dispatch_worktree(root, id, prompt).map_err(Error::Allocate)?;
        #[cfg(test)]
        after_allocation(&job.path);
        let held = recheck_account_worktree(root, &job).map_err(Error::Worktree)?;
        let worktree = held.attempt_worktree(id);
        let run = AccountCodexRun {
            backend: "codex",
            approvals: None,
            session: id,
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
            id,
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
        let metadata = json!({
            "dispatch_id": id,
            "dispatch_ids": history["dispatch_ids"],
            "model_id": outcome.model_id.as_ref().map_or(json!(model), |v| json!(v)),
            "tokens_used": outcome.tokens_used.iter().cloned().collect::<BTreeMap<_, _>>(),
            "mcp_protocol": outcome.mcp_protocol,
        });
        if claim.is_none() {
            registry.access(|db| db.update_ai_run_metadata(job_id, &metadata))?;
        }
        if outcome.status == "blocked" {
            let _ = output(&blocked_artifact_hint(&artifact), true);
        }
        let (status, code, reason) = dispatch_terminal(&outcome, Some(&result));
        registry.project(
            job_id,
            claim.as_ref(),
            Some(&metadata),
            status,
            &json!({
                "exit_code":code, "stdout":format!("artifacts={}", artifact.display()),
                "stderr":reason, "completed_at":utc_now(),
            }),
        )?;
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
        Err(error @ Error::ResumeProjection(_)) => Err(error),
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
                if !owns_row && let Some(pending) = &pending {
                    registry.access(|db| db.insert(pending))?;
                }
                registry.project(
                    job_id,
                    claim.as_ref(),
                    None,
                    status,
                    &json!({"exit_code":1, "stderr":message, "completed_at":utc_now()}),
                )
            })();
            *reported = true;
            let _ = output(
                &format!("[mir_executor] dispatch {status}: {message}\n"),
                true,
            );
            match projection {
                Ok(()) => Err(error),
                Err(projection @ Error::ResumeProjection(_)) => {
                    *reported = false;
                    Err(projection)
                }
                Err(projection) => Err(Error::Projection(Box::new(error), Box::new(projection))),
            }
        }
    }
}
