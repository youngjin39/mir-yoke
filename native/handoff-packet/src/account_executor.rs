//! Account supply validation and project scope for the native executor entry.
#![cfg(unix)]

use crate::{account_console, executor_admission, executor_process_unix};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Component, Path, PathBuf},
    process::{self, Command},
};

const PLUGIN: &str = "mir-lifecycle-hooks";
const CONSOLE: &str = "active/plugins/mir-lifecycle-hooks/bin/mir";
pub(crate) const SYSTEM_PATH: &str = "/usr/bin:/bin";
const SUPPLY_RECEIPT_BYTES: u64 = 1_048_576;
const SUPPLY_IMAGE_BYTES: u64 = 268_435_456;
pub const BACKGROUND_CHILD: &str = "--account-background-child";
/// The name and the help of the commands for this route.
pub const PROG: &str = "mir executor";
pub const ROOT_HELP: &str = r#"usage: mir executor [-h] [--jobs-db PATH]
                    {execute,status,result,cancel,resume,list-jobs,sweep} ...

One Codex run for a ledger entry, and the job registry.

positional arguments:
  {execute,status,result,cancel,resume,list-jobs,sweep}
    execute             Run Codex once for a ledger entry.
    status              Print job status from the JobRegistry.
    result              Print job result (exit_code, stdout, stderr, duration)
                        from the JobRegistry.
    cancel              Request cancellation of a background job.
    resume              Continue a stored job that a dispatch brief started.
    list-jobs           List background jobs, optionally filtered by status.
    sweep               Report advisory-overdue jobs and orphan dispatch
                        worktrees.

options:
  -h, --help            show this help message and exit
  --jobs-db PATH        Override path to jobs.db (default:
                        <repo_root>/tasks/jobs.db).
"#;

const SCOPE_REFUSAL: &str = "mir executor: account project scope refused\n";

const SUPPLY_REFUSAL: &str =
    "mir: account executor unavailable; sync Mir capabilities for this account\n";

/// Staged account dispatch failures.
#[derive(Debug)]
pub enum DispatchGateError {
    Supply,
    Scope,
    Compatibility,
    BriefLimit(crate::executor_target_policy::PolicyFailure),
    Brief(crate::executor_target_policy::PolicyFailure),
    Policy(String),
    Provider(crate::executor_dispatch_provider::Error),
    VerifierReason(String),
    Verifier(crate::executor_verifier::Error),
    VerifierScratch {
        source: Box<Self>,
        paths: [PathBuf; 2],
    },
}

impl DispatchGateError {
    pub(crate) fn unsupported_form(&self) -> bool {
        matches!(self, Self::Compatibility | Self::BriefLimit(_))
    }

    /// Fixed account entry output for refusals. Native diagnostics retain their payload.
    pub fn refusal_output(&self) -> Option<(String, String, i32)> {
        match self {
            Self::Supply => Some((String::new(), SUPPLY_REFUSAL.into(), 127)),
            Self::Scope => Some(scope_output()),
            Self::Compatibility => {
                Some((String::new(), compatibility_text("execute --dispatch"), 2))
            }
            Self::Brief(_) | Self::BriefLimit(_) | Self::Policy(_) | Self::Provider(_) => None,
            Self::VerifierReason(_) | Self::Verifier(_) => None,
            Self::VerifierScratch { source, .. } => source.refusal_output(),
        }
    }
}

/// Verified Codex provider and its account state.
#[derive(Debug)]
pub struct VerifiedCodex {
    artifact: VerifiedAccountArtifact,
    receipt: ReceiptStamp,
    image: (u64, u64),
}

#[derive(Debug)]
struct VerifiedAccountArtifact {
    home: PathBuf,
    path: PathBuf,
    size: u64,
    digest: String,
    uid: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct ReceiptStamp(u64, u64, String);

fn provider_receipt(home: &Path) -> Option<(Vec<u8>, ReceiptStamp)> {
    let path = home.join("active.json");
    let file = open_regular(&path)?;
    let metadata = file.metadata().ok()?;
    let bytes = read_bounded(file, "active.json", SUPPLY_RECEIPT_BYTES).ok()?;
    let current = fs::symlink_metadata(path).ok()?;
    let (dev, ino) = (metadata.dev(), metadata.ino());
    if !current.is_file() || (current.dev(), current.ino()) != (dev, ino) {
        return None;
    }
    let stamp = ReceiptStamp(dev, ino, crate::digest::sha256(&bytes));
    Some((bytes, stamp))
}

#[cfg(test)]
type ProviderHook = fn(&Path, &str);

#[cfg(test)]
thread_local! {
    static PROVIDER_HOOK: std::cell::Cell<Option<ProviderHook>> = const { std::cell::Cell::new(None) };
}

fn account_bin(home: &Path) -> Result<PathBuf, DispatchGateError> {
    home.join(CONSOLE)
        .parent()
        .map(Path::to_owned)
        .ok_or(DispatchGateError::Supply)
}

impl VerifiedCodex {
    /// Verify supply and provisioned provider state before any job effect.
    pub fn verify(home: &Path) -> Result<Self, DispatchGateError> {
        let (artifact, receipt) = VerifiedAccountArtifact::pinned(home, "codex")?;
        artifact.check_home()?;
        let image = artifact.recheck()?;
        Ok(Self {
            artifact,
            receipt,
            image,
        })
    }

    pub(crate) fn recheck(&self) -> Result<(), DispatchGateError> {
        if !provider_receipt(&self.artifact.home).is_some_and(|(_, stamp)| stamp == self.receipt)
            || self.artifact.recheck()? != self.image
        {
            return Err(DispatchGateError::Supply);
        }
        Ok(())
    }
}

impl VerifiedAccountArtifact {
    fn pinned(home: &Path, name: &str) -> Result<(Self, ReceiptStamp), DispatchGateError> {
        let bin = account_bin(home)?;
        if !home.is_absolute() || !account_console::real_directory(&bin) || !unlocked(home) {
            return Err(DispatchGateError::Supply);
        }
        let (bytes, stamp) = provider_receipt(home).ok_or(DispatchGateError::Supply)?;
        let receipt = account_receipt(home, &bytes).ok_or(DispatchGateError::Supply)?;
        let target = target_triple().ok_or(DispatchGateError::Supply)?;
        let (size, digest) =
            artifact_pin(&receipt, name, &target).ok_or(DispatchGateError::Supply)?;
        let uid = account_uid();
        Ok((
            Self {
                home: home.to_owned(),
                path: bin.join(name),
                size,
                digest: digest.into(),
                uid,
            },
            stamp,
        ))
    }

