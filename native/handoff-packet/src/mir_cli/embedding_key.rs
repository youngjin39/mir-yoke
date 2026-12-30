//! The key of a local embedding service from the settings file of that service.
use crate::mir_core::memory::external_store::HelperError;
use crate::post_edit_memory_sync::account_home;
use serde_json::Value;
use std::io::Read as _;
#[cfg(unix)]
use {
    crate::guard_record_identity::uids,
    std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
};
#[cfg(windows)]
use {
    std::os::windows::fs::OpenOptionsExt as _,
    windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    },
};

pub(super) const REFUSED: &str = "EmbeddingKeyRefused";
const LIMIT: u64 = 64 * 1024;

/// The key, if `emb` names a file, or the rule that forbids it, never with a value of the
/// file. The key may go to this machine only, so the address comes before the file.
pub(super) fn read(emb: &Value) -> Result<Option<String>, HelperError> {
    let path = emb["api_key_settings_path"].as_str();
    let key = path.map(|path| key(emb, path)).transpose();
    key.map_err(|rule| HelperError {
        kind: REFUSED,
        message: format!("memory.embedding.api_key_settings_path: {rule}"),
    })
}

fn key(emb: &Value, path: &str) -> Result<String, &'static str> {
    let rule = |holds: bool, text| holds.then_some(()).ok_or(text);
    let url = emb["base_url"].as_str().unwrap_or_default();
    let rest = url.strip_prefix("http://127.0.0.1:").unwrap_or_default();
    let port = rest.split('/').next().unwrap_or_default();
    let local = port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|port| port > 0)
        && !rest.contains(['?', '#']);
    rule(local, "base_url is not http://127.0.0.1:<port>[/path]")?;
    rule(emb["auth_scheme"] == "Bearer", "auth_scheme is not Bearer")?;
    let proxy = super::embedding_http::proxy_applies("127.0.0.1").unwrap_or(true);
    rule(!proxy, "a proxy of the environment applies")?;
    let path = match path.strip_prefix("~/") {
        Some(rest) => account_home(None)
            .ok_or("this account has no home")?
            .join(rest),
        None => path.into(),
    };
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    // Windows opens the link itself, or a folder, and what was opened tells that it is one.
    #[cfg(windows)]
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    let absent = "there is no file to read, or it is a link";
    let file = options.read(true).open(path).map_err(|_| absent)?;
    let meta = file.metadata().map_err(|_| "the file has no metadata")?;
    rule(!meta.is_symlink(), absent)?;
    #[cfg(unix)]
    let own = uids().is_some_and(|ids| ids.1 == meta.uid());
    #[cfg(not(unix))]
    let own = true;
    rule(own && meta.is_file(), "not a regular file of this account")?;
    let mut text = Vec::new();
    let read = file.take(LIMIT + 1).read_to_end(&mut text);
    rule(
        read.is_ok_and(|n| n as u64 <= LIMIT),
        "the file is larger than 64 KiB",
    )?;
    let settings: Value = serde_json::from_slice(&text).unwrap_or_default();
    let key = settings["auth"]["api_key"].as_str().unwrap_or_default();
    let plain = !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic());
    rule(plain, "no printable ASCII without blanks at auth.api_key")?;
    Ok(key.into())
}
