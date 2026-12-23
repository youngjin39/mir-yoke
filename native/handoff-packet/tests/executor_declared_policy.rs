//! What a project declares for the executor against the project's own Python hooks, against the
//! account and against the command: who decides, who may not decide twice, and what a refusal
//! leaves. Every row is one run of the program; the provider answers from this machine.
#[path = "support/account_home.rs"]
mod account_home;
#[path = "support/executor_home.rs"]
mod executor_home;

#[path = "executor_declared_policy/run.rs"]
mod run;

#[path = "executor_declared_policy/admission.rs"]
mod admission;
#[path = "executor_declared_policy/agent.rs"]
mod agent;
#[path = "executor_declared_policy/brief.rs"]
mod brief;
#[path = "executor_declared_policy/hooks.rs"]
mod hooks;
#[path = "executor_declared_policy/ownership.rs"]
mod ownership;
#[path = "executor_declared_policy/precedence.rs"]
mod precedence;
#[path = "executor_declared_policy/resume.rs"]
mod resume;
#[path = "executor_declared_policy/route.rs"]
mod route;