    fn recheck(&self) -> Result<(u64, u64), DispatchGateError> {
        if !unlocked(&self.home)
            || !self
                .path
                .parent()
                .is_some_and(account_console::real_directory)
        {
            return Err(DispatchGateError::Supply);
        }
        #[cfg(test)]
        if let Some(hook) = PROVIDER_HOOK.with(std::cell::Cell::get) {
            hook(&self.path, "open");
        }
        // Every component from / is opened without following a link; the leaf opens from that held parent.
        let held = crate::adoption_fs::parent(&self.home, &self.path)
            .map_err(|_| DispatchGateError::Supply)?;
        let file = held.open_file().map_err(|_| DispatchGateError::Supply)?;
        let metadata = file.metadata().map_err(|_| DispatchGateError::Supply)?;
        let size = metadata.len();
        if !metadata.is_file()
            || size > SUPPLY_IMAGE_BYTES
            || size != self.size
            || metadata.nlink() != 1
            || metadata.mode() & 0o111 == 0
            || !executor_process_unix::path_access(&self.path, libc::X_OK)
        {
            return Err(DispatchGateError::Supply);
        }
        let mut bytes = Vec::new();
        file.take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| DispatchGateError::Supply)?;
        if bytes.len() as u64 != size
            || !native_executable(&bytes)
            || crate::digest::sha256(&bytes) != self.digest
        {
            return Err(DispatchGateError::Supply);
        }
        #[cfg(test)]
        if let Some(hook) = PROVIDER_HOOK.with(std::cell::Cell::get) {
            hook(&self.path, "final");
        }
        // Pathname exec can race after this stat until kernel path resolution.
        // Same-length in-place writes can also change the image before that point.
        if held.verify_parent(&self.home, &self.path).is_err()
            || !fs::symlink_metadata(&self.path).is_ok_and(|current| {
                current.is_file()
                    && current.nlink() == 1
                    && current.dev() == metadata.dev()
                    && current.ino() == metadata.ino()
                    && current.len() == size
                    && current.mode() == metadata.mode()
            })
        {
            return Err(DispatchGateError::Supply);
        }
        Ok((metadata.dev(), metadata.ino()))
    }

    fn check_home(&self) -> Result<PathBuf, DispatchGateError> {
        self.check_home_with_owners([self.uid; 2])
    }

    fn check_home_with_owners(&self, owners: [u32; 2]) -> Result<PathBuf, DispatchGateError> {
        let home = self.home.join("provider-home");
        for (directory, uid) in [&home, &home.join(".codex")].into_iter().zip(owners) {
            if !fs::symlink_metadata(directory).is_ok_and(|metadata| {
                metadata.is_dir() && metadata.uid() == uid && metadata.mode() & 0o022 == 0
            }) {
                return Err(DispatchGateError::Supply);
            }
        }
        Ok(home)
    }
}

impl VerifiedCodex {
    pub(crate) fn command(
        &self,
        sinks: &crate::executor_worktree::CheckedProviderSinks<'_, '_>,
        session: &str,
    ) -> Result<Command, DispatchGateError> {
        let home = self.artifact.check_home()?;
        let mut command = account_command(&self.artifact.path);
        command
            .arg("app-server")
            .current_dir(sinks.tree())
            .env_clear()
            .env("PATH", SYSTEM_PATH)
            .env("LC_ALL", "C")
            .env("CODEX_HOME", home.join(".codex"))
            .env("HOME", home)
            .env("TMPDIR", sinks.tmp())
            .env("MIR_CODEX_SESSION_ID", session)
            .env("CODEX_EVENTS_FILE", sinks.events());
        Ok(command)
    }
}

#[derive(Debug)]
pub(crate) struct VerifiedAccountVerifier(VerifiedAccountArtifact);

impl VerifiedAccountVerifier {
    pub(crate) fn path(&self) -> &Path {
        &self.0.path
    }

    pub(crate) fn recheck(&self) -> Result<(), DispatchGateError> {
        self.0.recheck().map(|_| ())
    }

    pub(crate) fn uid(&self) -> u32 {
        self.0.uid
    }
}

fn valid_verifier_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 64
        && matches!(bytes.next(), Some(b'a'..=b'z' | b'0'..=b'9'))
        && bytes.all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

pub(crate) fn admit_account_verifiers(
    home: &Path,
    config: &crate::executor_local::LocalConfig,
    ids: &[&str],
) -> Result<Vec<VerifiedAccountVerifier>, DispatchGateError> {
    verify_account_verifiers(home, account_verifier_form(home, config, ids)?)
}

pub(crate) fn account_verifier_form(
    home: &Path,
    config: &crate::executor_local::LocalConfig,
    ids: &[&str],
) -> Result<Vec<String>, DispatchGateError> {
    use crate::executor_local::Error;

    if ids.is_empty() {
        return Err(DispatchGateError::VerifierReason(
            "no-verification-commands (fail-closed)".into(),
        ));
    }
    if let Some(id) = ids.iter().find(|id| !valid_verifier_id(id)) {
        return Err(DispatchGateError::VerifierReason(format!(
            "invalid-verifier:{id}"
        )));
    }
    let commands = config.verifier_commands(ids).map_err(|error| match error {
        Error::Invalid(reason)
            if reason.starts_with("unknown-verifier:")
                || reason.starts_with("invalid-verifier:") =>
        {
            DispatchGateError::VerifierReason(reason)
        }
        _ => DispatchGateError::Compatibility,
    })?;
    let verifier_env = config.verifier_env().map_err(|error| {
        DispatchGateError::Verifier(crate::executor_verifier::Error::Local(error))
    })?;
    if (config.raw().contains_key("verifier_env") && verifier_env == "inherit")
        || config.raw().contains_key("child_env_extra_keys")
    {
        return Err(DispatchGateError::Compatibility);
    }
    let bin = account_bin(home)?;
    let names: Vec<_> = ids
        .iter()
        .map(|id| format!("executor-verifier-{id}"))
        .collect();
    for (name, argv) in names.iter().zip(commands) {
        let program = Path::new(&argv[0]);
        if argv.len() != 1
            || !program.is_absolute()
            || program.as_os_str() != bin.join(name).as_os_str()
        {
            return Err(DispatchGateError::Compatibility);
        }
    }
    Ok(names)
}

pub(crate) fn verify_account_verifiers(
    home: &Path,
    names: Vec<String>,
) -> Result<Vec<VerifiedAccountVerifier>, DispatchGateError> {
    names
        .into_iter()
        .map(|name| {
            let (artifact, _) = VerifiedAccountArtifact::pinned(home, &name)?;
            artifact.recheck()?;
            Ok(VerifiedAccountVerifier(artifact))
        })
        .collect()
}

