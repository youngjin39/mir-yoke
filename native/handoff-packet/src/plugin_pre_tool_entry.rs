//! Admission and dispatch for the ordinary and versioned plugin PreToolUse entries.
#![forbid(unsafe_code)]

use crate::delegation_policy::{Answer, MALFORMED, account_file, decide, is_delegation_tool};
use crate::plugin_declaration::{MAX_DECLARATION_BYTES, PluginDeclaration, starts_with_object};
use crate::project_path::clean;
use serde_json::Value;
use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[doc(hidden)]
pub fn find_git_root(cwd: &Path) -> Option<PathBuf> {
    for path in cwd.ancestors() {
        match fs::symlink_metadata(path.join(".git")) {
            Ok(meta) if meta.is_file() || meta.is_dir() => return Some(path.to_path_buf()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

#[doc(hidden)]
pub fn plugin_project() -> Option<PathBuf> {
    project_root(env::var_os("CLAUDE_PROJECT_DIR").as_deref(), || {
        env::current_dir().ok()
    })
}

/// The project of a job that is called directly: `CLAUDE_PROJECT_DIR`, else the current directory.
#[doc(hidden)]
pub fn direct_project() -> PathBuf {
    project_root(env::var_os("CLAUDE_PROJECT_DIR").as_deref(), || None)
        .unwrap_or_else(|| ".".into())
}

fn project_root(
    override_dir: Option<&OsStr>,
    cwd: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    override_dir
        .filter(|path| !path.is_empty())
        .map(clean)
        .or_else(|| find_git_root(&cwd()?))
}

#[doc(hidden)]
pub fn read_harness_object(project: &Path, name: &str) -> Result<Option<Vec<u8>>, &'static str> {
    let harness = project.join("harness");
    // No entry at the path, even through a linked `harness`: absent, so a project without the
    // file is untouched. A link at the file itself is an entry, whatever it points to.
    let nothing = |result: io::Result<fs::Metadata>| {
        result.is_err_and(|error| {
            matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            )
        })
    };
    if nothing(fs::symlink_metadata(harness.join(name))) {
        return Ok(None);
    }
    match fs::symlink_metadata(&harness) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err("harness is not a real directory"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot inspect harness directory"),
    }
    read_object_file(&harness.join(name))
}

/// One bounded regular file whose text starts as a JSON object; a link is refused, not followed.
pub(crate) fn read_object_file(path: &Path) -> Result<Option<Vec<u8>>, &'static str> {
    const MAX_BYTES: u64 = MAX_DECLARATION_BYTES as u64;

    let check_file = |meta: fs::Metadata| {
        if !meta.is_file() {
            Err("file is not a regular file")
        } else if meta.len() > MAX_BYTES {
            Err("file exceeds 65536 bytes")
        } else {
            Ok(())
        }
    };
    match fs::symlink_metadata(path) {
        Ok(meta) => check_file(meta)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot inspect file"),
    }
    let file = fs::File::open(path).map_err(|_| "cannot open file")?;
    check_file(file.metadata().map_err(|_| "cannot inspect open file")?)?;

    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read file")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("file exceeds 65536 bytes");
    }
    if !starts_with_object(&bytes) {
        return Err("first non-space byte must be '{'");
    }
    Ok(Some(bytes))
}

/// What a project says about the jobs of the plugin.
#[doc(hidden)]
pub enum Declared {
    /// No declaration. A JSON object without `delivery` is a legacy hook definition, not one.
    Nothing,
    /// A declaration that cannot be read or does not hold.
    Unusable,
    Jobs(Box<PluginDeclaration>),
}

#[doc(hidden)]
pub fn declared(project: &Path) -> Declared {
    let bytes = match read_harness_object(project, "project-hooks.json") {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Declared::Nothing,
        Err(_) => return Declared::Unusable,
    };
    if let Some(declaration) = PluginDeclaration::parse(&bytes) {
        return Declared::Jobs(Box::new(declaration));
    }
    match serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes) {
        Ok(object) if !object.contains_key("delivery") => Declared::Nothing,
        _ => Declared::Unusable,
    }
}

