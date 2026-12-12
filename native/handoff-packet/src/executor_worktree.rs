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

fn render_evidence(path: &Path, text: &str) -> Result<String> {
    Ok(match path.extension().and_then(OsStr::to_str) {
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
    })
}

// Callers select the root before mutable hooks; descendants never resolve again.
pub(crate) fn secure_write_contained(path: &DispatchPath, text: &str, append: bool) -> Result<()> {
    reject_links(path)?;
    let text = render_evidence(&path.io, text)?;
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
    private_write(
        &worktree.tree.join(".mir-dispatch/status.json"),
        &render_status(&text, state, fields)?,
        false,
    )
}

fn render_status(text: &str, state: &str, fields: &Value) -> Result<String> {
    let mut data = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text)?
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
    crate::executor_ledger_json::render(&layout, &redact_structured_value(&data)?)
        .map_err(Error::Invalid)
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

fn merge_path_eligible(path: &str, allow_harness_self_modify: bool) -> bool {
    let harness = [".claude/", ".ai-harness/", "config/", "docs/"]
        .iter()
        .any(|prefix| path.starts_with(prefix));
    path == "tasks/tdd.json"
        || (!path.starts_with("tasks/") && (!harness || allow_harness_self_modify))
}

fn merge_path_within_repo(path: &str) -> bool {
    !Path::new(path).is_absolute()
        && !Path::new(path)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        && !path.contains('\0')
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
        if !merge_path_eligible(path, allow_harness_self_modify) {
            outcome.skipped.push(path.clone());
            continue;
        }
        if !merge_path_within_repo(path) {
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

const DISPATCH_EVIDENCE: [&str; 6] = [
    "reviewer.json",
    "brief.md",
    "status.json",
    "result.json",
    "events.jsonl",
    "dispatch-events.jsonl",
];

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
    for filename in DISPATCH_EVIDENCE {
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

#[cfg(unix)]
pub use account_worktree::{
    AccountWorktreeError, AccountWorktreeFailure, CheckedWorktree, RecheckedWorktree,
    create_account_dispatch_worktree, finalize_account_dispatch, recheck_account_worktree,
};
#[cfg(unix)]
pub(crate) use account_worktree::{
    CheckedProviderSinks, VerifierSupply, check_account_dispatch_worktree,
    finalize_account_dispatch_with_supply,
};

#[cfg(unix)]
pub(crate) const ACCOUNT_GIT_METADATA_LIMIT: usize = 1024 * 1024;

#[cfg(unix)]
mod account_worktree {
    use super::*;
    use crate::account_executor::{
        DispatchGateError, VerifiedAccountVerifier, admit_account_verifiers,
    };
    use crate::adoption_fs::{
        Parent, StagedFile, VerifierDirectory, close_descriptors_on_exec, owns_file, parent,
        set_mode,
    };
    use crate::adoption_fs::{open_verifier_directory, visit_directory};
    use crate::executor_dispatch::DispatchOutcome;
    use crate::executor_dispatch_provider::{AccountWorkerError, RetainedTransport};
    use crate::executor_finalize::{self, FinalizeOptions, FinalizeResult};
    use crate::executor_local::LocalConfig;
    use crate::executor_process_unix::{nonblocking, signal_group};
    use crate::executor_review::{AccountReviewer, ReviewEvidence, render_reviewer};
    use crate::executor_sweep::{AccountScan, GitMetadataTree, scan_git_metadata};
    use crate::executor_verifier::{
        self, AccountVerifierError, AttemptGroups, GateOptions, GroupsConfirmedEmpty,
        ProviderGroupConfirmed, Verification, run_account_verifier_with,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::OsString;
    use std::io::{BufRead, BufReader, Seek};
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
    const METADATA_LIMIT: usize = ACCOUNT_GIT_METADATA_LIMIT;
    const STATUS_LIMIT: usize = 64 * 1024;
    // Documents have a 1 MiB input budget. JSONL has no total cap: bound each
    // record to 1 MiB, including its terminator, before parsing or rendering.
    const ARCHIVE_INPUT_LIMIT: u64 = 1024 * 1024;
    const ARCHIVE_RECORD_LIMIT: u64 = 1024 * 1024;

    fn check_status_size(text: &str) -> io::Result<()> {
        if text.len() > STATUS_LIMIT {
            return Err(crate::account_executor::file_limit(
                "dispatch status",
                STATUS_LIMIT as u64,
            ));
        }
        Ok(())
    }

    fn read_bounded_status(file: &mut File) -> io::Result<String> {
        let mut text = String::new();
        file.take(STATUS_LIMIT as u64 + 1)
            .read_to_string(&mut text)?;
        check_status_size(&text)?;
        Ok(text)
    }

    type AccountResult<T> = std::result::Result<T, AccountWorktreeFailure>;

    #[derive(Debug)]
    pub enum AccountWorktreeFailure {
        Collision(PathBuf),
        Compatibility(&'static str),
        Unsafe(PathBuf),
        Timeout(&'static str),
        Git(&'static str, Option<i32>),
        Io(io::Error),
        Evidence(Error),
        Gate(executor_verifier::Error),
        Verifier(DispatchGateError),
        MergeVerification(PathBuf, Box<Self>),
        Finalize(executor_finalize::Error),
        GroupUnconfirmed,
        ReviewGroupUnconfirmed(RetainedTransport),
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
                Self::Gate(error) => error.fmt(f),
                Self::Finalize(error) => error.fmt(f),
                Self::GroupUnconfirmed | Self::ReviewGroupUnconfirmed(_) => {
                    f.write_str("group-unconfirmed")
                }
                Self::Verifier(error) => write!(f, "{error:?}"),
                Self::MergeVerification(path, cause) => {
                    write!(
                        f,
                        "merge verification failed for {}: {cause}",
                        path.display()
                    )
                }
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
    pub struct AccountWorktreeError {
        pub cause: AccountWorktreeFailure,
        // Named slots that may contain residue, including objects moved from those slots.
        pub left: Vec<PathBuf>,
    }

    #[derive(Debug)]
    pub struct CheckedWorktree {
        pub path: PathBuf,
        pub scratch: PathBuf,
        pub(super) branch: String,
        pub(super) base_commit: String,
        pub(super) identities: (Identity, Identity),
        pub(super) admin_identity: Identity,
        pub(super) common: (PathBuf, Identity),
        pub(super) invoking: (PathBuf, Identity),
        provider_dirs: (Identity, Identity),
        brief: AllocationBrief,
    }

    #[derive(Debug)]
    struct AllocationBrief {
        file: File,
        text: String,
    }

    #[cfg(test)]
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
        pub(super) after_source_stage: Option<&'a dyn Fn()>,
        pub(super) before_source_commit: Option<&'a dyn Fn(&Command)>,
        pub(super) before_status: Option<&'a dyn Fn()>,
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

    #[cfg(test)]
    #[derive(PartialEq, Eq)]
    enum SlotPhase {
        Observed,
        BeforeOpen,
        AfterOpen,
    }

    fn regular_file(
        path: &Path,
        info: &fs::Metadata,
        fence: Option<&Fences<'_>>,
    ) -> AccountResult<()> {
        if !info.is_file() || info.nlink() != 1 {
            return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
        }
        if let Some(fence) = fence {
            fence.device(path, info)?;
            if info.uid() != fence.owner {
                return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
            }
        }
        Ok(())
    }

    fn open_regular_slot(
        entry: &Parent,
        path: &Path,
        fence: Option<&Fences<'_>>,
        open: fn(&Parent) -> io::Result<File>,
        open_error: impl Fn(io::Error) -> AccountWorktreeFailure,
        #[cfg(test)] seam: impl Fn(SlotPhase),
    ) -> AccountResult<File> {
        let slot = entry.slot_metadata()?;
        let kind = slot.st_mode & libc::S_IFMT;
        if kind == libc::S_IFLNK {
            // Preserve the no-follow open error for callers that expose it.
            return Err(open_error(io::Error::from_raw_os_error(libc::ELOOP)));
        }
        if kind != libc::S_IFREG || slot.st_nlink != 1 {
            return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
        }
        #[cfg(test)]
        seam(SlotPhase::BeforeOpen);
        let file = open(entry).map_err(open_error)?;
        #[cfg(test)]
        seam(SlotPhase::AfterOpen);
        let info = file.metadata()?;
        #[allow(
            clippy::unnecessary_cast,
            reason = "st_dev has a platform-specific type"
        )]
        let device = slot.st_dev as u64;
        if info.dev() != device || info.ino() != slot.st_ino {
            return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
        }
        regular_file(path, &info, fence)?;
        Ok(file)
    }

    fn metadata_bytes(entry: &Parent, path: &Path) -> AccountResult<Vec<u8>> {
        let file = open_regular_slot(
            entry,
            path,
            None,
            Parent::open_file,
            Into::into,
            #[cfg(test)]
            |_| {},
        )?;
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
            // Git strips a trailing CR from these pointers; refuse any CR so both readers agree.
            .filter(|value| {
                !value.is_empty()
                    && !value.contains(&b'\n')
                    && !value.contains(&b'\r')
                    && !value.contains(&0)
            })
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

    pub(super) struct Directory {
        pub(super) path: PathBuf,
        descriptor: File,
        creation: Option<VerifierDirectory>,
        #[cfg(test)]
        observed_owner: Option<u32>,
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

        fn fence(&self) -> AccountResult<Fences<'static>> {
            let info = self.descriptor.metadata()?;
            Ok(Fences {
                device: info.dev(),
                #[cfg(test)]
                owner: self.observed_owner.unwrap_or_else(|| info.uid()),
                #[cfg(not(test))]
                owner: info.uid(),
                #[cfg(test)]
                foreign_device: None,
                #[cfg(not(test))]
                lifetime: std::marker::PhantomData,
            })
        }

        pub(super) fn identity(&self) -> AccountResult<Identity> {
            self.verify()?;
            self.child(".")?
                .object_identity(true)?
                .ok_or_else(|| AccountWorktreeFailure::Unsafe(self.path.clone()))
        }

        fn check_identity(&self, expected: Identity) -> AccountResult<()> {
            let unsafe_path = || AccountWorktreeFailure::Unsafe(self.path.clone());
            if self.identity().map_err(|_| unsafe_path())? != expected {
                return Err(unsafe_path());
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy)]
    struct Fences<'a> {
        device: u64,
        owner: u32,
        #[cfg(test)]
        foreign_device: Option<&'a Path>,
        #[cfg(not(test))]
        lifetime: std::marker::PhantomData<&'a Path>,
    }

    impl Fences<'_> {
        fn device(&self, path: &Path, info: &fs::Metadata) -> AccountResult<()> {
            #[cfg(test)]
            if self.foreign_device == Some(path) {
                return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
            }
            if info.dev() != self.device {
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
                #[cfg(test)]
                observed_owner: None,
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
        deadline: Instant,
        action: &'static str,
        mut retain: impl FnMut(&[u8]) -> AccountResult<()>,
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
                Ok(count) => retain(&buffer[..count])?,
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
        mut retain_stdout: impl FnMut(&[u8]) -> AccountResult<()>,
    ) -> AccountResult<()> {
        let mut errors = Vec::new();
        let mut retain_stderr = |chunk: &[u8]| retain_git_output(&mut errors, chunk);
        loop {
            if Instant::now() >= deadline {
                return Err(AccountWorktreeFailure::Timeout(action));
            }
            git_output(&mut stdout, deadline, action, &mut retain_stdout)?;
            git_output(&mut stderr, deadline, action, &mut retain_stderr)?;
            if let Some(status) = try_wait()? {
                git_output(&mut stdout, deadline, action, &mut retain_stdout)?;
                git_output(&mut stderr, deadline, action, &mut retain_stderr)?;
                return if status.success() {
                    Ok(())
                } else {
                    Err(AccountWorktreeFailure::Git(action, status.code()))
                };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn retain_git_output(bytes: &mut Vec<u8>, chunk: &[u8]) -> AccountResult<()> {
        if bytes.len() + chunk.len() > METADATA_LIMIT {
            return Err(io::Error::other("Git output exceeded limit").into());
        }
        bytes.extend_from_slice(chunk);
        Ok(())
    }

    fn check_git_common_pointer(admin: &Path, common: &Path) -> AccountResult<()> {
        let path = admin.join("commondir");
        let unsafe_pointer = |_| AccountWorktreeFailure::Unsafe(path.clone());
        let entry = parent(Path::new("/"), &path).map_err(unsafe_pointer)?;
        let valid = if admin == common {
            !exists(&entry).map_err(unsafe_pointer)?
        } else {
            let pointer = metadata_bytes(&entry, &path)
                .map_err(|_| AccountWorktreeFailure::Unsafe(path.clone()))?;
            metadata_path(admin, &pointer, b"").is_ok_and(|resolved| resolved == common)
        };
        if !valid {
            return Err(AccountWorktreeFailure::Unsafe(path));
        }
        Ok(())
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
            |_| Ok(()),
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
        let result = git_output(&mut SlowByte(deadline), deadline, "test drain", |chunk| {
            retain_git_output(&mut bytes, chunk)
        });
        assert!(
            matches!(result, Err(AccountWorktreeFailure::Timeout("test drain"))),
            "{result:?}"
        );
    }

    #[test]
    fn account_dispatch_git_presence_drains_and_requires_success() {
        use std::os::unix::process::ExitStatusExt;

        let size = METADATA_LIMIT + 1;
        for code in [0, 7] {
            let mut drained = 0;
            let result = poll_git_output(
                io::repeat(b'x').take(size as u64),
                io::empty(),
                || Ok(Some(ExitStatus::from_raw(code << 8))),
                Instant::now() + Duration::from_secs(10),
                "test presence",
                |chunk| {
                    drained += chunk.len();
                    Ok(())
                },
            );
            assert_eq!(drained, size);
            if code == 0 {
                assert!(result.is_ok(), "{result:?}");
            } else {
                assert!(matches!(
                    result,
                    Err(AccountWorktreeFailure::Git("test presence", Some(7)))
                ));
            }
        }
    }

    pub(super) struct Git<'a> {
        pub(super) tree: &'a Path,
        pub(super) dir: &'a Path,
        pub(super) common: Option<&'a Path>,
        pub(super) home: Option<&'a Path>,
        #[cfg(test)]
        pub(super) seams: &'a AccountWorktreeSeams<'a>,
    }

    impl Git<'_> {
        pub(super) fn run(
            &self,
            action: &'static str,
            args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        ) -> AccountResult<Vec<u8>> {
            self.run_with_env(action, args, &[])
        }

        fn run_with_env(
            &self,
            action: &'static str,
            args: impl IntoIterator<Item = impl AsRef<OsStr>>,
            env: &[(&str, &OsStr)],
        ) -> AccountResult<Vec<u8>> {
            let mut bytes = Vec::new();
            self.launch(
                action,
                args,
                env,
                Stdio::null(),
                || {},
                |chunk| retain_git_output(&mut bytes, chunk),
            )?;
            Ok(bytes)
        }

        fn has_output(
            &self,
            action: &'static str,
            args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        ) -> AccountResult<bool> {
            let mut present = false;
            self.launch(
                action,
                args,
                &[],
                Stdio::null(),
                || {},
                |_| {
                    present = true;
                    Ok(())
                },
            )?;
            Ok(present)
        }

        fn launch(
            &self,
            action: &'static str,
            args: impl IntoIterator<Item = impl AsRef<OsStr>>,
            env: &[(&str, &OsStr)],
            stdin: Stdio,
            on_spawn: impl FnOnce(),
            retain_stdout: impl FnMut(&[u8]) -> AccountResult<()>,
        ) -> AccountResult<()> {
            let is_add = action == "worktree add";
            let program = Path::new(GIT);
            #[cfg(test)]
            let program = if is_add {
                self.seams.add_program.as_deref().unwrap_or(Path::new(GIT))
            } else {
                program
            };
            if !fs::symlink_metadata(program)?.is_file()
                || !crate::executor_process_unix::path_access(program, libc::X_OK)
            {
                return Err(AccountWorktreeFailure::Unsafe(program.to_owned()));
            }
            let limit = if is_add {
                Duration::from_secs(60)
            } else {
                Duration::from_secs(10)
            };
            #[cfg(test)]
            let limit = if is_add {
                self.seams.add_timeout.unwrap_or(limit)
            } else {
                limit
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
            if let Some(common) = self.common {
                // The files ref backend can still read commondir even with this override.
                check_git_common_pointer(self.dir, common)?;
                command.env("GIT_COMMON_DIR", common);
            }
            if let Some(home) = self.home {
                command.env("HOME", home);
            }
            command
                .envs(env.iter().copied())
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
                    "-c",
                    "core.attributesFile=/dev/null",
                    "-c",
                    "core.excludesFile=/dev/null",
                    "-c",
                    "core.symlinks=true",
                    "-c",
                    "worktree.useRelativePaths=false",
                ])
                .args(args)
                .stdin(stdin)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0);
            #[cfg(test)]
            if action == "commit-tree"
                && let Some(before_commit) = self.seams.before_source_commit
            {
                before_commit(&command);
            }
            close_descriptors_on_exec()?;
            #[cfg(test)]
            if action == "status"
                && let Some(before_status) = self.seams.before_status
            {
                before_status();
            }
            // Synchronous spawn and teardown (including kernel wait) are outside the enforceable polling timeout.
            let mut child = command.spawn()?;
            on_spawn();
            #[cfg(test)]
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
                poll_git_output(
                    stdout,
                    stderr,
                    || child.try_wait(),
                    deadline,
                    action,
                    retain_stdout,
                )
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

        fn check_linked_head(&self, refname: &str) -> AccountResult<()> {
            let expected = format!("{refname}\n");
            if self.run("symbolic-ref", ["symbolic-ref", "--no-recurse", "HEAD"])?
                != expected.as_bytes()
                || self.run("symbolic-ref", ["symbolic-ref", "HEAD"])? != expected.as_bytes()
            {
                return Err(AccountWorktreeFailure::Unsafe(self.tree.to_owned()));
            }
            Ok(())
        }
    }

    fn checkout_metadata(
        fence: &Fences<'_>,
        root: &Directory,
        expected: Option<&CheckedWorktree>,
    ) -> AccountResult<(Directory, PathBuf, Identity)> {
        let marker = root.path.join(".git");
        let at_marker = || AccountWorktreeFailure::Unsafe(marker.clone());
        let entry = root.child(".git").map_err(|_| at_marker())?;
        let marker_is_dir = entry
            .object_identity(true)
            .map_err(|_| at_marker())?
            .is_some();
        let git_dir = if marker_is_dir {
            marker.clone()
        } else {
            metadata_path(
                &root.path,
                &root.read(".git").map_err(|_| at_marker())?,
                b"gitdir: ",
            )
            .map_err(|_| at_marker())?
        };
        if expected.is_some_and(|handle| handle.invoking.0 != git_dir) {
            return Err(at_marker());
        }
        let unsafe_admin = || AccountWorktreeFailure::Unsafe(git_dir.clone());
        let admin = if marker_is_dir {
            fence.open(&entry, git_dir.clone(), false, None)
        } else {
            fence.at(&git_dir)
        }
        .map_err(|_| unsafe_admin())?;
        let invoking_identity = admin.identity().map_err(|_| unsafe_admin())?;
        if let Some(handle) = expected
            && invoking_identity != handle.invoking.1
        {
            return Err(unsafe_admin());
        }
        let unsafe_common = || AccountWorktreeFailure::Unsafe(git_dir.join("commondir"));
        let has_common = exists(&admin.child("commondir").map_err(|_| unsafe_common())?)
            .map_err(|_| unsafe_common())?;
        if !has_common {
            if expected.is_some_and(|handle| handle.common.0 != git_dir) {
                return Err(unsafe_common());
            }
            return Ok((admin, git_dir, invoking_identity));
        }
        let pointer = admin.read("commondir").map_err(|_| unsafe_common())?;
        let common = metadata_path(&git_dir, &pointer, b"").map_err(|_| unsafe_common())?;
        if marker_is_dir
            || git_dir.parent() != Some(common.join("worktrees").as_path())
            || expected.is_some_and(|handle| handle.common.0 != common)
        {
            return Err(unsafe_common());
        }
        let unsafe_backlink = || AccountWorktreeFailure::Unsafe(git_dir.join("gitdir"));
        if admin
            .read("gitdir")
            .map_err(|_| unsafe_backlink())?
            .strip_suffix(b"\n")
            != Some(marker.as_os_str().as_bytes())
        {
            return Err(unsafe_backlink());
        }
        let common = fence
            .at(&common)
            .map_err(|_| AccountWorktreeFailure::Unsafe(common))?;
        Ok((common, git_dir, invoking_identity))
    }

    const UNSUPPORTED_SIGNING: &str = "unsupported local Git signing config";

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
            if key == b"commit.gpgsign" || key.starts_with(b"gpg.") {
                return Err(AccountWorktreeFailure::Compatibility(UNSUPPORTED_SIGNING));
            }
            if [
                b"filter.".as_slice(),
                b"hook.",
                b"include.",
                b"includeif.",
                b"lfs.",
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
                || matches!(
                    key.as_slice(),
                    b"core.sshcommand"
                        | b"core.gitproxy"
                        | b"core.attributesfile"
                        | b"core.excludesfile"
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
        Registrations(&'a Path, Option<&'a Path>),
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
        if let GitFiles::Registrations(_, Some(slot)) = files
            && path_exists(slot)?
        {
            return Err(AccountWorktreeFailure::Collision(slot.to_owned()));
        }
        let mut check = |path: PathBuf| {
            let charge = |scan: &mut AccountScan| {
                scan.entry(dir)
                    .map_err(|_| AccountWorktreeFailure::Unsafe(path.clone()))
            };
            if let GitFiles::Registrations(invoking, _) = files {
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

    fn check_index_slot(git_dir: &Path, scan: &mut AccountScan) -> AccountResult<()> {
        check_git_files(git_dir, GitFiles::Named(&["index"]), scan)?;
        check_index_lock(git_dir)
    }

    fn check_index_lock(git_dir: &Path) -> AccountResult<()> {
        let lock = lock_slot(&git_dir.join("index"));
        match fs::symlink_metadata(&lock) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            _ => Err(AccountWorktreeFailure::Unsafe(lock)),
        }
    }

    fn merge_index_without_link(bytes: &[u8], hash_len: usize) -> Option<()> {
        let body = bytes.get(..bytes.len().checked_sub(hash_len)?)?;
        let header: &[u8; 12] = body.first_chunk()?;
        let version = u32::from_be_bytes(header[4..8].try_into().ok()?);
        if &header[..4] != b"DIRC" || !matches!(version, 2..=4) {
            return None;
        }
        let count = u32::from_be_bytes(header[8..].try_into().ok()?);
        let mut rest = &body[12..];
        for _ in 0..count {
            // Stat data, object ID, flags and (in v3/v4) optional extended flags.
            let mut end = 40 + hash_len + 2;
            let flags = u16::from_be_bytes(rest.get(end - 2..end)?.try_into().ok()?);
            if flags & 0x4000 != 0 {
                if version == 2 {
                    return None;
                }
                end += 2;
            }
            if version == 4 {
                // The NUL-terminated suffix follows Git's prefix removal varint.
                end += rest.get(end..)?.iter().position(|byte| byte & 0x80 == 0)? + 1;
            }
            let name_len = rest.get(end..)?.iter().position(|byte| *byte == 0)?;
            if version < 4 && name_len.min(0xfff) != usize::from(flags & 0xfff) {
                return None;
            }
            end += name_len + 1;
            if version < 4 {
                end = end.next_multiple_of(8);
            }
            rest = rest.get(end..)?;
        }
        // Git can use a final EOIE record to load extensions independently.
        if let Some(eoie) = body
            .len()
            .checked_sub(12 + hash_len)
            .and_then(|offset| body.get(offset..))
            .filter(|footer| footer.starts_with(b"EOIE"))
            // A TREE record can hold the same four bytes; a real EOIE has this payload length.
            .filter(|footer| footer[4..8] == u32::try_from(4 + hash_len).unwrap_or(0).to_be_bytes())
            && u32::from_be_bytes(eoie[8..12].try_into().ok()?) as usize != body.len() - rest.len()
        {
            return None;
        }
        while !rest.is_empty() {
            let header: &[u8; 8] = rest.first_chunk()?;
            let len = u32::from_be_bytes(header[4..].try_into().ok()?) as usize;
            if &header[..4] == b"link" {
                return None;
            }
            rest = rest.get(8..)?.get(len..)?;
        }
        Some(())
    }

    fn check_merge_index(git_dir: &Path, oid: &str, required: bool) -> AccountResult<()> {
        for entry in fs::read_dir(git_dir)? {
            let entry = entry?;
            if entry.file_name().as_bytes().starts_with(b"sharedindex.") {
                return Err(AccountWorktreeFailure::Unsafe(entry.path()));
            }
        }
        let index = git_dir.join("index");
        let bytes = match metadata_bytes(&parent(git_dir, &index)?, &index) {
            Ok(bytes) => bytes,
            Err(AccountWorktreeFailure::Io(error))
                if !required && error.kind() == io::ErrorKind::NotFound =>
            {
                return Ok(());
            }
            Err(_) => return Err(AccountWorktreeFailure::Unsafe(index)),
        };
        if !matches!(oid.len(), 40 | 64)
            || merge_index_without_link(&bytes, oid.len() / 2).is_none()
        {
            return Err(AccountWorktreeFailure::Unsafe(index));
        }
        Ok(())
    }

    fn check_git_inputs(
        common: &Path,
        git_dir: &Path,
        slot: Option<&Path>,
        dispatch_admin: Option<&Path>,
    ) -> AccountResult<()> {
        let mut scan = AccountScan::new();
        check_git_files(common, GitFiles::TopLevel, &mut scan)?;
        check_git_files(
            &common.join("info"),
            GitFiles::Named(&["grafts", "attributes", "exclude"]),
            &mut scan,
        )?;
        check_git_files(
            &common.join("worktrees"),
            GitFiles::Registrations(git_dir, slot),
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
        if let Some(admin) = dispatch_admin {
            trees.push((admin.join("refs"), GitMetadataTree::Refs));
        }
        for (path, tree) in trees {
            if !matches!(scan_git_metadata(&path, tree, &mut scan), Ok(true)) {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
        }
        Ok(())
    }

    fn check_git_parents(
        fence: &Fences<'_>,
        common: &Directory,
    ) -> std::result::Result<(), (PathBuf, AccountWorktreeFailure)> {
        let present =
            |path: &Path| path_exists(path).map_err(|error| (path.to_owned(), error.into()));
        let open = |path: &Path| fence.at(path).map_err(|error| (path.to_owned(), error));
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
            if present(&path)? {
                open(&path)?;
            }
        }
        for suffix in [
            "objects/info/alternates",
            "objects/info/http-alternates",
            "reftable",
        ] {
            let path = common.path.join(suffix);
            if present(&path)? {
                return Err((
                    path,
                    AccountWorktreeFailure::Compatibility("unsupported Git storage"),
                ));
            }
        }
        for suffix in ["objects", "objects/info", "objects/pack"] {
            let path = common.path.join(suffix);
            if suffix == "objects" || present(&path)? {
                let held = open(&path)?;
                if suffix == "objects/pack" {
                    let at_pack = |error: io::Error| (path.clone(), error.into());
                    for entry in fs::read_dir(&path).map_err(at_pack)? {
                        let pack = entry.map_err(at_pack)?.path();
                        if pack.extension() == Some(OsStr::new("promisor")) {
                            return Err((
                                pack,
                                AccountWorktreeFailure::Compatibility("unsupported promisor pack"),
                            ));
                        }
                    }
                    held.verify().map_err(|error| (path, error))?;
                }
            }
        }
        Ok(())
    }

    fn check_registration(tree: &Directory, admin: &Directory) -> AccountResult<()> {
        check_registration_marker(tree, admin, &tree.read(".git")?)
    }

    fn check_registration_marker(
        tree: &Directory,
        admin: &Directory,
        marker_bytes: &[u8],
    ) -> AccountResult<()> {
        tree.verify()?;
        admin.verify()?;
        let marker = tree.path.join(".git");
        if marker_bytes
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

    #[allow(clippy::too_many_arguments)]
    fn write_evidence_file(
        fence: &Fences<'_>,
        dir: &Directory,
        name: &str,
        existed: bool,
        mut content: impl Read,
        mode: u32,
        open_error: impl Fn(io::Error) -> AccountWorktreeFailure,
        #[cfg(test)] seam: impl Fn(SlotPhase),
    ) -> AccountResult<File> {
        let path = dir.path.join(name);
        dir.verify()?;
        let entry = dir.child(name)?;
        #[cfg(test)]
        seam(SlotPhase::Observed);
        let mut file = if existed {
            open_regular_slot(
                &entry,
                &path,
                Some(fence),
                Parent::open_existing_private,
                open_error,
                #[cfg(test)]
                seam,
            )?
        } else {
            let file = match entry.create(&entry.name, 0o600) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(AccountWorktreeFailure::Collision(path));
                }
                result => result.map_err(open_error)?,
            };
            regular_file(&path, &file.metadata()?, Some(fence))?;
            file
        };
        set_mode(&file, mode)?;
        file.set_len(0)?;
        io::copy(&mut content, &mut file)?;
        Ok(file)
    }

    fn write_evidence(
        fence: &Fences<'_>,
        local_mir: &Directory,
        tree: &Directory,
        brief: &str,
        status: &Value,
        #[cfg(test)] before_evidence: Option<&dyn Fn(&Path)>,
        left: &mut Vec<PathBuf>,
    ) -> AccountResult<(Directory, AllocationBrief)> {
        let profile_name = "repo-profile.toml";
        let profile = local_mir.child(profile_name)?;
        let profile = match profile.slot_metadata() {
            Ok(slot) if matches!(slot.st_mode & libc::S_IFMT, libc::S_IFREG | libc::S_IFLNK) => {
                let input = open_regular_slot(
                    &profile,
                    &local_mir.path.join(profile_name),
                    Some(fence),
                    Parent::open_file,
                    Into::into,
                    #[cfg(test)]
                    |_| {},
                )?;
                let info = input.metadata()?;
                Some((input, info.mode() & 0o7777))
            }
            // An occupied slot of another type is refused, never skipped.
            Ok(_) => {
                return Err(AccountWorktreeFailure::Unsafe(
                    local_mir.path.join(profile_name),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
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
        #[cfg(test)]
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
                Into::into,
                #[cfg(test)]
                |_| {},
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
            write_evidence_file(
                fence,
                &dispatch,
                name,
                existed,
                text.as_bytes(),
                0o600,
                Into::into,
                #[cfg(test)]
                |_| {},
            )
        };
        let file = write("brief.md", brief_existed, &brief)?;
        write("status.json", status_existed, &status)?;
        Ok((dispatch, AllocationBrief { file, text: brief }))
    }

    pub fn create_account_dispatch_worktree(
        root: &Path,
        id: &str,
        brief: &str,
    ) -> std::result::Result<CheckedWorktree, AccountWorktreeError> {
        allocate_account_worktree(
            root,
            id,
            brief,
            #[cfg(test)]
            &AccountWorktreeSeams::default(),
        )
    }

    pub(super) fn allocate_account_worktree(
        root: &Path,
        id: &str,
        brief: &str,
        #[cfg(test)] seams: &AccountWorktreeSeams<'_>,
    ) -> std::result::Result<CheckedWorktree, AccountWorktreeError> {
        allocate_or_check_account_worktree(
            root,
            id,
            Some(brief),
            #[cfg(test)]
            seams,
        )
        .and_then(|job| {
            job.ok_or_else(|| AccountWorktreeError {
                cause: AccountWorktreeFailure::Compatibility(
                    "account worktree allocation was not started",
                ),
                left: Vec::new(),
            })
        })
    }

    pub(crate) fn check_account_dispatch_worktree(
        root: &Path,
        id: &str,
    ) -> std::result::Result<(), AccountWorktreeError> {
        allocate_or_check_account_worktree(
            root,
            id,
            None,
            #[cfg(test)]
            &AccountWorktreeSeams::default(),
        )
        .map(|_| ())
    }

    fn allocate_or_check_account_worktree(
        root: &Path,
        id: &str,
        brief: Option<&str>,
        #[cfg(test)] seams: &AccountWorktreeSeams<'_>,
    ) -> std::result::Result<Option<CheckedWorktree>, AccountWorktreeError> {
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
                #[cfg(test)]
                foreign_device: seams.foreign_device.as_deref(),
                #[cfg(not(test))]
                lifetime: std::marker::PhantomData,
            };
            fence.device(root, &descriptor.metadata()?)?;
            let root_dir = Directory {
                path: root.to_owned(),
                descriptor,
                creation: None,
                #[cfg(test)]
                observed_owner: None,
            };
            root_dir.verify()?;
            let (common, git_dir, invoking_identity) = checkout_metadata(&fence, &root_dir, None)?;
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

            check_git_inputs(&common.path, &git_dir, Some(&admin), None)?;
            let mut git = Git {
                tree: root,
                dir: &git_dir,
                common: None,
                home: None,
                #[cfg(test)]
                seams,
            };
            check_git_parents(&fence, &common).map_err(|(_, cause)| cause)?;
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
                || checkout_metadata(&fence, &root_dir, None)?.1 != git_dir
            {
                return Err(AccountWorktreeFailure::Unsafe(common.path));
            }
            let Some(brief) = brief else {
                return Ok(None);
            };
            #[cfg(test)]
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

            #[cfg(test)]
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
                linked.check_linked_head(&refname)?;
                if linked.head()? != head {
                    return Err(AccountWorktreeFailure::Unsafe(tree.path.clone()));
                }
                check_registration(&tree, &admin)
            };
            check_linked()?;
            linked.run("read-tree", ["read-tree", "-u", "--reset", "HEAD"])?;
            #[cfg(test)]
            if let Some(after_checkout) = seams.after_checkout {
                after_checkout(&tree.path);
            }
            check_linked()?;
            let (dispatch, brief) = write_evidence(
                &fence,
                &mir,
                &tree,
                brief,
                &json!({"dispatch_id": id, "state": "created", "base_commit": base}),
                #[cfg(test)]
                seams.before_evidence,
                &mut left,
            )?;
            let tmp = fence.create(&dispatch, "tmp", &mut left)?;
            let provider_dirs = (dispatch.identity()?, tmp.identity()?);
            let identities = (tree.identity()?, scratch.identity()?);
            Ok(Some(CheckedWorktree {
                path: tree.path,
                scratch: scratch.path,
                branch,
                base_commit: base.to_owned(),
                identities,
                provider_dirs,
                brief,
                admin_identity: admin.identity()?,
                common: (common.path.clone(), common.identity()?),
                invoking: (git_dir, invoking_identity),
            }))
        })();
        result.map_err(|cause| AccountWorktreeError { cause, left })
    }

    pub struct RecheckedWorktree<'a> {
        root: Directory,
        fence: Fences<'static>,
        invoking: (PathBuf, Identity),
        pub(super) tree: Directory,
        pub(super) admin: Directory,
        pub(super) scratch: Directory,
        scratch_identity: Identity,
        tree_identity: Identity,
        provider_dirs: &'a (Identity, Identity),
        brief: &'a AllocationBrief,
        pub(super) common: Directory,
        pub(super) branch: &'a str,
        base_commit: &'a str,
    }

    impl RecheckedWorktree<'_> {
        pub(crate) fn scratch_identity(&self) -> Identity {
            self.scratch_identity
        }

        fn verify_root(&self, root: &Path) -> AccountResult<()> {
            if root.as_os_str() != self.root.path.as_os_str() {
                return Err(AccountWorktreeFailure::Unsafe(root.to_owned()));
            }
            self.root.verify()
        }

        fn verify_invoking(&self) -> AccountResult<()> {
            self.common.verify()?;
            let (invoking, identity) = &self.invoking;
            self.fence
                .at(invoking)
                .map_err(|_| AccountWorktreeFailure::Unsafe(invoking.clone()))?
                .check_identity(*identity)
        }

        fn check_review_brief(&self) -> AccountResult<bool> {
            let path = self.tree.path.join(".mir-dispatch");
            let dir = self
                .fence
                .open(&self.tree.child(".mir-dispatch")?, path, true, None)?;
            dir.check_identity(self.provider_dirs.0)?;
            let slot = dir.child("brief.md")?;
            let file = open_regular_slot(
                &slot,
                &dir.path.join("brief.md"),
                Some(&self.fence),
                Parent::open_file,
                Into::into,
                #[cfg(test)]
                |_| {},
            )?;
            let info = file.metadata()?;
            let original = self.brief.file.metadata()?;
            if (info.dev(), info.ino()) != (original.dev(), original.ino()) {
                return Ok(false);
            }
            let expected = self.brief.text.as_bytes();
            let mut bytes = Vec::new();
            file.take(expected.len() as u64 + 1)
                .read_to_end(&mut bytes)?;
            dir.verify()?;
            Ok(bytes == expected && owns_file(&slot, &slot.name, &self.brief.file))
        }
    }

    pub(crate) struct CheckedProviderSinks<'held, 'job> {
        held: &'held RecheckedWorktree<'job>,
        dispatch: Directory,
        tmp: Directory,
        events: Parent,
        output: Option<File>,
    }

    impl RecheckedWorktree<'_> {
        pub(crate) fn attempt_worktree(&self, id: &str) -> DispatchWorktree {
            let path = self.tree.path.clone();
            let root = self.root.path.clone();
            DispatchWorktree {
                dispatch_id: id.into(),
                main_repo_root: root.clone(),
                path: path.clone(),
                branch: self.branch.into(),
                base_commit: self.base_commit.into(),
                brief_path: path.join(".mir-dispatch/brief.md"),
                status_path: path.join(".mir-dispatch/status.json"),
                result_path: path.join(".mir-dispatch/result.json"),
                auto_temp_base: None,
                artifact_selection: None,
                repo: DispatchPath {
                    caller: root.clone(),
                    io: root,
                },
                tree: DispatchPath {
                    caller: path.clone(),
                    io: path,
                },
                tree_identity: self.tree_identity,
            }
        }

        pub(crate) fn write_attempt_file<T: AsRef<str>>(
            &self,
            name: &str,
            append: bool,
            render: impl FnOnce(&mut File) -> AccountResult<T>,
        ) -> AccountResult<()> {
            self.tree.verify()?;
            let dir = self.fence.open(
                &self.tree.child(".mir-dispatch")?,
                self.tree.path.join(".mir-dispatch"),
                true,
                None,
            )?;
            dir.check_identity(self.provider_dirs.0)?;
            let slot = dir.child(name)?;
            let path = dir.path.join(name);
            let mut file = if exists(&slot)? {
                open_regular_slot(
                    &slot,
                    &path,
                    Some(&self.fence),
                    Parent::open_existing_read_write,
                    Into::into,
                    #[cfg(test)]
                    |_| {},
                )?
            } else {
                slot.create(&slot.name, 0o600)?
            };
            let text = render(&mut file)?;
            dir.verify()?;
            if !owns_file(&slot, &slot.name, &file) {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
            regular_file(&path, &file.metadata()?, Some(&self.fence))?;
            set_mode(&file, 0o600)?;
            if append {
                file.seek(io::SeekFrom::End(0))?;
            } else {
                file.rewind()?;
                file.set_len(0)?;
            }
            file.write_all(text.as_ref().as_bytes())?;
            Ok(())
        }

        pub(crate) fn attempt_status(&self, state: &str, fields: &Value) -> AccountResult<()> {
            self.write_attempt_file("status.json", false, |file| {
                let text = render_status(&read_bounded_status(file)?, state, fields)?;
                check_status_size(&text)?;
                Ok(text)
            })
        }

        pub(crate) fn attempt_event(&self, text: &str) -> AccountResult<()> {
            self.write_attempt_file("dispatch-events.jsonl", true, |_| {
                Ok(render_evidence(Path::new("dispatch-events.jsonl"), text)?)
            })
        }

        pub(crate) fn provider_sinks(
            &self,
            root: &Path,
            cwd: &Path,
        ) -> AccountResult<CheckedProviderSinks<'_, '_>> {
            self.verify_root(root)?;
            if cwd != self.tree.path {
                return Err(AccountWorktreeFailure::Unsafe(cwd.to_owned()));
            }
            let open = |dir: &Directory, name, identity| {
                let opened = self
                    .fence
                    .open(&dir.child(name)?, dir.path.join(name), true, None)?;
                opened.check_identity(identity)?;
                Ok::<_, AccountWorktreeFailure>(opened)
            };
            let dispatch = open(&self.tree, ".mir-dispatch", self.provider_dirs.0)?;
            let tmp = open(&dispatch, "tmp", self.provider_dirs.1)?;
            let events = dispatch.child("events.jsonl")?;
            let output = if exists(&events)? {
                Some(open_regular_slot(
                    &events,
                    &dispatch.path.join("events.jsonl"),
                    Some(&self.fence),
                    |slot| slot.open_append(false),
                    Into::into,
                    #[cfg(test)]
                    |_| {},
                )?)
            } else {
                None
            };
            let sinks = CheckedProviderSinks {
                held: self,
                dispatch,
                tmp,
                events,
                output,
            };
            sinks.verify()?;
            Ok(sinks)
        }
    }

    impl CheckedProviderSinks<'_, '_> {
        pub(crate) fn tree(&self) -> &Path {
            &self.held.tree.path
        }
        pub(crate) fn tmp(&self) -> &Path {
            &self.tmp.path
        }
        pub(crate) fn events(&self) -> PathBuf {
            self.dispatch.path.join("events.jsonl")
        }

        pub(crate) fn verify(&self) -> AccountResult<()> {
            self.held.tree.check_identity(self.held.tree_identity)?;
            self.held
                .scratch
                .check_identity(self.held.scratch_identity)?;
            self.dispatch.verify()?;
            self.tmp.verify()?;
            let path = self.events();
            if let Some(file) = &self.output {
                regular_file(&path, &file.metadata()?, Some(&self.held.fence))?;
                if !owns_file(&self.events, &self.events.name, file) {
                    return Err(AccountWorktreeFailure::Unsafe(path));
                }
            } else if exists(&self.events)? {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
            Ok(())
        }

        pub(crate) fn append(&mut self, text: &str) -> AccountResult<()> {
            let text = render_evidence(&self.events(), text)?;
            self.verify()?;
            if self.output.is_none() {
                self.output = Some(self.events.open_append(true)?);
                self.verify()?;
            }
            let file = self
                .output
                .as_mut()
                .ok_or_else(|| io::Error::other("missing event descriptor"))?;
            set_mode(file, 0o600)?;
            file.write_all(text.as_bytes())?;
            Ok(())
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct RemovalLimits {
        depth: usize,
        entries: usize,
    }

    impl RemovalLimits {
        pub(super) const ACCOUNT: Self = Self {
            depth: 32,
            entries: 100_000,
        };
    }

    #[derive(PartialEq, Eq)]
    struct RemovalIdentity {
        kind: libc::mode_t,
        device: u64,
        inode: u64,
        owner: u32,
    }

    impl RemovalIdentity {
        fn read(entry: &Parent) -> io::Result<Self> {
            let stat = entry.slot_metadata()?;
            #[allow(clippy::unnecessary_cast, reason = "st_dev is platform-specific")]
            let device = stat.st_dev as u64;
            Ok(Self {
                kind: stat.st_mode & libc::S_IFMT,
                device,
                inode: stat.st_ino,
                owner: stat.st_uid,
            })
        }

        fn is_directory(&self) -> bool {
            self.kind == libc::S_IFDIR
        }

        fn matches(&self, entry: &Parent, path: &Path) -> AccountResult<()> {
            if Self::read(entry).ok().as_ref() != Some(self) {
                return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
            }
            Ok(())
        }

        fn open(&self, entry: &Parent, path: &Path) -> AccountResult<File> {
            self.matches(entry, path)?;
            let directory = open_verifier_directory(&entry.directory, &entry.name)
                .map_err(|_| AccountWorktreeFailure::Unsafe(path.to_owned()))?;
            self.matches(&removal_entry(&directory, OsStr::new("."))?, path)?;
            Ok(directory)
        }
    }

    type RemovalEntries = BTreeMap<OsString, RemovalEntry>;

    struct RemovalEntry {
        identity: RemovalIdentity,
        children: RemovalEntries,
    }

    pub(super) struct RemovalScope {
        path: PathBuf,
        slot: Parent,
        root: RemovalEntry,
    }

    fn removal_entry(directory: &File, name: &OsStr) -> io::Result<Parent> {
        Ok(Parent {
            directory: directory.try_clone()?,
            name: name.to_owned(),
        })
    }

    #[cfg(test)]
    #[derive(Default)]
    struct RemovalSeams<'a> {
        foreign_device: Option<&'a Path>,
        foreign_owner: Option<&'a Path>,
        after_scope_identity: Option<&'a dyn Fn()>,
        before_scope_stat: Option<&'a dyn Fn(&Path)>,
        before_remove_open: Option<&'a dyn Fn(&Path)>,
        before_unlink: Option<&'a dyn Fn(&Path)>,
        before_branch: Option<&'a dyn Fn()>,
        after_branch_read: Option<&'a dyn Fn()>,
    }

    #[cfg(test)]
    impl RemovalSeams<'_> {
        fn observed_owner(&self, path: &Path, owner: u32) -> u32 {
            if self.foreign_owner == Some(path) {
                owner ^ 1
            } else {
                owner
            }
        }
    }

    pub(super) fn check_account_removal_scope(
        held: &RecheckedWorktree,
        dir: &Directory,
        limits: RemovalLimits,
    ) -> AccountResult<RemovalScope> {
        check_account_removal_scope_with(
            held,
            dir,
            limits,
            #[cfg(test)]
            &RemovalSeams::default(),
        )
    }

    fn check_account_removal_scope_with(
        held: &RecheckedWorktree,
        dir: &Directory,
        limits: RemovalLimits,
        #[cfg(test)] seams: &RemovalSeams,
    ) -> AccountResult<RemovalScope> {
        let unsafe_dir = || AccountWorktreeFailure::Unsafe(dir.path.clone());
        let admitted = [&held.scratch, &held.tree]
            .into_iter()
            .find(|admitted| admitted.path.as_os_str() == dir.path.as_os_str())
            .ok_or_else(unsafe_dir)?;
        dir.check_identity(admitted.identity().map_err(|_| unsafe_dir())?)?;
        scope_admitted_directory(
            dir,
            &held.fence,
            limits,
            None,
            #[cfg(test)]
            seams,
        )
    }

    fn scope_admitted_directory(
        dir: &Directory,
        fence: &Fences<'_>,
        limits: RemovalLimits,
        root_marker: Option<&RemovalIdentity>,
        #[cfg(test)] seams: &RemovalSeams,
    ) -> AccountResult<RemovalScope> {
        let unsafe_dir = || AccountWorktreeFailure::Unsafe(dir.path.clone());
        #[cfg(test)]
        if let Some(after_scope_identity) = seams.after_scope_identity {
            after_scope_identity();
        }
        let slot = parent(Path::new("/"), &dir.path).map_err(|_| unsafe_dir())?;
        let identity = RemovalIdentity::read(&removal_entry(&dir.descriptor, OsStr::new("."))?)?;
        identity.matches(&slot, &dir.path)?;
        let owner = identity.owner;
        #[cfg(test)]
        let owner = seams.observed_owner(&dir.path, owner);
        if owner != fence.owner {
            return Err(unsafe_dir());
        }
        let mut remaining = limits.entries.min(RemovalLimits::ACCOUNT.entries);
        let children = walk_removal_scope(
            &dir.descriptor,
            &dir.path,
            &Fences {
                device: identity.device,
                ..*fence
            },
            limits.depth.min(RemovalLimits::ACCOUNT.depth),
            &mut remaining,
            root_marker,
            #[cfg(test)]
            seams,
        )?;
        if root_marker.is_some() && !children.contains_key(OsStr::new(".git")) {
            return Err(unsafe_dir());
        }
        Ok(RemovalScope {
            path: dir.path.clone(),
            slot,
            root: RemovalEntry { identity, children },
        })
    }

    fn walk_removal_scope(
        directory: &File,
        path: &Path,
        fence: &Fences<'_>,
        depth: usize,
        remaining: &mut usize,
        root_marker: Option<&RemovalIdentity>,
        #[cfg(test)] seams: &RemovalSeams,
    ) -> AccountResult<RemovalEntries> {
        let mut entries = BTreeMap::new();
        visit_directory::<AccountWorktreeFailure>(directory, |name| {
            if matches!(name.as_bytes(), b"." | b"..") {
                return Ok(true);
            }
            let path = path.join(name);
            if depth == 0 || *remaining == 0 {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
            *remaining = remaining.saturating_sub(1);
            let marker = name.as_bytes().eq_ignore_ascii_case(b".git");
            if marker && (name != OsStr::new(".git") || root_marker.is_none()) {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
            #[cfg(test)]
            if let Some(before_scope_stat) = seams.before_scope_stat {
                before_scope_stat(&path);
            }
            let entry = removal_entry(directory, name)?;
            let identity = RemovalIdentity::read(&entry)?;
            if marker && root_marker != Some(&identity) {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
            let observed_owner = identity.owner;
            let observed_device = identity.device;
            #[cfg(test)]
            let observed_owner = seams.observed_owner(&path, observed_owner);
            #[cfg(test)]
            let observed_device = if seams.foreign_device == Some(&path) {
                fence.device ^ 1
            } else {
                observed_device
            };
            if observed_owner != fence.owner
                || !matches!(identity.kind, libc::S_IFREG | libc::S_IFDIR | libc::S_IFLNK)
                || (identity.is_directory() && observed_device != fence.device)
            {
                return Err(AccountWorktreeFailure::Unsafe(path));
            }
            let children = if identity.is_directory() {
                let child = identity.open(&entry, &path)?;
                walk_removal_scope(
                    &child,
                    &path,
                    fence,
                    depth.saturating_sub(1),
                    remaining,
                    None,
                    #[cfg(test)]
                    seams,
                )?
            } else {
                BTreeMap::new()
            };
            entries.insert(name.to_owned(), RemovalEntry { identity, children });
            Ok(true)
        })?;
        Ok(entries)
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum ScratchRemoval {
        Removed,
        Retained(&'static str),
    }

    pub(super) fn remove_account_scratch(
        held: &RecheckedWorktree,
        scope: RemovalScope,
        proof: Option<&GroupsConfirmedEmpty>,
    ) -> AccountResult<ScratchRemoval> {
        remove_account_scratch_with(
            held,
            scope,
            proof,
            #[cfg(test)]
            &RemovalSeams::default(),
        )
    }

    fn remove_account_scratch_with(
        held: &RecheckedWorktree,
        scope: RemovalScope,
        proof: Option<&GroupsConfirmedEmpty>,
        #[cfg(test)] seams: &RemovalSeams,
    ) -> AccountResult<ScratchRemoval> {
        let result = (|| {
            if proof.is_none() {
                return Ok(ScratchRemoval::Retained("group-not-confirmed-empty"));
            }
            remove_admitted_directory(
                &held.scratch,
                scope,
                #[cfg(test)]
                seams,
            )?;
            Ok(ScratchRemoval::Removed)
        })();
        match result {
            Err(AccountWorktreeFailure::Unsafe(_)) => {
                Ok(ScratchRemoval::Retained("scratch-changed"))
            }
            result => result,
        }
    }

    fn remove_admitted_directory(
        dir: &Directory,
        scope: RemovalScope,
        #[cfg(test)] seams: &RemovalSeams,
    ) -> AccountResult<()> {
        if scope.path.as_os_str() != dir.path.as_os_str() {
            return Err(AccountWorktreeFailure::Unsafe(scope.path));
        }
        scope.root.identity.matches(&dir.child(".")?, &scope.path)?;
        scope
            .slot
            .verify_parent(Path::new("/"), &scope.path)
            .map_err(|_| AccountWorktreeFailure::Unsafe(scope.path.clone()))?;
        dir.verify()?;
        remove_scoped_entry(
            &scope.slot,
            &scope.path,
            &scope.root,
            #[cfg(test)]
            seams,
        )
    }

    fn remove_scoped_entry(
        entry: &Parent,
        path: &Path,
        saved: &RemovalEntry,
        #[cfg(test)] seams: &RemovalSeams,
    ) -> AccountResult<()> {
        let changed = || AccountWorktreeFailure::Unsafe(path.to_owned());
        let directory = saved.identity.is_directory();
        if directory {
            #[cfg(test)]
            if let Some(before_remove_open) = seams.before_remove_open {
                before_remove_open(path);
            }
            let held = saved.identity.open(entry, path)?;
            let mut seen = 0;
            let all_known = visit_directory::<io::Error>(&held, |name| {
                if matches!(name.as_bytes(), b"." | b"..") {
                    return Ok(true);
                }
                seen += 1;
                Ok(saved.children.contains_key(name))
            })?;
            if !all_known || seen != saved.children.len() {
                return Err(changed());
            }
            for (name, child) in &saved.children {
                remove_scoped_entry(
                    &removal_entry(&held, name)?,
                    &path.join(name),
                    child,
                    #[cfg(test)]
                    seams,
                )?;
            }
        }
        #[cfg(test)]
        if let Some(before_unlink) = seams.before_unlink {
            before_unlink(path);
        }
        entry
            .verify_parent(Path::new("/"), path)
            .map_err(|_| changed())?;
        saved.identity.matches(entry, path)?;
        entry
            .unlink(&entry.name, directory)
            .map_err(|error| match error.raw_os_error() {
                Some(
                    libc::ENOTEMPTY | libc::EEXIST | libc::ENOENT | libc::ENOTDIR | libc::EBUSY,
                ) => changed(),
                _ => error.into(),
            })
    }

    pub(super) struct AccountRegistration<'a> {
        tree: &'a Directory,
        admin: &'a Directory,
        branch: Option<(&'a str, &'a str)>,
    }

    impl RecheckedWorktree<'_> {
        pub(super) fn dispatch_registration<'a>(
            &'a self,
            source: &'a str,
        ) -> AccountRegistration<'a> {
            AccountRegistration {
                tree: &self.tree,
                admin: &self.admin,
                branch: Some((self.branch, source)),
            }
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum RegistrationRemoval {
        Removed,
        Retained(&'static str),
    }

    pub(super) fn remove_account_registration(
        held: &RecheckedWorktree,
        registration: AccountRegistration<'_>,
        proof: Option<&GroupsConfirmedEmpty>,
    ) -> AccountResult<RegistrationRemoval> {
        remove_account_registration_with(
            held,
            registration,
            proof,
            #[cfg(test)]
            &RemovalSeams::default(),
        )
    }

    fn remove_account_registration_with(
        held: &RecheckedWorktree,
        registration: AccountRegistration<'_>,
        proof: Option<&GroupsConfirmedEmpty>,
        #[cfg(test)] seams: &RemovalSeams,
    ) -> AccountResult<RegistrationRemoval> {
        use RegistrationRemoval::{Removed, Retained};
        if proof.is_none() {
            return Ok(Retained("group-not-confirmed-empty"));
        }
        let AccountRegistration {
            tree,
            admin,
            branch,
        } = registration;
        held.common.verify()?;
        let worktrees = held.fence.at(&held.common.path.join("worktrees"))?;
        if admin.path.parent() != Some(worktrees.path.as_path()) {
            return Err(AccountWorktreeFailure::Unsafe(admin.path.clone()));
        }
        let marker = RemovalIdentity::read(&tree.child(".git")?)?;
        check_registration(tree, admin)?;
        if exists(&admin.child("locked")?)? {
            return Ok(Retained("locked"));
        }
        let scope = |dir, marker| {
            scope_admitted_directory(
                dir,
                &held.fence,
                RemovalLimits::ACCOUNT,
                marker,
                #[cfg(test)]
                seams,
            )
        };
        let tree_scope = scope(tree, Some(&marker))?;
        let admin_scope = scope(admin, None)?;
        held.common.verify()?;
        worktrees.verify()?;
        check_registration(tree, admin)?;
        marker.matches(&tree.child(".git")?, &tree.path.join(".git"))?;
        if exists(&admin.child("locked")?)? {
            return Ok(Retained("locked"));
        }
        remove_admitted_directory(
            tree,
            tree_scope,
            #[cfg(test)]
            seams,
        )?;
        worktrees.verify()?;
        remove_admitted_directory(
            admin,
            admin_scope,
            #[cfg(test)]
            seams,
        )?;
        let Some((branch, expected)) = branch else {
            return Ok(Removed);
        };
        #[cfg(test)]
        if let Some(before_branch) = seams.before_branch {
            before_branch();
        }
        remove_account_branch(
            held,
            &worktrees,
            branch,
            expected,
            #[cfg(test)]
            seams,
        )
    }

    fn remove_account_branch(
        held: &RecheckedWorktree,
        worktrees: &Directory,
        branch: &str,
        expected: &str,
        #[cfg(test)] seams: &RemovalSeams,
    ) -> AccountResult<RegistrationRemoval> {
        use RegistrationRemoval::{Removed, Retained};
        let common = &held.common;
        common.verify()?;
        worktrees.verify()?;
        held.root.verify()?;
        let git = Git {
            tree: &held.root.path,
            dir: &common.path,
            common: Some(&common.path),
            home: None,
            #[cfg(test)]
            seams: &AccountWorktreeSeams::default(),
        };
        check_git_inputs(&common.path, &common.path, None, None)?;
        check_git_parents(&held.fence, common).map_err(|(_, cause)| cause)?;
        check_config(&git, common)?;
        let reference = format!("refs/heads/{branch}");
        for path in [
            PathBuf::from(&reference),
            Path::new("logs").join(&reference),
        ] {
            match check_merge_names(common, &path) {
                Ok(_) => {}
                Err(AccountWorktreeFailure::Unsafe(_)) => return Ok(Retained("branch-spelling")),
                Err(error) => return Err(error),
            }
        }
        match git.run("show-ref", ["show-ref", "--exists", &reference]) {
            Ok(_) => {}
            Err(AccountWorktreeFailure::Git("show-ref", Some(2))) => return Ok(Removed),
            Err(error) => return Err(error),
        };
        match git.run(
            "symbolic-ref branch",
            ["symbolic-ref", "-q", "--no-recurse", &reference],
        ) {
            Ok(_) => return Ok(Retained("branch-symbolic")),
            Err(AccountWorktreeFailure::Git("symbolic-ref branch", Some(1))) => {}
            Err(error) => return Err(error),
        }
        let loose_identity = |name: &OsStr| -> AccountResult<Option<(u64, u64)>> {
            let path = common.path.join(name);
            let open = || {
                open_regular_slot(
                    &parent(&common.path, &path)?,
                    &path,
                    Some(&held.fence),
                    Parent::open_file,
                    Into::into,
                    #[cfg(test)]
                    |_| {},
                )
            };
            match open() {
                Ok(file) => {
                    let info = file.metadata()?;
                    Ok(Some((info.dev(), info.ino())))
                }
                Err(AccountWorktreeFailure::Io(error))
                    if error.kind() == io::ErrorKind::NotFound =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        };
        let loose = loose_identity(OsStr::new(&reference))?;
        let uses_branch = |admin: &Directory, allow_missing: bool| -> AccountResult<bool> {
            let head = match admin.read("HEAD") {
                Ok(head) => head,
                Err(AccountWorktreeFailure::Io(error))
                    if allow_missing && error.kind() == io::ErrorKind::NotFound =>
                {
                    return Ok(false);
                }
                Err(error) => return Err(error),
            };
            let Some(target) = head.strip_prefix(b"ref:") else {
                return Ok(false);
            };
            if target.trim_ascii() == reference.as_bytes() {
                return Ok(true);
            }
            // Git permits HEAD to point to another symbolic ref.
            let head_git = Git {
                dir: &admin.path,
                ..git
            };
            let resolved = head_git.run("symbolic-ref HEAD", ["symbolic-ref", "HEAD"])?;
            let terminal = resolved.trim_ascii_end();
            Ok(terminal == reference.as_bytes()
                || (loose.is_some() && loose_identity(OsStr::from_bytes(terminal))? == loose))
        };
        if uses_branch(common, false)? {
            return Ok(Retained("branch-in-use"));
        }
        let unused = visit_directory::<AccountWorktreeFailure>(&worktrees.descriptor, |name| {
            if matches!(name.as_bytes(), b"." | b"..") {
                return Ok(true);
            }
            let admin = held.fence.open(
                &removal_entry(&worktrees.descriptor, name)?,
                worktrees.path.join(name),
                false,
                None,
            )?;
            Ok(!uses_branch(&admin, true)?)
        })?;
        if !unused {
            return Ok(Retained("branch-in-use"));
        }
        common.verify()?;
        let oid = git.run(
            "rev-parse branch",
            [
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &reference,
            ],
        )?;
        if oid.trim_ascii_end() != expected.as_bytes() {
            return Ok(Retained("branch-moved"));
        }
        #[cfg(test)]
        if let Some(after_branch_read) = seams.after_branch_read {
            after_branch_read();
        }
        common.verify()?;
        git.run(
            "update-ref",
            ["update-ref", "--no-deref", "-d", &reference, expected],
        )?;
        Ok(Removed)
    }

    #[derive(Debug)]
    pub(super) struct AccountFinalizeLock {
        _file: File,
    }

    fn open_finalize_lock(
        entry: &Parent,
        path: &Path,
        fence: &Fences<'_>,
        #[cfg(test)] seam: impl Fn(SlotPhase),
    ) -> AccountResult<File> {
        let unsafe_slot = |_| AccountWorktreeFailure::Unsafe(path.to_owned());
        let open_existing = || {
            open_regular_slot(
                entry,
                path,
                Some(fence),
                Parent::open_existing_read_write,
                unsafe_slot,
                #[cfg(test)]
                &seam,
            )
        };
        match open_existing() {
            Err(AccountWorktreeFailure::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                #[cfg(test)]
                seam(SlotPhase::Observed);
                match entry.create(&entry.name, 0o600) {
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => open_existing(),
                    Ok(file) => {
                        regular_file(path, &file.metadata()?, Some(fence))?;
                        Ok(file)
                    }
                    Err(error) => Err(error.into()),
                }
            }
            result => result,
        }
    }

    pub(super) fn lock_account_finalize(
        held: &RecheckedWorktree,
        timeout: Duration,
    ) -> AccountResult<Option<AccountFinalizeLock>> {
        held.root.verify()?;
        let fence = &held.fence;
        let unsafe_mir = |_| AccountWorktreeFailure::Unsafe(held.root.path.join(".mir"));
        let admitted = fence
            .admit_child(Some(&held.root), ".mir")
            .map_err(unsafe_mir)?;
        let mir = fence
            .ensure(&held.root, ".mir", admitted, &mut Vec::new())
            .map_err(unsafe_mir)?;
        let name = "dispatch-finalize.lock";
        let file = open_finalize_lock(
            &mir.child(name)?,
            &mir.path.join(name),
            fence,
            #[cfg(test)]
            |_| {},
        )?;
        let started = Instant::now();
        poll_finalize_lock(file, timeout, || started.elapsed(), std::thread::sleep)
    }

    fn poll_finalize_lock(
        file: File,
        timeout: Duration,
        mut elapsed: impl FnMut() -> Duration,
        mut pause: impl FnMut(Duration),
    ) -> AccountResult<Option<AccountFinalizeLock>> {
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(AccountFinalizeLock { _file: file })),
                Err(fs::TryLockError::WouldBlock) => {
                    let remaining = timeout.saturating_sub(elapsed());
                    if remaining.is_zero() {
                        return Ok(None);
                    }
                    pause(remaining.min(Duration::from_millis(50)));
                }
                Err(fs::TryLockError::Error(error)) => return Err(error.into()),
            }
        }
    }

    pub(super) fn recheck_account_merge_state(
        held: &RecheckedWorktree,
        root: &Path,
        base: &str,
        source: &str,
    ) -> AccountResult<Option<&'static str>> {
        held.verify_root(root)?;
        held.tree.verify()?;
        held.admin.verify()?;
        held.verify_invoking()?;
        check_merge_index(&held.admin.path, source, false)?;
        let home = held.scratch.path.join("home");
        let mut git = Git {
            tree: root,
            dir: &held.invoking.0,
            common: Some(&held.common.path),
            home: Some(&home),
            #[cfg(test)]
            seams: &AccountWorktreeSeams::default(),
        };
        if git_oid(git.head()?) != base {
            return Ok(Some("main-moved"));
        }
        git.tree = &held.tree.path;
        git.dir = &held.admin.path;
        if git_oid(git.head()?) != source {
            return Ok(Some("dispatch-moved"));
        }
        held.tree.verify()?;
        held.admin.verify()?;
        Ok(dispatch_status_is_dirty(
            held,
            #[cfg(test)]
            git.seams,
        )?
        .then_some("dispatch-dirty"))
    }

    fn dispatch_is_dirty(
        held: &RecheckedWorktree,
        source: &str,
        #[cfg(test)] seams: &AccountWorktreeSeams<'_>,
    ) -> AccountResult<bool> {
        held.tree.verify()?;
        held.admin.verify()?;
        check_merge_index(&held.admin.path, source, false)?;
        dispatch_status_is_dirty(
            held,
            #[cfg(test)]
            seams,
        )
    }

    fn dispatch_status_is_dirty(
        held: &RecheckedWorktree,
        #[cfg(test)] seams: &AccountWorktreeSeams<'_>,
    ) -> AccountResult<bool> {
        Git {
            tree: &held.tree.path,
            dir: &held.admin.path,
            common: Some(&held.common.path),
            home: Some(&held.scratch.path.join("home")),
            #[cfg(test)]
            seams,
        }
        .has_output(
            "status",
            [
                "status",
                "--porcelain=v2",
                "-z",
                "--untracked-files=all",
                "--",
                ".",
                ":(exclude).mir-dispatch",
                ":(exclude).mir-dispatch/**",
            ],
        )
    }

    #[derive(Debug, Default)]
    pub(super) struct AccountMergePlan {
        pub(super) paths: Vec<AccountMergePath>,
        pub(super) skipped: Vec<String>,
        slots: MergeSlots,
    }

    type MergeSlots = BTreeMap<PathBuf, (u64, u64)>;

    #[derive(Debug)]
    pub(super) struct AccountMergePath {
        pub(super) path: String,
        // Presence is the pre-merge tracked flag.
        pub(super) head_mode: Option<String>,
        pub(super) action: AccountMergeAction,
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum AccountMergeAction {
        Remove,
        Checkout { mode: String, oid: String },
    }

    fn merge_tree_entry(
        git: &Git<'_>,
        tree: &str,
        path: &str,
    ) -> AccountResult<Option<(String, String)>> {
        let bytes = git.run(
            "ls-tree",
            [
                "--literal-pathspecs",
                "ls-tree",
                "-z",
                "--end-of-options",
                tree,
                "--",
                path,
            ],
        )?;
        if bytes.is_empty() {
            return Ok(None);
        }
        let unsafe_path = || AccountWorktreeFailure::Unsafe(git.tree.join(path));
        let (fields, name) = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|entry| entry.strip_suffix('\0'))
            .and_then(|entry| entry.split_once('\t'))
            .filter(|(_, name)| !name.contains('\0') && Path::new(name) == Path::new(path))
            .ok_or_else(unsafe_path)?;
        let mut fields = fields.split(' ');
        match (fields.next(), fields.next(), fields.next()) {
            (Some(mode), Some(kind), Some(oid))
                if kind == "blob" || !matches!(mode, "100644" | "100755") =>
            {
                Ok(Some((mode.into(), oid.into())))
            }
            _ => Err(AccountWorktreeFailure::Unsafe(git.tree.join(name))),
        }
    }

    fn merge_slot(entry: &Parent, path: &Path) -> AccountResult<Option<libc::stat>> {
        let info = match entry.slot_metadata() {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !entry.has_exact_name()? {
            return Err(AccountWorktreeFailure::Unsafe(path.to_owned()));
        }
        Ok(Some(info))
    }

    fn check_merge_names(root: &Directory, path: &Path) -> AccountResult<bool> {
        let mut slot = root.path.clone();
        let mut directory = root.descriptor.try_clone()?;
        let mut names = path.iter().filter(|name| *name != ".").peekable();
        while let Some(name) = names.next() {
            slot.push(name);
            let entry = Parent {
                directory,
                name: name.to_owned(),
            };
            let Some(info) = merge_slot(&entry, &slot)? else {
                return Ok(false);
            };
            if names.peek().is_none() || info.st_mode & libc::S_IFMT != libc::S_IFDIR {
                return Ok(true);
            }
            directory = entry.open_file()?;
        }
        Ok(false)
    }

    // The volume may resolve a stored spelling through another name; compare the slots it opens.
    // A shared inode names the same directory, but a hard-linked file is a separate name.
    fn aliased_merge_slot<'a>(
        root: &Directory,
        name: &str,
        names: &[&'a str],
        directories_only: bool,
    ) -> AccountResult<Option<&'a str>> {
        let slot = |name| match root.child(name)?.slot_metadata() {
            Ok(info) => Ok(Some((
                info.st_dev,
                info.st_ino,
                info.st_mode & libc::S_IFMT,
            ))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        };
        if let Some(identity) = slot(name)? {
            if directories_only && identity.2 != libc::S_IFDIR {
                return Ok(None);
            }
            for candidate in names {
                if slot(candidate)? == Some(identity) {
                    return Ok(Some(candidate));
                }
            }
        }
        Ok(None)
    }

    fn check_merge_target(
        held: &RecheckedWorktree,
        path: &Path,
        head_absent: bool,
        slots: &mut MergeSlots,
    ) -> AccountResult<bool> {
        let mut parent = None;
        let mut parts = path.iter().filter(|name| *name != ".").peekable();
        while let Some(name) = parts.next() {
            let dir = parent.as_ref().unwrap_or(&held.root);
            let name = name
                .to_str()
                .ok_or_else(|| AccountWorktreeFailure::Unsafe(path.to_owned()))?;
            let slot = dir.path.join(name);
            let unsafe_slot = || AccountWorktreeFailure::Unsafe(slot.clone());
            let leaf = parts.peek().is_none();
            let entry = dir.child(name)?;
            let Some(info) = merge_slot(&entry, &slot)? else {
                break;
            };
            if head_absent && (leaf || info.st_mode & libc::S_IFMT != libc::S_IFDIR) {
                return Ok(true);
            }
            let checked = if leaf {
                open_regular_slot(
                    &entry,
                    &slot,
                    Some(&held.fence),
                    Parent::open_file,
                    |_| unsafe_slot(),
                    #[cfg(test)]
                    |_| {},
                )?
                .metadata()?
            } else {
                let Some(child) = held
                    .fence
                    .admit_child(Some(dir), name)
                    .map_err(|_| unsafe_slot())?
                else {
                    break;
                };
                let metadata = child.descriptor.metadata()?;
                parent = Some(child);
                metadata
            };
            slots.insert(slot, (checked.dev(), checked.ino()));
        }
        Ok(false)
    }

    fn merge_status_args(changed: &[String]) -> impl Iterator<Item = &str> {
        [
            "--literal-pathspecs",
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
            "--",
        ]
        .into_iter()
        .chain(changed.iter().map(String::as_str))
    }

    pub(super) fn prepare_account_merge(
        held: &RecheckedWorktree,
        root: &Path,
        base: &str,
        source: &str,
        changed: &[String],
        allow_self_modify: bool,
    ) -> AccountResult<std::result::Result<AccountMergePlan, &'static str>> {
        held.verify_root(root)?;
        held.verify_invoking()?;
        let mut plan = AccountMergePlan::default();
        if changed.is_empty() {
            return Ok(Ok(plan));
        }
        let invoking = &held.invoking.0;
        check_index_lock(invoking)?;
        check_merge_index(invoking, base, true)?;
        let home = held.scratch.path.join("home");
        let git = Git {
            tree: root,
            dir: invoking,
            common: Some(&held.common.path),
            home: Some(&home),
            #[cfg(test)]
            seams: &AccountWorktreeSeams::default(),
        };
        let mut collision = false;
        let mut prefixes = BTreeMap::new();
        for path in changed {
            let relative = Path::new(path);
            let mut names = relative.iter().filter(|name| *name != ".").peekable();
            let first = names.peek().copied();
            let reserved = first.is_none_or(|name| {
                [".mir", ".mir-dispatch"]
                    .iter()
                    .any(|reserved| name.eq_ignore_ascii_case(reserved))
            }) || names.any(|name| name.eq_ignore_ascii_case(".git"));
            let unsafe_path = || AccountWorktreeFailure::Unsafe(root.join(path));
            // Git names are canonical; a `.` or empty component would make the post-write record check miss.
            let noncanonical = path.split('/').any(|name| name.is_empty() || name == ".");
            if !merge_path_within_repo(path) || reserved || noncanonical {
                return Err(unsafe_path());
            }
            let first = first.and_then(OsStr::to_str).ok_or_else(unsafe_path)?;
            if aliased_merge_slot(&held.root, first, &[".git", ".mir", ".mir-dispatch"], false)?
                .is_some()
            {
                return Err(unsafe_path());
            }
            let protected = [".claude", ".ai-harness", "config", "docs", "tasks"];
            let folded = first.to_ascii_lowercase();
            let resolved = match protected.iter().find(|name| **name == folded) {
                Some(name) => Some(*name),
                None => aliased_merge_slot(&held.root, first, &protected, true)?,
            };
            let denied_prefix = match resolved {
                Some("tasks") => path != "tasks/tdd.json",
                Some(_) => !allow_self_modify,
                None => false,
            };
            let denied = denied_prefix
                || (!first.is_ascii()
                    && merge_slot(&held.root.child(first)?, &root.join(first))?.is_none());

            // A skipped-only prefix cannot be created by apply. Remember its
            // aliases in case a later eligible path uses that prefix.
            for prefix in path
                .match_indices('/')
                .map(|(offset, _)| &path[..offset])
                .chain([path.as_str()])
            {
                let (spelling, has_alias, has_eligible) = prefixes
                    .entry(prefix.to_ascii_lowercase())
                    .or_insert((prefix, false, false));
                *has_alias |= *spelling != prefix;
                *has_eligible |= !denied;
                if *has_alias && *has_eligible {
                    return Err(unsafe_path());
                }
            }
            let head = merge_tree_entry(&git, base, path)?;
            if denied {
                let occupied = check_merge_names(&held.root, relative)?;
                collision |= head.is_none() && occupied;
                plan.skipped.push(path.clone());
                continue;
            }
            let head_mode = head.map(|(mode, _)| mode);
            if head_mode
                .as_deref()
                .is_some_and(|mode| !matches!(mode, "100644" | "100755"))
            {
                return Err(unsafe_path());
            }
            collision |= check_merge_target(held, relative, head_mode.is_none(), &mut plan.slots)?;
            let action = match merge_tree_entry(&git, source, path)? {
                None => AccountMergeAction::Remove,
                Some((mode, oid)) if matches!(mode.as_str(), "100644" | "100755") => {
                    AccountMergeAction::Checkout { mode, oid }
                }
                Some(_) => return Err(unsafe_path()),
            };
            plan.paths.push(AccountMergePath {
                path: path.clone(),
                head_mode,
                action,
            });
        }
        if collision || git.has_output("status", merge_status_args(changed))? {
            return Ok(Err("main-dirty"));
        }
        Ok(Ok(plan))
    }

    #[derive(Debug)]
    pub(super) struct AccountApplyError {
        // A spawned command may have written before returning an error or failing verification.
        pub(super) applied: Vec<String>,
        pub(super) cause: AccountWorktreeFailure,
    }

    #[cfg(test)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum MergePhase {
        BeforeEntry,
        AfterGit,
    }

    #[cfg(test)]
    type MergeSeam<'a> = &'a mut dyn FnMut(MergePhase, &str) -> AccountResult<()>;

    fn matches_merge_index(index: &[u8], path: &str, mode: &str, oid: &str) -> bool {
        index
            .strip_prefix(format!("{mode} {oid} 0\t").as_bytes())
            .and_then(|name| name.strip_suffix(b"\0"))
            == Some(path.as_bytes())
    }

    pub(super) fn apply_account_merge(
        held: &RecheckedWorktree,
        root: &Path,
        base: &str,
        source: &str,
        plan: &AccountMergePlan,
    ) -> std::result::Result<Vec<String>, AccountApplyError> {
        apply_account_merge_with(
            held,
            root,
            base,
            source,
            plan,
            #[cfg(test)]
            None,
        )
    }

    fn apply_account_merge_with(
        held: &RecheckedWorktree,
        root: &Path,
        base: &str,
        source: &str,
        plan: &AccountMergePlan,
        #[cfg(test)] mut seam: Option<MergeSeam<'_>>,
    ) -> std::result::Result<Vec<String>, AccountApplyError> {
        let mut applied = Vec::new();
        let result = (|| {
            held.verify_root(root)?;
            held.verify_invoking()?;
            let invoking = &held.invoking.0;
            check_index_lock(invoking)?;
            check_merge_index(invoking, base, true)?;
            let home = held.scratch.path.join("home");
            let git = Git {
                tree: root,
                dir: invoking,
                common: Some(&held.common.path),
                home: Some(&home),
                #[cfg(test)]
                seams: &AccountWorktreeSeams::default(),
            };
            if git_oid(git.head()?) != base {
                return Err(AccountWorktreeFailure::Compatibility("main-moved"));
            }
            for path in plan
                .paths
                .iter()
                .map(|entry| &entry.path)
                .chain(&plan.skipped)
            {
                check_merge_names(&held.root, Path::new(path))?;
            }
            let mut expected = plan.slots.clone();
            for entry in &plan.paths {
                let path = entry.path.as_str();
                let target = root.join(path);
                let unsafe_target = || AccountWorktreeFailure::Unsafe(target.clone());
                #[cfg(test)]
                if let Some(seam) = seam.as_mut() {
                    seam(MergePhase::BeforeEntry, path)?;
                }
                held.verify_root(root)?;
                let relative = Path::new(path);
                let mut before = MergeSlots::new();
                let slots = || target.ancestors().take_while(|slot| *slot != root);
                if check_merge_target(held, relative, entry.head_mode.is_none(), &mut before)?
                    || slots().any(|slot| before.get(slot) != expected.get(slot))
                {
                    return Err(unsafe_target());
                }
                let (operation, args) = match entry.action {
                    AccountMergeAction::Remove => ("rm", ["rm", "-q", "--", path]),
                    AccountMergeAction::Checkout { .. } => {
                        ("checkout", ["checkout", source, "--", path])
                    }
                };
                let result = git.launch(
                    operation,
                    ["-c", "core.splitIndex=false", "--literal-pathspecs"]
                        .into_iter()
                        .chain(args),
                    &[],
                    Stdio::null(),
                    || applied.push(entry.path.clone()),
                    |_| Ok(()),
                );
                if let Err(AccountWorktreeFailure::Git(_, code)) = result {
                    let args: &[&str] = match entry.action {
                        AccountMergeAction::Remove => &["--literal-pathspecs", "rm", "--", path],
                        AccountMergeAction::Checkout { .. } => {
                            &["--literal-pathspecs", "checkout", source, "--", path]
                        }
                    };
                    return Err(Error::Git {
                        code,
                        command: Some(git_command(
                            root,
                            &args.iter().map(OsStr::new).collect::<Vec<_>>(),
                        )?),
                        stderr: String::new(),
                    }
                    .into());
                }
                result?;
                let mut after = MergeSlots::new();
                let verify = (|| {
                    #[cfg(test)]
                    if let Some(seam) = seam.as_mut() {
                        seam(MergePhase::AfterGit, path)?;
                    }
                    held.verify_root(root)?;
                    let index = git.run(
                        "ls-files",
                        ["--literal-pathspecs", "ls-files", "-s", "-z", "--", path],
                    )?;
                    check_merge_target(held, relative, false, &mut after)?;
                    let present = after.contains_key(&target);
                    let matches = match &entry.action {
                        AccountMergeAction::Remove => index.is_empty() && !present,
                        AccountMergeAction::Checkout { mode, oid } => {
                            present && matches_merge_index(&index, path, mode, oid)
                        }
                    };
                    if !matches
                        || slots().skip(1).any(|slot| {
                            before
                                .get(slot)
                                .zip(after.get(slot))
                                .is_some_and(|(old, new)| old != new)
                        })
                    {
                        return Err(unsafe_target());
                    }
                    Ok(())
                })();
                verify.map_err(|cause| {
                    AccountWorktreeFailure::MergeVerification(target.clone(), Box::new(cause))
                })?;
                // Later entries may share parents created or pruned by this command.
                for slot in slots() {
                    if let Some(identity) = after.remove(slot) {
                        expected.insert(slot.to_owned(), identity);
                    } else {
                        expected.remove(slot);
                    }
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => Ok(applied),
            Err(cause) => Err(AccountApplyError { applied, cause }),
        }
    }

    // Walk from the held root and admit every existing parent using its exact stored name.
    fn rollback_parent(held: &RecheckedWorktree, path: &Path) -> AccountResult<Option<Parent>> {
        let mut directory = None;
        let unsafe_path = || AccountWorktreeFailure::Unsafe(path.to_owned());
        for name in path.parent().ok_or_else(unsafe_path)?.iter() {
            let dir = directory.as_ref().unwrap_or(&held.root);
            let name = name.to_str().ok_or_else(unsafe_path)?;
            if merge_slot(&dir.child(name)?, &dir.path.join(name))?.is_none() {
                return Ok(None);
            }
            let Some(child) = held.fence.admit_child(Some(dir), name)? else {
                return Ok(None);
            };
            directory = Some(child);
        }
        let name = path
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(unsafe_path)?;
        Ok(Some(directory.as_ref().unwrap_or(&held.root).child(name)?))
    }

    fn rollback_leaf(
        held: &RecheckedWorktree,
        git: &Git<'_>,
        path: &str,
    ) -> AccountResult<Option<(Parent, String, bool)>> {
        let target = git.tree.join(path);
        let Some(entry) = rollback_parent(held, Path::new(path))? else {
            return Ok(None);
        };
        if merge_slot(&entry, &target)?.is_none() {
            return Ok(None);
        }
        let file = open_regular_slot(
            &entry,
            &target,
            Some(&held.fence),
            Parent::open_file,
            Into::into,
            #[cfg(test)]
            |_| {},
        )?;
        let info = file.metadata()?;
        let executable = info.mode() & 0o100 != 0;
        let mut output = Vec::new();
        git.launch(
            "hash-object",
            ["hash-object", "--stdin", "--path", path],
            &[],
            file.into(),
            || {},
            |chunk| retain_git_output(&mut output, chunk),
        )?;
        entry.verify_parent(git.tree, &target)?;
        #[allow(
            clippy::unnecessary_cast,
            reason = "st_dev has a platform-specific type"
        )]
        let same_leaf = merge_slot(&entry, &target)?.is_some_and(|slot| {
            slot.st_dev as u64 == info.dev()
                && slot.st_ino == info.ino()
                && slot.st_mode & libc::S_IFMT == libc::S_IFREG
                && slot.st_nlink == 1
        });
        if !same_leaf {
            return Err(AccountWorktreeFailure::Unsafe(target));
        }
        Ok(Some((entry, git_oid(output), executable)))
    }

    pub(super) fn rollback_account_merge(
        held: &RecheckedWorktree,
        root: &Path,
        base: &str,
        _source: &str,
        plan: &AccountMergePlan,
        applied: &[String],
    ) -> Vec<String> {
        let invoking = &held.invoking.0;
        let unsafe_at = |error, fallback: &Path| match error {
            AccountWorktreeFailure::Unsafe(path) => format!("unsafe:{}", path.display()),
            _ => format!("unsafe:{}", fallback.display()),
        };
        if let Err(error) = held.verify_root(root) {
            return vec![unsafe_at(error, root)];
        }
        if let Err(error) = held.verify_invoking() {
            return vec![unsafe_at(error, invoking)];
        }
        if let Err(error) =
            check_index_lock(invoking).and_then(|()| check_merge_index(invoking, base, true))
        {
            return vec![unsafe_at(error, &invoking.join("index"))];
        }
        let home = held.scratch.path.join("home");
        let git = Git {
            tree: root,
            dir: invoking,
            common: Some(&held.common.path),
            home: Some(&home),
            #[cfg(test)]
            seams: &AccountWorktreeSeams::default(),
        };
        match git.head().map(git_oid) {
            Ok(head) if head != base => return vec!["main-moved".into()],
            Err(error) => return vec![unsafe_at(error, &invoking.join("HEAD"))],
            _ => {}
        }

        let mut failures = Vec::new();
        let mut directories = BTreeSet::new();
        let mut targets = Vec::new();
        for path in applied.iter().rev() {
            let Some(entry) = plan.paths.iter().find(|entry| entry.path == *path) else {
                continue;
            };
            targets.push(path.clone());
            if entry.head_mode.is_none() {
                directories.extend(Path::new(path).ancestors().skip(1).take_while(|dir| {
                    !dir.as_os_str().is_empty() && !plan.slots.contains_key(&root.join(dir))
                }));
            }
            let residue = |_| format!("residue:{path}");
            let restore = || {
                let head = merge_tree_entry(&git, base, path).map_err(residue)?;
                let index = git
                    .run(
                        "ls-files",
                        ["--literal-pathspecs", "ls-files", "-s", "-z", "--", path],
                    )
                    .map_err(residue)?;
                let matches = |mode: &str, oid: &str| matches_merge_index(&index, path, mode, oid);
                let index_at_head = head
                    .as_ref()
                    .map_or_else(|| index.is_empty(), |(mode, oid)| matches(mode, oid));
                let planned = match &entry.action {
                    AccountMergeAction::Remove => None,
                    AccountMergeAction::Checkout { mode, oid } => Some((mode, oid)),
                };
                let index_planned =
                    planned.map_or_else(|| index.is_empty(), |(mode, oid)| matches(mode, oid));
                let leaf = rollback_leaf(held, &git, path).map_err(residue)?;
                let leaf_owned = |oid: &str| {
                    head.as_ref().is_some_and(|(_, old)| old == oid)
                        || planned.is_some_and(|(_, new)| new == oid)
                };
                if !(index_at_head || index_planned)
                    || leaf.as_ref().is_some_and(|(_, oid, _)| !leaf_owned(oid))
                {
                    return Err(format!("residue:{path}"));
                }
                let leaf_at_head = match (&head, &leaf) {
                    (None, None) => true,
                    (Some((mode, old)), Some((_, oid, executable))) => {
                        old == oid && (*executable == (mode == "100755"))
                    }
                    _ => false,
                };
                if index_at_head && leaf_at_head {
                    return Ok(());
                }
                let (operation, args) = if head.is_some() {
                    (
                        "restore",
                        vec![
                            "restore",
                            "--source=HEAD",
                            "--staged",
                            "--worktree",
                            "--",
                            path,
                        ],
                    )
                } else {
                    // Without --no-refresh the reset rewrites stat data of unrelated index entries.
                    ("reset", vec!["reset", "-q", "--no-refresh", "--", path])
                };
                git.run(
                    operation,
                    [
                        "-c",
                        "core.splitIndex=false",
                        "-c",
                        "core.filemode=true",
                        "-c",
                        "maintenance.auto=false",
                        "--literal-pathspecs",
                    ]
                    .into_iter()
                    .chain(args),
                )
                .map_err(|_| format!("{operation}:{path}"))?;
                if head.is_none()
                    && let Some((entry, oid, _)) =
                        rollback_leaf(held, &git, path).map_err(residue)?
                {
                    if !leaf_owned(&oid) {
                        return Err(format!("residue:{path}"));
                    }
                    entry
                        .unlink(&entry.name, false)
                        .map_err(|_| format!("residue:{path}"))?;
                }
                Ok(())
            };
            if let Err(failure) = restore() {
                failures.push(failure);
            }
        }

        // Two applied additions can share a new directory. Prune after both leaves are gone.
        let mut directories: Vec<_> = directories.into_iter().collect();
        directories.sort_by_cached_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in directories {
            let prune = || -> AccountResult<()> {
                let Some(entry) = rollback_parent(held, dir)? else {
                    return Ok(());
                };
                let path = root.join(dir);
                if merge_slot(&entry, &path)?.is_some() {
                    let directory = held.fence.open(&entry, path.clone(), true, None)?;
                    entry.verify_parent(root, &path)?;
                    if entry.object_identity(true)? != Some(directory.identity()?) {
                        return Err(AccountWorktreeFailure::Unsafe(path));
                    }
                    entry.unlink(&entry.name, true)?;
                }
                Ok(())
            };
            if prune().is_err() {
                failures.push(format!("residue:{}", dir.display()));
            }
        }
        if !targets.is_empty() {
            // Legacy `targets_dirty`: status misses an empty directory or a file ancestor at an added target.
            let occupied = plan.paths.iter().any(|entry| {
                entry.head_mode.is_none()
                    && targets.contains(&entry.path)
                    && !matches!(
                        check_merge_names(&held.root, Path::new(&entry.path)),
                        Ok(false)
                    )
            });
            // As legacy, a found collision answers without running status.
            if occupied {
                failures.push("target-residue".into());
            } else {
                match git.has_output("status", merge_status_args(&targets)) {
                    Ok(true) => failures.push("target-residue".into()),
                    Ok(false) => {}
                    Err(error) => failures.push(format!("status:{error}")),
                }
            }
        }
        failures
    }

    #[cfg(test)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum AccountFinalizeStep {
        ReviewerWritten,
        BeforeRecheck,
        BeforeFallbackPersistence,
        AfterRollback,
        BeforeDispatchRemoval,
        BeforeScratchScope,
        DuringScratchRemoval,
    }

    #[cfg(test)]
    #[derive(Default)]
    pub(super) struct AccountFinalizeSeams<'a> {
        pub(super) observe: Option<&'a dyn Fn(AccountFinalizeStep)>,
        pub(super) merge: Option<MergeSeam<'a>>,
    }

    #[cfg(test)]
    impl AccountFinalizeSeams<'_> {
        fn notify(&self, step: AccountFinalizeStep) {
            if let Some(observe) = self.observe {
                observe(step);
            }
        }
    }

    fn check_account_finalize_options(
        held: &RecheckedWorktree,
        root: &Path,
        id: &str,
        options: &FinalizeOptions,
    ) -> AccountResult<()> {
        use AccountWorktreeFailure::Compatibility;
        held.verify_root(root)?;
        if held.branch.strip_prefix("mir-dispatch/") != Some(id) {
            return Err(Compatibility("dispatch attempt ID"));
        }
        if options.artifacts_root.is_some() {
            return Err(Compatibility("artifact relocation"));
        }
        if options.gate.allow_harness_self_modify {
            return Err(Compatibility("harness self-modification"));
        }
        if options.gate.source_commit.is_some()
            || options.gate.scratch_root != std::env::temp_dir()
            || !options.gate.source_env.is_empty()
        {
            return Err(Compatibility("finalize options"));
        }
        Ok(())
    }

    fn account_post_success(
        held: &RecheckedWorktree,
        source: &str,
        groups: &AttemptGroups,
        merged: Option<Vec<String>>,
        persist: impl FnOnce() -> AccountResult<PathBuf>,
        #[cfg(test)] seams: &AccountFinalizeSeams<'_>,
    ) -> FinalizeResult {
        #[cfg(test)]
        use AccountFinalizeStep::*;
        let cleanup = (|| {
            let diagnostic = |error: AccountWorktreeFailure| error.to_string();
            persist().map_err(diagnostic)?;
            #[cfg(test)]
            seams.notify(BeforeDispatchRemoval);
            let proof = groups.proof(held);
            #[cfg(test)]
            let proof = proof.filter(|_| !executor_verifier::ACCOUNT_LOSE_REMOVAL_PROOF.take());
            let registration = held.dispatch_registration(source);
            match remove_account_registration(held, registration, proof).map_err(diagnostic)? {
                RegistrationRemoval::Removed => {}
                RegistrationRemoval::Retained(reason) => {
                    return Err(format!("dispatch-retained:{reason}"));
                }
            }
            #[cfg(test)]
            seams.notify(BeforeScratchScope);
            let scope = check_account_removal_scope(held, &held.scratch, RemovalLimits::ACCOUNT)
                .map_err(diagnostic)?;
            #[cfg(test)]
            let removal = if seams.observe.is_some() {
                let before_open = |path: &Path| {
                    if path == held.scratch.path {
                        seams.notify(DuringScratchRemoval);
                    }
                };
                remove_account_scratch_with(
                    held,
                    scope,
                    proof,
                    &RemovalSeams {
                        before_remove_open: Some(&before_open),
                        ..Default::default()
                    },
                )
            } else {
                remove_account_scratch(held, scope, proof)
            };
            #[cfg(not(test))]
            let removal = remove_account_scratch(held, scope, proof);
            match removal.map_err(diagnostic)? {
                ScratchRemoval::Removed => Ok(()),
                ScratchRemoval::Retained(reason) => Err(format!("scratch-retained:{reason}")),
            }
        })();
        let (action, prefix, files) = match merged {
            Some(files) => ("merged", "post-merge-error", files),
            None => ("reviewed", "post-review-error", vec![]),
        };
        match cleanup {
            Ok(()) => FinalizeResult::new(action, "approved", files),
            Err(error) => FinalizeResult::new(
                &format!("{action}-but-cleanup-failed"),
                format!("{prefix}:{error}"),
                files,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finalize_account_dispatch(
        held: &RecheckedWorktree,
        root: &Path,
        id: &str,
        outcome: &DispatchOutcome,
        options: &FinalizeOptions,
        config: &LocalConfig,
        verifier_home: &Path,
        groups: AttemptGroups,
        reviewer: Option<&AccountReviewer<'_>>,
    ) -> AccountResult<(FinalizeResult, Option<RetainedTransport>)> {
        finalize_account_dispatch_with_supply(
            held,
            root,
            id,
            outcome,
            options,
            config,
            VerifierSupply::Home(verifier_home),
            groups,
            reviewer,
            None,
        )
        .or_else(|error| match error {
            AccountWorktreeFailure::GroupUnconfirmed => Ok((unconfirmed_finalization(), None)),
            error => Err(error),
        })
    }

    fn unconfirmed_finalization() -> FinalizeResult {
        FinalizeResult::new("blocked", "group-unconfirmed", vec![])
    }

    pub(crate) enum VerifierSupply<'a> {
        Home(&'a Path),
        Pinned(&'a [VerifiedAccountVerifier]),
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finalize_account_dispatch_with_supply(
        held: &RecheckedWorktree,
        root: &Path,
        id: &str,
        outcome: &DispatchOutcome,
        options: &FinalizeOptions,
        config: &LocalConfig,
        supply: VerifierSupply<'_>,
        groups: AttemptGroups,
        reviewer: Option<&AccountReviewer<'_>>,
        result_payload: Option<&str>,
    ) -> AccountResult<(FinalizeResult, Option<RetainedTransport>)> {
        let mut review = reviewer.map(|reviewer| {
            move |changed: &[String]| {
                reviewer
                    .run(root, &held.tree.path, held, config, changed)
                    .map_err(|error| match error {
                        AccountWorkerError::GroupUnconfirmed(_, retained) => {
                            AccountWorktreeFailure::ReviewGroupUnconfirmed(retained)
                        }
                        AccountWorkerError::Output(error, _) => AccountWorktreeFailure::Finalize(
                            executor_finalize::Error::Invalid(error.to_string()),
                        ),
                        AccountWorkerError::BeforeSpawn(error) => AccountWorktreeFailure::Finalize(
                            executor_finalize::Error::Invalid(error.to_string()),
                        ),
                        AccountWorkerError::Refused(error) => {
                            let diagnostic = error.refusal_output().map_or_else(
                                || match error {
                                    DispatchGateError::Provider(error) => error.to_string(),
                                    _ => format!("{error:?}"),
                                },
                                |(_, stderr, _)| stderr,
                            );
                            AccountWorktreeFailure::Finalize(executor_finalize::Error::Invalid(
                                diagnostic,
                            ))
                        }
                    })
            }
        });
        finalize_account_dispatch_inner(
            held,
            root,
            id,
            outcome,
            options,
            config,
            supply,
            groups,
            review
                .as_mut()
                .map(|review| review as &mut AccountReviewCall<'_>),
            result_payload,
            #[cfg(test)]
            AccountFinalizeSeams::default(),
        )
    }

    type AccountReviewCall<'a> =
        dyn FnMut(&[String]) -> AccountResult<(ReviewEvidence, ProviderGroupConfirmed)> + 'a;

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finalize_account_dispatch_fixture(
        held: &RecheckedWorktree,
        root: &Path,
        id: &str,
        outcome: &DispatchOutcome,
        options: &FinalizeOptions,
        config: &LocalConfig,
        verifier_home: &Path,
        groups: AttemptGroups,
        reviewer: Option<&mut executor_finalize::Reviewer<'_>>,
    ) -> AccountResult<FinalizeResult> {
        finalize_account_dispatch_with(
            held,
            root,
            id,
            outcome,
            options,
            config,
            verifier_home,
            groups,
            reviewer,
            AccountFinalizeSeams::default(),
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finalize_account_dispatch_with(
        held: &RecheckedWorktree,
        root: &Path,
        id: &str,
        outcome: &DispatchOutcome,
        options: &FinalizeOptions,
        config: &LocalConfig,
        verifier_home: &Path,
        groups: AttemptGroups,
        reviewer: Option<&mut executor_finalize::Reviewer<'_>>,
        seams: AccountFinalizeSeams<'_>,
    ) -> AccountResult<FinalizeResult> {
        let mut review = reviewer.map(|review| {
            move |changed: &[String]| {
                let base = held.base_commit;
                let tree = &held.tree.path;
                let evidence_dir = tree.join(".mir-dispatch");
                let view = DispatchWorktree {
                    dispatch_id: id.into(),
                    main_repo_root: root.into(),
                    path: tree.clone(),
                    branch: held.branch.into(),
                    base_commit: base.into(),
                    brief_path: evidence_dir.join("brief.md"),
                    status_path: evidence_dir.join("status.json"),
                    result_path: evidence_dir.join("result.json"),
                    auto_temp_base: None,
                    artifact_selection: None,
                    repo: DispatchPath {
                        caller: root.into(),
                        io: root.into(),
                    },
                    tree: DispatchPath {
                        caller: tree.clone(),
                        io: tree.clone(),
                    },
                    tree_identity: held.tree_identity,
                };
                let evidence = review(&view, changed).map_err(AccountWorktreeFailure::Finalize)?;
                Ok((
                    evidence,
                    super::account_worktree_tests::fixture_provider_witness(),
                ))
            }
        });
        finalize_account_dispatch_inner(
            held,
            root,
            id,
            outcome,
            options,
            config,
            VerifierSupply::Home(verifier_home),
            groups,
            review
                .as_mut()
                .map(|review| review as &mut AccountReviewCall<'_>),
            None,
            seams,
        )
        .map(|result| result.0)
        .or_else(|error| match error {
            AccountWorktreeFailure::GroupUnconfirmed => Ok(unconfirmed_finalization()),
            error => Err(error),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_account_dispatch_inner(
        held: &RecheckedWorktree,
        root: &Path,
        id: &str,
        outcome: &DispatchOutcome,
        options: &FinalizeOptions,
        config: &LocalConfig,
        supply: VerifierSupply<'_>,
        mut groups: AttemptGroups,
        reviewer: Option<&mut AccountReviewCall<'_>>,
        result_payload: Option<&str>,
        #[cfg(test)] mut seams: AccountFinalizeSeams<'_>,
    ) -> AccountResult<(FinalizeResult, Option<RetainedTransport>)> {
        #[cfg(test)]
        use AccountFinalizeStep::*;
        if groups.proof(held).is_none() {
            return Err(AccountWorktreeFailure::GroupUnconfirmed);
        }
        let mut reviewer_bytes = None;
        let persist = |bytes: Option<&[u8]>| {
            persist_account_evidence_with_seam(
                held,
                root,
                id,
                options.artifacts_root.as_deref(),
                ArchiveInputs::Controller {
                    result: result_payload,
                    reviewer: bytes,
                },
                #[cfg(test)]
                |_, _| {},
            )
        };
        let terminal = |action, reason: String, bytes: Option<&[u8]>| {
            persist(bytes)?;
            Ok(FinalizeResult::new(action, reason, vec![]))
        };
        let blocked_error =
            |error| FinalizeResult::new("blocked", format!("error:{error}"), vec![]);
        if let Err(error) = check_account_finalize_options(held, root, id, options) {
            return Ok((blocked_error(error), None));
        }
        // Keep the guard alive through the error mapping as well as the success tail.
        let mut lock = None;
        let result: AccountResult<FinalizeResult> = (|| {
            let local_error =
                |error| AccountWorktreeFailure::Finalize(executor_finalize::Error::Local(error));
            config
                .validate_timeout(options.gate.verify_timeout.as_ref())
                .map_err(local_error)?;
            if config.raw().contains_key("timeout_seconds_range") {
                config
                    .validate_timeout(Some(&serde_json::json!(
                        options.finalize_lock_timeout.as_secs_f64()
                    )))
                    .map_err(local_error)?;
            }
            if outcome.status != "completed" {
                let reason = outcome
                    .blocked_reason
                    .as_deref()
                    .filter(|reason| !reason.is_empty());
                return terminal("preserved", reason.unwrap_or("failed").into(), None);
            }
            let base = held.base_commit;
            let source = commit_account_source(held, id)?;
            let inputs = account_gate_inputs(held, root, base, &source)?;
            let ids: Vec<_> = options
                .gate
                .verification_commands
                .iter()
                .map(String::as_str)
                .collect();
            if let Some(reason) = account_gate_reason(&inputs, &options.gate, ids.len())? {
                return terminal("blocked", reason, None);
            }
            let admitted;
            let verifiers = match supply {
                VerifierSupply::Pinned(pins) => pins,
                VerifierSupply::Home(home) => {
                    admitted = match admit_account_verifiers(home, config, &ids) {
                        Ok(verifiers) => verifiers,
                        Err(DispatchGateError::VerifierReason(reason)) => {
                            return terminal("blocked", reason, None);
                        }
                        Err(error) => return Err(AccountWorktreeFailure::Verifier(error)),
                    };
                    &admitted
                }
            };
            let timeout = executor_verifier::timeout_duration(options.gate.verify_timeout.as_ref())
                .map_err(AccountWorktreeFailure::Gate)?;
            let reason =
                verify_account_attempt(held, root, &source, &ids, verifiers, timeout, &mut groups)?;
            if reason == "group-unconfirmed" {
                return Err(AccountWorktreeFailure::GroupUnconfirmed);
            }
            if reason != "approved" {
                return terminal("blocked", reason, None);
            }
            if options
                .require_review
                .unwrap_or_else(|| config.require_review())
                && reviewer.is_none()
            {
                return terminal("blocked", "reviewer-missing".into(), None);
            }
            if let Some(review) = reviewer {
                if !held.check_review_brief().unwrap_or(false) {
                    return terminal("blocked", "dispatch-brief-drift".into(), None);
                }
                let (evidence, witness) = review(&inputs.changed)?;
                groups.record_reviewer(witness);
                let bytes =
                    reviewer_bytes.insert(render_account_reviewer(render_reviewer(&evidence))?);
                write_account_reviewer_bytes(
                    held,
                    bytes,
                    #[cfg(test)]
                    |_| {},
                )?;
                #[cfg(test)]
                seams.notify(ReviewerWritten);
                if !evidence.passed {
                    return terminal("blocked", evidence.reason, reviewer_bytes.as_deref());
                }
            }
            lock = lock_account_finalize(held, options.finalize_lock_timeout)?;
            if lock.is_none() {
                return terminal(
                    "blocked",
                    "finalize-lock-timeout".into(),
                    reviewer_bytes.as_deref(),
                );
            }
            #[cfg(test)]
            seams.notify(BeforeRecheck);
            if let Some(reason) = recheck_account_merge_state(held, root, base, &source)? {
                return terminal("blocked", reason.into(), reviewer_bytes.as_deref());
            }
            let reviewer = reviewer_bytes.as_deref();
            let merged = if inputs.changed.is_empty() {
                None
            } else {
                let plan =
                    match prepare_account_merge(held, root, base, &source, &inputs.changed, false)?
                    {
                        Ok(plan) => plan,
                        Err(reason) => return terminal("blocked", reason.into(), reviewer),
                    };
                #[cfg(test)]
                let merge = match seams.merge.take() {
                    Some(seam) => {
                        apply_account_merge_with(held, root, base, &source, &plan, Some(seam))
                    }
                    None => apply_account_merge(held, root, base, &source, &plan),
                };
                #[cfg(not(test))]
                let merge = apply_account_merge(held, root, base, &source, &plan);
                match merge {
                    Ok(applied) => Some(applied),
                    Err(AccountApplyError { applied, cause }) => {
                        let failures =
                            rollback_account_merge(held, root, base, &source, &plan, &applied);
                        #[cfg(test)]
                        seams.notify(AfterRollback);
                        let _ = persist(reviewer);
                        let reason = if failures.is_empty() {
                            format!("merge-error:{cause}")
                        } else {
                            let items = executor_verifier::changed_repr(&failures)
                                .map_err(AccountWorktreeFailure::Gate)?;
                            format!("rollback-failed:merge-error:{cause}; failures={items}")
                        };
                        return Ok(FinalizeResult::new("blocked", reason, vec![]));
                    }
                }
            };
            Ok(account_post_success(
                held,
                &source,
                &groups,
                merged,
                || persist(reviewer),
                #[cfg(test)]
                &seams,
            ))
        })();
        match result {
            Ok(result) => Ok((result, None)),
            Err(error @ AccountWorktreeFailure::GroupUnconfirmed) => Err(error),
            Err(AccountWorktreeFailure::ReviewGroupUnconfirmed(retained)) => {
                Ok((unconfirmed_finalization(), Some(retained)))
            }
            Err(error) => {
                #[cfg(test)]
                seams.notify(BeforeFallbackPersistence);
                let _ = persist(reviewer_bytes.as_deref());
                Ok((blocked_error(error), None))
            }
        }
    }

    #[cfg(test)]
    fn write_account_reviewer(
        held: &RecheckedWorktree,
        evidence: &ReviewEvidence,
    ) -> AccountResult<Vec<u8>> {
        write_account_reviewer_with(held, || render_reviewer(evidence), |_| {})
    }

    #[cfg(test)]
    fn write_account_reviewer_with(
        held: &RecheckedWorktree,
        render: impl FnOnce() -> std::result::Result<String, String>,
        seam: impl Fn(SlotPhase),
    ) -> AccountResult<Vec<u8>> {
        held.root.verify()?;
        held.tree.verify()?;
        let bytes = render_account_reviewer(render())?;
        write_account_reviewer_bytes(held, &bytes, seam)?;
        Ok(bytes)
    }

    fn render_account_reviewer(
        rendered: std::result::Result<String, String>,
    ) -> AccountResult<Vec<u8>> {
        Ok(render_evidence(
            Path::new("reviewer.json"),
            &rendered.map_err(Error::Invalid)?,
        )?
        .into_bytes())
    }

    fn write_account_reviewer_bytes(
        held: &RecheckedWorktree,
        bytes: &[u8],
        #[cfg(test)] seam: impl Fn(SlotPhase),
    ) -> AccountResult<()> {
        use AccountWorktreeFailure::Unsafe;
        held.root.verify()?;
        held.tree.verify()?;
        let fence = &held.fence;
        let name = "reviewer.json";
        let admitted = fence
            .admit_child(Some(&held.tree), ".mir-dispatch")
            .map_err(|_| Unsafe(held.tree.path.join(".mir-dispatch")))?;
        let dir = fence.ensure(&held.tree, ".mir-dispatch", admitted, &mut Vec::new())?;
        let existed = exists(&dir.child(name)?)?;
        write_evidence_file(
            fence,
            &dir,
            name,
            existed,
            bytes,
            0o600,
            |_| Unsafe(dir.path.join(name)),
            #[cfg(test)]
            seam,
        )
        .map(drop)
        .map_err(|error| match error {
            AccountWorktreeFailure::Io(error)
                if existed && error.kind() == io::ErrorKind::NotFound =>
            {
                Unsafe(dir.path.join(name))
            }
            error => error,
        })
    }

    fn evidence_slot_open_error(path: &Path, error: io::Error) -> AccountWorktreeFailure {
        // ENOENT at open time means the observed slot disappeared.
        if matches!(
            error.raw_os_error(),
            Some(libc::ELOOP | libc::ENOENT | libc::EISDIR)
        ) {
            AccountWorktreeFailure::Unsafe(path.to_owned())
        } else {
            error.into()
        }
    }

    fn archive_destination_error(path: &Path, error: io::Error) -> AccountWorktreeFailure {
        match evidence_slot_open_error(path, error) {
            AccountWorktreeFailure::Io(error) => path_io(error, path).into(),
            refused => refused,
        }
    }

    enum ReviewerArchive<'a> {
        #[cfg(test)]
        Source,
        Held(&'a [u8]),
        Omit,
    }

    enum ArchiveInputs<'a> {
        Controller {
            result: Option<&'a str>,
            reviewer: Option<&'a [u8]>,
        },
        #[cfg(test)]
        Fixture(ReviewerArchive<'a>),
    }

    fn archive_jsonl(
        input: File,
        fence: &Fences<'_>,
        dir: &Directory,
        name: &str,
    ) -> AccountResult<()> {
        dir.verify()?;
        let path = dir.path.join(name);
        let stage_path = dir.path.join(format!(
            ".jsonl-{}.tmp",
            crate::executor_execute::unique_id()
        ));
        let mut stage = StagedFile::create_with_parent_check(&dir.path, &stage_path, true, |_| {
            dir.verify()
                .map_err(|error| io::Error::other(error.to_string()))
        })
        .map_err(|error| archive_destination_error(&path, error))?;
        regular_file(&stage_path, &stage.file.metadata()?, Some(fence))?;
        set_mode(&stage.file, 0o600)?;
        let mut reader = BufReader::new(input);
        let mut line = Vec::new();
        while (&mut reader)
            .take(ARCHIVE_RECORD_LIMIT + 1)
            .read_until(b'\n', &mut line)?
            != 0
        {
            if line.len() as u64 > ARCHIVE_RECORD_LIMIT {
                return Err(crate::account_executor::file_limit(name, ARCHIVE_RECORD_LIMIT).into());
            }
            let text = std::str::from_utf8(&line)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            let rendered = render_evidence(Path::new(name), text)?;
            stage.file.write_all(rendered.as_bytes())?;
            line.clear();
        }
        regular_file(&stage_path, &stage.file.metadata()?, Some(fence))?;
        stage.file.sync_all()?;
        dir.verify()?;
        let entry = dir.child(name)?;
        if exists(&entry)? {
            open_regular_slot(
                &entry,
                &path,
                Some(fence),
                Parent::open_existing_private,
                |error| archive_destination_error(&path, error),
                #[cfg(test)]
                |_| {},
            )?;
        }
        stage.publish(&dir.path, &path)?;
        Ok(())
    }

    #[cfg(test)]
    fn persist_account_evidence(
        held: &RecheckedWorktree,
        root: &Path,
        id: &str,
        artifacts_root: Option<&Path>,
        reviewer: ReviewerArchive<'_>,
    ) -> AccountResult<PathBuf> {
        persist_account_evidence_with_seam(
            held,
            root,
            id,
            artifacts_root,
            ArchiveInputs::Fixture(reviewer),
            |_, _| {},
        )
    }

    fn persist_account_evidence_with_seam(
        held: &RecheckedWorktree,
        root: &Path,
        id: &str,
        artifacts_root: Option<&Path>,
        inputs: ArchiveInputs<'_>,
        #[cfg(test)] seam: impl Fn(&Path, SlotPhase),
    ) -> AccountResult<PathBuf> {
        use AccountWorktreeFailure::Unsafe;
        if artifacts_root.is_some() {
            return Err(AccountWorktreeFailure::Compatibility("artifact relocation"));
        }
        identifier(id)?;
        held.verify_root(root)?;
        held.tree.verify()?;
        let fence = &held.fence;
        let ensure = |dir: &Directory, name: &str| {
            let admitted = fence
                .admit_child(Some(dir), name)
                .map_err(|_| Unsafe(dir.path.join(name)))?;
            fence.ensure(dir, name, admitted, &mut Vec::new())
        };
        let tasks = ensure(&held.root, "tasks")?;
        let dispatch = ensure(&tasks, "dispatch")?;
        let destination = ensure(&dispatch, id)?;
        let write_destination = |name: &str, bytes: &[u8]| {
            let existed = exists(&destination.child(name)?)?;
            write_evidence_file(
                fence,
                &destination,
                name,
                existed,
                bytes,
                0o600,
                |error| archive_destination_error(&destination.path.join(name), error),
                #[cfg(test)]
                |_| {},
            )
        };
        let (controller_owned, reviewer) = match inputs {
            ArchiveInputs::Controller { result, reviewer } => {
                // Render the held bytes like the legacy archive renders the tree copy.
                let brief = render_evidence(Path::new("brief.md"), &held.brief.text)?;
                write_destination("brief.md", brief.as_bytes())?;
                if let Some(result) = result {
                    let name = "result.json";
                    if result.len() as u64 > ARCHIVE_INPUT_LIMIT {
                        return Err(
                            crate::account_executor::file_limit(name, ARCHIVE_INPUT_LIMIT).into(),
                        );
                    }
                    write_destination(name, render_evidence(Path::new(name), result)?.as_bytes())?;
                }
                (
                    true,
                    reviewer.map_or(ReviewerArchive::Omit, ReviewerArchive::Held),
                )
            }
            #[cfg(test)]
            ArchiveInputs::Fixture(reviewer) => (false, reviewer),
        };
        let read_tree_reviewer = match reviewer {
            ReviewerArchive::Held(bytes) => {
                write_destination("reviewer.json", bytes)?;
                false
            }
            ReviewerArchive::Omit => false,
            #[cfg(test)]
            ReviewerArchive::Source => true,
        };
        let Some(source) = fence
            .admit_child(Some(&held.tree), ".mir-dispatch")
            .map_err(|_| Unsafe(held.tree.path.join(".mir-dispatch")))?
        else {
            return Ok(destination.path);
        };
        for name in DISPATCH_EVIDENCE {
            if (name == "reviewer.json" && !read_tree_reviewer)
                || (controller_owned && matches!(name, "brief.md" | "result.json"))
            {
                continue;
            }
            let path = source.path.join(name);
            let entry = source.child(name)?;
            let mut file = match open_regular_slot(
                &entry,
                &path,
                Some(fence),
                Parent::open_file,
                |error| evidence_slot_open_error(&path, error),
                #[cfg(test)]
                |phase| seam(&path, phase),
            ) {
                Ok(file) => file,
                Err(AccountWorktreeFailure::Io(error))
                    if error.kind() == io::ErrorKind::NotFound =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            if matches!(name, "events.jsonl" | "dispatch-events.jsonl") {
                archive_jsonl(file, fence, &destination, name)?;
                continue;
            }
            let text = if name == "status.json" {
                read_bounded_status(&mut file)?
            } else {
                let bytes = crate::account_executor::read_bounded(file, name, ARCHIVE_INPUT_LIMIT)?;
                String::from_utf8(bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
            };
            let rendered = render_evidence(Path::new(name), &text)?;
            if name == "status.json" {
                check_status_size(&rendered)?;
            }
            write_destination(name, rendered.as_bytes())?;
        }
        Ok(destination.path)
    }

    #[cfg(test)]
    #[allow(
        clippy::items_after_test_module,
        reason = "keep persistence fixtures beside their implementation"
    )]
    mod persist_tests {
        use super::{super::account_worktree_fixture::*, *};
        use crate::executor_verifier::account_verifier_tests::Fixture;
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt, symlink};

        #[test]
        fn account_archive_refuses_oversized_inputs() {
            for name in [
                "events.jsonl",
                "dispatch-events.jsonl",
                "result.json",
                "brief.md",
                "reviewer.json",
            ] {
                let seed = Seed::new();
                let job = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
                let held = recheck_account_worktree(&seed.root, &job).unwrap();
                let text = format!("{{}}{}", " ".repeat(1_048_576));
                fs::write(job.path.join(".mir-dispatch").join(name), text).unwrap();
                let error =
                    persist_account_evidence(&held, &seed.root, ID, None, ReviewerArchive::Source)
                        .unwrap_err();
                assert_eq!(error.to_string(), format!("{name} exceeds 1048576 bytes"));
                assert!(
                    !seed
                        .root
                        .join("tasks/dispatch")
                        .join(ID)
                        .join(name)
                        .exists()
                );
            }
        }

        #[test]
        fn account_archive_jsonl_validates_before_publication() {
            for name in ["events.jsonl", "dispatch-events.jsonl"] {
                let seed = Seed::new();
                let job = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
                let held = recheck_account_worktree(&seed.root, &job).unwrap();
                let source = job.path.join(".mir-dispatch").join(name);
                let record = format!("{{\"data\": \"{}\"}}", "a".repeat(100));
                let log = format!("{record}\r\n \t\n").repeat(10_000);
                assert!(log.len() > ARCHIVE_INPUT_LIMIT as usize);
                fs::write(&source, format!("{log}{{\"last\":true}}")).unwrap();
                let dir =
                    persist_account_evidence(&held, &seed.root, ID, None, ReviewerArchive::Omit)
                        .unwrap();
                let expected = format!(
                    "{}{{\"last\": true}}\n",
                    format!("{record}\n").repeat(10_000)
                );
                assert_eq!(fs::read(dir.join(name)).unwrap(), expected.as_bytes());
                assert_eq!(
                    fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                for tail in [
                    "invalid json".to_owned(),
                    format!("{{}}{}", " ".repeat(1_048_576)),
                ] {
                    fs::write(&source, format!("{{\"other\":0}}\n{tail}")).unwrap();
                    let before = snapshot(&dir);
                    let error = persist_account_evidence(
                        &held,
                        &seed.root,
                        ID,
                        None,
                        ReviewerArchive::Omit,
                    )
                    .unwrap_err();
                    if tail.len() > 1_048_576 {
                        assert_eq!(error.to_string(), format!("{name} exceeds 1048576 bytes"));
                    }
                    assert_eq!(snapshot(&dir), before);
                }
            }
        }

        #[test]
        fn account_archive_brief_matches_legacy_rendering() {
            let seed = Seed::new();
            let brief = "AKIA0123456789ABCDEFpassword=fixture-value\n";
            let job = create_account_dispatch_worktree(&seed.root, ID, brief).unwrap();
            let held = recheck_account_worktree(&seed.root, &job).unwrap();
            let tree = fs::read_to_string(job.path.join(".mir-dispatch/brief.md")).unwrap();
            let legacy = render_evidence(Path::new("brief.md"), &tree).unwrap();
            assert_ne!(legacy, tree, "the input must need a second redaction pass");
            let dir = persist_account_evidence_with_seam(
                &held,
                &seed.root,
                ID,
                None,
                ArchiveInputs::Controller {
                    result: None,
                    reviewer: None,
                },
                |_, _| {},
            )
            .unwrap();
            assert_eq!(fs::read_to_string(dir.join("brief.md")).unwrap(), legacy);
        }

        #[test]
        fn account_archive_refuses_oversized_rendered_status() {
            let seed = Seed::new();
            let job = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &job).unwrap();
            let text = format!("{{\"values\":[{}0]}}", "0,".repeat(23_000));
            assert!(text.len() < STATUS_LIMIT);
            assert!(
                render_evidence(Path::new("status.json"), &text)
                    .unwrap()
                    .len()
                    > STATUS_LIMIT
            );
            fs::write(job.path.join(".mir-dispatch/status.json"), text).unwrap();
            let error =
                persist_account_evidence(&held, &seed.root, ID, None, ReviewerArchive::Omit)
                    .unwrap_err();
            assert_eq!(error.to_string(), "dispatch status exceeds 65536 bytes");
            assert!(
                !seed
                    .root
                    .join("tasks/dispatch")
                    .join(ID)
                    .join("status.json")
                    .exists()
            );
        }

        #[test]
        fn account_archive_refuses_oversized_status() {
            let seed = Seed::new();
            let job = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &job).unwrap();
            // The archive rendering would fit if the reader accepted this input.
            let text = format!(r#"{{"state":"created"{}}}"#, " ".repeat(65_536));
            fs::write(job.path.join(".mir-dispatch/status.json"), text).unwrap();
            assert!(matches!(
                persist_account_evidence(&held, &seed.root, ID, None, ReviewerArchive::Omit),
                Err(AccountWorktreeFailure::Io(error)) if error.kind() == io::ErrorKind::FileTooLarge
            ));
            assert!(
                !seed
                    .root
                    .join("tasks/dispatch")
                    .join(ID)
                    .join("status.json")
                    .exists()
            );
        }

        fn merge_metadata(held: &RecheckedWorktree) -> Vec<(PathBuf, Vec<u8>)> {
            let common = &held.common.path;
            let mut files = snapshot(common);
            files.retain(|(path, _)| {
                ["HEAD", "refs", "packed-refs", "logs", "config", "hooks"]
                    .iter()
                    .any(|prefix| path.starts_with(prefix))
            });
            files
        }

        #[test]
        fn account_finalize_preserves_other_worktrees() {
            if std::env::var_os("FIXTURE_PARITY").is_none() {
                let output = child_command(
                    module_path!(),
                    "account_finalize_preserves_other_worktrees",
                    false,
                )
                .env("FIXTURE_PARITY", "1")
                .output()
                .unwrap();
                passed_once(&output);
                return;
            }
            assert_legacy_environment();
            let proof = Fixture::new().confirmed_empty_proof();
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let source = seed.git(&[
                "commit-tree",
                "HEAD^{tree}",
                "-p",
                "HEAD",
                "-m",
                "dispatch source",
            ]);
            let reference = Path::new("refs/heads").join(BRANCH);
            seed.git(&["update-ref", reference.to_str().unwrap(), &source]);
            seed.git(&["branch", "--create-reflog", "mir-dispatch/keep"]);
            let verify = prepare_account_verification_tree(&held, &seed.root, &source).unwrap();
            let worktrees = held.common.path.join("worktrees");
            let sibling = seed.temp.path().join("sibling");
            let stale = seed.temp.path().join("stale");
            for tree in [&sibling, &stale] {
                seed.git(&["worktree", "add", "--detach", tree.to_str().unwrap()]);
            }
            fs::remove_dir_all(&stale).unwrap();
            fs::write(handle.path.join("tracked"), b"dispatch dirty").unwrap();
            write_new(handle.path.join("untracked"), b"dispatch untracked");
            fs::write(sibling.join("tracked"), b"sibling dirty").unwrap();
            let sibling_bytes = snapshot(&sibling);
            let sibling_marker = fs::read(sibling.join(".git")).unwrap();
            let registrations = snapshot(&worktrees);
            let mut refs = merge_metadata(&held);
            refs.retain(|(name, _)| {
                *name != reference && *name != Path::new("logs").join(&reference)
            });
            let listed = seed.git(&["worktree", "list", "--porcelain"]);
            let remaining = listed
                .split("\n\n")
                .filter(|entry| {
                    ![&handle.path, &verify.tree.path].iter().any(|path| {
                        entry.lines().next()
                            == Some(format!("worktree {}", path.display()).as_str())
                    })
                })
                .collect::<Vec<_>>();
            let copy = seed.temp.path().join("legacy-copy");
            assert!(
                Command::new("/bin/cp")
                    .arg("-pR")
                    .arg(&seed.root)
                    .arg(&copy)
                    .status()
                    .unwrap()
                    .success()
            );
            for account in [true, false] {
                if account {
                    assert_eq!(
                        remove_account_registration(&held, verify.registration(), Some(&proof))
                            .unwrap(),
                        RegistrationRemoval::Removed
                    );
                    assert!(handle.path.is_dir() && held.admin.path.is_dir());
                    assert!(held.common.path.join(&reference).is_file());
                    assert_eq!(
                        remove_account_registration(
                            &held,
                            held.dispatch_registration(&source),
                            Some(&proof)
                        )
                        .unwrap(),
                        RegistrationRemoval::Removed
                    );
                } else {
                    fs::rename(&seed.root, seed.temp.path().join("account-result")).unwrap();
                    fs::rename(&copy, &seed.root).unwrap();
                    seed.git(&[
                        "worktree",
                        "remove",
                        "--force",
                        verify.tree.path.to_str().unwrap(),
                    ]);
                    let legacy = DispatchWorktree {
                        repo: DispatchPath::root(&seed.root).unwrap(),
                        tree: DispatchPath::root(&handle.path).unwrap(),
                        dispatch_id: ID.into(),
                        main_repo_root: seed.root.clone(),
                        path: handle.path.clone(),
                        branch: handle.branch.clone(),
                        base_commit: handle.base_commit.clone(),
                        brief_path: handle.path.join(".mir-dispatch/brief.md"),
                        status_path: handle.path.join(".mir-dispatch/status.json"),
                        result_path: handle.path.join(".mir-dispatch/result.json"),
                        artifact_selection: None,
                        tree_identity: directory_identity(&handle.path).unwrap(),
                        auto_temp_base: None,
                    };
                    cleanup_worktree(&legacy, true).unwrap();
                }
                for path in [
                    &handle.path,
                    &held.admin.path,
                    &verify.tree.path,
                    &verify.admin.path,
                ] {
                    assert!(!path.exists(), "{}", path.display());
                }
                assert_eq!(merge_metadata(&held), refs);
                assert_eq!(snapshot(&sibling), sibling_bytes);
                assert_eq!(fs::read(sibling.join(".git")).unwrap(), sibling_marker);
                let expected_registrations: Vec<_> = registrations
                    .iter()
                    .filter(|(name, _)| {
                        name.starts_with("sibling") || (account && name.starts_with("stale"))
                    })
                    .cloned()
                    .collect();
                assert_eq!(snapshot(&worktrees), expected_registrations);
                assert!(
                    remaining
                        .iter()
                        .any(|entry| entry.contains(sibling.to_str().unwrap()))
                );
                assert!(
                    remaining
                        .iter()
                        .any(|entry| entry.contains(stale.to_str().unwrap()))
                );
                let expected_list = remaining
                    .iter()
                    .copied()
                    .filter(|entry| account || !entry.contains(stale.to_str().unwrap()))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                assert_eq!(
                    seed.git(&["worktree", "list", "--porcelain"]),
                    expected_list
                );
            }
            child_completed();
        }

        #[test]
        fn account_finalize_keeps_locked_or_moved_attempt() {
            let proof = Fixture::new().confirmed_empty_proof();
            for case in [
                "locked",
                "locked-during-scope",
                "branch-moved",
                "branch-moved-late",
                "branch-in-use",
                "common-head",
                "common-head-alias",
                "marker",
                "backlink",
                "commondir",
                "hard-linked-marker",
                "replacement",
                "nested-marker",
                "admin-marker",
                "no-proof",
                "tree-changed",
                "admin-changed",
                "branch-absent",
                "symbolic-branch",
                "common-replaced",
            ] {
                let seed = Seed::new();
                let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
                let held = recheck_account_worktree(&seed.root, &handle).unwrap();
                let reference = format!("refs/heads/{BRANCH}");
                let tree = &held.tree.path;
                let admin = &held.admin.path;
                let archived = seed.temp.path().join("archived");
                let sibling = seed.temp.path().join("sibling");
                let mut expected_ref = handle.base_commit.clone();
                match case {
                    "locked" => {
                        seed.git(&["worktree", "lock", tree.to_str().unwrap()]);
                        write_new(tree.join("nested/.git"), b"foreign checkout");
                    }
                    "branch-moved" | "branch-moved-late" => {
                        expected_ref =
                            seed.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "moved"]);
                        if case == "branch-moved" {
                            seed.git(&["update-ref", &reference, &expected_ref]);
                        }
                    }
                    "branch-in-use" => {
                        seed.git(&[
                            "worktree",
                            "add",
                            "--force",
                            sibling.to_str().unwrap(),
                            BRANCH,
                        ]);
                    }
                    "common-head" => {
                        seed.git(&["symbolic-ref", "HEAD", &reference]);
                        fs::create_dir(admin.with_file_name("empty")).unwrap();
                    }
                    "common-head-alias" => {
                        seed.git(&["symbolic-ref", "refs/heads/alias", &reference]);
                        seed.git(&["symbolic-ref", "HEAD", "refs/heads/alias"]);
                    }
                    "backlink" => fs::write(admin.join("gitdir"), b"/other/.git\n").unwrap(),
                    "commondir" => fs::write(admin.join("commondir"), b"../../..\n").unwrap(),
                    "marker" => {
                        seed.git(&["worktree", "add", "--detach", sibling.to_str().unwrap()]);
                        fs::copy(sibling.join(".git"), tree.join(".git")).unwrap();
                    }
                    "hard-linked-marker" => fs::hard_link(tree.join(".git"), &archived).unwrap(),
                    "replacement" => {
                        fs::rename(tree, &archived).unwrap();
                        fs::create_dir(tree).unwrap();
                        fs::copy(archived.join(".git"), tree.join(".git")).unwrap();
                        write_new(tree.join("keep"), b"replacement");
                    }
                    "nested-marker" => write_new(tree.join("nested/.git"), b"foreign checkout"),
                    "admin-marker" => write_new(admin.join(".git"), b"foreign checkout"),
                    "branch-absent" => {
                        seed.git(&["update-ref", "-d", &reference]);
                    }
                    "symbolic-branch" => {
                        seed.git(&["branch", "keep"]);
                        seed.git(&["symbolic-ref", &reference, "refs/heads/keep"]);
                    }
                    _ => {}
                }
                let before = [tree, admin].map(|path| snapshot(path));
                let marker_before = fs::read(tree.join(".git")).unwrap();
                let change = |path: &Path| {
                    let changed = match case {
                        "tree-changed" => tree,
                        "admin-changed" => admin,
                        _ => return,
                    };
                    if path == changed {
                        write_new(changed.join("late"), b"new arrival");
                    }
                };
                let result = remove_account_registration_with(
                    &held,
                    held.dispatch_registration(&handle.base_commit),
                    (case != "no-proof").then_some(&proof),
                    &RemovalSeams {
                        before_remove_open: Some(&change),
                        before_branch: Some(&|| {
                            assert!(
                                !tree.exists() && !admin.exists(),
                                "branch step started early"
                            );
                            if case == "branch-moved-late" {
                                seed.git(&["update-ref", &reference, &expected_ref]);
                            }
                            if case == "common-replaced" {
                                let common = &held.common.path;
                                fs::rename(common, &archived).unwrap();
                                assert!(
                                    Command::new("/bin/cp")
                                        .arg("-pR")
                                        .arg(&archived)
                                        .arg(common)
                                        .status()
                                        .unwrap()
                                        .success()
                                );
                            }
                        }),
                        after_scope_identity: Some(&|| {
                            if case == "locked-during-scope" && !admin.join("locked").exists() {
                                seed.git(&["worktree", "lock", tree.to_str().unwrap()]);
                            }
                        }),
                        ..RemovalSeams::default()
                    },
                );
                let retained = RegistrationRemoval::Retained;
                match case {
                    "branch-moved" | "branch-moved-late" | "branch-in-use" | "common-head"
                    | "common-head-alias" | "branch-absent" | "symbolic-branch" => {
                        let expected = match case {
                            "branch-moved" | "branch-moved-late" => retained("branch-moved"),
                            "branch-absent" => RegistrationRemoval::Removed,
                            "symbolic-branch" => retained("branch-symbolic"),
                            _ => retained("branch-in-use"),
                        };
                        assert_eq!(result.unwrap(), expected, "{case}");
                        assert!(!tree.exists() && !admin.exists(), "{case}");
                        if case == "common-head" {
                            assert_eq!(
                                fs::read_dir(admin.with_file_name("empty")).unwrap().count(),
                                0
                            );
                        }
                    }
                    "common-replaced" => {
                        assert!(
                            matches!(result, Err(AccountWorktreeFailure::Unsafe(_))),
                            "{result:?}"
                        );
                        assert!(!tree.exists() && !admin.exists());
                        assert_eq!(
                            fs::read(archived.join(&reference)).unwrap(),
                            fs::read(held.common.path.join(&reference)).unwrap()
                        );
                    }
                    "tree-changed" | "admin-changed" => {
                        assert!(
                            matches!(result, Err(AccountWorktreeFailure::Unsafe(_))),
                            "{case}: {result:?}"
                        );
                        assert!(admin.is_dir());
                        assert_eq!(tree.is_dir(), case == "tree-changed");
                    }
                    _ => {
                        match case {
                            "locked" | "locked-during-scope" => {
                                assert_eq!(result.unwrap(), RegistrationRemoval::Retained("locked"))
                            }
                            "no-proof" => assert_eq!(
                                result.unwrap(),
                                RegistrationRemoval::Retained("group-not-confirmed-empty")
                            ),
                            _ => assert!(result.is_err(), "{case}: {result:?}"),
                        }
                        let mut after = [tree, admin].map(|path| snapshot(path));
                        if case == "locked-during-scope" {
                            assert!(admin.join("locked").is_file());
                            after[1].retain(|(name, _)| name != Path::new("locked"));
                        }
                        assert_eq!(after, before, "{case}");
                        assert_eq!(
                            fs::read(tree.join(".git")).unwrap(),
                            marker_before,
                            "{case}"
                        );
                    }
                }
                if case == "branch-absent" {
                    assert!(!held.common.path.join(&reference).exists());
                } else {
                    assert_eq!(seed.git(&["rev-parse", &reference]), expected_ref, "{case}");
                    if case == "symbolic-branch" {
                        assert_eq!(seed.git(&["symbolic-ref", &reference]), "refs/heads/keep");
                        assert_eq!(seed.git(&["rev-parse", "refs/heads/keep"]), expected_ref);
                    }
                }
            }
        }

        #[test]
        fn account_finalize_keeps_symbolic_branch_in_head_chains() {
            let proof = Fixture::new().confirmed_empty_proof();
            for linked in [false, true] {
                let seed = Seed::new();
                let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
                let held = recheck_account_worktree(&seed.root, &handle).unwrap();
                let common = &held.common.path;
                let reference = format!("refs/heads/{BRANCH}");
                let sibling = seed.temp.path().join("sibling");
                seed.git(&["worktree", "add", "--detach", sibling.to_str().unwrap()]);
                let sibling_admin = common.join("worktrees/sibling");
                let head = if linked { &sibling_admin } else { common };
                seed.git(&["branch", "keep"]);
                seed.git(&["symbolic-ref", &reference, "refs/heads/keep"]);
                seed.git(&["symbolic-ref", "refs/heads/alias", &reference]);
                fs::write(head.join("HEAD"), b"ref: refs/heads/alias\n").unwrap();
                let before = merge_metadata(&held);
                let sibling_before = snapshot(&sibling_admin);
                assert_eq!(
                    remove_account_registration(
                        &held,
                        held.dispatch_registration(&handle.base_commit),
                        Some(&proof),
                    )
                    .unwrap(),
                    RegistrationRemoval::Retained("branch-symbolic"),
                    "linked={linked}"
                );
                assert!(!held.tree.path.exists() && !held.admin.path.exists());
                assert_eq!(merge_metadata(&held), before);
                assert_eq!(snapshot(&sibling_admin), sibling_before);
                for admin in [common, &sibling_admin] {
                    assert_eq!(
                        seed.git(&["--git-dir", admin.to_str().unwrap(), "rev-parse", "HEAD"]),
                        handle.base_commit
                    );
                }
            }
        }

        #[test]
        fn account_finalize_keeps_branch_spelling() {
            let proof = Fixture::new().confirmed_empty_proof();
            for case in [
                "loose-spelling",
                "packed-log-spelling",
                "linked-head-spelling",
            ] {
                let seed = Seed::new();
                let case_probe = seed.temp.path().join("case-probe");
                write_new(&case_probe, b"");
                if !case_probe.with_file_name("CASE-PROBE").exists() {
                    eprintln!(
                        "skipping loose-spelling, packed-log-spelling, and linked-head-spelling: fixture volume is case-sensitive"
                    );
                    return;
                }
                let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
                let held = recheck_account_worktree(&seed.root, &handle).unwrap();
                let common = &held.common.path;
                let reference = format!("refs/heads/{BRANCH}");
                let loose = common.join(&reference);
                let log = common.join("logs").join(&reference);
                let rename_case = |path: &Path, name: &str| {
                    let temp = seed.temp.path().join("rename");
                    fs::rename(path, &temp).unwrap();
                    fs::rename(&temp, path.with_file_name(name)).unwrap();
                };
                if case == "loose-spelling" {
                    rename_case(&loose, &ID.to_ascii_uppercase());
                } else if case == "packed-log-spelling" {
                    seed.git(&["pack-refs", "--all", "--prune"]);
                    assert!(!loose.exists());
                    rename_case(log.parent().unwrap(), "Mir-Dispatch");
                } else {
                    let sibling = seed.temp.path().join("sibling");
                    seed.git(&["worktree", "add", "--detach", sibling.to_str().unwrap()]);
                    let alias = format!("refs/heads/{}", BRANCH.to_ascii_uppercase());
                    assert!(common.join(&alias).is_file());
                    fs::write(
                        common.join("worktrees/sibling/HEAD"),
                        format!("ref: {alias}\n"),
                    )
                    .unwrap();
                }
                let before = merge_metadata(&held);
                assert_eq!(
                    remove_account_registration(
                        &held,
                        held.dispatch_registration(&handle.base_commit),
                        Some(&proof),
                    )
                    .unwrap(),
                    RegistrationRemoval::Retained(if case == "linked-head-spelling" {
                        "branch-in-use"
                    } else {
                        "branch-spelling"
                    }),
                    "{case}"
                );
                assert!(!held.tree.path.exists() && !held.admin.path.exists());
                assert_eq!(merge_metadata(&held), before, "{case}");
            }
        }

        #[test]
        fn account_finalize_distinguishes_branch_locks_and_moves() {
            let proof = Fixture::new().confirmed_empty_proof();
            for moved in [false, true] {
                let seed = Seed::new();
                let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
                let held = recheck_account_worktree(&seed.root, &handle).unwrap();
                let reference = format!("refs/heads/{BRANCH}");
                if moved {
                    let oid =
                        seed.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "moved"]);
                    seed.git(&["update-ref", &reference, &oid]);
                }
                let lock = lock_slot(&held.common.path.join(&reference));
                write_new(&lock, b"stale lock");
                let before = merge_metadata(&held);
                let result = remove_account_registration(
                    &held,
                    held.dispatch_registration(&handle.base_commit),
                    Some(&proof),
                );
                if moved {
                    assert_eq!(
                        result.unwrap(),
                        RegistrationRemoval::Retained("branch-moved")
                    );
                } else {
                    assert!(
                        matches!(
                            result,
                            Err(AccountWorktreeFailure::Git("update-ref", Some(1)))
                        ),
                        "{result:?}"
                    );
                }
                assert!(!held.tree.path.exists() && !held.admin.path.exists());
                assert_eq!(merge_metadata(&held), before);
            }
        }

        #[test]
        fn account_finalize_compare_rejects_move_after_branch_read() {
            let proof = Fixture::new().confirmed_empty_proof();
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let reference = format!("refs/heads/{BRANCH}");
            let moved = seed.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "moved"]);
            assert_ne!(moved, handle.base_commit);
            let result = remove_account_registration_with(
                &held,
                held.dispatch_registration(&handle.base_commit),
                Some(&proof),
                &RemovalSeams {
                    after_branch_read: Some(&|| {
                        seed.git(&["update-ref", &reference, &moved]);
                    }),
                    ..RemovalSeams::default()
                },
            );
            assert!(
                matches!(
                    result,
                    Err(AccountWorktreeFailure::Git("update-ref", Some(1)))
                ),
                "{result:?}"
            );
            assert_eq!(seed.git(&["rev-parse", &reference]), moved);
            assert!(!held.tree.path.exists() && !held.admin.path.exists());
        }

        #[test]
        fn account_finalize_deletes_symbolic_ref_after_branch_read() {
            let proof = Fixture::new().confirmed_empty_proof();
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let reference = format!("refs/heads/{BRANCH}");
            let keep = "refs/heads/keep";
            seed.git(&["branch", "--create-reflog", "keep", &handle.base_commit]);
            let log = held.common.path.join("logs").join(keep);
            let log_before = fs::read(&log).unwrap();
            let result = remove_account_registration_with(
                &held,
                held.dispatch_registration(&handle.base_commit),
                Some(&proof),
                &RemovalSeams {
                    after_branch_read: Some(&|| {
                        seed.git(&["symbolic-ref", &reference, keep]);
                    }),
                    ..RemovalSeams::default()
                },
            );
            assert_eq!(result.unwrap(), RegistrationRemoval::Removed);
            assert_eq!(seed.git(&["rev-parse", keep]), handle.base_commit);
            assert_eq!(fs::read(log).unwrap(), log_before);
            assert!(!held.common.path.join(reference).exists());
            assert!(!held.tree.path.exists() && !held.admin.path.exists());
        }

        #[test]
        fn account_finalize_checks_common_head_before_siblings() {
            let proof = Fixture::new().confirmed_empty_proof();
            for (common_uses, bad_head) in [(false, false), (true, true), (false, true)] {
                let seed = Seed::new();
                let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
                let held = recheck_account_worktree(&seed.root, &handle).unwrap();
                let reference = format!("refs/heads/{BRANCH}");
                let stale = held.admin.path.with_file_name("stale");
                fs::create_dir(&stale).unwrap();
                if bad_head {
                    fs::create_dir(stale.join("HEAD")).unwrap();
                }
                if common_uses {
                    seed.git(&["symbolic-ref", "HEAD", &reference]);
                }
                let before = snapshot(&stale);
                let result = remove_account_registration(
                    &held,
                    held.dispatch_registration(&handle.base_commit),
                    Some(&proof),
                );
                if common_uses {
                    assert_eq!(
                        result.unwrap(),
                        RegistrationRemoval::Retained("branch-in-use")
                    );
                } else if bad_head {
                    assert!(
                        matches!(result, Err(AccountWorktreeFailure::Unsafe(_))),
                        "{result:?}"
                    );
                } else {
                    assert_eq!(result.unwrap(), RegistrationRemoval::Removed);
                }
                assert!(!held.tree.path.exists() && !held.admin.path.exists());
                assert_eq!(
                    held.common.path.join(&reference).exists(),
                    common_uses || bad_head
                );
                assert!(stale.is_dir());
                assert_eq!(snapshot(&stale), before);
            }
        }

        #[test]
        fn account_finalize_refuses_symlink_head_in_stale_admin() {
            let proof = Fixture::new().confirmed_empty_proof();
            for common_uses in [false, true] {
                let seed = Seed::new();
                let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
                let held = recheck_account_worktree(&seed.root, &handle).unwrap();
                let reference = format!("refs/heads/{BRANCH}");
                let stale = held.admin.path.with_file_name("stale");
                let stale_head = stale.join("HEAD");
                if common_uses {
                    seed.git(&["symbolic-ref", "HEAD", &reference]);
                }
                fs::create_dir(&stale).unwrap();
                symlink(held.common.path.join("HEAD"), &stale_head).unwrap();
                let before = snapshot(&stale);
                let result = remove_account_registration(
                    &held,
                    held.dispatch_registration(&handle.base_commit),
                    Some(&proof),
                );
                assert!(
                    matches!(&result, Err(AccountWorktreeFailure::Unsafe(path)) if *path == stale_head),
                    "common_uses={common_uses}: {result:?}"
                );
                assert!(!held.tree.path.exists() && !held.admin.path.exists());
                assert_eq!(seed.git(&["rev-parse", &reference]), handle.base_commit);
                assert_eq!(snapshot(&stale), before);
            }
        }

        #[test]
        fn account_finalize_deletes_only_candidate_packed_ref() {
            let proof = Fixture::new().confirmed_empty_proof();
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let common = &held.common.path;
            let reference = format!("refs/heads/{BRANCH}");
            seed.git(&["branch", "keep"]);
            seed.git(&["pack-refs", "--all", "--prune"]);
            let packed = common.join("packed-refs");
            let log = common.join("logs/refs/heads/keep");
            let log_before = fs::read(&log).unwrap();
            let packed_before = fs::read_to_string(&packed).unwrap();
            assert!(packed_before.contains(&reference));
            assert!(packed_before.contains("refs/heads/keep"));
            assert!(!common.join(&reference).exists());
            assert!(!common.join("refs/heads/keep").exists());
            let refs = || seed.git(&["for-each-ref", "--format=%(objectname) %(refname)"]);
            let refs_before = refs();
            assert_eq!(
                remove_account_registration(
                    &held,
                    held.dispatch_registration(&handle.base_commit),
                    Some(&proof),
                )
                .unwrap(),
                RegistrationRemoval::Removed
            );
            assert!(!held.tree.path.exists() && !held.admin.path.exists());
            assert!(!fs::read_to_string(packed).unwrap().contains(&reference));
            assert!(!common.join("refs/heads/keep").exists());
            assert_eq!(
                refs().lines().collect::<Vec<_>>(),
                refs_before
                    .lines()
                    .filter(|line| !line.ends_with(&reference))
                    .collect::<Vec<_>>()
            );
            assert_eq!(fs::read(log).unwrap(), log_before);
            assert_eq!(
                seed.git(&["rev-parse", "refs/heads/keep"]),
                handle.base_commit
            );
        }

        #[test]
        fn account_finalize_rejects_markers_before_stat() {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let marker = RemovalIdentity::read(&held.tree.child(".git").unwrap()).unwrap();
            for (dir, name, admitted) in [
                (&held.scratch, ".git", None),
                (&held.tree, ".git", None),
                (&held.tree, "nested/.GiT", Some(&marker)),
                (&held.admin, ".git", None),
            ] {
                let forbidden = dir.path.join(name);
                let before = fs::read(&forbidden).ok();
                if before.is_none() {
                    fs::create_dir_all(forbidden.parent().unwrap()).unwrap();
                    write_new(&forbidden, b"foreign checkout");
                }
                let result = scope_admitted_directory(
                    dir,
                    &held.fence,
                    RemovalLimits::ACCOUNT,
                    admitted,
                    &RemovalSeams {
                        before_scope_stat: Some(&|path| {
                            if path == forbidden {
                                fs::remove_file(path).unwrap();
                            }
                        }),
                        ..RemovalSeams::default()
                    },
                );
                assert!(
                    matches!(result, Err(AccountWorktreeFailure::Unsafe(path)) if path == forbidden)
                );
                assert_eq!(
                    fs::read(&forbidden).unwrap(),
                    before.as_deref().unwrap_or(b"foreign checkout")
                );
            }
        }

        #[test]
        fn account_finalize_requires_marker_in_tree_scope() {
            let proof = Fixture::new().confirmed_empty_proof();
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let tree = &held.tree.path;
            let admin = &held.admin.path;
            let marker = tree.join(".git");
            let archived = seed.temp.path().join("marker");
            let marker_before = fs::read(&marker).unwrap();
            let before = [tree, admin, &held.common.path].map(|path| snapshot(path));
            let result = remove_account_registration_with(
                &held,
                held.dispatch_registration(&handle.base_commit),
                Some(&proof),
                &RemovalSeams {
                    after_scope_identity: Some(&|| {
                        if marker.exists() {
                            fs::rename(&marker, &archived).unwrap();
                        } else {
                            fs::rename(&archived, &marker).unwrap();
                        }
                    }),
                    before_remove_open: Some(&|path| {
                        if path == tree {
                            fs::rename(&marker, &archived).unwrap();
                        }
                    }),
                    ..RemovalSeams::default()
                },
            );
            assert!(
                matches!(result, Err(AccountWorktreeFailure::Unsafe(_))),
                "{result:?}"
            );
            assert!(tree.is_dir() && admin.is_dir());
            assert!(!marker.exists() && archived.is_file());
            fs::rename(&archived, &marker).unwrap();
            assert_eq!(fs::read(&marker).unwrap(), marker_before);
            assert_eq!(
                [tree, admin, &held.common.path].map(|path| snapshot(path)),
                before
            );
        }

        #[test]
        fn account_finalize_rejects_admin_outside_worktrees() {
            let proof = Fixture::new().confirmed_empty_proof();
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let other = held.common.path.join("other");
            let path = other.join("fabricated");
            fs::create_dir_all(&path).unwrap();
            let admin = held.fence.at(&path).unwrap();
            let tree = &held.tree;
            let marker = tree.path.join(".git");
            fs::write(&marker, format!("gitdir: {}\n", path.display())).unwrap();
            write_new(path.join("gitdir"), format!("{}\n", marker.display()));
            write_new(path.join("commondir"), b"../..\n");
            check_registration(tree, &admin).unwrap();
            let paths = [&tree.path, &held.common.path];
            let before = paths.map(|path| snapshot(path));
            let result = remove_account_registration(
                &held,
                AccountRegistration {
                    tree,
                    admin: &admin,
                    ..held.dispatch_registration(&handle.base_commit)
                },
                Some(&proof),
            );
            assert!(
                matches!(result, Err(AccountWorktreeFailure::Unsafe(rejected)) if rejected == path)
            );
            assert!(tree.path.is_dir() && path.is_dir());
            assert_eq!(paths.map(|path| snapshot(path)), before);
        }

        #[test]
        fn account_finalize_rechecks_marker_bytes_after_scoping() {
            let proof = Fixture::new().confirmed_empty_proof();
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let tree = &held.tree.path;
            let admin = &held.admin.path;
            let marker = tree.join(".git");
            let changed_bytes = b"gitdir: /other\n";
            let tree_before = snapshot(tree);
            let common_before = snapshot(&held.common.path);
            let tree_scoped = std::cell::Cell::new(false);
            let result = remove_account_registration_with(
                &held,
                held.dispatch_registration(&handle.base_commit),
                Some(&proof),
                &RemovalSeams {
                    after_scope_identity: Some(&|| {
                        if tree_scoped.replace(true) {
                            fs::write(&marker, changed_bytes).unwrap();
                        }
                    }),
                    ..RemovalSeams::default()
                },
            );
            assert!(
                matches!(result, Err(AccountWorktreeFailure::Unsafe(_))),
                "{result:?}"
            );
            assert!(tree.is_dir() && admin.is_dir());
            assert_eq!(fs::read(&marker).unwrap(), changed_bytes);
            assert_eq!(snapshot(tree), tree_before);
            assert_eq!(snapshot(&held.common.path), common_before);
        }

        #[test]
        fn account_finalize_rechecks_marker_identity_before_unlink() {
            let proof = Fixture::new().confirmed_empty_proof();
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let tree = &held.tree.path;
            let admin = &held.admin.path;
            let early = tree.join("+early");
            write_new(&early, b"keep");
            let marker = tree.join(".git");
            let archived = seed.temp.path().join("marker");
            let marker_before = fs::read(&marker).unwrap();
            let before = [tree, admin].map(|path| snapshot(path));
            let tree_scoped = std::cell::Cell::new(false);
            let result = remove_account_registration_with(
                &held,
                held.dispatch_registration(&handle.base_commit),
                Some(&proof),
                &RemovalSeams {
                    after_scope_identity: Some(&|| {
                        if tree_scoped.replace(true) {
                            fs::rename(&marker, &archived).unwrap();
                            fs::copy(&archived, &marker).unwrap();
                        }
                    }),
                    ..RemovalSeams::default()
                },
            );
            assert!(
                matches!(&result, Err(AccountWorktreeFailure::Unsafe(path)) if *path == marker),
                "{result:?}"
            );
            assert_eq!(
                fs::read(&early).expect("+early was removed before refusal"),
                b"keep"
            );
            assert_eq!(fs::read(&marker).unwrap(), marker_before);
            assert_ne!(
                fs::metadata(&marker).unwrap().ino(),
                fs::metadata(&archived).unwrap().ino()
            );
            assert_eq!([tree, admin].map(|path| snapshot(path)), before);
            assert_eq!(seed.git(&["rev-parse", BRANCH]), handle.base_commit);
        }

        #[test]
        fn account_finalize_removes_only_owned_scratch() {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let scratch = &handle.scratch;
            let parent = scratch.parent().unwrap();
            let sibling_handle = create_account_dispatch_worktree(
                &seed.root,
                "fedcba9876543210fedcba9876543210",
                BRIEF,
            )
            .unwrap();
            let sibling = &sibling_handle.scratch;
            write_new(sibling.join("keep"), b"sibling");
            let sibling_held = recheck_account_worktree(&seed.root, &sibling_handle).unwrap();
            let sibling_scope = check_account_removal_scope(
                &sibling_held,
                &sibling_held.scratch,
                RemovalLimits::ACCOUNT,
            )
            .unwrap();
            let proof = Fixture::new().confirmed_empty_proof();
            assert_eq!(
                remove_account_scratch(&held, sibling_scope, Some(&proof)).unwrap(),
                ScratchRemoval::Retained("scratch-changed")
            );
            let outside = seed.temp.path().join("outside");
            fs::create_dir(&outside).unwrap();
            write_new(outside.join("keep"), b"outside directory");
            let outside_file = seed.temp.path().join("outside-file");
            write_new(&outside_file, b"outside file");
            let nested = scratch.join("nested/deeper");
            fs::create_dir_all(&nested).unwrap();
            let owned_file = nested.join("file with spaces");
            write_new(&owned_file, b"owned");
            let outside_hard_link = seed.temp.path().join("hard-link");
            fs::hard_link(&owned_file, &outside_hard_link).unwrap();
            symlink(&outside, nested.join("directory-link")).unwrap();
            symlink(&outside_file, scratch.join("file-link")).unwrap();
            let scope =
                check_account_removal_scope(&held, &held.scratch, RemovalLimits::ACCOUNT).unwrap();
            assert_eq!(
                remove_account_scratch(&held, scope, Some(&proof)).unwrap(),
                ScratchRemoval::Removed
            );
            assert!(!scratch.exists());
            assert!(parent.is_dir());
            assert_eq!(fs::read(sibling.join("keep")).unwrap(), b"sibling");
            assert_eq!(
                fs::read(outside.join("keep")).unwrap(),
                b"outside directory"
            );
            assert_eq!(fs::read(outside_file).unwrap(), b"outside file");
            assert_eq!(fs::read(outside_hard_link).unwrap(), b"owned");
        }

        #[test]
        fn account_finalize_refuses_stale_scope_before_open() {
            let seed = Seed::new();
            let replacement = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let scratch = &handle.scratch;
            write_new(scratch.join("keep"), b"first attempt");
            let first = snapshot(scratch);
            let scope_for_first = || {
                check_account_removal_scope(&held, &held.scratch, RemovalLimits::ACCOUNT).unwrap()
            };
            let scope = scope_for_first();
            let scope_with_matching_parent = scope_for_first();
            let proof = Fixture::new().confirmed_empty_proof();
            let assert_retained = |held, scope| {
                let opened = std::cell::Cell::new(false);
                let result = remove_account_scratch_with(
                    held,
                    scope,
                    Some(&proof),
                    &RemovalSeams {
                        before_remove_open: Some(&|_| opened.set(true)),
                        ..RemovalSeams::default()
                    },
                );
                assert_eq!(result.unwrap(), ScratchRemoval::Retained("scratch-changed"));
                assert!(!opened.get(), "stale scope reached the directory open");
            };

            let old_checkout = seed.root.with_file_name("old-checkout");
            fs::rename(&seed.root, &old_checkout).unwrap();
            fs::rename(&replacement.root, &seed.root).unwrap();
            let replacement = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            assert_eq!(&replacement.scratch, scratch);
            write_new(scratch.join("keep"), b"second attempt");
            let second = snapshot(scratch);
            let held = recheck_account_worktree(&seed.root, &replacement).unwrap();
            assert_retained(&held, scope);
            let old_scratch = old_checkout.join(scratch.strip_prefix(&seed.root).unwrap());
            assert_eq!(snapshot(&old_scratch), first);
            assert_eq!(snapshot(scratch), second);

            // Put the second scratch under the first scope's saved parent.
            let parent = scratch.parent().unwrap();
            let second_parent = parent.with_file_name("second-scratch-parent");
            let name = scratch.file_name().unwrap();
            fs::rename(parent, &second_parent).unwrap();
            fs::rename(old_scratch.parent().unwrap(), parent).unwrap();
            let aside = scratch.with_file_name("aside");
            fs::rename(scratch, &aside).unwrap();
            fs::rename(second_parent.join(name), scratch).unwrap();
            let rechecked = recheck_account_worktree(&seed.root, &replacement).unwrap();
            assert_retained(&rechecked, scope_with_matching_parent);
            assert_eq!(snapshot(&aside), first);
            assert_eq!(snapshot(scratch), second);

            // Replace just the parent so the saved scratch identity still matches.
            let scope =
                check_account_removal_scope(&rechecked, &rechecked.scratch, RemovalLimits::ACCOUNT)
                    .unwrap();
            let old_parent = parent.with_file_name("old-scratch-parent");
            fs::rename(parent, &old_parent).unwrap();
            fs::create_dir(parent).unwrap();
            fs::rename(old_parent.join(name), scratch).unwrap();
            let rechecked = recheck_account_worktree(&seed.root, &replacement).unwrap();
            assert_retained(&rechecked, scope);
            assert_eq!(snapshot(scratch), second);
        }

        #[test]
        fn account_finalize_refuses_new_root_entry_before_unlink() {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let scratch = &handle.scratch;
            write_new(scratch.join("keep"), b"original");
            let proof = Fixture::new().confirmed_empty_proof();
            let scope =
                check_account_removal_scope(&held, &held.scratch, RemovalLimits::ACCOUNT).unwrap();
            write_new(scratch.join("new"), b"added after scope");
            let before = snapshot(scratch);
            let result = remove_account_scratch_with(
                &held,
                scope,
                Some(&proof),
                &RemovalSeams {
                    before_unlink: Some(&|path| panic!("unexpected unlink of {path:?}")),
                    ..RemovalSeams::default()
                },
            );
            assert_eq!(result.unwrap(), ScratchRemoval::Retained("scratch-changed"));
            assert_eq!(snapshot(scratch), before);

            // A recorded name already gone: refused before the earlier-sorted sibling is unlinked.
            fs::remove_file(scratch.join("new")).unwrap();
            write_new(scratch.join("z-missing"), b"recorded then removed");
            let scope =
                check_account_removal_scope(&held, &held.scratch, RemovalLimits::ACCOUNT).unwrap();
            fs::remove_file(scratch.join("z-missing")).unwrap();
            let before = snapshot(scratch);
            let result = remove_account_scratch_with(
                &held,
                scope,
                Some(&proof),
                &RemovalSeams {
                    before_unlink: Some(&|path| panic!("unexpected unlink of {path:?}")),
                    ..RemovalSeams::default()
                },
            );
            assert_eq!(result.unwrap(), ScratchRemoval::Retained("scratch-changed"));
            assert_eq!(snapshot(scratch), before);
        }

        #[test]
        fn account_finalize_preserves_mounted_or_replaced_scratch() {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let scratch = &handle.scratch;
            let nested = scratch.join("nested");
            fs::create_dir(&nested).unwrap();
            let file = nested.join("keep");
            write_new(&file, b"original");
            let original = snapshot(scratch);
            let refused = |result, expected: &Path| {
                assert!(
                    matches!(result, Err(AccountWorktreeFailure::Unsafe(path))
                    if path == expected),
                    "expected refusal at {expected:?}"
                );
            };
            refused(
                check_account_removal_scope_with(
                    &held,
                    &held.scratch,
                    RemovalLimits::ACCOUNT,
                    &RemovalSeams {
                        foreign_device: Some(&nested),
                        ..RemovalSeams::default()
                    },
                ),
                &nested,
            );
            refused(
                check_account_removal_scope_with(
                    &held,
                    &held.scratch,
                    RemovalLimits::ACCOUNT,
                    &RemovalSeams {
                        foreign_owner: Some(scratch),
                        ..RemovalSeams::default()
                    },
                ),
                scratch,
            );
            let scope = |limits| check_account_removal_scope(&held, &held.scratch, limits);
            let change_owner = |uid: u32| {
                Command::new("/usr/sbin/chown")
                    .arg(uid.to_string())
                    .arg(&file)
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            };
            if change_owner(held.fence.owner ^ 1) {
                refused(scope(RemovalLimits::ACCOUNT), &file);
                assert!(change_owner(held.fence.owner));
            } else {
                refused(
                    check_account_removal_scope_with(
                        &held,
                        &held.scratch,
                        RemovalLimits::ACCOUNT,
                        &RemovalSeams {
                            foreign_owner: Some(&file),
                            ..RemovalSeams::default()
                        },
                    ),
                    &file,
                );
            }
            for limits in [
                RemovalLimits {
                    depth: 1,
                    ..RemovalLimits::ACCOUNT
                },
                RemovalLimits {
                    entries: 1,
                    ..RemovalLimits::ACCOUNT
                },
            ] {
                assert!(matches!(
                    scope(limits),
                    Err(AccountWorktreeFailure::Unsafe(_))
                ));
            }
            let git = nested.join(".git");
            fs::create_dir(&git).unwrap();
            write_new(git.join("keep"), b"nested Git");
            refused(scope(RemovalLimits::ACCOUNT), &git);
            assert_eq!(fs::read(git.join("keep")).unwrap(), b"nested Git");
            fs::remove_file(git.join("keep")).unwrap();
            fs::remove_dir(&git).unwrap();
            let fifo = nested.join("fifo");
            assert!(
                Command::new("/usr/bin/mkfifo")
                    .arg(&fifo)
                    .status()
                    .unwrap()
                    .success()
            );
            refused(scope(RemovalLimits::ACCOUNT), &fifo);
            assert!(fs::symlink_metadata(&fifo).unwrap().file_type().is_fifo());
            fs::remove_file(&fifo).unwrap();
            assert_eq!(snapshot(scratch), original);

            let aside = scratch.with_file_name("aside");
            let replace = || {
                fs::rename(scratch, &aside).unwrap();
                fs::create_dir(scratch).unwrap();
                write_new(scratch.join("replacement"), b"replacement");
            };
            replace();
            let other = held.fence.at(scratch).unwrap();
            refused(
                check_account_removal_scope(&held, &other, RemovalLimits::ACCOUNT),
                scratch,
            );
            assert_eq!(snapshot(&aside), original);
            fs::remove_file(scratch.join("replacement")).unwrap();
            fs::remove_dir(scratch).unwrap();
            fs::rename(&aside, scratch).unwrap();

            refused(
                check_account_removal_scope_with(
                    &held,
                    &held.scratch,
                    RemovalLimits::ACCOUNT,
                    &RemovalSeams {
                        after_scope_identity: Some(&replace),
                        ..RemovalSeams::default()
                    },
                ),
                scratch,
            );
            assert_eq!(snapshot(&aside), original);
            assert_eq!(
                fs::read(scratch.join("replacement")).unwrap(),
                b"replacement"
            );
        }

        #[test]
        fn account_finalize_retains_scratch_with_live_writer() {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let scratch = &handle.scratch;
            write_new(scratch.join("keep"), b"original");
            let scope = || {
                check_account_removal_scope(&held, &held.scratch, RemovalLimits::ACCOUNT).unwrap()
            };
            let before = snapshot(scratch);
            let admitted = scope();
            let mut child = Command::new("/bin/sh")
                .args(["-c", "read line && printf '%s' \"$line\" > writer"])
                .current_dir(scratch)
                .stdin(Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap();
            let wait = executor_verifier::ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.with(|present| {
                present.set(true);
                let result = executor_verifier::poll_account_group_empty(&mut child, "verifier");
                present.set(false);
                result
            });
            let retained = remove_account_scratch(&held, admitted, None);
            let after = scratch.is_dir().then(|| snapshot(scratch));
            let live = crate::executor_process_unix::process_alive(-(child.id() as libc::pid_t));
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"still able to write\n")
                .unwrap();
            assert!(child.wait().unwrap().success());
            // Check the poll's return type even when this invocation returns an error.
            assert!(
                (&wait as &dyn std::any::Any)
                    .is::<std::result::Result<std::process::ExitStatus, executor_verifier::Error>>(
                    )
            );
            assert!(
                wait.unwrap_err()
                    .to_string()
                    .contains("not confirmed empty")
            );
            assert!(live.unwrap());
            assert_eq!(
                retained.unwrap(),
                ScratchRemoval::Retained("group-not-confirmed-empty")
            );
            assert_eq!(after, Some(before));
            assert_eq!(
                fs::read(scratch.join("writer")).unwrap(),
                b"still able to write"
            );

            let proof = Fixture::new().confirmed_empty_proof();
            let changed = ScratchRemoval::Retained("scratch-changed");
            let first = scratch.join("00-first");
            let nested = scratch.join("01-nested");
            fs::create_dir(&nested).unwrap();
            write_new(nested.join("keep"), b"nested keep");
            let remove = |before_unlink: &dyn Fn(&Path)| {
                remove_account_scratch_with(
                    &held,
                    scope(),
                    Some(&proof),
                    &RemovalSeams {
                        before_unlink: Some(before_unlink),
                        ..RemovalSeams::default()
                    },
                )
                .unwrap()
            };
            write_new(&first, b"first");
            assert_eq!(
                remove(&|path| {
                    if path == first {
                        write_new(nested.join("new"), b"new arrival");
                    }
                }),
                changed
            );
            assert!(!first.exists());
            assert_eq!(fs::read(nested.join("new")).unwrap(), b"new arrival");
            assert_eq!(fs::read(nested.join("keep")).unwrap(), b"nested keep");
            assert_eq!(fs::read(scratch.join("keep")).unwrap(), b"original");

            let moved = seed.temp.path().join("moved");
            write_new(&first, b"first");
            let before = snapshot(&nested);
            assert_eq!(
                remove(&|path| {
                    if path == first {
                        fs::rename(&nested, &moved).unwrap();
                        fs::create_dir(&nested).unwrap();
                        for name in ["new", "keep"] {
                            fs::rename(moved.join(name), nested.join(name)).unwrap();
                        }
                    }
                }),
                changed
            );
            assert_eq!(snapshot(&nested), before);

            let keep = nested.join("keep");
            assert_eq!(
                remove(&|path| {
                    if path == keep {
                        fs::rename(&keep, moved.join("original")).unwrap();
                        write_new(&keep, b"replacement");
                    }
                }),
                changed
            );
            assert_eq!(fs::read(&keep).unwrap(), b"replacement");
            assert_eq!(fs::read(moved.join("original")).unwrap(), b"nested keep");
            assert_eq!(fs::read(nested.join("new")).unwrap(), b"new arrival");

            assert_eq!(
                remove(&|path| {
                    if path == nested {
                        write_new(nested.join("late"), b"late arrival");
                    }
                }),
                changed
            );
            assert_eq!(fs::read(nested.join("late")).unwrap(), b"late arrival");
            assert_eq!(fs::read(scratch.join("keep")).unwrap(), b"original");

            let old_parent = seed.temp.path().join("old-parent");
            assert_eq!(
                remove(&|path| {
                    if path == nested.join("late") {
                        fs::rename(&nested, &old_parent).unwrap();
                        fs::create_dir(&nested).unwrap();
                    }
                }),
                changed
            );
            assert_eq!(fs::read(old_parent.join("late")).unwrap(), b"late arrival");
            assert_eq!(fs::read(scratch.join("keep")).unwrap(), b"original");

            let old_root = seed.temp.path().join("old-root");
            assert_eq!(
                remove(&|path| {
                    if path == scratch {
                        fs::rename(scratch, &old_root).unwrap();
                        fs::create_dir(scratch).unwrap();
                    }
                }),
                changed
            );
            assert!(scratch.is_dir());
            assert!(old_root.is_dir());
        }

        fn rollback_seed() -> (Seed, CheckedWorktree, String, [String; 5]) {
            let seed = Seed::new();
            let root = &seed.root;
            write_new(root.join(".gitattributes"), b"tracked text eol=crlf\n");
            fs::write(root.join("tracked"), b"original lines\n").unwrap();
            write_new(root.join(".gitignore"), b"/new/deep/[a]dded\n");
            write_new(root.join("stage-elsewhere"), b"staged base");
            write_new(root.join("dirty-elsewhere"), b"dirty base");
            fs::create_dir(root.join("gone")).unwrap();
            write_new(root.join("gone/only"), b"deleted file");
            fs::create_dir(root.join("tasks")).unwrap();
            write_new(root.join("tasks/plan.md"), b"original plan");
            seed.git(&["add", "-A"]);
            seed.git(&["commit", "-qm", "rollback base"]);
            fs::write(root.join("tracked"), b"original lines\r\n").unwrap();
            seed.git(&["add", "tracked"]);
            seed.git(&["diff", "--cached", "--quiet"]);
            fs::write(root.join("stage-elsewhere"), b"staged change").unwrap();
            seed.git(&["add", "stage-elsewhere"]);
            fs::write(root.join("dirty-elsewhere"), b"unstaged change").unwrap();

            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let tree = &handle.path;
            fs::write(tree.join("tracked"), b"new lines\r\n").unwrap();
            fs::create_dir_all(tree.join("new/deep")).unwrap();
            write_new(tree.join("new/deep/added"), b"new file");
            fs::remove_file(tree.join("gone/only")).unwrap();
            fs::set_permissions(tree.join("nested/text"), fs::Permissions::from_mode(0o755))
                .unwrap();
            fs::write(tree.join("tasks/plan.md"), b"denied change").unwrap();
            seed.git_text(Some(tree), &["add", "-A"]);
            seed.git_text(Some(tree), &["add", "-f", "new/deep/added"]);
            seed.git_text(Some(tree), &["commit", "-qm", "rollback source"]);
            let source = seed.git_text(Some(tree), &["rev-parse", "HEAD"]);
            let paths = [
                "tracked",
                "new/deep/added",
                "gone/only",
                "nested/text",
                "tasks/plan.md",
            ];
            (seed, handle, source, paths.map(str::to_owned))
        }

        fn rollback_files(root: &Path) -> Vec<(PathBuf, Vec<u8>, u32)> {
            snapshot(root)
                .into_iter()
                .filter(|(path, _)| !path.starts_with(".mir"))
                .map(|(path, bytes)| {
                    let mode = fs::symlink_metadata(root.join(&path)).unwrap().mode();
                    (path, bytes, mode & 0o111)
                })
                .collect()
        }

        #[test]
        fn account_finalize_rolls_back_partial_apply() {
            let (seed, handle, source, paths) = rollback_seed();
            let root = &seed.root;
            let base = &handle.base_commit;
            let copy = seed.temp.path().join("legacy-rollback");
            assert!(
                Command::new("/bin/cp")
                    .arg("-pR")
                    .arg(root)
                    .arg(&copy)
                    .status()
                    .unwrap()
                    .success()
            );
            let legacy = create_dispatch_worktree(
                &copy,
                "legacy-rollback",
                base,
                "",
                Some(&seed.temp.path().join("trees")),
            )
            .unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let plan = prepare_account_merge(&held, root, base, &source, &paths, false)
                .unwrap()
                .unwrap();
            let hooks = held.common.path.join("hooks");
            fs::create_dir(&hooks).unwrap();
            let hook = seed.script("rollback-hook", ": > \"$0.ran\"\n");
            for name in [
                "post-checkout",
                "post-index-change",
                "reference-transaction",
            ] {
                fs::copy(&hook, hooks.join(name)).unwrap();
            }
            seed.git(&["config", "core.splitIndex", "true"]);
            let before = merge_metadata(&held);
            let index_state = |repo: &DispatchPath| {
                (
                    git_text(repo, &["ls-files", "-s", "-z"]).unwrap(),
                    git_text(repo, &["diff", "--cached", "--binary"]).unwrap(),
                )
            };
            let before_index = index_state(&DispatchPath::root(root).unwrap());
            let before_files = rollback_files(root);
            let error = apply_account_merge_with(
                &held,
                root,
                base,
                &source,
                &plan,
                Some(&mut |phase, path| {
                    if (phase, path) == (MergePhase::AfterGit, paths[2].as_str()) {
                        return Err(AccountWorktreeFailure::Compatibility("partial apply"));
                    }
                    Ok(())
                }),
            )
            .unwrap_err();
            assert_eq!(error.applied, paths[..3]);
            assert_eq!(fs::read(root.join(&paths[0])).unwrap(), b"new lines\r\n");
            assert!(root.join(&paths[1]).is_file());
            assert!(!root.join(&paths[2]).exists());
            assert!(
                rollback_account_merge(&held, root, base, &source, &plan, &error.applied)
                    .is_empty()
            );

            assert_eq!(
                merge_result(&legacy, Some(&source), Some(&paths[..3]), false)
                    .unwrap()
                    .merged_files,
                paths[..3]
            );
            let tracked = [
                paths[0].clone(),
                paths[2].clone(),
                paths[3].clone(),
                paths[4].clone(),
            ]
            .into();
            assert!(
                crate::executor_finalize::rollback(&legacy, &paths, &tracked, &mut |_, _| Ok(()))
                    .is_empty()
            );
            assert_eq!(
                index_state(&DispatchPath::root(root).unwrap()),
                before_index
            );
            assert_eq!(index_state(legacy.repo()), before_index);
            assert_eq!(rollback_files(root), before_files);
            // Legacy's file-scoped clean may leave the two empty directories.
            let mut legacy_files = rollback_files(&copy);
            legacy_files.retain(|(path, bytes, _)| {
                !(bytes == b"d" && (path == Path::new("new") || path == Path::new("new/deep")))
            });
            assert_eq!(legacy_files, before_files);
            assert!(!root.join("new").exists());
            assert_eq!(merge_metadata(&held), before);
            check_merge_index(&held.invoking.0, base, true).unwrap();

            // Exercise the mode-only entry too, including a partial state with the HEAD index.
            // This time the top-level directory is present before planning.
            fs::create_dir(root.join("new")).unwrap();
            let plan = prepare_account_merge(&held, root, base, &source, &paths, false)
                .unwrap()
                .unwrap();
            let before_files = rollback_files(root);
            let error = apply_account_merge_with(
                &held,
                root,
                base,
                &source,
                &plan,
                Some(&mut |phase, path| {
                    if (phase, path) == (MergePhase::AfterGit, paths[3].as_str()) {
                        seed.git(&["-c", "core.splitIndex=false", "reset", "-q", "--", path]);
                        seed.git(&["config", "core.filemode", "false"]);
                        // Record matching stat data so Git cannot detect the mode via a stale slot.
                        seed.git(&["-c", "core.splitIndex=false", "add", "--", path]);
                        assert!(
                            seed.git(&["ls-files", "-s", "--", path])
                                .starts_with("100644 ")
                        );
                        return Err(AccountWorktreeFailure::Compatibility("mode index at HEAD"));
                    }
                    Ok(())
                }),
            )
            .unwrap_err();
            assert_eq!(error.applied, paths[..4]);
            assert_eq!(
                fs::metadata(root.join(&paths[3])).unwrap().mode() & 0o111,
                0o111
            );
            assert!(
                rollback_account_merge(&held, root, base, &source, &plan, &error.applied)
                    .is_empty()
            );
            assert_eq!(rollback_files(root), before_files);
            assert_eq!(seed.git(&["config", "core.filemode"]), "false");
            assert!(root.join("new").is_dir());
            assert!(!root.join("new/deep").exists());
        }

        #[test]
        fn account_finalize_rollback_leaves_unowned_state() {
            for fault in [
                "foreign",
                "owner",
                "index",
                "symlink",
                "hardlink",
                "alias",
                "ignored",
                "noop",
                "command-failures",
                "head",
                "root",
                "index-lock",
                "split-index",
                "split-link",
                "index-link",
                "empty-dir",
                "empty-dir-status-error",
                "stale-stat",
            ] {
                let (seed, handle, source, paths) = rollback_seed();
                let root = &seed.root;
                if fault == "alias" && !root.join("TRACKED").exists() {
                    continue;
                }
                let base = &handle.base_commit;
                let held = recheck_account_worktree(root, &handle).unwrap();
                let _lock = lock_account_finalize(&held, Duration::ZERO)
                    .unwrap()
                    .unwrap();
                let plan = prepare_account_merge(&held, root, base, &source, &paths, false)
                    .unwrap()
                    .unwrap();
                let error = apply_account_merge_with(
                    &held,
                    root,
                    base,
                    &source,
                    &plan,
                    Some(&mut |phase, path| {
                        if (phase, path) == (MergePhase::BeforeEntry, paths[2].as_str()) {
                            return Err(AccountWorktreeFailure::Compatibility("before spawn"));
                        }
                        Ok(())
                    }),
                )
                .unwrap_err();
                assert_eq!(error.applied, paths[..2]);
                let tracked = root.join(&paths[0]);
                let added = root.join(&paths[1]);
                let owner = added.with_file_name("owner");
                let later = root.join(&paths[2]);
                let canary = seed.temp.path().join("canary");
                let inode = |path: &Path| fs::symlink_metadata(path).unwrap().ino();
                let index = held.invoking.0.join("index");
                let index_lock = lock_slot(&index);
                let mut rollback_root = root.as_path();
                let mut applied = error.applied;
                let unsafe_item = |path: &Path| format!("unsafe:{}", path.display());
                let expected = match fault {
                    "foreign" => {
                        fs::write(&tracked, b"foreign tracked").unwrap();
                        fs::write(&added, b"foreign added").unwrap();
                        vec![
                            "residue:new/deep/added",
                            "residue:tracked",
                            "residue:new/deep",
                            "residue:new",
                            "target-residue",
                        ]
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                    }
                    "owner" => {
                        write_new(&owner, b"foreign sibling");
                        vec!["residue:new/deep".into(), "residue:new".into()]
                    }
                    "index" => {
                        seed.git(&["update-index", "--chmod=+x", "--", &paths[0]]);
                        vec!["residue:tracked".into(), "target-residue".into()]
                    }
                    "symlink" => {
                        write_new(&canary, b"new lines\r\n");
                        fs::remove_file(&tracked).unwrap();
                        symlink(&canary, &tracked).unwrap();
                        vec!["residue:tracked".into(), "target-residue".into()]
                    }
                    "hardlink" => {
                        fs::hard_link(&tracked, &canary).unwrap();
                        vec!["residue:tracked".into(), "target-residue".into()]
                    }
                    "alias" => {
                        fs::rename(&tracked, &canary).unwrap();
                        fs::rename(&canary, root.join("TRACKED")).unwrap();
                        vec!["residue:tracked".into(), "target-residue".into()]
                    }
                    "ignored" => {
                        seed.git(&["reset", "-q", "--", &paths[1]]);
                        fs::write(&added, b"foreign ignored").unwrap();
                        vec![
                            "residue:new/deep/added",
                            "residue:new/deep",
                            "residue:new",
                            "target-residue",
                        ]
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                    }
                    "noop" => {
                        seed.git(&[
                            "restore",
                            "--source=HEAD",
                            "--staged",
                            "--worktree",
                            "--",
                            &paths[0],
                        ]);
                        seed.git(&["reset", "-q", "--", &paths[1]]);
                        fs::remove_file(&added).unwrap();
                        fs::set_permissions(
                            root.join(&paths[3]),
                            fs::Permissions::from_mode(0o755),
                        )
                        .unwrap();
                        fs::write(root.join(&paths[4]), b"foreign skipped").unwrap();
                        // Even if a caller supplies a skipped path, it is outside the plan.
                        applied.push(paths[4].clone());
                        vec![]
                    }
                    "command-failures" => {
                        fs::set_permissions(&held.invoking.0, fs::Permissions::from_mode(0o555))
                            .unwrap();
                        vec![
                            "reset:new/deep/added",
                            "restore:tracked",
                            "residue:new/deep",
                            "residue:new",
                            "target-residue",
                        ]
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                    }
                    "head" => {
                        let moved =
                            seed.git(&["commit-tree", &format!("{base}^{{tree}}"), "-m", "moved"]);
                        seed.git(&["update-ref", "HEAD", &moved]);
                        vec!["main-moved".into()]
                    }
                    "root" => {
                        rollback_root = seed.temp.path();
                        vec![unsafe_item(rollback_root)]
                    }
                    "index-lock" => {
                        write_new(&index_lock, b"foreign lock");
                        vec![unsafe_item(&index_lock)]
                    }
                    "split-index" | "split-link" => {
                        seed.git(&["update-index", "--split-index"]);
                        let shared = PathBuf::from(seed.git(&[
                            "rev-parse",
                            "--path-format=absolute",
                            "--shared-index-path",
                        ]));
                        if fault == "split-index" {
                            vec![unsafe_item(&shared)]
                        } else {
                            fs::remove_file(shared).unwrap();
                            vec![unsafe_item(&index)]
                        }
                    }
                    "empty-dir" | "empty-dir-status-error" => {
                        if fault == "empty-dir-status-error" {
                            seed.git(&["config", "status.showUntrackedFiles", "bogus"]);
                        }
                        seed.git(&["reset", "-q", "--", &paths[1]]);
                        fs::remove_file(&added).unwrap();
                        fs::create_dir(&added).unwrap();
                        // Unignore it: status lists an ignored empty directory but not an untracked one.
                        fs::write(root.join(".gitignore"), b"").unwrap();
                        [
                            "residue:new/deep/added",
                            "residue:new/deep",
                            "residue:new",
                            "target-residue",
                        ]
                        .map(str::to_owned)
                        .to_vec()
                    }
                    "stale-stat" => {
                        let stale = File::options()
                            .write(true)
                            .open(root.join("gone/only"))
                            .unwrap();
                        stale
                            .set_modified(
                                std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000),
                            )
                            .unwrap();
                        vec![]
                    }
                    "index-link" => {
                        let saved = seed.temp.path().join("saved-index");
                        fs::hard_link(&index, saved).unwrap();
                        vec![unsafe_item(&index)]
                    }
                    _ => unreachable!(),
                };
                let debug = || seed.git(&["ls-files", "--debug", "--", "gone/only"]);
                let stale_record = (fault == "stale-stat").then(debug);
                let before = rollback_files(root);
                let index_before = fs::read(&index).unwrap();
                let index_inode = inode(&index);
                let tracked_before = inode(&tracked);
                let later_before = inode(&later);
                let failures =
                    rollback_account_merge(&held, rollback_root, base, &source, &plan, &applied);
                if fault == "command-failures" {
                    fs::set_permissions(&held.invoking.0, fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
                assert_eq!(failures, expected, "{fault}");
                assert_eq!(inode(&later), later_before, "{fault}");
                match fault {
                    "foreign" => {
                        assert_eq!(fs::read(&tracked).unwrap(), b"foreign tracked");
                        assert_eq!(fs::read(&added).unwrap(), b"foreign added");
                        assert_eq!(fs::read(&index).unwrap(), index_before);
                    }
                    "owner" => {
                        assert_eq!(fs::read(&owner).unwrap(), b"foreign sibling");
                        assert!(!added.exists());
                    }
                    "index" => {
                        assert!(
                            seed.git(&["ls-files", "-s", &paths[0]])
                                .starts_with("100755 ")
                        );
                        assert_eq!(fs::read(&tracked).unwrap(), b"new lines\r\n");
                    }
                    "symlink" => {
                        assert_eq!(fs::read_link(&tracked).unwrap(), canary);
                        assert_eq!(fs::read(&canary).unwrap(), b"new lines\r\n");
                    }
                    "hardlink" => assert_eq!(inode(&canary), inode(&tracked)),
                    "alias" => {
                        assert!(
                            held.root
                                .child("TRACKED")
                                .unwrap()
                                .has_exact_name()
                                .unwrap()
                        );
                        assert_eq!(fs::read(&tracked).unwrap(), b"new lines\r\n");
                    }
                    "ignored" => assert_eq!(fs::read(&added).unwrap(), b"foreign ignored"),
                    "empty-dir" | "empty-dir-status-error" => assert!(added.is_dir()),
                    "stale-stat" => {
                        assert!(!added.exists());
                        assert_eq!(Some(debug()), stale_record);
                    }
                    "noop" => {
                        assert_eq!(inode(&tracked), tracked_before);
                        assert_eq!(inode(&index), index_inode);
                        assert_eq!(
                            fs::metadata(root.join(&paths[3])).unwrap().mode() & 0o111,
                            0o111
                        );
                        assert_eq!(fs::read(root.join(&paths[4])).unwrap(), b"foreign skipped");
                    }
                    _ => {
                        assert_eq!(rollback_files(root), before, "{fault}");
                        assert_eq!(fs::read(&index).unwrap(), index_before, "{fault}");
                    }
                }
            }
            // Independently replace each identity with a complete copy at the same pathname.
            let seed = Seed::new();
            let linked = seed.temp.path().join("linked");
            seed.git(&[
                "worktree",
                "add",
                "-b",
                "invoking",
                linked.to_str().unwrap(),
            ]);
            let handle = create_account_dispatch_worktree(&linked, ID, BRIEF).unwrap();
            fs::write(seed.root.join("tracked"), b"source").unwrap();
            seed.git(&["commit", "-qam", "source"]);
            let source = seed.git(&["rev-parse", "HEAD"]);
            let base = &handle.base_commit;
            let held = recheck_account_worktree(&linked, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let paths = ["tracked".to_owned()];
            let plan = prepare_account_merge(&held, &linked, base, &source, &paths, false)
                .unwrap()
                .unwrap();
            let applied = apply_account_merge(&held, &linked, base, &source, &plan).unwrap();
            let index = held.invoking.0.join("index");
            let before = fs::read(&index).unwrap();
            let saved = seed.temp.path().join("identity-original");
            for path in [&linked, &held.invoking.0, &held.common.path] {
                fs::rename(path, &saved).unwrap();
                assert!(
                    Command::new("/bin/cp")
                        .arg("-pR")
                        .arg(&saved)
                        .arg(path)
                        .status()
                        .unwrap()
                        .success()
                );
                let failures =
                    rollback_account_merge(&held, &linked, base, &source, &plan, &applied);
                assert_eq!(fs::read(linked.join("tracked")).unwrap(), b"source");
                assert_eq!(fs::read(&index).unwrap(), before);
                fs::remove_dir_all(path).unwrap();
                fs::rename(&saved, path).unwrap();
                assert_eq!(failures, [format!("unsafe:{}", path.display())]);
            }
        }

        #[test]
        fn account_finalize_stages_legacy_merge_without_ref_move() {
            let record = b"100644 0123456789abcdef 0\tstored\0";
            assert!(matches_merge_index(
                record,
                "stored",
                "100644",
                "0123456789abcdef"
            ));
            assert!(!matches_merge_index(
                record,
                "different",
                "100644",
                "0123456789abcdef"
            ));

            let seed = Seed::new();
            let root = &seed.root;
            fs::create_dir(root.join("tasks")).unwrap();
            write_new(root.join("tasks/plan.md"), b"original plan");
            write_new(root.join("gone[1]"), b"old");
            write_new(root.join("gone1"), b"unapproved");
            seed.git(&["add", "-A"]);
            seed.git(&["commit", "-qm", "merge base"]);
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let tree = &handle.path;
            fs::write(tree.join("tracked"), b"new\0bytes").unwrap();
            fs::create_dir(tree.join("new")).unwrap();
            write_new(tree.join("new/[literal]"), b"new file");
            write_new(tree.join("new/sibling"), b"sibling");
            fs::remove_file(tree.join("gone[1]")).unwrap();
            fs::set_permissions(tree.join("nested/text"), fs::Permissions::from_mode(0o755))
                .unwrap();
            fs::write(tree.join("tasks/plan.md"), b"denied change").unwrap();
            seed.git_text(Some(tree), &["add", "-A"]);
            seed.git_text(Some(tree), &["commit", "-qm", "merge source"]);
            let source = seed.git_text(Some(tree), &["rev-parse", "HEAD"]);
            let base = &handle.base_commit;

            let hooks = root.join(".git/hooks");
            fs::create_dir(&hooks).unwrap();
            let hook = seed.script("merge-hook", ": > \"$0.ran\"\n");
            for name in [
                "post-checkout",
                "post-index-change",
                "reference-transaction",
            ] {
                fs::copy(&hook, hooks.join(name)).unwrap();
            }
            seed.git(&["config", "core.splitIndex", "true"]);
            let copy = seed.temp.path().join("legacy");
            assert!(
                Command::new("/bin/cp")
                    .arg("-pR")
                    .arg(root)
                    .arg(&copy)
                    .status()
                    .unwrap()
                    .success()
            );
            let oracle = create_dispatch_worktree(
                &copy,
                "legacy",
                base,
                "",
                Some(&seed.temp.path().join("trees")),
            )
            .unwrap();
            let changed = [
                "tracked",
                "new/[literal]",
                "gone[1]",
                "new/sibling",
                "nested/text",
                "tasks/plan.md",
            ]
            .map(str::to_owned);
            let legacy = merge_result(&oracle, Some(&source), Some(&changed), false).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let plan = prepare_account_merge(&held, root, base, &source, &changed, false)
                .unwrap()
                .unwrap();
            assert_eq!(plan.skipped, legacy.skipped);
            let before = merge_metadata(&held);
            assert_eq!(
                apply_account_merge(&held, root, base, &source, &plan).unwrap(),
                legacy.merged_files
            );
            assert_eq!(merge_metadata(&held), before);
            check_merge_index(&held.invoking.0, base, true).unwrap();
            assert_eq!(seed.git(&["rev-parse", "HEAD"]), *base);
            let index = ["ls-files", "-s", "-z"];
            assert_eq!(
                git_text(&DispatchPath::root(root).unwrap(), &index).unwrap(),
                git_text(oracle.repo(), &index).unwrap()
            );
            let files = |root: &Path| {
                snapshot(root)
                    .into_iter()
                    .filter(|(path, _)| !path.starts_with(".mir"))
                    .map(|(path, bytes)| {
                        let mode = fs::symlink_metadata(root.join(&path)).unwrap().mode();
                        (path, bytes, mode & 0o111)
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(files(root), files(&copy));
            assert_eq!(
                fs::read(root.join("tasks/plan.md")).unwrap(),
                b"original plan"
            );
        }

        #[test]
        fn account_finalize_apply_reports_partial() {
            use MergePhase::{AfterGit, BeforeEntry};
            for fault in [
                "seam",
                "link",
                "replacement",
                "missing",
                "leaf-link",
                "leaf-hardlink",
                "wrong-mode",
                "wrong-oid",
                "remove-index",
                "remove-leaf",
                "remove-parent",
                "git",
                "head",
                "index-lock",
                "split-index",
                "split-link",
                "index-link",
                "foreign-root",
                "common-pointer",
            ] {
                let seed = Seed::new();
                let root = &seed.root;
                // Leave the parent in place when Git removes nested/text.
                write_new(root.join("nested/keep"), b"keep the directory");
                let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
                let tree = &handle.path;
                fs::write(tree.join("tracked"), b"merged").unwrap();
                fs::remove_file(tree.join("nested/text")).unwrap();
                write_new(tree.join("later"), b"later");
                seed.git_text(Some(tree), &["add", "-A"]);
                seed.git_text(Some(tree), &["commit", "-qm", "partial source"]);
                let source = seed.git_text(Some(tree), &["rev-parse", "HEAD"]);
                let base = &handle.base_commit;
                let held = recheck_account_worktree(root, &handle).unwrap();
                let _lock = lock_account_finalize(&held, Duration::ZERO)
                    .unwrap()
                    .unwrap();
                let changed = ["tracked", "nested/text", "later"].map(str::to_owned);
                let plan = prepare_account_merge(&held, root, base, &source, &changed, false)
                    .unwrap()
                    .unwrap();
                let index = held.invoking.0.join("index");
                let lock = lock_slot(&index);
                match fault {
                    "head" => {
                        seed.git(&["commit", "--allow-empty", "-qm", "moved"]);
                    }
                    "index-lock" => write_new(&lock, b"locked"),
                    "split-index" | "split-link" => {
                        seed.git(&["update-index", "--split-index"]);
                        if fault == "split-link" {
                            fs::remove_file(seed.git(&[
                                "rev-parse",
                                "--path-format=absolute",
                                "--shared-index-path",
                            ]))
                            .unwrap();
                        }
                    }
                    "index-link" => {
                        let saved = index.with_extension("saved");
                        fs::rename(&index, &saved).unwrap();
                        fs::hard_link(saved, &index).unwrap();
                    }
                    _ => {}
                }
                let before = merge_metadata(&held);
                let staged = fs::read(&index).unwrap();
                let target = root.join("nested/text");
                let saved = seed.temp.path().join("saved");
                let pointer = held.invoking.0.join("commondir");
                let mut started = false;
                let apply_root = if fault == "foreign-root" {
                    seed.temp.path()
                } else {
                    root
                };
                let error = apply_account_merge_with(
                    &held,
                    apply_root,
                    base,
                    &source,
                    &plan,
                    Some(&mut |phase, path| {
                        started = true;
                        match (fault, phase, path) {
                            ("seam", BeforeEntry, "nested/text") => {
                                return Err(AccountWorktreeFailure::Compatibility("injected"));
                            }
                            ("link" | "replacement", BeforeEntry, "nested/text") => {
                                fs::rename(&target, &saved).unwrap();
                                if fault == "link" {
                                    symlink(&saved, &target).unwrap();
                                } else {
                                    write_new(&target, b"replacement");
                                }
                            }
                            ("missing" | "leaf-link" | "leaf-hardlink", AfterGit, "tracked") => {
                                let leaf = root.join(path);
                                fs::rename(&leaf, &saved).unwrap();
                                if fault == "leaf-link" {
                                    symlink(&saved, &leaf).unwrap();
                                }
                                if fault == "leaf-hardlink" {
                                    fs::hard_link(&saved, leaf).unwrap();
                                }
                            }
                            ("wrong-oid" | "wrong-mode" | "remove-index", AfterGit, path) => {
                                let (revision, mode) = match (fault, path) {
                                    ("wrong-oid", "tracked") => (base.as_str(), "100644"),
                                    ("wrong-mode", "tracked") => (source.as_str(), "100755"),
                                    ("remove-index", "nested/text") => (base.as_str(), "100644"),
                                    _ => return Ok(()),
                                };
                                let oid = seed.git(&["rev-parse", &format!("{revision}:{path}")]);
                                seed.git(&[
                                    "update-index",
                                    "--add",
                                    "--cacheinfo",
                                    &format!("{mode},{oid},{path}"),
                                ]);
                            }
                            ("remove-leaf", AfterGit, "nested/text") => {
                                fs::create_dir_all(target.parent().unwrap()).unwrap();
                                write_new(&target, b"restored leaf");
                            }
                            ("remove-parent", AfterGit, "nested/text") => {
                                let parent = target.parent().unwrap();
                                fs::rename(parent, &saved).unwrap();
                                fs::create_dir(parent).unwrap();
                                fs::copy(saved.join("keep"), parent.join("keep")).unwrap();
                            }
                            ("git", BeforeEntry, "nested/text") => write_new(&lock, b"locked"),
                            ("common-pointer", BeforeEntry, "nested/text") => {
                                write_new(&pointer, b".\n")
                            }
                            _ => {}
                        }
                        Ok(())
                    }),
                )
                .unwrap_err();
                assert_eq!(merge_metadata(&held), before, "{fault}");
                assert!(!root.join("later").exists(), "{fault}");
                match fault {
                    "head" | "index-lock" | "split-index" | "split-link" | "index-link"
                    | "foreign-root" => {
                        assert!(error.applied.is_empty(), "{fault}: {error:?}");
                        assert!(!started, "{fault}");
                        assert_eq!(fs::read(&index).unwrap(), staged);
                        assert_eq!(
                            fs::read(root.join("tracked")).unwrap(),
                            b"original\0bytes\n"
                        );
                    }
                    "git" | "remove-index" | "remove-leaf" | "remove-parent" => {
                        assert_eq!(error.applied, changed[..2]);
                        if fault != "git" {
                            assert!(
                                error
                                    .cause
                                    .to_string()
                                    .contains("merge verification failed")
                            );
                        }
                    }
                    "common-pointer" => {
                        assert_eq!(error.applied, ["tracked"]);
                        unsafe_at(error.cause, &pointer);
                        assert_eq!(fs::read(&target).unwrap(), b"tracked text\n");
                    }
                    _ => {
                        assert_eq!(error.applied, ["tracked"], "{fault}: {error:?}");
                        let staged = if fault == "wrong-oid" { "" } else { "tracked" };
                        assert_eq!(seed.git(&["diff", "--cached", "--name-only"]), staged);
                        if matches!(fault, "seam" | "link" | "replacement") {
                            assert_eq!(fs::read(root.join("tracked")).unwrap(), b"merged");
                            let prior_leaf = if fault == "seam" { &target } else { &saved };
                            assert_eq!(fs::read(prior_leaf).unwrap(), b"tracked text\n");
                            assert_eq!(
                                fs::read(&target).unwrap(),
                                if fault == "replacement" {
                                    &b"replacement"[..]
                                } else {
                                    &b"tracked text\n"[..]
                                }
                            );
                        } else {
                            assert!(
                                error
                                    .cause
                                    .to_string()
                                    .contains("merge verification failed"),
                                "{fault}: {error:?}"
                            );
                            assert_eq!(fs::read(&target).unwrap(), b"tracked text\n");
                        }
                    }
                }
            }

            for fault in [
                None,
                Some("after-write"),
                Some("before-root"),
                Some("after-root"),
            ] {
                let seed = Seed::new();
                let linked = seed.temp.path().join("linked");
                let saved = seed.temp.path().join("saved-linked");
                seed.git(&[
                    "worktree",
                    "add",
                    "-b",
                    "invoking",
                    linked.to_str().unwrap(),
                ]);
                let handle = create_account_dispatch_worktree(&linked, ID, BRIEF).unwrap();
                fs::write(seed.root.join("tracked"), b"merged in linked").unwrap();
                seed.git(&["commit", "-qam", "linked source"]);
                let source = seed.git(&["rev-parse", "HEAD"]);
                let base = &handle.base_commit;
                let held = recheck_account_worktree(&linked, &handle).unwrap();
                let _lock = lock_account_finalize(&held, Duration::ZERO)
                    .unwrap()
                    .unwrap();
                let admin = &held.invoking.0;
                let reference = admin.join("refs/worktree/marker");
                fs::create_dir_all(reference.parent().unwrap()).unwrap();
                write_new(reference, format!("{base}\n"));
                // The account rejects extensions.worktreeConfig. Preserve this dormant file too.
                write_new(admin.join("config.worktree"), b"");
                let plan = prepare_account_merge(
                    &held,
                    &linked,
                    base,
                    &source,
                    &["tracked".into()],
                    false,
                )
                .unwrap()
                .unwrap();
                if fault.is_none() {
                    for dir in [&linked, admin, &held.common.path] {
                        assert_replaced_identity(dir, || {
                            apply_account_merge(&held, &linked, base, &source, &plan)
                                .map(|_| None)
                                .map_err(|error| {
                                    assert!(error.applied.is_empty());
                                    error.cause
                                })
                        });
                    }
                }
                let metadata = || {
                    let mut invoking = snapshot(admin);
                    invoking.retain(|(path, _)| {
                        ["HEAD", "logs/HEAD", "refs", "config.worktree"]
                            .iter()
                            .any(|prefix| path.starts_with(prefix))
                    });
                    (merge_metadata(&held), invoking)
                };
                let git = Git {
                    tree: &linked,
                    dir: admin,
                    common: Some(&held.common.path),
                    home: Some(&held.scratch.path.join("home")),
                    #[cfg(test)]
                    seams: &AccountWorktreeSeams::default(),
                };
                let check_head = || {
                    assert_eq!(git_oid(git.head().unwrap()), *base);
                    assert_eq!(
                        git.run("symbolic-ref", ["symbolic-ref", "HEAD"]).unwrap(),
                        b"refs/heads/invoking\n"
                    );
                };
                check_head();
                for path in [
                    "HEAD",
                    "logs/HEAD",
                    "refs/worktree/marker",
                    "config.worktree",
                ] {
                    assert!(admin.join(path).is_file(), "{path}");
                }
                let before = metadata();
                let result = apply_account_merge_with(
                    &held,
                    &linked,
                    base,
                    &source,
                    &plan,
                    Some(&mut |phase, _| {
                        match (fault, phase) {
                            (Some("after-write"), AfterGit) => {
                                return Err(AccountWorktreeFailure::Compatibility(
                                    "injected after write",
                                ));
                            }
                            (Some("before-root"), BeforeEntry) | (Some("after-root"), AfterGit) => {
                                fs::rename(&linked, &saved).unwrap();
                                fs::create_dir(&linked).unwrap();
                            }
                            _ => {}
                        }
                        Ok(())
                    }),
                );
                match fault {
                    None => assert_eq!(result.unwrap(), ["tracked"]),
                    Some("before-root") => {
                        let error = result.unwrap_err();
                        assert!(error.applied.is_empty(), "{error:?}");
                        unsafe_at(error.cause, &linked);
                    }
                    Some(_) => {
                        let error = result.unwrap_err();
                        assert_eq!(error.applied, ["tracked"]);
                        assert!(
                            matches!(error.cause, AccountWorktreeFailure::MergeVerification(..)),
                            "{error:?}"
                        );
                    }
                }
                if saved.exists() {
                    assert!(!linked.join("tracked").exists());
                    fs::remove_dir(&linked).unwrap();
                    fs::rename(&saved, &linked).unwrap();
                }
                assert_eq!(metadata(), before, "{fault:?}");
                check_head();
                if fault == Some("before-root") {
                    assert_eq!(
                        fs::read(linked.join("tracked")).unwrap(),
                        b"original\0bytes\n"
                    );
                } else {
                    assert_eq!(
                        fs::read(linked.join("tracked")).unwrap(),
                        b"merged in linked"
                    );
                }
            }
        }

        #[test]
        fn account_finalize_folds_denied_merge_names() {
            let seed = Seed::new();
            let root = &seed.root;
            seed.git(&["config", "core.ignoreCase", "false"]);
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let base = &handle.base_commit;
            let blob = seed.git(&["rev-parse", "HEAD:tracked"]);
            let git = |args: &[&str]| seed.git_text(Some(&held.tree.path), args);
            let denied = [
                ".Claude/settings.json",
                ".AI-HARNESS/settings.json",
                "TASKS/plan.md",
                "ta\u{17f}ks/plan.md",
                "tas\u{212a}s/plan.md",
                "Docs/x",
                "Tasks/tdd.json",
                "tasks/TDD.json",
                "\u{d55c}\u{ae00}/new.md",
            ];
            let ordered = ["Config/first", "Config/planted", "config/planted"];
            let exact = "tasks/tdd.json";
            let aliases: [&[&str]; 9] = [
                &["tasks/plan.md", "Tasks/other.md", exact],
                &["Shape", "shape/child"],
                &["shape/child", "Shape"],
                &["Foo/a", "foo/b"],
                &["foo/b", "Foo/a"],
                &["nested/Sub/a", "nested/sub/b"],
                &["Bar", "bar"],
                &[exact, "Tasks/tdd.json"],
                &["tasks/TDD.json", "Tasks/tdd.json", exact],
            ];
            // Stage byte-distinct Git paths without asking the filesystem to store them together.
            for path in denied
                .into_iter()
                .chain(ordered)
                .chain([exact])
                .chain(aliases.into_iter().flatten().copied())
            {
                git(&[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{blob},{path}"),
                ]);
            }
            git(&["commit", "-qm", "folded source"]);
            let source = git(&["rev-parse", "HEAD"]);
            let prepare = |paths: &[&str], allow_self_modify| {
                let changed = paths.iter().map(|path| (*path).into()).collect::<Vec<_>>();
                prepare_account_merge(&held, root, base, &source, &changed, allow_self_modify)
            };
            let names = |directory: &File| {
                let mut names = BTreeSet::new();
                visit_directory(directory, |name| {
                    if !matches!(name.as_bytes(), b"." | b"..") {
                        names.insert(name.to_owned());
                    }
                    Ok::<_, io::Error>(true)
                })
                .unwrap();
                names
            };
            let index = held.invoking.0.join("index");
            let before_index = fs::read(&index).unwrap();
            let before_names = names(&held.root.descriptor);
            let before_files = snapshot(root);
            let unchanged = || {
                assert_eq!(names(&held.root.descriptor), before_names);
                assert_eq!(snapshot(root), before_files);
                assert_eq!(fs::read(&index).unwrap(), before_index);
            };
            for paths in [
                denied.as_slice(),
                &ordered,
                &["config/planted", "Config/first", "Config/planted"],
            ] {
                let plan = prepare(paths, false).unwrap().unwrap();
                assert_eq!(plan.skipped, paths);
                assert!(plan.paths.is_empty());
                assert!(
                    apply_account_merge(&held, root, base, &source, &plan)
                        .unwrap()
                        .is_empty()
                );
                unchanged();
            }
            for path in [denied[0], denied[1], "Docs/x", "Config/first"] {
                let plan = prepare(&[path], true).unwrap().unwrap();
                assert_eq!(plan.paths[0].path, path);
            }
            for path in ["tasks/TDD.json", "Tasks/tdd.json", "TASKS/plan.md"] {
                assert_eq!(prepare(&[path], true).unwrap().unwrap().skipped, [path]);
            }
            unchanged();
            // A protected root stored under a Unicode alias spelling is still that root.
            let stored_alias = root.join("ta\u{17f}ks");
            fs::create_dir(&stored_alias).unwrap();
            let alias_names = names(&held.root.descriptor);
            assert!(alias_names.contains(OsStr::new("ta\u{17f}ks")));
            if root.join("tasks").is_dir() {
                for allow_self_modify in [false, true] {
                    let paths = [denied[3]];
                    let plan = prepare(&paths, allow_self_modify).unwrap().unwrap();
                    assert_eq!(plan.skipped, paths);
                    assert!(
                        apply_account_merge(&held, root, base, &source, &plan)
                            .unwrap()
                            .is_empty()
                    );
                    assert_eq!(names(&held.root.descriptor), alias_names);
                }
                assert_eq!(fs::read_dir(&stored_alias).unwrap().count(), 0);
            } else {
                eprintln!(
                    "skipping the stored Unicode alias case: the fixture volume does not fold U+017F"
                );
            }
            fs::remove_dir(&stored_alias).unwrap();
            unchanged();
            for paths in aliases {
                unsafe_at(
                    prepare(paths, false).unwrap_err(),
                    &root.join(paths.last().unwrap()),
                );
                unchanged();
            }

            fs::create_dir(root.join("\u{d55c}\u{ae00}")).unwrap();
            let changed = [exact, "\u{d55c}\u{ae00}/new.md"];
            let plan = prepare(&changed, false).unwrap().unwrap();
            assert!(plan.skipped.is_empty());
            assert_eq!(
                apply_account_merge(&held, root, base, &source, &plan).unwrap(),
                changed
            );
            let mut expected = before_names;
            expected.extend(["tasks".into(), "\u{d55c}\u{ae00}".into()]);
            assert_eq!(names(&held.root.descriptor), expected);
            for (dir, leaf) in [("tasks", "tdd.json"), ("\u{d55c}\u{ae00}", "new.md")] {
                let entry = held.root.child(dir).unwrap();
                assert_eq!(names(&entry.open_file().unwrap()), [leaf.into()].into());
                assert_eq!(
                    fs::read(root.join(dir).join(leaf)).unwrap(),
                    b"original\0bytes\n"
                );
            }
        }

        #[test]
        fn account_finalize_refuses_linked_protected_name() {
            let seed = Seed::new();
            let root = &seed.root;
            write_new(root.join("tasks"), b"linked");
            fs::hard_link(root.join("tasks"), root.join("note")).unwrap();
            seed.git(&["add", "tasks", "note"]);
            seed.git(&["commit", "-qm", "linked base"]);
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let tree = &handle.path;
            let git = |args: &[&str]| seed.git_text(Some(tree), args);
            fs::write(tree.join("note"), b"changed").unwrap();
            write_new(tree.join("ordinary"), b"new");
            git(&["add", "note", "ordinary"]);
            git(&["commit", "-qm", "linked source"]);
            let source = git(&["rev-parse", "HEAD"]);
            let index = held.invoking.0.join("index");
            let before_index = fs::read(&index).unwrap();
            let before_files = snapshot(root);
            for allow_self_modify in [false, true] {
                let changed = ["note".to_owned(), "ordinary".to_owned()];
                let result = prepare_account_merge(
                    &held,
                    root,
                    &handle.base_commit,
                    &source,
                    &changed,
                    allow_self_modify,
                );
                unsafe_at(result.unwrap_err(), &root.join("note"));
                assert_eq!(fs::read(&index).unwrap(), before_index);
                assert_eq!(snapshot(root), before_files);
                assert!(!root.join("ordinary").exists());
            }
        }

        #[test]
        fn account_finalize_refuses_case_alias_paths() {
            let seed = Seed::new();
            let root = &seed.root;
            for dir in ["config", "tasks", "caf\u{e9}"] {
                fs::create_dir(root.join(dir)).unwrap();
            }
            let folds_case = root.join("Config").is_dir();
            let nfc = "caf\u{e9}";
            let nfd = "cafe\u{301}";
            let stored_unicode = fs::read_dir(root)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .find(|name| name == nfc || name == nfd)
                .unwrap();
            let alternate_unicode = if stored_unicode == nfc { nfd } else { nfc };
            let folds_unicode = root.join(alternate_unicode).is_dir();
            write_new(root.join("config/keep"), b"protected");
            write_new(root.join("tasks/tdd.json"), b"base");
            if !folds_case {
                write_new(root.join("tasks/TDD.json"), b"base");
            }
            write_new(root.join(&stored_unicode).join("keep"), b"base");
            seed.git(&["config", "core.ignoreCase", "false"]);
            seed.git(&["add", "-A"]);
            let base_blob = seed.git(&["hash-object", "tasks/tdd.json"]);
            seed.git(&[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("100644,{base_blob},tasks/TDD.json"),
            ]);
            seed.git(&["commit", "-qm", "alias base"]);
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let tree = &handle.path;
            let git = |args: &[&str]| seed.git_text(Some(tree), args);
            let blob = seed.git(&["rev-parse", "HEAD:tracked"]);
            let alternate_leaf = format!("{alternate_unicode}/planted");
            for path in [
                "Config/planted",
                "tasks/tdd.json",
                "tasks/TDD.json",
                &alternate_leaf,
            ] {
                git(&[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{blob},{path}"),
                ]);
            }
            git(&["commit", "-qm", "alias source"]);
            let source = git(&["rev-parse", "HEAD"]);
            let base = &handle.base_commit;
            let index = held.invoking.0.join("index");
            let before_index = fs::read(&index).unwrap();
            let before_files = snapshot(root);
            for (paths, alias, folded) in [
                (vec!["Config/planted"], "Config", folds_case),
                (
                    vec!["tasks/tdd.json", "tasks/TDD.json"],
                    "tasks/TDD.json",
                    folds_case,
                ),
                (
                    vec![alternate_leaf.as_str()],
                    alternate_unicode,
                    folds_unicode,
                ),
            ] {
                let changed = paths.into_iter().map(str::to_owned).collect::<Vec<_>>();
                let result = prepare_account_merge(&held, root, base, &source, &changed, false);
                if folded || alias == "tasks/TDD.json" {
                    unsafe_at(result.unwrap_err(), &root.join(alias));
                } else {
                    // Without folding the alias is its own name: a protected or new non-ASCII root.
                    let plan = result.unwrap().unwrap();
                    assert!(plan.paths.is_empty());
                    assert_eq!(plan.skipped, changed);
                    assert!(!root.join(alias).exists(), "{alias}");
                }
                assert_eq!(fs::read(&index).unwrap(), before_index);
                assert_eq!(snapshot(root), before_files);
            }

            if folds_case {
                // Change only a spelling after planning, keeping inode identities intact.
                for (name, alias, path) in [
                    ("config", "Config", "config/keep"),
                    ("nested", "Nested", "nested/text"),
                ] {
                    let changed = ["tracked".to_owned(), path.to_owned()];
                    let plan = prepare_account_merge(&held, root, base, &source, &changed, false)
                        .unwrap()
                        .unwrap();
                    let saved = seed.temp.path().join("rename");
                    fs::rename(root.join(name), &saved).unwrap();
                    fs::rename(&saved, root.join(alias)).unwrap();
                    let error = apply_account_merge(&held, root, base, &source, &plan).unwrap_err();
                    assert!(error.applied.is_empty(), "{error:?}");
                    unsafe_at(error.cause, &root.join(name));
                    assert_eq!(fs::read(&index).unwrap(), before_index);
                    fs::rename(root.join(alias), &saved).unwrap();
                    fs::rename(&saved, root.join(name)).unwrap();
                    assert_eq!(snapshot(root), before_files);
                }

                let plan = prepare_account_merge(
                    &held,
                    root,
                    base,
                    &source,
                    &["nested/text".into()],
                    false,
                )
                .unwrap()
                .unwrap();
                let saved = seed.temp.path().join("rename");
                let rename = |from: &str, to: &str| {
                    fs::rename(root.join(from), &saved).unwrap();
                    fs::rename(&saved, root.join(to)).unwrap();
                };
                let error = apply_account_merge_with(
                    &held,
                    root,
                    base,
                    &source,
                    &plan,
                    Some(&mut |phase, _| {
                        if phase == MergePhase::BeforeEntry {
                            rename("nested", "Nested");
                        }
                        Ok(())
                    }),
                )
                .unwrap_err();
                assert!(error.applied.is_empty(), "{error:?}");
                unsafe_at(error.cause, &root.join("nested"));
                rename("Nested", "nested");
                assert_eq!(fs::read(&index).unwrap(), before_index);
                assert_eq!(snapshot(root), before_files);
            }
        }

        fn unsafe_at(error: AccountWorktreeFailure, expected: &Path) {
            assert!(
                matches!(&error, AccountWorktreeFailure::Unsafe(path) if path == expected),
                "expected Unsafe({}), got {error:?}",
                expected.display()
            );
        }

        fn fifo(path: &Path) {
            assert!(
                Command::new("/usr/bin/mkfifo")
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        }

        #[test]
        fn account_finalize_lock_excludes_legacy() {
            const CHILD: &str = "FIXTURE_FINALIZE_LOCK";
            if std::env::var_os(CHILD).is_none() {
                // Keep unrelated test subprocesses from inheriting these descriptors before exec.
                let output = child_command(
                    module_path!(),
                    "account_finalize_lock_excludes_legacy",
                    false,
                )
                .env(CHILD, "1")
                .env("TMPDIR", std::env::temp_dir())
                .output()
                .unwrap();
                passed_once(&output);
                return;
            }
            use crate::executor_finalize::FinalizeLock;
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let account = |timeout| lock_account_finalize(&held, timeout);
            let legacy = || FinalizeLock::acquire(root, Duration::ZERO).unwrap();
            // A concurrent test's fork can share the lock until its exec (item 21).
            let settled = || FinalizeLock::acquire(root, Duration::from_secs(5)).unwrap();
            let zero = Duration::ZERO;
            let mir = root.join(".mir");
            let name = "dispatch-finalize.lock";
            let lock = mir.join(name);
            let first = account(zero).unwrap().unwrap();
            assert_eq!(fs::metadata(&lock).unwrap().mode() & 0o7777, 0o600);
            assert!(legacy().is_none());
            drop(first);
            drop(settled().unwrap());
            fs::remove_file(&lock).unwrap();

            let old = settled().unwrap();
            fs::write(&lock, b"existing bytes").unwrap();
            assert!(account(zero).unwrap().is_none());
            for (budget, expected) in [(75, &[50, 25][..]), (8, &[8][..])] {
                use std::cell::Cell;
                let timeout = Duration::from_millis(budget);
                let elapsed = Cell::new(zero);
                let calls = Cell::new(0);
                let mut pauses = Vec::new();
                let file = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&lock)
                    .unwrap();
                let result = poll_finalize_lock(
                    file,
                    timeout,
                    || {
                        calls.set(calls.get() + 1);
                        assert!(calls.get() <= 4, "clock calls exceeded fixture budget");
                        elapsed.get()
                    },
                    |pause| {
                        assert!(pause > zero, "pause must be positive");
                        assert!(
                            pause <= timeout - elapsed.get(),
                            "pause exceeds remaining time"
                        );
                        assert!(
                            pause <= Duration::from_millis(50),
                            "pause exceeds poll interval"
                        );
                        pauses.push(pause);
                        elapsed.set(elapsed.get() + pause);
                    },
                );
                assert!(result.unwrap().is_none());
                assert_eq!(
                    pauses,
                    expected
                        .iter()
                        .copied()
                        .map(Duration::from_millis)
                        .collect::<Vec<_>>()
                );
            }
            drop(old);
            drop(account(zero).unwrap().unwrap());
            assert!(legacy().is_some());
            assert_eq!(fs::read(&lock).unwrap(), b"existing bytes");

            let fence = held.fence;
            let dir = fence
                .admit_child(Some(&held.root), ".mir")
                .unwrap()
                .unwrap();
            let entry = dir.child(name).unwrap();
            let mut existing = open_finalize_lock(&entry, &lock, &fence, |_| {}).unwrap();
            let mut bytes = Vec::new();
            existing.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, b"existing bytes");
            existing.set_len(bytes.len() as u64).unwrap();
            let wrong_owner = Fences {
                owner: fence.owner.wrapping_add(1),
                ..fence
            };
            let wrong_device = Fences {
                device: fence.device ^ 1,
                ..fence
            };
            for foreign in [wrong_owner, wrong_device] {
                unsafe_at(
                    open_finalize_lock(&entry, &lock, &foreign, |_| {}).unwrap_err(),
                    &lock,
                );
            }
            let outside = seed.temp.path().join(name);
            let saved = root.join("saved-mir");
            for replace in [false, true] {
                let error = open_finalize_lock(&entry, &lock, &fence, |phase| {
                    if phase == SlotPhase::BeforeOpen {
                        fs::rename(&lock, &outside).unwrap();
                        if replace {
                            write_new(&lock, b"replacement");
                        }
                    }
                })
                .unwrap_err();
                unsafe_at(error, &lock);
                assert_eq!(
                    fs::read(&lock).ok().as_deref(),
                    replace.then_some(b"replacement".as_slice())
                );
                assert_eq!(fs::read(&outside).unwrap(), b"existing bytes");
                fs::rename(&outside, &lock).unwrap();
            }
            fs::rename(&lock, &outside).unwrap();
            let checked_late_slot = std::cell::Cell::new(false);
            let late = open_finalize_lock(&entry, &lock, &fence, |phase| match phase {
                SlotPhase::Observed => write_new(&lock, b"late contender"),
                SlotPhase::BeforeOpen => checked_late_slot.set(true),
                SlotPhase::AfterOpen => {}
            })
            .unwrap();
            assert!(checked_late_slot.get());
            assert_eq!(fs::read(&lock).unwrap(), b"late contender");
            drop(late);
            fs::remove_file(&lock).unwrap();
            for kind in ["symlink", "hard link", "FIFO", "directory"] {
                match kind {
                    "symlink" => symlink(&outside, &lock).unwrap(),
                    "hard link" => fs::hard_link(&outside, &lock).unwrap(),
                    "FIFO" => fifo(&lock),
                    _ => fs::create_dir(&lock).unwrap(),
                }
                unsafe_at(account(zero).unwrap_err(), &lock);
                if kind == "directory" {
                    fs::remove_dir(&lock).unwrap();
                } else {
                    fs::remove_file(&lock).unwrap();
                }
                assert_eq!(fs::read(&outside).unwrap(), b"existing bytes", "{kind}");
            }
            fs::rename(&mir, &saved).unwrap();
            symlink(seed.temp.path(), &mir).unwrap();
            unsafe_at(account(zero).unwrap_err(), &mir);
            fs::remove_file(&mir).unwrap();
            write_new(&mir, b"file");
            unsafe_at(account(zero).unwrap_err(), &mir);
            fs::remove_file(&mir).unwrap();
            fs::create_dir(&mir).unwrap();
            fs::set_permissions(&mir, fs::Permissions::from_mode(0o777)).unwrap();
            unsafe_at(account(zero).unwrap_err(), &mir);
            assert!(!lock.exists());
            assert_eq!(fs::read(&outside).unwrap(), b"existing bytes");
            child_completed();
        }

        #[test]
        fn account_finalize_refuses_dirty_or_moved_targets() {
            let seed = Seed::new();
            let root = &seed.root;
            fs::create_dir_all(root.join("docs/retained")).unwrap();
            write_new(root.join("docs/retained/base"), b"base");
            seed.git(&["add", "docs"]);
            seed.git(&["commit", "-qm", "status pathspec seed"]);
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let base = &handle.base_commit;
            let tree = &held.tree.path;
            let check = || recheck_account_merge_state(&held, root, base, base).unwrap();
            assert_eq!(check(), None);
            let direct_pointer = held.common.path.join("commondir");
            write_new(&direct_pointer, b".\n");
            let result = recheck_account_merge_state(&held, root, base, base);
            assert!(
                matches!(result, Err(AccountWorktreeFailure::Unsafe(path)) if path == direct_pointer)
            );
            fs::remove_file(direct_pointer).unwrap();
            seed.git(&["switch", "-qc", "same-base"]);
            assert_eq!(check(), None);
            write_new(tree.join(".mir-dispatch/extra"), b"ignored");
            assert_eq!(check(), None);

            // Unchanged content with a new stat makes status try to refresh the index.
            let tracked = tree.join("tracked");
            File::open(&tracked)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            let index = held.admin.path.join("index");
            let before = fs::read(&index).unwrap();
            assert_eq!(check(), None);
            assert_eq!(fs::read(&index).unwrap(), before);
            for path in ["tracked", "untracked", "new-directory/file"] {
                let path = tree.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, b"dirty").unwrap();
                assert_eq!(check(), Some("dispatch-dirty"), "{path:?}");
                fs::remove_file(path).unwrap();
                seed.git_text(Some(tree), &["restore", "--", "tracked"]);
            }

            write_new(tree.join("untracked"), b"dirty");
            seed.git_text(
                Some(tree),
                &["commit", "--allow-empty", "-qm", "dispatch moved"],
            );
            let source = seed.git_text(Some(tree), &["rev-parse", "HEAD"]);
            seed.git(&["commit", "--allow-empty", "-qm", "main moved"]);
            assert_eq!(check(), Some("main-moved"));
            seed.git(&["reset", "--hard", base]);
            assert_eq!(check(), Some("dispatch-moved"));
            assert_eq!(
                recheck_account_merge_state(&held, root, base, &source).unwrap(),
                Some("dispatch-dirty")
            );
            fs::remove_file(tree.join("untracked")).unwrap();
            assert_eq!(
                recheck_account_merge_state(&held, root, base, &source).unwrap(),
                None
            );
            let plan = |paths: &[&str]| {
                prepare_account_merge(
                    &held,
                    root,
                    base,
                    &source,
                    &paths.iter().map(|p| (*p).into()).collect::<Vec<_>>(),
                    false,
                )
            };
            let invoking_index = held.invoking.0.join("index");
            let saved = invoking_index.with_extension("saved");
            let changed = ["tracked".to_owned()];
            let merge_index = |dispatch| {
                if dispatch {
                    recheck_account_merge_state(&held, root, base, &source)
                } else {
                    prepare_account_merge(&held, root, base, &source, &changed, false)
                        .map(|plan| plan.err())
                }
            };
            for (dispatch, git_dir, worktree, version) in [
                (false, &held.invoking.0, None, "2"),
                (true, &held.admin.path, Some(tree.as_path()), "4"),
            ] {
                let index = git_dir.join("index");
                let git = |args: &[&str]| seed.git_text(worktree, args);
                git(&["update-index", "--index-version", version]);
                assert_eq!(merge_index(dispatch).unwrap(), None);
                let shared = git_dir.join("sharedindex.unreferenced");
                fs::create_dir(&shared).unwrap();
                unsafe_at(merge_index(dispatch).unwrap_err(), &shared);
                fs::remove_dir(shared).unwrap();
                git(&["update-index", "--split-index"]);
                let shared = PathBuf::from(git(&[
                    "rev-parse",
                    "--path-format=absolute",
                    "--shared-index-path",
                ]));
                assert_eq!(shared.parent(), Some(git_dir.as_path()));
                let shared_bytes = fs::read(&shared).unwrap();
                let index_bytes = fs::read(&index).unwrap();
                File::open(&shared)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH)
                    .unwrap();
                assert_eq!(
                    fs::metadata(&shared).unwrap().modified().unwrap(),
                    std::time::UNIX_EPOCH
                );
                let refusal = merge_index(dispatch);
                assert_eq!(
                    fs::metadata(&shared).unwrap().modified().unwrap(),
                    std::time::UNIX_EPOCH
                );
                assert_eq!(fs::read(&shared).unwrap(), shared_bytes);
                assert_eq!(fs::read(&index).unwrap(), index_bytes);
                unsafe_at(refusal.unwrap_err(), &shared);
                let outside = seed.temp.path().join("shared-index");
                fs::rename(&shared, &outside).unwrap();
                unsafe_at(merge_index(dispatch).unwrap_err(), &index);
                assert_eq!(fs::read(&outside).unwrap(), shared_bytes);
                assert_eq!(
                    fs::metadata(&outside).unwrap().modified().unwrap(),
                    std::time::UNIX_EPOCH
                );
                assert_eq!(fs::read(&index).unwrap(), index_bytes);
                fs::rename(outside, &shared).unwrap();
                git(&["update-index", "--no-split-index"]);
                fs::remove_file(shared).unwrap();
            }
            fs::write(root.join("tracked"), b"dirty").unwrap();
            assert_eq!(plan(&["tracked"]).unwrap().unwrap_err(), "main-dirty");
            assert!(plan(&["missing"]).unwrap().is_ok());
            seed.git(&["restore", "--", "tracked"]);
            fs::create_dir_all(held.common.path.join("info")).unwrap();
            fs::write(
                held.common.path.join("info/exclude"),
                b"ignored\n*.ignored\n",
            )
            .unwrap();
            for path in ["untracked", "ignored", "parent"] {
                write_new(root.join(path), b"dirty");
            }
            symlink("absent", root.join("linked")).unwrap();
            fs::create_dir(root.join("empty-directory")).unwrap();
            for path in [
                "untracked",
                "ignored",
                "parent/child",
                "linked/child",
                "empty-directory",
            ] {
                assert_eq!(plan(&[path]).unwrap().unwrap_err(), "main-dirty", "{path}");
            }
            write_new(root.join("docs/retained/local"), b"skipped but dirty");
            assert_eq!(
                plan(&["docs/retained/local"]).unwrap().unwrap_err(),
                "main-dirty"
            );
            assert_eq!(
                plan(&["tracked", "docs/retained"]).unwrap().unwrap_err(),
                "main-dirty"
            );
            fs::create_dir(root.join("docs/retained/untracked")).unwrap();
            write_new(
                root.join("docs/retained/untracked/leaf"),
                b"status enumerates this file",
            );
            let targets = ["docs/retained".to_owned()];
            let args = merge_status_args(&targets).collect::<Vec<_>>();
            let status = Git {
                tree: root,
                dir: &held.invoking.0,
                common: Some(&held.common.path),
                home: Some(&held.scratch.path.join("home")),
                seams: &AccountWorktreeSeams::default(),
            };
            let has_leaf = |args: Vec<&str>| {
                status
                    .run("status", args)
                    .unwrap()
                    .split(|byte| *byte == 0)
                    .any(|line| line == b"? docs/retained/untracked/leaf")
            };
            assert_eq!(
                args,
                [
                    "--literal-pathspecs",
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--untracked-files=all",
                    "--ignored=matching",
                    "--",
                    "docs/retained",
                ]
            );
            assert!(has_leaf(args.clone()));
            let mut normal = args;
            normal[4] = "--untracked-files=normal";
            assert!(!has_leaf(normal));
            fs::remove_file(root.join("docs/retained/untracked/leaf")).unwrap();
            for number in 0..4300 {
                write_new(
                    root.join(format!(
                        "docs/retained/{number}-{}.ignored",
                        "x".repeat(240)
                    )),
                    b"",
                );
            }
            fs::remove_file(root.join("docs/retained/local")).unwrap();
            assert_eq!(
                plan(&["tracked", "docs/retained"]).unwrap().unwrap_err(),
                "main-dirty"
            );
            write_new(root.join("file"), b"outside literal pathspec");
            assert!(plan(&[":(literal)file"]).unwrap().is_ok());
            fs::rename(&invoking_index, &saved).unwrap();
            symlink(&saved, &invoking_index).unwrap();
            assert!(plan(&[]).unwrap().unwrap().paths.is_empty());
            fs::remove_file(&invoking_index).unwrap();
            fs::rename(&saved, &invoking_index).unwrap();
            let other = seed.temp.path();
            let result = recheck_account_merge_state(&held, other, base, base);
            assert!(matches!(result, Err(AccountWorktreeFailure::Unsafe(path)) if path == other));
            for dir in [root, tree, &held.admin.path] {
                assert_replaced_identity(dir, || {
                    recheck_account_merge_state(&held, root, base, &source)
                });
            }

            let linked = seed.temp.path().join("invoking-linked");
            seed.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]);
            let linked_handle = create_account_dispatch_worktree(
                &linked,
                "11111111111111111111111111111111",
                BRIEF,
            )
            .unwrap();
            let linked_held = recheck_account_worktree(&linked, &linked_handle).unwrap();
            let _lock = lock_account_finalize(&linked_held, Duration::ZERO)
                .unwrap()
                .unwrap();
            assert_eq!(
                recheck_account_merge_state(&linked_held, &linked, base, base).unwrap(),
                None
            );
            let linked_plan = |path, changed: &[String]| {
                prepare_account_merge(&linked_held, path, base, base, changed, false)
            };
            let changed = ["tracked".into()];
            assert!(linked_plan(&linked, &changed).unwrap().is_ok());
            assert!(
                matches!(linked_plan(root, &changed), Err(AccountWorktreeFailure::Unsafe(path)) if path == *root)
            );
            let pointer = linked_handle.invoking.0.join("commondir");
            let original = fs::read(&pointer).unwrap();
            fs::write(&pointer, b"/invalid\n").unwrap();
            assert!(
                matches!(linked_plan(&linked, &changed), Err(AccountWorktreeFailure::Unsafe(path)) if path == pointer)
            );
            fs::write(&pointer, original).unwrap();
            for dir in [&linked_handle.invoking.0, &linked_held.common.path] {
                assert_replaced_identity(dir, || {
                    recheck_account_merge_state(&linked_held, &linked, base, base)
                });
                assert_replaced_identity(dir, || linked_plan(&linked, &changed).map(|_| None));
            }
        }

        #[test]
        fn account_merge_index_ignores_eoie_lookalike_in_tree() {
            for hash_len in [20usize, 32] {
                // A v2 index with no entries and one TREE extension whose last child record starts with "EOIE".
                let mut payload = vec![b'x'; 25];
                payload.extend_from_slice(b"EOIEabc\0");
                payload.extend_from_slice(b"1 0\n");
                payload.extend(std::iter::repeat_n(7u8, hash_len));
                let mut index = b"DIRC".to_vec();
                index.extend_from_slice(&2u32.to_be_bytes());
                index.extend_from_slice(&0u32.to_be_bytes());
                index.extend_from_slice(b"TREE");
                index.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
                index.extend_from_slice(&payload);
                let footer = index.len() + hash_len - (12 + hash_len);
                assert_eq!(
                    &index[footer - hash_len..][..4],
                    b"EOIE",
                    "fixture places the look-alike"
                );
                index.extend(std::iter::repeat_n(0u8, hash_len));
                assert_eq!(
                    merge_index_without_link(&index, hash_len),
                    Some(()),
                    "{hash_len}"
                );
            }
        }

        #[test]
        fn account_finalize_rejects_nonregular_merge_paths() {
            let seed = Seed::new();
            let root = &seed.root;
            write_new(root.join("mode"), b"executable");
            let gitlink = seed.git(&["rev-parse", "HEAD"]);
            seed.git(&[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{gitlink},head-module"),
            ]);
            seed.git(&["add", "mode"]);
            seed.git(&["commit", "-qm", "mode seed"]);
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let base = &handle.base_commit;
            let tree = &held.tree.path;
            let git = |args: &[&str]| seed.git_text(Some(tree), args);
            fs::write(tree.join("tracked"), b"changed").unwrap();
            fs::remove_file(tree.join("nested/text")).unwrap();
            fs::remove_file(tree.join("tracked-link")).unwrap();
            fs::set_permissions(tree.join("mode"), fs::Permissions::from_mode(0o755)).unwrap();
            symlink("tracked", tree.join("source-link")).unwrap();
            for path in [
                ":(literal)added",
                ".claude/skipped",
                ".ai-harness/skipped",
                "added",
                "config/skipped",
                "docs/skipped",
                "source-directory/file",
                "tasks/plan.md",
                "tasks/tdd.json",
                "tasks/other",
            ] {
                let path = tree.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                write_new(path, b"new");
            }
            git(&["add", "-A", "--", ":!.mir-dispatch"]);
            git(&["update-index", "--force-remove", "head-module"]);
            git(&[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{base},module"),
            ]);
            fs::create_dir(tree.join("module")).unwrap();
            git(&["commit", "-qm", "source"]);
            let source = git(&["rev-parse", "HEAD"]);
            assert_eq!(
                recheck_account_merge_state(&held, root, base, &source).unwrap(),
                None
            );
            let plan = |paths: &[&str], lift| {
                prepare_account_merge(
                    &held,
                    root,
                    base,
                    &source,
                    &paths.iter().map(|p| (*p).into()).collect::<Vec<_>>(),
                    lift,
                )
            };
            let tracked = root.join("tracked");
            fs::write(&tracked, b"dirty").unwrap();
            for paths in [["tracked", "source-link"], ["source-link", "tracked"]] {
                unsafe_at(plan(&paths, false).unwrap_err(), &root.join("source-link"));
            }
            fs::write(&tracked, b"original\0bytes\n").unwrap();

            let index = held.invoking.0.join("index");
            let before_index = fs::read(&index).unwrap();
            let head_module = root.join("head-module");
            fs::create_dir_all(&head_module).unwrap();
            let before_files = snapshot(root);
            let paths = [
                ":(literal)added",
                ".claude/skipped",
                ".ai-harness/skipped",
                "config/skipped",
                "docs/skipped",
                "nested/text",
                "tasks/plan.md",
                "tracked",
                "mode",
                "tasks/tdd.json",
                "tasks/other",
            ];
            File::open(root.join("tracked"))
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            let accepted = plan(&paths, false).unwrap().unwrap();
            assert_eq!(
                accepted.skipped,
                [
                    ".claude/skipped",
                    ".ai-harness/skipped",
                    "config/skipped",
                    "docs/skipped",
                    "tasks/plan.md",
                    "tasks/other"
                ]
            );
            assert_eq!(
                accepted
                    .paths
                    .iter()
                    .map(|entry| entry.path.as_str())
                    .collect::<Vec<_>>(),
                [
                    ":(literal)added",
                    "nested/text",
                    "tracked",
                    "mode",
                    "tasks/tdd.json"
                ]
            );
            for (entry, (head, mode)) in accepted.paths.iter().zip([
                (None, Some("100644")),
                (Some("100644"), None),
                (Some("100644"), Some("100644")),
                (Some("100644"), Some("100755")),
                (None, Some("100644")),
            ]) {
                assert_eq!(entry.head_mode.as_deref(), head);
                let expected = mode.map_or(AccountMergeAction::Remove, |mode| {
                    AccountMergeAction::Checkout {
                        mode: mode.into(),
                        oid: git(&["rev-parse", &format!("HEAD:{}", entry.path)]),
                    }
                });
                assert_eq!(entry.action, expected);
            }
            let lifted = plan(&paths, true).unwrap().unwrap();
            assert_eq!(lifted.skipped, ["tasks/plan.md", "tasks/other"]);
            assert_eq!(
                lifted.paths[1..5]
                    .iter()
                    .map(|entry| entry.path.as_str())
                    .collect::<Vec<_>>(),
                paths[1..5]
            );

            let refuse = |path| {
                assert!(
                    matches!(
                        plan(&[":(literal)added", path], false),
                        Err(AccountWorktreeFailure::Unsafe(_))
                    ),
                    "{path}"
                )
            };
            let head_link = root.join("tracked-link");
            fs::remove_file(&head_link).unwrap();
            refuse("tracked-link");
            symlink("tracked", &head_link).unwrap();
            fs::remove_dir(&head_module).unwrap();
            refuse("head-module");
            fs::create_dir(&head_module).unwrap();
            for path in [
                "source-link",
                "module",
                "source-directory",
                ".mir-dispatch/foreign",
                ".MIR-DISPATCH/foreign",
                "nested/.git/foreign",
                "nested/.GiT/foreign",
                "/absolute",
                "nested/missing/../foreign",
                "nul\0path",
                "nested/./text",
                "./tracked",
                "nested//text",
                "tracked/",
            ] {
                refuse(path);
            }
            let mir = root.join(".mir");
            let saved_mir = seed.temp.path().join("saved-mir");
            fs::rename(&mir, &saved_mir).unwrap();
            refuse(".mir/foreign");
            refuse(".MIR/foreign");
            fs::rename(&saved_mir, &mir).unwrap();
            let reserved = root.join(".mir-dispatch");
            fs::create_dir(&reserved).unwrap();
            let alias = ".mir-di\u{17f}patch";
            let spelling = root.join(alias);
            match fs::symlink_metadata(&spelling) {
                Ok(info) => {
                    let original = fs::symlink_metadata(&reserved).unwrap();
                    assert_eq!((info.dev(), info.ino()), (original.dev(), original.ino()));
                    let input = seed.temp.path().join("alias-tree");
                    let directory = git(&["rev-parse", "HEAD:source-directory"]);
                    write_new(&input, format!("040000 tree {directory}\t{alias}\n"));
                    let tree =
                        seed.git_with_stdin(None, &["mktree"], File::open(input).unwrap().into());
                    let commit = git(&["commit-tree", &tree, "-p", &source, "-m", "alias seed"]);
                    let approved = format!("{alias}/file");
                    let outcome = prepare_account_merge(
                        &held,
                        root,
                        base,
                        &commit,
                        std::slice::from_ref(&approved),
                        false,
                    );
                    unsafe_at(outcome.unwrap_err(), &root.join(approved));
                    assert_eq!(fs::read_dir(&reserved).unwrap().count(), 0);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    eprintln!(
                        "alias arm skipped: test volume does not equate {alias} and .mir-dispatch"
                    );
                }
                Err(error) => panic!("{spelling:?}: {error}"),
            }
            fs::remove_dir(&reserved).unwrap();
            let added = root.join("added");
            write_new(&added, b"untracked obstruction");
            for paths in [["added", "source-link"], ["source-link", "added"]] {
                unsafe_at(plan(&paths, false).unwrap_err(), &root.join("source-link"));
            }
            fs::remove_file(added).unwrap();
            fs::remove_file(&tracked).unwrap();
            symlink("missing", &tracked).unwrap();
            refuse("tracked");
            assert_eq!(fs::read_link(&tracked).unwrap(), Path::new("missing"));
            fs::remove_file(&tracked).unwrap();
            fifo(&tracked);
            refuse("tracked");
            assert!(
                fs::symlink_metadata(&tracked)
                    .unwrap()
                    .file_type()
                    .is_fifo()
            );
            fs::remove_file(&tracked).unwrap();
            write_new(&tracked, b"original\0bytes\n");

            let nested = root.join("nested");
            let outside = seed.temp.path().join("nested");
            fs::rename(&nested, &outside).unwrap();
            symlink(&outside, &nested).unwrap();
            refuse("nested/text");
            assert_eq!(fs::read_link(&nested).unwrap(), outside);
            fs::remove_file(&nested).unwrap();
            write_new(&nested, b"non-directory parent");
            refuse("nested/text");
            fs::remove_file(&nested).unwrap();
            fs::rename(&outside, &nested).unwrap();
            let marker = nested.join(".gIT");
            write_new(&marker, b"nested git marker");
            refuse("nested/text");
            assert_eq!(fs::read(&marker).unwrap(), b"nested git marker");
            fs::remove_file(marker).unwrap();

            let lock = lock_slot(&index);
            write_new(&lock, b"held");
            refuse("tracked");
            assert_eq!(fs::read(&lock).unwrap(), b"held");
            fs::remove_file(lock).unwrap();
            let saved = index.with_extension("saved");
            fs::rename(&index, &saved).unwrap();
            unsafe_at(plan(&["added"], false).unwrap_err(), &index);
            fs::create_dir(&index).unwrap();
            unsafe_at(plan(&["tracked"], false).unwrap_err(), &index);
            fs::remove_dir(&index).unwrap();
            fs::rename(saved, &index).unwrap();
            let alias = seed.temp.path().join("index-alias");
            fs::hard_link(&index, &alias).unwrap();
            refuse("tracked");
            assert_eq!(fs::read(alias).unwrap(), before_index);
            assert_eq!(fs::read(&index).unwrap(), before_index);
            assert_eq!(snapshot(root), before_files);
            assert_eq!(seed.git(&["rev-parse", "HEAD"]), *base);
        }

        fn assert_replaced_identity(
            dir: &Path,
            recheck: impl FnOnce() -> AccountResult<Option<&'static str>>,
        ) {
            let move_entries = |from: &Path, to: &Path| {
                for entry in fs::read_dir(from).unwrap() {
                    let entry = entry.unwrap();
                    fs::rename(entry.path(), to.join(entry.file_name())).unwrap();
                }
            };
            let saved = dir.with_extension("saved");
            fs::rename(dir, &saved).unwrap();
            fs::create_dir(dir).unwrap();
            // Preserve the identities of nested directories, including both linked admins.
            move_entries(&saved, dir);
            let result = recheck();
            move_entries(dir, &saved);
            fs::remove_dir(dir).unwrap();
            fs::rename(saved, dir).unwrap();
            assert!(
                matches!(&result, Err(AccountWorktreeFailure::Unsafe(path)) if path == dir),
                "{dir:?}: {result:?}"
            );
        }

        #[test]
        fn account_metadata_pointer_refuses_carriage_return() {
            let seed = Seed::new();
            let common = seed.temp.path().join("common");
            fs::create_dir(&common).unwrap();
            let base = seed.temp.path();
            let spelled = common.as_os_str().as_bytes();
            for content in [
                [spelled, b"\r\n"].concat(),
                [spelled, b"\r"].concat(),
                [spelled, b"/\rx\n"].concat(),
            ] {
                let result = metadata_path(base, &content, b"");
                assert!(
                    matches!(&result, Err(AccountWorktreeFailure::Unsafe(path)) if path == base),
                    "{content:?}: {result:?}"
                );
            }
            assert_eq!(
                metadata_path(base, &[spelled, b"\n"].concat(), b"").unwrap(),
                common
            );
        }

        #[test]
        fn account_finalize_rechecks_held_common() {
            let seed = Seed::new();
            let linked = seed.temp.path().join("linked");
            seed.git(&["worktree", "add", "-b", "linked", linked.to_str().unwrap()]);
            let handle = create_account_dispatch_worktree(&linked, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&linked, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let base = &handle.base_commit;
            let check = || recheck_account_merge_state(&held, &linked, base, base).unwrap();
            assert_eq!(check(), None);

            let other = seed.temp.path().join("other.git");
            let other_path = other.to_str().unwrap();
            seed.git(&[
                "-c",
                "protocol.file.allow=always",
                "clone",
                "--bare",
                "--no-hardlinks",
                ".",
                other_path,
            ]);
            assert_eq!(
                seed.git(&["--git-dir", other_path, "rev-parse", BRANCH]),
                *base
            );
            assert_eq!(
                seed.git(&["--git-dir", other_path, "rev-parse", "linked"]),
                *base
            );
            let invoking = &held.invoking.0;
            let dispatch_pointer = held.admin.path.join("commondir");
            let invoking_pointer = invoking.join("commondir");
            for pointer in [&dispatch_pointer, &invoking_pointer] {
                let original = fs::read(pointer).unwrap();
                fs::write(pointer, format!("{other_path}\n")).unwrap();
                assert_eq!(held.admin.identity().unwrap(), handle.admin_identity);
                assert_eq!(held.common.identity().unwrap(), handle.common.1);
                held.fence
                    .at(invoking)
                    .unwrap()
                    .check_identity(held.invoking.1)
                    .unwrap();
                let result = recheck_account_merge_state(&held, &linked, base, base);
                assert!(
                    matches!(&result, Err(AccountWorktreeFailure::Unsafe(path)) if path == pointer),
                    "{result:?}"
                );
                if pointer == &dispatch_pointer {
                    let gate = account_gate_inputs(&held, &linked, base, base);
                    assert!(
                        matches!(gate, Err(AccountWorktreeFailure::Unsafe(path)) if path == *pointer)
                    );
                    let source = commit_account_source(&held, ID);
                    assert!(
                        matches!(source, Err(AccountWorktreeFailure::Unsafe(path)) if path == *pointer)
                    );
                    let status = Git {
                        tree: &held.tree.path,
                        dir: &held.admin.path,
                        home: None,
                        common: Some(&held.common.path),
                        #[cfg(test)]
                        seams: &AccountWorktreeSeams::default(),
                    }
                    .has_output("status", ["status", "--porcelain=v2", "-z"]);
                    assert!(
                        matches!(status, Err(AccountWorktreeFailure::Unsafe(path)) if path == *pointer)
                    );
                }
                fs::write(pointer, original).unwrap();
            }

            seed.git(&["commit", "--allow-empty", "-qm", "held ref moved"]);
            let moved = seed.git(&["rev-parse", "HEAD"]);
            seed.git(&["update-ref", "refs/heads/linked", &moved]);
            assert_eq!(check(), Some("main-moved"));
            seed.git(&["update-ref", "refs/heads/linked", base]);
            let dispatch_ref = format!("refs/heads/{BRANCH}");
            seed.git(&["update-ref", &dispatch_ref, &moved]);
            assert_eq!(check(), Some("dispatch-moved"));
            seed.git(&["update-ref", &dispatch_ref, base]);

            let git = Git {
                tree: &held.tree.path,
                dir: &held.admin.path,
                common: Some(&held.common.path),
                home: None,
                seams: &AccountWorktreeSeams::default(),
            };
            assert_eq!(
                git.run("config", ["config", "--get", "core.excludesFile"])
                    .unwrap(),
                b"/dev/null\n"
            );
            fs::create_dir_all(other.join("info")).unwrap();
            fs::write(other.join("info/exclude"), b"/held-dirty\n").unwrap();
            write_new(held.tree.path.join("held-dirty"), b"held work");
            assert_eq!(check(), Some("dispatch-dirty"));

            let before_commit = |command: &Command| {
                assert!(command.get_envs().any(|(key, value)| {
                    key == "GIT_COMMON_DIR" && value == Some(held.common.path.as_os_str())
                }));
            };
            let seams = AccountWorktreeSeams {
                before_source_commit: Some(&before_commit),
                ..Default::default()
            };
            let source = commit_account_source_with_seams(&held, ID, &seams).unwrap();
            assert_eq!(seed.git(&["rev-parse", BRANCH]), source);
            assert_eq!(
                seed.git(&["--git-dir", other_path, "rev-parse", BRANCH]),
                *base
            );
            assert_eq!(
                account_gate_inputs(&held, &linked, base, &source)
                    .unwrap()
                    .changed,
                ["held-dirty"]
            );
        }

        #[test]
        fn account_finalize_uses_admitted_fence() {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let owner = fs::metadata(root).unwrap().uid();
            let held =
                recheck_account_worktree_with_root_owner(root, &handle, Some(owner ^ 1)).unwrap();
            assert_ne!(held.root.fence().unwrap().owner, held.fence.owner);
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let base = &handle.base_commit;
            assert_eq!(
                recheck_account_merge_state(&held, root, base, base).unwrap(),
                None
            );
            let profile = b"[repo]\nslug = \"seed\"\n";
            write_new(root.join(".mir/repo-profile.toml"), profile);
            assert_eq!(
                read_account_profile(&held).unwrap().as_deref(),
                Some(profile.as_slice())
            );
            let reviewer = write_account_reviewer_with(&held, || Ok("{}".into()), |_| {}).unwrap();
            let persisted =
                persist_account_evidence(&held, root, ID, None, ReviewerArchive::Held(&reviewer))
                    .unwrap();
            assert_eq!(fs::read(persisted.join("reviewer.json")).unwrap(), reviewer);
        }

        #[test]
        fn account_finalize_rechecks_oversize_status() {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let _lock = lock_account_finalize(&held, Duration::ZERO)
                .unwrap()
                .unwrap();
            let base = &handle.base_commit;
            let prefix = "x".repeat(220);
            for index in 0..=METADATA_LIMIT / prefix.len() {
                write_new(held.tree.path.join(format!("{prefix}{index}")), b"");
            }
            let git = Git {
                tree: &held.tree.path,
                dir: &held.admin.path,
                common: Some(&held.common.path),
                home: None,
                seams: &AccountWorktreeSeams::default(),
            };
            let full = git.run(
                "status",
                ["status", "--porcelain=v2", "-z", "--untracked-files=all"],
            );
            assert!(matches!(full, Err(AccountWorktreeFailure::Io(error))
                if error.to_string() == "Git output exceeded limit"));
            assert_eq!(
                recheck_account_merge_state(&held, root, base, base).unwrap(),
                Some("dispatch-dirty")
            );
        }

        #[test]
        fn account_finalize_reviewer_matches_legacy_bytes() {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let legacy =
                create_dispatch_worktree(root, "legacy", "HEAD", BRIEF, Some(seed.temp.path()))
                    .unwrap();
            let dispatch = held.tree.path.join(".mir-dispatch");
            fs::remove_dir_all(&dispatch).unwrap();
            let path = dispatch.join("reviewer.json");
            let legacy_path = legacy.tree().join(".mir-dispatch/reviewer.json");

            for failed_render in [Err("renderer error".into()), Ok("{".into())] {
                let invalid = write_account_reviewer_with(&held, || failed_render, |_| {});
                assert!(matches!(invalid, Err(AccountWorktreeFailure::Evidence(_))));
            }
            assert!(!dispatch.exists());

            for passed in [true, false] {
                let evidence = ReviewEvidence {
                    passed,
                    reason: "token=fixture-reason".into(),
                    content: "Bearer fixture-content".into(),
                    provider: "fixture".into(),
                };
                let previous_inode = (!passed).then(|| {
                    fs::write(&path, "stale".repeat(100)).unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
                    fs::metadata(&path).unwrap().ino()
                });
                let rendered = render_reviewer(&evidence).unwrap();
                secure_write_contained(&legacy_path, &rendered, false).unwrap();
                write_account_reviewer(&held, &evidence).unwrap();
                let expected = format!(
                    "{{\"passed\": {passed}, \"reason\": \"token=[REDACTED]\", \
                     \"content\": \"Bearer [REDACTED]\", \"provider\": \"fixture\"}}\n"
                );
                assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
                assert_eq!(fs::read(&legacy_path.io).unwrap(), expected.as_bytes());
                let meta = fs::metadata(&path).unwrap();
                assert_eq!(meta.mode() & 0o7777, 0o600);
                if let Some(inode) = previous_inode {
                    assert_eq!(meta.ino(), inode);
                }
                assert_eq!(fs::metadata(&dispatch).unwrap().mode() & 0o7777, 0o700);
                let actual =
                    persist_account_evidence(&held, root, ID, None, ReviewerArchive::Source)
                        .unwrap();
                let persisted = persist_dispatch_artifacts(&legacy, root, None).unwrap();
                assert_eq!(
                    fs::read(actual.join("reviewer.json")).unwrap(),
                    fs::read(persisted.join("reviewer.json")).unwrap()
                );
                assert_eq!(
                    fs::read(actual.join("reviewer.json")).unwrap(),
                    expected.as_bytes()
                );
            }
        }

        #[test]
        fn account_finalize_persists_written_reviewer_bytes() {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let source = held.tree.path.join(".mir-dispatch");
            let name = "reviewer.json";
            let input = source.join(name);
            let evidence = ReviewEvidence {
                passed: true,
                reason: "token=fixture-secret".into(),
                content: String::new(),
                provider: "fixture".into(),
            };
            let substituted = br#"{"passed":false,"reason":"another verdict"}"#;
            write_new(source.join("result.json"), b"{\"ok\":true}");
            write_new(source.join("events.jsonl"), b"{\"event\":1}\n");
            write_new(source.join("dispatch-events.jsonl"), b"{\"event\":2}\n");

            for change in ["edited", "replaced", "leaf-absent", "source-absent"] {
                let written = write_account_reviewer(&held, &evidence).unwrap();
                assert_eq!(fs::read(&input).unwrap(), written, "{change}");
                match change {
                    "edited" => fs::write(&input, substituted).unwrap(),
                    "replaced" => {
                        let replacement = source.join("replacement");
                        write_new(&replacement, substituted);
                        fs::rename(replacement, &input).unwrap();
                    }
                    "leaf-absent" => fs::remove_file(&input).unwrap(),
                    "source-absent" => fs::remove_dir_all(&source).unwrap(),
                    _ => unreachable!(),
                }

                let destination = root.join("tasks/dispatch").join(change);
                let output = destination.join(name);
                let actual = persist_account_evidence_with_seam(
                    &held,
                    root,
                    change,
                    None,
                    ArchiveInputs::Fixture(ReviewerArchive::Held(&written)),
                    |path, _| {
                        assert_ne!(path, input, "{change}: reviewer source was opened");
                        assert_eq!(fs::read(&output).unwrap(), written, "{change}: write order");
                    },
                )
                .unwrap();
                assert_eq!(actual, destination);
                assert_eq!(fs::read(&output).unwrap(), written, "{change}");

                let baseline = persist_account_evidence(
                    &held,
                    root,
                    "baseline",
                    None,
                    ReviewerArchive::Source,
                )
                .unwrap();
                let siblings = |dir: &Path| {
                    let mut files = snapshot(dir);
                    files.retain(|(path, _)| path != Path::new(name));
                    files
                };
                assert_eq!(siblings(&actual), siblings(&baseline), "{change}");
                fs::remove_dir_all(baseline).unwrap();
            }

            // A supplied payload bypasses both source slot validation and rendering.
            fs::create_dir(&source).unwrap();
            fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
            fs::create_dir(&input).unwrap();
            let bytes = b"{\n  \"passed\": true\n}\n";
            let destination =
                persist_account_evidence(&held, root, ID, None, ReviewerArchive::Held(bytes))
                    .unwrap();
            assert_eq!(fs::read(destination.join(name)).unwrap(), bytes);
        }

        #[test]
        fn account_finalize_rejects_linked_reviewer() {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let mut held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let dispatch = held.tree.path.join(".mir-dispatch");
            let path = dispatch.join("reviewer.json");
            let saved = dispatch.with_extension("saved");
            let outside = seed.temp.path().join("outside");
            fs::create_dir(&outside).unwrap();
            let canary = outside.join("reviewer.json");
            write_new(&canary, b"outside");
            let evidence = ReviewEvidence {
                passed: true,
                reason: "approved".into(),
                content: String::new(),
                provider: "fixture".into(),
            };
            let assert_unsafe = |error, expected: &Path| {
                assert!(
                    matches!(&error, AccountWorktreeFailure::Unsafe(path) if path == expected),
                    "expected Unsafe({}), got {error:?}",
                    expected.display()
                );
                assert_eq!(fs::read(&canary).unwrap(), b"outside");
                assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
            };

            let before = snapshot(&dispatch);
            fs::rename(&dispatch, &saved).unwrap();
            symlink(&outside, &dispatch).unwrap();
            let invalid = write_account_reviewer_with(&held, || Ok("{".into()), |_| {});
            assert!(matches!(invalid, Err(AccountWorktreeFailure::Evidence(_))));
            assert_unsafe(
                write_account_reviewer(&held, &evidence).unwrap_err(),
                &dispatch,
            );
            assert_eq!(snapshot(&saved), before);
            fs::remove_file(&dispatch).unwrap();
            write_new(&dispatch, b"not a directory");
            assert_unsafe(
                write_account_reviewer(&held, &evidence).unwrap_err(),
                &dispatch,
            );
            assert_eq!(fs::read(&dispatch).unwrap(), b"not a directory");
            assert_eq!(snapshot(&saved), before);
            fs::remove_file(&dispatch).unwrap();
            fs::rename(&saved, &dispatch).unwrap();

            let real_descriptor =
                std::mem::replace(&mut held.root.descriptor, File::open("/dev/null").unwrap());
            let info = real_descriptor.metadata().unwrap();
            assert_unsafe(
                write_account_reviewer(&held, &evidence).unwrap_err(),
                &held.root.path,
            );
            assert_eq!(snapshot(&dispatch), before);
            held.root.descriptor = real_descriptor;

            if info.uid() != 0 {
                fs::set_permissions(&dispatch, fs::Permissions::from_mode(0o500)).unwrap();
                let result = write_account_reviewer(&held, &evidence);
                fs::set_permissions(&dispatch, fs::Permissions::from_mode(0o700)).unwrap();
                assert_unsafe(result.unwrap_err(), &path);
                assert_eq!(snapshot(&dispatch), before);
            }

            for kind in ["symlink", "hard link", "FIFO", "directory"] {
                match kind {
                    "symlink" => symlink(&canary, &path).unwrap(),
                    "hard link" => fs::hard_link(&canary, &path).unwrap(),
                    "FIFO" => fifo(&path),
                    _ => fs::create_dir(&path).unwrap(),
                }
                assert_unsafe(write_account_reviewer(&held, &evidence).unwrap_err(), &path);
                if kind == "directory" {
                    fs::remove_dir(&path).unwrap();
                } else {
                    fs::remove_file(&path).unwrap();
                }
                assert_eq!(snapshot(&dispatch), before, "{kind}");
            }

            let late = write_account_reviewer_with(
                &held,
                || render_reviewer(&evidence),
                |phase| {
                    if phase == SlotPhase::Observed {
                        write_new(&path, b"late occupant");
                    }
                },
            );
            assert!(
                matches!(late, Err(AccountWorktreeFailure::Collision(pathname)) if pathname == path)
            );
            assert_eq!(fs::read(&path).unwrap(), b"late occupant");
            let original = dispatch.join("original");
            for replacement in [true, false] {
                let error = write_account_reviewer_with(
                    &held,
                    || render_reviewer(&evidence),
                    |phase| {
                        if phase == SlotPhase::BeforeOpen {
                            fs::rename(&path, &original).unwrap();
                            if replacement {
                                write_new(&path, b"replacement");
                            }
                        }
                    },
                );
                assert_unsafe(error.unwrap_err(), &path);
                assert_eq!(fs::read(&original).unwrap(), b"late occupant");
                if replacement {
                    assert_eq!(fs::read(&path).unwrap(), b"replacement");
                    fs::remove_file(&path).unwrap();
                    fs::rename(&original, &path).unwrap();
                } else {
                    assert!(!path.exists());
                    fs::remove_file(&original).unwrap();
                }
            }
            write_new(&path, b"occupied at observation");
            let remove_at_observed = |phase| {
                if phase == SlotPhase::Observed {
                    fs::remove_file(&path).unwrap();
                }
            };
            let error = write_account_reviewer_with(
                &held,
                || render_reviewer(&evidence),
                remove_at_observed,
            )
            .unwrap_err();
            assert_unsafe(error, &path);
            assert!(!path.exists());

            let other = dispatch.join("other.json");
            write_new(&other, b"occupied at observation");
            let fence = held.fence;
            let dir = fence.at(&dispatch).unwrap();
            let result = write_evidence_file(
                &fence,
                &dir,
                "other.json",
                true,
                b"replacement".as_slice(),
                0o600,
                Into::into,
                |phase| {
                    if phase == SlotPhase::Observed {
                        fs::remove_file(&other).unwrap();
                    }
                },
            );
            assert!(matches!(
                result,
                Err(AccountWorktreeFailure::Io(error)) if error.kind() == io::ErrorKind::NotFound
            ));
            assert_eq!(snapshot(&dispatch), before);

            let moved = held.tree.path.with_extension("moved");
            fs::rename(&held.tree.path, &moved).unwrap();
            let error = write_account_reviewer_with(
                &held,
                || panic!("tree must be verified first"),
                |_| {},
            );
            assert_unsafe(error.unwrap_err(), &held.tree.path);
            assert_eq!(snapshot(&moved.join(".mir-dispatch")), before);
        }

        #[test]
        fn account_finalize_refuses_unpinned_invoking_root() {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let other = seed.temp.path().join("other");
            fs::create_dir(&other).unwrap();
            assert_eq!(
                fs::metadata(&other).unwrap().uid(),
                fs::metadata(root).unwrap().uid()
            );
            let check = |supplied: &Path| {
                let base = &handle.base_commit;
                for (caller, error) in [
                    (
                        "persist",
                        persist_account_evidence(
                            &held,
                            supplied,
                            ID,
                            None,
                            ReviewerArchive::Source,
                        )
                        .err(),
                    ),
                    (
                        "prepare",
                        prepare_account_verification_tree(&held, supplied, base).err(),
                    ),
                    (
                        "gate",
                        account_gate_inputs(&held, supplied, base, base).err(),
                    ),
                ] {
                    assert!(
                        matches!(&error, Some(AccountWorktreeFailure::Unsafe(path)) if path == supplied),
                        "{caller}: expected Unsafe({}), got {error:?}",
                        supplied.display()
                    );
                }
            };
            let before = snapshot(root);
            let registrations = snapshot(&root.join(".git/worktrees"));
            check(&other);
            assert!(snapshot(&other).is_empty());
            assert_eq!(snapshot(root), before);
            assert_eq!(snapshot(&root.join(".git/worktrees")), registrations);

            let moved = seed.temp.path().join("moved");
            fs::rename(root, &moved).unwrap();
            fs::rename(other, root).unwrap();
            check(root);
            assert!(snapshot(root).is_empty());
            assert_eq!(snapshot(&moved), before);
            assert_eq!(snapshot(&moved.join(".git/worktrees")), registrations);
        }

        #[test]
        fn account_finalize_refuses_evidence_slot_changes() {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let source = held.tree.path.join(".mir-dispatch");
            let input = source.join("reviewer.json");
            let other = source.join("other.json");
            let output = root.join("tasks/dispatch").join(ID).join("reviewer.json");
            let check = |seam: &dyn Fn(SlotPhase)| {
                let result = persist_account_evidence_with_seam(
                    &held,
                    root,
                    ID,
                    None,
                    ArchiveInputs::Fixture(ReviewerArchive::Source),
                    |path, phase| {
                        if path == input {
                            seam(phase);
                        }
                    },
                );
                assert!(
                    matches!(&result, Err(AccountWorktreeFailure::Unsafe(path)) if *path == input),
                    "expected Unsafe({}), got {result:?}",
                    input.display()
                );
                assert!(!output.exists());
            };

            write_new(&input, b"{\"original\":true}");
            fs::hard_link(&input, &other).unwrap();
            check(&|phase| {
                if phase == SlotPhase::AfterOpen {
                    fs::remove_file(&other).unwrap();
                }
            });
            assert_eq!(fs::metadata(&input).unwrap().nlink(), 2);
            fs::remove_file(&other).unwrap();

            write_new(&other, b"{\"replacement\":true}");
            check(&|phase| {
                if phase == SlotPhase::BeforeOpen {
                    fs::rename(&other, &input).unwrap();
                }
            });
            assert_eq!(fs::read(&input).unwrap(), b"{\"replacement\":true}");

            check(&|phase| {
                if phase == SlotPhase::AfterOpen {
                    fs::hard_link(&input, &other).unwrap();
                }
            });
            assert_eq!(fs::metadata(&input).unwrap().nlink(), 2);

            fs::remove_file(&other).unwrap();
            check(&|phase| {
                if phase == SlotPhase::BeforeOpen {
                    fs::rename(&input, &other).unwrap();
                    symlink(&other, &input).unwrap();
                }
            });
            check(&|_| panic!("a slot observed as a symlink must be rejected before open"));
            fs::remove_file(&input).unwrap();
            fifo(&input);
            check(&|_| panic!("a slot observed as a FIFO must be rejected before open"));
        }

        #[test]
        fn account_dispatch_refuses_non_file_local_profile() {
            for kind in ["unreadable directory", "directory", "fifo"] {
                let seed = Seed::new();
                let mir = seed.root.join(".mir");
                fs::create_dir_all(&mir).unwrap();
                let profile = mir.join("repo-profile.toml");
                if kind == "fifo" {
                    fifo(&profile);
                } else {
                    fs::create_dir(&profile).unwrap();
                }
                if kind == "unreadable directory" {
                    fs::set_permissions(&profile, fs::Permissions::from_mode(0o000)).unwrap();
                }
                let seams = AccountWorktreeSeams::default();
                let result = allocate_account_worktree(&seed.root, ID, BRIEF, &seams);
                if kind == "unreadable directory" {
                    fs::set_permissions(&profile, fs::Permissions::from_mode(0o700)).unwrap();
                }
                let error = result.unwrap_err();
                assert!(
                    matches!(&error.cause, AccountWorktreeFailure::Unsafe(path) if *path == profile),
                    "{kind}: {error:?}"
                );
            }
        }

        #[test]
        fn account_finalize_checks_file_fence_after_open() {
            let seed = Seed::new();
            let dir = seed.temp.path().join("slot");
            fs::create_dir(&dir).unwrap();
            let leaf = dir.join("leaf");
            write_new(&leaf, b"leaf");
            let info = fs::metadata(&leaf).unwrap();
            let held = Directory {
                path: dir.clone(),
                descriptor: File::open(&dir).unwrap(),
                creation: None,
                #[cfg(test)]
                observed_owner: None,
            };
            for (owner, device) in [(info.uid() ^ 1, info.dev()), (info.uid(), info.dev() ^ 1)] {
                let fence = Fences {
                    owner,
                    device,
                    foreign_device: None,
                };
                let entry = held.child("leaf").unwrap();
                let result = open_regular_slot(
                    &entry,
                    &leaf,
                    Some(&fence),
                    Parent::open_file,
                    Into::into,
                    |_| {},
                );
                assert!(
                    matches!(&result, Err(AccountWorktreeFailure::Unsafe(path)) if *path == leaf),
                    "{owner} {device}: {result:?}"
                );
            }
        }

        #[test]
        fn account_dispatch_preserves_existing_evidence_open_error() {
            let seed = Seed::new();
            seed.tracked_evidence();
            let outside = seed.temp.path().join("canary");
            write_new(&outside, b"unchanged");
            let swap = |tree: &Path| {
                let brief = tree.join(".mir-dispatch/brief.md");
                fs::remove_file(&brief).unwrap();
                symlink(&outside, brief).unwrap();
            };
            let seams = AccountWorktreeSeams {
                before_evidence: Some(&swap),
                ..Default::default()
            };
            let error = allocate_account_worktree(&seed.root, ID, BRIEF, &seams).unwrap_err();
            assert!(
                matches!(&error.cause, AccountWorktreeFailure::Io(e) if e.raw_os_error() == Some(libc::ELOOP)),
                "{error:?}"
            );
            assert_eq!(fs::read(&outside).unwrap(), b"unchanged");
        }

        #[test]
        fn account_finalize_evidence_matches_legacy_bytes() {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let legacy =
                create_dispatch_worktree(root, "legacy", "HEAD", BRIEF, Some(seed.temp.path()))
                    .unwrap();
            let source = held.tree.path.join(".mir-dispatch");
            let brief = "hello token=private-value\npassword=private\nBearer private-value\n\
                -----BEGIN PRIVATE KEY-----\nbody\n-----END PRIVATE KEY-----\n\
                sk-proj-abcdefghijklmnop ghp_abcdefghijklmnopqrstuvwxyz xoxb-abcdefghijklmnop \
                AKIAABCDEFGHIJKLMNOP AIzaabcdefghijklmnopqrstuvwxyz\n";
            let inputs = [
                ("reviewer.json", "{\n  \"ok\": true\n}"),
                ("brief.md", brief),
                ("status.json", "{\n  \"state\": \"created\"\n}"),
                (
                    "result.json",
                    "{\n  \"token\": \"private-value\",\n  \"ok\": true,\n  \"nested\": [\"Bearer private-value\"]\n}",
                ),
                (
                    "events.jsonl",
                    "{\"password\":\"private-value\"}\n\n{\"text\":\"normal\"}\n",
                ),
                ("dispatch-events.jsonl", "{\"api_key\":\"private-value\"}\n"),
            ];
            for (name, text) in inputs {
                fs::write(source.join(name), text).unwrap();
                fs::write(legacy.path.join(".mir-dispatch").join(name), text).unwrap();
            }
            let actual =
                persist_account_evidence(&held, root, ID, None, ReviewerArchive::Source).unwrap();
            assert_eq!(actual, root.join("tasks/dispatch").join(ID));
            for dir in actual.ancestors().take(3) {
                assert_eq!(fs::metadata(dir).unwrap().mode() & 0o7777, 0o700);
            }
            let old_brief = actual.join("brief.md");
            fs::write(&old_brief, "stale".repeat(100)).unwrap();
            fs::set_permissions(&old_brief, fs::Permissions::from_mode(0o644)).unwrap();
            persist_account_evidence(&held, root, ID, None, ReviewerArchive::Source).unwrap();
            let expected = persist_dispatch_artifacts(&legacy, root, None).unwrap();
            let names = |dir| {
                fs::read_dir(dir)
                    .unwrap()
                    .map(|e| e.unwrap().file_name())
                    .collect::<std::collections::BTreeSet<_>>()
            };
            assert_eq!(names(&actual), names(&expected));
            assert_eq!(names(&actual).len(), inputs.len());
            for (name, _) in inputs {
                let file = actual.join(name);
                assert_eq!(
                    fs::read(&file).unwrap(),
                    fs::read(expected.join(name)).unwrap(),
                    "{name}"
                );
                assert_eq!(fs::metadata(file).unwrap().mode() & 0o7777, 0o600, "{name}");
            }
            fs::rename(&source, source.with_extension("saved")).unwrap();
            let empty =
                persist_account_evidence(&held, root, "empty", None, ReviewerArchive::Source)
                    .unwrap();
            assert_eq!(empty, root.join("tasks/dispatch/empty"));
            assert!(names(&empty).is_empty());
        }

        #[test]
        fn account_finalize_rejects_linked_evidence() {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            let persist =
                || persist_account_evidence(&held, root, ID, None, ReviewerArchive::Source);
            let source = held.tree.path.join(".mir-dispatch");
            let outside = seed.temp.path().join("outside");
            fs::create_dir(&outside).unwrap();
            let canary = outside.join("result.json");
            write_new(&canary, b"{\"outside\":true}");
            assert!(matches!(
                persist_account_evidence(&held, root, ID, Some(&outside), ReviewerArchive::Source),
                Err(AccountWorktreeFailure::Compatibility(_))
            ));
            assert!(matches!(
                persist_account_evidence(&held, root, "../escape", None, ReviewerArchive::Source),
                Err(AccountWorktreeFailure::Evidence(Error::Invalid(_)))
            ));
            assert!(!root.join("tasks").exists());
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);

            let input = source.join("result.json");
            write_new(&input, b"{\"initial\":true}");
            let destination = persist().unwrap();
            let output = destination.join("result.json");
            let previous = snapshot(&destination);
            let assert_unsafe = |error: AccountWorktreeFailure, path: &Path| {
                assert!(
                    matches!(&error, AccountWorktreeFailure::Unsafe(actual) if actual == path),
                    "expected Unsafe({}), got {error:?}",
                    path.display()
                );
            };
            let assert_outside = || {
                assert_eq!(fs::read(&canary).unwrap(), b"{\"outside\":true}");
                assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
            };
            let refuse = |path: &Path| {
                assert_unsafe(persist().unwrap_err(), path);
                assert_outside();
            };
            // Use real descriptors and vary the expected metadata without chown or mounts.
            let info = fs::metadata(root).unwrap();
            for (owner, device) in [(info.uid() ^ 1, info.dev()), (info.uid(), info.dev() ^ 1)] {
                let fence = Fences {
                    owner,
                    device,
                    foreign_device: None,
                };
                assert_unsafe(fence.at(&destination).err().unwrap(), &destination);
                for path in [&input, &output] {
                    assert_unsafe(
                        regular_file(path, &fs::metadata(path).unwrap(), Some(&fence)).unwrap_err(),
                        path,
                    );
                }
            }
            fs::remove_file(source.join("brief.md")).unwrap();
            fs::remove_file(source.join("status.json")).unwrap();
            let file = parent(Path::new("/"), &input).unwrap().open_file().unwrap();
            assert!(Parent::is_nonblocking(&file).unwrap());
            fs::remove_file(&input).unwrap();
            for kind in ["symlink", "hard link", "directory", "fifo"] {
                match kind {
                    "symlink" => symlink(&canary, &input).unwrap(),
                    "hard link" => fs::hard_link(&canary, &input).unwrap(),
                    "directory" => fs::create_dir(&input).unwrap(),
                    _ => fifo(&input),
                }
                refuse(&input);
                if kind == "directory" {
                    fs::remove_dir(&input)
                } else {
                    fs::remove_file(&input)
                }
                .unwrap();
                assert_eq!(snapshot(&destination), previous);
            }
            for path in [
                source.clone(),
                root.join("tasks"),
                root.join("tasks/dispatch"),
                destination.clone(),
            ] {
                let saved = path.with_extension("saved");
                fs::rename(&path, &saved).unwrap();
                symlink(&outside, &path).unwrap();
                refuse(&path);
                fs::remove_file(&path).unwrap();
                write_new(&path, b"not a directory");
                refuse(&path);
                assert_eq!(fs::read(&path).unwrap(), b"not a directory");
                fs::remove_file(&path).unwrap();
                fs::rename(saved, path).unwrap();
                assert_eq!(snapshot(&destination), previous);
            }
            write_new(&input, b"{\"replacement\":true}");
            let saved = output.with_extension("saved");
            fs::rename(&output, &saved).unwrap();
            for kind in ["symlink", "hard link", "fifo"] {
                match kind {
                    "symlink" => symlink(&canary, &output).unwrap(),
                    "hard link" => fs::hard_link(&canary, &output).unwrap(),
                    _ => fifo(&output),
                }
                let _reader = (kind == "fifo").then(|| {
                    fs::OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NONBLOCK)
                        .open(&output)
                        .unwrap()
                });
                refuse(&output);
                fs::remove_file(&output).unwrap();
                fs::rename(&saved, &output).unwrap();
                assert_eq!(snapshot(&destination), previous);
                fs::rename(&output, &saved).unwrap();
            }
            fs::rename(saved, &output).unwrap();
            // A later file must remain untouched when rendering an earlier file fails.
            let later = source.join("dispatch-events.jsonl");
            write_new(&later, b"{}");
            for (name, invalid) in [
                ("result.json", &b"{"[..]),
                ("events.jsonl", b"{}\n{"),
                ("result.json", b"\xff"),
            ] {
                let target = destination.join(name);
                fs::write(&target, b"keep").unwrap();
                fs::write(source.join(name), invalid).unwrap();
                let error = persist().unwrap_err();
                if invalid == b"\xff" {
                    assert!(
                        matches!(error, AccountWorktreeFailure::Io(e) if e.kind() == io::ErrorKind::InvalidData)
                    );
                } else {
                    assert!(
                        matches!(error, AccountWorktreeFailure::Evidence(_)),
                        "{name}: {error:?}"
                    );
                }
                assert_eq!(fs::read(target).unwrap(), b"keep", "{name}");
                assert!(!destination.join("dispatch-events.jsonl").exists());
                fs::remove_file(source.join(name)).unwrap();
            }
        }
    }

    pub(super) struct AccountGateInputs {
        pub(super) changed: Vec<String>,
        pub(super) secrets: Vec<String>,
    }

    fn read_account_profile(held: &RecheckedWorktree) -> AccountResult<Option<Vec<u8>>> {
        use AccountWorktreeFailure::{Io, Unsafe};
        let root = &held.root;
        let fence = &held.fence;
        let Some(mir) = fence
            .admit_child(Some(root), ".mir")
            .map_err(|_| Unsafe(root.path.join(".mir")))?
        else {
            return Ok(None);
        };
        let name = "repo-profile.toml";
        let path = mir.path.join(name);
        let mut file = match open_regular_slot(
            &mir.child(name)?,
            &path,
            Some(fence),
            Parent::open_file,
            |_| Unsafe(path.clone()),
            #[cfg(test)]
            |_| {},
        ) {
            Ok(file) => file,
            Err(Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Unsafe(path)),
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    pub(super) struct VerificationTree {
        pub(super) tree: Directory,
        pub(super) admin: Directory,
    }

    impl VerificationTree {
        pub(super) fn registration(&self) -> AccountRegistration<'_> {
            AccountRegistration {
                tree: &self.tree,
                admin: &self.admin,
                branch: None,
            }
        }
    }

    pub(super) fn verify_account_attempt(
        held: &RecheckedWorktree,
        root: &Path,
        source: &str,
        ids: &[&str],
        verifiers: &[VerifiedAccountVerifier],
        timeout: Option<Duration>,
        groups: &mut AttemptGroups,
    ) -> AccountResult<String> {
        verify_account_attempt_with(
            held,
            root,
            source,
            ids,
            verifiers,
            timeout,
            groups,
            #[cfg(test)]
            &AccountWorktreeSeams::default(),
            #[cfg(test)]
            |_| {},
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn verify_account_attempt_with(
        held: &RecheckedWorktree,
        root: &Path,
        source: &str,
        ids: &[&str],
        verifiers: &[VerifiedAccountVerifier],
        timeout: Option<Duration>,
        groups: &mut AttemptGroups,
        #[cfg(test)] seams: &AccountWorktreeSeams<'_>,
        #[cfg(test)] before_create: impl FnMut(&str),
    ) -> AccountResult<String> {
        if dispatch_is_dirty(
            held,
            source,
            #[cfg(test)]
            seams,
        )? {
            return Ok("dispatch-dirty".into());
        }
        let tree = prepare_account_verification_tree(held, root, source)?;
        let outcome = verify_account_source(
            &tree,
            ids,
            verifiers,
            &held.scratch.path,
            timeout,
            groups,
            #[cfg(test)]
            before_create,
        );
        let Some(proof) = groups.proof(held) else {
            return Ok("group-unconfirmed".into());
        };
        if !matches!(
            remove_account_registration(held, tree.registration(), Some(proof)),
            Ok(RegistrationRemoval::Removed)
        ) {
            return Ok("verification-cleanup-failed".into());
        }
        match outcome.map_err(AccountWorktreeFailure::Verifier)? {
            Some((Verification::Timeout, _)) => Ok("verification-timeout".into()),
            Some((Verification::Failed, id)) => Ok(format!("verification-failed:{id}")),
            _ if dispatch_is_dirty(
                held,
                source,
                #[cfg(test)]
                seams,
            )? =>
            {
                Ok("dispatch-dirty".into())
            }
            _ => Ok("approved".into()),
        }
    }

    pub(super) fn verify_account_source<'a>(
        tree: &VerificationTree,
        ids: &[&'a str],
        verifiers: &[VerifiedAccountVerifier],
        scratch: &Path,
        timeout: Option<Duration>,
        groups: &mut AttemptGroups,
        #[cfg(test)] mut before_create: impl FnMut(&str),
    ) -> std::result::Result<Option<(Verification, &'a str)>, DispatchGateError> {
        if ids.is_empty() || ids.len() != verifiers.len() {
            return Err(DispatchGateError::Compatibility);
        }
        for (&id, verifier) in ids.iter().zip(verifiers) {
            tree.tree.verify().map_err(|_| DispatchGateError::Scope)?;
            tree.admin.verify().map_err(|_| DispatchGateError::Scope)?;
            let run = run_account_verifier_with(
                verifier,
                &tree.tree.path,
                scratch,
                timeout,
                #[cfg(test)]
                &mut before_create,
            );
            groups.record_verifier(&run);
            let (result, _) = run.map_err(|error| match error {
                AccountVerifierError::BeforeSpawn(source)
                | AccountVerifierError::AfterSpawn(source) => source,
            })?;
            match result {
                Verification::Success => {}
                Verification::Timeout | Verification::Failed => return Ok(Some((result, id))),
            }
        }
        Ok(None)
    }

    pub(super) fn prepare_account_verification_tree(
        held: &RecheckedWorktree,
        root: &Path,
        source: &str,
    ) -> AccountResult<VerificationTree> {
        prepare_account_verification_tree_with_seams(
            held,
            root,
            source,
            #[cfg(test)]
            &AccountWorktreeSeams::default(),
        )
    }

    pub(super) fn prepare_account_verification_tree_with_seams(
        held: &RecheckedWorktree,
        root: &Path,
        source: &str,
        #[cfg(test)] seams: &AccountWorktreeSeams<'_>,
    ) -> AccountResult<VerificationTree> {
        held.verify_root(root)?;
        let path = held.scratch.path.join("verify");
        held.scratch.verify()?;
        if exists(&held.scratch.child("verify")?)? {
            return Err(AccountWorktreeFailure::Collision(path));
        }
        let scratch = held.scratch.descriptor.metadata()?;
        let fence = Fences {
            device: scratch.dev(),
            owner: scratch.uid(),
            #[cfg(test)]
            foreign_device: None,
            #[cfg(not(test))]
            lifetime: std::marker::PhantomData,
        };
        let home = fence.at(&held.scratch.path.join("home"))?;
        held.common.verify()?;
        let profile = read_account_profile(held)?;
        // Git will interpret this slot again when the common directory is its git-dir.
        if exists(&held.common.child("commondir")?)? {
            return Err(AccountWorktreeFailure::Unsafe(
                held.common.path.join("commondir"),
            ));
        }
        Git {
            tree: root,
            dir: &held.common.path,
            common: None,
            home: Some(&home.path),
            #[cfg(test)]
            seams,
        }
        .run(
            "worktree add",
            "-c gc.auto=0 -c maintenance.auto=false worktree add -q --detach --"
                .split_ascii_whitespace()
                .map(OsStr::new)
                .chain([path.as_os_str(), OsStr::new(source)]),
        )?;
        #[cfg(test)]
        if let Some(after_add) = seams.after_add {
            after_add(&path);
        }
        let unsafe_path = |path| move |_| AccountWorktreeFailure::Unsafe(path);
        let check = || {
            let tree = fence.at(&path)?;
            let marker = tree.read(".git")?;
            let admin_path = metadata_path(&path, &marker, b"gitdir: ")?;
            let common = &held.common.path;
            if admin_path.parent() != Some(common.join("worktrees").as_path()) {
                return Err(AccountWorktreeFailure::Unsafe(admin_path));
            }
            let admin = fence.at(&admin_path)?;
            check_registration_marker(&tree, &admin, &marker)?;
            check_git_inputs(common, &admin_path, None, None)?;
            if admin.read("HEAD")? != format!("{source}\n").as_bytes() {
                return Err(AccountWorktreeFailure::Unsafe(admin_path.join("HEAD")));
            }
            Ok(VerificationTree { tree, admin })
        };
        let verify = check().map_err(unsafe_path(path))?;
        if let Some(bytes) = profile {
            let tree = &verify.tree;
            let mir = fence
                .admit_child(Some(tree), ".mir")
                .and_then(|dir| fence.ensure(tree, ".mir", dir, &mut Vec::new()))
                .map_err(unsafe_path(tree.path.join(".mir")))?;
            let name = "repo-profile.toml";
            let write_profile = || {
                let existed = exists(&mir.child(name)?)?;
                write_evidence_file(
                    &fence,
                    &mir,
                    name,
                    existed,
                    &bytes[..],
                    0o600,
                    Into::into,
                    #[cfg(test)]
                    |_| {},
                )
            };
            write_profile().map_err(unsafe_path(mir.path.join(name)))?;
        }
        Ok(verify)
    }

    pub(super) fn account_gate_inputs(
        held: &RecheckedWorktree,
        root: &Path,
        base: &str,
        source: &str,
    ) -> AccountResult<AccountGateInputs> {
        held.verify_root(root)?;
        let profile = read_account_profile(held)?.unwrap_or_default();
        let secrets = executor_verifier::parse_secret_patterns(
            std::str::from_utf8(&profile).unwrap_or_default(),
        );
        let git = Git {
            tree: &held.tree.path,
            dir: &held.admin.path,
            common: Some(&held.common.path),
            home: Some(&held.scratch.path.join("home")),
            #[cfg(test)]
            seams: &AccountWorktreeSeams::default(),
        };
        let bytes = git.run(
            "diff-tree",
            [
                "diff-tree",
                "-r",
                "--no-renames",
                "--name-only",
                "-z",
                "--ignore-submodules=none",
                base,
                source,
                "--",
            ],
        )?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| AccountWorktreeFailure::Compatibility("non-UTF-8 Git path"))?;
        let changed = text
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect();
        Ok(AccountGateInputs { changed, secrets })
    }

    pub(super) fn account_gate_reason(
        inputs: &AccountGateInputs,
        options: &GateOptions,
        verifier_count: usize,
    ) -> AccountResult<Option<String>> {
        if options.allow_harness_self_modify {
            return Err(AccountWorktreeFailure::Compatibility(
                "harness self-modification",
            ));
        }
        executor_verifier::gate_path_reason(
            &inputs.changed,
            options.expect_changes,
            false,
            &inputs.secrets,
            &options.allowlist,
            verifier_count > 0,
        )
        .map_err(AccountWorktreeFailure::Gate)
    }

    pub fn recheck_account_worktree<'a>(
        root: &Path,
        handle: &'a CheckedWorktree,
    ) -> AccountResult<RecheckedWorktree<'a>> {
        recheck_account_worktree_with_root_owner(
            root,
            handle,
            #[cfg(test)]
            None,
        )
    }

    fn recheck_account_worktree_with_root_owner<'a>(
        root: &Path,
        handle: &'a CheckedWorktree,
        #[cfg(test)] observed_owner: Option<u32>,
    ) -> AccountResult<RecheckedWorktree<'a>> {
        let unsafe_path = |path: &Path| AccountWorktreeFailure::Unsafe(path.to_owned());
        let root_dir = Directory {
            path: root.to_owned(),
            descriptor: parent(Path::new("/"), root)
                .and_then(|entry| entry.open_file())
                .map_err(|_| unsafe_path(root))?,
            creation: None,
            #[cfg(test)]
            observed_owner,
        };
        root_dir.verify().map_err(|_| unsafe_path(root))?;
        let fence = Fences {
            owner: current_uid(root)?,
            ..root_dir.fence()?
        };
        let open = |path: &Path| fence.at(path).map_err(|_| unsafe_path(path));
        let id = handle.path.file_name().ok_or_else(|| unsafe_path(root))?;
        let tree = open(&root.join(".mir/dispatch-worktrees").join(id))?;
        tree.check_identity(handle.identities.0)?;
        let scratch = open(&root.join(".mir/dispatch-verify").join(id))?;
        scratch.check_identity(handle.identities.1)?;
        let (common, invoking, _invoking_identity) =
            checkout_metadata(&fence, &root_dir, Some(handle))?;
        common.check_identity(handle.common.1)?;
        let admin = open(&common.path.join("worktrees").join(id))?;
        admin.check_identity(handle.admin_identity)?;
        check_registration(&tree, &admin).map_err(|_| unsafe_path(&tree.path))?;
        check_git_inputs(&common.path, &invoking, None, Some(&admin.path)).map_err(|error| {
            match error {
                AccountWorktreeFailure::Unsafe(_) | AccountWorktreeFailure::Collision(_) => error,
                _ => unsafe_path(&common.path),
            }
        })?;
        check_git_parents(&fence, &common).map_err(|(path, _)| unsafe_path(&path))?;
        let mut git = Git {
            tree: root,
            dir: &invoking,
            common: None,
            home: None,
            #[cfg(test)]
            seams: &AccountWorktreeSeams::default(),
        };
        let config = common.path.join("config");
        check_config(&git, &common).map_err(|error| match error {
            AccountWorktreeFailure::Compatibility(UNSUPPORTED_SIGNING) => error,
            _ => unsafe_path(&config),
        })?;
        git.tree = &tree.path;
        git.dir = &admin.path;
        let refname = format!("refs/heads/{}", handle.branch);
        git.check_linked_head(&refname)
            .map_err(|_| unsafe_path(&tree.path))?;
        // The recorded base commit fixes the object format of the attempt.
        let format: &[u8] = if handle.base_commit.len() == 64 {
            b"sha256\n"
        } else {
            b"sha1\n"
        };
        if git
            .run(
                "rev-parse format",
                ["rev-parse", "--show-object-format=storage"],
            )
            .map_err(|_| unsafe_path(&config))?
            != format
        {
            return Err(unsafe_path(&config));
        }
        git.run("show-ref", ["show-ref", "--exists", &refname])
            .map_err(|_| unsafe_path(&common.path.join(&refname)))?;
        Ok(RecheckedWorktree {
            root: root_dir,
            fence,
            invoking: (invoking, _invoking_identity),
            tree,
            admin,
            scratch,
            scratch_identity: handle.identities.1,
            tree_identity: handle.identities.0,
            provider_dirs: &handle.provider_dirs,
            brief: &handle.brief,
            common,
            branch: &handle.branch,
            base_commit: &handle.base_commit,
        })
    }

    pub(super) fn create_source_index(path: &Path) -> io::Result<File> {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    }

    fn stage_source_tree(
        git: &Git<'_>,
        scratch: &Directory,
        before: &str,
    ) -> AccountResult<String> {
        scratch.verify()?;
        // Own the index and any lock left by a failed Git command.
        let private = tempfile::Builder::new()
            .prefix("source-index-")
            .tempdir_in(&scratch.path)?;
        let index = private.path().join("index");
        let result = (|| {
            create_source_index(&index)?;
            let run = |action, args: &[&str]| {
                git.run_with_env(
                    action,
                    ["-c", "core.splitIndex=false"]
                        .into_iter()
                        .chain(args.iter().copied()),
                    &[("GIT_INDEX_FILE", index.as_os_str())],
                )
            };
            run("read-tree", &["read-tree", before])?;
            run("add", &["add", "-A"])?;
            run("reset", &["reset", "-q", before, "--", ".mir-dispatch"])?;
            Ok(git_oid(run("write-tree", &["write-tree"])?))
        })();
        let residue = private.path().to_owned();
        private
            .close()
            .map_err(|_| AccountWorktreeFailure::Unsafe(residue))?;
        result
    }

    fn git_oid(output: Vec<u8>) -> String {
        // These plumbing commands emit one hexadecimal object ID on success.
        String::from_utf8_lossy(&output).trim_end().to_owned()
    }

    pub(super) fn check_source_tree(git: &Git<'_>, base: &str, staged: &str) -> AccountResult<()> {
        let runtime = |tree| git.run("ls-tree", ["ls-tree", "-z", tree, "--", ".mir-dispatch"]);
        if runtime(staged)? != runtime(base)? {
            return Err(AccountWorktreeFailure::Unsafe(
                git.tree.join(".mir-dispatch"),
            ));
        }
        let entries = |tree| git.run("ls-tree", ["ls-tree", "-rz", tree]);
        let old = entries(base)?;
        let old_links: std::collections::HashSet<_> = old
            .split(|&byte| byte == 0)
            .filter(|entry| entry.starts_with(b"160000 "))
            .collect();
        let new = entries(staged)?;
        for entry in new.split(|&byte| byte == 0) {
            if entry.starts_with(b"160000 ") && !old_links.contains(entry) {
                let path = entry
                    .splitn(2, |&byte| byte == b'\t')
                    .nth(1)
                    .ok_or_else(|| AccountWorktreeFailure::Unsafe(git.tree.to_owned()))?;
                return Err(AccountWorktreeFailure::Unsafe(
                    git.tree.join(OsStr::from_bytes(path)),
                ));
            }
        }
        Ok(())
    }

    pub(super) fn check_source_commit(
        git: &Git<'_>,
        before: &str,
        after: &str,
        refname: &str,
    ) -> AccountResult<()> {
        let unsafe_tree = || AccountWorktreeFailure::Unsafe(git.tree.to_owned());
        let object = git
            .run("cat-file", ["cat-file", "commit", after])
            .map_err(|_| unsafe_tree())?;
        let parents = object
            .split(|&byte| byte == b'\n')
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.strip_prefix(b"parent "));
        if !parents.eq([before.as_bytes()]) || git.check_linked_head(refname).is_err() {
            return Err(unsafe_tree());
        }
        Ok(())
    }

    pub(super) fn commit_account_source(
        held: &RecheckedWorktree,
        id: &str,
    ) -> AccountResult<String> {
        commit_account_source_with_seams(
            held,
            id,
            #[cfg(test)]
            &AccountWorktreeSeams::default(),
        )
    }

    pub(super) fn commit_account_source_with_seams(
        held: &RecheckedWorktree,
        id: &str,
        #[cfg(test)] seams: &AccountWorktreeSeams<'_>,
    ) -> AccountResult<String> {
        let home = held.scratch.path.join("home");
        let git = Git {
            tree: &held.tree.path,
            dir: &held.admin.path,
            common: Some(&held.common.path),
            home: Some(&home),
            #[cfg(test)]
            seams,
        };
        let refname = format!("refs/heads/{}", held.branch);
        let commit_ref = format!("{refname}^{{commit}}");
        let ref_oid = || {
            git.run("rev-parse dispatch", ["rev-parse", "--verify", &commit_ref])
                .map(git_oid)
        };
        let unsafe_tree = || AccountWorktreeFailure::Unsafe(git.tree.to_owned());
        let check_head = || git.check_linked_head(&refname).map_err(|_| unsafe_tree());
        let before = ref_oid()?;
        check_head()?;
        let tree = stage_source_tree(&git, &held.scratch, &before)?;
        let base_tree = git_oid(git.run(
            "rev-parse tree",
            ["rev-parse", "--verify", &format!("{before}^{{tree}}")],
        )?);
        #[cfg(test)]
        if let Some(after_stage) = seams.after_source_stage {
            after_stage();
        }
        if tree == base_tree {
            check_head()?;
            if ref_oid()? != before {
                return Err(unsafe_tree());
            }
            return Ok(before);
        }

        check_source_tree(&git, &base_tree, &tree)?;
        let mut scan = AccountScan::new();
        let branch_logs = held.common.path.join("logs/refs/heads/mir-dispatch");
        let branch_leaf = held
            .branch
            .strip_prefix("mir-dispatch/")
            .ok_or_else(unsafe_tree)?;
        check_git_files(&branch_logs, GitFiles::Named(&[branch_leaf]), &mut scan)?;
        check_git_files(
            &held.admin.path.join("logs"),
            GitFiles::Named(&["HEAD"]),
            &mut scan,
        )?;
        // The dispatch index is installed after the ref moves: refuse a slot it cannot take.
        check_index_slot(&held.admin.path, &mut scan)?;

        let message = format!("mir-dispatch {id}");
        let after = git_oid(git.run_with_env(
            "commit-tree",
            [
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
                "-c",
                "i18n.commitEncoding=UTF-8",
                "commit-tree",
                &tree,
                "-p",
                &before,
                "-m",
                &message,
            ],
            &[
                ("GIT_AUTHOR_NAME", OsStr::new("Mir Dispatch")),
                ("GIT_AUTHOR_EMAIL", OsStr::new("mir-dispatch@invalid")),
                ("GIT_COMMITTER_NAME", OsStr::new("Mir Dispatch")),
                ("GIT_COMMITTER_EMAIL", OsStr::new("mir-dispatch@invalid")),
            ],
        )?);
        check_source_commit(&git, &before, &after, &refname)?;
        git.run(
            "update-ref",
            [
                "update-ref",
                "--no-deref",
                "-m",
                &message,
                &refname,
                &after,
                &before,
            ],
        )?;
        check_head()?;
        git.run(
            "read-tree",
            ["-c", "core.splitIndex=false", "read-tree", &after],
        )?;
        Ok(after)
    }
}

#[cfg(all(test, unix))]
#[allow(dead_code)]
pub(crate) mod account_worktree_fixture {
    include!("../tests/account_worktree.rs");
}

#[cfg(all(test, unix))]
#[path = "executor_worktree_finalize_tests.rs"]
mod account_finalize_tests;

#[cfg(all(test, unix))]
mod account_worktree_tests {
    use super::{account_worktree::*, account_worktree_fixture as fixture, *};
    use crate::executor_verifier::{AttemptGroups, GateOptions, Verification, evaluate_merge_gate};
    use fixture::{BRANCH, BRIEF, ID, Seed, snapshot, write_new};
    use std::cell::Cell;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    pub(super) fn attempt_groups(held: &RecheckedWorktree) -> AttemptGroups {
        AttemptGroups::new(fixture_provider_witness(), held)
    }

    pub(super) fn fixture_provider_witness() -> crate::executor_verifier::ProviderGroupConfirmed {
        use crate::executor_verifier::confirm_account_provider_group;
        use std::{os::unix::process::CommandExt, process::Stdio};

        let mut child = Command::new("/bin/sh")
            .args(["-c", "read unused"])
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        confirm_account_provider_group(&mut child).unwrap()
    }

    #[test]
    fn account_finalize_refuses_split_index_before_verification() {
        use crate::account_executor::admit_account_verifiers;
        use crate::executor_verifier::account_verifier_tests::{Fixture, local};
        use serde_json::json;

        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let fixture = Fixture::new();
        fixture.compile("pass", "int main(void) { return 0; }");
        let ids = ["pass"];
        let config = local(json!({"verifiers": {"pass": [fixture.path("pass")]}}));
        let verifiers = admit_account_verifiers(&fixture.home, &config, &ids).unwrap();
        let mut groups = attempt_groups(&held);
        let before = snapshot(&handle.scratch);
        seed.git_text(Some(&handle.path), &["update-index", "--split-index"]);
        let shared = seed.git_text(
            Some(&handle.path),
            &["rev-parse", "--path-format=absolute", "--shared-index-path"],
        );

        let actual = verify_account_attempt(
            &held,
            &seed.root,
            &handle.base_commit,
            &ids,
            &verifiers,
            None,
            &mut groups,
        );
        assert!(
            matches!(&actual, Err(AccountWorktreeFailure::Unsafe(path))
            if path == Path::new(&shared)),
            "{actual:?}"
        );
        assert_eq!(snapshot(&handle.scratch), before);
        assert!(!handle.scratch.join("verify").exists());
        assert!(!seed.root.join(".git/worktrees/verify").exists());
    }

    #[test]
    fn account_finalize_verification_cleanup_precedes_review() {
        use crate::account_executor::{DispatchGateError, admit_account_verifiers};
        use crate::executor_verifier::account_verifier_tests::{Fixture, local};
        use serde_json::json;
        use std::time::Duration;

        let control = Seed::new();
        let mode_path = control.temp.path().join("mode");
        let dispatch_path = control.temp.path().join("dispatch");
        let trace = control.temp.path().join("trace");
        let fixture = Fixture::new();
        let ids = ["z-first", "a-second"];
        let script = r#"set -e
read -r mode < "$1"
read -r dispatch < "$2"
printf '%s\n' "$4" >> "$3"
case "$4:$mode" in
  z-first:fail) exit 1;;
  z-first:timeout) exec /bin/sleep 30;;
  z-first:locked) /usr/bin/git worktree lock "$PWD"; touch "$dispatch/dirty"; exit 1;;
  z-first:broken) rm .git; exit 1;;
  z-first:dirty-after) touch "$dispatch/dirty";;
  z-first:fail-dirty) touch "$dispatch/dirty"; exit 1;;
  z-first:split-after) /usr/bin/git -C "$dispatch" update-index --split-index;;
  z-first:later-pre-spawn*)
    case "$mode" in
      later-pre-spawn-locked) /usr/bin/git worktree lock "$PWD";;
      later-pre-spawn-broken) rm .git;;
    esac
    mv "$5" "$5.saved";;
esac
"#;
        let second = fixture.path(ids[1]);
        let saved_second = second.with_extension("saved");
        for id in ids {
            fixture.compile(id, &format!(
                "#include <unistd.h>\nint main(void) {{ return execl(\"/bin/sh\", \"sh\", \"-c\", {}, \"verify\", {}, {}, {}, \"{id}\", {}, (char *)0); }}",
                json!(script), json!(mode_path), json!(dispatch_path), json!(trace), json!(second),
            ));
        }
        let config = json!({"verifiers": {
            "z-first": [fixture.path(ids[0])], "a-second": [fixture.path(ids[1])]
        }});
        let verifiers =
            admit_account_verifiers(&fixture.home, &local(config.clone()), &ids).unwrap();
        for (mode, expected, runs, retained) in [
            ("pass", "approved", 2, false),
            ("fail", "verification-failed:z-first", 1, false),
            ("timeout", "verification-timeout", 1, false),
            ("locked", "verification-cleanup-failed", 1, true),
            ("broken", "verification-cleanup-failed", 1, true),
            ("dirty-before", "dispatch-dirty", 0, false),
            ("dirty-after", "dispatch-dirty", 2, false),
            ("fail-dirty", "verification-failed:z-first", 1, false),
            ("split-after", "", 2, false),
            ("later-pre-spawn", "", 1, false),
            (
                "later-pre-spawn-locked",
                "verification-cleanup-failed",
                1,
                true,
            ),
            (
                "later-pre-spawn-broken",
                "verification-cleanup-failed",
                1,
                true,
            ),
            ("pre-spawn", "", 0, false),
            ("prepare", "", 0, true),
        ] {
            let seed = Seed::new();
            let root = &seed.root;
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(root, &handle).unwrap();
            // A distinct source OID with identical files exercises status-only checks.
            let mut source =
                seed.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "source"]);
            if mode == "prepare" {
                write_new(root.join(".mir/repo-profile.toml"), b"invoking");
                write_new(handle.path.join(".mir"), b"file in source");
                source = commit_account_source(&held, ID).unwrap();
            }
            let timeout = (mode == "timeout").then(|| Duration::from_secs(1));
            let later_pre_spawn = mode.starts_with("later-pre-spawn");
            fs::write(&mode_path, format!("{mode}\n")).unwrap();
            if !matches!(
                mode,
                "broken" | "later-pre-spawn-broken" | "pre-spawn" | "prepare" | "split-after"
            ) {
                let legacy = create_dispatch_worktree(
                    root,
                    "legacy",
                    &handle.base_commit,
                    BRIEF,
                    Some(seed.temp.path()),
                )
                .unwrap();
                let options = GateOptions {
                    verification_commands: ids.map(str::to_owned).into(),
                    verify_timeout: timeout.map(|d| json!(d.as_secs())),
                    source_commit: Some(source.clone()),
                    expect_changes: false,
                    scratch_root: seed.temp.path().into(),
                    ..GateOptions::default()
                };
                fs::create_dir(root.join("config")).unwrap();
                write_new(
                    root.join("config/mir-executor.local.json"),
                    config.to_string(),
                );
                fs::write(&dispatch_path, format!("{}\n", legacy.path.display())).unwrap();
                if mode == "dirty-before" {
                    write_new(legacy.path.join("dirty"), b"legacy");
                }
                let gate = evaluate_merge_gate(&legacy, &options);
                if later_pre_spawn {
                    fs::rename(&saved_second, &second).unwrap();
                }
                if mode == "later-pre-spawn" {
                    assert!(gate.is_err(), "{mode}");
                } else {
                    assert_eq!(gate.unwrap().reason, expected, "{mode}");
                }
            }
            fs::write(&trace, b"").unwrap();
            fs::write(&dispatch_path, format!("{}\n", handle.path.display())).unwrap();
            if mode == "dirty-before" {
                write_new(handle.path.join("dirty"), b"account");
            }
            let verify_tree = handle.scratch.join("verify");
            let verify_admin = root.join(".git/worktrees/verify");
            let status_calls = Cell::new(0);
            let seams = AccountWorktreeSeams {
                before_status: Some(&|| {
                    assert!(
                        !verify_tree.exists(),
                        "{mode}: status with verification tree"
                    );
                    assert!(
                        !verify_admin.exists(),
                        "{mode}: status with verification admin"
                    );
                    status_calls.set(status_calls.get() + 1);
                }),
                ..AccountWorktreeSeams::default()
            };
            let artifact = fixture.path(ids[0]);
            let saved = artifact.with_extension("saved");
            if mode == "pre-spawn" {
                fs::rename(&artifact, &saved).unwrap();
            }
            let mut groups = attempt_groups(&held);
            let actual = verify_account_attempt_with(
                &held,
                root,
                &source,
                &ids,
                &verifiers,
                timeout,
                &mut groups,
                &seams,
                |_| {},
            );
            if later_pre_spawn {
                fs::rename(&saved_second, &second).unwrap();
            }
            match mode {
                "pre-spawn" | "later-pre-spawn" => {
                    if mode == "pre-spawn" {
                        fs::rename(saved, artifact).unwrap();
                    }
                    assert!(
                        matches!(actual, Err(AccountWorktreeFailure::Verifier(
                        DispatchGateError::VerifierScratch { source, .. }
                    )) if matches!(*source, DispatchGateError::Supply)),
                        "{mode}"
                    );
                }
                "split-after" => assert!(
                    matches!(
                        actual,
                        Err(AccountWorktreeFailure::Unsafe(path))
                            if path.parent() == Some(held.admin.path.as_path())
                                && path.file_name().unwrap().as_encoded_bytes().starts_with(b"sharedindex.")
                    ),
                    "{mode}"
                ),
                "prepare" => assert!(matches!(actual, Err(AccountWorktreeFailure::Unsafe(path))
                    if path == handle.scratch.join("verify/.mir"))),
                _ => assert_eq!(actual.unwrap(), expected, "{mode}"),
            }
            assert_eq!(
                status_calls.get(),
                match mode {
                    "pass" | "dirty-after" => 2,
                    _ => 1,
                },
                "{mode}: status launches"
            );
            assert_eq!(verify_tree.exists(), retained, "{mode}: verification tree");
            assert_eq!(
                verify_admin.exists(),
                retained,
                "{mode}: verification admin"
            );
            assert!(
                handle.path.is_dir() && handle.scratch.is_dir() && groups.proof(&held).is_some()
            );
            assert_eq!(
                seed.git(&["branch", "--list", BRANCH]),
                format!("+ {BRANCH}")
            );
            let homes = fs::read_dir(&handle.scratch)
                .unwrap()
                .map(|entry| entry.unwrap())
                .filter(|entry| {
                    entry
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(b"mir-account-home-")
                })
                .count();
            let refused = mode == "pre-spawn" || later_pre_spawn;
            assert_eq!(homes, runs + usize::from(refused), "{mode}");
            if mode != "timeout" {
                assert_eq!(
                    fs::read_to_string(&trace)
                        .unwrap()
                        .lines()
                        .collect::<Vec<_>>(),
                    ids[..runs],
                    "{mode}"
                );
            }
        }
    }

    #[test]
    fn account_finalize_retains_unconfirmed_verifier_group() {
        use crate::account_executor::admit_account_verifiers;
        use crate::executor_verifier::{
            ACCOUNT_VERIFIER_GROUP_STILL_PRESENT,
            account_verifier_tests::{Fixture, local},
        };
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let fixture = Fixture::new();
        fixture.compile("pass", "int main(void) { return 0; }");
        let config = local(serde_json::json!({"verifiers": {"pass": [fixture.path("pass")]}}));
        let ids = ["pass", "pass"];
        let verifiers = admit_account_verifiers(&fixture.home, &config, &ids).unwrap();
        let canary = handle.scratch.join("canary");
        write_new(&canary, b"keep");
        let before = snapshot(&handle.scratch);
        let mut groups = attempt_groups(&held);
        let mut runs = 0;
        let result = verify_account_attempt_with(
            &held,
            &seed.root,
            &handle.base_commit,
            &ids,
            &verifiers,
            None,
            &mut groups,
            &AccountWorktreeSeams::default(),
            |prefix| {
                if prefix == "mir-account-home-" {
                    runs += 1;
                    ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(runs == 2);
                }
            },
        );
        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(false);
        assert_eq!(result.unwrap(), "group-unconfirmed");
        assert_eq!(runs, 2);
        assert!(handle.scratch.join("verify/.git").is_file());
        assert!(seed.root.join(".git/worktrees/verify/HEAD").is_file());
        assert!(handle.path.join(".git").is_file());
        let mut after = snapshot(&handle.scratch);
        after.retain(|(path, _)| !path.starts_with("verify"));
        for prefix in [b"mir-account-home-".as_slice(), b"mir-account-tmp-"] {
            let entries = after.len();
            after.retain(|(path, _)| !path.as_os_str().as_encoded_bytes().starts_with(prefix));
            assert_eq!(entries - after.len(), 2);
        }
        assert_eq!(after, before);
        assert!(groups.proof(&held).is_none());
    }

    #[test]
    fn account_finalize_runs_after_provider_group_is_empty() {
        use crate::account_executor::{DispatchGateError, admit_account_verifiers};
        use crate::executor_process_unix::{process_alive, signal_group};
        use crate::executor_verifier::{
            ACCOUNT_VERIFIER_GROUP_STILL_PRESENT, AccountVerifierError, AttemptGroups,
            account_verifier_tests::{Fixture, local},
            confirm_account_provider_group, run_account_verifier_with,
        };
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;

        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let provider = |force_present| {
            let mut child = Command::new("/bin/sh")
                .args(["-c", "/bin/sleep 30 & printf '%s\\n' \"$!\"; read unused"])
                .current_dir(&handle.scratch)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap();
            let mut pipe = BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            pipe.read_line(&mut line).unwrap();
            let descendant = line.trim().parse().unwrap();
            assert!(process_alive(descendant).unwrap());

            ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(force_present);
            let confirmation = confirm_account_provider_group(&mut child);
            ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(false);
            let descendant_alive = process_alive(descendant).unwrap();
            // Clean up the stand-in even if the confirmation path regresses.
            signal_group(&child, libc::SIGKILL);
            child.wait().unwrap();
            assert!(
                !descendant_alive,
                "provider descendant survived confirmation"
            );
            assert_eq!(pipe.read_line(&mut line).unwrap(), 0);
            assert!(confirm_account_provider_group(&mut child).is_err());
            confirmation
        };
        let mut groups = AttemptGroups::new(provider(false).unwrap(), &held);
        assert!(provider(true).is_err());
        assert!(groups.proof(&held).is_some());

        let second =
            create_account_dispatch_worktree(&seed.root, "fedcba9876543210fedcba9876543210", BRIEF)
                .unwrap();
        let other = recheck_account_worktree(&seed.root, &second).unwrap();
        assert!(groups.proof(&other).is_none());

        let fixture = Fixture::new();
        fixture.compile("proof", "int main(void) { return 0; }");
        let config = local(serde_json::json!({"verifiers": {"proof": [fixture.path("proof")]}}));
        let verifiers = admit_account_verifiers(&fixture.home, &config, &["proof"]).unwrap();
        let run = |scratch: &Path| {
            run_account_verifier_with(&verifiers[0], &handle.path, scratch, None, |_| {})
        };
        let refused = run(&handle.scratch.join("missing"));
        assert!(matches!(
            refused,
            Err(AccountVerifierError::BeforeSpawn(DispatchGateError::Scope))
        ));
        groups.record_verifier(&refused);
        assert!(groups.proof(&held).is_some());
        let artifact = fixture.path("proof");
        let saved = artifact.with_extension("saved");
        fs::rename(&artifact, &saved).unwrap();
        let refused = run(&handle.scratch);
        fs::rename(saved, artifact).unwrap();
        assert!(matches!(
            &refused,
            Err(AccountVerifierError::BeforeSpawn(DispatchGateError::VerifierScratch {
                source, ..
            })) if matches!(**source, DispatchGateError::Supply)
        ));
        groups.record_verifier(&refused);
        assert!(groups.proof(&held).is_some());

        let confirmed = run(&handle.scratch);
        assert!(confirmed.is_ok(), "{confirmed:?}");
        groups.record_verifier(&confirmed);
        assert!(groups.proof(&held).is_some());

        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(true);
        let unconfirmed = run(&handle.scratch);
        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(false);
        assert!(matches!(
            unconfirmed,
            Err(AccountVerifierError::AfterSpawn(_))
        ));
        groups.record_verifier(&unconfirmed);
        assert!(groups.proof(&held).is_none());
        let confirmed_again = run(&handle.scratch);
        assert!(confirmed_again.is_ok(), "{confirmed_again:?}");
        groups.record_verifier(&confirmed_again);
        assert!(groups.proof(&held).is_none());
    }

    #[test]
    fn account_verifier_timeout_bounds_final_poll() {
        use crate::account_executor::admit_account_verifiers;
        use crate::executor_verifier::account_verifier_tests::{Fixture, local};
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let tree =
            prepare_account_verification_tree(&held, &seed.root, &handle.base_commit).unwrap();
        let fixture = Fixture::new();
        // Exits about 3 ms after start: after a 1 ms deadline, before a fixed 5 ms poll.
        let source = "#include <unistd.h>\nint main(void) { usleep(3000); return 0; }\n";
        fixture.compile("late", source);
        let config = local(serde_json::json!({"verifiers": {"late": [fixture.path("late")]}}));
        let verifiers = admit_account_verifiers(&fixture.home, &config, &["late"]).unwrap();
        let timeout = Some(std::time::Duration::from_millis(1));
        let outcome = verify_account_source(
            &tree,
            &["late"],
            &verifiers,
            &handle.scratch,
            timeout,
            &mut attempt_groups(&held),
            |_| {},
        );
        assert_eq!(outcome.unwrap(), Some((Verification::Timeout, "late")));
    }

    #[test]
    fn account_finalize_kills_verifier_descendants() {
        use crate::account_executor::{DispatchGateError, admit_account_verifiers};
        use crate::executor_process_unix::process_alive;
        use crate::executor_verifier::{
            ACCOUNT_VERIFIER_GROUP_STILL_PRESENT,
            account_verifier_tests::{Fixture, local},
        };
        use std::time::Duration;

        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let tree =
            prepare_account_verification_tree(&held, &seed.root, &handle.base_commit).unwrap();
        let root = &tree.tree.path;
        let tracked = root.join("tracked");
        let original = fs::read(&tracked).unwrap();
        let seen = root.join("seen");
        let descendant = root.join("descendant");
        write_new(
            root.join("verify.sh"),
            br#"set -e
case "$1" in */executor-verifier-second) exec cat tracked > seen;; esac
mode=$(cat mode)
[ "$mode" != probe ] || exit 0
trap '' TERM
( sleep 0.3; printf tampered > tracked ) &
printf '%s\n' "$!" > descendant
case "$mode" in fail) exit 1;; timeout) exec sleep 5;; esac
"#,
        );
        let fixture = Fixture::new();
        let ids = ["first", "second"];
        let commands = ids
            .into_iter()
            .map(|id| {
                fixture.compile(
                    id,
                    r#"#include <unistd.h>
int main(int argc, char **argv) {
    if (getpid() != getpgrp()) return 1;
    return execl("/bin/sh", "sh", "verify.sh", argv[0], (char *)0);
}"#,
                );
                (id.into(), serde_json::json!([fixture.path(id)]))
            })
            .collect::<serde_json::Map<_, _>>();
        let config = local(serde_json::json!({"verifiers": commands}));
        let verifiers = admit_account_verifiers(&fixture.home, &config, &ids).unwrap();
        for (mode, expected) in [
            ("pass", None),
            ("fail", Some((Verification::Failed, "first"))),
            ("timeout", Some((Verification::Timeout, "first"))),
        ] {
            fs::write(root.join("mode"), mode).unwrap();
            let timeout = (mode == "timeout").then(|| Duration::from_millis(150));
            let outcome = verify_account_source(
                &tree,
                &ids,
                &verifiers,
                &handle.scratch,
                timeout,
                &mut attempt_groups(&held),
                |_| {},
            );
            assert_eq!(outcome.unwrap(), expected, "{mode}");
            let pid = fs::read_to_string(&descendant)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert!(
                !process_alive(pid).unwrap(),
                "{mode}: descendant {pid} survived"
            );
            fs::remove_file(&descendant).unwrap();
            if mode == "pass" {
                assert_eq!(fs::read(&seen).unwrap(), original);
                fs::remove_file(&seen).unwrap();
            } else {
                assert!(!seen.exists());
            }
            std::thread::sleep(Duration::from_millis(350));
            assert_eq!(fs::read(&tracked).unwrap(), original, "{mode}");
        }

        // Model a group the kernel continues to report after SIGKILL and reap.
        fs::write(root.join("mode"), "probe").unwrap();
        let mut groups = attempt_groups(&held);
        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(true);
        let result = verify_account_source(
            &tree,
            &ids,
            &verifiers,
            &handle.scratch,
            None,
            &mut groups,
            |_| {},
        );
        ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.set(false);
        let Err(DispatchGateError::VerifierScratch { source, paths }) = result else {
            panic!("expected verifier scratch error, got {result:?}");
        };
        assert!(matches!(*source, DispatchGateError::Verifier(ref error)
            if error.to_string().contains("not confirmed empty")));
        assert!(
            paths
                .iter()
                .all(|path| path.parent() == Some(&handle.scratch) && path.is_dir())
        );
        assert!(!seen.exists());
    }

    #[test]
    fn account_finalize_uses_only_verified_verifier() {
        use crate::account_executor::{DispatchGateError, admit_account_verifiers};
        use crate::executor_verifier::account_verifier_tests::{Fixture, local};
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let tree =
            prepare_account_verification_tree(&held, &seed.root, &handle.base_commit).unwrap();
        let root = &tree.tree.path;
        let trace = root.join("trace");
        let script = br#"set -e
id=${1##*/executor-verifier-}
printf '%s %s\n' "$id" "$PWD" >> trace
if [ -f move ]; then read -r dir < move; rm move; mv "$dir" "$dir.old"; mkdir "$dir"; fi
case "$(cat mode)" in fail-"$id") exit 1;; sleep-"$id") exec sleep 5;; esac
"#;
        write_new(root.join("verify.sh"), script);
        let fixture = Fixture::new();
        let ids = ["z-first", "a-second"];
        let commands = ids.into_iter().map(|id| {
            fixture.compile(id, "#include <unistd.h>\nint main(int argc, char **argv) {\nreturn execl(\"/bin/sh\", \"sh\", \"verify.sh\", argv[0], (char *)0);\n}");
            (id.into(), serde_json::json!([fixture.path(id)]))
        }).collect::<serde_json::Map<_, _>>();
        let config = local(serde_json::json!({"verifiers": commands}));
        let verifiers = admit_account_verifiers(&fixture.home, &config, &ids).unwrap();
        let run = |ids, handles, timeout| {
            verify_account_source(
                &tree,
                ids,
                handles,
                &handle.scratch,
                timeout,
                &mut attempt_groups(&held),
                |_| {},
            )
        };
        let dispatch = snapshot(&handle.path);
        let lines = ids.map(|id| format!("{id} {}", root.display()));
        let assert_trace = |count| {
            let actual = fs::read_to_string(&trace).unwrap();
            assert_eq!(actual.lines().collect::<Vec<_>>(), lines[..count]);
            fs::remove_file(&trace).unwrap();
        };
        for (ids, handles) in [(&[][..], &[][..]), (&ids[..1], &verifiers[..])] {
            assert!(run(ids, handles, None).is_err());
            assert!(!trace.exists());
        }
        for (mode, expected, count) in [
            ("fail-a-second", Some((Verification::Failed, "a-second")), 2),
            ("fail-z-first", Some((Verification::Failed, "z-first")), 1),
            ("sleep-z-first", Some((Verification::Timeout, "z-first")), 1),
            ("pass", None, 2),
        ] {
            fs::write(root.join("mode"), mode).unwrap();
            let timeout = (mode == "sleep-z-first").then(|| std::time::Duration::from_millis(500));
            assert_eq!(run(&ids, &verifiers, timeout).unwrap(), expected);
            assert_trace(count);
        }
        for dir in [root, &tree.admin.path] {
            write_new(root.join("move"), format!("{}\n", dir.display()));
            assert!(matches!(
                run(&ids, &verifiers, None),
                Err(DispatchGateError::Scope)
            ));
            assert!(matches!(
                run(&ids, &verifiers, None),
                Err(DispatchGateError::Scope)
            ));
            fs::remove_dir(dir).unwrap();
            fs::rename(dir.with_extension("old"), dir).unwrap();
            assert_trace(1);
        }
        fs::rename(seed.script("swap", ": > trace\n"), fixture.path(ids[0])).unwrap();
        assert!(
            matches!(run(&ids, &verifiers, None), Err(DispatchGateError::VerifierScratch { source, .. })
            if matches!(*source, DispatchGateError::Supply))
        );
        assert!(!trace.exists());
        assert_eq!(snapshot(&handle.path), dispatch);
    }

    #[test]
    fn account_finalize_verifies_detached_source() {
        let seed = Seed::new();
        seed.git(&["branch", "-M", "main"]);
        let profile = ".mir/repo-profile.toml";
        fs::create_dir(seed.root.join(".mir")).unwrap();
        write_new(seed.root.join(profile), b"invoking");
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        fs::write(handle.path.join(profile), b"dispatch").unwrap();
        fs::write(handle.path.join("tracked"), b"source bytes\n").unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let source = commit_account_source(&held, ID).unwrap();
        let sibling = seed.temp.path().join("verify");
        seed.git(&["worktree", "add", "--detach", sibling.to_str().unwrap()]);
        let sibling_admin = held.common.path.join("worktrees/verify");
        let sibling_state = || {
            (
                fs::read(sibling.join(".git")).unwrap(),
                snapshot(&sibling_admin),
            )
        };
        let sibling_before = sibling_state();
        let hooks = seed.root.join(".git/hooks");
        fs::create_dir(&hooks).unwrap();
        let canary = seed.script("hook", ": > \"$0.ran\"\n");
        for name in "post-checkout reference-transaction post-index-change".split_whitespace() {
            fs::copy(&canary, hooks.join(name)).unwrap();
        }
        let index = || fs::read(seed.root.join(".git/index")).unwrap();
        let dispatch = || [&held.tree.path, &held.admin.path].map(|path| snapshot(path));
        let dispatch_marker = || fs::read(handle.path.join(".git")).unwrap();
        let before = (index(), dispatch(), dispatch_marker());
        let verify = prepare_account_verification_tree(&held, &seed.root, &source).unwrap();
        let (tree, admin) = (verify.tree.path, verify.admin.path);
        assert_eq!(tree, handle.scratch.join("verify"));
        assert_eq!(admin, held.common.path.join("worktrees/verify1"));
        let read = |path| fs::read_to_string(path).unwrap();
        let (gitdir, marker) = (admin.display(), tree.display());
        assert_eq!(read(tree.join(".git")), format!("gitdir: {gitdir}\n"));
        assert_eq!(read(admin.join("gitdir")), format!("{marker}/.git\n"));
        assert_eq!(read(admin.join("HEAD")), format!("{source}\n"));
        assert_eq!(read(tree.join(profile)), "invoking");
        assert_eq!(fs::read(tree.join("tracked")).unwrap(), b"source bytes\n");
        assert_eq!(sibling_state(), sibling_before);
        assert_eq!(fs::read_dir(hooks).unwrap().count(), 3);
        assert_eq!(seed.git(&["rev-parse", "main"]), handle.base_commit);
        assert_eq!(seed.git(&["rev-parse", BRANCH]), source);
        assert_eq!((index(), dispatch(), dispatch_marker()), before);
    }

    #[test]
    fn account_finalize_refuses_verification_metadata() {
        for change in [
            "marker link",
            "admin parent",
            "backlink",
            "commondir",
            "symbolic HEAD",
            "other HEAD",
            "admin link",
        ] {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            fs::write(handle.path.join("tracked"), b"source\n").unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let source = commit_account_source(&held, ID).unwrap();
            assert_ne!(source, handle.base_commit);
            let admin = held.common.path.join("worktrees/verify");
            let moved = admin.with_file_name("nested").join("verify");
            let after_add = |tree: &Path| {
                let marker = tree.join(".git");
                match change {
                    "marker link" => {
                        let copy = seed.temp.path().join("marker-copy");
                        fs::rename(&marker, &copy).unwrap();
                        symlink(copy, marker).unwrap();
                    }
                    "admin parent" => {
                        fs::create_dir(moved.parent().unwrap()).unwrap();
                        fs::rename(&admin, &moved).unwrap();
                        fs::write(marker, format!("gitdir: {}\n", moved.display())).unwrap();
                    }
                    "backlink" => fs::write(admin.join("gitdir"), b"/different/.git\n").unwrap(),
                    "commondir" => fs::write(admin.join("commondir"), b"../elsewhere\n").unwrap(),
                    "symbolic HEAD" => {
                        fs::write(admin.join("HEAD"), format!("ref: refs/heads/{BRANCH}\n"))
                            .unwrap();
                        assert_eq!(seed.git(&["rev-parse", BRANCH]), source);
                    }
                    "other HEAD" => {
                        fs::write(admin.join("HEAD"), format!("{}\n", handle.base_commit)).unwrap()
                    }
                    "admin link" => symlink("HEAD", admin.join("extra")).unwrap(),
                    _ => unreachable!(),
                }
            };
            let seams = AccountWorktreeSeams {
                after_add: Some(&after_add),
                ..Default::default()
            };
            let result =
                prepare_account_verification_tree_with_seams(&held, &seed.root, &source, &seams);
            let tree = handle.scratch.join("verify");
            let registration = if change == "admin parent" {
                moved
            } else {
                admin
            };
            assert!(tree.is_dir() && registration.is_dir(), "{change}: residue");
            assert!(
                matches!(result.err(), Some(AccountWorktreeFailure::Unsafe(path)) if path == tree),
                "{change}: expected Unsafe({})",
                tree.display()
            );
        }
    }

    #[test]
    fn account_finalize_refuses_configured_checkout_hook() {
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        seed.git(&["config", "hook.canary.command", ": > hook-ran"]);
        seed.git(&["config", "hook.canary.event", "post-checkout"]);
        let result = recheck_account_worktree(&seed.root, &handle);
        assert!(!handle.path.join("hook-ran").exists());
        assert!(!handle.scratch.join("verify").exists());
        assert!(matches!(result, Err(AccountWorktreeFailure::Unsafe(path))
            if path == seed.root.join(".git/config")));
        let allocation =
            create_account_dispatch_worktree(&seed.root, "fedcba9876543210fedcba9876543210", BRIEF)
                .unwrap_err();
        assert!(matches!(
            allocation.cause,
            AccountWorktreeFailure::Compatibility("unsupported local Git config")
        ));
        assert!(allocation.left.is_empty());
        let control_git = || {
            let home = seed.temp.path().join("home");
            let mut git = Command::new("/usr/bin/git");
            git.env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("LC_ALL", "C")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&seed.root)
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "protocol.allow=never",
                    "-c",
                    "maintenance.auto=false",
                ]);
            git
        };
        let version_output = control_git()
            .arg("--version")
            .output()
            .unwrap_or_else(|error| panic!("hook control: Git version unavailable: {error}"));
        let version = String::from_utf8_lossy(&version_output.stdout);
        let version = version.trim();
        assert!(
            version_output.status.success(),
            "hook control: Git version {version:?}: {version_output:?}"
        );
        let parse_version = || {
            let mut parts = version.strip_prefix("git version ")?.split('.');
            Some((
                parts.next()?.parse::<u32>().ok()?,
                parts.next()?.parse::<u32>().ok()?,
            ))
        };
        let supports_configured_hooks = parse_version()
            .unwrap_or_else(|| panic!("hook control: unrecognized version {version:?}"))
            >= (2, 54);
        // Written past the test harness capture: a passing run also records which Git ran the control.
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            format!(
                "hook control: {version}; configured hook asserted: {supports_configured_hooks}\n"
            )
            .as_bytes(),
        );
        let control = seed.temp.path().join("hook-control");
        let output = control_git()
            .args(["worktree", "add", "--detach"])
            .arg(&control)
            .output()
            .unwrap_or_else(|error| panic!("hook control with {version}: {error}"));
        assert!(
            output.status.success(),
            "hook control with {version}: {output:?}"
        );
        let marker = control.join("hook-ran");
        if supports_configured_hooks {
            assert!(
                marker.is_file(),
                "configured hook did not run with {version}"
            );
        } else {
            assert!(!marker.exists(), "configured hook ran with {version}");
            eprintln!(
                "configured-hook control was not exercised with {version}: requires Git 2.54 or newer"
            );
        }
    }

    #[test]
    fn account_finalize_refuses_common_commondir() {
        let seed = Seed::new();
        let linked = seed.temp.path().join("linked");
        seed.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]);
        let handle = create_account_dispatch_worktree(&linked, ID, BRIEF).unwrap();
        let other = seed.temp.path().join("other.git");
        seed.git(&[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "--bare",
            "--no-hardlinks",
            ".",
            other.to_str().unwrap(),
        ]);
        let other_registrations = other.join("worktrees");
        assert!(!other_registrations.exists());
        let common = seed.root.join(".git");
        let pointer = common.join("commondir");
        write_new(&pointer, format!("{}\n", other.display()));
        let held = recheck_account_worktree(&linked, &handle).unwrap();
        let before = snapshot(&common.join("worktrees"));
        let assert_refused_without_registration = || {
            let result = prepare_account_verification_tree(&held, &linked, &handle.base_commit);
            assert_eq!(snapshot(&common.join("worktrees")), before);
            assert!(!other_registrations.exists());
            assert!(!handle.scratch.join("verify").exists());
            assert!(
                matches!(result.err(), Some(AccountWorktreeFailure::Unsafe(path)) if path == pointer)
            );
        };
        assert_refused_without_registration();
        fs::remove_file(&pointer).unwrap();
        symlink("absent-common", &pointer).unwrap();
        assert_refused_without_registration();
    }

    #[test]
    fn account_finalize_pins_absolute_worktree_links() {
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        seed.git(&["config", "worktree.useRelativePaths", "true"]);
        let profile = ".mir/repo-profile.toml";
        let raw = b"\xff\0invoking";
        write_new(seed.root.join(profile), raw);
        let [index, lock] = ["index", "index.lock"].map(|name| seed.root.join(".git").join(name));
        fs::write(&index, b"unparseable index").unwrap();
        write_new(&lock, b"occupied index lock");
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let config = held.common.path.join("config");
        let before = fs::read(&config).unwrap();
        let result = prepare_account_verification_tree(&held, &seed.root, &handle.base_commit);
        assert_eq!(fs::read(&config).unwrap(), before, "common config changed");
        let verify = result.unwrap();
        assert_eq!(fs::read(verify.tree.path.join(profile)).unwrap(), raw);
        assert_eq!(fs::read(index).unwrap(), b"unparseable index");
        assert_eq!(fs::read(lock).unwrap(), b"occupied index lock");
        let marker = verify.tree.path.join(".git");
        assert_eq!(
            fs::read_to_string(&marker).unwrap(),
            format!("gitdir: {}\n", verify.admin.path.display())
        );
        assert_eq!(
            fs::read_to_string(verify.admin.path.join("gitdir")).unwrap(),
            format!("{}\n", marker.display())
        );
    }

    #[test]
    fn account_finalize_ignores_home_attributes() {
        let seed = Seed::new();
        write_new(seed.root.join("lines.txt"), b"a\nb\n");
        seed.git(&["add", "lines.txt"]);
        seed.git(&["commit", "-qm", "LF fixture"]);
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let outside = seed.temp.path().join("outside-attributes");
        write_new(&outside, b"*.txt eol=crlf\n");
        for home in [handle.scratch.join("home"), seed.temp.path().join("home")] {
            let git = home.join(".config/git");
            fs::create_dir_all(&git).unwrap();
            symlink(&outside, git.join("attributes")).unwrap();
        }
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let verify =
            prepare_account_verification_tree(&held, &seed.root, &handle.base_commit).unwrap();
        assert_eq!(
            fs::read(verify.tree.path.join("lines.txt")).unwrap(),
            b"a\nb\n"
        );
        let control = seed.temp.path().join("attributes-control");
        seed.git(&["worktree", "add", "--detach", control.to_str().unwrap()]);
        assert_eq!(fs::read(control.join("lines.txt")).unwrap(), b"a\r\nb\r\n");
    }

    #[test]
    fn account_finalize_ignores_home_excludes() {
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let outside = seed.temp.path().join("outside-ignore");
        write_new(&outside, b"job-canary\n");
        for home in [handle.scratch.join("home"), seed.temp.path().join("home")] {
            let git = home.join(".config/git");
            fs::create_dir_all(&git).unwrap();
            symlink(&outside, git.join("ignore")).unwrap();
        }
        assert_eq!(seed.git(&["check-ignore", "job-canary"]), "job-canary");
        write_new(handle.path.join("job-canary"), b"source bytes\n");
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let source = commit_account_source(&held, ID).unwrap();
        assert_eq!(
            seed.git(&["ls-tree", "--name-only", &source, "--", "job-canary"]),
            "job-canary"
        );
    }

    #[test]
    fn account_finalize_refuses_profile_link_with_symlinks_disabled() {
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let profile = ".mir/repo-profile.toml";
        write_new(seed.root.join(profile), b"invoking");
        fs::create_dir(handle.path.join(".mir")).unwrap();
        let outside = seed.temp.path().join("outside-profile");
        write_new(&outside, b"outside");
        symlink(&outside, handle.path.join(profile)).unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let source = commit_account_source(&held, ID).unwrap();
        seed.git(&["config", "core.symlinks", "false"]);
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let result = prepare_account_verification_tree(&held, &seed.root, &source);
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
        let leaf = handle.scratch.join("verify").join(profile);
        assert!(matches!(result.err(), Some(AccountWorktreeFailure::Unsafe(path)) if path == leaf));
        assert_eq!(leaf.read_link().unwrap(), outside);
        let control = seed.temp.path().join("symlinks-control");
        seed.git(&[
            "worktree",
            "add",
            "--detach",
            control.to_str().unwrap(),
            &source,
        ]);
        let materialized = control.join(profile);
        assert!(fs::symlink_metadata(&materialized).unwrap().is_file());
        assert_eq!(
            fs::read(materialized).unwrap(),
            outside.as_os_str().as_encoded_bytes()
        );
    }

    #[test]
    fn account_finalize_refuses_unsafe_verification_tree() {
        let profile = ".mir/repo-profile.toml";
        let links = [None, Some(".mir"), Some(profile)].map(|name| (name, false));
        let wrong_types = [".mir", profile, ".MIR"].map(|name| (Some(name), true));
        for (target, regular) in links.into_iter().chain(wrong_types) {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            write_new(seed.root.join(profile), b"invoking");
            if target == Some(".MIR") && !seed.root.join(".MIR").is_dir() {
                continue;
            }
            let verify = handle.scratch.join("verify");
            let outside = seed.temp.path().join("outside");
            write_new(&outside, b"outside");
            if let Some(target) = target {
                let mut leaf = handle.path.join(target);
                if regular && target == profile {
                    leaf.push("tracked");
                }
                fs::create_dir_all(leaf.parent().unwrap()).unwrap();
                if regular {
                    write_new(leaf, b"tracked file");
                } else {
                    symlink(&outside, leaf).unwrap();
                }
            } else {
                symlink("absent", &verify).unwrap();
            }
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let source = commit_account_source(&held, ID).unwrap();
            let result = prepare_account_verification_tree(&held, &seed.root, &source);
            let admin = held.common.path.join("worktrees/verify");
            match (target, result.err().unwrap()) {
                (None, AccountWorktreeFailure::Collision(path)) => assert_eq!(path, verify),
                (Some(name), AccountWorktreeFailure::Unsafe(p)) => {
                    assert_eq!(p, verify.join(name.to_ascii_lowercase()));
                }
                (_, error) => panic!("{error}"),
            }
            assert_eq!(admin.is_dir(), target.is_some());
            assert_eq!(fs::read(outside).unwrap(), b"outside");
        }
    }

    #[test]
    fn account_finalize_gate_matches_legacy_reasons() {
        let seed = Seed::new();
        let target = seed.git(&["rev-parse", "HEAD"]);
        let gitlink = format!("160000,{target},module");
        seed.git(&["update-index", "--add", "--cacheinfo", &gitlink]);
        seed.git(&[
            "config",
            "-f",
            ".gitmodules",
            "submodule.module.path",
            "module",
        ]);
        seed.git(&[
            "config",
            "-f",
            ".gitmodules",
            "submodule.module.ignore",
            "all",
        ]);
        seed.git(&["add", ".gitmodules"]);
        seed.git(&["commit", "-qm", "base with module"]);
        let root = &seed.root;
        let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
        let base = &handle.base_commit;
        let held = recheck_account_worktree(root, &handle).unwrap();
        let legacy =
            create_dispatch_worktree(root, "legacy", base, BRIEF, Some(seed.temp.path())).unwrap();
        let compare = |source: &str, options: &GateOptions, reason: &str| {
            let inputs = account_gate_inputs(&held, root, base, source).unwrap();
            let mut options = options.clone();
            options.source_commit = Some(source.into());
            let legacy = evaluate_merge_gate(&legacy, &options).unwrap();
            assert_eq!(legacy.reason, reason);
            assert_eq!(inputs.changed, legacy.changed_files);
            let actual = account_gate_reason(&inputs, &options, 0).unwrap();
            assert_eq!(actual.as_deref(), Some(reason));
            inputs
        };
        let mut options = GateOptions::default();
        let profile = root.join(".mir/repo-profile.toml");
        write_new(&profile, [0xff]);
        compare(base, &options, "empty-diff fail-closed");
        fs::remove_file(&profile).unwrap();

        fs::create_dir(handle.path.join("tasks")).unwrap();
        let tdd = handle.path.join("tasks/tdd.json");
        write_new(&tdd, b"{}\n");
        let source = commit_account_source(&held, ID).unwrap();
        options.allowlist = vec!["tasks/tdd.json".into()];
        assert_eq!(
            compare(&source, &options, "no-verification-commands (fail-closed)").changed,
            ["tasks/tdd.json"]
        );
        fs::remove_file(tdd).unwrap();
        options.allowlist.clear();

        options.expect_changes = false;
        compare(base, &options, "no-verification-commands (fail-closed)");
        fs::write(handle.path.join("tracked"), b"changed").unwrap();
        let source = commit_account_source(&held, ID).unwrap();
        compare(&source, &options, "out-of-allowlist:tracked");
        options.allowlist = vec!["tracked".into()];
        let inputs = compare(&source, &options, "no-verification-commands (fail-closed)");
        fs::create_dir(root.join("config")).unwrap();
        write_new(
            root.join("config/mir-executor.local.json"),
            br#"{"verifiers":{"ok":["/usr/bin/true"]}}"#,
        );
        write_new(legacy.path.join("dirty.txt"), b"dirty\n");
        let mut verified_options = options.clone();
        verified_options.source_commit = Some(source.clone());
        verified_options.verification_commands = vec!["ok".into()];
        let legacy_gate = evaluate_merge_gate(&legacy, &verified_options).unwrap();
        assert_eq!(legacy_gate.reason, "dispatch-dirty");
        assert_eq!(legacy_gate.changed_files, inputs.changed);
        assert_eq!(
            account_gate_reason(&inputs, &verified_options, 1).unwrap(),
            None
        );
        options.allow_harness_self_modify = true;
        assert!(matches!(
            account_gate_reason(&inputs, &options, 1),
            Err(AccountWorktreeFailure::Compatibility(_))
        ));
        options.allow_harness_self_modify = false;
        options.allowlist.clear();
        write_new(&profile, b"[boundaries]\nsecrets = ['tracked', 42]\n");
        assert_eq!(
            compare(&source, &options, "secret-path:tracked").secrets,
            ["tracked"]
        );
        fs::create_dir(handle.path.join("docs")).unwrap();
        write_new(handle.path.join("docs/a\nb"), b"denied");
        let source = commit_account_source(&held, ID).unwrap();
        fs::write(&profile, [0xff]).unwrap();
        compare(
            &source,
            &options,
            "denied-harness:docs/a\nb; changed=['docs/a\\nb', 'tracked']",
        );
        fs::remove_file(&profile).unwrap();

        write_new(
            handle.path.join(".mir-dispatch/order"),
            b"tracked\nmodule\n",
        );
        seed.git(&["config", "diff.orderFile", ".mir-dispatch/order"]);
        let before = source;
        fs::remove_dir(handle.path.join("module")).unwrap();
        let source = commit_account_source(&held, ID).unwrap();
        write_new(handle.path.join(base), b"matches the base OID\n");
        let inputs = account_gate_inputs(&held, root, base, &source).unwrap();
        assert_eq!(inputs.changed, ["docs/a\nb", "module", "tracked"]);
        let inputs = account_gate_inputs(&held, root, &before, &source).unwrap();
        let reason = account_gate_reason(&inputs, &options, 0).unwrap();
        assert_eq!(reason.as_deref(), Some("out-of-allowlist:module"));

        let blob = seed.git(&["rev-parse", "HEAD:tracked"]);
        let input = seed.temp.path().join("non-utf8-tree");
        write_new(&input, format!("100644 blob {blob}\t\"bad\\377\"\n"));
        let tree = seed.git_with_stdin(None, &["mktree"], fs::File::open(input).unwrap().into());
        let source = seed.git(&["commit-tree", &tree, "-m", "non-UTF-8 path"]);
        assert!(matches!(
            account_gate_inputs(&held, root, base, &source),
            Err(AccountWorktreeFailure::Compatibility(_))
        ));
    }

    #[test]
    fn account_finalize_refuses_unchecked_profile() {
        let seed = Seed::new();
        let root = &seed.root;
        let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(root, &handle).unwrap();
        let base = &handle.base_commit;
        let inputs = || account_gate_inputs(&held, root, base, base);
        let mir = root.join(".mir");
        let profile = mir.join("repo-profile.toml");
        assert!(inputs().unwrap().secrets.is_empty());
        for content in [b"[bad".as_slice(), b"\xff"] {
            fs::write(&profile, content).unwrap();
            assert!(inputs().unwrap().secrets.is_empty());
        }
        fs::remove_file(&profile).unwrap();
        let unsafe_at = |expected: &Path| {
            assert!(
                matches!(inputs(), Err(AccountWorktreeFailure::Unsafe(path)) if path == expected)
            );
        };
        symlink(root.join("tracked"), &profile).unwrap();
        unsafe_at(&profile);
        fs::remove_file(&profile).unwrap();
        fs::hard_link(root.join("tracked"), &profile).unwrap();
        unsafe_at(&profile);
        fs::remove_file(&profile).unwrap();
        fs::create_dir(&profile).unwrap();
        unsafe_at(&profile);
        fs::rename(&mir, root.join("moved-mir")).unwrap();
        symlink("moved-mir", &mir).unwrap();
        unsafe_at(&mir);
    }

    #[test]
    fn account_finalize_commits_only_job_tree() {
        let seed = Seed::new();
        seed.git(&["branch", "-M", "main"]);
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let tree = &handle.path;
        let before = fs::read(seed.root.join(".git/index")).unwrap();
        fs::write(tree.join("tracked"), b"changed").unwrap();
        fs::remove_file(tree.join("nested/text")).unwrap();
        write_new(tree.join("[x]"), b"glob");
        write_new(tree.join(".gitignore"), b"ignored\n");
        write_new(tree.join("ignored"), b"ignored");
        write_new(tree.join("exec"), b"exec");
        fs::set_permissions(tree.join("exec"), fs::Permissions::from_mode(0o755)).unwrap();
        write_new(tree.join(".mir-dispatch/log"), b"runtime");
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let source = commit_account_source(&held, ID).unwrap();
        assert_eq!(seed.git(&["rev-parse", BRANCH]), source);
        assert_eq!(seed.git(&["rev-parse", "main"]), handle.base_commit);
        assert_eq!(fs::read(seed.root.join(".git/index")).unwrap(), before);
        let git = |args: &[&str]| seed.git_text(Some(tree), args);
        let format = "--format=%P%n%an <%ae>%n%cn <%ce>%n%s";
        let identity = "Mir Dispatch <mir-dispatch@invalid>";
        let changes = "A\t.gitignore\nA\t[x]\nA\texec\nD\tnested/text\nM\ttracked";
        let parent = &handle.base_commit;
        let expected = format!("{parent}\n{identity}\n{identity}\nmir-dispatch {ID}\n\n{changes}");
        assert_eq!(git(&["show", format, "--name-status", "HEAD"]), expected);
        assert!(git(&["ls-tree", "HEAD", "--", "exec"]).starts_with("100755 blob "));
        assert_eq!(git(&["status", "--porcelain", "--", ":!.mir-dispatch"]), "");
        for state in [
            "clean",
            "assume-unchanged",
            "skip-worktree",
            "diff.external",
            "CHERRY_PICK_HEAD",
            "MERGE_HEAD",
            "tracked-runtime",
            "existing-gitlink",
            "commitEncoding",
        ] {
            let seed = Seed::new();
            seed.git(&["branch", "-M", "main"]);
            if state == "tracked-runtime" {
                seed.tracked_evidence();
            } else if state == "existing-gitlink" {
                let target = seed.git(&["rev-parse", "HEAD"]);
                seed.git(&[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("160000,{target},module"),
                ]);
                seed.git(&["commit", "-qm", "existing module"]);
            }
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let git = |args: &[&str]| seed.git_text(Some(&handle.path), args);
            let canary = seed.script("external-diff", ": > \"$0.ran\"\n");
            let index = fs::read(seed.root.join(".git/index")).unwrap();
            let base = &handle.base_commit;
            match state {
                "assume-unchanged" | "skip-worktree" => {
                    git(&["update-index", &format!("--{state}"), "tracked"]);
                    if state == "skip-worktree" {
                        fs::remove_file(handle.path.join("tracked")).unwrap();
                    } else {
                        fs::write(handle.path.join("tracked"), b"changed").unwrap();
                    }
                }
                "diff.external" => {
                    seed.git(&[
                        "config",
                        "diff.external",
                        &format!("\"{}\"", canary.display()),
                    ]);
                    seed.git(&["config", "diff.trustExitCode", "true"]);
                    fs::write(handle.path.join("tracked"), b"changed").unwrap();
                }
                "CHERRY_PICK_HEAD" | "MERGE_HEAD" => {
                    let other = seed.git(&["commit-tree", "HEAD^{tree}", "-m", "other"]);
                    write_new(seed.admin().join(state), format!("{other}\n"));
                }
                "commitEncoding" => {
                    let forged = format!("x\nparent {}", "0".repeat(base.len()));
                    seed.git(&["config", "i18n.commitEncoding", &forged]);
                }
                _ => {}
            }
            if state != "clean" {
                write_new(handle.path.join("job"), b"job");
            }
            let scratch = snapshot(&handle.scratch);
            let dispatch_index = fs::read(seed.admin().join("index")).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let source = commit_account_source(&held, ID).unwrap();
            assert_eq!(git(&["rev-parse", "HEAD"]), source, "{state}");
            assert_eq!(seed.git(&["rev-parse", "main"]), *base, "{state}");
            assert_eq!(
                fs::read(seed.root.join(".git/index")).unwrap(),
                index,
                "{state}"
            );
            assert_eq!(snapshot(&handle.scratch), scratch, "{state}");
            assert!(!canary.with_extension("ran").exists(), "{state}");
            if state == "clean" {
                assert_eq!(source, *base);
                assert_eq!(
                    fs::read(seed.admin().join("index")).unwrap(),
                    dispatch_index
                );
                continue;
            }
            assert_eq!(
                git(&["show", format, "-s", &source]),
                format!("{base}\n{identity}\n{identity}\nmir-dispatch {ID}"),
                "{state}"
            );
            assert_eq!(git(&["show", "HEAD:job"]), "job", "{state}");
            let raw = git(&["cat-file", "commit", &source]);
            assert!(!raw.contains("\nencoding "), "{state}");
            assert_eq!(
                git(&["ls-tree", "HEAD", "--", ".mir-dispatch"]),
                git(&["ls-tree", base, "--", ".mir-dispatch"]),
                "{state}"
            );
            if state == "existing-gitlink" {
                let module = git(&["ls-tree", "HEAD", "--", "module"]);
                assert!(module.starts_with("160000 commit "));
                assert_eq!(module, git(&["ls-tree", base, "--", "module"]));
            }
            if matches!(state, "assume-unchanged" | "diff.external") {
                assert_eq!(git(&["show", "HEAD:tracked"]), "changed", "{state}");
            } else if state == "skip-worktree" {
                assert_eq!(git(&["ls-tree", "HEAD", "--", "tracked"]), "");
            }
            assert_eq!(
                git(&[
                    "diff-index",
                    "--cached",
                    "--name-only",
                    "--no-ext-diff",
                    "--no-textconv",
                    "HEAD"
                ]),
                "",
                "{state}"
            );
        }
    }

    #[test]
    fn account_finalize_commit_never_runs_hooks_or_signing() {
        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let hooks = seed.root.join(".git/hooks");
        fs::create_dir(&hooks).unwrap();
        let canary = seed.script("canary", ": > \"$0.ran\"\n");
        let names = "pre-commit prepare-commit-msg commit-msg post-commit post-rewrite \
                     post-index-change reference-transaction pre-auto-gc";
        for name in names.split_whitespace() {
            fs::copy(&canary, hooks.join(name)).unwrap();
        }
        write_new(handle.path.join("job"), b"job");
        let recheck = || recheck_account_worktree(&seed.root, &handle);
        let observed = Cell::new(false);
        let before_commit = |command: &Command| {
            let args: Vec<_> = command.get_args().collect();
            for option in ["gc.auto=0", "maintenance.auto=false"] {
                assert!(
                    args.windows(2)
                        .any(|pair| pair[0] == "-c" && pair[1] == option),
                    "{option}"
                );
            }
            observed.set(true);
        };
        let seams = AccountWorktreeSeams {
            before_source_commit: Some(&before_commit),
            ..Default::default()
        };
        let head = commit_account_source_with_seams(&recheck().unwrap(), ID, &seams).unwrap();
        assert!(observed.get());
        assert_eq!(fs::read_dir(hooks).unwrap().count(), 8);
        let refused = || matches!(recheck(), Err(AccountWorktreeFailure::Compatibility(_)));
        seed.git(&["config", "commit.gpgSign", "true"]);
        assert!(refused(), "commit.gpgSign");
        seed.git(&["config", "gpg.program", canary.to_str().unwrap()]);
        assert!(refused(), "both signing settings");
        seed.git(&["config", "--unset", "commit.gpgSign"]);
        assert!(refused(), "gpg.program");
        assert_eq!(seed.git(&["rev-parse", BRANCH]), head);
        assert!(!canary.with_extension("ran").exists());
    }

    #[test]
    fn account_finalize_refuses_invalid_source_commit() {
        use AccountWorktreeFailure::{Git as GitFailure, Unsafe};
        for reason in [
            "ref",
            "gitlink",
            "core.excludesfile",
            "exclude",
            "branch-log",
            "head-log",
            "stale",
            "stale-clean",
            "detached",
            "detached-clean",
            "index-lock",
            "index-dir",
        ] {
            let seed = Seed::new();
            seed.git(&["branch", "-M", "main"]);
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let base = &handle.base_commit;
            let common = seed.root.join(".git");
            let refname = format!("refs/heads/{BRANCH}");
            let other = seed.git(&["commit-tree", "HEAD^{tree}", "-m", "other"]);
            if !reason.ends_with("-clean") {
                write_new(handle.path.join("job"), b"job");
            }
            let outside = seed.temp.path().join("outside");
            write_new(&outside, b"job\n");
            let unsafe_path = match reason {
                "gitlink" => {
                    let nested = handle.path.join("embedded");
                    fs::create_dir(&nested).unwrap();
                    write_new(
                        nested.join(".git"),
                        format!("gitdir: {}\n", common.display()),
                    );
                    nested
                }
                "core.excludesfile" => {
                    seed.git(&["config", "core.excludesFile", outside.to_str().unwrap()]);
                    common.join("config")
                }
                "exclude" | "branch-log" | "head-log" => {
                    let leaf = match reason {
                        "exclude" => common.join("info/exclude"),
                        "branch-log" => common.join("logs").join(&refname),
                        _ => seed.admin().join("logs/HEAD"),
                    };
                    fs::create_dir_all(leaf.parent().unwrap()).unwrap();
                    if leaf.exists() {
                        fs::remove_file(&leaf).unwrap();
                    }
                    fs::hard_link(&outside, &leaf).unwrap();
                    leaf
                }
                "index-lock" => {
                    let lock = seed.admin().join("index.lock");
                    write_new(&lock, b"");
                    lock
                }
                "index-dir" => {
                    let index = seed.admin().join("index");
                    fs::remove_file(&index).unwrap();
                    fs::create_dir(&index).unwrap();
                    index
                }
                _ => handle.path.clone(),
            };
            let before = fs::read(common.join("index")).unwrap();
            let dispatch_index = fs::read(seed.admin().join("index")).ok();
            let held = recheck_account_worktree(&seed.root, &handle);
            if matches!(reason, "core.excludesfile" | "exclude") {
                assert!(
                    matches!(held, Err(Unsafe(path)) if path == unsafe_path),
                    "{reason}"
                );
            } else {
                let held = held.unwrap();
                let detach = || fs::write(seed.admin().join("HEAD"), format!("{base}\n")).unwrap();
                if reason == "ref" {
                    detach();
                }
                let mutable = || {
                    (
                        snapshot(&seed.admin()),
                        snapshot(&common.join("logs")),
                        snapshot(&handle.scratch),
                    )
                };
                let state = std::cell::RefCell::new(mutable());
                let after_stage = || {
                    if reason.starts_with("stale") {
                        seed.git(&["update-ref", &refname, &other, base]);
                    } else if reason.starts_with("detached") {
                        detach();
                    }
                    *state.borrow_mut() = mutable();
                };
                let seams = AccountWorktreeSeams {
                    after_source_stage: Some(&after_stage),
                    ..Default::default()
                };
                let result = commit_account_source_with_seams(&held, ID, &seams);
                if reason == "stale" {
                    assert!(
                        matches!(result, Err(GitFailure("update-ref", Some(128)))),
                        "{result:?}"
                    );
                } else {
                    assert!(
                        matches!(&result, Err(Unsafe(path)) if *path == unsafe_path),
                        "{reason}: {result:?}"
                    );
                }
                assert_eq!(mutable(), state.into_inner(), "{reason}");
            }
            assert_eq!(
                seed.git(&["rev-parse", BRANCH]),
                if reason.starts_with("stale") {
                    &other
                } else {
                    base
                }
                .as_str()
            );
            assert_eq!(seed.git(&["rev-parse", "main"]), *base, "{reason}");
            assert_eq!(fs::read(common.join("index")).unwrap(), before, "{reason}");
            assert_eq!(
                fs::read(seed.admin().join("index")).ok(),
                dispatch_index,
                "{reason}"
            );
            assert_eq!(fs::read(outside).unwrap(), b"job\n", "{reason}");
        }

        let seed = Seed::new();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        let git = Git {
            tree: &held.tree.path,
            dir: &held.admin.path,
            common: Some(&held.common.path),
            home: None,
            seams: &AccountWorktreeSeams::default(),
        };
        let base = &handle.base_commit;
        let occupied = handle.scratch.join("occupied-index");
        write_new(&occupied, b"owned");
        assert_eq!(
            create_source_index(&occupied).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(occupied).unwrap(), b"owned");
        let base_tree = seed.git(&["rev-parse", "HEAD^{tree}"]);
        let refname = format!("refs/heads/{BRANCH}");
        let merge = seed.git(&[
            "commit-tree",
            &base_tree,
            "-p",
            base,
            "-p",
            &seed.git(&["commit-tree", &base_tree, "-m", "other"]),
            "-m",
            "merge",
        ]);
        assert!(
            matches!(check_source_commit(&git, base, &merge, &refname), Err(Unsafe(path)) if path == handle.path)
        );
        let child = seed.git(&["commit-tree", &base_tree, "-p", base, "-m", "child"]);
        fs::write(seed.admin().join("HEAD"), format!("{child}\n")).unwrap();
        assert!(
            matches!(check_source_commit(&git, base, &child, &refname), Err(Unsafe(path)) if path == handle.path)
        );
        seed.tracked_evidence();
        let contaminated = seed.git(&["rev-parse", "HEAD^{tree}"]);
        assert!(matches!(check_source_tree(&git, &base_tree, &contaminated),
                         Err(Unsafe(path)) if path == handle.path.join(".mir-dispatch")));
        let module_tree = |target| {
            seed.git(&[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{target},module"),
            ]);
            seed.git(&["write-tree"])
        };
        let old = module_tree(base);
        let changed = module_tree(&child);
        assert!(matches!(check_source_tree(&git, &old, &changed),
                         Err(Unsafe(path)) if path == handle.path.join("module")));
    }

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
        let held = recheck_account_worktree(&seed.root, &handle).unwrap();
        assert_eq!(held.tree.path, handle.path);
        assert_eq!(held.admin.path, seed.admin());
        assert_eq!(held.scratch.path, handle.scratch);
        assert_eq!(held.common.path, seed.root.join(".git"));
        assert_eq!(held.branch, handle.branch);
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
        assert_rechecked_identities(&linked, &handle);

        let seed = Seed::separate();
        let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        assert_eq!(handle.path, seed.tree());
        assert_eq!(
            seed.git_text(Some(&handle.path), &["symbolic-ref", "HEAD"]),
            format!("refs/heads/{BRANCH}")
        );
        assert_rechecked_identities(&seed.root, &handle);
        fixture::child_completed();
    }

    fn assert_rechecked_identities(root: &Path, handle: &CheckedWorktree) {
        let held = recheck_account_worktree(root, handle).unwrap();
        assert_eq!(
            (
                held.tree.identity().unwrap(),
                held.scratch.identity().unwrap()
            ),
            handle.identities
        );
        assert_eq!(held.admin.identity().unwrap(), handle.admin_identity);
        assert_eq!(held.common.path, handle.common.0);
        assert_eq!(held.common.identity().unwrap(), handle.common.1);
        assert_eq!(
            directory_identity(&handle.invoking.0).unwrap(),
            handle.invoking.1
        );
    }

    fn replace_with_copy(path: &Path, backup: &Path) {
        fs::rename(path, backup).unwrap();
        let status = std::process::Command::new("/bin/cp")
            .env_clear()
            .args(["-RP"])
            .arg(backup)
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
        assert_ne!(
            directory_identity(path).unwrap(),
            directory_identity(backup).unwrap()
        );
    }

    #[test]
    fn account_finalize_rejects_replaced_registration() {
        for change in [
            "tree",
            "gitdir",
            "HEAD",
            "scratch",
            "link",
            "ref",
            "config",
            "invalid-config",
            "admin",
            "common",
            "invoking",
            "marker",
            "commondir",
            "backlink",
            "alias",
            "redirect",
            "local-ref-link",
            "alternates",
            "format",
            "case",
        ] {
            let seed = Seed::new();
            let linked = seed.temp.path().join("linked");
            let root = if matches!(
                change,
                "common" | "invoking" | "commondir" | "backlink" | "case"
            ) {
                seed.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]);
                &linked
            } else {
                &seed.root
            };
            let handle = create_account_dispatch_worktree(root, ID, BRIEF).unwrap();
            let outside = seed.temp.path().join("outside");
            write_new(&outside, b"outside canary");
            let common = seed.root.join(".git");
            let admin = seed.admin();
            let expected = match change {
                "tree" => {
                    let moved = seed.temp.path().join("old-tree");
                    fs::rename(&handle.path, &moved).unwrap();
                    fs::create_dir(&handle.path).unwrap();
                    fs::copy(moved.join(".git"), handle.path.join(".git")).unwrap();
                    handle.path.clone()
                }
                "gitdir" => {
                    let backlink = format!("{}\n", outside.display());
                    fs::write(seed.admin().join("gitdir"), backlink).unwrap();
                    handle.path.clone()
                }
                "HEAD" => {
                    seed.git_text(Some(&handle.path), &["switch", "-c", "other"]);
                    handle.path.clone()
                }
                "scratch" => {
                    fs::rename(&handle.scratch, seed.temp.path().join("old-scratch")).unwrap();
                    fs::create_dir(&handle.scratch).unwrap();
                    handle.scratch.clone()
                }
                "link" => {
                    let link = common.join("outside-link");
                    symlink(&outside, &link).unwrap();
                    assert_eq!(fs::read(&link).unwrap(), b"outside canary");
                    link
                }
                "ref" => {
                    let reference = common.join("refs/heads").join(BRANCH);
                    fs::remove_file(&reference).unwrap();
                    reference
                }
                "config" => {
                    seed.unsupported_metadata("filter.example.clean", "cat");
                    common.join("config")
                }
                "invalid-config" => {
                    let config = common.join("config");
                    fs::write(&config, b"[unterminated\n").unwrap();
                    config
                }
                "admin" => {
                    replace_with_copy(&admin, &seed.temp.path().join("old-admin"));
                    admin
                }
                "common" => {
                    let backup = seed.temp.path().join("old-common");
                    replace_with_copy(&common, &backup);
                    // Keep both registered admin identities so this isolates the common directory.
                    fs::remove_dir_all(common.join("worktrees")).unwrap();
                    fs::rename(backup.join("worktrees"), common.join("worktrees")).unwrap();
                    common
                }
                "invoking" => {
                    replace_with_copy(&handle.invoking.0, &seed.temp.path().join("old-invoking"));
                    handle.invoking.0.clone()
                }
                "marker" => {
                    let marker = root.join(".git");
                    fs::rename(&marker, seed.temp.path().join("old-marker")).unwrap();
                    marker
                }
                "commondir" | "backlink" => {
                    let name = if change == "commondir" {
                        "commondir"
                    } else {
                        "gitdir"
                    };
                    let pointer = handle.invoking.0.join(name);
                    fs::remove_file(&pointer).unwrap();
                    pointer
                }
                "alias" => {
                    write_new(
                        common.join("refs/heads/alias"),
                        format!("ref: refs/heads/{BRANCH}\n"),
                    );
                    fs::write(admin.join("HEAD"), b"ref: refs/heads/alias\n").unwrap();
                    assert_eq!(
                        seed.git_text(Some(&handle.path), &["symbolic-ref", "HEAD"]),
                        format!("refs/heads/{BRANCH}")
                    );
                    handle.path.clone()
                }
                "redirect" => {
                    let reference = common.join("refs/heads").join(BRANCH);
                    fs::copy(&reference, common.join("refs/heads/other")).unwrap();
                    fs::write(reference, b"ref: refs/heads/other\n").unwrap();
                    handle.path.clone()
                }
                "local-ref-link" => {
                    let target = seed.temp.path().join("outside-ref");
                    write_new(&target, format!("ref: refs/heads/{BRANCH}\n"));
                    let link = admin.join("refs/worktree/alias");
                    fs::create_dir_all(link.parent().unwrap()).unwrap();
                    assert!(target.is_absolute());
                    symlink(&target, &link).unwrap();
                    assert_eq!(fs::read(&link).unwrap(), fs::read(&target).unwrap());
                    let head = admin.join("HEAD");
                    let original = fs::read(&head).unwrap();
                    fs::write(&head, b"ref: refs/worktree/alias\n").unwrap();
                    assert_eq!(
                        seed.git_text(Some(&handle.path), &["symbolic-ref", "HEAD"]),
                        format!("refs/heads/{BRANCH}")
                    );
                    fs::write(head, original).unwrap();
                    admin.join("refs")
                }
                "alternates" => {
                    seed.unsupported_metadata("alternates", "");
                    assert!(
                        seed.git_text(Some(&handle.path), &["count-objects", "-v"])
                            .contains("alternate: ")
                    );
                    common.join("objects/info/alternates")
                }
                "case" => {
                    // Same admin directory reached by another spelling on a case-insensitive volume.
                    let name = handle.invoking.0.file_name().unwrap().to_str().unwrap();
                    let variant = handle.invoking.0.with_file_name(name.to_uppercase());
                    if !variant.is_dir() {
                        continue;
                    }
                    let marker = root.join(".git");
                    fs::write(&marker, format!("gitdir: {}\n", variant.display())).unwrap();
                    marker
                }
                "format" => {
                    seed.git(&["config", "core.repositoryFormatVersion", "1"]);
                    seed.git(&["config", "extensions.objectFormat", "sha256"]);
                    let reference = common.join("refs/heads").join(BRANCH);
                    fs::write(reference, format!("{}\n", "a".repeat(64))).unwrap();
                    common.join("config")
                }
                _ => unreachable!(),
            };
            let before = snapshot(seed.temp.path());
            let error = recheck_account_worktree(root, &handle)
                .err()
                .unwrap_or_else(|| panic!("{change}: accepted changed attempt"));
            assert!(
                matches!(&error, AccountWorktreeFailure::Unsafe(path) if *path == expected),
                "{change}: {error:?}, expected {expected:?}"
            );
            assert_eq!(snapshot(seed.temp.path()), before, "{change}");
            assert_eq!(fs::read(&outside).unwrap(), b"outside canary", "{change}");
        }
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
            common: None,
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
        let tmp = handle.path.join(".mir-dispatch/tmp");
        assert!(tmp.is_dir());
        assert_eq!(fs::metadata(&tmp).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read_dir(tmp).unwrap().count(), 0);
        let mut evidence = snapshot(&handle.path);
        evidence.retain(|(path, _)| path != Path::new(".mir-dispatch/tmp"));
        assert_eq!(evidence, snapshot(&legacy_handle.path));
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
    fn account_dispatch_sinks_stop_on_changed_tree() {
        for slot in ["tree", "scratch", "tmp", "events.jsonl"] {
            let seed = Seed::new();
            let handle = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
            let held = recheck_account_worktree(&seed.root, &handle).unwrap();
            let mut sink = held.provider_sinks(&seed.root, &handle.path).unwrap();
            sink.append(r#"{"first": true}"#).unwrap();
            let events = handle.path.join(".mir-dispatch/events.jsonl");
            let path = match slot {
                "tree" => handle.path.clone(),
                "scratch" => handle.scratch.clone(),
                "tmp" => handle.path.join(".mir-dispatch/tmp"),
                _ => events.clone(),
            };
            let retained = path.with_extension("retained");
            fs::rename(&path, &retained).unwrap();
            if slot == "events.jsonl" {
                write_new(&path, b"canary");
            } else {
                fs::create_dir(&path).unwrap();
            }
            assert!(sink.append(r#"{"second": true}"#).is_err(), "{slot}");
            let original_events = if slot == "tree" {
                retained.join(".mir-dispatch/events.jsonl")
            } else if slot == "events.jsonl" {
                retained.clone()
            } else {
                events.clone()
            };
            assert_eq!(
                fs::read(original_events).unwrap(),
                b"{\"first\": true}\n",
                "{slot}"
            );
            assert!(retained.exists() && path.exists(), "{slot}");
        }
    }

    #[test]
    fn account_dispatch_sinks_stop_on_replaced_tree_with_original_dispatch() {
        let seed = Seed::new();
        let job = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &job).unwrap();
        let mut sink = held.provider_sinks(&seed.root, &job.path).unwrap();
        sink.append(r#"{"first": true}"#).unwrap();

        let retained = job.path.with_extension("retained");
        fs::rename(&job.path, &retained).unwrap();
        fs::create_dir(&job.path).unwrap();
        let dispatch = job.path.join(".mir-dispatch");
        fs::rename(retained.join(".mir-dispatch"), &dispatch).unwrap();

        assert!(sink.append(r#"{"second": true}"#).is_err());
        assert_eq!(
            fs::read(dispatch.join("events.jsonl")).unwrap(),
            b"{\"first\": true}\n"
        );
        assert!(retained.is_dir() && job.scratch.is_dir());
    }

    #[test]
    fn account_dispatch_sinks_stop_on_replaced_dispatch_with_original_tmp() {
        let seed = Seed::new();
        let job = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &job).unwrap();
        let mut sink = held.provider_sinks(&seed.root, &job.path).unwrap();
        sink.append(r#"{"first": true}"#).unwrap();

        let dispatch = job.path.join(".mir-dispatch");
        let retained = job.path.join(".mir-dispatch-retained");
        fs::rename(&dispatch, &retained).unwrap();
        fs::create_dir(&dispatch).unwrap();
        fs::rename(retained.join("tmp"), dispatch.join("tmp")).unwrap();

        assert!(sink.append(r#"{"second": true}"#).is_err());
        assert_eq!(
            fs::read(retained.join("events.jsonl")).unwrap(),
            b"{\"first\": true}\n"
        );
        assert!(!dispatch.join("events.jsonl").exists());
    }

    #[test]
    fn account_dispatch_sinks_stop_on_late_event_hard_link() {
        let seed = Seed::new();
        let job = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &job).unwrap();
        let mut sink = held.provider_sinks(&seed.root, &job.path).unwrap();
        sink.append(r#"{"first": true}"#).unwrap();

        let events = sink.events();
        let alias = events.with_extension("alias");
        fs::hard_link(&events, &alias).unwrap();

        assert!(sink.append(r#"{"second": true}"#).is_err());
        for path in [events, alias] {
            assert_eq!(fs::read(path).unwrap(), b"{\"first\": true}\n");
        }
    }

    #[test]
    fn account_dispatch_sinks_refuse_late_occupied_event_slot() {
        let seed = Seed::new();
        let job = create_account_dispatch_worktree(&seed.root, ID, BRIEF).unwrap();
        let held = recheck_account_worktree(&seed.root, &job).unwrap();
        let mut sink = held.provider_sinks(&seed.root, &job.path).unwrap();
        let events = sink.events();
        write_new(&events, b"canary\n");

        assert!(matches!(
            sink.verify(),
            Err(AccountWorktreeFailure::Unsafe(path)) if path == events
        ));
        assert!(sink.append(r#"{"first": true}"#).is_err());
        assert_eq!(fs::read(events).unwrap(), b"canary\n");
    }

    #[test]
    fn account_allocation_retains_partial_tree() {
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