fn native_executable(bytes: &[u8]) -> bool {
    #[cfg(target_os = "macos")]
    {
        match bytes.get(..4) {
            Some([0xca, 0xfe, 0xba, 0xbe]) => fat_macho(bytes, false, 20),
            Some([0xbe, 0xba, 0xfe, 0xca]) => fat_macho(bytes, true, 20),
            Some([0xca, 0xfe, 0xba, 0xbf]) => fat_macho(bytes, false, 32),
            Some([0xbf, 0xba, 0xfe, 0xca]) => fat_macho(bytes, true, 32),
            _ => thin_macho(bytes),
        }
    }
    #[cfg(target_os = "linux")]
    {
        elf_executable(bytes)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = bytes;
        false
    }
}

/// An executable or shared ELF image with a nonempty program-header table inside the file.
#[cfg(any(target_os = "linux", test))]
fn elf_executable(bytes: &[u8]) -> bool {
    let (wide, header) = match bytes.get(..7) {
        Some([0x7f, b'E', b'L', b'F', 1, 1 | 2, 1]) => (false, 52),
        Some([0x7f, b'E', b'L', b'F', 2, 1 | 2, 1]) => (true, 64),
        _ => return false,
    };
    if bytes.len() < header {
        return false;
    }
    let little = bytes[5] == 1;
    let number = |range: std::ops::Range<usize>| {
        let mut field = [0; 8];
        let part = &bytes[range];
        if little {
            field[..part.len()].copy_from_slice(part);
            u64::from_le_bytes(field)
        } else {
            field[8 - part.len()..].copy_from_slice(part);
            u64::from_be_bytes(field)
        }
    };
    let (offset, entry, count) = if wide {
        (number(32..40), number(54..56), number(56..58))
    } else {
        (number(28..32), number(42..44), number(44..46))
    };
    matches!(number(16..18), 2 | 3)
        && entry > 0
        && count > 0
        && entry
            .checked_mul(count)
            .and_then(|table| table.checked_add(offset))
            .is_some_and(|end| end <= bytes.len() as u64)
}

#[cfg(target_os = "macos")]
fn thin_macho(bytes: &[u8]) -> bool {
    let (little, minimum) = match bytes.get(..4) {
        Some([0xfe, 0xed, 0xfa, 0xce]) => (false, 28),
        Some([0xce, 0xfa, 0xed, 0xfe]) => (true, 28),
        Some([0xfe, 0xed, 0xfa, 0xcf]) => (false, 32),
        Some([0xcf, 0xfa, 0xed, 0xfe]) => (true, 32),
        _ => return false,
    };
    // An executable needs load commands, and they must lie inside the image.
    bytes.len() >= minimum
        && macho_number(&bytes[12..16], little) == 2
        && macho_number(&bytes[16..20], little) > 0
        && (minimum as u64)
            .checked_add(macho_number(&bytes[20..24], little))
            .is_some_and(|end| end > minimum as u64 && end <= bytes.len() as u64)
}

#[cfg(target_os = "macos")]
fn macho_number(bytes: &[u8], little: bool) -> u64 {
    let mut field = [0; 8];
    if little {
        field[..bytes.len()].copy_from_slice(bytes);
        u64::from_le_bytes(field)
    } else {
        field[8 - bytes.len()..].copy_from_slice(bytes);
        u64::from_be_bytes(field)
    }
}

#[cfg(target_os = "macos")]
fn fat_macho(bytes: &[u8], little: bool, entry_size: usize) -> bool {
    let Some(count) = bytes.get(4..8) else {
        return false;
    };
    let count = macho_number(count, little) as usize;
    if count == 0 || count > (bytes.len() - 8) / entry_size {
        return false;
    }
    let table_end = 8 + count * entry_size;
    let width = if entry_size == 20 { 4 } else { 8 };
    bytes[8..table_end].chunks_exact(entry_size).all(|entry| {
        let offset = macho_number(&entry[8..8 + width], little) as usize;
        let size = macho_number(&entry[8 + width..8 + 2 * width], little) as usize;
        offset >= table_end
            && offset
                .checked_add(size)
                .and_then(|end| bytes.get(offset..end))
                .is_some_and(thin_macho)
    })
}

/// Open a selected checkout input through held directory descriptors.
pub(crate) fn read_dispatch_input(
    root: &Path,
    path: &Path,
    limit: u64,
    limit_message: &str,
) -> Result<Option<(PathBuf, Vec<u8>)>, DispatchGateError> {
    bounded_dispatch_input(
        root,
        path,
        limit,
        limit_message,
        false,
        DispatchGateError::Brief,
        || {},
    )
    .map(|entry| entry.map(|(path, bytes, _)| (path, bytes)))
}

pub(crate) fn read_staged_dispatch_input(
    root: &Path,
    path: &Path,
    limit: u64,
    limit_message: &str,
) -> Result<Option<(PathBuf, Vec<u8>)>, DispatchGateError> {
    read_stamped_dispatch_input(root, path, limit, limit_message)
        .map(|entry| entry.map(|(path, bytes, _)| (path, bytes)))
}

pub(crate) type StampedInput = (PathBuf, Vec<u8>, (u64, u64));

pub(crate) fn read_stamped_dispatch_input(
    root: &Path,
    path: &Path,
    limit: u64,
    limit_message: &str,
) -> Result<Option<StampedInput>, DispatchGateError> {
    bounded_dispatch_input(
        root,
        path,
        limit,
        limit_message,
        true,
        DispatchGateError::Brief,
        || {},
    )
}

pub(crate) fn read_dispatch_brief_input(
    root: &Path,
    path: &Path,
    limit: u64,
) -> Result<Option<(PathBuf, Vec<u8>)>, DispatchGateError> {
    bounded_dispatch_input(
        root,
        path,
        limit,
        "DispatchBrief input exceeds configured input_limit_bytes",
        true,
        DispatchGateError::BriefLimit,
        || {},
    )
    .map(|entry| entry.map(|(path, bytes, _)| (path, bytes)))
}

