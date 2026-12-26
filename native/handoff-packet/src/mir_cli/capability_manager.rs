//! `mir capability` on macOS and Linux: the native commands, and the Python program behind them for
//! what they leave to it.
use super::capability::{Error, Manager};
use crate::mir_core::capabilities::{apply, attest, plan, reader::Request, status};
use crate::python_json::{self as py, Text, Value as PyValue};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::fmt::Display;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::net::Shutdown;
use std::os::{fd::OwnedFd, unix::net::UnixStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus};

#[derive(Debug, PartialEq)]
pub struct Exception {
    pub class: String,
    pub message: Text,
    pub mro: Vec<String>,
}
#[derive(Debug, PartialEq)]
pub struct Reply {
    pub value: PyValue,
    pub error: Option<Exception>,
}
impl Reply {
    fn decode(line: &str) -> Result<Self, String> {
        let invalid = || "invalid manager reply".to_owned();
        let fields = |value: &PyValue, required: &[&str], optional: &[&str]| {
            value.as_object().is_some_and(|o| {
                !o.has_duplicate_keys()
                    && required.iter().all(|k| o.get(k).is_some())
                    && o.keys().all(|k| {
                        k.as_str()
                            .is_some_and(|s| required.contains(&s) || optional.contains(&s))
                    })
            })
        };
        let value = py::parse(line).map_err(|e| e.to_string())?;
        // A bridge of before told there what the provider printed.
        let silent = value["events"].as_array().is_some_and(|e| e.is_empty());
        if !fields(&value, &["value", "error", "events"], &[]) || !silent {
            return Err(invalid());
        }
        let error = if value["error"].is_null() {
            None
        } else {
            let e = &value["error"];
            if !fields(e, &["class", "message"], &["mro"]) {
                return Err(invalid());
            }
            Some(Exception {
                class: e["class"].as_str().ok_or_else(invalid)?.into(),
                message: e["message"].as_text().ok_or_else(invalid)?.clone(),
                mro: match e.get("mro") {
                    None => vec![],
                    Some(v) => v
                        .as_array()
                        .ok_or_else(invalid)?
                        .iter()
                        .map(|s| s.as_str().map(str::to_owned).ok_or_else(invalid))
                        .collect::<Result<_, _>>()?,
                },
            })
        };
        let value = value["value"].clone();
        Ok(Self { value, error })
    }
}
#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Failure {
    Io,
    Eof,
    Malformed,
    Child,
}
#[derive(Debug)]
pub struct Broken {
    pub kind: Failure,
    pub message: String,
    pub status: io::Result<ExitStatus>,
}
/// The Python program. Its standard input is a socket, on which one JSON line answers another.
pub struct ProductionManager {
    child: Child,
    requests: UnixStream,
    replies: BufReader<UnixStream>,
}
impl ProductionManager {
    /// What the program prints goes to the file `told`, or where this one prints.
    pub fn start(cli: &Path, root: &Path, told: Option<&File>) -> io::Result<Self> {
        let (requests, theirs) = UnixStream::pair()?;
        let mut command = Command::new(cli);
        command
            .args(["run-python", "--project-root"])
            .arg(root)
            .args(["--", "-m", "mir.cli.capability_manager_bridge"])
            // A bridge of before answers on the socket only when it hears this word.
            .arg("console")
            .current_dir(root)
            .stdin(OwnedFd::from(theirs));
        if let Some(told) = told {
            command.stdout(told.try_clone()?).stderr(told.try_clone()?);
        }
        let replies = BufReader::new(requests.try_clone()?);
        let child = command.spawn()?;
        Ok(Self {
            child,
            requests,
            replies,
        })
    }
    pub fn request(&mut self, request: impl Display) -> Result<Reply, Broken> {
        let mut line = String::new();
        let sent = writeln!(self.requests, "{request}");
        let (kind, message) = match sent.and_then(|()| self.replies.read_line(&mut line)) {
            Err(error) => (Failure::Io, error.to_string()),
            Ok(0) => (Failure::Eof, "manager reply EOF".into()),
            Ok(_) if !line.ends_with('\n') => (Failure::Malformed, "partial reply".into()),
            Ok(_) => match Reply::decode(&line) {
                Ok(reply) => return Ok(reply),
                Err(error) => (Failure::Malformed, error),
            },
        };
        Err(self.stop(kind, message))
    }
    fn stop(&mut self, kind: Failure, message: String) -> Broken {
        let _ = self.requests.shutdown(Shutdown::Write);
        for _ in 0..50 {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let _ = self.child.kill();
        let status = self.child.wait();
        Broken {
            kind,
            message,
            status,
        }
    }
    pub fn finish(&mut self) -> Result<(), Broken> {
        let end = self.stop(Failure::Child, "manager child failed".into());
        let success = end.status.as_ref().is_ok_and(ExitStatus::success);
        if success { Ok(()) } else { Err(end) }
    }
    pub fn import(&mut self) -> Result<(), Error> {
        self.invoke(&json!({"op":"import"}).to_string(), false)
            .map(|_| ())
    }
    fn invoke(&mut self, request: &str, last: bool) -> Result<PyValue, Error> {
        let transport = |broken: Broken| Error::new("RuntimeError", broken.message);
        let reply = self.request(request).map_err(transport)?;
        let result = match reply.error {
            Some(e) => Err(Error {
                class: e.class,
                message: e.message.py_str(),
                message_text: Some(e.message),
                mro: e.mro,
            }),
            None => Ok(reply.value),
        };
        if last || result.is_err() {
            let finished = self.finish().map_err(transport);
            if result.is_ok() {
                finished?;
            }
        }
        result
    }
}
impl Manager for ProductionManager {
    fn initialize(&mut self, p: &Path, c: Option<&Path>, h: Option<&Path>) -> Result<(), Error> {
        let encode = |path: &Path| {
            PyValue::String(Text::new(crate::executor_text::os_points(path.as_os_str())))
                .json_sorted(false)
        };
        let mut kwargs = std::collections::BTreeMap::new();
        for (name, path) in [("config_path", c), ("capability_home", h)] {
            if let Some(path) = path {
                kwargs.insert(name, encode(path));
            }
        }
        let fields = kwargs
            .iter()
            .map(|(k, v)| format!("{k:?}:{v}"))
            .collect::<Vec<_>>()
            .join(",");
        self.invoke(&format!("{{\"op\":\"initialize\",\"args\":[{}],\"path_args\":[0],\"path_kwargs\":{},\"kwargs\":{{{fields}}}}}",
            encode(p), json!(kwargs.keys().collect::<Vec<_>>())), false).map(|_| ())
    }
    fn call(
        &mut self,
        op: &str,
        args: Vec<Value>,
        k: Map<String, Value>,
    ) -> Result<PyValue, Error> {
        let request = json!({"op":"call", "method":op, "args":args, "kwargs":k});
        self.invoke(&request.to_string(), true)
    }
}
impl Drop for ProductionManager {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `mir capability` and the same step of `mir bootstrap`. The Python program starts only for what the
/// native commands leave to it.
pub struct Console<'a> {
    host: &'a mut super::bootstrap::ProductionHost,
    request: Request,
}
impl<'a> Console<'a> {
    pub fn new(host: &'a mut super::bootstrap::ProductionHost) -> Self {
        let request = Request::default();
        Self { host, request }
    }
    fn python(
        &mut self,
        method: &str,
        args: Vec<Value>,
        kwargs: Map<String, Value>,
    ) -> Result<PyValue, Error> {
        let failed = |e: io::Error| Error::new("OSError", e.to_string());
        let root = std::env::current_dir().map_err(failed)?;
        // Without a temporary folder the Python program works in the project, too.
        let file = || tempfile::tempfile().or_else(|_| tempfile::tempfile_in(&root));
        let file = self.host.told.is_some().then(file).transpose();
        let file = file.map_err(failed)?;
        let cli = self
            .host
            .console
            .clone()
            .map_or_else(std::env::current_exe, Ok);
        let cli = cli.map_err(failed)?;
        let manager = ProductionManager::start(&cli, &root, file.as_ref());
        let mut manager = manager.map_err(failed)?;
        let Request {
            project,
            config,
            home,
        } = &self.request;
        let result = manager
            .import()
            .and_then(|()| manager.initialize(project, config.as_deref(), home.as_deref()))
            .and_then(|()| manager.call(method, args, kwargs));
        if let Some(mut file) = file {
            let mut bytes = Vec::new();
            file.rewind()
                .and_then(|()| file.read_to_end(&mut bytes))
                .map_err(failed)?;
            // It asked everything again, so its warnings take the place of the native ones.
            self.host.told = Some(String::from_utf8_lossy(&bytes).into_owned());
        }
        result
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
        let answer = match method {
            "status" => Some(status::read(&request, first, host)),
            "check" | "sync" | "update" if !apply => {
                Some(plan::preview(&request, method, (first, server), host))
            }
            "sync" | "update" => Some(apply::apply(&request, method, (first, server), host)),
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
                Some(attest::attest(&request, &seen, apply, host))
            }
            "finalize" => {
                let restarted = kwargs
                    .get("after_restart")
                    .is_some_and(|after| *after == true);
                Some(attest::finalize(&request, restarted, apply, host))
            }
            _ => None,
        };
        match answer {
            // A fault that is no refusal gets the words of the Python program.
            Some(Err(error)) if error.mro.is_empty() => (),
            Some(answer) => return answer,
            None => (),
        }
        self.python(method, args, kwargs)
    }
}
