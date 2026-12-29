//! What stands on the computer and in no unit of the profile, for a person who writes the profile. It
//! names keys, files, events and scripts, and never a value or a command.
use super::{
    document::{Node, shown},
    merge::{Here, Rules, here, hooks_of},
    receipt::{Leaf, Leaves},
};
use serde_json::json;
use std::{collections::BTreeSet, fs, path::Path};

/// Files that a system puts into every folder.
const LITTER: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];
const SCRIPTS: [&str; 14] = [
    ".bash", ".bat", ".cjs", ".cmd", ".exe", ".js", ".mjs", ".pl", ".ps1", ".py", ".rb", ".sh",
    ".ts", ".zsh",
];

/// One thing, as the segments of its id. Each beginning of them is a name that `covers` can use.
pub(super) struct Thing {
    names: Vec<String>,
    pub(super) detail: Option<String>,
}

impl Thing {
    pub(super) fn id(&self) -> &str {
        self.names.last().map(String::as_str).unwrap_or_default()
    }

    pub(super) fn is_covered(&self, covers: &[String]) -> bool {
        covers.iter().any(|cover| self.names.contains(cover))
    }

    fn key(id: &str, path: &[String], detail: Option<String>) -> Self {
        let keys = (1..=path.len()).map(|end| format!("{id}:{}", shown(&path[..end])));
        Self {
            names: std::iter::once(id.to_owned()).chain(keys).collect(),
            detail,
        }
    }

    pub(super) fn file(home: &str, path: &str) -> Self {
        let mut names = vec![home.to_owned()];
        for part in path.split('/') {
            let part = part.escape_debug();
            names.push(format!("{}/{part}", names[names.len() - 1]));
        }
        Self {
            names,
            detail: None,
        }
    }
}

struct Search<'a> {
    rules: &'a Rules<'a>,
    desired: &'a Node,
    /// What the plan already names as `left` or `skipped`.
    owned: &'a Leaves,
    /// The old forms of hooks that the plan names as `change`.
    replaced: &'a BTreeSet<String>,
    /// Keys of the first level that are not looked at.
    without: &'a [&'a str],
    found: Vec<Thing>,
}

pub(super) fn keys(
    rules: &Rules,
    desired: &Node,
    current: &Node,
    owned: &Leaves,
    replaced: &BTreeSet<String>,
    without: &[&str],
) -> Vec<Thing> {
    let mut search = Search {
        rules,
        desired,
        owned,
        replaced,
        without,
        found: Vec::new(),
    };
    search.walk(&mut Vec::new(), current);
    search.found
}

impl Search<'_> {
    fn walk(&mut self, path: &mut Vec<String>, current: &Node) {
        if self.rules.is_event(path) {
            return self.hooks(path, current);
        }
        match current {
            Node::Map(members) if path.is_empty() || !members.is_empty() => {
                for (key, value) in members {
                    if path.is_empty() && self.without.contains(&key.as_str()) {
                        continue;
                    }
                    path.push(key.clone());
                    self.walk(path, value);
                    path.pop();
                }
            }
            Node::List(entries) if self.rules.is_entry_list(path) => self.list(path, entries),
            _ => self.leaf(path),
        }
    }

    fn owned(&self, path: &[String]) -> Option<&Leaf> {
        self.owned.get(&json!(path).to_string())
    }

    fn leaf(&mut self, path: &[String]) {
        // Something of the profile at this place, or above it, is a unit with a state of its own.
        let named = !matches!(here(self.desired, path), Here::Missing);
        if !named && self.owned(path).is_none() {
            self.found.push(Thing::key(self.rules.id, path, None));
        }
    }

    fn list(&mut self, path: &[String], entries: &[Node]) {
        let mut known: BTreeSet<String> = match here(self.desired, path) {
            Here::Value(Node::List(entries)) => entries.iter().map(Node::digest).collect(),
            Here::Missing => BTreeSet::new(),
            _ => return,
        };
        if let Some(Leaf::List(owned)) = self.owned(path) {
            known.extend(owned.iter().cloned());
        }
        let entries = entries.iter();
        let count = entries
            .filter(|entry| !known.contains(&entry.digest()))
            .count();
        if count > 0 {
            let detail = format!("{count} {}", if count == 1 { "entry" } else { "entries" });
            self.found
                .push(Thing::key(self.rules.id, path, Some(detail)));
        }
    }

    fn hooks(&mut self, path: &[String], groups: &Node) {
        let event = path.last().map(String::as_str).unwrap_or_default();
        let Some(present) = hooks_of(event, groups) else {
            return self.leaf(path);
        };
        let mut known: BTreeSet<String> = match here(self.desired, path) {
            Here::Value(groups) => (hooks_of(event, groups).unwrap_or_default().into_iter())
                .map(|hook| hook.identity)
                .collect(),
            _ => BTreeSet::new(),
        };
        if let Some(Leaf::Hooks(owned)) = self.owned(path) {
            known.extend(owned.keys().cloned());
        }
        for hook in present {
            if known.contains(&hook.identity) || self.replaced.contains(&hook.identity) {
                continue;
            }
            let command = hook.entry.get("command").and_then(Node::as_text);
            let mut thing = Thing::key(self.rules.id, path, None);
            match command.and_then(script) {
                Some(name) => {
                    let id = format!("{}#{name}", thing.id());
                    thing.names.push(id);
                }
                None => thing.detail = Some("a hook without a script".to_owned()),
            }
            self.found.push(thing);
        }
    }
}

