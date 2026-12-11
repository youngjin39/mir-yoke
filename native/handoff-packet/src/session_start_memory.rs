//! Read-only project memory index block for the plugin session-start side job.
//! Homes are tried in order; the first holding the index decides. Missing
//! paths fall through to the next home; links, non-regular files and read
//! errors emit nothing. Off Unix nothing is emitted.
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const CAP: usize = 8192;
const HEADING: &str = "## Project memory index (read-only copy)\n";
const NOTICE: &str = "[memory index truncated at 8192 bytes]\n";

/// The block for `project_root` from the first of `homes` (priority order)
/// that holds `.claude/projects/<slug>/memory/MEMORY.md`, or nothing.
pub fn memory_block(homes: &[PathBuf], project_root: &Path) -> Option<String> {
    if cfg!(not(unix)) {
        return None;
    }
    let slug = slug(&project_root.canonicalize().ok()?)?;
    for home in homes {
        let index = home
            .join(".claude")
            .join("projects")
            .join(&slug)
            .join("memory")
            .join("MEMORY.md");
        match read_index(home, &index) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
            Ok(bytes) => return render(&bytes),
        }
    }
    None
}

/// `memory_block` over the account home, then a nonempty differing `HOME`.
pub fn session_memory_block(project_root: &Path) -> Option<String> {
    #[cfg(unix)]
    let account = crate::account_home::get();
    #[cfg(not(unix))]
    let account = None;
    let homes = candidate_homes(account, std::env::var_os("HOME"));
    memory_block(&homes, project_root)
}

/// A Codex session: a nonempty `CODEX_THREAD_ID` or `MIR_RUNTIME` equal to `codex`.
pub fn codex_session(thread_id: Option<&OsStr>, runtime: Option<&OsStr>) -> bool {
    thread_id.is_some_and(|id| !id.is_empty()) || runtime.is_some_and(|runtime| runtime == "codex")
}

/// Plugin `session-start` output for the admitted root: the block, only in a
/// Codex session of a project whose declaration serves the side job.
pub fn plugin_block(project_root: &Path, codex: bool) -> Option<String> {
    compose(project_root, codex, session_memory_block)
}

fn compose(
    root: &Path,
    codex: bool,
    block: impl FnOnce(&Path) -> Option<String>,
) -> Option<String> {
    let served = || {
        crate::plugin_pre_tool_entry::read_harness_object(root, "project-hooks.json")
            .ok()
            .flatten()
            .and_then(|bytes| crate::plugin_declaration::PluginDeclaration::parse(&bytes))
            .is_some_and(|declaration| declaration.serves_session_start())
    };
    if codex && served() { block(root) } else { None }
}

fn candidate_homes(account: Option<PathBuf>, home: Option<OsString>) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = account.into_iter().collect();
    if let Some(home) = home.filter(|home| !home.is_empty()).map(PathBuf::from)
        && !homes.contains(&home)
    {
        homes.push(home);
    }
    homes
}

/// Every ASCII character outside `[A-Za-z0-9-]` becomes one `-`; a root
/// with any non-ASCII character has no established slug.
fn slug(root: &Path) -> Option<String> {
    let text = root.to_str().filter(|text| text.is_ascii())?;
    Some(
        text.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect(),
    )
}

fn read_index(home: &Path, index: &Path) -> io::Result<Vec<u8>> {
    // Refuses a link at every component below the home and never waits.
    let file = crate::adoption_fs::parent(home, index)?.open_file()?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("memory index is not a regular file"));
    }
    bounded(file)
}

fn bounded(reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(CAP as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn render(bytes: &[u8]) -> Option<String> {
    let cut = &bytes[..bytes.len().min(CAP)];
    let body = match std::str::from_utf8(cut) {
        Ok(body) => body,
        Err(error) => std::str::from_utf8(&cut[..error.valid_up_to()]).ok()?,
    };
    if body.is_empty() {
        return None;
    }
    let mut block = format!("{HEADING}{body}");
    if !body.ends_with('\n') {
        block.push('\n');
    }
    if bytes.len() > CAP {
        block.push_str(NOTICE);
    }
    Some(block)
}

#[cfg(all(test, unix))]
mod tests;
