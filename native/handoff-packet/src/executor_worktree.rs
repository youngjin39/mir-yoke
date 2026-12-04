//! Explicit Git dispatch worktrees and local evidence. This module does not route execution.
//!
//! Private evidence files use Unix 0600. On Windows, `icacls` resets inherited ACLs,
//! removes inheritance and grants only the current `whoami` account full control
//! before any content is written. A new empty file briefly inherits its parent's
//! ACL; failures to establish or verify the private ACL fail closed. Windows
//! requires those system utilities; Unix requires a supported O_NOFOLLOW constant.
//! Selected roots resolve directory aliases once, including terminal links;
//! descendant checks reject existing symlinks/reparse points. Callers must keep
//! ancestor directories under their control for Git operations. Unix artifact
//! writes reuse descriptor-relative mkdir and private opens so a replaced
//! parent cannot redirect writes outside the selected artifact container.
use crate::{
    adoption_fs::{Identity, directory_identity},
    executor_local::LocalConfig,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fmt, fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    PathIo {
        kind: &'static str,
        message: String,
        error: io::Error,
    },
    Git {
        code: Option<i32>,
        stderr: String,
        command: Option<Vec<String>>,
    },
    Invalid(String),
    Local(crate::executor_local::Error),
    Redaction(crate::Error),
}
impl Error {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Io(e) if e.raw_os_error().is_none() => io_kind(e.kind()),
            Self::Io(_) => "OSError",
            Self::PathIo { kind, .. } => kind,
            Self::Json(_) => "JSONDecodeError",
            Self::Git { .. } => "CalledProcessError",
            Self::Invalid(_) => "ValueError",
            Self::Local(e) => e.kind(),
            Self::Redaction(_) => "ValueError",
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::PathIo { message, .. } => f.write_str(message),
            Self::Json(e) => e.fmt(f),
            Self::Git {
                code,
                stderr,
                command,
                ..
            } => {
                if let Some(command) = command {
                    write!(
                        f,
                        "Command '{}' returned non-zero exit status {}.",
                        crate::executor_execute::list_repr(command),
                        code.unwrap_or(1)
                    )
                } else {
                    write!(f, "git failed ({code:?}): {stderr}")
                }
            }
            Self::Invalid(e) => f.write_str(e),
            Self::Local(e) => e.fmt(f),
            Self::Redaction(e) => write!(f, "redaction failed: {e:?}"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) | Self::PathIo { error: e, .. } => Some(e),
            Self::Json(e) => Some(e),
            Self::Local(e) => Some(e),
            Self::Git { .. } | Self::Invalid(_) | Self::Redaction(_) => None,
        }
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Self::Redaction(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct DispatchWorktree {
    pub dispatch_id: String,
    pub main_repo_root: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base_commit: String,
    pub brief_path: PathBuf,
    pub status_path: PathBuf,
    pub result_path: PathBuf,
    // Ownership is held by the returned handle, never inferred from a pathname.
    auto_temp_base: Option<(PathBuf, Identity)>,
    artifact_selection: Option<DispatchPath>,
    repo: DispatchPath,
    tree: DispatchPath,
    tree_identity: Identity,
}

/// Caller spelling is the source of every displayed descendant. The selected
/// path is pinned once and used only for I/O and containment, never diagnostics.
#[derive(Debug, Clone)]
pub(crate) struct DispatchPath {
    pub(crate) caller: PathBuf,
    pub(crate) io: PathBuf,
}
impl DispatchPath {
    pub(crate) fn root(caller: &Path) -> Result<Self> {
        // Python constructs Path before str() for Git argv; keep aliases intact.
        #[cfg(windows)]
        let caller = &caller.components().collect::<PathBuf>();
        Ok(Self {
            caller: caller.to_owned(),
            io: selected_root(caller)?,
        })
    }
    pub(crate) fn file(caller: &Path) -> Result<Self> {
        let parent = caller.parent().unwrap_or(Path::new("."));
        let name = caller
            .file_name()
            .ok_or_else(|| Error::Invalid("missing file name".into()))?;
        Ok(Self::root(parent)?.join(name))
    }
    pub(crate) fn join(&self, suffix: impl AsRef<Path>) -> Self {
        Self {
            caller: self.caller.join(&suffix),
            io: self.io.join(suffix),
        }
    }
    fn parent(&self) -> Option<Self> {
        Some(Self {
            caller: self.caller.parent().unwrap_or(&self.caller).to_owned(),
            io: self.io.parent()?.to_owned(),
        })
    }
}
impl DispatchWorktree {
    pub(crate) fn repo(&self) -> &DispatchPath {
        &self.repo
    }
    pub(crate) fn tree(&self) -> &DispatchPath {
        &self.tree
    }
    pub(crate) fn select_artifact_root(&mut self, root: &Path) -> Result<DispatchPath> {
        if let Some(previous) = &self.artifact_selection
            && previous.caller == root
        {
            return Ok(previous.clone());
        }
        let selected = DispatchPath::root(root)?;
        self.artifact_selection = Some(selected.clone());
        Ok(selected)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    pub merged_files: Vec<String>,
    pub skipped: Vec<String>,
}

pub(crate) fn git(root: &DispatchPath, args: &[&OsStr], check: bool) -> Result<Output> {
    git_with_paths(root, args, args, check)
}
fn git_with_paths(
    root: &DispatchPath,
    args: &[&OsStr],
    caller_args: &[&OsStr],
    check: bool,
) -> Result<Output> {
    let out = Command::new("git")
        .arg("-C")
        .arg(&root.io)
        .args(args)
        .output()?;
    if check && !out.status.success() {
        return Err(Error::Git {
            code: out.status.code(),
            command: Some(git_command(&root.caller, caller_args)?),
            stderr: String::from_utf8(out.stderr)
                .map_err(|e| Error::Local(crate::executor_local::Error::Unicode(e)))?,
        });
    }
    Ok(out)
}
fn git_command(root: &Path, args: &[&OsStr]) -> Result<Vec<String>> {
    std::iter::once(OsStr::new("git"))
        .chain(std::iter::once(OsStr::new("-C")))
        .chain(std::iter::once(root.as_os_str()))
        .chain(args.iter().copied())
        .map(|s| {
            s.to_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::Invalid("non UTF-8 Git argument".into()))
        })
        .collect()
}
fn io_kind(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::NotADirectory => "NotADirectoryError",
        io::ErrorKind::IsADirectory => "IsADirectoryError",
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::AlreadyExists => "FileExistsError",
        _ => "OSError",
    }
}
#[cfg(windows)]
pub(crate) fn path_io(error: io::Error, path: &Path) -> Error {
    windows_path_io(error, path, crate::executor_text::IoOperation::Win32)
}
#[cfg(windows)]
fn windows_path_io(
    error: io::Error,
    path: &Path,
    operation: crate::executor_text::IoOperation,
) -> Error {
    if error.raw_os_error().is_none() {
        return Error::Io(error);
    }
    let path = &path.components().collect::<PathBuf>();
    let rendered = crate::adoption_fs::windows_error(
        &error,
        Some(path),
        None,
        operation,
        crate::executor_text::FilenameArgument::Str,
    );
    let (class, text) = rendered.split_once(": ").unwrap_or(("OSError", &rendered));
    let kind = match class {
        "FileNotFoundError" => "FileNotFoundError",
        "PermissionError" => "PermissionError",
        "FileExistsError" => "FileExistsError",
        "NotADirectoryError" => "NotADirectoryError",
        _ => "OSError",
    };
    Error::PathIo {
        kind,
        message: text.into(),
        error,
    }
}
#[cfg(not(windows))]
pub(crate) fn path_io(error: io::Error, path: &Path) -> Error {
    if error.raw_os_error().is_none() {
        return Error::Io(error);
    }
    Error::PathIo {
        kind: if path.to_str().is_some() {
            io_kind(error.kind())
        } else {
            "ValueError"
        },
        message: crate::executor_brief_profile::python_os_error_message(&error, path),
        error,
    }
}
fn git_text(root: &DispatchPath, args: &[&str]) -> Result<String> {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    String::from_utf8(git(root, &args, true)?.stdout)
        .map_err(|_| Error::Invalid("non UTF-8 Git output".into()))
}
fn identifier(id: &str) -> Result<()> {
    if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\', '\0']) {
        return Err(Error::Invalid(
            "dispatch_id must be a single path component".into(),
        ));
    }
    Ok(())
}
fn absolute(path: &Path) -> Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            _ => out.push(c.as_os_str()),
        }
    }
    Ok(out)
}
// Resolve only the caller-selected boundary, preserving checks on descendants.
// A missing root is rebuilt beneath its nearest existing ancestor. Existing
// terminal directory aliases resolve here too; other terminal links retain the
// existing guard refusal.
pub(crate) fn selected_root(path: &Path) -> Result<PathBuf> {
    let path = absolute(path)?;
    let mut ancestor = path.as_path();
    let mut missing = Vec::new();
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                #[cfg(windows)]
                let link = {
                    use std::os::windows::fs::MetadataExt;
                    meta.file_attributes() & 0x400 != 0
                };
                #[cfg(not(windows))]
                let link = meta.file_type().is_symlink();
                if missing.is_empty() && link {
                    if let Ok(resolved) = fs::canonicalize(ancestor)
                        && resolved.is_dir()
                    {
                        return Ok(crate::supply::plain(resolved));
                    }
                    return Err(Error::Invalid(format!(
                        "symlink/reparse point rejected: {}",
                        ancestor.display()
                    )));
                }
                let mut resolved = crate::supply::plain(fs::canonicalize(ancestor)?);
                for component in missing.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            // A file ancestor does not prevent selecting the path. Like the
            // reference, fail when the event directory is created, after the
            // provider and status hooks; writes still reject replaced links.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                missing.push(
                    ancestor
                        .file_name()
                        .ok_or_else(|| Error::Invalid("missing selected root ancestor".into()))?
                        .to_owned(),
                );
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| Error::Invalid("missing selected root parent".into()))?;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn reject_links(path: &DispatchPath) -> Result<()> {
    let mut ancestors = vec![path.clone()];
    while let Some(parent) = ancestors.last().and_then(DispatchPath::parent) {
        ancestors.push(parent);
    }
    for ancestor in ancestors.iter().rev() {
        match fs::symlink_metadata(&ancestor.io) {
            Ok(meta) => {
                #[cfg(windows)]
                let link = {
                    use std::os::windows::fs::MetadataExt;
                    meta.file_attributes() & 0x400 != 0
                };
                #[cfg(not(windows))]
                let link = meta.file_type().is_symlink();
                if link {
                    return Err(Error::Invalid(format!(
                        "symlink/reparse point rejected: {}",
                        ancestor.caller.display()
                    )));
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
fn ensure_dir(path: &DispatchPath) -> Result<()> {
    reject_links(path)?;
    #[cfg(unix)]
    {
        let selected = absolute(&path.io)?;
        let mut current = PathBuf::from("/");
        for component in selected
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
        {
            current.push(component.as_os_str());
            match crate::adoption_fs::mkdir(Path::new("/"), &current, 0o777) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if current == selected && !fs::metadata(&current)?.is_dir() {
                        return Err(path_io(e, &path.caller));
                    }
                }
                Err(e) => return Err(path_io(e, &path.caller)),
            }
        }
    }
    #[cfg(windows)]
    match fs::create_dir(&path.io) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // pathlib.mkdir(parents=True) reports the ancestor that refused mkdir.
            if let Some(parent) = path.parent() {
                ensure_dir(&parent)?;
            }
            if let Err(e) = fs::create_dir(&path.io)
                && !path.io.is_dir()
            {
                return Err(path_io(e, &path.caller));
            }
        }
        Err(e) if !path.io.is_dir() => return Err(path_io(e, &path.caller)),
        Err(_) => {}
    }
    #[cfg(not(any(unix, windows)))]
    fs::create_dir_all(&path.io).map_err(|e| path_io(e, &path.caller))?;
    reject_links(path)
}

#[cfg(unix)]
fn nofollow(options: &mut fs::OpenOptions) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    const FLAG: i32 = 0x100;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const FLAG: i32 = 0x20000;
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "linux",
        target_os = "android"
    ))]
    {
        options.custom_flags(FLAG).mode(0o600);
        Ok(())
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        let _ = options;
        Err(Error::Invalid(
            "O_NOFOLLOW unsupported on this target".into(),
        ))
    }
}
#[cfg(windows)]
fn nofollow(options: &mut fs::OpenOptions) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    Ok(())
}
#[cfg(not(any(unix, windows)))]
fn nofollow(_: &mut fs::OpenOptions) -> Result<()> {
    Err(Error::Invalid(
        "private evidence unsupported on this target".into(),
    ))
}

