//! The fixed rule for a settings document that exists: each leaf of the profile gets one state, and
//! the edits that follow from the states.
use super::{
    Checked, Refusal, State,
    document::{Edit, Node, Step, shown},
    receipt::{Leaf, Leaves},
};
use crate::digest::sha256;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const HOOKS: &str = "hooks";

pub(super) struct Rules<'a> {
    /// The unit's id in front of each key path.
    pub(super) id: &'a str,
    /// The profile's file, for a refusal.
    pub(super) source: &'a str,
    /// The document belongs to a client, so `hooks` and `permissions` have the client's form.
    pub(super) client: bool,
    /// Further lists whose entries are merged one by one.
    pub(super) lists: &'a [String],
}

pub(super) struct LeafUnit {
    pub(super) key: String,
    pub(super) state: State,
    pub(super) detail: Option<String>,
    pub(super) write: bool,
}

pub(super) struct Merged {
    pub(super) units: Vec<LeafUnit>,
    pub(super) edits: Vec<Edit>,
    /// The receipt after the edits.
    pub(super) leaves: Leaves,
}

enum Here<'a> {
    Missing,
    Value(&'a Node),
    /// Something that is no map stands on the way.
    Blocked,
}

struct Merge<'a> {
    rules: &'a Rules<'a>,
    current: &'a Node,
    owned: &'a Leaves,
    take: &'a dyn Fn(&str) -> bool,
    seen: BTreeSet<String>,
    out: Merged,
}

/// `take` answers for a complete unit id.
pub(super) fn merge(
    rules: &Rules,
    desired: &Node,
    current: &Node,
    owned: &Leaves,
    take: &dyn Fn(&str) -> bool,
) -> Checked<Merged> {
    let mut merge = Merge {
        rules,
        current,
        owned,
        take,
        seen: BTreeSet::new(),
        out: Merged {
            units: Vec::new(),
            edits: Vec::new(),
            leaves: owned.clone(),
        },
    };
    merge.walk(&mut Vec::new(), desired)?;
    merge.left();
    Ok(merge.out)
}

fn steps(path: &[String]) -> Vec<Step> {
    path.iter().cloned().map(Step::Key).collect()
}

fn pointer(path: &[String]) -> String {
    json!(path).to_string()
}

fn here<'a>(root: &'a Node, path: &[String]) -> Here<'a> {
    let mut at = root;
    for key in path {
        if at.as_map().is_none() {
            return Here::Blocked;
        }
        match at.get(key) {
            Some(below) => at = below,
            None => return Here::Missing,
        }
    }
    Here::Value(at)
}

fn entries(count: usize) -> String {
    format!("{count} {}", if count == 1 { "entry" } else { "entries" })
}

/// One hook of an event, with the place where it stands.
struct Hook<'a> {
    /// Event, matcher and command as a digest.
    identity: String,
    entry: &'a Node,
    group: usize,
    place: usize,
}

/// The hooks of one event; `None` when the value has not the form that both clients read.
fn hooks_of<'a>(event: &str, groups: &'a Node) -> Option<Vec<Hook<'a>>> {
    let mut hooks = Vec::new();
    for (group, value) in groups.as_list()?.iter().enumerate() {
        // No matcher, an empty one and a star all mean every call.
        let matcher = match value.get("matcher") {
            None => "",
            Some(matcher) => match matcher.as_text()? {
                "*" => "",
                matcher => matcher,
            },
        };
        for (place, entry) in value.get(HOOKS)?.as_list()?.iter().enumerate() {
            let command = match entry.get("command").and_then(Node::as_text) {
                Some(command) => command.to_owned(),
                None => entry.digest(),
            };
            let identity = json!([event, matcher, command]).to_string();
            hooks.push(Hook {
                identity: sha256(identity.as_bytes()),
                entry,
                group,
                place,
            });
        }
    }
    Some(hooks)
}

