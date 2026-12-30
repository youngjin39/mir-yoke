//! The global settings of Mir Central: one file in the account's home that every project reads.
//! A release carries the defaults. The first session after an install writes them, a session of a
//! later release renews what a release wrote, and a file that a person or the control plane wrote
//! is never touched.
use crate::delegation_policy::{account_document, account_file};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::Path,
};

// The control plane renders this lock. Its `policy` has the form of the account file, and it is the
// only copy of the defaults in the repository.
const LOCK: &str = include_str!("../../../config/model-routing.lock.json");
/// The member that names the release that wrote the file; it is not a setting.
pub(crate) const RELEASE: &str = "release";

/// The shared values this release ships.
pub(crate) fn defaults() -> Map<String, Value> {
    let lock: Value = serde_json::from_str(LOCK).unwrap_or_default();
    lock["policy"].as_object().cloned().unwrap_or_default()
}

/// The settings part of a SessionStart: the one line to show, if there is anything to say.
pub fn session_start() -> Option<String> {
    let line = match account_file() {
        Some(file) => {
            let version = crate::repo_kind::plugin_version();
            renew(&file, &version, &defaults(), || Ok(()))
        }
        None => Some("not checked: account home unavailable".to_owned()),
    };
    line.map(|line| format!("[mir] global settings: {line}"))
}

/// Writes the defaults where there is no file, or over a file that a release wrote and nobody
/// edited. `before_publish` runs when the new content is complete beside the file.
fn renew(
    file: &Path,
    version: &str,
    defaults: &Map<String, Value>,
    before_publish: impl FnOnce() -> io::Result<()>,
) -> Option<String> {
    let shown = file.display();
    let sha256 = digest(defaults);
    let old = match account_document(file) {
        Ok(old) => old,
        Err(reason) => return Some(format!("{shown} stays as it is: {reason}")),
    };
    if let Some(old) = &old {
        // Without the member the control plane or a person wrote the file.
        let release = old.get(RELEASE)?;
        if release["sha256"] == sha256.as_str() || is_newer(&release["version"], version) {
            return None;
        }
        // A person who made the file read-only means it to stay, too.
        let locked = fs::metadata(file).is_ok_and(|meta| meta.permissions().readonly());
        if locked || !is_as_released(old) {
            return Some(format!(
                "{shown} was edited and stays as it is; release {version} has other defaults, compare them with `mir settings --diff-release`"
            ));
        }
    }
    let mut new = defaults.clone();
    let release = json!({"version": version, "sha256": sha256});
    new.insert(RELEASE.to_owned(), release);
    match publish(file, &new, old.as_ref(), before_publish) {
        Ok(true) => Some(match &old {
            None => format!("release {version} wrote its defaults to {shown}"),
            Some(old) => {
                let changed = changed(old, &new).join(", ");
                format!("release {version} renewed {shown}; changed: {changed}")
            }
        }),
        Ok(false) => None,
        Err(error) => Some(format!("cannot write {shown}: {error}")),
    }
}

/// The digest of the values, not of their spacing: serde_json keeps the keys of a map sorted.
fn digest(values: &Map<String, Value>) -> String {
    crate::digest::sha256(Value::Object(values.clone()).to_string().as_bytes())
}

/// Nobody changed a value since a release wrote the file.
fn is_as_released(document: &Map<String, Value>) -> bool {
    let mut values = document.clone();
    let release = values.remove(RELEASE).unwrap_or_default();
    release == json!({"version": release["version"], "sha256": digest(&values)})
}

/// Compared number by number, so 0.9.0 is older than 0.18.0. Another form is never newer.
fn is_newer(version: &Value, installed: &str) -> bool {
    let numbers = |text: &str| -> Option<Vec<u64>> {
        text.split('.').map(|part| part.parse().ok()).collect()
    };
    let pair = version.as_str().and_then(numbers).zip(numbers(installed));
    pair.is_some_and(|(version, installed)| version > installed)
}