fn private(file: &fs::File, _path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    {
        let _ = file;
        let output = Command::new("whoami").output()?;
        if !output.status.success() {
            return Err(Error::Invalid(
                "cannot identify private evidence owner".into(),
            ));
        }
        let owner = String::from_utf8(output.stdout)
            .map_err(|_| Error::Invalid("non UTF-8 Windows account name".into()))?;
        let owner = owner.trim();
        if owner.is_empty() {
            return Err(Error::Invalid("empty Windows account name".into()));
        }
        let grant = format!("{owner}:(F)");
        for args in [
            vec!["/reset"],
            vec!["/inheritance:r", "/grant:r", grant.as_str()],
            vec!["/verify"],
        ] {
            let output = Command::new("icacls").arg(_path).args(args).output()?;
            if !output.status.success() {
                return Err(Error::Invalid(
                    "cannot establish/verify private Windows evidence ACL".into(),
                ));
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        return Err(Error::Invalid(
            "private evidence unsupported on this target".into(),
        ));
    }
    Ok(())
}
fn read_artifact_text(path: &DispatchPath) -> Result<String> {
    read_text_inner(path, true)
}
fn read_text(path: &DispatchPath) -> Result<String> {
    read_text_inner(path, false)
}
fn read_text_inner(path: &DispatchPath, artifact: bool) -> Result<String> {
    reject_links(path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    nofollow(&mut options)?;
    let mut file = options.open(&path.io).map_err(|e| read_error(e, path))?;
    // Python artifact persistence wraps the opened descriptor with os.fdopen;
    // its directory error names the integer descriptor, not the source path.
    #[cfg(unix)]
    if artifact && file.metadata()?.is_dir() {
        use std::os::fd::AsRawFd;
        return Err(Error::Invalid(format!(
            "[Errno {}] {}: {}",
            libc::EISDIR,
            crate::executor_brief_profile::python_os_error_text(&io::Error::from_raw_os_error(
                libc::EISDIR
            )),
            file.as_raw_fd()
        )));
    }
    #[cfg(not(unix))]
    let _ = artifact;
    finish_read(path, &mut file)
}
fn read_error(error: io::Error, _path: &DispatchPath) -> Error {
    // Missing evidence is deliberately degraded by status/artifact callers.
    #[cfg(windows)]
    if error.kind() != io::ErrorKind::NotFound {
        return windows_path_io(
            error,
            &_path.caller,
            crate::executor_text::IoOperation::Read,
        );
    }
    Error::Io(error)
}
fn finish_read(path: &DispatchPath, file: &mut fs::File) -> Result<String> {
    regular_file(file)?;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|e| read_error(e, path))?;
    Ok(text)
}
fn regular_file(file: &fs::File) -> Result<()> {
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(Error::Invalid("opened reparse point rejected".into()));
        }
    }
    if !meta.is_file() {
        return Err(Error::Invalid("expected regular evidence file".into()));
    }
    Ok(())
}

// Registry sanitization deliberately truncates job summaries. Evidence redaction
// uses the same credential grammar without that summary-only truncation.
pub fn redact_secret_like_content(text: &str) -> Result<String> {
    fn replace(pattern: &str, text: &str, replacement: &str) -> Result<String> {
        let mut out = String::new();
        let mut end = 0;
        for m in crate::captures(pattern, text, true)? {
            out.push_str(&text[end..m.start]);
            out.push_str(replacement);
            end = m.end;
        }
        out.push_str(&text[end..]);
        Ok(out)
    }
    let mut text = replace(
        r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----(?s:.)*?(?:-----END (?:[A-Z0-9 ]+ )?PRIVATE KEY-----|\z)",
        text,
        "[REDACTED_PRIVATE_KEY]",
    )?;
    let pattern = format!(
        r#"\b({SECRET_NAME})(["']?)(\s*(?:=|:)\s*)("[^"]*"|'[^']*'|(?:(?:bearer|basic)\s+)?[^\s,;]+)"#
    );
    let mut out = String::new();
    let mut end = 0;
    for m in crate::captures(&pattern, &text, true)? {
        out.push_str(&text[end..m.start]);
        let group = |i: usize| m.groups[i].as_deref().unwrap_or("");
        out.push_str(group(1));
        if group(2).is_empty() {
            out.push_str("=[REDACTED]");
        } else {
            out.push_str(group(2));
            out.push_str(group(3));
            let quote = group(4).chars().next().filter(|c| matches!(c, '\'' | '"'));
            if let Some(c) = quote {
                out.push(c);
            }
            out.push_str("[REDACTED]");
            if let Some(c) = quote {
                out.push(c);
            }
        }
        end = m.end;
    }
    out.push_str(&text[end..]);
    text = replace(r"\bbearer\s+[^\s,;]+", &out, "Bearer [REDACTED]")?;
    replace(
        r"\b(?:sk[-_](?:proj[-_]|svcacct[-_]|ant[-_])?[a-z0-9_-]{12,}|(?:gh[pousr]|github_pat)_[a-z0-9_]{20,}|xox[baprs]-[a-z0-9-]{12,}|AKIA[A-Z0-9]{16}|AIza[0-9A-Za-z_-]{20,})",
        &text,
        "[REDACTED_TOKEN]",
    )
}
const SECRET_NAME: &str = r"(?:[a-z0-9]+[_-])*(?:api[_-]?key|access[_-]?key|authorization|bearer|password|secret|token)(?:[_-]?key)?";
pub fn redact_structured_value(value: &Value) -> Result<Value> {
    Ok(match value {
        Value::String(s) => Value::String(redact_secret_like_content(s)?),
        Value::Array(a) => Value::Array(
            a.iter()
                .map(redact_structured_value)
                .collect::<Result<_>>()?,
        ),
        Value::Object(o) => {
            let mut out = serde_json::Map::new();
            for (k, v) in o {
                let secret = v.as_str().is_some_and(|s| !s.is_empty())
                    && crate::has(&format!("^(?:{SECRET_NAME})$"), k, true)?;
                out.insert(
                    k.clone(),
                    if secret {
                        json!("[REDACTED]")
                    } else {
                        redact_structured_value(v)?
                    },
                );
            }
            Value::Object(out)
        }
        _ => value.clone(),
    })
}

