//! Guard record identity: a host token derived from the device UUID and an account token.
//! The device UUID itself is never returned, stored or printed; only its domain-separated
//! SHA-256 leaves this module. Linux has the machine id of the installed system in its place.
//! On any other system there is no identity source and nothing is recorded.

use std::time::Duration;

/// Domain prefix hashed before the canonical UUID text.
const HOST_DOMAIN: &str = "mir.guard-host@1\n";

/// The identity a guard record carries for this host and account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardIdentity {
    pub host_id: String,
    pub account_id: String,
}

/// `host-` + the 64 lowercase hex characters of SHA-256 over the domain prefix and the
/// canonical lowercase UUID text (8-4-4-4-12). Input in either case; any other text gives nothing.
pub fn host_token(uuid_text: &str) -> Option<String> {
    let canonical = canonical_uuid(uuid_text)?;
    let digest = crate::digest::sha256(format!("{HOST_DOMAIN}{canonical}").as_bytes());
    Some(format!("host-{digest}"))
}

fn canonical_uuid(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let valid = bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    valid.then(|| text.to_ascii_lowercase())
}

/// `uid-<n>`: the guard-side form of the account UID.
pub fn account_token(uid: u32) -> String {
    format!("uid-{uid}")
}

/// The identity from injected sources: nothing when the real and effective UID differ or
/// the UUID source fails or gives a text that is not a UUID.
pub fn identity_with(
    uuid_source: impl FnOnce() -> Option<String>,
    real_uid: u32,
    effective_uid: u32,
) -> Option<GuardIdentity> {
    if real_uid != effective_uid {
        return None;
    }
    Some(GuardIdentity {
        host_id: host_token(&uuid_source()?)?,
        account_id: account_token(real_uid),
    })
}

/// The identity of this host and process account, the only real source this module
/// exports. A zero `wait` gives nothing (a zero timeout would be an unbounded wait in
/// the system call); any other wait is passed on as given, so the caller caps it. The
/// real and effective UID are read here; the device UUID text stays in this module.
pub fn host_identity(wait: Duration) -> Option<GuardIdentity> {
    if wait.is_zero() {
        return None;
    }
    let (real_uid, effective_uid) = uids()?;
    identity_with(|| host_uuid_text(wait), real_uid, effective_uid)
}

#[cfg(unix)]
#[allow(unsafe_code)]
pub(crate) fn uids() -> Option<(u32, u32)> {
    // SAFETY: getuid and geteuid take no arguments and cannot fail.
    Some(unsafe { (libc::getuid(), libc::geteuid()) })
}

/// Off Unix there are no process UIDs and therefore no identity.
#[cfg(not(unix))]
pub(crate) fn uids() -> Option<(u32, u32)> {
    None
}

/// The device UUID text through `gethostuuid` with the given wait, lowercase
/// 8-4-4-4-12. Nothing on failure. Private: only its digest leaves this module.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn host_uuid_text(wait: Duration) -> Option<String> {
    let mut id = [0u8; 16];
    let wait = libc::timespec {
        tv_sec: wait.as_secs() as libc::time_t,
        tv_nsec: wait.subsec_nanos() as libc::c_long,
    };
    // SAFETY: id is the 16 writable bytes gethostuuid fills; wait is a live timespec.
    if unsafe { libc::gethostuuid(id.as_mut_ptr(), &wait) } != 0 {
        return None;
    }
    let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!(
        "{}-{}-{}-{}-{}",
        hex.get(..8)?,
        hex.get(8..12)?,
        hex.get(12..16)?,
        hex.get(16..20)?,
        hex.get(20..)?
    ))
}

/// The machine id of machine-id(5); a system without systemd can hold it only where D-Bus keeps it.
#[cfg(target_os = "linux")]
fn host_uuid_text(_wait: Duration) -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|path| machine_id_text(&std::fs::read_to_string(path).ok()?))
}

/// The one line of a machine id file, 32 lowercase hex characters, in the 8-4-4-4-12 form.
/// Nothing for an image that has no id yet, which holds an empty line or `uninitialized`.
pub fn machine_id_text(line: &str) -> Option<String> {
    let id = line.strip_suffix('\n').unwrap_or(line);
    let digit = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if id.len() != 32 || !id.bytes().all(digit) || id.bytes().all(|b| b == b'0') {
        return None;
    }
    let part = |range| id.get(range);
    let parts = [
        part(0..8)?,
        part(8..12)?,
        part(12..16)?,
        part(16..20)?,
        part(20..32)?,
    ];
    Some(parts.join("-"))
}

/// Elsewhere there is no identity source.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn host_uuid_text(_wait: Duration) -> Option<String> {
    None
}
