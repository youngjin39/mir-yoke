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
                    {execute,status,result,cancel,list-jobs,sweep} ...

One Codex run for a ledger entry, and the job registry.

positional arguments:
  {execute,status,result,cancel,list-jobs,sweep}
    execute             Run Codex once for a ledger entry.
    status              Print job status from the JobRegistry.
    result              Print job result (exit_code, stdout, stderr, duration)
                        from the JobRegistry.
    cancel              Request cancellation of a background job.
    list-jobs           List background jobs, optionally filtered by status.
    sweep               Report advisory-overdue jobs and orphan dispatch
                        worktrees.

options:
  -h, --help            show this help message and exit
  --jobs-db PATH        Override path to jobs.db (default:
                        <repo_root>/tasks/jobs.db).
"#;

const SCOPE_REFUSAL: &str = "mir executor: account project scope refused\n";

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
    let artifact = &receipt["native_artifacts"][name];
    if artifact["plugin"].as_str()? != PLUGIN
        || artifact["install_path"].as_str()? != format!("bin/{name}")
    {
        return None;
    }
    let row = &artifact["targets"][target];
    let size = row["size"].as_u64()?;
    if size > SUPPLY_IMAGE_BYTES {
        return supply_bound(Err(file_limit(name, SUPPLY_IMAGE_BYTES)));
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
        let _ = Command::new(query)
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
            let _ = Command::new(query)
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
        let probe = Command::new("git")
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
    let mut command = Command::new("/usr/bin/git");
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
mod supply_tests {
    use super::*;

    #[test]
    fn artifact_row_rejects_malformed_target_fields() {
        let name = "mir";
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
            artifact_row(&valid, name, &target),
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
                artifact_row(&invalid, name, &target),
                None,
                "{field}={value}"
            );
        }
    }
}