pub fn write_private_text(path: &Path, text: &str, redact: bool) -> Result<()> {
    let text = if redact {
        redact_secret_like_content(text)?
    } else {
        text.to_owned()
    };
    private_write(&DispatchPath::file(path)?, &text, false)
}
#[cfg(not(windows))]
fn private_write(path: &DispatchPath, text: &str, append: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        reject_links(&parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    // Do not truncate before checking the opened file and establishing its ACL.
    nofollow(&mut options)?;
    let mut file = options
        .open(&path.io)
        .map_err(|e| path_io(e, &path.caller))?;
    regular_file(&file)?;
    private(&file, &path.io)?;
    if append {
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::End(0))?;
    } else {
        file.set_len(0)?;
    }
    file.write_all(text.as_bytes())?;
    Ok(())
}
#[cfg(windows)]
fn private_write(path: &DispatchPath, text: &str, append: bool) -> Result<()> {
    reject_links(path)?;
    let mut content = String::new();
    if append {
        match read_text(path) {
            Ok(old) => content = old,
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    content.push_str(text);
    let parent = path
        .parent()
        .ok_or_else(|| Error::Invalid("missing private evidence parent".into()))?;
    // Reset only a fresh empty file. Existing sensitive evidence retains its
    // protected ACL throughout replacement, including when ACL setup fails.
    for _ in 0..100 {
        let temp = parent.io.join(format!(
            ".mir-private-{}-{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        nofollow(&mut options)?;
        let mut file = match options.open(&temp) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(windows_path_io(
                    e,
                    &path.caller,
                    crate::executor_text::IoOperation::Handle,
                ));
            }
        };
        let result = (|| {
            regular_file(&file)?;
            private(&file, &temp)?;
            file.write_all(content.as_bytes())?;
            file.sync_all()?;
            drop(file);
            reject_links(path)?;
            fs::rename(&temp, &path.io).map_err(|e| {
                windows_path_io(e, &path.caller, crate::executor_text::IoOperation::Handle)
            })?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        return result;
    }
    Err(Error::Invalid(
        "cannot allocate private evidence replacement".into(),
    ))
}
pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    write_json_contained(&DispatchPath::file(path)?, value)
}
fn write_json_contained(path: &DispatchPath, value: &Value) -> Result<()> {
    let text = crate::executor_ledger_json::render(
        r#"{"dispatch_id":null,"state":null,"base_commit":null}"#,
        &redact_structured_value(value)?,
    )
    .map_err(Error::Invalid)?;
    private_write(path, &text, false)
}
// The existing validated layout reader retains nested insertion order. Compact
// only whitespace outside strings using Python json.dumps default separators.
pub(crate) fn compact_json(original: &str) -> Result<String> {
    let value = redact_structured_value(&serde_json::from_str(original)?)?;
    let pretty = crate::executor_ledger_json::render(original, &value).map_err(Error::Invalid)?;
    let mut out = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for c in pretty.chars() {
        if quoted {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
        } else {
            match c {
                '"' => {
                    quoted = true;
                    out.push(c);
                }
                ',' | ':' => {
                    out.push(c);
                    out.push(' ');
                }
                ' ' | '\t' | '\r' | '\n' => {}
                _ => out.push(c),
            }
        }
    }
    Ok(out)
}
pub fn secure_write(path: &Path, text: &str, append: bool) -> Result<()> {
    secure_write_contained(&DispatchPath::file(path)?, text, append)
}

// Callers select the root before mutable hooks; descendants never resolve again.
pub(crate) fn secure_write_contained(path: &DispatchPath, text: &str, append: bool) -> Result<()> {
    reject_links(path)?;
    let text = match path.io.extension().and_then(OsStr::to_str) {
        Some("json") => compact_json(text)? + "\n",
        Some("jsonl") => {
            let mut result = String::new();
            for line in text.lines().filter(|line| !line.trim().is_empty()) {
                result.push_str(&compact_json(line)?);
                result.push('\n');
            }
            result
        }
        _ => redact_secret_like_content(text)?,
    };
    if let Some(parent) = path.parent() {
        ensure_dir(&parent)?;
    }
    #[cfg(unix)]
    {
        // Each traversal refuses replaced ancestors; writes use the pinned
        // descriptor rather than reinterpreting a validated pathname.
        let root = Path::new("/");
        let parent =
            crate::adoption_fs::parent(root, &path.io).map_err(|e| path_io(e, &path.caller))?;
        let mut file = parent
            .open_private(append)
            .map_err(|e| path_io(e, &path.caller))?;
        regular_file(&file)?;
        private(&file, &path.io)?;
        if !append {
            file.set_len(0)?;
        }
        file.write_all(text.as_bytes())?;
        Ok(())
    }
    #[cfg(not(unix))]
    private_write(path, &text, append)
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
fn temp_base() -> Result<PathBuf> {
    // macOS exposes its OS temporary directory through the /var -> /private/var
    // alias. Resolve that selected root once; descendants still reject links.
    let root = selected_root(&std::env::temp_dir())?;
    reject_links(&DispatchPath {
        caller: root.clone(),
        io: root.clone(),
    })?;
    for _ in 0..100 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Invalid("system clock predates epoch".into()))?
            .as_nanos();
        let path = root.join(format!(
            "mir-wt-{}-{nanos}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
                }
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Invalid(
        "cannot allocate unique worktree temporary directory".into(),
    ))
}

pub fn create_dispatch_worktree(
    main_repo_root: &Path,
    dispatch_id: &str,
    base_commit: &str,
    brief_text: &str,
    worktrees_root: Option<&Path>,
) -> Result<DispatchWorktree> {
    identifier(dispatch_id)?;
    let root = DispatchPath::root(main_repo_root)?;
    reject_links(&root)?;
    let base_sha = git_text(
        &root,
        &["rev-parse", "--verify", "--end-of-options", base_commit],
    )?
    .trim()
    .to_owned();
    let auto_temp_base = if worktrees_root.is_none() {
        let path = temp_base()?;
        let identity = directory_identity(&path)?;
        Some((path, identity))
    } else {
        None
    };
    let parent = match (worktrees_root, auto_temp_base.as_ref()) {
        (Some(path), _) => DispatchPath::root(path)?,
        (None, Some((path, _))) => DispatchPath {
            caller: path.clone(),
            io: path.clone(),
        },
        _ => return Err(Error::Invalid("missing worktree root".into())),
    };
    ensure_dir(&parent)?;
    let path = parent.join(dispatch_id);
    reject_links(&path)?;
    let branch = format!("mir-dispatch/{dispatch_id}");
    let args = [
        OsStr::new("worktree"),
        OsStr::new("add"),
        OsStr::new("-b"),
        OsStr::new(&branch),
        path.io.as_os_str(),
        OsStr::new(&base_sha),
    ];
    let caller_args = [
        OsStr::new("worktree"),
        OsStr::new("add"),
        OsStr::new("-b"),
        OsStr::new(&branch),
        path.caller.as_os_str(),
        OsStr::new(&base_sha),
    ];
    if let Err(e) = git_with_paths(&root, &args, &caller_args, true) {
        if let Some((temp, identity)) = auto_temp_base
            && check_cleanup_identity(&temp, &temp, identity)?
        {
            let _ = fs::remove_dir_all(temp);
        }
        return Err(e);
    }
    let tree_identity = directory_identity(&path.io)?;
    let dispatch_dir = path.join(".mir-dispatch");
    let wt = DispatchWorktree {
        dispatch_id: dispatch_id.to_owned(),
        main_repo_root: root.caller.clone(),
        brief_path: dispatch_dir.caller.join("brief.md"),
        status_path: dispatch_dir.caller.join("status.json"),
        result_path: dispatch_dir.caller.join("result.json"),
        path: path.caller.clone(),
        branch,
        base_commit: base_sha,
        auto_temp_base,
        artifact_selection: None,
        repo: root,
        tree: path,
        tree_identity,
    };
    let setup = (|| {
        let profile = wt.repo.join(".mir/repo-profile.toml");
        reject_links(&profile)?;
        match fs::metadata(&profile.io) {
            Ok(meta) if meta.is_file() => {
                let destination = wt.tree.join(".mir/repo-profile.toml");
                ensure_dir(
                    &destination
                        .parent()
                        .ok_or_else(|| Error::Invalid("missing profile parent".into()))?,
                )?;
                reject_links(&destination)?;
                // Text is not interpreted; profile bytes and ordinary file permissions survive.
                fs::copy(&profile.io, &destination.io)?;
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        ensure_dir(&dispatch_dir)?;
        private_write(
            &wt.tree.join(".mir-dispatch/brief.md"),
            &redact_secret_like_content(brief_text)?,
            false,
        )?;
        write_json_contained(
            &wt.tree.join(".mir-dispatch/status.json"),
            &json!({"dispatch_id": dispatch_id, "state":"created", "base_commit":wt.base_commit}),
        )
    })();
    setup?;
    Ok(wt)
}

pub fn write_status(worktree: &DispatchWorktree, state: &str, fields: &Value) -> Result<()> {
    let text = match read_text(&worktree.tree.join(".mir-dispatch/status.json")) {
        Ok(text) => text,
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut data = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&text)?
    };
    let data_object = data
        .as_object_mut()
        .ok_or_else(|| Error::Invalid("expected JSON object in status".into()))?;
    data_object.insert("state".into(), json!(state));
    for (key, value) in fields
        .as_object()
        .ok_or_else(|| Error::Invalid("status fields must be an object".into()))?
    {
        data_object.insert(key.clone(), value.clone());
    }
    // Preserve the original dictionary order and append newly supplied fields
    // in the order used by the Python state transitions.
    let original = if text.trim().is_empty() {
        "{}"
    } else {
        text.trim()
    };
    let mut layout = original
        .strip_suffix('}')
        .ok_or_else(|| Error::Invalid("expected JSON object in status".into()))?
        .to_owned();
    let mut separator = if layout.trim_end().ends_with('{') {
        ""
    } else {
        ","
    };
    for key in ["state", "reason", "attempt", "attempts"]
        .into_iter()
        .chain(
            fields
                .as_object()
                .into_iter()
                .flat_map(|fields| fields.keys().map(String::as_str)),
        )
    {
        if key == "state" || fields.get(key).is_some() {
            layout.push_str(separator);
            layout.push_str(&serde_json::to_string(key)?);
            layout.push_str(":null");
            separator = ",";
        }
    }
    layout.push('}');
    let text = crate::executor_ledger_json::render(&layout, &redact_structured_value(&data)?)
        .map_err(Error::Invalid)?;
    private_write(
        &worktree.tree.join(".mir-dispatch/status.json"),
        &text,
        false,
    )
}

/// Inspect only the explicitly supplied worktree; no consumer discovery.
pub fn inspect_worktree(worktree: &DispatchWorktree) -> Result<Value> {
    reject_links(&worktree.tree)?;
    Ok(json!({
        "dispatch_id":worktree.dispatch_id, "branch":worktree.branch,
        "base_commit":worktree.base_commit,
        "head":git_text(&worktree.tree, &["rev-parse", "HEAD"])?.trim(),
        "status":git_text(&worktree.tree, &["status", "--porcelain=v1", "-z"])?
    }))
}

fn check_cleanup_identity(path: &Path, caller: &Path, expected: Identity) -> Result<bool> {
    match directory_identity(path) {
        Ok(actual) if actual == expected => Ok(true),
        // A previous cleanup or explicit removal may already have removed it.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
        Ok(_) => Err(Error::Invalid(format!(
            "cleanup directory was replaced: {}",
            caller.display()
        ))),
    }
}

pub fn cleanup_worktree(worktree: &DispatchWorktree, delete_branch: bool) -> Result<()> {
    reject_links(&worktree.tree)?;
    // Git validates the .git file, which can survive a directory substitution.
    check_cleanup_identity(
        &worktree.tree.io,
        &worktree.tree.caller,
        worktree.tree_identity,
    )?;
    if let Some((temp, identity)) = &worktree.auto_temp_base {
        check_cleanup_identity(temp, temp, *identity)?;
    }
    let removal = git(
        &worktree.repo,
        &[
            OsStr::new("worktree"),
            OsStr::new("remove"),
            OsStr::new("--force"),
            worktree.tree.io.as_os_str(),
        ],
        false,
    )?;
    if !removal.status.success() && worktree.tree.io.try_exists()? {
        return Err(Error::Git {
            code: removal.status.code(),
            command: Some(git_command(
                &worktree.repo.caller,
                &[
                    OsStr::new("worktree"),
                    OsStr::new("remove"),
                    OsStr::new("--force"),
                    worktree.tree.caller.as_os_str(),
                ],
            )?),
            stderr: String::from_utf8(removal.stderr)
                .map_err(|_| Error::Invalid("non UTF-8 Git error".into()))?,
        });
    }
    git(
        &worktree.repo,
        &[OsStr::new("worktree"), OsStr::new("prune")],
        false,
    )?;
    if delete_branch {
        // Probe the exact ref so absent branches are benign regardless of Git locale.
        let reference = format!("refs/heads/{}", worktree.branch);
        let exists = git(
            &worktree.repo,
            &[
                OsStr::new("show-ref"),
                OsStr::new("--verify"),
                OsStr::new("--quiet"),
                OsStr::new(&reference),
            ],
            false,
        )?;
        if exists.status.success() {
            git_text(&worktree.repo, &["branch", "-D", &worktree.branch])?;
        } else if exists.status.code() != Some(1) {
            return Err(Error::Git {
                code: exists.status.code(),
                command: None,
                stderr: String::from_utf8(exists.stderr)
                    .map_err(|_| Error::Invalid("non UTF-8 Git error".into()))?,
            });
        }
    }
    if let Some((temp, identity)) = &worktree.auto_temp_base {
        check_cleanup_identity(temp, temp, *identity)?;
        match fs::remove_dir(temp) {
            Ok(()) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub fn merge_result(
    worktree: &DispatchWorktree,
    source_commit: Option<&str>,
    approved_files: Option<&[String]>,
    allow_harness_self_modify: bool,
) -> Result<MergeOutcome> {
    let source = match source_commit {
        Some(s) => s.to_owned(),
        None => git_text(&worktree.tree, &["rev-parse", "HEAD"])?
            .trim()
            .to_owned(),
    };
    let changed;
    let files = match approved_files {
        Some(files) => files,
        None => {
            changed = git_text(
                &worktree.repo,
                &[
                    "diff",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    &worktree.base_commit,
                    &source,
                ],
            )?
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
            &changed
        }
    };
    let mut outcome = MergeOutcome {
        merged_files: vec![],
        skipped: vec![],
    };
    for path in files {
        let denied = path != "tasks/tdd.json"
            && [".claude/", ".ai-harness/", "config/", "docs/", "tasks/"]
                .iter()
                .any(|prefix| path.starts_with(prefix));
        let lifted = allow_harness_self_modify
            && [".claude/", ".ai-harness/", "config/", "docs/"]
                .iter()
                .any(|prefix| path.starts_with(prefix));
        if path == "tasks/plan.md" || (denied && !lifted) {
            outcome.skipped.push(path.clone());
            continue;
        }
        if Path::new(path).is_absolute()
            || Path::new(path)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            || path.contains('\0')
        {
            return Err(Error::Invalid(
                "merge path must stay inside repository".into(),
            ));
        }
        let exists = git_text(
            &worktree.repo,
            &[
                "--literal-pathspecs",
                "ls-tree",
                "-z",
                "--name-only",
                &source,
                "--",
                path,
            ],
        )?;
        if exists.is_empty() {
            git_text(&worktree.repo, &["--literal-pathspecs", "rm", "--", path])?;
        } else {
            git_text(
                &worktree.repo,
                &["--literal-pathspecs", "checkout", &source, "--", path],
            )?;
        }
        outcome.merged_files.push(path.clone());
    }
    Ok(outcome)
}

pub fn child_env(
    main_repo_root: &Path,
    source_env: &BTreeMap<String, String>,
    filter_credentials: bool,
) -> Result<BTreeMap<String, String>> {
    let config = LocalConfig::load(main_repo_root).map_err(Error::Local)?;
    if !filter_credentials && !config.child_env_filter() {
        return Ok(source_env.clone());
    }
    const KEYS: &[&str] = &[
        "CODEX_BIN",
        "CODEX_EVENTS_FILE",
        "CODEX_HOME",
        "CODEX_REAL_BIN",
        "COLORTERM",
        "HOME",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LOGNAME",
        "NO_COLOR",
        "PATH",
        "SHELL",
        "TERM",
        "TMPDIR",
        "USER",
        "MIR_CODEX_SESSION_ID",
        "MIR_CODEX_MAIN",
        "MIR_DISPATCH_FALLBACK_DEPTH",
        "MIR_SUB_AGENT_POLICY",
    ];
    let mut env: BTreeMap<_, _> = source_env
        .iter()
        .filter(|(k, _)| KEYS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if let Some(extras) = config.raw().get("child_env_extra_keys") {
        let extras = match extras {
            Value::Array(a) => a
                .iter()
                .map(|v| {
                    v.as_str().ok_or_else(|| {
                        Error::Invalid("child_env_extra_keys entries must be strings".into())
                    })
                })
                .collect::<Result<Vec<_>>>()?,
            Value::String(s) => {
                for key in s.chars().map(|c| c.to_string()) {
                    if let Some(v) = source_env.get(&key) {
                        env.insert(key, v.clone());
                    }
                }
                return Ok(env);
            }
            Value::Object(o) => o.keys().map(String::as_str).collect(),
            _ => {
                return Err(Error::Invalid(
                    "child_env_extra_keys must be iterable".into(),
                ));
            }
        };
        for key in extras {
            if let Some(value) = source_env.get(key) {
                env.insert(key.to_owned(), value.clone());
            }
        }
    }
    Ok(env)
}
pub fn dispatch_env(
    main_repo_root: &Path,
    source_env: &BTreeMap<String, String>,
    session_id: Option<&str>,
    filter_credentials: bool,
) -> Result<BTreeMap<String, String>> {
    let mut env = child_env(main_repo_root, source_env, filter_credentials)?;
    let path = absolute(&main_repo_root.join("tasks/codex-exec-events.jsonl"))?;
    env.insert(
        "CODEX_EVENTS_FILE".into(),
        path.to_str()
            .ok_or_else(|| Error::Invalid("non UTF-8 event path".into()))?
            .into(),
    );
    if let Some(session) = session_id {
        env.insert("MIR_CODEX_SESSION_ID".into(), session.into());
    }
    Ok(env)
}

pub fn persist_dispatch_artifacts(
    worktree: &DispatchWorktree,
    main_repo_root: &Path,
    artifacts_root: Option<&Path>,
) -> Result<PathBuf> {
    identifier(&worktree.dispatch_id)?;
    let root = match artifacts_root {
        Some(root) => match &worktree.artifact_selection {
            Some(selected) if selected.caller == root => selected.clone(),
            _ => DispatchPath::root(root)?,
        },
        None if main_repo_root == worktree.main_repo_root => worktree.repo.join("tasks/dispatch"),
        None => DispatchPath::root(main_repo_root)?.join("tasks/dispatch"),
    };
    let destination = root.join(&worktree.dispatch_id);
    ensure_dir(&destination)?;
    let source = worktree.tree.join(".mir-dispatch");
    reject_links(&source)?;
    match fs::metadata(&source.io) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(destination.caller),
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_dir() => {
            return Err(Error::Invalid(
                "dispatch evidence must be a directory".into(),
            ));
        }
        Ok(_) => {}
    }
    for filename in [
        "reviewer.json",
        "brief.md",
        "status.json",
        "result.json",
        "events.jsonl",
        "dispatch-events.jsonl",
    ] {
        let text = match read_artifact_text(&source.join(filename)) {
            Ok(text) => text,
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        secure_write_contained(&destination.join(filename), &text, false)?;
    }
    Ok(destination.caller)
}

#[cfg(all(test, unix))]
mod containment_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn non_utf8_path_io_preserves_error_kind_and_source() {
        use std::{error::Error as _, os::unix::ffi::OsStrExt};

        let path = Path::new(OsStr::from_bytes(b"evidence-\xff"));
        let error = path_io(io::Error::from_raw_os_error(libc::EISDIR), path);
        assert_eq!(error.kind(), "ValueError");
        assert_eq!(
            error.to_string(),
            format!(
                r"[Errno {}] Is a directory: 'evidence-\udcff'",
                libc::EISDIR
            )
        );
        let source = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
        assert_eq!(source.raw_os_error(), Some(libc::EISDIR));
    }

    #[test]
    fn artifact_parent_swap_refuses_before_external_effect() {
        let scratch = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(scratch.path()).unwrap();
        let container = root.join("container");
        let outside = root.join("outside");
        fs::create_dir(&container).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("canary"), "unchanged").unwrap();
        let selected = DispatchPath::root(&container.join("artifacts")).unwrap();
        fs::remove_dir(&container).unwrap();
        symlink(&outside, &container).unwrap();
        let result = secure_write_contained(&selected.join("job/events.jsonl"), "{}", true);
        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(outside.join("canary")).unwrap(),
            "unchanged"
        );
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }
    #[test]
    fn artifact_alias_retarget_keeps_selected_container_for_persistence() {
        let scratch = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(scratch.path()).unwrap();
        let inside = root.join("inside");
        let outside = root.join("outside");
        fs::create_dir(&inside).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("canary"), "unchanged").unwrap();
        let alias = root.join("artifacts");
        symlink(&inside, &alias).unwrap();
        fs::create_dir(root.join("tree")).unwrap();
        let mut worktree = DispatchWorktree {
            dispatch_id: "job".into(),
            main_repo_root: root.clone(),
            path: root.join("tree"),
            branch: "unused".into(),
            base_commit: "unused".into(),
            brief_path: root.join("brief"),
            status_path: root.join("status"),
            result_path: root.join("result"),
            auto_temp_base: None,
            artifact_selection: None,
            repo: DispatchPath::root(&root).unwrap(),
            tree: DispatchPath::root(&root.join("tree")).unwrap(),
            tree_identity: directory_identity(&root.join("tree")).unwrap(),
        };
        worktree.select_artifact_root(&alias).unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&outside, &alias).unwrap();
        let destination = persist_dispatch_artifacts(&worktree, &root, Some(&alias)).unwrap();
        assert_eq!(destination, alias.join("job"));
        assert!(inside.join("job").is_dir());
        assert_eq!(
            fs::read_to_string(outside.join("canary")).unwrap(),
            "unchanged"
        );
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }
}

#[cfg(all(test, unix))]
mod spelling_tests {
    use super::*;

    #[test]
    fn nested_alias_path_errors_survive_all_spelling_boundaries() {
        let root = DispatchPath {
            caller: "/repo/alias".into(),
            io: "/repo".into(),
        };
        for file in [
            "trees/d/.mir-dispatch/brief.md",
            "trees/d/.mir-dispatch/status.json",
            "trees/d/.mir-dispatch/reviewer.json",
            "trees/d/.mir-dispatch/dispatch-events.jsonl",
            "events/explicit.jsonl",
            "artifacts/d/dispatch-events.jsonl",
            "artifacts/d",
        ] {
            let path = root.join(file);
            let error = path_io(io::Error::from_raw_os_error(libc::ENOENT), &path.caller);
            assert_eq!(error.kind(), "FileNotFoundError");
            assert_eq!(
                error.to_string(),
                format!("[Errno 2] No such file or directory: '/repo/alias/{file}'")
            );
        }
    }

    #[test]
    fn nested_alias_git_errors_survive_all_spelling_boundaries() {
        for args in [
            vec!["rev-parse", "HEAD"],
            vec!["commit", "-m", "message"],
            vec!["diff", "base", "source"],
            vec![
                "worktree",
                "add",
                "-b",
                "branch",
                "/repo/alias/trees/d",
                "base",
            ],
            vec!["worktree", "remove", "--force", "/repo/alias/trees/d"],
            vec!["branch", "-D", "branch"],
        ] {
            let args: Vec<_> = args.iter().map(OsStr::new).collect();
            let command = git_command(Path::new("/repo/alias"), &args).unwrap();
            let error = Error::Git {
                code: Some(73),
                stderr: "/repo/raw stderr".into(),
                command: Some(command),
            };
            assert_eq!(error.kind(), "CalledProcessError");
            assert!(error.to_string().contains("'/repo/alias'"));
            assert!(!error.to_string().contains("alias/alias"));
            assert!(
                matches!(error, Error::Git { code: Some(73), stderr, .. } if stderr == "/repo/raw stderr")
            );
        }
    }
}

#[cfg(all(test, windows))]
mod windows_error_tests {
    use super::*;

    mod expected {
        use crate as handoff_packet;
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/worktree_errors.rs"
        ));
    }

    #[test]
    fn windows_worktree_errors_match_pinned_python() {
        let records: Value = serde_json::from_str(
            &fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/executor_worktree_errors-windows.json"
            ))
            .expect("run capture_worktree_errors.py on CPython 3.12.13 first"),
        )
        .unwrap();
        assert_eq!(records["os"], "nt");
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        fs::write(root.join("blocked"), "keep").unwrap();
        fs::create_dir(root.join("directory")).unwrap();
        for (name, suffix) in [
            ("mkdir_collision", "blocked"),
            ("blocked_parent", "blocked/child"),
            ("read_directory", "directory"),
            ("status_directory", "directory"),
        ] {
            let path = DispatchPath {
                caller: root.join(suffix),
                io: root.join(suffix),
            };
            let error = if name.starts_with("mkdir") || name == "blocked_parent" {
                ensure_dir(&path).unwrap_err()
            } else {
                read_text(&path).unwrap_err()
            };
            let failed = if name == "blocked_parent" {
                root.join("blocked")
            } else {
                path.caller
            };
            assert_eq!(
                error.to_string(),
                expected::frozen(name, &failed),
                "{name}: {error:?}"
            );
            let expected = &records["records"][name];
            assert_eq!(
                error.kind(),
                expected["class"].as_str().unwrap(),
                "{name}: {error:?}"
            );
        }
    }

    #[test]
    fn windows_private_and_late_read_errors_match_crt() {
        let scratch = tempfile::tempdir().unwrap();
        for mode in ["late-read", "missing", "directory"] {
            let path = DispatchPath {
                caller: scratch.path().join(mode).join("file"),
                io: scratch.path().join(mode).join("file"),
            };
            let error = match mode {
                "late-read" => {
                    fs::create_dir(path.io.parent().unwrap()).unwrap();
                    finish_read(&path, &mut fs::File::create(&path.io).unwrap()).unwrap_err()
                }
                "directory" => {
                    fs::create_dir_all(&path.io).unwrap();
                    private_write(&path, "probe", false).unwrap_err()
                }
                _ => private_write(&path, "probe", false).unwrap_err(),
            };
            let expected = if mode == "missing" {
                format!(
                    "[Errno 2] No such file or directory: {}",
                    expected::path_repr(&path.caller)
                )
            } else {
                expected::frozen("read_directory", &path.caller)
            };
            assert_eq!(error.to_string(), expected, "{mode}: {error:?}");
            assert_eq!(
                error.kind(),
                if mode == "missing" {
                    "FileNotFoundError"
                } else {
                    "PermissionError"
                },
                "{mode}: {error:?}"
            );
        }
    }
}