/// The words of a command, with the quotes of a shell taken off.
fn words(command: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut quote = None;
    for letter in command.chars() {
        match quote {
            Some(open) if open == letter => quote = None,
            None if matches!(letter, '"' | '\'') => quote = Some(letter),
            None if letter.is_whitespace() => words.push(String::new()),
            _ => {
                if let Some(word) = words.last_mut() {
                    word.push(letter);
                }
            }
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

/// The file name of the script that a command runs: a word with the ending of a script, or the program
/// itself when it is named with its folder. Any other word could be a value.
fn script(command: &str) -> Option<String> {
    let name = |word: &str| -> Option<String> {
        let name = word.rsplit(['/', '\\']).next()?;
        let plain = name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
        (plain && !name.is_empty() && !word.contains("://") && !word.contains('='))
            .then(|| name.to_owned())
    };
    let words = words(command);
    let ends = |name: &String| {
        let name = name.to_ascii_lowercase();
        SCRIPTS.iter().any(|ending| name.ends_with(ending))
    };
    let mut named = words.iter().filter_map(|word| name(word));
    named.find(ends).or_else(|| {
        let program = words.first()?;
        program.contains(['/', '\\']).then(|| name(program))?
    })
}

/// The names of the regular files in one folder below `home`, sorted. A link on the way ends the search.
pub(super) fn files(home: &Path, folder: &str) -> Vec<String> {
    let mut path = home.to_path_buf();
    for part in folder.split('/') {
        path.push(part);
        let plain = fs::symlink_metadata(&path)
            .is_ok_and(|about| about.is_dir() && !super::target::reparse(&about));
        if !plain {
            return Vec::new();
        }
    }
    let Ok(entries) = fs::read_dir(&path) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !LITTER.contains(&name.as_str()))
        .collect();
    names.sort_unstable();
    names
}

#[cfg(test)]
mod tests {
    use super::script;

    #[test]
    fn only_the_name_of_a_script_is_shown() {
        for (command, expected) in [
            (
                "bash \"$HOME/my hooks/note.sh\" --key s3cr3t",
                Some("note.sh"),
            ),
            ("'/opt/tools/notify' /x/s3cr3t", Some("notify")),
            ("python3 C:\\hooks\\Run.PY", Some("Run.PY")),
            ("curl https://example.org/s3cr3t", None),
            ("curl https://example.org/s3cr3t.sh", None),
            ("KEY=a/s3cr3t tool", None),
            ("echo s3cr3t", None),
            ("bash -c 'run /x/a.sh s3cr3t'", None),
            ("", None),
        ] {
            assert_eq!(script(command).as_deref(), expected, "{command}");
        }
    }
}