fn bounded_dispatch_input(
    root: &Path,
    path: &Path,
    limit: u64,
    limit_message: &str,
    single_link: bool,
    limit_error: impl FnOnce(crate::executor_target_policy::PolicyFailure) -> DispatchGateError,
    before_open: impl FnOnce(),
) -> Result<Option<StampedInput>, DispatchGateError> {
    use crate::{adoption_fs::parent, executor_brief_profile::io_failure};
    let relative = path
        .strip_prefix(root)
        .map_err(|_| DispatchGateError::Scope)?;
    let mut parts = relative.components().peekable();
    let mut checked = root.to_owned();
    let root_marker = root.join(".git");
    let anchor = parent(root, &root_marker).map_err(|_| DispatchGateError::Scope)?;
    let mut markers = Vec::new();
    while let Some(component) = parts.next() {
        match component {
            Component::Normal(name) => {
                checked.push(name);
                if parts.peek().is_some() {
                    let marker = checked.join(".git");
                    match parent(root, &marker) {
                        Ok(held)
                            if held
                                .identity()
                                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
                        {
                            markers.push((marker, held));
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                        _ => return Err(DispatchGateError::Scope),
                    }
                }
            }
            Component::CurDir => (),
            Component::ParentDir if checked != root => {
                checked.pop();
            }
            _ => return Err(DispatchGateError::Scope),
        }
    }
    let held = parent(root, &checked).map_err(|_| DispatchGateError::Scope)?;
    before_open();
    let io_error = |error| DispatchGateError::Brief(io_failure(error, &checked));
    #[cfg(test)]
    admission_checks::record(admission_checks::Check::Read(checked.clone()));
    let opened = held.open_file();
    anchor
        .verify_parent(root, &root_marker)
        .map_err(|_| DispatchGateError::Scope)?;
    held.verify_parent(root, &checked)
        .map_err(|_| DispatchGateError::Scope)?;
    for (marker, directory) in markers {
        directory
            .verify_parent(root, &marker)
            .map_err(|_| DispatchGateError::Scope)?;
        if !directory
            .identity()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return Err(DispatchGateError::Scope);
        }
    }
    let file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            return Err(DispatchGateError::Scope);
        }
        Err(error) => return Err(io_error(error)),
    };
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() || (single_link && metadata.nlink() != 1) {
        return Err(DispatchGateError::Scope);
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > limit {
        return Err(limit_error(crate::executor_target_policy::PolicyFailure {
            kind: "ValueError".into(),
            message: limit_message.into(),
            stderr: None,
        }));
    }
    Ok(Some((checked, bytes, (metadata.dev(), metadata.ino()))))
}

#[allow(unsafe_code)]
fn account_uid() -> u32 {
    // SAFETY: getuid takes no arguments and returns the real UID.
    unsafe { libc::getuid() }
}

fn account_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg(test)]
    admission_checks::record(admission_checks::Check::Command);
    Command::new(program)
}

#[cfg(test)]
pub(crate) mod admission_checks {
    use super::PathBuf;
    use std::cell::RefCell;

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum Check {
        Command,
        Read(PathBuf),
        Leaf(PathBuf),
    }

    thread_local! {
        static CHECKS: RefCell<Option<Vec<Check>>> = const { RefCell::new(None) };
    }

    pub(super) fn record(check: Check) {
        CHECKS.with_borrow_mut(|checks| {
            if let Some(checks) = checks {
                checks.push(check);
            }
        });
    }

    pub(crate) fn capture<T>(run: impl FnOnce() -> T) -> (T, Vec<Check>) {
        CHECKS.set(Some(Vec::new()));
        let result = run();
        (result, CHECKS.take().unwrap())
    }
}

/// Check every traversed directory below the root, including before any '..'.
/// The caller handles the leaf and whether it may be absent.
pub(crate) fn dispatch_file(root: &Path, path: &Path) -> Result<PathBuf, DispatchGateError> {
    checked_dispatch_file(root, path, true)
}

pub(crate) fn existing_dispatch_file(
    root: &Path,
    path: &Path,
) -> Result<PathBuf, DispatchGateError> {
    checked_dispatch_file(root, path, false)
}

fn checked_dispatch_file(
    root: &Path,
    path: &Path,
    allow_missing: bool,
) -> Result<PathBuf, DispatchGateError> {
    if !root.is_absolute() || !account_console::real_directory(root) {
        return Err(DispatchGateError::Scope);
    }
    let relative = path
        .strip_prefix(root)
        .map_err(|_| DispatchGateError::Scope)?;
    let mut components = relative.components().peekable();
    let mut checked = root.to_owned();
    while let Some(component) = components.next() {
        match component {
            Component::Normal(name) => {
                checked.push(name);
                if components.peek().is_some() {
                    match fs::symlink_metadata(&checked) {
                        Ok(metadata) if metadata.is_dir() && git_marker_missing(&checked) => (),
                        Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {}
                        _ => return Err(DispatchGateError::Scope),
                    }
                } else {
                    #[cfg(test)]
                    admission_checks::record(admission_checks::Check::Leaf(checked.clone()));
                    match fs::symlink_metadata(&checked) {
                        Ok(metadata) if metadata.is_file() => return Ok(checked),
                        Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {
                            return Ok(checked);
                        }
                        _ => return Err(DispatchGateError::Scope),
                    }
                }
            }
            Component::CurDir => (),
            Component::ParentDir if checked != root => {
                checked.pop();
            }
            _ => return Err(DispatchGateError::Scope),
        }
    }
    Err(DispatchGateError::Scope)
}

fn supply_refused() -> ! {
    eprintln!("mir: account executor unavailable; sync Mir capabilities for this account");
    process::exit(127)
}

fn lowercase_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// Target row used by the account receipt validator.
pub fn target_triple() -> Option<String> {
    // Match ordinary distribution triples, including their ABI. A variant
    // such as x86_64 Linux x32 cannot select the ordinary x86_64 GNU row.
    if !cfg!(all(
        target_pointer_width = "64",
        target_endian = "little",
        target_abi = ""
    )) {
        return None;
    }
    let linux = cfg!(all(target_os = "linux", target_vendor = "unknown"));
    let platform = if cfg!(all(target_os = "macos", target_vendor = "apple")) {
        "apple-darwin"
    } else if linux && cfg!(target_env = "gnu") {
        "unknown-linux-gnu"
    } else if linux && cfg!(target_env = "musl") {
        "unknown-linux-musl"
    } else {
        return None;
    };
    let arch = std::env::consts::ARCH;
    matches!(arch, "aarch64" | "x86_64").then(|| format!("{arch}-{platform}"))
}

fn open_regular(path: &Path) -> Option<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

pub(crate) fn file_limit(member: &str, bound: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        format!("{member} exceeds {bound} bytes"),
    )
}