/// The top-level values that differ, sorted by name.
fn changed<'a>(old: &'a Map<String, Value>, new: &'a Map<String, Value>) -> Vec<&'a str> {
    let names: BTreeSet<_> = old.keys().chain(new.keys()).map(String::as_str).collect();
    names
        .into_iter()
        .filter(|name| *name != RELEASE && old.get(*name) != new.get(*name))
        .collect()
}

/// The file appears whole or not at all. Without `old` only a path that has no entry is filled.
/// `old` is read again right before the rename, which narrows the race with another writer without
/// closing it. `Ok(false)`: another writer was first and its file stays.
fn publish(
    file: &Path,
    new: &Map<String, Value>,
    old: Option<&Map<String, Value>>,
    before_publish: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    let folder = file.parent().unwrap_or(file);
    fs::create_dir_all(folder)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".sub-agent-policy-")
        .tempfile_in(folder)?;
    let mut bytes = serde_json::to_vec_pretty(new)?;
    bytes.push(b'\n');
    staged.write_all(&bytes)?;
    crate::adoption_fs::set_mode(staged.as_file(), 0o644)?;
    staged.as_file().sync_all()?;
    before_publish()?;
    if let Some(old) = old {
        if !account_document(file).is_ok_and(|now| now.as_ref() == Some(old)) {
            return Ok(false);
        }
        crate::adoption_fs::replace(staged.into_temp_path(), file)?;
        return Ok(true);
    }
    match crate::adoption_fs::place_new(staged.into_temp_path(), file) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        delegation_policy::{DEFAULT_MODE, account_file_in, delegation},
        executor_policy::{DEFAULT_CATEGORY, Policy},
        repo_kind::plugin_version,
    };
    use std::path::PathBuf;

    const OLD: &str = "0.9.0";
    const NEW: &str = "0.18.0";

    /// An account home in a scratch folder; no test here asks for the real one.
    struct Account {
        _temp: tempfile::TempDir,
        file: PathBuf,
    }

    impl Account {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let file = account_file_in(&temp.path().canonicalize().unwrap());
            Self { _temp: temp, file }
        }

        /// An account whose file release 0.9.0 wrote.
        fn released() -> Self {
            let account = Self::new();
            account.renew(OLD, &values("old")).unwrap();
            account
        }

        fn renew(&self, version: &str, defaults: &Map<String, Value>) -> Option<String> {
            renew(&self.file, version, defaults, || Ok(()))
        }

        fn text(&self) -> String {
            fs::read_to_string(&self.file).unwrap()
        }

        fn document(&self) -> Map<String, Value> {
            account_document(&self.file).unwrap().unwrap()
        }

        fn put(&self, text: &str) {
            fs::create_dir_all(self.file.parent().unwrap()).unwrap();
            fs::write(&self.file, text).unwrap();
        }

        /// The names beside the file, so that a file left behind shows.
        fn entries(&self) -> Vec<String> {
            let entries = fs::read_dir(self.file.parent().unwrap()).unwrap();
            let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            names.collect()
        }

        /// The file is exactly `text`, alone in its folder.
        fn assert_holds(&self, text: &str, label: &str) {
            assert_eq!(self.text(), text, "{label}");
            assert_eq!(self.entries(), ["sub-agent-policy.json"], "{label}");
        }
    }

    /// Defaults of a made-up release: `later` changes one value, drops one and adds one.
    fn values(release: &str) -> Map<String, Value> {
        let mut values = json!({
            "delegation": {"mode": "unrestricted", "claude_sub_agent_codex_launch": "forbidden"},
            "native_spawn": {"max_depth": 2},
            "routing": {"default": {"model": "model-old", "reasoning_effort": "medium"}},
        });
        if release == "later" {
            values["routing"]["default"]["model"] = json!("model-later");
            values.as_object_mut().unwrap().remove("native_spawn");
            values["model_tiers"] = json!({"main": "model-later"});
        }
        values.as_object().unwrap().clone()
    }

    fn edited(file: &Path) -> String {
        format!(
            "{} was edited and stays as it is; release {NEW} has other defaults, compare them with `mir settings --diff-release`",
            file.display()
        )
    }

    #[test]
    fn embedded_defaults_hold_what_the_hook_and_the_executor_ask_for() {
        let defaults = defaults();
        let data = Value::Object(defaults.clone());
        assert_eq!(data["delegation"]["mode"], DEFAULT_MODE);
        let launch = &data["delegation"]["claude_sub_agent_codex_launch"];
        assert_eq!(launch, "forbidden");
        assert!(!defaults.contains_key(RELEASE));

        let policy = Policy::resolve(&data);
        let routes = data["routing"]["by_category"].as_object().unwrap();
        assert!(routes.contains_key(DEFAULT_CATEGORY));
        // A category without a route of its own gets the default route.
        for category in routes
            .keys()
            .map(String::as_str)
            .chain(["no such category"])
        {
            let route = policy.category(category);
            for field in ["model", "reasoning_effort"] {
                assert!(route[field].is_string(), "{category} {field}");
            }
        }
        for route in routes.values().chain([&data["routing"]["default"]]) {
            assert!(route["model"].is_string() && route["reasoning_effort"].is_string());
        }
        assert_eq!(plugin_version(), include_str!("../../../VERSION").trim());
    }

    #[test]
    fn a_first_session_writes_the_defaults_and_the_next_one_nothing() {
        let account = Account::new();
        let line = account.renew(&plugin_version(), &defaults());
        let shown = account.file.display();
        let expected = format!("release {} wrote its defaults to {shown}", plugin_version());
        assert_eq!(line, Some(expected));

        let mut written = account.document();
        let release = written.remove(RELEASE).unwrap();
        assert_eq!(written, defaults());
        let expected = json!({"version": plugin_version(), "sha256": digest(&defaults())});
        assert_eq!(release, expected);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&account.file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o644);
        }
        // The hook reads the file it wrote, and it changes nothing for a project.
        let decided = delegation(account.file.parent().unwrap(), Some(&account.file), true);
        assert_eq!(decided.mode, DEFAULT_MODE);
        assert!(decided.warnings.is_empty());

        let text = account.text();
        let modified = fs::metadata(&account.file).unwrap().modified().unwrap();
        assert_eq!(account.renew(&plugin_version(), &defaults()), None);
        account.assert_holds(&text, "second session");
        let after = fs::metadata(&account.file).unwrap().modified().unwrap();
        assert_eq!(after, modified);
    }

    #[test]
    fn sessions_that_start_together_leave_one_whole_file() {
        for _ in 0..20 {
            let account = Account::new();
            let start = std::sync::Barrier::new(4);
            let lines: Vec<_> = std::thread::scope(|scope| {
                let session = || {
                    start.wait();
                    account.renew(NEW, &values("old"))
                };
                let sessions: Vec<_> = (0..4).map(|_| scope.spawn(session)).collect();
                let lines = sessions.into_iter().map(|session| session.join().unwrap());
                lines.flatten().collect()
            });
            let shown = account.file.display();
            assert_eq!(
                lines,
                [format!("release {NEW} wrote its defaults to {shown}")]
            );
            assert!(is_as_released(&account.document()));
            assert_eq!(account.entries(), ["sub-agent-policy.json"]);
        }
    }

    #[test]
    fn an_entry_that_appears_before_the_first_file_is_kept() {
        let account = Account::new();
        let rendered = r#"{"delegation":{"mode":"force_codex"}}"#;
        let line = renew(&account.file, NEW, &values("old"), || {
            fs::write(&account.file, rendered)
        });
        assert_eq!(line, None);
        account.assert_holds(rendered, "a file of the control plane");

        #[cfg(unix)]
        {
            let account = Account::new();
            let line = renew(&account.file, NEW, &values("old"), || {
                std::os::unix::fs::symlink("nowhere", &account.file)
            });
            assert_eq!(line, None);
            assert_eq!(fs::read_link(&account.file).unwrap(), Path::new("nowhere"));
            assert_eq!(account.entries(), ["sub-agent-policy.json"]);
        }
    }

    #[test]
    fn a_later_release_renews_what_a_release_wrote() {
        let account = Account::released();
        let line = account.renew(NEW, &values("later")).unwrap();
        let expected = format!(
            "release {NEW} renewed {}; changed: model_tiers, native_spawn, routing",
            account.file.display()
        );
        assert_eq!(line, expected);
        let mut written = account.document();
        assert_eq!(written.remove(RELEASE).unwrap()["version"], NEW);
        assert_eq!(written, values("later"));
        assert_eq!(account.entries(), ["sub-agent-policy.json"]);

        // Another build of the same version renews; the same defaults leave the file alone.
        assert!(account.renew(NEW, &values("old")).is_some());
        let text = account.text();
        assert_eq!(account.renew("0.19.0", &values("old")), None);
        account.assert_holds(&text, "a later release with the same defaults");
    }

    #[test]
    fn an_older_release_leaves_the_file_of_a_newer_one() {
        let account = Account::new();
        account.renew(NEW, &values("later")).unwrap();
        let text = account.text();
        for older in [OLD, "0.17.9", "0.18"] {
            assert_eq!(account.renew(older, &values("old")), None, "{older}");
            account.assert_holds(&text, older);
        }
    }

    #[test]
    fn an_edited_file_stays_and_the_line_says_how_to_compare() {
        let released = Account::released().text();
        let model = released.replace("model-old", "my-model");
        let added = released.replacen('{', "{\n  \"mine\": true,", 1);
        let removed = {
            let mut document: Value = serde_json::from_str(&released).unwrap();
            document.as_object_mut().unwrap().remove("native_spawn");
            document.to_string()
        };
        let release = released.replace(OLD, "0.9.0\", \"note\": \"mine");
        for text in [&model, &added, &removed, &release] {
            assert_ne!(text, &released);
            let account = Account::new();
            account.put(text);
            // Without other defaults in the release there is nothing to say.
            assert_eq!(account.renew(NEW, &values("old")), None, "{text}");
            let line = account.renew(NEW, &values("later"));
            assert_eq!(line, Some(edited(&account.file)), "{text}");
            account.assert_holds(text, "edited");
        }

        // Other spacing is no edit, and a file that a person made read-only stays.
        let account = Account::new();
        account.put(&Value::Object(Account::released().document()).to_string());
        let mut permissions = fs::metadata(&account.file).unwrap().permissions();
        let writable = permissions.clone();
        permissions.set_readonly(true);
        fs::set_permissions(&account.file, permissions).unwrap();
        let line = account.renew(NEW, &values("later"));
        assert_eq!(line, Some(edited(&account.file)));
        fs::set_permissions(&account.file, writable).unwrap();
        let line = account.renew(NEW, &values("later")).unwrap();
        assert!(line.contains("renewed"), "{line}");
    }

    #[test]
    fn a_file_without_a_release_member_is_never_touched() {
        for values in [values("old"), values("later"), Map::new()] {
            let account = Account::new();
            let text = Value::Object(values).to_string();
            account.put(&text);
            for version in [OLD, NEW] {
                assert_eq!(account.renew(version, &defaults()), None, "{text}");
                account.assert_holds(&text, version);
            }
        }
    }

    #[test]
    fn a_stop_before_the_rename_leaves_the_old_file() {
        let account = Account::released();
        let old = account.text();
        let folder = account.file.parent().unwrap();
        let line = renew(&account.file, NEW, &values("later"), || {
            // What a stopped process would leave: the old file, and the new one complete beside it.
            assert_eq!(account.text(), old);
            let staged = account.entries();
            let staged = staged.iter().find(|name| name.starts_with(".sub-agent"));
            let staged = account_document(&folder.join(staged.unwrap()))
                .unwrap()
                .unwrap();
            assert!(is_as_released(&staged));
            assert_eq!(staged[RELEASE]["version"], NEW);
            Err(io::Error::other("stopped"))
        });
        let expected = format!("cannot write {}: stopped", account.file.display());
        assert_eq!(line, Some(expected));
        account.assert_holds(&old, "stopped");
    }

    #[test]
    fn a_change_during_the_renewal_is_kept() {
        for text in [
            r#"{"delegation":{"mode":"force_codex"}}"#.to_owned(),
            Account::released().text().replace("model-old", "my-model"),
        ] {
            let account = Account::released();
            let line = renew(&account.file, NEW, &values("later"), || {
                fs::write(&account.file, &text)
            });
            assert_eq!(line, None);
            account.assert_holds(&text, "changed in between");
        }
        let account = Account::released();
        let line = renew(&account.file, NEW, &values("later"), || {
            fs::remove_file(&account.file)
        });
        assert_eq!(line, None);
        assert!(account.entries().is_empty());
    }

    #[test]
    fn an_unusable_file_is_named_and_stays() {
        let released = Account::released().text();
        let repeated = released.replacen('{', "{\"routing\": {},", 1);
        for (text, reason) in [
            ("{", "invalid JSON object"),
            ("", "first non-space byte must be '{'"),
            (repeated.as_str(), "duplicate key"),
        ] {
            let account = Account::new();
            account.put(text);
            let line = account.renew(NEW, &values("later"));
            let expected = format!("{} stays as it is: {reason}", account.file.display());
            assert_eq!(line, Some(expected));
            account.assert_holds(text, reason);
        }

        let account = Account::new();
        fs::create_dir_all(&account.file).unwrap();
        let not_regular = format!(
            "{} stays as it is: file is not a regular file",
            account.file.display()
        );
        let line = account.renew(NEW, &values("later"));
        assert_eq!(line, Some(not_regular.clone()));
        fs::remove_dir(&account.file).unwrap();
        // A link is an entry, whether or not it leads to a file that a release wrote.
        #[cfg(unix)]
        {
            let elsewhere = Account::released();
            for target in [elsewhere.file.as_path(), Path::new("nowhere")] {
                std::os::unix::fs::symlink(target, &account.file).unwrap();
                let line = account.renew(NEW, &values("later"));
                assert_eq!(line, Some(not_regular.clone()));
                assert_eq!(fs::read_link(&account.file).unwrap(), target);
                fs::remove_file(&account.file).unwrap();
            }
            assert_eq!(elsewhere.document()[RELEASE]["version"], OLD);
        }
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_one_line() {
        // `.mir` is a file, so there can be no folder below it.
        let account = Account::new();
        let mir = account.file.ancestors().nth(2).unwrap();
        fs::write(mir, "mine").unwrap();
        let line = account.renew(NEW, &values("old")).unwrap();
        // Windows tells the wrong folder only when the file is written.
        let shown = account.file.display().to_string();
        let start = if cfg!(windows) { "cannot write " } else { "" };
        assert!(line.starts_with(&format!("{start}{shown}")), "{line}");
        assert_eq!(line.lines().count(), 1, "{line}");
        assert_eq!(fs::read_to_string(mir).unwrap(), "mine");

        #[cfg(unix)]
        for account in [Account::new(), Account::released()] {
            use std::os::unix::fs::PermissionsExt;
            let folder = account.file.parent().unwrap();
            fs::create_dir_all(folder).unwrap();
            let before = fs::read(&account.file).ok();
            fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
            // The superuser writes anywhere, so there is nothing to see for it.
            let refused = fs::write(folder.join("probe"), "").is_err();
            let line = account.renew(NEW, &values("later")).unwrap();
            fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
            if refused {
                let expected = format!("cannot write {}: ", account.file.display());
                assert!(line.starts_with(&expected), "{line}");
                assert_eq!(line.lines().count(), 1, "{line}");
                assert_eq!(fs::read(&account.file).ok(), before);
            }
        }
    }
}
