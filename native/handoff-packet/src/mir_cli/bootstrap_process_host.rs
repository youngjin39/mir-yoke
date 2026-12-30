//! Native process/environment boundary and bounded, frozen schema validation.
use super::{CommandOutput, CommandRequest, Error, Host, authored};
use std::{
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct ProductionHost {
    /// What the account installer warned of, while somebody else tells it.
    pub(crate) told: Option<String>,
    /// What a test of the bootstrap has in place of the account installer.
    pub installer: Option<fn(&[String]) -> super::CapabilityOutput>,
}

fn os_error(path: &Path, error: std::io::Error) -> Error {
    let class = authored::io_error(path, std::io::Error::from(error.kind())).class;
    Error::new(
        class,
        crate::executor_brief_profile::python_os_error_message(&error, path),
    )
}

impl Host for ProductionHost {
    fn validate_surfaces_for_profile(
        &mut self,
        root: &Path,
        profile: &str,
    ) -> Result<(Vec<String>, serde_json::Value), Error> {
        super::surfaces::validate_surfaces_for_profile(root, profile, self)
    }
    fn warn(&mut self, warning: &str) {
        match &mut self.told {
            Some(told) => *told += &format!("{warning}\n"),
            None => eprintln!("{warning}"),
        }
    }
    fn capability_main(&mut self, argv: &[String]) -> Result<super::CapabilityOutput, Error> {
        use crate::mir_cli::capability_manager::Console;
        // The warnings of an activation are part of its reason. Those of a finalize show at once.
        let activates = argv.first().is_some_and(|word| word == "sync");
        self.told = activates.then(String::new);
        let output = match self.installer {
            Some(installer) => Ok(installer(argv)),
            None => super::CapabilityOutput::run(argv, &mut Console::new(self)),
        };
        let told = self.told.take().unwrap_or_default();
        // An error has no place for them.
        let mut output = output.inspect_err(|_| eprint!("{told}"))?;
        output.stdout = crate::python_json::Text::from(told).concat(&output.stdout);
        if !activates && !output.stderr.is_empty() {
            use std::io::Write;
            let stream_error = |e| {
                let mut error = os_error(Path::new(""), e);
                error.message = error
                    .message
                    .strip_suffix(": ''")
                    .unwrap_or(&error.message)
                    .to_owned();
                error
            };
            let bytes = crate::executor_text::encode_console(&output.stderr.py_str(), true)
                .map_err(|e| Error::new("UnicodeEncodeError", e))?;
            let errors = std::io::stderr();
            #[cfg(unix)]
            let stream = std::os::fd::AsFd::as_fd(&errors);
            #[cfg(windows)]
            let stream = std::os::windows::io::AsHandle::as_handle(&errors);
            let descriptor = stream.try_clone_to_owned().map_err(stream_error)?;
            std::fs::File::from(descriptor)
                .write_all(&bytes)
                .map_err(stream_error)?;
            output.stderr = "".into();
        }
        Ok(output)
    }
    fn validate_boundary_schema(
        &mut self,
        value: &serde_json::Value,
        schema: &serde_json::Value,
    ) -> Result<(), Error> {
        validate_schema(value, schema, None)
    }
    fn validate_boundary_schema_repr(
        &mut self,
        value: &serde_json::Value,
        schema: &serde_json::Value,
        instance_repr: &str,
    ) -> Result<(), Error> {
        validate_schema(value, schema, Some(instance_repr))
    }
    fn validate_boundary_schema_source(
        &mut self,
        _value: &serde_json::Value,
        _schema: &serde_json::Value,
        instance: &str,
        schema: &str,
    ) -> Result<(), Error> {
        super::schema::validate(instance, schema)
    }
    fn env(&mut self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
    fn which(&mut self, name: &str) -> Option<PathBuf> {
        let executable = |path: &Path| {
            #[cfg(unix)]
            {
                path.is_file() && crate::executor_process_unix::path_access(path, libc::X_OK)
            }
            #[cfg(not(unix))]
            {
                path.is_file()
            }
        };
        if Path::new(name)
            .parent()
            .is_some_and(|p| !p.as_os_str().is_empty())
        {
            return executable(Path::new(name)).then(|| PathBuf::from(name));
        }
        #[cfg(windows)]
        {
            if name == "bash" {
                return Some(crate::hook_shell::bash()).filter(|bash| executable(bash));
            }
            let value = |name| std::env::var(name).unwrap_or_default();
            let found = |path: &str| executable(Path::new(path));
            let path = value("PATH");
            crate::codex_binary::windows_program(name, &path, &value("PATHEXT"), found)
                .map(PathBuf::from)
        }
        #[cfg(not(windows))]
        let path = std::env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
        #[cfg(not(windows))]
        std::env::split_paths(&path)
            .map(|p| p.join(name))
            .find(|p| executable(p))
    }
    fn resolve(&mut self, path: &Path) -> Result<PathBuf, Error> {
        let absolute = if path.is_absolute() {
            path.to_owned()
        } else {
            std::env::current_dir()
                .map_err(|e| os_error(path, e))?
                .join(path)
        };
        let mut resolved = PathBuf::new();
        for part in absolute.components() {
            match part {
                Component::CurDir => (),
                // A Windows prefix is not an absolute anchor by itself: in
                // particular, \\?\C: cannot be canonicalized before RootDir.
                // UNC prefixes likewise need their (possibly implicit) root.
                Component::Prefix(_) => resolved.push(part),
                Component::ParentDir => {
                    resolved.pop();
                }
                _ => {
                    resolved.push(part);
                    match fs::canonicalize(&resolved) {
                        Ok(path) => resolved = path,
                        Err(e) if crate::adoption_fs::absent(&e) => {
                            // canonicalize cannot follow a dangling link, but non-strict
                            // pathlib resolution still resolves its lexical target.
                            if let Ok(target) = fs::read_link(&resolved) {
                                resolved.pop();
                                resolved = self.resolve(&resolved.join(target))?;
                            }
                        }
                        #[cfg(unix)]
                        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
                            return Err(Error::new(
                                "RuntimeError",
                                format!(
                                    "Symlink loop from {}",
                                    crate::executor_execute::repr(&resolved.to_string_lossy())
                                ),
                            ));
                        }
                        Err(e) => return Err(os_error(&resolved, e)),
                    }
                }
            }
        }
        #[cfg(windows)]
        if !matches!(absolute.components().next(), Some(Component::Prefix(p)) if p.kind().is_verbatim())
        {
            // pathlib preserves an explicitly supplied verbatim prefix, but
            // ordinary drive/UNC paths keep their ordinary spelling.
            resolved = crate::supply::plain(resolved);
        }
        Ok(resolved)
    }
    fn expanduser(&mut self, path: &Path) -> Result<PathBuf, Error> {
        let mut parts = path.components();
        let Some(Component::Normal(first)) = parts.next() else {
            return Ok(path.into());
        };
        let Some(first) = first.to_str().filter(|s| s.starts_with('~')) else {
            return Ok(path.into());
        };
        let home = if first == "~" {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
        } else {
            None
        };
        #[cfg(unix)]
        let home = home.or_else(|| {
            crate::runtime_account_home((first != "~").then(|| std::ffi::OsStr::new(&first[1..])))
        });
        let home =
            home.ok_or_else(|| Error::new("RuntimeError", "Could not determine home directory."))?;
        Ok(home.join(parts.as_path()))
    }
    fn is_dir(&mut self, path: &Path) -> bool {
        path.is_dir()
    }
    fn writable(&mut self, path: &Path) -> bool {
        #[cfg(unix)]
        {
            crate::executor_process_unix::path_access(path, libc::W_OK)
        }
        #[cfg(not(unix))]
        {
            fs::metadata(path).is_ok_and(|m| !m.permissions().readonly())
        }
    }
    fn device(&mut self, path: &Path) -> Result<u64, Error> {
        let found = crate::mir_core::capabilities::system::reached(path);
        Ok(found.map_err(|e| os_error(path, e))?.0)
    }
    fn platform_release(&mut self) -> Result<String, Error> {
        #[cfg(unix)]
        {
            crate::executor_process_unix::platform_release().map_err(|e| {
                Error::new(
                    "OSError",
                    format!(
                        "[Errno {}] {}",
                        e.raw_os_error().unwrap_or(0),
                        crate::executor_brief_profile::python_os_error_text(&e)
                    ),
                )
            })
        }
        // `Microsoft Windows [Version 10.0.26100.1]`, in the words of the language.
        #[cfg(windows)]
        {
            let told = windows_tool("cmd.exe", &["/d", "/c", "ver"])?;
            let number = |c: char| c.is_ascii_digit() || c == '.';
            let mut words = told.split(|c| !number(c));
            let found = words.find(|word| word.matches('.').count() >= 2);
            let missing = || Error::new("OSError", format!("no version in the answer: {told}"));
            found.map(str::to_owned).ok_or_else(missing)
        }
    }
    fn python_runtime(&mut self) -> Result<(String, bool), Error> {
        // Match run-python's installed-console binding, never a PATH interpreter.
        // Only stdlib observations run here; no provider code is imported.
        let cli = std::env::current_exe().map_err(|e| os_error(Path::new("."), e))?;
        #[cfg(target_os = "macos")]
        let cli = cli.canonicalize().map_err(|e| os_error(&cli, e))?;
        let directory = cli.parent().unwrap_or(Path::new("."));
        let python = directory.join(if cfg!(windows) {
            "python.exe"
        } else {
            "python"
        });
        let result = Command::new(&python)
            .args([
                "-I",
                "-X",
                "utf8",
                "-c",
                concat!(
                    "import json, os, platform, sys; ",
                    "print('\\0' + json.dumps([platform.python_version(), ",
                    "bool(os.environ.get('VIRTUAL_ENV') or sys.prefix != sys.base_prefix)]) + '\\0')"
                ),
            ])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| os_error(&python, e))?;
        if !result.status.success() {
            return Err(Error::new(
                "RuntimeError",
                format!("Python runtime attestation failed: {}", result.status),
            ));
        }
        // Keep site's Python 3.12 venv prefixes, excluding startup output from the frame.
        let mut frame = result.stdout.rsplitn(3, |byte| *byte == 0);
        let observation = match (frame.next(), frame.next(), frame.next()) {
            (Some(_), Some(json), Some(_)) => json,
            _ => &[],
        };
        serde_json::from_slice(observation)
            .map_err(|_| Error::new("RuntimeError", "invalid Python runtime attestation"))
    }
    fn python_argv0(&mut self) -> PathBuf {
        std::env::args_os()
            .next()
            .unwrap_or_else(|| "mir".into())
            .into()
    }
    fn run(&mut self, request: &CommandRequest) -> Result<CommandOutput, Error> {
        execute(request, false)
    }
    fn slim_run_clean(&mut self, request: &CommandRequest) -> Result<CommandOutput, Error> {
        execute(request, true)
    }
    fn slim_process_alive(&mut self, pid: i64) -> Result<bool, Error> {
        if pid <= 0 {
            return Ok(false);
        }
        let pid = i32::try_from(pid)
            .map_err(|_| Error::new("OverflowError", "signed integer is greater than maximum"))?;
        #[cfg(unix)]
        {
            crate::executor_process_unix::process_alive(pid).map_err(|e| {
                Error::new(
                    "OSError",
                    format!(
                        "[Errno {}] {}",
                        e.raw_os_error().unwrap_or(0),
                        crate::executor_brief_profile::python_os_error_text(&e)
                    ),
                )
            })
        }
        #[cfg(windows)]
        {
            let filter = format!("PID eq {pid}");
            let words = ["/nh", "/fo", "csv", "/fi", &filter];
            let told = windows_tool("tasklist.exe", &words)?;
            Ok(told.contains(&format!("\"{pid}\"")))
        }
    }
}