pub(crate) fn read_bounded(file: File, member: &str, bound: u64) -> io::Result<Vec<u8>> {
    if file.metadata()?.len() > bound {
        return Err(file_limit(member, bound));
    }
    let mut bytes = Vec::new();
    file.take(bound + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > bound {
        return Err(file_limit(member, bound));
    }
    Ok(bytes)
}

pub(crate) fn sweep_file(path: &Path, member: &str, bound: u64) -> io::Result<Option<Vec<u8>>> {
    let single_file = |metadata: &fs::Metadata| metadata.is_file() && metadata.nlink() == 1;
    let invalid = || io::Error::new(io::ErrorKind::PermissionDenied, "unsafe sweep file");
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(metadata) if single_file(&metadata) => (),
        _ => return Err(invalid()),
    }
    let file = open_regular(path).ok_or_else(invalid)?;
    if !single_file(&file.metadata()?) {
        return Err(invalid());
    }
    read_bounded(file, member, bound).map(Some)
}

fn supply_bound<T>(result: io::Result<T>) -> Option<T> {
    result
        .inspect_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                eprintln!("mir: {error}");
            }
        })
        .ok()
}

fn unlocked(home: &Path) -> bool {
    matches!(
        fs::symlink_metadata(home.join(".apply.lock")),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    )
}

fn artifact_row<'a>(receipt: &'a Value, name: &str, target: &str) -> Option<(u64, &'a str)> {
    artifact_pin_with_diagnostics(receipt, name, target, true)
}

fn artifact_pin<'a>(receipt: &'a Value, name: &str, target: &str) -> Option<(u64, &'a str)> {
    artifact_pin_with_diagnostics(receipt, name, target, false)
}

fn artifact_pin_with_diagnostics<'a>(
    receipt: &'a Value,
    name: &str,
    target: &str,
    diagnostics: bool,
) -> Option<(u64, &'a str)> {
    let artifact = &receipt["native_artifacts"][name];
    if artifact["plugin"].as_str()? != PLUGIN
        || artifact["install_path"].as_str()? != format!("bin/{name}")
    {
        return None;
    }
    let row = &artifact["targets"][target];
    let size = row["size"].as_u64()?;
    if size > SUPPLY_IMAGE_BYTES {
        return if diagnostics {
            supply_bound(Err(file_limit(name, SUPPLY_IMAGE_BYTES)))
        } else {
            None
        };
    }
    let digest = row["sha256"].as_str()?;
    (size > 0 && lowercase_hex(digest, 64)).then_some((size, digest))
}

fn artifact_matches(path: &Path, (size, digest): (u64, &str)) -> Option<bool> {
    let file = open_regular(path)?;
    let length = file.metadata().ok()?.len();
    if length > SUPPLY_IMAGE_BYTES {
        return supply_bound(Err(file_limit(
            path.file_name()?.to_str()?,
            SUPPLY_IMAGE_BYTES,
        )));
    }
    if length != size || !executor_process_unix::path_access(path, libc::X_OK) {
        return Some(false);
    }
    let mut bytes = Vec::new();
    file.take(size.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes.len() as u64 == size && crate::digest::sha256(&bytes) == digest)
}

fn verified_query(home: &Path, console: &Path) -> Option<PathBuf> {
    if account_console::resolve().as_deref() != Some(console) || !unlocked(home) {
        return None;
    }
    let receipt = supply_bound(read_bounded(
        open_regular(&home.join("active.json"))?,
        "active.json",
        SUPPLY_RECEIPT_BYTES,
    ))?;
    let receipt = account_receipt(home, &receipt)?;
    let target = target_triple()?;
    let console_row = artifact_row(&receipt, "mir", &target)?;
    let query_row = artifact_row(&receipt, "executor-query", &target)?;
    let bin = console.parent()?;
    let query = bin.join("executor-query");
    if !account_console::real_directory(bin)
        || !artifact_matches(console, console_row)?
        || !artifact_matches(&query, query_row)?
    {
        return None;
    }
    Some(query)
}

fn account_receipt(home: &Path, bytes: &[u8]) -> Option<Value> {
    let receipt: Value = serde_json::from_slice(bytes).ok()?;
    (receipt["schema_version"].as_u64()? == 2
        && lowercase_hex(receipt["commit"].as_str()?, 40)
        && receipt["materialized_root"].as_str()? == home.join("active").to_str()?)
    .then_some(receipt)
}

/// Replace an account-shaped console with its verified sibling. Other paths return.
pub fn launch(args: &[OsString]) {
    let Ok(console) = std::env::current_exe().and_then(fs::canonicalize) else {
        return;
    };
    if !console.ends_with(CONSOLE) {
        return;
    }
    let Some(home) = console
        .ancestors()
        .nth(Path::new(CONSOLE).components().count())
    else {
        supply_refused();
    };
    let Some(query) = verified_query(home, &console) else {
        supply_refused();
    };
    if args.iter().any(|arg| arg == BACKGROUND_CHILD) {
        eprintln!("usage: mir executor [options] <subcommand>");
        eprintln!("mir executor: error: unrecognized arguments: {BACKGROUND_CHILD}");
        process::exit(2);
    }
    let Some(scope) = Scope::discover(home) else {
        process::exit(scope_refusal());
    };
    // The account user can replace files after verification and before exec.
    // The supply directory is trusted to that user.
    if unlocked(home) {
        let _ = account_command(query)
            .arg("--account-executor")
            .arg(home)
            .arg("--home-root")
            .arg(scope.invoking())
            .args(args)
            .env_remove("MIR_EXECUTOR_OWNED_RECEIPT")
            .env_remove("MIR_EXECUTOR_DECLINE_TRACE")
            .exec();
    }
    supply_refused();
}

/// Confirm this process is running the currently verified account query.
pub fn verify_query_image(home: &Path) {
    let query = verified_query(home, &home.join(CONSOLE));
    // The parent verified the image before exec. Compare its canonical path with the verified install path.
    // The OS provides no portable running-image identity to detect same-user replacement at that path after exec.
    let running = std::env::current_exe().and_then(fs::canonicalize).ok();
    if query.is_none() || query != running || !unlocked(home) {
        supply_refused();
    }
}

fn has_git_marker(root: &Path) -> bool {
    fs::symlink_metadata(root.join(".git"))
        .is_ok_and(|metadata| metadata.is_dir() || metadata.is_file())
}

/// Check a resolved write parent without following any Git marker links.
pub(crate) fn mutation_parent_allowed(parent: &Path, root: &Path) -> bool {
    parent.starts_with(root)
        && parent
            .ancestors()
            .take_while(|&dir| dir != root)
            .all(git_marker_missing)
}

fn git_marker_missing(root: &Path) -> bool {
    matches!(
        fs::symlink_metadata(root.join(".git")),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    )
}

fn outside_home(home: &Path, path: &Path) -> bool {
    !path.starts_with(home)
}

