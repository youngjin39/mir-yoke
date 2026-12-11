//! Facts for a pre-tool guard supply-failure record, resolved from injected sources.
//! Order: the CLI family from the launcher's own path (a pure shape
//! test first, then the home lookup), then the identity, then the release read. Any
//! missing part gives nothing: there is no default family and no invented digest.

use crate::guard_record_identity::{GuardIdentity, host_identity};
use crate::guard_record_release::{
    Invocation, ReleaseFacts, capability_home_with, release_facts_at,
};
use crate::guard_supply_state::{Cli, Digest, EntryClass, MarkerVersion, Pins, ScopeKey, Token};
use std::{
    path::{Component, Path, PathBuf},
    time::Duration,
};

/// The CLI version pin. A real version would stop recording after a CLI upgrade
/// within one release, because the writer refuses a pin change in a scope.
pub const CLI_VERSION: &str = "unmeasured";
/// SHA-256 of the exact POSIX `command` of the guard's PreToolUse entry in
/// `plugins/mir-lifecycle-hooks/hooks/hooks.json`; also the control-plane mirror's test vector.
pub const REGISTRATION: &str = "3f1ef6925aed3e6eabf1a49bb34b1c561dea2155fa26677bf0e0b94ed3c070ff";
/// The longest wait for the device identifier.
pub const MAX_UUID_WAIT: Duration = Duration::from_secs(1);
const CACHE: &str = "plugins/cache/mir-yoke";
/// `.../plugins/cache/mir-yoke/mir-lifecycle-hooks/<version>/bin/guard-launcher`;
/// `None` stands for the version part.
const SHAPE: [Option<&str>; 7] = [
    Some("plugins"),
    Some("cache"),
    Some("mir-yoke"),
    Some("mir-lifecycle-hooks"),
    None,
    Some("bin"),
    Some("guard-launcher"),
];

/// The two CLI homes, each `None` when unknown.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CliHomes {
    pub claude: Option<PathBuf>,
    pub codex: Option<PathBuf>,
}

/// Everything the record writer needs except `lock_wait`, which the caller sets.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Resolved {
    pub state_root: PathBuf,
    pub account_uid: u32,
    pub host_id: Token,
    pub account_id: Token,
    pub key: ScopeKey,
    pub pins: Pins,
}

/// True only for an absolute path without `.` or `..` parts that ends in the
/// launcher's cache shape. No I/O.
pub fn launcher_shape(exe: &Path) -> bool {
    let mut parts = exe.components();
    if parts.next() != Some(Component::RootDir) {
        return false;
    }
    let names: Option<Vec<_>> = parts
        .map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    let Some(names) = names else { return false };
    names.len() >= SHAPE.len()
        && names[names.len() - SHAPE.len()..]
            .iter()
            .zip(SHAPE)
            .all(|(name, want)| want.is_none_or(|want| name.to_str() == Some(want)))
}

/// The family whose `<home>/plugins/cache/mir-yoke` holds the launcher. Homes are
/// looked up only for a path of the launcher's shape; both or neither give nothing.
pub fn cli_from_exe(exe: &Path, homes: impl FnOnce() -> CliHomes) -> Option<Cli> {
    if !launcher_shape(exe) {
        return None;
    }
    let homes = homes();
    let holds = |home: &Option<PathBuf>| {
        home.as_ref()
            .is_some_and(|home| exe.starts_with(home.join(CACHE)))
    };
    match (holds(&homes.claude), holds(&homes.codex)) {
        (true, false) => Some(Cli::Claude),
        (false, true) => Some(Cli::Codex),
        _ => None,
    }
}

/// The record facts from injected sources. The identity source gets `wait` capped at
/// `MAX_UUID_WAIT` and is not called at all for a zero wait (no identity, no record);
/// the capability home is asked for only after the identity.
pub fn resolve_with(
    exe: &Path,
    homes: impl FnOnce() -> CliHomes,
    wait: Duration,
    identity: impl FnOnce(Duration) -> Option<GuardIdentity>,
    account_home: &Path,
    capability_home: impl FnOnce() -> Option<PathBuf>,
    target: &str,
) -> Option<Resolved> {
    let cli = cli_from_exe(exe, homes)?;
    if wait.is_zero() {
        return None;
    }
    let identity = identity(wait.min(MAX_UUID_WAIT))?;
    let account_uid = identity.account_id.strip_prefix("uid-")?.parse().ok()?;
    let invocation = Invocation {
        cli,
        cli_version: Token::new(CLI_VERSION).ok()?,
        registration: Digest::new(REGISTRATION).ok()?,
    };
    let ReleaseFacts {
        release_id,
        target,
        release_commit,
        expected_native,
        expected_package,
        invocation,
    } = release_facts_at(&capability_home()?, target, invocation)?;
    Some(Resolved {
        state_root: account_home.join(".local/state/mir"),
        account_uid,
        host_id: Token::new(&identity.host_id).ok()?,
        account_id: Token::new(&identity.account_id).ok()?,
        key: ScopeKey {
            cli: invocation.cli,
            entry_class: EntryClass::CleanSettings,
            release_id,
        },
        pins: Pins {
            target,
            cli_version: invocation.cli_version,
            release_commit,
            expected_package: expected_package?,
            expected_native,
            registration: invocation.registration,
            marker_version: MarkerVersion::V1,
        },
    })
}

/// Production sources: the canonical own executable, the account home from the
/// account database, `CLAUDE_CONFIG_DIR`/`CODEX_HOME` (else `<account>/.claude` and
/// `<account>/.codex`, canonicalised), the host identity and the
/// capability home (`MIR_CAPABILITY_HOME`, else the account pointer). No test calls it.
pub fn resolve(wait: Duration) -> Option<Resolved> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    if !launcher_shape(&exe) {
        return None;
    }
    let target = crate::account_executor::target_triple()?;
    let account = crate::runtime_account_home(None)?;
    resolve_with(
        &exe,
        || CliHomes {
            claude: cli_home("CLAUDE_CONFIG_DIR", account.join(".claude")),
            codex: cli_home("CODEX_HOME", account.join(".codex")),
        },
        wait,
        host_identity,
        &account,
        || {
            let over = std::env::var_os("MIR_CAPABILITY_HOME");
            capability_home_with(Some(&account), over.as_deref())
        },
        &target,
    )
}

fn cli_home(variable: &str, default: PathBuf) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|home| !home.is_empty())
        .map_or(default, PathBuf::from)
        .canonicalize()
        .ok()
}