#[cfg(all(test, unix))]
mod artifact_diagnostic_tests {
    use super::*;

    #[test]
    fn artifact_directory_diagnostic_matches_python_fdopen() {
        let scratch = tempfile::tempdir().unwrap();
        let path = DispatchPath::root(scratch.path())
            .unwrap()
            .join("reviewer.json");
        fs::create_dir(&path.io).unwrap();
        // Only artifact persistence uses Python's fdopen diagnostic.
        assert_eq!(
            read_text(&path).unwrap_err().to_string(),
            "expected regular evidence file"
        );
        let error = read_artifact_text(&path).unwrap_err().to_string();
        let fd = error.strip_prefix("[Errno 21] Is a directory: ").unwrap();
        let fd = fd.parse::<i32>().unwrap();
        assert!(fd >= 0);
        assert_eq!(error, format!("[Errno 21] Is a directory: {fd}"));
    }
}

#[cfg(all(test, unix))]
mod account_worktree {
    use super::*;
    use crate::adoption_fs::{
        Parent, VerifierDirectory, close_descriptors_on_exec, parent, set_mode,
    };
    use crate::executor_process_unix::{nonblocking, signal_group};
    use crate::executor_sweep::{AccountScan, GitMetadataTree, scan_git_metadata};
    use std::{
        fs::File,
        os::{
            fd::AsRawFd,
            unix::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt},
        },
        process::{ExitStatus, Stdio},
        time::{Duration, Instant},
    };

    const GIT: &str = "/usr/bin/git";
    const METADATA_LIMIT: usize = 1024 * 1024;

    type AccountResult<T> = std::result::Result<T, AccountWorktreeFailure>;

    #[derive(Debug)]
    pub(super) enum AccountWorktreeFailure {
        Collision(PathBuf),
        Compatibility(&'static str),
        Unsafe(PathBuf),
        Timeout(&'static str),
        Git(&'static str, Option<i32>),
        Io(io::Error),
        Evidence(Error),
    }

    impl fmt::Display for AccountWorktreeFailure {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Collision(path) => {
                    write!(f, "dispatch destination exists: {}", path.display())
                }
                Self::Compatibility(reason) => {
                    write!(f, "dispatch requires compatibility: {reason}")
                }
                Self::Unsafe(path) => write!(f, "unsafe dispatch path: {}", path.display()),
                Self::Timeout(action) => write!(f, "git {action} timed out"),
                Self::Git(action, code) => write!(f, "git {action} failed ({code:?})"),
                Self::Io(error) => error.fmt(f),
                Self::Evidence(error) => error.fmt(f),
            }
        }
    }

    impl From<io::Error> for AccountWorktreeFailure {
        fn from(error: io::Error) -> Self {
            Self::Io(error)
        }
    }

    impl From<Error> for AccountWorktreeFailure {
        fn from(error: Error) -> Self {
            Self::Evidence(error)
        }
    }

    #[derive(Debug)]
    pub(super) struct AccountWorktreeError {
        pub(super) cause: AccountWorktreeFailure,
        // Named slots that may contain residue, including objects moved from those slots.
        pub(super) left: Vec<PathBuf>,
    }

    #[derive(Debug)]
    pub(super) struct CheckedWorktree {
        pub(super) path: PathBuf,
        pub(super) scratch: PathBuf,
        pub(super) branch: String,
        pub(super) base_commit: String,
        pub(super) identities: (Identity, Identity),
    }

    #[derive(Default)]
    pub(super) struct AccountWorktreeSeams<'a> {
        pub(super) foreign_device: Option<PathBuf>,
        pub(super) add_program: Option<PathBuf>,
        pub(super) add_timeout: Option<Duration>,
        pub(super) before_write: Option<&'a dyn Fn()>,
        pub(super) after_add_spawn: Option<&'a dyn Fn(u32)>,
        pub(super) after_add: Option<&'a dyn Fn(&Path)>,
        pub(super) after_checkout: Option<&'a dyn Fn(&Path)>,
        pub(super) before_evidence: Option<&'a dyn Fn(&Path)>,
    }

    fn exists(entry: &Parent) -> io::Result<bool> {
        match entry.identity() {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn path_exists(path: &Path) -> io::Result<bool> {
        match parent(Path::new("/"), path).and_then(|entry| entry.identity()) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn lock_slot(path: &Path) -> PathBuf {
        let mut lock = path.as_os_str().to_owned();
        lock.push(".lock");
        PathBuf::from(lock)
    }

    fn metadata_bytes(entry: &Parent, path: &Path) -> AccountResult<Vec<u8>> {
        let file = entry.open_file()?;
        let info = file.metadata()?;
        if !info.is_file() || info.nlink() != 1 {
            return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
        }
        let mut bytes = Vec::new();
        file.take(METADATA_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > METADATA_LIMIT {
            return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
        }
        Ok(bytes)
    }

    fn metadata_path(base: &Path, content: &[u8], prefix: &[u8]) -> AccountResult<PathBuf> {
        let value = content
            .strip_prefix(prefix)
            .map(|value| value.strip_suffix(b"\n").unwrap_or(value))
            .filter(|value| !value.is_empty() && !value.contains(&b'\n') && !value.contains(&0))
            .ok_or_else(|| AccountWorktreeFailure::Unsafe(base.to_owned()))?;
        let supplied = Path::new(OsStr::from_bytes(value));
        let mut resolved = if supplied.is_absolute() {
            PathBuf::from("/")
        } else {
            base.to_owned()
        };
        for part in supplied.components() {
            match part {
                Component::Normal(name) => {
                    resolved.push(name);
                    parent(&resolved, &resolved.join(".git"))?;
                }
                Component::ParentDir if resolved.pop() => {}
                Component::RootDir | Component::CurDir => {}
                _ => return Err(AccountWorktreeFailure::Unsafe(base.to_owned())),
            }
        }
        Ok(resolved)
    }

    struct Directory {
        path: PathBuf,
        descriptor: File,
        creation: Option<VerifierDirectory>,
    }

    impl Directory {
        fn child(&self, name: &str) -> io::Result<Parent> {
            Ok(Parent {
                directory: self.descriptor.try_clone()?,
                name: name.into(),
            })
        }

        fn read(&self, name: &str) -> AccountResult<Vec<u8>> {
            metadata_bytes(&self.child(name)?, &self.path.join(name))
        }

        fn verify(&self) -> AccountResult<()> {
            if let Some(creation) = &self.creation {
                creation
                    .verify_visible(Path::new("/"), &self.path)
                    .map_err(|_| AccountWorktreeFailure::Unsafe(self.path.clone()))?;
            }
            self.child(".git")?
                .verify_parent(&self.path, &self.path.join(".git"))
                .map_err(|_| AccountWorktreeFailure::Unsafe(self.path.clone()))
        }

        fn identity(&self) -> AccountResult<Identity> {
            self.verify()?;
            self.child(".")?
                .object_identity(true)?
                .ok_or_else(|| AccountWorktreeFailure::Unsafe(self.path.clone()))
        }
    }

    struct Fences<'a> {
        device: u64,
        owner: u32,
        foreign_device: Option<&'a Path>,
    }

    impl Fences<'_> {
        fn device(&self, path: &Path, info: &fs::Metadata) -> AccountResult<()> {
            if info.dev() != self.device || self.foreign_device == Some(path) {
                return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
            }
            Ok(())
        }

        fn open(
            &self,
            entry: &Parent,
            path: PathBuf,
            check_marker: bool,
            creation: Option<VerifierDirectory>,
        ) -> AccountResult<Directory> {
            let descriptor = entry.open_file()?;
            let info = descriptor.metadata()?;
            self.device(&path, &info)?;
            if !info.is_dir()
                || info.uid() != self.owner
                || info.mode() & 0o022 != 0
                || (creation.is_some() && info.mode() & 0o7777 != 0o700)
            {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
            let held = Directory {
                path,
                descriptor,
                creation,
            };
            if check_marker {
                for marker in [
                    ".git", ".giT", ".gIt", ".gIT", ".Git", ".GiT", ".GIt", ".GIT",
                ] {
                    if exists(&held.child(marker)?)? {
                        return Err(AccountWorktreeFailure::Unsafe(held.path));
                    }
                }
            }
            held.verify()?;
            Ok(held)
        }

        fn at(&self, path: &Path) -> AccountResult<Directory> {
            self.open(&parent(Path::new("/"), path)?, path.to_owned(), false, None)
        }

        fn admit_child(
            &self,
            dir: Option<&Directory>,
            name: &str,
        ) -> AccountResult<Option<Directory>> {
            let Some(dir) = dir else { return Ok(None) };
            let entry = dir.child(name)?;
            exists(&entry)?
                .then(|| self.open(&entry, dir.path.join(name), true, None))
                .transpose()
        }

        fn ensure(
            &self,
            dir: &Directory,
            name: &str,
            admitted: Option<Directory>,
            left: &mut Vec<PathBuf>,
        ) -> AccountResult<Directory> {
            admitted.map_or_else(|| self.create(dir, name, left), Ok)
        }

        fn create(
            &self,
            dir: &Directory,
            name: &str,
            left: &mut Vec<PathBuf>,
        ) -> AccountResult<Directory> {
            dir.verify()?;
            let entry = dir.child(name)?;
            let path = dir.path.join(name);
            // The landed primitive can fail after mkdir; retain the attempted slot.
            left.push(path.clone());
            let creation = entry.create_verifier_directory(&entry.name)?;
            creation.set_private_mode()?;
            self.open(&entry, path, true, Some(creation))
        }
    }

    fn current_uid(root: &Path) -> AccountResult<u32> {
        close_descriptors_on_exec()?;
        let output = Command::new("/usr/bin/id")
            .current_dir(root)
            .env_clear()
            .env("LC_ALL", "C")
            .arg("-u")
            .stdin(Stdio::null())
            .output()?;
        std::str::from_utf8(&output.stdout)
            .ok()
            .filter(|_| output.status.success())
            .and_then(|text| text.trim().parse().ok())
            .ok_or(AccountWorktreeFailure::Compatibility(
                "cannot determine directory owner",
            ))
    }

    fn git_output<R: Read>(
        pipe: &mut R,
        bytes: &mut Vec<u8>,
        deadline: Instant,
        action: &'static str,
    ) -> AccountResult<()> {
        let mut buffer = [0; 8192];
        loop {
            if Instant::now() >= deadline {
                return Err(AccountWorktreeFailure::Timeout(action));
            }
            let read = pipe.read(&mut buffer);
            if Instant::now() >= deadline {
                return Err(AccountWorktreeFailure::Timeout(action));
            }
            match read {
                Ok(0) => return Ok(()),
                Ok(count) if bytes.len() + count <= METADATA_LIMIT => {
                    bytes.extend(&buffer[..count])
                }
                Ok(_) => return Err(io::Error::other("Git output exceeded limit").into()),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn poll_git_output(
        mut stdout: impl Read,
        mut stderr: impl Read,
        mut try_wait: impl FnMut() -> io::Result<Option<ExitStatus>>,
        deadline: Instant,
        action: &'static str,
    ) -> AccountResult<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut errors = Vec::new();
        loop {
            if Instant::now() >= deadline {
                return Err(AccountWorktreeFailure::Timeout(action));
            }
            git_output(&mut stdout, &mut bytes, deadline, action)?;
            git_output(&mut stderr, &mut errors, deadline, action)?;
            if let Some(status) = try_wait()? {
                git_output(&mut stdout, &mut bytes, deadline, action)?;
                git_output(&mut stderr, &mut errors, deadline, action)?;
                return if status.success() {
                    Ok(bytes)
                } else {
                    Err(AccountWorktreeFailure::Git(action, status.code()))
                };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn account_dispatch_git_drains_stderr_after_exit() {
        use std::{cell::Cell, os::unix::process::ExitStatusExt};

        struct LateStderr<'a> {
            exited: &'a Cell<bool>,
            prefix: io::Take<io::Repeat>,
            tail: &'static [u8],
        }

        impl Read for LateStderr<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if self.exited.get() {
                    return self.tail.read(buffer);
                }
                match self.prefix.read(buffer)? {
                    0 => Err(io::ErrorKind::WouldBlock.into()),
                    count => Ok(count),
                }
            }
        }

        let exited = Cell::new(false);
        let result = poll_git_output(
            io::empty(),
            LateStderr {
                exited: &exited,
                prefix: io::repeat(b'x').take(METADATA_LIMIT as u64),
                tail: b"x",
            },
            || {
                exited.set(true);
                Ok(Some(ExitStatus::from_raw(0)))
            },
            Instant::now() + Duration::from_secs(10),
            "test drain",
        );
        assert!(
            matches!(&result, Err(AccountWorktreeFailure::Io(error))
                if error.to_string() == "Git output exceeded limit"),
            "{result:?}"
        );
    }

    #[test]
    fn account_dispatch_git_output_deadline() {
        struct SlowByte(Instant);

        impl Read for SlowByte {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(self.0.saturating_duration_since(Instant::now()));
                buffer[0] = 0;
                Ok(1)
            }
        }

        let mut bytes = vec![0; METADATA_LIMIT];
        let deadline = Instant::now() + Duration::from_millis(20);
        let result = git_output(&mut SlowByte(deadline), &mut bytes, deadline, "test drain");
        assert!(
            matches!(result, Err(AccountWorktreeFailure::Timeout("test drain"))),
            "{result:?}"
        );
    }

    pub(super) struct Git<'a> {
        pub(super) tree: &'a Path,
        pub(super) dir: &'a Path,
        pub(super) home: Option<&'a Path>,
        pub(super) seams: &'a AccountWorktreeSeams<'a>,
    }

    impl Git<'_> {
        pub(super) fn run(
            &self,
            action: &'static str,
            args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        ) -> AccountResult<Vec<u8>> {
            let is_add = action == "worktree add";
            let program = if is_add {
                self.seams.add_program.as_deref().unwrap_or(Path::new(GIT))
            } else {
                Path::new(GIT)
            };
            if !fs::symlink_metadata(program)?.is_file()
                || !crate::executor_process_unix::path_access(program, libc::X_OK)
            {
                return Err(AccountWorktreeFailure::Unsafe(program.to_owned()));
            }
            let limit = if is_add {
                self.seams.add_timeout.unwrap_or(Duration::from_secs(60))
            } else {
                Duration::from_secs(10)
            };
            let mut command = Command::new(program);
            command.env_clear().envs([
                ("PATH", "/usr/bin:/bin"),
                ("LC_ALL", "C"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_NO_REPLACE_OBJECTS", "1"),
                ("GIT_ATTR_NOSYSTEM", "1"),
                ("GIT_OPTIONAL_LOCKS", "0"),
            ]);
            if let Some(home) = self.home {
                command.env("HOME", home);
            }
            command
                .current_dir(self.tree)
                .args([
                    OsStr::new("--git-dir"),
                    self.dir.as_os_str(),
                    OsStr::new("--work-tree"),
                    self.tree.as_os_str(),
                ])
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "core.fsmonitor=false",
                    "-c",
                    "protocol.allow=never",
                    "-c",
                    "submodule.recurse=false",
                    "-c",
                    "checkout.workers=1",
                ])
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0);
            close_descriptors_on_exec()?;
            // Synchronous spawn and teardown (including kernel wait) are outside the enforceable polling timeout.
            let mut child = command.spawn()?;
            if is_add && let Some(after_spawn) = self.seams.after_add_spawn {
                after_spawn(child.id());
            }
            let deadline = Instant::now() + limit;
            let result = (|| {
                let stdout = child
                    .stdout
                    .take()
                    .ok_or_else(|| io::Error::other("missing Git stdout"))?;
                let stderr = child
                    .stderr
                    .take()
                    .ok_or_else(|| io::Error::other("missing Git stderr"))?;
                nonblocking(stdout.as_raw_fd())?;
                nonblocking(stderr.as_raw_fd())?;
                poll_git_output(stdout, stderr, || child.try_wait(), deadline, action)
            })();
            if result.is_err() {
                signal_group(&child, libc::SIGKILL);
                let _ = child.kill();
                let _ = child.wait();
            }
            result
        }

        fn head(&self) -> AccountResult<Vec<u8>> {
            self.run(
                "rev-parse HEAD",
                ["rev-parse", "--verify", "--end-of-options", "HEAD"],
            )
        }
    }

    fn checkout_metadata(
        fence: &Fences<'_>,
        root: &Directory,
    ) -> AccountResult<(Directory, PathBuf)> {
        let marker = root.path.join(".git");
        let entry = root.child(".git")?;
        if entry.object_identity(true)?.is_some() {
            let common = fence.open(&entry, marker.clone(), false, None)?;
            if exists(&common.child("commondir")?)? {
                return Err(AccountWorktreeFailure::Unsafe(marker));
            }
            return Ok((common, marker));
        }
        let git_dir = metadata_path(&root.path, &root.read(".git")?, b"gitdir: ")?;
        let admin = fence.at(&git_dir)?;
        if !exists(&admin.child("commondir")?)? {
            return Ok((admin, git_dir));
        }
        let common = metadata_path(&git_dir, &admin.read("commondir")?, b"")?;
        if git_dir.parent() != Some(common.join("worktrees").as_path())
            || admin.read("gitdir")?.strip_suffix(b"\n") != Some(marker.as_os_str().as_bytes())
        {
            return Err(AccountWorktreeFailure::Unsafe(git_dir));
        }
        Ok((fence.at(&common)?, git_dir))
    }

    fn check_config(
        git: &Git<'_>,
        common: &Directory,
    ) -> AccountResult<(Option<Identity>, Vec<u8>)> {
        let config = common.path.join("config");
        let entry = common.child("config")?;
        let identity = entry.identity()?;
        let original = metadata_bytes(&entry, &config)?;
        if entry.identity()? != identity {
            return Err(AccountWorktreeFailure::Unsafe(config));
        }
        let keys = git.run(
            "config",
            [
                OsStr::new("config"),
                OsStr::new("--file"),
                config.as_os_str(),
                OsStr::new("--no-includes"),
                OsStr::new("--null"),
                OsStr::new("--name-only"),
                OsStr::new("--list"),
            ],
        )?;
        for key in keys.split(|byte| *byte == 0) {
            let key = key.to_ascii_lowercase();
            if [b"filter.".as_slice(), b"include.", b"includeif.", b"lfs."]
                .iter()
                .any(|prefix| key.starts_with(prefix))
                || matches!(
                    key.as_slice(),
                    b"core.sshcommand"
                        | b"core.gitproxy"
                        | b"core.attributesfile"
                        | b"core.sparsecheckout"
                        | b"core.sparsecheckoutcone"
                        | b"index.sparse"
                )
                || (key.starts_with(b"extensions.") && key != b"extensions.objectformat")
                || (key.starts_with(b"remote.") && key.ends_with(b".promisor"))
            {
                return Err(AccountWorktreeFailure::Compatibility(
                    "unsupported local Git config",
                ));
            }
        }
        common.verify()?;
        if entry.identity()? != identity || metadata_bytes(&entry, &config)? != original {
            return Err(AccountWorktreeFailure::Unsafe(config));
        }
        Ok((identity, original))
    }

    enum GitFiles<'a> {
        Named(&'a [&'a str]),
        TopLevel,
        Registrations { invoking: &'a Path, slot: &'a Path },
    }

    fn check_git_files(
        dir: &Path,
        files: GitFiles<'_>,
        scan: &mut AccountScan,
    ) -> AccountResult<()> {
        match fs::symlink_metadata(dir) {
            Ok(metadata) if metadata.is_dir() => {}
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && !matches!(files, GitFiles::TopLevel) =>
            {
                return Ok(());
            }
            _ => return Err(AccountWorktreeFailure::Unsafe(dir.to_owned())),
        }
        if let GitFiles::Registrations { slot, .. } = files
            && path_exists(slot)?
        {
            return Err(AccountWorktreeFailure::Collision(slot.to_owned()));
        }
        let mut check = |path: PathBuf| {
            let charge = |scan: &mut AccountScan| {
                scan.entry(dir)
                    .map_err(|_| AccountWorktreeFailure::Unsafe(path.clone()))
            };
            if let GitFiles::Registrations { invoking, .. } = files {
                charge(scan)?;
                return if path == invoking {
                    Ok(())
                } else {
                    check_git_files(&path, GitFiles::TopLevel, scan)
                };
            }
            match fs::symlink_metadata(&path) {
                Ok(metadata)
                    if (metadata.is_dir() && matches!(files, GitFiles::TopLevel))
                        || (metadata.is_file() && metadata.nlink() == 1) =>
                {
                    charge(scan)
                }
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && matches!(files, GitFiles::Named(_)) =>
                {
                    Ok(())
                }
                _ => Err(AccountWorktreeFailure::Unsafe(path)),
            }
        };
        if let GitFiles::Named(names) = files {
            for name in names {
                check(dir.join(name))?;
            }
        } else {
            for entry in fs::read_dir(dir)? {
                check(entry?.path())?;
            }
        }
        Ok(())
    }

    fn check_git_inputs(common: &Path, git_dir: &Path, slot: &Path) -> AccountResult<()> {
        let mut scan = AccountScan::new();
        check_git_files(common, GitFiles::TopLevel, &mut scan)?;
        check_git_files(
            &common.join("info"),
            GitFiles::Named(&["grafts", "attributes"]),
            &mut scan,
        )?;
        check_git_files(
            &common.join("worktrees"),
            GitFiles::Registrations {
                invoking: git_dir,
                slot,
            },
            &mut scan,
        )?;
        let mut trees = vec![
            (common.join("objects"), GitMetadataTree::Objects),
            (common.join("refs"), GitMetadataTree::Refs),
        ];
        if git_dir != common {
            check_git_files(git_dir, GitFiles::TopLevel, &mut scan)?;
            trees.push((git_dir.join("refs"), GitMetadataTree::Refs));
        }
        for (path, tree) in trees {
            if !matches!(scan_git_metadata(&path, tree, &mut scan), Ok(true)) {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
        }
        Ok(())
    }

    fn check_git_parents(fence: &Fences<'_>, common: &Directory) -> AccountResult<()> {
        for suffix in [
            "worktrees",
            "refs/heads/mir-dispatch",
            "refs/heads",
            "refs",
            "logs/refs/heads/mir-dispatch",
            "logs/refs/heads",
            "logs/refs",
            "logs",
        ] {
            let path = common.path.join(suffix);
            if path_exists(&path)? {
                fence.at(&path)?;
            }
        }
        for suffix in [
            "objects/info/alternates",
            "objects/info/http-alternates",
            "reftable",
        ] {
            if path_exists(&common.path.join(suffix))? {
                return Err(AccountWorktreeFailure::Compatibility(
                    "unsupported Git storage",
                ));
            }
        }
        for suffix in ["objects", "objects/info", "objects/pack"] {
            let path = common.path.join(suffix);
            if suffix == "objects" || path_exists(&path)? {
                let held = fence.at(&path)?;
                if suffix == "objects/pack" {
                    for entry in fs::read_dir(&path)? {
                        if Path::new(&entry?.file_name()).extension()
                            == Some(OsStr::new("promisor"))
                        {
                            return Err(AccountWorktreeFailure::Compatibility(
                                "unsupported promisor pack",
                            ));
                        }
                    }
                    held.verify()?;
                }
            }
        }
        Ok(())
    }

    fn check_registration(tree: &Directory, admin: &Directory) -> AccountResult<()> {
        tree.verify()?;
        admin.verify()?;
        let marker = tree.path.join(".git");
        if tree
            .read(".git")?
            .strip_prefix(b"gitdir: ")
            .and_then(|name| name.strip_suffix(b"\n"))
            != Some(admin.path.as_os_str().as_bytes())
            || admin.read("gitdir")?.strip_suffix(b"\n") != Some(marker.as_os_str().as_bytes())
            || admin.read("commondir")? != b"../..\n"
        {
            return Err(AccountWorktreeFailure::Unsafe(tree.path.clone()));
        }
        Ok(())
    }

    fn write_evidence_file(
        fence: &Fences<'_>,
        dir: &Directory,
        name: &str,
        existed: bool,
        mut content: impl Read,
        mode: u32,
    ) -> AccountResult<()> {
        let path = dir.path.join(name);
        dir.verify()?;
        let entry = dir.child(name)?;
        let mut file = if existed {
            entry.open_private(false)?
        } else {
            match entry.create(&entry.name, 0o600) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(AccountWorktreeFailure::Collision(path));
                }
                result => result?,
            }
        };
        let info = file.metadata()?;
        fence.device(&path, &info)?;
        if !info.is_file() || info.nlink() != 1 || info.uid() != fence.owner {
            return Err(AccountWorktreeFailure::Unsafe(path));
        }
        set_mode(&file, mode)?;
        file.set_len(0)?;
        io::copy(&mut content, &mut file)?;
        Ok(())
    }

    fn write_evidence(
        fence: &Fences<'_>,
        local_mir: &Directory,
        tree: &Directory,
        brief: &str,
        status: &Value,
        before_evidence: Option<&dyn Fn(&Path)>,
        left: &mut Vec<PathBuf>,
    ) -> AccountResult<()> {
        let profile = local_mir.child("repo-profile.toml")?;
        let profile = if exists(&profile)? {
            let input = profile.open_file()?;
            let info = input.metadata()?;
            info.is_file().then_some((input, info.mode() & 0o7777))
        } else {
            None
        };
        // Observe checkout occupancy before the seam. Absent leaves must be created exclusively.
        let existed = |parent: Option<&Directory>, name: &str| match parent {
            Some(dir) => exists(&dir.child(name)?),
            None => Ok(false),
        };
        let profile_existed = profile.is_some()
            && existed(
                fence.admit_child(Some(tree), ".mir")?.as_ref(),
                "repo-profile.toml",
            )?;
        let dispatch = fence.admit_child(Some(tree), ".mir-dispatch")?;
        let brief_existed = existed(dispatch.as_ref(), "brief.md")?;
        let status_existed = existed(dispatch.as_ref(), "status.json")?;
        if let Some(before_evidence) = before_evidence {
            before_evidence(&tree.path);
        }
        tree.verify()?;
        if let Some((input, mode)) = profile {
            let dir = fence.ensure(tree, ".mir", fence.admit_child(Some(tree), ".mir")?, left)?;
            write_evidence_file(
                fence,
                &dir,
                "repo-profile.toml",
                profile_existed,
                input,
                mode,
            )?;
            dir.verify()?;
        }
        let dispatch = fence.ensure(
            tree,
            ".mir-dispatch",
            fence.admit_child(Some(tree), ".mir-dispatch")?,
            left,
        )?;
        let brief = redact_secret_like_content(brief)?;
        let status = crate::executor_ledger_json::render(
            r#"{"dispatch_id":null,"state":null,"base_commit":null}"#,
            &redact_structured_value(status)?,
        )
        .map_err(Error::Invalid)?;
        let write = |name, existed, text: &str| {
            write_evidence_file(fence, &dispatch, name, existed, text.as_bytes(), 0o600)
        };
        write("brief.md", brief_existed, &brief)?;
        write("status.json", status_existed, &status)?;
        dispatch.verify()
    }

    pub(super) fn create_account_dispatch_worktree(
        root: &Path,
        id: &str,
        brief: &str,
    ) -> std::result::Result<CheckedWorktree, AccountWorktreeError> {
        allocate_account_worktree(root, id, brief, &AccountWorktreeSeams::default())
    }

    pub(super) fn allocate_account_worktree(
        root: &Path,
        id: &str,
        brief: &str,
        seams: &AccountWorktreeSeams<'_>,
    ) -> std::result::Result<CheckedWorktree, AccountWorktreeError> {
        let mut left = Vec::new();
        let result = (|| {
            if id.len() != 32
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(AccountWorktreeFailure::Compatibility(
                    "invalid dispatch attempt ID",
                ));
            }
            if !root.is_absolute()
                || root.canonicalize()?.as_os_str() != root.as_os_str()
                || root.as_os_str().as_bytes().contains(&b'\n')
            {
                return Err(AccountWorktreeFailure::Unsafe(root.to_owned()));
            }
            let entry = parent(Path::new("/"), root)?;
            let descriptor = entry.open_file()?;
            let fence = Fences {
                device: descriptor.metadata()?.dev(),
                owner: current_uid(root)?,
                foreign_device: seams.foreign_device.as_deref(),
            };
            fence.device(root, &descriptor.metadata()?)?;
            let root_dir = Directory {
                path: root.to_owned(),
                descriptor,
                creation: None,
            };
            root_dir.verify()?;
            let (common, git_dir) = checkout_metadata(&fence, &root_dir)?;
            let branch = format!("mir-dispatch/{id}");
            let refname = format!("refs/heads/{branch}");
            let reference = common.path.join(&refname);
            let reflog = common.path.join("logs").join(&refname);
            let admin = common.path.join("worktrees").join(id);
            let tree_path = root.join(".mir/dispatch-worktrees").join(id);
            let scratch_path = root.join(".mir/dispatch-verify").join(id);
            let mir = fence.admit_child(Some(&root_dir), ".mir")?;
            let trees = fence.admit_child(mir.as_ref(), "dispatch-worktrees")?;
            let verify = fence.admit_child(mir.as_ref(), "dispatch-verify")?;
            for (dir, path) in [
                (trees.as_ref(), &tree_path),
                (verify.as_ref(), &scratch_path),
            ] {
                if let Some(dir) = dir
                    && exists(&dir.child(id)?)?
                {
                    return Err(AccountWorktreeFailure::Collision(path.clone()));
                }
            }
            for path in [&reflog, &lock_slot(&reference)] {
                if path_exists(path)? {
                    return Err(AccountWorktreeFailure::Collision(path.clone()));
                }
            }

            check_git_inputs(&common.path, &git_dir, &admin)?;
            let mut git = Git {
                tree: root,
                dir: &git_dir,
                home: None,
                seams,
            };
            check_git_parents(&fence, &common)?;
            let config = check_config(&git, &common)?;
            let layout = git.run(
                "rev-parse layout",
                [
                    "rev-parse",
                    "--path-format=absolute",
                    "--show-toplevel",
                    "--absolute-git-dir",
                    "--git-common-dir",
                ],
            )?;
            let expected_layout = [root, git_dir.as_path(), &common.path]
                .into_iter()
                .flat_map(|path| path.as_os_str().as_bytes().iter().copied().chain(*b"\n"))
                .collect::<Vec<_>>();
            if layout != expected_layout {
                return Err(AccountWorktreeFailure::Unsafe(root.to_owned()));
            }
            match git.run("show-ref", ["show-ref", "--exists", &refname]) {
                Ok(_) => return Err(AccountWorktreeFailure::Collision(reference)),
                Err(AccountWorktreeFailure::Git("show-ref", Some(2))) => {}
                Err(error) => return Err(error),
            }
            let head = git.head()?;
            let base = std::str::from_utf8(&head)
                .ok()
                .and_then(|text| text.strip_suffix('\n'))
                .filter(|base| {
                    [40, 64].contains(&base.len())
                        && base.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                .ok_or_else(|| AccountWorktreeFailure::Unsafe(root.to_owned()))?;
            if check_config(&git, &common)? != config
                || checkout_metadata(&fence, &root_dir)?.1 != git_dir
            {
                return Err(AccountWorktreeFailure::Unsafe(common.path));
            }
            if let Some(before_write) = seams.before_write {
                before_write();
            }
            let mir = fence.ensure(&root_dir, ".mir", mir, &mut left)?;
            let trees = fence.ensure(&mir, "dispatch-worktrees", trees, &mut left)?;
            let verify = fence.ensure(&mir, "dispatch-verify", verify, &mut left)?;
            let scratch = fence.create(&verify, id, &mut left)?;
            let home = fence.create(&scratch, "home", &mut left)?;
            let tree = fence.create(&trees, id, &mut left)?;
            home.verify()?;
            tree.verify()?;
            git.home = Some(&home.path);
            for slot in [&admin, &reference, &reflog] {
                left.push(slot.clone());
                left.push(lock_slot(slot));
            }
            git.run(
                "worktree add",
                [
                    OsStr::new("worktree"),
                    OsStr::new("add"),
                    OsStr::new("--no-checkout"),
                    OsStr::new("-b"),
                    OsStr::new(&branch),
                    tree.path.as_os_str(),
                    OsStr::new(base),
                ],
            )?;

            if let Some(after_add) = seams.after_add {
                after_add(&tree.path);
            }
            let admin = fence.at(&admin)?;
            let linked = Git {
                tree: &tree.path,
                dir: &admin.path,
                ..git
            };
            let check_linked = || {
                check_registration(&tree, &admin)?;
                if linked.head()? != head
                    || linked.run("symbolic-ref", ["symbolic-ref", "HEAD"])?
                        != format!("{refname}\n").as_bytes()
                {
                    return Err(AccountWorktreeFailure::Unsafe(tree.path.clone()));
                }
                check_registration(&tree, &admin)
            };
            check_linked()?;
            linked.run("read-tree", ["read-tree", "-u", "--reset", "HEAD"])?;
            if let Some(after_checkout) = seams.after_checkout {
                after_checkout(&tree.path);
            }
            check_linked()?;
            write_evidence(
                &fence,
                &mir,
                &tree,
                brief,
                &json!({"dispatch_id": id, "state": "created", "base_commit": base}),
                seams.before_evidence,
                &mut left,
            )?;
            let identities = (tree.identity()?, scratch.identity()?);
            Ok(CheckedWorktree {
                path: tree.path,
                scratch: scratch.path,
                branch,
                base_commit: base.to_owned(),
                identities,
            })
        })();
        result.map_err(|cause| AccountWorktreeError { cause, left })
    }
}