impl Merge<'_> {
    fn walk(&mut self, path: &mut Vec<String>, desired: &Node) -> Checked<()> {
        let hooks = self.rules.client && path.first().is_some_and(|key| key == HOOKS);
        if hooks && path.len() == 2 {
            return self.hooks(path, desired);
        }
        match desired {
            Node::Map(members) if path.is_empty() || hooks || !members.is_empty() => {
                for (key, value) in members {
                    path.push(key.clone());
                    self.walk(path, value)?;
                    path.pop();
                }
            }
            _ if hooks => return Err(self.wrong_hooks(path)),
            Node::List(wanted) if self.is_entry_list(path) => self.list(path, wanted),
            _ => self.leaf(path, desired),
        }
        Ok(())
    }

    fn wrong_hooks(&self, path: &[String]) -> Refusal {
        Refusal::new(format!(
            "{}: {} does not have the form of hook groups",
            self.rules.source,
            shown(path)
        ))
    }

    fn is_entry_list(&self, path: &[String]) -> bool {
        self.rules.client && path.len() == 2 && path[0] == "permissions"
            || self.rules.lists.contains(&shown(path))
    }

    /// Adds the unit; `true` when it is written. `yours` is written only when a person took it.
    fn unit(&mut self, key: String, state: State, detail: Option<String>) -> bool {
        let taken = state == State::Yours && (self.take)(&format!("{}:{key}", self.rules.id));
        let write = taken || matches!(state, State::Add | State::Renew);
        self.out.units.push(LeafUnit {
            key,
            state,
            detail: if taken {
                Some("replaced by --take".to_owned())
            } else {
                detail
            },
            write,
        });
        write
    }

    fn leaf(&mut self, path: &[String], desired: &Node) {
        let pointer = pointer(path);
        let owned = self.owned.get(&pointer);
        let (state, detail) = match here(self.current, path) {
            Here::Missing => (
                State::Add,
                owned.map(|_| "was removed since the last apply".to_owned()),
            ),
            Here::Value(value) if value.same(desired) => (State::Same, None),
            Here::Value(value) if owned == Some(&Leaf::Value(value.digest())) => {
                (State::Renew, None)
            }
            Here::Value(_) => (State::Yours, None),
            Here::Blocked => (
                State::Yours,
                Some("a key above it holds a value".to_owned()),
            ),
        };
        if self.unit(shown(path), state, detail) {
            self.out.edits.push(Edit::Set(steps(path), desired.clone()));
            let leaf = Leaf::Value(desired.digest());
            self.out.leaves.insert(pointer.clone(), leaf);
        }
        self.seen.insert(pointer);
    }

    /// Missing entries are added and every present one stays, in its place.
    fn list(&mut self, path: &[String], desired: &[Node]) {
        let pointer = pointer(path);
        let mut wanted: Vec<(String, &Node)> = Vec::new();
        for entry in desired {
            let digest = entry.digest();
            if !wanted.iter().any(|(known, _)| *known == digest) {
                wanted.push((digest, entry));
            }
        }
        let present: Option<BTreeSet<String>> = match here(self.current, path) {
            Here::Missing => Some(BTreeSet::new()),
            Here::Value(value) => value
                .as_list()
                .map(|entries| entries.iter().map(Node::digest).collect()),
            Here::Blocked => None,
        };
        let exists = matches!(here(self.current, path), Here::Value(_));
        let owned = match self.owned.get(&pointer) {
            Some(Leaf::List(owned)) => owned.clone(),
            _ => BTreeSet::new(),
        };
        self.seen.insert(pointer.clone());
        let Some(present) = present else {
            let detail = Some("the computer has no list there".to_owned());
            if self.unit(shown(path), State::Yours, detail) {
                let list = Node::List(desired.to_vec());
                self.out.edits.push(Edit::Set(steps(path), list));
                let added = wanted.into_iter().map(|(digest, _)| digest).collect();
                self.out.leaves.insert(pointer, Leaf::List(added));
            }
            return;
        };
        let total = wanted.len();
        let left = (owned.intersection(&present))
            .filter(|digest| !wanted.iter().any(|(known, _)| known == *digest))
            .count();
        wanted.retain(|(digest, _)| !present.contains(digest));
        let state = if wanted.is_empty() && exists {
            State::Same
        } else {
            State::Add
        };
        let detail = (state == State::Add).then(|| format!("{} of {total} missing", wanted.len()));
        if self.unit(shown(path), state, detail) {
            let new = wanted.iter().map(|(_, entry)| (*entry).clone()).collect();
            self.out.edits.push(Edit::Append(steps(path), new));
            let added = wanted.into_iter().map(|(digest, _)| digest);
            let all = owned.into_iter().chain(added).collect();
            self.out.leaves.insert(pointer, Leaf::List(all));
        }
        if left > 0 {
            self.unit(shown(path), State::Left, Some(entries(left)));
        }
    }

    /// Each hook is a unit of its own, named by its place in the profile.
    fn hooks(&mut self, path: &[String], desired: &Node) -> Checked<()> {
        let event = path.last().map(String::as_str).unwrap_or_default();
        let wanted = hooks_of(event, desired).ok_or_else(|| self.wrong_hooks(path))?;
        let groups = desired.as_list().unwrap_or_default();
        let place = here(self.current, path);
        let present = match &place {
            Here::Missing => Some(Vec::new()),
            Here::Value(value) => hooks_of(event, value),
            Here::Blocked => None,
        };
        let pointer = pointer(path);
        self.seen.insert(pointer.clone());
        let mut owned = match self.owned.get(&pointer) {
            Some(Leaf::Hooks(owned)) => owned.clone(),
            _ => BTreeMap::new(),
        };
        let Some(present) = present else {
            let detail = Some("the computer has no hook groups there".to_owned());
            if self.unit(shown(path), State::Yours, detail) {
                self.out.edits.push(Edit::Set(steps(path), desired.clone()));
                let all = wanted.into_iter();
                let all = all.map(|hook| (hook.identity, hook.entry.digest()));
                self.out.leaves.insert(pointer, Leaf::Hooks(all.collect()));
            }
            return Ok(());
        };
        let left = (present.iter())
            .filter(|hook| owned.contains_key(&hook.identity))
            .filter(|hook| !wanted.iter().any(|new| new.identity == hook.identity))
            .count();
        let mut seen = BTreeSet::new();
        let mut missing: Vec<(usize, Node)> = Vec::new();
        let mut written = false;
        for (index, hook) in wanted.into_iter().enumerate() {
            // The profile itself names it twice.
            if !seen.insert(hook.identity.clone()) {
                continue;
            }
            let digest = hook.entry.digest();
            let same: Vec<_> = (present.iter())
                .filter(|old| old.identity == hook.identity)
                .collect();
            let old = same.iter().find(|old| old.entry.same(hook.entry));
            let state = match (old.or(same.first()), owned.get(&hook.identity)) {
                (None, _) => State::Add,
                (Some(old), _) if old.entry.same(hook.entry) => State::Same,
                (Some(old), Some(last)) if *last == old.entry.digest() => State::Renew,
                _ => State::Yours,
            };
            if !self.unit(format!("{}#{}", shown(path), index + 1), state, None) {
                continue;
            }
            written = true;
            owned.insert(hook.identity.clone(), digest);
            match same.first() {
                Some(old) => {
                    let mut place = steps(path);
                    place.extend([
                        Step::Index(old.group),
                        Step::Key(HOOKS.to_owned()),
                        Step::Index(old.place),
                    ]);
                    self.out.edits.push(Edit::Set(place, hook.entry.clone()));
                }
                None => match missing.last_mut() {
                    Some((group, Node::List(hooks))) if *group == hook.group => {
                        hooks.push(hook.entry.clone());
                    }
                    _ => missing.push((hook.group, Node::List(vec![hook.entry.clone()]))),
                },
            }
        }
        // A missing hook comes in a group of its own, so that no group of a person changes.
        let new: Vec<Node> = missing
            .into_iter()
            .filter_map(|(group, hooks)| {
                let mut group = groups.get(group)?.clone();
                group.overlay(&Node::Map(vec![(HOOKS.to_owned(), hooks)]));
                Some(group)
            })
            .collect();
        if !new.is_empty() {
            self.out.edits.push(Edit::Append(steps(path), new));
        }
        if written {
            self.out.leaves.insert(pointer, Leaf::Hooks(owned));
        }
        if left > 0 {
            self.unit(shown(path), State::Left, Some(entries(left)));
        }
        Ok(())
    }

    /// What the receipt knows and the profile no longer names. It stays on the computer.
    fn left(&mut self) {
        for (pointer, leaf) in self.owned {
            if self.seen.contains(pointer) {
                continue;
            }
            let Ok(path) = serde_json::from_str::<Vec<String>>(pointer) else {
                continue;
            };
            let Here::Value(value) = here(self.current, &path) else {
                continue;
            };
            let detail = match leaf {
                Leaf::Value(_) => None,
                Leaf::List(owned) => {
                    let present = value.as_list().unwrap_or_default().iter();
                    let count = present
                        .filter(|entry| owned.contains(&entry.digest()))
                        .count();
                    Some(count)
                }
                Leaf::Hooks(owned) => {
                    let event = path.last().map(String::as_str).unwrap_or_default();
                    let present = hooks_of(event, value).unwrap_or_default();
                    let count = (present.iter())
                        .filter(|hook| owned.contains_key(&hook.identity))
                        .count();
                    Some(count)
                }
            };
            if detail != Some(0) {
                self.unit(shown(&path), State::Left, detail.map(entries));
            }
        }
    }
}