#[doc(hidden)]
pub fn plugin_opted_in(project: &Path, job: &str) -> bool {
    matches!(declared(project), Declared::Jobs(declaration) if declaration.serves(job))
}

/// How the guard serves an admitted project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    /// The declaration serves the guard: all of it runs.
    Declared,
    /// The declaration cannot be used: the rules that need none still hold, and the session hears
    /// of it once.
    Unusable,
}

/// Resolve the event's project override against its working directory, or infer the Git root.
pub fn admit_project(override_dir: Option<&OsStr>, cwd: &Path) -> Option<PathBuf> {
    let root = project_root(override_dir, || Some(cwd.to_path_buf()))?;
    admit_root(&cwd.join(root)).map(|(project, _)| project)
}

fn admit_root(root: &Path) -> Option<(PathBuf, Service)> {
    let project = crate::windows_path::canonical(root).ok()?;
    if !project.is_dir() {
        return None;
    }
    let service = match declared(&project) {
        Declared::Jobs(declaration) if declaration.serves_pre_tool_use() => Service::Declared,
        Declared::Unusable => Service::Unusable,
        _ => return None,
    };
    Some((project, service))
}

/// The admitted project, the root as the client named it, and how the guard serves it.
pub(crate) fn admit_current_project() -> Option<(PathBuf, PathBuf, Service)> {
    let root = plugin_project()?;
    let (project, service) = admit_root(&root)?;
    Some((project, root, service))
}

pub(crate) const EVENT_READ_REFUSAL: (u8, &str) = (
    2,
    "[PreToolUse BLOCK] PreToolUse payload unreadable or exceeds 16777216 bytes\n",
);

/// Read one bounded event, returning the exact refusal status and stderr bytes on failure.
pub fn read_event(reader: impl Read) -> Result<Vec<u8>, (u8, &'static str)> {
    const LIMIT: usize = 16 * 1024 * 1024;
    let mut input = Vec::new();
    let read = reader.take(LIMIT as u64 + 1).read_to_end(&mut input);
    if read.is_err() || input.len() > LIMIT {
        return Err(EVENT_READ_REFUSAL);
    }
    Ok(input)
}

/// The name of a file that holds a credential. Many volumes ignore the case of a name.
#[doc(hidden)]
pub fn secret(name: &str) -> bool {
    let name = &*name.to_ascii_lowercase();
    matches!(name, ".env" | "credentials" | "id_rsa" | "id_ed25519")
        || name.starts_with(".env.")
        || name.starts_with("credentials.")
        || [".pem", ".key", ".p12"].iter().any(|s| name.ends_with(s))
}

// jq processes JSON document streams and keeps the final input's status.
#[doc(hidden)]
pub fn stream_extract(documents: &[Value], nested: bool, keys: &[&str]) -> Option<String> {
    let mut output = String::new();
    let mut success = false;
    for document in documents {
        if !document.is_object() && !document.is_null() {
            success = false;
            continue;
        }
        let container = if nested {
            &document["tool_input"]
        } else {
            document
        };
        if !container.is_object() && !container.is_null() {
            success = false;
            continue;
        }
        let value = keys
            .iter()
            .map(|key| &container[*key])
            .find(|v| !v.is_null() && **v != false)
            .unwrap_or_else(|| {
                keys.last()
                    .map(|key| &container[*key])
                    .unwrap_or(&Value::Null)
            });
        success = !value.is_null() && *value != false;
        match value {
            Value::String(s) => output.push_str(s),
            other => output.push_str(&serde_json::to_string_pretty(other).unwrap_or_default()),
        }
        output.push('\n');
    }
    success.then(|| output.replace('\0', "").trim_end_matches('\n').to_owned())
}

