//! Issues the local bootstrap receipt of a project converted to the central form.
//! Every fact is computed from bytes; no program runs and nothing is printed.
#![forbid(unsafe_code)]

use crate::adoption_fs::{self, StagedFile};
use crate::digest::{Sha256, sha256};
use crate::plugin_declaration::PluginDeclaration;
use crate::plugin_pre_tool_entry::read_harness_object;
use serde_json::{Map, Value, json};
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const MANIFEST: &str = "config/bootstrap-adoption.json";
/// The largest read: the account console is hashed whole up to this size.
const CONSOLE_BYTES: u64 = 64 * 1024 * 1024;
/// The existing receipt and the account release record are read up to this size.
const RECORD_BYTES: u64 = 1_048_576;

#[derive(Debug, PartialEq, Eq)]
pub enum Issue {
    Issued,
    Unchanged,
    NotIssued(&'static str),
}

/// Issues the receipt with the account console this host resolves.
pub fn issue(root: &Path, runtime: Option<&str>, replace_orphan: bool) -> io::Result<Issue> {
    let console = crate::account_console::resolve();
    issue_with_console(root, runtime, replace_orphan, console.as_deref())
}

/// Issues the receipt with an already resolved account console, or none.
pub fn issue_with_console(
    root: &Path,
    runtime: Option<&str>,
    replace_orphan: bool,
    console: Option<&Path>,
) -> io::Result<Issue> {
    let root = crate::project_path::canonical(root)?;
    if fs::symlink_metadata(root.join(".mir")).is_ok_and(|entry| adoption_fs::reparse(&entry)) {
        return Ok(Issue::NotIssued("linked-mir"));
    }
    // Any entry, or one that cannot be inspected, counts as a manifest.
    if !fs::symlink_metadata(root.join(MANIFEST)).is_err_and(|e| adoption_fs::missing_metadata(&e))
    {
        return Ok(Issue::NotIssued("adoption-manifest"));
    }
    if !crate::init_plan::plan_conversion_for_host(&root, console.is_some())
        .is_some_and(|conversion| conversion.state == "converted")
    {
        return Ok(Issue::NotIssued("not-converted"));
    }
    let harness = |name| read_harness_object(&root, name).ok().flatten();
    let declaration = harness("project-hooks.json").unwrap_or_default();
    if !PluginDeclaration::parse(&declaration).is_some_and(|parsed| parsed.serves_pre_tool_use()) {
        return Ok(Issue::NotIssued("guard-excepted"));
    }
    let root_text = root.to_string_lossy();
    let previous = match read_regular(&root.join(RECEIPT), RECORD_BYTES) {
        Ok(None) => None,
        Ok(Some(bytes)) => {
            let Some(value) = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .filter(Value::is_object)
            else {
                return Ok(Issue::NotIssued("foreign-receipt"));
            };
            let mode = value["mode"].as_str();
            let other_root = value["project_root"]
                .as_str()
                .is_some_and(|named| named != root_text);
            let orphan = replace_orphan && mode == Some("existing_repository_adoption");
            if !(mode == Some("central_form") || other_root || orphan) {
                return Ok(Issue::NotIssued("foreign-receipt"));
            }
            Some((bytes, value))
        }
        Err(()) => return Ok(Issue::NotIssued("foreign-receipt")),
    };
    let plugin = console.and_then(|console| {
        let home = console.ancestors().nth(5)?;
        let bytes = read_regular(&home.join("active.json"), RECORD_BYTES).ok()??;
        let active = serde_json::from_slice::<Value>(&bytes).ok()?;
        let commit = active["commit"].as_str()?;
        let package = active["materialized_plugins"]["mir-lifecycle-hooks"].as_str()?;
        Some(json!({"commit": commit, "package_sha256": package}))
    });
    let console = console.and_then(|console| {
        let digest = hash_regular(console, CONSOLE_BYTES)?;
        Some(json!({"executable": console.to_string_lossy(), "sha256": digest}))
    });
    let mut observed = Map::new();
    if let Some(commit) = plugin.as_ref().and_then(|plugin| plugin["commit"].as_str()) {
        let same_root = previous
            .as_ref()
            .filter(|(_, old)| old["project_root"].as_str() == Some(&*root_text));
        if let Some(entries) = same_root.and_then(|(_, old)| old["observed"].as_object()) {
            for (name, seen) in entries {
                if seen.as_str() == Some(commit) {
                    observed.insert(name.clone(), seen.clone());
                }
            }
        }
        if let Some(runtime) = runtime {
            observed.insert(runtime.to_owned(), Value::from(commit));
        }
    }
    let fact = |path: &str, bytes: &[u8]| json!({"path": path, "sha256": sha256(bytes)});
    let policy = harness("project-policy.json");
    // serde_json maps are sorted by key here, and no field carries a time.
    let receipt = json!({
        "schema_version": 1,
        "mode": "central_form",
        "status": "ready",
        "project_root": root_text,
        "declaration": fact("harness/project-hooks.json", &declaration),
        "policy": policy.map(|bytes| fact("harness/project-policy.json", &bytes)),
        "plugin": plugin,
        "console": console,
        "observed": observed,
    });
    let mut bytes = serde_json::to_vec(&receipt).map_err(io::Error::other)?;
    bytes.push(b'\n');
    let previous = previous.map(|(old, _)| old);
    if previous.as_ref() == Some(&bytes) {
        return Ok(Issue::Unchanged);
    }
    if !write(&root, &bytes, previous.as_deref())? {
        return Ok(Issue::NotIssued("foreign-receipt"));
    }
    Ok(Issue::Issued)
}

/// `Ok(None)` when absent; `Err` for any entry that is not a regular file within `limit`.
fn read_regular(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, ()> {
    match fs::symlink_metadata(path) {
        Err(error) if adoption_fs::missing_metadata(&error) => return Ok(None),
        Ok(entry) if entry.is_file() && entry.len() <= limit => {}
        _ => return Err(()),
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|_| ())?;
    (bytes.len() as u64 <= limit)
        .then_some(Some(bytes))
        .ok_or(())
}

/// The digest of a regular file within `limit`, read 64 KiB at a time; `None` otherwise.
fn hash_regular(path: &Path, limit: u64) -> Option<String> {
    if !fs::symlink_metadata(path).is_ok_and(|entry| entry.is_file() && entry.len() <= limit) {
        return None;
    }
    let mut file = fs::File::open(path).ok()?.take(limit + 1);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut total = 0u64;
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                hasher.update(&buffer[..read]);
                total += read as u64;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    (total <= limit).then(|| hasher.finish())
}

/// `Ok(false)` when the receipt no longer holds the bytes that allowed issuing.
fn write(root: &Path, bytes: &[u8], expected: Option<&[u8]>) -> io::Result<bool> {
    let mir = root.join(".mir");
    match adoption_fs::mkdir(root, &mir, 0o755) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let temporary = mir.join(format!(".bootstrap-receipt-{}.tmp", std::process::id()));
    let mut staged = StagedFile::create_with_parent_check(root, &temporary, true, |_| Ok(()))?;
    let result = (|| {
        staged.file.write_all(bytes)?;
        adoption_fs::set_mode(&staged.file, 0o644)?;
        staged.file.sync_all()?;
        // Re-read right before the replacement and leave a receipt that changed since it was
        // read. This narrows a race without closing it: a writer that replaces the receipt
        // between this check and the rename is overwritten, so an `observed` entry can be lost.
        // The replacement is a rename, so no reader sees a half-written receipt.
        if !read_regular(&root.join(RECEIPT), RECORD_BYTES)
            .is_ok_and(|now| now.as_deref() == expected)
        {
            return Ok(false);
        }
        staged.publish(root, &root.join(RECEIPT)).map(|_| true)
    })();
    // Publication disarms cleanup; a stopped write removes only the staged file.
    match (result, staged.remove()) {
        (Err(error), _) => Err(error),
        (Ok(published), cleanup) => cleanup.map(|()| published),
    }
}