/// What a program of the system prints.
#[cfg(windows)]
fn windows_tool(name: &str, words: &[&str]) -> Result<String, Error> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let program = Path::new(&root).join("System32").join(name);
    let output = Command::new(&program).args(words).output();
    let output = output.map_err(|error| os_error(&program, error))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn execute(request: &CommandRequest, clean: bool) -> Result<CommandOutput, Error> {
    let executable = request
        .argv
        .first()
        .ok_or_else(|| Error::new("IndexError", "list index out of range"))?;
    if request.argv.iter().any(|s| s.contains('\0'))
        || request.cwd.as_os_str().as_encoded_bytes().contains(&0)
        || request
            .environment
            .iter()
            .any(|(k, v)| k.contains('\0') || v.contains('\0'))
    {
        return Err(Error::new("ValueError", "embedded null byte"));
    }
    let mut command = Command::new(executable);
    command
        .args(&request.argv[1..])
        .current_dir(&request.cwd)
        .envs(&request.environment)
        .stdin(if request.stdin_null {
            Stdio::null()
        } else {
            Stdio::inherit()
        })
        .stdout(if request.capture_output {
            Stdio::piped()
        } else {
            Stdio::inherit()
        })
        .stderr(if request.capture_output {
            Stdio::piped()
        } else {
            Stdio::inherit()
        });
    if clean {
        for key in ["PYTHONPATH", "VIRTUAL_ENV", "UV_PROJECT_ENVIRONMENT"] {
            command.env_remove(key);
        }
    }
    let ran = match request.limit {
        None => command.output().map(Some),
        Some(limit) => within(&mut command, limit),
    };
    let output = ran.map_err(|e| {
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut cwd_accessible = request.cwd.is_dir();
        #[cfg(unix)]
        {
            cwd_accessible &= crate::executor_process_unix::path_access(&request.cwd, libc::X_OK);
        }
        if cwd_accessible {
            os_error(Path::new(executable), e)
        } else {
            let error = os_error(&request.cwd, e);
            let path = crate::executor_execute::repr(&request.cwd.to_string_lossy());
            Error::new(
                error.class,
                error
                    .message
                    .replace(&format!(": {path}"), &format!(": PosixPath({path})")),
            )
        }
    })?;
    let output = output.ok_or_else(|| {
        let limit = request.limit.unwrap_or_default().as_secs();
        let told = format!("{executable} gave no answer within {limit} seconds");
        Error::new("TimeoutExpired", told)
    })?;
    #[cfg(unix)]
    let returncode = {
        use std::os::unix::process::ExitStatusExt;
        output
            .status
            .code()
            .unwrap_or_else(|| -output.status.signal().unwrap_or(1))
    };
    #[cfg(not(unix))]
    let returncode = output.status.code().unwrap_or(1);
    let mut result = CommandOutput {
        returncode,
        stdout: output.stdout,
        stderr: output.stderr,
    };
    if request.text {
        result.stdout = authored::decode(result.stdout)?.into_bytes();
        result.stderr = authored::decode(result.stderr)?.into_bytes();
    }
    Ok(result)
}

