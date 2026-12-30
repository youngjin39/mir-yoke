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
/// `<account>/.codex`, each with its `plugins` folder resolved), the host identity and the
/// capability home (`MIR_CAPABILITY_HOME`, else the account pointer). No test calls it.
pub fn resolve(wait: Duration) -> Option<Resolved> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    resolve_at(&exe, wait)
}

/// Resolve production facts for a launcher at a canonical path.
pub fn resolve_at(exe: &Path, wait: Duration) -> Option<Resolved> {
    if !launcher_shape(exe) {
        return None;
    }
    let target = crate::account_executor::target_triple()?;
    let account = crate::runtime_account_home(None)?;
    resolve_with(
        exe,
        || cli_homes(&account),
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

/// The folder that has the plugins of a home: a home can hold `plugins` as a link into another one.
fn plugin_home(home: &Path) -> Option<PathBuf> {
    let plugins = home.join("plugins").canonicalize().ok()?;
    plugins.parent().map(Path::to_path_buf)
}

fn cli_home(variable: &str, default: PathBuf) -> Option<PathBuf> {
    let home = std::env::var_os(variable)
        .filter(|home| !home.is_empty())
        .map_or(default, PathBuf::from);
    plugin_home(&home)
}

fn cli_homes(account: &Path) -> CliHomes {
    CliHomes {
        claude: cli_home("CLAUDE_CONFIG_DIR", account.join(".claude")),
        codex: cli_home("CODEX_HOME", account.join(".codex")),
    }
}

/// The CLI that started this program: the one whose plugin cache holds it. A hook process gets no
/// variable that names its CLI, and it inherits the ones of a session that started this one.
pub fn own_cli() -> Option<Cli> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    // The launcher lies beside every other program of the plugin.
    cli_from_exe(&exe.with_file_name("guard-launcher"), || {
        crate::runtime_account_home(None)
            .map(|home| cli_homes(&home))
            .unwrap_or_default()
    })
}

fn launcher_usable(path: &Path) -> Option<bool> {
    use std::os::unix::fs::PermissionsExt;
    match path.symlink_metadata() {
        Ok(meta) => Some(meta.is_file() && meta.permissions().mode() & 0o111 != 0),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// Best-effort, read-only warning for the plugin beside this session hook.
pub fn session_notice(served: bool) -> Option<String> {
    use crate::guard_supply_state::{Facts, read};
    if !served {
        return None;
    }
    let launcher = std::env::current_exe()
        .ok()?
        .canonicalize()
        .ok()?
        .with_file_name("guard-launcher");
    let cli = cli_from_exe(&launcher, || {
        crate::runtime_account_home(None)
            .map(|home| cli_homes(&home))
            .unwrap_or_default()
    })?;
    let usable = launcher_usable(&launcher)?;
    if !usable {
        return notice(served, Some(cli), usable, None);
    }
    let resolved = resolve_at(&launcher, Duration::from_millis(200))?;
    let facts = Facts {
        state_root: &resolved.state_root,
        account_uid: resolved.account_uid,
        host_id: resolved.host_id,
        account_id: resolved.account_id,
        lock_wait: Duration::ZERO,
    };
    let snapshot = read(&facts).ok()?;
    notice(
        served,
        Some(cli),
        usable,
        Some((&snapshot, &facts.account_id, &resolved.key)),
    )
}

/// The launcher worked again after the latest failure of this row.
fn rechecked(row: &crate::guard_supply_state::Row) -> bool {
    use crate::guard_supply_state::{Outcome, Source};
    row.latest_reprobe.as_ref().is_some_and(|last| {
        last.source == Source::Launcher
            && last.probe.outcome == Outcome::Pass
            && last.probe.observation_revision == row.revision
    })
}

fn notice(
    served: bool,
    cli: Option<Cli>,
    usable: bool,
    record: Option<(&crate::guard_supply_state::Snapshot, &Token, &ScopeKey)>,
) -> Option<String> {
    use crate::guard_supply_state::FailureReason::*;
    if !served {
        return None;
    }
    let family = cli?.name();
    let prefix = format!("[mir] central guard not working for {family}:");
    if !usable {
        return Some(format!(
            "{prefix} guard-launcher is missing or not executable in the mir-lifecycle-hooks plugin; tool calls run without the central guard. Remedy: reinstall the pinned mir-lifecycle-hooks release."
        ));
    }
    let (snapshot, account, key) = record?;
    let scope = snapshot
        .scopes
        .iter()
        .find(|scope| &scope.account_id == account && &scope.key == key)?;
    // Only a check of the host closes a row. The recheck that this line asks for is enough to end it.
    let open = scope.rows.iter().filter(|row| row.open && !rechecked(row));
    let n = open.clone().count();
    let latest = open.max_by_key(|row| row.last_utc_ms)?;
    let repair = "repair the launcher and run guard-launcher --mir-reprobe";
    let (reason, remedy) = match latest.reason {
        FailedLaunch => ("failed_launch", repair),
        Timeout => ("timeout", repair),
        MissingCapability => (
            "missing_capability",
            "install the pinned guard worker and run guard-launcher --mir-reprobe",
        ),
        PluginAbsent => ("plugin_absent", "install the pinned guard plugin"),
        PluginWrongDigest => (
            "plugin_wrong_digest",
            "reinstall the pinned guard plugin release",
        ),
        HookSkipped => (
            "hook_skipped",
            "enable the guard hook registration for this scope",
        ),
        HookUntrusted => ("hook_untrusted", "trust the pinned guard hook"),
    };
    Some(format!(
        "{prefix} {reason} ({n} open in the supply record); tool calls run without the central guard. Remedy: {remedy}."
    ))
}

#[cfg(test)]
mod guard_notice_tests {
    use super::*;
    use crate::guard_supply_state::{FailureReason::*, *};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn a_home_with_linked_plugins_is_the_home_that_has_them() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("real/plugins")).unwrap();
        fs::create_dir(root.join("profile")).unwrap();
        symlink(root.join("real/plugins"), root.join("profile/plugins")).unwrap();
        for home in ["real", "profile"] {
            let found = plugin_home(&root.join(home));
            assert_eq!(found, Some(root.join("real")), "{home}");
        }
        assert_eq!(plugin_home(&root), None);
    }

    fn snapshot() -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.scopes.push(
            serde_json::from_value(serde_json::json!({
                "host_id":"host", "account_id":"uid-1",
                "key":{"cli":"claude","entry_class":"clean-settings","release_id":"r1"},
                "pins":{"target":"test","cli_version":"1","release_commit":"a".repeat(40),
                    "expected_package":"b".repeat(64),"expected_native":"c".repeat(64),
                    "registration":"d".repeat(64),"marker_version":"v1"},
                "created_utc_ms":1,"revision":1,"exported":false,"rows":[]
            }))
            .unwrap(),
        );
        snapshot
    }

    fn row(reason: FailureReason, last: u64, open: bool) -> Row {
        serde_json::from_value(serde_json::json!({
            "class":"failed_launch","reason":reason,"source":"host_check",
            "first_utc_ms":1,"last_utc_ms":last,"count":7,"open":open,
            "timing_ms":1,"revision":1
        }))
        .unwrap()
    }

    fn line(data: &Snapshot) -> Option<String> {
        let scope = &snapshot().scopes[0];
        notice(
            true,
            Some(Cli::Claude),
            true,
            Some((data, &scope.account_id, &scope.key)),
        )
    }

    #[test]
    fn reasons_and_remedies() {
        for (reason, name, remedy) in [
            (
                FailedLaunch,
                "failed_launch",
                "repair the launcher and run guard-launcher --mir-reprobe",
            ),
            (
                Timeout,
                "timeout",
                "repair the launcher and run guard-launcher --mir-reprobe",
            ),
            (
                MissingCapability,
                "missing_capability",
                "install the pinned guard worker and run guard-launcher --mir-reprobe",
            ),
            (
                PluginAbsent,
                "plugin_absent",
                "install the pinned guard plugin",
            ),
            (
                PluginWrongDigest,
                "plugin_wrong_digest",
                "reinstall the pinned guard plugin release",
            ),
            (
                HookSkipped,
                "hook_skipped",
                "enable the guard hook registration for this scope",
            ),
            (
                HookUntrusted,
                "hook_untrusted",
                "trust the pinned guard hook",
            ),
        ] {
            let mut data = snapshot();
            data.scopes[0].rows.push(row(reason, 1, true));
            assert_eq!(
                line(&data),
                Some(format!(
                    "[mir] central guard not working for claude: {name} (1 open in the supply record); tool calls run without the central guard. Remedy: {remedy}."
                ))
            );
        }
    }

    #[test]
    fn newest_open_in_matching_scope_only() {
        let mut data = snapshot();
        assert_eq!(line(&data), None);
        let mut other = data.scopes[0].clone();
        other.rows.push(row(HookSkipped, 10, true));
        for field in 0..3 {
            let mut foreign = other.clone();
            match field {
                0 => foreign.account_id = Token::new("uid-2").unwrap(),
                1 => foreign.key.release_id = Token::new("r2").unwrap(),
                _ => foreign.key.cli = Cli::Codex,
            }
            data.scopes.insert(0, foreign);
        }
        let rows = &mut data.scopes.last_mut().unwrap().rows;
        rows.push(row(PluginAbsent, 9, false));
        assert_eq!(line(&data), None);
        data.scopes
            .last_mut()
            .unwrap()
            .rows
            .extend([row(Timeout, 8, true), row(FailedLaunch, 2, true)]);
        assert_eq!(
            line(&data).as_deref(),
            Some(
                "[mir] central guard not working for claude: timeout (2 open in the supply record); tool calls run without the central guard. Remedy: repair the launcher and run guard-launcher --mir-reprobe."
            )
        );
    }

    #[test]
    fn a_passed_recheck_of_the_latest_failure_ends_the_line() {
        for (source, outcome, revision, silent) in [
            ("launcher", "pass", 1, true),
            ("launcher", "fail", 1, false),
            ("launcher", "unknown", 1, false),
            ("launcher", "pass", 0, false), // The guard failed again after it.
            ("live_cli_witness", "pass", 1, false),
        ] {
            let mut data = snapshot();
            let scope = &mut data.scopes[0];
            let mut failed = row(Timeout, 5, true);
            failed.latest_reprobe = Some(
                serde_json::from_value(serde_json::json!({"source":source, "probe":{
                    "host_id":"host", "account_id":"uid-1", "key":scope.key, "pins":scope.pins,
                    "class":"failed_launch", "observation_revision":revision, "outcome":outcome,
                    "utc_ms":6, "receipt_digest":"0".repeat(64)
                }}))
                .unwrap(),
            );
            scope.rows.push(failed);
            assert_eq!(
                line(&data).is_none(),
                silent,
                "{source} {outcome} {revision}"
            );
            data.scopes[0].rows.push(row(FailedLaunch, 2, true));
            let other = line(&data).unwrap();
            assert_eq!(other.contains("failed_launch (1 open"), silent, "{other}");
        }
    }

    #[test]
    fn unusable_launcher_precedes_record() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        let link = tmp.path().join("link");
        fs::write(&file, "").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(std::env::current_exe().unwrap(), &link).unwrap();
        let mut data = snapshot();
        data.scopes[0].rows.push(row(Timeout, 1, true));
        let scope = &data.scopes[0];
        for path in [tmp.path(), &file, &link, &tmp.path().join("missing")] {
            let usable = launcher_usable(path).unwrap();
            assert_eq!(
                notice(
                    true,
                    Some(Cli::Claude),
                    usable,
                    Some((&data, &scope.account_id, &scope.key))
                )
                .as_deref(),
                Some(
                    "[mir] central guard not working for claude: guard-launcher is missing or not executable in the mir-lifecycle-hooks plugin; tool calls run without the central guard. Remedy: reinstall the pinned mir-lifecycle-hooks release."
                )
            );
        }
        assert_eq!(notice(false, Some(Cli::Claude), false, None), None);
        assert_eq!(notice(true, None, false, None), None);
        assert_eq!(notice(true, Some(Cli::Claude), true, None), None);
    }
}