#[doc(hidden)]
pub fn tool_documents_and_name(input: &[u8]) -> Option<(Vec<Value>, String)> {
    let documents = serde_json::Deserializer::from_slice(input)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let tool = stream_extract(&documents, false, &["tool_name"])?;
    Some((documents, tool))
}

/// Extract the guard's tool name from bytes after Bash command-substitution framing.
pub fn extract_tool_name(input: &[u8]) -> Option<String> {
    tool_documents_and_name(input).map(|(_, tool)| tool)
}

/// Apply the plugin framing before asking the shared delegation policy for a verdict.
/// The extractor supplies the downstream guard's tool-name semantics for document streams.
pub fn delegation_decision(
    input: &[u8],
    project: &Path,
    extract_tool_name: impl FnOnce(&[u8]) -> Option<String>,
) -> Option<Answer> {
    // Match the downstream guard's Bash framing without changing its input.
    let normalized;
    let event = if input.contains(&0) {
        normalized = input
            .iter()
            .copied()
            .filter(|byte| *byte != 0)
            .collect::<Vec<_>>();
        normalized.as_slice()
    } else {
        input
    };
    // Keep single-event framing and scan the original documents when framing leaves a stream.
    if serde_json::from_slice::<Value>(event).is_ok() {
        decide(event, project, account_file)
    } else if extract_tool_name(event)
        .as_deref()
        .is_some_and(is_delegation_tool)
        || serde_json::Deserializer::from_slice(input)
            .into_iter::<Value>()
            .map_while(Result::ok)
            .any(|document| {
                document
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .is_some_and(is_delegation_tool)
            })
    {
        Some(MALFORMED.into())
    } else {
        None
    }
}

/// Add a text for the model to a hook answer, which is empty or one JSON object. A client reads one
/// object per run, so a second one would lose both.
#[doc(hidden)]
pub fn with_context(answer: &str, event: &str, context: &str) -> String {
    let context = Value::String(context.to_owned());
    let output = format!(
        "\"hookSpecificOutput\": {{\"hookEventName\": \"{event}\", \"additionalContext\": {context}}}}}\n"
    );
    match answer.trim_end().strip_suffix('}') {
        Some(open) => format!("{open}, {output}"),
        None => format!("{{{output}"),
    }
}

/// Run the plugin entry with the executable's tool-name extractor and its guard, which returns the
/// status and the notices of an allowed call.
pub fn run(
    worker: bool,
    extract_tool_name: impl FnOnce(&[u8]) -> Option<String>,
    guard: impl FnOnce(&Path, &Path, Service, Vec<u8>) -> (u8, String),
) -> ExitCode {
    if worker {
        let mut stdout = io::stdout().lock();
        let _ = stdout
            .write_all(b"mir-project-hooks-plugin-pre-tool-use-v1\n")
            .and_then(|()| stdout.flush());
    }
    let Some((project, root, service)) = admit_current_project() else {
        return ExitCode::SUCCESS;
    };

    let input = match read_event(io::stdin()) {
        Ok(input) => input,
        Err((code, message)) => {
            eprint!("{message}");
            return ExitCode::from(code);
        }
    };
    let mut stdout = String::new();
    if let Some(answer) = delegation_decision(&input, &project, extract_tool_name) {
        stdout = answer.stdout;
        let _ = io::stderr().write_all(answer.stderr.as_bytes());
        if answer.status != 0 {
            let _ = io::stdout().write_all(stdout.as_bytes());
            return ExitCode::from(answer.status);
        }
    }
    // A relative override still supplies the direct entry's default tool-path base.
    let (status, notices) = guard(&project, &root, service, input);
    if !notices.is_empty() {
        stdout = with_context(&stdout, "PreToolUse", &notices);
    }
    let _ = io::stdout().write_all(stdout.as_bytes());
    ExitCode::from(status)
}