/// The account home, real cwd and nearest invoking Git checkout.
pub struct Scope {
    home: PathBuf,
    cwd: PathBuf,
    invoking: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DispatchCheckoutStamp {
    identities: [(u64, u64); 3],
    git_pointer_digest: Option<String>,
}

impl Scope {
    fn discover(home: &Path) -> Option<Self> {
        if !home.is_absolute() || !account_console::real_directory(home) {
            return None;
        }
        let cwd = fs::canonicalize(std::env::current_dir().ok()?).ok()?;
        let invoking = cwd
            .ancestors()
            .find(|path| !git_marker_missing(path))?
            .to_owned();
        (has_git_marker(&invoking) && outside_home(home, &cwd) && outside_home(home, &invoking))
            .then_some(Self {
                home: home.to_owned(),
                cwd,
                invoking,
            })
    }

    /// Validate the internal root against the invoking checkout.
    pub fn from_prefix(home: &Path, invoking: &Path) -> Option<Self> {
        Self::discover(home).filter(|scope| scope.invoking == invoking)
    }

    #[cfg(test)]
    pub(crate) fn from_test_checkout(home: &Path, root: &Path) -> Self {
        assert!(has_git_marker(root) && outside_home(home, root));
        Self {
            home: home.into(),
            cwd: root.into(),
            invoking: root.into(),
        }
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub(crate) fn dispatch_checkout_stamp(
        root: &Path,
        cwd: &Path,
    ) -> Result<DispatchCheckoutStamp, DispatchGateError> {
        let scope = DispatchGateError::Scope;
        if !mutation_parent_allowed(cwd, root) || !has_git_marker(root) {
            return Err(scope);
        }
        let marker = root.join(".git");
        let mut identities = [(0, 0); 3];
        let mut git_pointer_digest = None;
        for (entry, path) in identities.iter_mut().zip([root, cwd, &marker]) {
            if path.canonicalize().as_deref().ok() != Some(path) {
                return Err(scope);
            }
            let info = fs::symlink_metadata(path).map_err(|_| DispatchGateError::Scope)?;
            *entry = (info.dev(), info.ino());
            if path == marker && info.is_file() {
                let (_, bytes, identity) = read_stamped_dispatch_input(
                    root,
                    &marker,
                    crate::executor_worktree::ACCOUNT_GIT_METADATA_LIMIT as u64,
                    ".git pointer exceeds its size limit",
                )
                .map_err(|_| DispatchGateError::Scope)?
                .ok_or(DispatchGateError::Scope)?;
                if identity != *entry {
                    return Err(scope);
                }
                git_pointer_digest = Some(crate::digest::sha256(&bytes));
            }
        }
        Ok(DispatchCheckoutStamp {
            identities,
            git_pointer_digest,
        })
    }

    /// Real working directory for relative arguments.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Default target and source of invoking-side authorization.
    pub fn invoking(&self) -> &Path {
        &self.invoking
    }

    /// Walk only inside the invoking checkout, checking aliases before following them.
    pub(crate) fn sweep_directory(&self, path: &Path, aliases: bool) -> Option<PathBuf> {
        fn walk(
            root: &Path,
            mut current: PathBuf,
            path: &Path,
            aliases: bool,
            links_left: &mut u8,
        ) -> Option<PathBuf> {
            let path = if path.is_absolute() {
                current = root.to_owned();
                path.strip_prefix(root).ok()?
            } else {
                path
            };
            for component in path.components() {
                match component {
                    Component::CurDir => (),
                    Component::ParentDir => {
                        if current == root || !current.pop() {
                            return None;
                        }
                    }
                    Component::Normal(name) => {
                        let candidate = current.join(name);
                        match fs::symlink_metadata(&candidate) {
                            Ok(meta) if meta.is_dir() && git_marker_missing(&candidate) => {
                                current = candidate;
                            }
                            Ok(meta) if meta.is_symlink() && aliases => {
                                *links_left = links_left.checked_sub(1)?;
                                current = walk(
                                    root,
                                    current,
                                    &fs::read_link(&candidate).ok()?,
                                    aliases,
                                    links_left,
                                )?;
                            }
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                current = candidate;
                            }
                            _ => return None,
                        }
                    }
                    _ => return None,
                }
            }
            Some(current)
        }
        walk(&self.invoking, self.cwd.clone(), path, aliases, &mut 40)
    }

    /// Resolve a requested checkout outside the capability home.
    pub fn checkout(&self, root: &Path) -> Option<PathBuf> {
        fs::canonicalize(self.cwd.join(root)).ok().filter(|target| {
            outside_home(&self.home, target) && target.is_dir() && has_git_marker(target)
        })
    }

    /// Resolve the requested checkout and require invoking-side cross-root authorization.
    pub fn target(&self, root: &Path) -> Result<Option<PathBuf>, String> {
        let Some(target) = self.checkout(root) else {
            return Ok(None);
        };
        if target == self.invoking || self.authorize(&target)? {
            return Ok(Some(target));
        }
        Ok(None)
    }

    pub(crate) fn reexec_background(&self, args: &[OsString]) -> ! {
        let Some(query) = verified_query(&self.home, &self.home.join(CONSOLE)) else {
            supply_refused();
        };
        if unlocked(&self.home) {
            let _ = account_command(query)
                .arg("--account-executor")
                .arg(&self.home)
                .arg("--home-root")
                .arg(&self.invoking)
                .arg(BACKGROUND_CHILD)
                .args(args)
                .exec();
        }
        supply_refused();
    }

    // Use the same invoking native policy as executor_admission::authorize_command.
    // Its process adapter inherits caller Git settings, so the account adapter
    // supplies the fixed probe environment here and to the policy's own probes.
    fn authorize(&self, target: &Path) -> Result<bool, String> {
        let Some(policy) = executor_admission::native_policy(&self.invoking)?
            .filter(|policy| policy.has_authorize_target())
        else {
            return Ok(false);
        };
        let environment = git_probe_environment();
        let probe = account_command("git")
            .arg("-C")
            .arg(&self.invoking)
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(&self.cwd)
            .env_clear()
            .envs(&environment)
            .output();
        let valid_root = probe.is_ok_and(|output| {
            output.status.success()
                && String::from_utf8(output.stderr).is_ok()
                && String::from_utf8(output.stdout).is_ok_and(|stdout| {
                    fs::canonicalize(self.cwd.join(crate::python_json::python_strip(&stdout)))
                        .is_ok_and(|root| root == self.invoking)
                })
        });
        Ok(valid_root
            && policy
                .authorize(&self.cwd, target, &json!({"family": null}), &environment)
                .is_ok())
    }
}

fn git_probe_environment() -> BTreeMap<OsString, OsString> {
    BTreeMap::from([("PATH".into(), SYSTEM_PATH.into())])
}

pub(crate) fn sweep_git() -> Command {
    let mut command = account_command("/usr/bin/git");
    command
        .env_clear()
        .envs(git_probe_environment())
        .envs([
            ("LC_ALL", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_NO_LAZY_FETCH", "1"),
        ])
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.excludesFile=/dev/null",
            "-c",
            "maintenance.auto=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "diff.ignoreSubmodules=all",
        ]);
    command
}

