//! Account supply validation and project scope for the native executor entry.
#![cfg(unix)]

use crate::{account_console, executor_admission, executor_execute_parser, executor_process_unix};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{self, Command},
};

const PLUGIN: &str = "mir-lifecycle-hooks";
const CONSOLE: &str = "active/plugins/mir-lifecycle-hooks/bin/mir";
const SYSTEM_PATH: &str = "/usr/bin:/bin";
pub const BACKGROUND_CHILD: &str = "--account-background-child";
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
    let digest = row["sha256"].as_str()?;
    (size > 0 && lowercase_hex(digest, 64)).then_some((size, digest))
}

fn artifact_matches(path: &Path, (size, digest): (u64, &str)) -> Option<bool> {
    let file = open_regular(path)?;
    if file.metadata().ok()?.len() != size || !executor_process_unix::path_access(path, libc::X_OK)
    {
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
    let receipt: Value = serde_json::from_reader(open_regular(&home.join("active.json"))?).ok()?;
    if receipt["schema_version"].as_u64()? != 2
        || !lowercase_hex(receipt["commit"].as_str()?, 40)
        || receipt["materialized_root"].as_str()? != home.join("active").to_str()?
    {
        return None;
    }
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

/// Confirm the continuation is running the currently verified account query.
pub fn verify_background_image(home: &Path) {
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
            .all(|dir| {
                matches!(
                    fs::symlink_metadata(dir.join(".git")),
                    Err(error) if error.kind() == io::ErrorKind::NotFound
                )
            })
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
            .find(|path| has_git_marker(path))?
            .to_owned();
        (outside_home(home, &cwd) && outside_home(home, &invoking)).then_some(Self {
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
        let environment = BTreeMap::from([("PATH".into(), SYSTEM_PATH.into())]);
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

pub(crate) fn compatibility_text(action: &str) -> String {
    format!(
        "mir executor: {action} requires Python compatibility; use the existing project executor\n"
    )
}

/// Use the native execute parser to distinguish the dispatch form.
pub fn execute_action(raw: &[OsString], cwd: &Path) -> &'static str {
    if let executor_execute_parser::Parsed::Args(args) =
        executor_execute_parser::parse_known(raw, cwd)
        && args["dispatch"] == true
    {
        "execute --dispatch"
    } else {
        "execute"
    }
}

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