#[cfg(all(test, unix))]
mod account_worktree_tests {
    use super::{account_worktree::*, *};
    #[allow(dead_code)]
    mod fixture {
        include!("../tests/account_worktree.rs");
    }
    use fixture::{BRANCH, BRIEF, ID, Seed, snapshot, write_new};
    use std::cell::Cell;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    #[test]
    fn account_dispatch_worktree_and_scratch_are_contained() {
        let output = fixture::child_command(module_path!(), "containment_child", false)
            .env("FIXTURE_COLLISION", "1")
            .output()
            .unwrap();
        fixture::passed_once(&output);
    }

    #[test]
    fn containment_child() {
        if std::env::var_os("FIXTURE_COLLISION").is_none() {
            return;
        }
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        assert_eq!(handle.path, seed.tree());
        assert_eq!(handle.scratch, seed.scratch());
        assert_eq!(
            handle.identities,
            (
                directory_identity(&handle.path).unwrap(),
                directory_identity(&handle.scratch).unwrap()
            )
        );
        assert_eq!(handle.branch, BRANCH);
        assert_eq!(handle.base_commit, seed.git(&["rev-parse", "HEAD"]));
        for path in [
            seed.root.join(".mir"),
            seed.tree().parent().unwrap().to_owned(),
            seed.scratch().parent().unwrap().to_owned(),
            seed.scratch(),
            seed.scratch().join("home"),
        ] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }

