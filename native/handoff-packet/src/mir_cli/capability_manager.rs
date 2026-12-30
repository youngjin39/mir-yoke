//! `mir capability`, and the same step of `mir bootstrap`.
use super::capability::{Error, Manager};
use crate::mir_core::capabilities::{apply, attest, files::refused, plan, reader::Request, status};
use crate::python_json::Value as PyValue;
use serde_json::{Map, Value};
use std::path::Path;

pub struct Console<'a> {
    host: &'a mut super::bootstrap::ProductionHost,
    request: Request,
}
impl<'a> Console<'a> {
    pub fn new(host: &'a mut super::bootstrap::ProductionHost) -> Self {
        let request = Request::default();
        Self { host, request }
    }
}
impl Manager for Console<'_> {
    fn initialize(
        &mut self,
        project: &Path,
        config: Option<&Path>,
        home: Option<&Path>,
    ) -> Result<(), Error> {
        self.request = Request {
            project: project.into(),
            config: config.map(Path::to_owned),
            home: home.map(Path::to_owned),
        };
        Ok(())
    }
    fn call(
        &mut self,
        method: &str,
        args: Vec<Value>,
        kwargs: Map<String, Value>,
    ) -> Result<PyValue, Error> {
        let (request, host) = (self.request.clone(), &mut *self.host);
        // The first word is the profile, or the runtime of `attest`.
        let first = args.first().and_then(Value::as_str);
        let server = kwargs.get("mcp").and_then(Value::as_bool);
        let apply = kwargs.get("apply").is_some_and(|apply| *apply == true);
        if apply && cfg!(windows) {
            return Err(refused("`--apply` does not run on Windows yet"));
        }
        let answer = match method {
            "status" => status::read(&request, first, host),
            "check" | "sync" | "update" if !apply => {
                plan::preview(&request, method, (first, server), host)
            }
            "sync" | "update" => apply::apply(&request, method, (first, server), host),
            "attest" => {
                let list = |at: usize| {
                    let list = args.get(at).and_then(Value::as_array).into_iter().flatten();
                    list.filter_map(Value::as_str).collect()
                };
                let seen = attest::Seen {
                    runtime: first.unwrap_or_default(),
                    skills: list(1),
                    hooks: list(2),
                    server: kwargs
                        .get("observed_mcp")
                        .map_or(PyValue::Null, PyValue::from),
                };
                attest::attest(&request, &seen, apply, host)
            }
            _ => {
                let restarted = kwargs
                    .get("after_restart")
                    .is_some_and(|after| *after == true);
                attest::finalize(&request, restarted, apply, host)
            }
        };
        // A fault ends the command like a refusal, with its cause in one line.
        answer.map_err(|error| match error.mro.is_empty() {
            true => refused(error.message),
            false => error,
        })
    }
}
