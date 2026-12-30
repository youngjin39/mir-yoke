//! The public source of the packages through `git`: one commit, the named paths, and no link,
//! program or submodule. No setting of the computer or of the account takes part.
#![forbid(unsafe_code)]
use super::files::{failed, named, refused};
use super::native;
use super::runtime::run;
use crate::mir_cli::bootstrap::{Error, Host, capability_config::Config};
use crate::python_json::python_strip;
use std::{collections::BTreeSet, fs, path::Path};

/// The record of the native programs that a source may have beside its packages.
pub const RECORD: &str = ".mir/capability-lock.json";
/// A file without a line, and a folder without a hook. Below `/dev/null` everybody can make files on
/// Windows, where it is a folder of the disk.
const NOTHING: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
const ENVIRONMENT: [(&str, &str); 4] = [
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", NOTHING),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_OPTIONAL_LOCKS", "0"),
];

fn git(host: &mut impl Host, cwd: &Path, words: &[&str]) -> Result<String, Error> {
    let (code, printed, told) = run(host, "git", words, cwd, &ENVIRONMENT, None)?;
    if code == 0 {
        return Ok(printed);
    }
    let details = [python_strip(&told), python_strip(&printed), "git failed"];
    let detail = details.into_iter().find(|detail| !detail.is_empty());
    Err(refused(detail.unwrap_or_default()))
}
/// The repository on this computer that stands for the address.
fn copy(config: &Config) -> Result<Option<String>, Error> {
    let copy = native::local_copy(&config.source_url).map_err(refused)?;
    copy.map(|path| named(&path).map(str::to_owned)).transpose()
}

/// The commit that the branch or the tag of the source has now.
pub fn resolve(config: &Config, host: &mut impl Host) -> Result<String, Error> {
    let (copy, name) = (copy(config)?, &config.source_ref);
    let (branch, tag) = (format!("refs/heads/{name}"), format!("refs/tags/{name}"));
    let peeled = format!("{tag}^{{}}");
    let source = copy.as_ref().unwrap_or(&config.source_url);
    let words = ["ls-remote", "--exit-code", source, &branch, &tag, &peeled];
    let listed = git(host, Path::new("."), &words)?;
    let rows = listed.lines().filter_map(|line| {
        let mut fields = line.split_whitespace();
        let (commit, name) = (fields.next()?, fields.next()?);
        (fields.next().is_none() && is_commit(commit)).then_some((name, commit))
    });
    let rows: Vec<_> = rows.collect();
    let found = rows
        .iter()
        .find(|row| row.0.ends_with("^{}"))
        .or(rows.first());
    let missing = || refused(format!("source ref not found: {name}"));
    found.map(|row| row.1.to_owned()).ok_or_else(missing)
}
fn is_commit(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Writes the named paths of one commit into a new folder.
pub fn export(
    config: &Config,
    commit: &str,
    paths: &[&str],
    folder: &Path,
    host: &mut impl Host,
) -> Result<(), Error> {
    fs::create_dir_all(folder).map_err(|error| failed(folder, &error))?;
    let mut git = |words: &[&str]| git(host, folder, words);
    git(&["init", "--quiet"])?;
    git(&["remote", "add", "origin", &config.source_url])?;
    let copy = copy(config)?;
    let allowed = if copy.is_none() { "never" } else { "always" };
    let allowed = format!("protocol.file.allow={allowed}");
    let source = copy.as_deref().unwrap_or("origin");
    let fetch = ["-c", &allowed, "fetch", "--quiet", "--depth=1", source];
    // A server may refuse a commit that no branch names; then the branch has to be at it.
    if git(&[&fetch[..], &[commit]].concat()).is_err() {
        git(&[&fetch[..], &[&config.source_ref]].concat())?;
    }
    let fetched = git(&["rev-parse", "FETCH_HEAD^{commit}"])?;
    let fetched = python_strip(&fetched);
    if fetched != commit {
        return Err(refused(format!(
            "fetched commit '{fetched}' does not match required commit '{commit}'"
        )));
    }
    let modules = git(&["ls-tree", "--name-only", commit, "--", ".gitmodules"])?;
    if !python_strip(&modules).is_empty() {
        let message = "capability source contains a submodule declaration";
        return Err(refused(message));
    }
    let list = ["ls-tree", "-z", "-r", "-t", commit, "--"];
    let listed = git(&[&list[..], paths].concat())?;
    let mut found = BTreeSet::new();
    for (metadata, path) in listed.split('\0').filter_map(|line| line.split_once('\t')) {
        let what = match metadata.split(' ').next() {
            Some("120000" | "160000") => "symlink or submodule",
            Some("100755") => "executable content",
            _ => {
                found.insert(path);
                continue;
            }
        };
        return Err(refused(format!("remote {what} rejected: {path}")));
    }
    let mut paths = paths.to_vec();
    paths.retain(|path| *path != RECORD || found.contains(path));
    if let Some(path) = paths.iter().find(|path| !found.contains(*path)) {
        let message = format!("required capability path is missing: {path}");
        return Err(refused(message));
    }
    let hooks = format!("core.hooksPath={NOTHING}");
    let checkout = ["-c", &hooks, "checkout", "--quiet", commit, "--"];
    git(&[&checkout[..], &paths].concat())?;
    let own = folder.join(".git");
    fs::remove_dir_all(&own).map_err(|error| failed(&own, &error))
}