/// Scope refusal text, also used by the policy query output adapter.
pub fn scope_output() -> (String, String, i32) {
    (String::new(), SCOPE_REFUSAL.into(), 2)
}

/// Write the fixed scope refusal and return its exit status.
pub fn scope_refusal() -> i32 {
    let _ = io::stderr().lock().write_all(SCOPE_REFUSAL.as_bytes());
    2
}

/// Error handlers supported by the facade's native stream path.
pub fn facade_error_handler(handler: &str) -> bool {
    matches!(
        handler,
        "" | "strict"
            | "ignore"
            | "replace"
            | "backslashreplace"
            | "xmlcharrefreplace"
            | "surrogateescape"
            | "surrogatepass"
    )
}

/// Write the fixed compatibility refusal and return its exit status.
pub fn compatibility(action: &str) -> i32 {
    eprint!("{}", compatibility_text(action));
    2
}

pub(crate) use crate::executor_protocol::compatibility_text;

/// Whether the requested facade encoding and handlers can be served natively.
pub fn facade_streams_supported() -> bool {
    use crate::executor_text;

    // The Python facade judges the console streams before setting overrides.
    let setting = std::env::var_os("PYTHONIOENCODING").unwrap_or_default();
    let Some(setting) = setting.to_str() else {
        return false;
    };
    let (encoding, handler) = setting.split_once(':').unwrap_or((setting, ""));
    let encoding = encoding.to_ascii_lowercase().replace(['-', ' ', '_'], "");
    let facade_encoding = matches!(
        encoding.as_str(),
        "" | "utf8"
            | "u8"
            | "utf"
            | "utf8sig"
            | "ascii"
            | "usascii"
            | "646"
            | "ansix3.41968"
            | "latin1"
            | "latin"
            | "iso88591"
            | "isoir100"
            | "l1"
            | "cp1252"
            | "windows1252"
            | "utf16"
            | "utf16le"
            | "utf16be"
            | "utf32"
            | "utf32le"
            | "utf32be"
    );
    facade_encoding
        && facade_error_handler(handler)
        && executor_text::console_encoding().is_ok()
        && executor_text::supported_streams()
        && [false, true]
            .into_iter()
            .all(|stderr| executor_text::encode("x", stderr, false).is_ok())
}

pub(crate) fn legacy_hooks(root: &Path) -> Result<bool, String> {
    let disabled = crate::executor_local::python_local_hooks_disabled(root)?;
    Ok(!disabled && fs::metadata(root.join("tools/mir_executor/local.py")).is_ok())
}