/// The end of the program and of what it prints, or nothing when that takes longer.
fn within(command: &mut Command, limit: Duration) -> io::Result<Option<Output>> {
    fn whole(pipe: Option<impl Read + Send + 'static>) -> Receiver<io::Result<Vec<u8>>> {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut data = Vec::new();
            let read = pipe.map_or(Ok(0), |mut pipe| pipe.read_to_end(&mut data));
            // Nobody listens any more when the limit has passed.
            let _ = sender.send(read.map(|_| data));
        });
        receiver
    }
    let end = Instant::now() + limit;
    let left = || end.saturating_duration_since(Instant::now());
    let mut child = command.spawn()?;
    let (stdout, stderr) = (whole(child.stdout.take()), whole(child.stderr.take()));
    let printed = (stdout.recv_timeout(left()), stderr.recv_timeout(left()));
    let status = loop {
        match child.try_wait()? {
            None if !left().is_zero() => std::thread::sleep(Duration::from_millis(5)),
            status => break status,
        }
    };
    if let (Some(status), (Ok(stdout), Ok(stderr))) = (status, printed) {
        let (stdout, stderr) = (stdout?, stderr?);
        return Ok(Some(Output {
            status,
            stdout,
            stderr,
        }));
    }
    let _ = child.kill();
    child.wait().map(|_| None)
}

fn validate_schema(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    _instance_repr: Option<&str>,
) -> Result<(), Error> {
    super::schema::validate(&value.to_string(), &schema.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A place in a record that is not there keeps its name, on Windows also one that no file has.
    #[test]
    fn a_place_that_cannot_be_there_keeps_its_name() {
        let folder = tempfile::tempdir().unwrap();
        let root = crate::supply::plain(folder.path().canonicalize().unwrap());
        fs::write(root.join("file"), "").unwrap();
        for below in ["gone/below", "file/below", "<x>", "a|b/below", "a?/../gone"] {
            let place = ProductionHost::default().resolve(&root.join(below));
            let expected = root.join(below.rsplit("../").next().unwrap());
            assert_eq!(place.unwrap(), expected, "{below}");
        }
    }
}