        for collision in ["worktree", "scratch", "branch", "packed", "admin", "reflog"] {
            let seed = Seed::new();
            let path = seed.occupy(collision);
            let before = snapshot(&seed.root);
            let metadata_before = snapshot(&seed.root.join(".git"));
            let wrote = Cell::new(false);
            let seams = AccountWorktreeSeams {
                before_write: Some(&|| wrote.set(true)),
                ..Default::default()
            };
            let error =
                allocate_account_worktree(&seed.root, ID, BRIEF, &seams).expect_err(collision);
            assert!(!wrote.get(), "{collision} reached the write boundary");
            assert_eq!(
                snapshot(&seed.root.join(".git")),
                metadata_before,
                "{collision}"
            );
            assert!(
                matches!(error.cause, AccountWorktreeFailure::Collision(_)),
                "{collision}: {error:?}"
            );
            assert!(error.left.is_empty());
            assert_eq!(snapshot(&seed.root), before, "{collision}");
            if matches!(collision, "worktree" | "scratch" | "admin") {
                assert_eq!(fs::read(path.join("canary")).unwrap(), b"foreign");
            }
        }
        for bad in ["", "0123456789ABCDEF0123456789abcdef", "../other"] {
            let seed = Seed::new();
            assert!(create_account_dispatch_worktree(&seed.root, bad, BRIEF).is_err());
            assert!(!seed.root.join(".mir").exists());
        }
        let seed = Seed::new();
        let linked = seed.temp.path().join("linked");
        seed.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]);
        let handle = create_account_dispatch_worktree(&linked, ID, BRIEF).unwrap();
        assert_eq!(handle.path, linked.join(".mir/dispatch-worktrees").join(ID));
        assert_eq!(handle.scratch, linked.join(".mir/dispatch-verify").join(ID));
        assert!(seed.admin().is_dir());

        let seed = Seed::separate();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        assert_eq!(handle.path, seed.tree());
        assert_eq!(
            seed.git_text(Some(&handle.path), &["symbolic-ref", "HEAD"]),
            format!("refs/heads/{BRANCH}")
        );
        fixture::child_completed();
    }

    #[test]
    fn account_dispatch_worktree_refuses_unsafe_metadata() {
        for level in [".mir", ".mir/dispatch-worktrees", ".mir/dispatch-verify"] {
            for kind in ["link", "marker"] {
                let seed = Seed::new();
                let path = seed.root.join(level);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                let outside = seed.temp.path().join("outside");
                fs::create_dir(&outside).unwrap();
                if kind == "link" {
                    symlink(&outside, &path).unwrap();
                } else {
                    fs::create_dir(&path).unwrap();
                    write_new(path.join(".GIT"), b"marker");
                }
                let before = snapshot(&seed.root);
                assert!(
                    create_account_dispatch_worktree(&seed.root, ID, BRIEF).is_err(),
                    "{level}: {kind}"
                );
                assert_eq!(snapshot(&seed.root), before);
                assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
            }
        }

        let seed = Seed::new();
        let mir = seed.root.join(".mir");
        fs::create_dir(&mir).unwrap();
        fs::set_permissions(&mir, fs::Permissions::from_mode(0o770)).unwrap();
        assert!(create_account_dispatch_worktree(&seed.root, ID, BRIEF).is_err());
        assert_eq!(fs::read_dir(mir).unwrap().count(), 0);

        let seed = Seed::new();
        fs::create_dir_all(seed.tree().parent().unwrap()).unwrap();
        let before = snapshot(&seed.root);
        let seams = AccountWorktreeSeams {
            foreign_device: seed.tree().parent().map(Path::to_owned),
            ..Default::default()
        };
        assert!(allocate_account_worktree(&seed.root, ID, BRIEF, &seams).is_err());
        assert_eq!(snapshot(&seed.root), before);
    }

    #[test]
    fn account_dispatch_storage_and_config_precede_writes() {
        for (key, value) in [
            ("filter.x.smudge", "missing-filter"),
            ("include.path", "absent-config"),
            ("includeIf.gitdir:synthetic.path", "absent-config"),
            ("core.sshCommand", "missing-ssh"),
            ("core.gitProxy", "missing-proxy"),
            ("lfs.url", "local-fixture"),
            ("extensions.worktreeConfig", "false"),
            ("extensions.refStorage", "reftable"),
            ("extensions.partialClone", "fixture"),
            ("remote.fixture.promisor", "false"),
            ("alternates", ""),
            ("http-alternates", ""),
            ("promisor-pack", ""),
        ] {
            let seed = Seed::new();
            let git = seed.root.join(".git");
            seed.unsupported_metadata(key, value);
            let before = snapshot(&git);
            let wrote = Cell::new(false);
            let seams = AccountWorktreeSeams {
                before_write: Some(&|| wrote.set(true)),
                ..Default::default()
            };
            let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
            assert!(
                matches!(error.cause, AccountWorktreeFailure::Compatibility(_)),
                "{key}: {error:?}"
            );
            assert!(!wrote.get(), "{key} reached the write boundary");
            assert!(error.left.is_empty());
            assert_eq!(snapshot(&git), before);
            assert!(!seed.root.join(".mir").exists());
        }
    }

    #[test]
    fn account_dispatch_refuses_configured_attributes_before_writes() {
        let seed = Seed::new();
        let attributes = seed.temp.path().join("attributes");
        let rules = b"nested/text text eol=crlf\n";
        write_new(&attributes, rules);
        seed.git(&[
            "config",
            "core.attributesFile",
            attributes.to_str().unwrap(),
        ]);
        let git = seed.root.join(".git");
        let before = snapshot(&git);
        let wrote = Cell::new(false);
        let seams = AccountWorktreeSeams {
            before_write: Some(&|| wrote.set(true)),
            ..Default::default()
        };

        let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
        assert!(matches!(
            error.cause,
            AccountWorktreeFailure::Compatibility("unsupported local Git config")
        ));
        assert!(!wrote.get());
        assert!(error.left.is_empty());
        assert!(!seed.root.join(".mir").exists());
        assert_eq!(snapshot(&git), before);
        assert_eq!(fs::read(attributes).unwrap(), rules);
    }

    #[test]
    fn account_dispatch_refuses_sparse_checkout_before_writes() {
        let seed = Seed::new();
        seed.git(&["config", "core.sparseCheckout", "true"]);
        let git = seed.root.join(".git");
        let before = snapshot(&git);

        let error = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap_err();
        assert!(matches!(
            error.cause,
            AccountWorktreeFailure::Compatibility("unsupported local Git config")
        ));
        assert!(error.left.is_empty() && !seed.root.join(".mir").exists());
        assert_eq!(snapshot(&git), before);
    }

    #[test]
    fn account_dispatch_accepts_deep_remote_reflog() {
        let seed = Seed::new();
        let reference = "refs/remotes/origin/feat/topic";
        seed.git(&["update-ref", "--create-reflog", reference, "HEAD"]);
        let log = seed.root.join(".git/logs").join(reference);
        assert!(log.is_file());
        let before = fs::read(&log).unwrap();
        // An unrelated reflog entry must stay outside admission.
        symlink(&log, log.with_file_name("unrelated")).unwrap();

        create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        assert_eq!(fs::read(log).unwrap(), before);
    }

    #[test]
    fn account_dispatch_accepts_deep_loose_ref() {
        let seed = Seed::new();
        let reference = "refs/heads/a/b/c/d/e";
        seed.git(&[
            "-c",
            "core.logAllRefUpdates=false",
            "update-ref",
            reference,
            "HEAD",
        ]);
        assert!(seed.root.join(".git").join(reference).is_file());
        assert!(!seed.root.join(".git/logs").join(reference).exists());

        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        assert_eq!(seed.git(&["rev-parse", reference]), handle.base_commit);
    }

    #[test]
    fn account_dispatch_refuses_symlinked_git_tree_roots_before_writes() {
        for member in ["refs", "objects/pack"] {
            let seed = Seed::new();
            let git = seed.root.join(".git");
            let path = git.join(member);
            let outside = seed.temp.path().join("outside");
            fs::rename(&path, &outside).unwrap();
            symlink(&outside, &path).unwrap();
            let before = snapshot(&git);
            let canary = snapshot(&outside);

            let error = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap_err();
            assert!(
                matches!(error.cause, AccountWorktreeFailure::Unsafe(_))
                    || (member == "refs"
                        && matches!(&error.cause, AccountWorktreeFailure::Io(err)
                            if err.kind() == io::ErrorKind::NotADirectory)),
                "{member}: {error:?}"
            );
            assert!(error.left.is_empty(), "{member}: {error:?}");
            assert!(!seed.root.join(".mir").exists(), "{member}");
            assert_eq!(snapshot(&git), before, "{member}");
            assert_eq!(snapshot(&outside), canary, "{member}");
        }
    }

    #[test]
    fn account_dispatch_refuses_symlinked_object_fanout_before_writes() {
        let seed = Seed::new();
        let blob = seed.git(&["rev-parse", "HEAD:tracked"]);
        let fanout = seed.root.join(".git/objects").join(&blob[..2]);
        let outside = seed.temp.path().join("outside-objects");
        fs::rename(&fanout, &outside).unwrap();
        symlink(&outside, &fanout).unwrap();
        assert!(outside.join(&blob[2..]).is_file());
        let canary = snapshot(&outside);
        let metadata = snapshot(&seed.root.join(".git"));

        let wrote = Cell::new(false);
        let seams = AccountWorktreeSeams {
            before_write: Some(&|| wrote.set(true)),
            ..Default::default()
        };
        let result = allocate_account_worktree(&seed.root, ID, BRIEF, &seams);
        assert!(!wrote.get(), "symlinked fan-out reached the write boundary");
        let error = result.unwrap_err();
        assert!(matches!(error.cause, AccountWorktreeFailure::Unsafe(_)));
        assert!(error.left.is_empty());
        assert!(!seed.root.join(".mir").exists());
        assert_eq!(snapshot(&outside), canary);
        assert_eq!(snapshot(&seed.root.join(".git")), metadata);
    }

    #[test]
    fn account_dispatch_refuses_linked_admin_index_symlink() {
        let seed = Seed::new();
        let linked = seed.temp.path().join("linked");
        seed.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]);
        let admin = seed.root.join(".git/worktrees/linked");
        let canary = seed.temp.path().join("index-canary");
        fs::rename(admin.join("index"), &canary).unwrap();
        symlink(&canary, admin.join("index")).unwrap();
        let before = fs::read(admin.join("index")).unwrap();

        let error = create_account_dispatch_worktree(&linked, ID, BRIEF).unwrap_err();
        assert!(matches!(
            error.cause,
            AccountWorktreeFailure::Unsafe(path) if path == admin.join("index")
        ));
        assert!(error.left.is_empty());
        assert!(!linked.join(".mir").exists());

        let error = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap_err();
        assert!(matches!(
            error.cause,
            AccountWorktreeFailure::Unsafe(path) if path == admin.join("index")
        ));
        assert!(error.left.is_empty() && !seed.root.join(".mir").exists());
        assert_eq!(fs::read(&canary).unwrap(), before);
    }

    #[test]
    fn account_dispatch_refuses_root_ref_links_before_writes() {
        for symbolic in [true, false] {
            let seed = Seed::new();
            let git = seed.root.join(".git");
            let oid = seed.git(&["rev-parse", "HEAD"]);
            let path = if symbolic {
                let branch = seed.git(&["symbolic-ref", "HEAD"]);
                fs::write(git.join(branch), b"ref: ORIG_HEAD\n").unwrap();
                git.join("ORIG_HEAD")
            } else {
                git.join(&oid)
            };
            let canary = seed.temp.path().join("outside");
            let contents = format!("{oid}\n");
            write_new(&canary, &contents);
            symlink(&canary, &path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), contents.as_bytes());
            let before = snapshot(&git);

            let error = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap_err();
            assert!(matches!(error.cause, AccountWorktreeFailure::Unsafe(found) if found == path));
            assert!(error.left.is_empty() && !seed.root.join(".mir").exists());
            assert_eq!(snapshot(&git), before);
            assert_eq!(fs::read(&canary).unwrap(), contents.as_bytes());
        }
    }

    #[test]
    fn account_dispatch_checks_sibling_registration_before_writes() {
        let seed = Seed::new();
        let linked = seed.temp.path().join("sibling");
        seed.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]);
        let git = seed.root.join(".git");
        let gitdir = git.join("worktrees/sibling/gitdir");
        let canary = seed.temp.path().join("outside-gitdir");
        fs::rename(&gitdir, &canary).unwrap();
        symlink(&canary, &gitdir).unwrap();
        let contents = fs::read(&canary).unwrap();
        assert_eq!(fs::read(&gitdir).unwrap(), contents);
        let before = snapshot(&git);

        let error = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap_err();
        assert!(matches!(error.cause, AccountWorktreeFailure::Unsafe(path) if path == gitdir));
        assert!(error.left.is_empty() && !seed.root.join(".mir").exists());
        assert_eq!(snapshot(&git), before);
        assert_eq!(fs::read(&canary).unwrap(), contents);

        fs::remove_file(&gitdir).unwrap();
        fs::rename(&canary, &gitdir).unwrap();
        write_new(
            git.join("ORIG_HEAD"),
            seed.git(&["rev-parse", "HEAD"]) + "\n",
        );
        write_new(git.join("FETCH_HEAD"), b"");
        create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
    }

    #[test]
    fn account_dispatch_refuses_linked_refs_root_and_packed_refs_links() {
        let seed = Seed::new();
        let linked = seed.temp.path().join("linked");
        seed.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]);
        let refs = seed.root.join(".git/worktrees/linked/refs");
        let outside = seed.temp.path().join("outside-refs");
        let _ = fs::rename(&refs, &outside);
        fs::create_dir_all(&outside).unwrap();
        symlink(&outside, &refs).unwrap();
        let error = create_account_dispatch_worktree(&linked, ID, BRIEF).unwrap_err();
        assert!(
            matches!(&error.cause, AccountWorktreeFailure::Unsafe(path) if path == &refs),
            "{error:?}"
        );
        assert!(error.left.is_empty() && !linked.join(".mir").exists());
        fs::remove_file(&refs).unwrap();

        seed.git(&["pack-refs", "--all"]);
        let packed = seed.root.join(".git/packed-refs");
        let moved = seed.temp.path().join("packed-refs");
        fs::rename(&packed, &moved).unwrap();
        symlink(&moved, &packed).unwrap();
        let error = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap_err();
        assert!(
            matches!(&error.cause, AccountWorktreeFailure::Unsafe(path) if path == &packed),
            "{error:?}"
        );
        assert!(error.left.is_empty() && !seed.root.join(".mir").exists());
    }

    #[test]
    fn account_dispatch_refuses_stale_ref_lock_before_writes() {
        let seed = Seed::new();
        let lock = seed
            .root
            .join(".git/refs/heads")
            .join(format!("{BRANCH}.lock"));
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        write_new(&lock, b"stale ref lock");
        let metadata = snapshot(&seed.root.join(".git"));

        let error = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap_err();
        assert!(
            matches!(&error.cause, AccountWorktreeFailure::Collision(path) if path == &lock),
            "{error:?}"
        );
        assert!(error.left.is_empty());
        assert!(!seed.root.join(".mir").exists());
        assert_eq!(snapshot(&seed.root.join(".git")), metadata);
    }

    #[test]
    fn account_dispatch_skips_stale_foreign_ref_lock() {
        let seed = Seed::new();
        let lock = seed
            .root
            .join(".git/refs/heads/mir-dispatch/fedcba9876543210fedcba9876543210.lock");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let canary = seed.temp.path().join("foreign-lock");
        write_new(&canary, b"stale foreign lock");
        // A second link distinguishes skipping from admitting it as a ref file.
        fs::hard_link(&canary, &lock).unwrap();

        create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        assert_eq!(fs::metadata(&lock).unwrap().nlink(), 2);
        assert_eq!(fs::read(&lock).unwrap(), b"stale foreign lock");
    }

    #[test]
    fn account_dispatch_git_is_closed() {
        let child = fixture::child_command(module_path!(), "closed_git_child", true)
            .env("FIXTURE_CLOSED_GIT", "1")
            .output()
            .unwrap();
        fixture::passed_once(&child);
    }

    #[test]
    fn closed_git_child() {
        if std::env::var_os("FIXTURE_CLOSED_GIT").is_none() {
            return;
        }
        fixture::assert_closed_decoys();
        let seed = Seed::new();
        let (base, markers) = seed.prepare_closed_git();
        let probe = seed.closed_git_probe();
        let root = &seed.root;
        let seams = AccountWorktreeSeams {
            add_program: Some(probe.clone()),
            ..Default::default()
        };
        Git {
            tree: root,
            dir: &root.join(".git"),
            home: None,
            seams: &seams,
        }
        .run("worktree add", std::iter::empty::<&str>())
        .unwrap();
        // Each negative invocation keeps the other paths internally consistent.
        for (cwd, flag, git_dir) in [
            (root.as_path(), "-C", root.clone()),
            (seed.temp.path(), "--git-dir", seed.temp.path().join(".git")),
        ] {
            let status = Command::new(&probe)
                .env_clear()
                .current_dir(cwd)
                .arg(flag)
                .arg(git_dir)
                .arg("--work-tree")
                .arg(cwd)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(1), "probe accepted {flag} in {cwd:?}");
        }
        let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
        assert_eq!(handle.base_commit, base);
        assert_eq!(
            fs::read(handle.path.join("tracked")).unwrap(),
            b"original\0bytes\n"
        );
        assert!(handle.path.join("tracked-link").is_symlink());
        assert_eq!(
            markers.map(|marker| marker.exists()),
            [false, false],
            "post-index-change and reference-transaction markers"
        );
        fixture::child_completed();
    }

    #[test]
    fn account_dispatch_leaves_active_submodule_unpopulated() {
        let seed = Seed::new();
        let module = Seed::new();
        let oid = module.git(&["rev-parse", "HEAD"]);
        seed.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--name",
            "lib",
            "--",
            module.root.to_str().unwrap(),
            "deps/lib",
        ]);
        seed.git(&["commit", "-qm", "active gitlink"]);
        seed.git(&["config", "submodule.lib.active", "true"]);
        seed.git(&["config", "submodule.recurse", "true"]);
        seed.git(&["config", "submodule.propagateBranches", "true"]);

        assert!(seed.root.join("deps/lib/.git").is_file());
        assert!(seed.root.join(".git/modules/lib").is_dir());
        let module_refs = || {
            seed.git(&[
                "--git-dir=.git/modules/lib",
                "for-each-ref",
                "--format=%(refname) %(objectname)",
            ])
        };
        let before = module_refs();
        assert!(!before.is_empty());

        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        assert_eq!(
            fs::read_dir(handle.path.join("deps/lib")).unwrap().count(),
            0
        );
        assert_eq!(
            seed.git_text(
                Some(&handle.path),
                &["ls-files", "--stage", "--", "deps/lib"]
            ),
            format!("160000 {oid} 0\tdeps/lib")
        );
        assert_eq!(module_refs(), before);
    }

    #[test]
    fn account_dispatch_git_timeout() {
        let seed = Seed::new();
        let pid = Cell::new(None);
        let lock = seed
            .root
            .join(".git/refs/heads")
            .join(format!("{BRANCH}.lock"));
        fs::create_dir(lock.parent().unwrap()).unwrap();
        let after_spawn = |child_pid| {
            pid.set(Some(libc::pid_t::try_from(child_pid).unwrap()));
            write_new(&lock, b"");
        };
        let seams = AccountWorktreeSeams {
            add_program: Some(seed.script("stall", "exec /bin/sleep 3\n")),
            add_timeout: Some(std::time::Duration::from_secs(1)),
            after_add_spawn: Some(&after_spawn),
            ..Default::default()
        };
        let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
        assert!(
            matches!(error.cause, AccountWorktreeFailure::Timeout("worktree add")),
            "{error:?}"
        );
        let pid = pid
            .get()
            .expect("after-add-spawn callback must record the PID");
        assert!(!crate::executor_process_unix::process_alive(pid).unwrap());
        for path in [seed.tree(), seed.scratch(), seed.admin(), lock.clone()] {
            assert!(error.left.contains(&path), "{error:?}");
        }
        assert!(seed.tree().is_dir());
        assert!(seed.scratch().is_dir());
        assert!(lock.is_file());
    }

    #[test]
    fn account_dispatch_worktree_parity() {
        let output = fixture::child_command(module_path!(), "legacy_parity_child", false)
            .env("FIXTURE_PARITY", "1")
            .output()
            .unwrap();
        fixture::passed_once(&output);
    }

    #[test]
    fn legacy_parity_child() {
        if std::env::var_os("FIXTURE_PARITY").is_none() {
            return;
        }
        fixture::assert_legacy_environment();
        let account = Seed::new();
        account.tracked_evidence();
        let legacy = Seed::new();
        legacy.tracked_evidence();
        let legacy_handle = create_dispatch_worktree(
            &legacy.root,
            ID,
            "HEAD",
            BRIEF,
            Some(&legacy.root.join(".mir/dispatch-worktrees")),
        )
        .unwrap();
        let handle = create_account_dispatch_worktree(&account.root, ID, BRIEF).unwrap();
        assert_eq!(handle.path, account.tree());
        assert_eq!(snapshot(&handle.path), snapshot(&legacy_handle.path));
        for (seed, tree) in [(&account, &handle.path), (&legacy, &legacy_handle.path)] {
            assert!(seed.admin().join("index").is_file());
            assert_eq!(
                seed.git_text(Some(tree), &["rev-parse", "HEAD"]),
                handle.base_commit
            );
            assert_eq!(
                seed.git_text(Some(tree), &["symbolic-ref", "--short", "HEAD"]),
                handle.branch
            );
            assert_eq!(
                fs::read(tree.join(".mir/repo-profile.toml")).unwrap(),
                b"fixture profile\n"
            );
            for (path, mode) in [
                ("executable", 0o755),
                (".mir/repo-profile.toml", 0o640),
                (".mir-dispatch/brief.md", 0o600),
                (".mir-dispatch/status.json", 0o600),
            ] {
                assert_eq!(fs::metadata(tree.join(path)).unwrap().mode() & 0o777, mode);
            }
        }
        assert_eq!(handle.branch, BRANCH);
        assert!(handle.scratch.is_dir());
        assert!(!legacy.scratch().exists());
        fixture::child_completed();
    }

    #[test]
    fn account_dispatch_worktree_post_check() {
        let seed = Seed::new();
        let outside = seed.temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        write_new(outside.join("canary"), b"foreign");
        let moved = seed.temp.path().join("moved");
        let swap = |path: &Path| {
            fs::rename(path, &moved).unwrap();
            symlink(&outside, path).unwrap();
        };
        let seams = AccountWorktreeSeams {
            after_add: Some(&swap),
            ..Default::default()
        };
        let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
        assert!(
            matches!(error.cause, AccountWorktreeFailure::Unsafe(_)),
            "{error:?}"
        );
        assert!(error.left.contains(&seed.tree()));
        assert!(seed.tree().is_symlink());
        assert_eq!(fs::read(outside.join("canary")).unwrap(), b"foreign");
        assert!(!outside.join(".mir-dispatch").exists());
        assert!(!moved.join(".mir-dispatch").exists());
    }

    #[test]
    fn account_dispatch_evidence_refuses_replaced_tree() {
        let seed = Seed::new();
        let moved = seed.temp.path().join("moved");
        let swap = |path: &Path| {
            fs::rename(path, &moved).unwrap();
            fs::create_dir_all(path.join(".mir-dispatch")).unwrap();
            write_new(path.join(".mir-dispatch/brief.md"), b"foreign");
        };
        let seams = AccountWorktreeSeams {
            before_evidence: Some(&swap),
            ..Default::default()
        };
        assert!(allocate_account_worktree(&seed.root, ID, BRIEF, &seams).is_err());
        assert_eq!(
            fs::read(seed.tree().join(".mir-dispatch/brief.md")).unwrap(),
            b"foreign"
        );
        assert!(!moved.join(".mir-dispatch").exists());
    }

    #[test]
    fn account_dispatch_refuses_writable_checkout_evidence_dir() {
        for parent in [".mir-dispatch", ".mir"] {
            let child = fixture::child_command(module_path!(), "writable_evidence_child", false);
            let output = Command::new("/bin/sh")
                .env_clear()
                .current_dir("/")
                .args(["-ec", "(umask 0002; exec \"$@\")", "fixture"])
                .arg(child.get_program())
                .args(child.get_args())
                .env("FIXTURE_WRITABLE_EVIDENCE", parent)
                .output()
                .unwrap();
            fixture::passed_once(&output);
        }
    }

    #[test]
    fn writable_evidence_child() {
        let Some(parent) = std::env::var_os("FIXTURE_WRITABLE_EVIDENCE") else {
            return;
        };
        let seed = Seed::new();
        seed.tracked_evidence();
        // Isolate the checked-out dispatch parent from other mode checks.
        let owner_write = |path: &Path| {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        owner_write(&seed.root.join(".mir"));
        let git = seed.root.join(".git");
        for dir in [
            "",
            "refs",
            "refs/heads",
            "logs",
            "logs/refs",
            "logs/refs/heads",
            "objects",
            "objects/info",
            "objects/pack",
        ] {
            owner_write(&git.join(dir));
        }
        let admit_admin = |_: &Path| owner_write(&seed.admin());
        // Keep the parent under test writable and make the other one safe.
        let admit_profile = |tree: &Path| {
            let other = if parent == ".mir" {
                ".mir-dispatch"
            } else {
                ".mir"
            };
            owner_write(&tree.join(other));
        };
        let seams = AccountWorktreeSeams {
            after_add: Some(&admit_admin),
            after_checkout: Some(&admit_profile),
            ..Default::default()
        };
        let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
        let refused = seed.tree().join(&parent);
        assert!(
            matches!(&error.cause, AccountWorktreeFailure::Unsafe(path) if *path == refused),
            "{error:?}"
        );
        for path in [seed.tree(), seed.admin()] {
            assert!(error.left.contains(&path) && path.is_dir(), "{error:?}");
        }
        for (path, expected) in [
            (".mir-dispatch/brief.md", b"tracked brief".as_slice()),
            (".mir-dispatch/status.json", b"tracked status"),
            (".mir/repo-profile.toml", b"tracked profile"),
        ] {
            assert_eq!(
                fs::read(seed.tree().join(path)).unwrap(),
                expected,
                "{path}"
            );
        }
        fixture::child_completed();
    }

    #[test]
    fn account_dispatch_evidence_refuses_late_leaf() {
        let seed = Seed::new();
        let occupy = |tree: &Path| {
            let dir = tree.join(".mir-dispatch");
            fs::create_dir(&dir).unwrap();
            write_new(dir.join("brief.md"), b"canary");
        };
        let seams = AccountWorktreeSeams {
            before_evidence: Some(&occupy),
            ..Default::default()
        };
        let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
        let tree = seed.tree();
        let brief = tree.join(".mir-dispatch/brief.md");
        assert!(
            matches!(&error.cause, AccountWorktreeFailure::Collision(path) if *path == brief),
            "{error:?}"
        );
        for path in [&tree, &seed.admin()] {
            assert!(error.left.contains(path) && path.is_dir(), "{error:?}");
        }
        assert_eq!(fs::read(brief).unwrap(), b"canary");
    }

    #[test]
    fn account_dispatch_post_check_retains_registration() {
        let seed = Seed::new();
        let alternative = seed.git(&["commit-tree", "HEAD^{tree}", "-m", "alternative"]);
        let branch = seed.root.join(".git/refs/heads").join(BRANCH);
        let swap = |tree: &Path| {
            write_new(tree.join("foreign"), b"canary");
            fs::write(&branch, format!("{alternative}\n")).unwrap();
        };
        let seams = AccountWorktreeSeams {
            after_add: Some(&swap),
            ..Default::default()
        };
        let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
        assert!(
            matches!(error.cause, AccountWorktreeFailure::Unsafe(_)),
            "{error:?}"
        );
        assert!(error.left.contains(&branch));
        assert!(seed.tree().exists(), "{error:?}");
        assert_eq!(fs::read(seed.tree().join("foreign")).unwrap(), b"canary");
        assert!(seed.admin().exists());
        assert!(seed.scratch().exists());
        assert_eq!(seed.git(&["rev-parse", BRANCH]), alternative);
    }

    #[test]
    fn account_dispatch_refuses_branch_drift_after_checkout() {
        let seed = Seed::new();
        let alternative = seed.git(&["commit-tree", "HEAD^{tree}", "-m", "alternative"]);
        let branch = seed.root.join(".git/refs/heads").join(BRANCH);
        let drift = |tree: &Path| {
            assert!(tree.join("tracked").is_file());
            fs::write(&branch, format!("{alternative}\n")).unwrap();
        };
        let seams = AccountWorktreeSeams {
            after_checkout: Some(&drift),
            ..Default::default()
        };
        let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
        let tree = seed.tree();
        assert!(
            matches!(&error.cause, AccountWorktreeFailure::Unsafe(path) if path == &tree),
            "{error:?}"
        );
        let scratch = seed.scratch();
        for path in [
            tree.clone(),
            seed.admin(),
            branch,
            scratch.join("home"),
            scratch,
        ] {
            assert!(error.left.contains(&path) && path.exists(), "{error:?}");
        }
        assert_eq!(seed.git(&["rev-parse", BRANCH]), alternative);
        assert!(!tree.join(".mir-dispatch").exists());
    }

    #[test]
    fn account_dispatch_failed_checkout_retains_registration() {
        let seed = Seed::new();
        let base = seed.invalid_checkout_base();
        let tree = seed.tree();
        let admin = seed.admin();
        let branch = seed.root.join(".git/refs/heads").join(BRANCH);
        let scratch = seed.scratch();
        let home = scratch.join("home");
        let residue = || {
            (
                snapshot(&tree),
                fs::read(tree.join(".git")).unwrap(),
                snapshot(&admin),
                fs::read(&branch).unwrap(),
            )
        };
        let registered = Cell::new(None);
        let capture = |_: &Path| registered.set(Some(residue()));
        let seams = AccountWorktreeSeams {
            after_add: Some(&capture),
            ..Default::default()
        };
        let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
        assert!(
            tree.is_dir() && admin.is_dir() && branch.is_file(),
            "checkout discarded registration: {error:?}"
        );
        assert!(
            matches!(
                error.cause,
                AccountWorktreeFailure::Git("read-tree", Some(128))
            ),
            "{error:?}"
        );
        assert!(scratch.is_dir() && home.is_dir());
        for path in [&tree, &admin, &branch, &scratch, &home] {
            assert!(error.left.contains(path), "{error:?}");
        }
        let registered = registered.into_inner().expect("registration succeeded");
        assert!(registered.0.is_empty());
        assert_eq!(registered.3, format!("{base}\n").as_bytes());
        assert_eq!(residue(), registered);
    }
}