pub(crate) fn sweep_legacy_hooks(config: &[u8], local_hook: bool) -> Result<bool, String> {
    let config = std::str::from_utf8(config)
        .ok()
        .and_then(|text| crate::python_json::parse(text).ok());
    let error = |message: &str| format!("native local policy configuration error: {message}");
    let Some(value) = config
        .as_ref()
        .and_then(|config| config.get("python_local_hooks"))
    else {
        return Ok(local_hook);
    };
    let crate::python_json::Value::Bool(enabled) = value else {
        return Err(error("python_local_hooks must be a boolean"));
    };
    if !local_hook {
        return Err(error(
            "python_local_hooks requires tools/mir_executor/local.py",
        ));
    }
    Ok(*enabled)
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[test]
    fn artifact_pin_rejects_malformed_target_fields() {
        let name = "executor-verifier-sample";
        let target = target_triple().unwrap();
        let digest = "ab".repeat(32);
        let valid = json!({
            "native_artifacts": {(name): {
                "plugin": PLUGIN,
                "install_path": format!("bin/{name}"),
                "targets": {(target.as_str()): {"size": 1, "sha256": digest}},
            }}
        });
        assert_eq!(
            artifact_pin(&valid, name, &target),
            Some((1, digest.as_str()))
        );
        for (field, value) in [
            ("size", json!(0)),
            ("size", json!(-1)),
            ("size", json!("1")),
            ("size", json!(SUPPLY_IMAGE_BYTES + 1)),
            ("sha256", json!(digest.to_uppercase())),
            ("sha256", json!("ab")),
            ("sha256", json!("xz".repeat(32))),
        ] {
            let mut invalid = valid.clone();
            invalid["native_artifacts"][name]["targets"][&target][field] = value.clone();
            assert_eq!(
                artifact_pin(&invalid, name, &target),
                None,
                "{field}={value}"
            );
        }
    }

    #[test]
    fn elf_image_needs_program_headers_in_bounds() {
        let mut image = vec![0; 64 + 56];
        image[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
        image[16] = 2;
        image[32] = 64;
        image[54] = 56;
        image[56] = 1;
        assert!(elf_executable(&image));
        assert!(!elf_executable(&image[..64]));
        image[56] = 0;
        assert!(!elf_executable(&image));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macho_image_needs_load_commands_in_bounds() {
        let mut image = vec![0; 32 + 16];
        image[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
        image[12] = 2;
        image[16] = 1;
        image[20] = 16;
        assert!(thin_macho(&image));
        assert!(!thin_macho(&image[..32]));
        image[16] = 0;
        assert!(!thin_macho(&image));
        image[16] = 1;
        image[20] = 0;
        assert!(!thin_macho(&image));
    }
    use crate::executor_policy::{AgentReadError, AgentReader, Policy, agent_route_with_reader};
    use std::os::unix::fs::symlink;

    fn scratch() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        assert!(
            directory
                .path()
                .canonicalize()
                .unwrap()
                .ancestors()
                .all(git_marker_missing)
        );
        directory
    }

    #[test]
    fn account_selected_agent_refuses_growth_and_replacement_at_open() {
        use crate::executor_brief_profile::ACCOUNT_BRIEF_LIMIT;

        for change in ["growth", "leaf link", "parent replacement"] {
            let scratch = scratch();
            let root = scratch.path().canonicalize().unwrap();
            let agents = root.join(".claude/agents");
            let agent = agents.join("sample-agent.md");
            fs::create_dir_all(&agents).unwrap();
            let definition = "---\nexecution_backend: claude\n---\nSample.\n";
            let other = root.join("other.md");
            fs::write(&agent, definition).unwrap();
            fs::write(&other, definition).unwrap();
            let reader = |path: &Path| {
                assert_eq!(path, agent);
                bounded_dispatch_input(
                    &root,
                    path,
                    ACCOUNT_BRIEF_LIMIT,
                    "agent too large",
                    false,
                    DispatchGateError::Brief,
                    || match change {
                        "growth" => fs::OpenOptions::new()
                            .write(true)
                            .open(&agent)
                            .unwrap()
                            .set_len(ACCOUNT_BRIEF_LIMIT + 1)
                            .unwrap(),
                        "leaf link" => {
                            fs::remove_file(&agent).unwrap();
                            symlink(&other, &agent).unwrap();
                        }
                        _ => {
                            fs::rename(&agents, root.join("old-agents")).unwrap();
                            fs::create_dir(&agents).unwrap();
                            fs::write(&agent, definition).unwrap();
                        }
                    },
                )
                .map(|entry| entry.map(|(path, bytes, _)| (path, bytes)))
                .map(|input| input.map(|(_, bytes)| bytes))
                .map_err(AgentReadError::Account)
            };
            let error = agent_route_with_reader(
                &root,
                "sample-agent",
                &Policy::resolve(&json!({})),
                AgentReader::Account(&reader),
            )
            .map_err(AgentReadError::account_error)
            .unwrap_err();
            if change == "growth" {
                assert!(
                    matches!(error, DispatchGateError::Brief(error) if error.message == "agent too large")
                );
            } else {
                assert!(
                    matches!(error, DispatchGateError::Scope),
                    "{change}: {error:?}"
                );
            }
        }
    }

    #[test]
    fn account_provider_refuses_ancestor_link_at_open() {
        let scratch = scratch();
        let home = scratch.path().canonicalize().unwrap();
        let bin = home.join("bin");
        fs::create_dir(&bin).unwrap();
        let path = bin.join("codex");
        fs::copy("/usr/bin/true", &path).unwrap();
        let bytes = fs::read(&path).unwrap();
        let provider = VerifiedAccountArtifact {
            uid: 0,
            home,
            path,
            size: bytes.len() as u64,
            digest: crate::digest::sha256(&bytes),
        };
        assert!(provider.recheck().is_ok());
        // The bin component becomes a link to the same directory before the open, then before the final check.
        fn at_open(path: &Path, stage: &str) {
            if stage == "open" {
                link_bin(path);
            }
        }
        fn at_final(path: &Path, stage: &str) {
            if stage == "final" {
                link_bin(path);
            }
        }
        fn link_bin(path: &Path) {
            let bin = path.parent().unwrap();
            let moved = bin.with_file_name("bin-moved");
            fs::rename(bin, &moved).unwrap();
            symlink(&moved, bin).unwrap();
        }
        for hook in [at_open as ProviderHook, at_final] {
            let bin = provider.path.parent().unwrap();
            if fs::symlink_metadata(bin).unwrap().is_symlink() {
                fs::remove_file(bin).unwrap();
                fs::rename(bin.with_file_name("bin-moved"), bin).unwrap();
            }
            assert!(provider.recheck().is_ok());
            PROVIDER_HOOK.with(|cell| cell.set(Some(hook)));
            let result = provider.recheck();
            PROVIDER_HOOK.with(|cell| cell.set(None));
            assert!(matches!(result, Err(DispatchGateError::Supply)));
        }
    }

    #[test]
    fn account_provider_rejects_hard_link_added_at_final_stat() {
        let scratch = scratch();
        let home = scratch.path().canonicalize().unwrap();
        let path = home.join("codex");
        fs::copy("/usr/bin/true", &path).unwrap();
        let bytes = fs::read(&path).unwrap();
        let provider = VerifiedAccountArtifact {
            uid: 0,
            home,
            path,
            size: bytes.len() as u64,
            digest: crate::digest::sha256(&bytes),
        };
        assert!(provider.recheck().is_ok());
        PROVIDER_HOOK.with(|cell| {
            cell.set(Some(|path, stage| {
                if stage == "final" {
                    fs::hard_link(path, path.with_file_name("late-link")).unwrap();
                }
            }));
        });
        let result = provider.recheck();
        PROVIDER_HOOK.with(|cell| cell.set(None));
        assert!(matches!(result, Err(DispatchGateError::Supply)));
        assert_eq!(fs::metadata(&provider.path).unwrap().nlink(), 2);
    }

    #[test]
    fn account_provider_rejects_wrong_codex_owner_alone() {
        let scratch = scratch();
        let home = scratch.path().canonicalize().unwrap();
        let provider_home = home.join("provider-home");
        fs::create_dir_all(provider_home.join(".codex")).unwrap();
        let provider = VerifiedAccountArtifact {
            uid: fs::metadata(&provider_home).unwrap().uid(),
            home,
            path: PathBuf::new(),
            size: 0,
            digest: String::new(),
        };
        assert!(provider.check_home().is_ok());
        assert!(matches!(
            provider.check_home_with_owners([provider.uid, provider.uid ^ 1]),
            Err(DispatchGateError::Supply)
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fat_macho_rejects_a_single_header_only_slice() {
        let mut thin = [0; 48];
        thin[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
        thin[12] = 2;
        thin[16] = 1;
        thin[20] = 16;
        let mut fat = vec![0; 48];
        fat[..8].copy_from_slice(&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2]);
        fat[19] = 48;
        fat[23] = 48;
        fat[39] = 96;
        fat[43] = 48;
        fat.extend(thin);
        fat.extend(thin);
        assert!(native_executable(&fat));
        fat[43] = 32;
        fat.truncate(96 + 32);
        assert!(!native_executable(&fat));
    }

    #[test]
    fn account_provider_rejects_wrong_home_owner() {
        let scratch = scratch();
        let home = scratch.path().canonicalize().unwrap();
        let provider_home = home.join("provider-home");
        fs::create_dir_all(provider_home.join(".codex")).unwrap();
        let mut provider = VerifiedAccountArtifact {
            uid: fs::metadata(&provider_home).unwrap().uid(),
            home,
            path: PathBuf::new(),
            size: 0,
            digest: String::new(),
        };
        assert_eq!(provider.check_home().unwrap(), provider_home);
        // Model an owner mismatch without requiring chown privileges.
        provider.uid ^= 1;
        assert!(matches!(
            provider.check_home(),
            Err(DispatchGateError::Supply)
        ));
    }
}
