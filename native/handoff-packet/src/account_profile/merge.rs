//! The fixed rule for a settings document that exists: each leaf of the profile gets one state, and
//! the edits that follow from the states.
use super::{
    Checked, Refusal, State,
    document::{Edit, Node, Step, shown},
    receipt::{Leaf, Owned},
};
use crate::digest::sha256;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const HOOKS: &str = "hooks";
const MATCHER: &str = "matcher";
pub(super) const CHANGED: &str = "changed since the last apply, so a person has it";
const ELSEWHERE: &str = "for the host of an earlier apply";
const IN_PLACE_OF: &str = "takes the place of the same command with another matcher or time limit";
const SEVERAL: &str = "the same command stands there for other matchers, too";

pub(super) struct Rules<'a> {
    /// The unit's id in front of each key path.
    pub(super) id: &'a str,
    /// The profile's file, for a refusal.
    pub(super) source: &'a str,
    /// The document belongs to a client, so `hooks` and `permissions` have the client's form.
    pub(super) client: bool,
    /// Further lists whose entries are merged one by one.
    pub(super) lists: &'a [String],
    /// The file is missing, so this program makes it.
    pub(super) fresh: bool,
}

impl Rules<'_> {
    pub(super) fn is_entry_list(&self, path: &[String]) -> bool {
        self.client && path.len() == 2 && path[0] == "permissions"
            || self.lists.contains(&shown(path))
    }

    /// A path of `hooks` and an event in a document of a client.
    pub(super) fn is_event(&self, path: &[String]) -> bool {
        self.client && path.len() == 2 && path[0] == HOOKS
    }
}

/// The settings of the profile for the host of an earlier apply. What the receipt knows and only this
/// document names is no leftover: `--host` was forgotten.
pub(super) struct Elsewhere {
    pub(super) document: Node,
    /// A placeholder in it has no value here, so its texts cannot be compared.
    pub(super) blind: bool,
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
    pub(super) owned: Owned,
    /// The hooks that a changed form takes the place of.
    pub(super) replaced: BTreeSet<String>,
    /// The program made the file and nothing is left in it.
    pub(super) emptied: bool,
}

/// What `--take` removes, by its place before the edits.
enum Removal {
    Value(Vec<String>, String),
    Entry(Vec<String>, usize, String),
    Hook(Vec<String>, usize, usize, String),
}

pub(super) enum Here<'a> {
    Missing,
    Value(&'a Node),
    /// Something that is no map stands on the way.
    Blocked,
}

struct Merge<'a> {
    rules: &'a Rules<'a>,
    current: &'a Node,
    owned: &'a Owned,
    elsewhere: Option<&'a Elsewhere>,
    removals: Vec<Removal>,
    take: &'a dyn Fn(&str) -> bool,
    seen: BTreeSet<String>,
    out: Merged,
}

/// `take` answers for a complete unit id.
pub(super) fn merge(
    rules: &Rules,
    desired: &Node,
    current: &Node,
    owned: &Owned,
    elsewhere: Option<&Elsewhere>,
    take: &dyn Fn(&str) -> bool,
) -> Checked<Merged> {
    let mut merge = Merge {
        rules,
        current,
        owned,
        elsewhere,
        removals: Vec::new(),
        take,
        seen: BTreeSet::new(),
        out: Merged {
            units: Vec::new(),
            edits: Vec::new(),
            owned: owned.clone(),
            replaced: BTreeSet::new(),
            emptied: false,
        },
    };
    merge.start();
    merge.walk(&mut Vec::new(), desired)?;
    merge.left();
    merge
        .remove()
        .ok_or_else(|| Refusal::new(format!("{}: --take cannot remove this", rules.id)))?;
    Ok(merge.out)
}

fn steps(path: &[String]) -> Vec<Step> {
    path.iter().cloned().map(Step::Key).collect()
}

fn pointer(path: &[String]) -> String {
    json!(path).to_string()
}

pub(super) fn here<'a>(root: &'a Node, path: &[String]) -> Here<'a> {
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

/// One hook of an event, with the place where it stands.
pub(super) struct Hook<'a> {
    /// Event, matcher and command as a digest.
    pub(super) identity: String,
    matcher: &'a str,
    pub(super) entry: &'a Node,
    group: usize,
    place: usize,
}

impl Hook<'_> {
    /// Whether the two run the same command in the same way, but for the matcher and the time limit.
    fn is_alike(&self, other: &Hook) -> bool {
        let rest = |hook: &Hook| match hook.entry {
            Node::Map(members) if hook.entry.get("command").is_some() => {
                let rest = members.iter().filter(|(key, _)| key != "timeout");
                Some(Node::Map(rest.cloned().collect()))
            }
            _ => None,
        };
        rest(self).is_some_and(|own| rest(other).is_some_and(|other| own.same(&other)))
    }
}

/// For each hook of the profile that the computer has only with another matcher the place of that one
/// in `present`. One that the profile names itself is no old form, and of several nobody knows which
/// one is meant.
fn old_forms(wanted: &[Hook], present: &[Hook], kept: &BTreeSet<&str>) -> Vec<Option<usize>> {
    let has = |hooks: &[Hook], hook: &Hook| hooks.iter().any(|v| v.identity == hook.identity);
    let mut used = BTreeSet::new();
    let mut find = |(index, hook): (usize, &Hook)| {
        if has(present, hook) || has(&wanted[..index], hook) {
            return None;
        }
        let mut alike = present.iter().enumerate().filter(|(_, old)| {
            old.is_alike(hook) && !has(wanted, old) && !kept.contains(old.identity.as_str())
        });
        let (place, _) = alike.next()?;
        (alike.next().is_none() && used.insert(place)).then_some(place)
    };
    wanted.iter().enumerate().map(&mut find).collect()
}

/// The hooks of one event; `None` when the value has not the form that both clients read.
pub(super) fn hooks_of<'a>(event: &str, groups: &'a Node) -> Option<Vec<Hook<'a>>> {
    let mut hooks = Vec::new();
    for (group, value) in groups.as_list()?.iter().enumerate() {
        // No matcher, an empty one and a star all mean every call.
        let matcher = match value.get(MATCHER) {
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
                matcher,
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
        if self.rules.is_event(path) {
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
            Node::List(wanted) if self.rules.is_entry_list(path) => self.list(path, wanted),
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

    /// Adds the unit; `true` when it is written. `yours` is written only when a person took it.
    fn unit(&mut self, key: String, state: State, detail: Option<String>) -> bool {
        let taken = state == State::Yours && (self.take)(&format!("{}:{key}", self.rules.id));
        let write = taken || matches!(state, State::Add | State::Renew | State::Change);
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
        let owned = self.owned.leaves.get(&pointer);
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
            self.out.owned.leaves.insert(pointer.clone(), leaf);
            self.mark(path, false);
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
        let owned = match self.owned.leaves.get(&pointer) {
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
                self.out.owned.leaves.insert(pointer, Leaf::List(added));
                self.mark(path, true);
            }
            return;
        };
        let total = wanted.len();
        let named: BTreeSet<String> = wanted.iter().map(|(digest, _)| digest.clone()).collect();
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
            self.out.owned.leaves.insert(pointer, Leaf::List(all));
            self.mark(path, true);
        }
        self.left_entries(path, &named);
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
        let mut owned = match self.owned.leaves.get(&pointer) {
            Some(Leaf::Hooks(owned)) => owned.clone(),
            _ => BTreeMap::new(),
        };
        let Some(present) = present else {
            let detail = Some("the computer has no hook groups there".to_owned());
            if self.unit(shown(path), State::Yours, detail) {
                self.out.edits.push(Edit::Set(steps(path), desired.clone()));
                self.mark(path, true);
                let all: BTreeMap<_, _> = (wanted.into_iter())
                    .map(|hook| (hook.identity, hook.entry.digest()))
                    .collect();
                self.out.owned.groups.extend(all.keys().cloned());
                self.out.owned.leaves.insert(pointer, Leaf::Hooks(all));
            }
            return Ok(());
        };
        let named: BTreeSet<String> = wanted.iter().map(|hook| hook.identity.clone()).collect();
        let mut left = self.left_hooks(path, &named);
        // What the host of an earlier apply needs keeps its form.
        let kept = left.iter().filter(|(_, old)| old.elsewhere);
        let kept: BTreeSet<_> = kept.map(|(_, old)| old.identity.as_str()).collect();
        let forms = old_forms(&wanted, &present, &kept);
        // A group in which every hook gets the same other matcher keeps its place.
        let moves = |group: usize| {
            let mut to = None;
            present.iter().enumerate().all(|(place, old)| {
                let new = forms.iter().position(|form| *form == Some(place));
                old.group != group
                    || new.is_some_and(|new| {
                        *to.get_or_insert(wanted[new].group) == wanted[new].group
                    })
            })
        };
        let old_groups = match &place {
            Here::Value(groups) => groups.as_list().unwrap_or_default(),
            _ => &[],
        };
        let mut moved = BTreeSet::new();
        let removals = self.removals.len();
        left.retain(|(_, hook)| {
            let old = |place: &usize| present[*place].identity == hook.identity;
            !forms.iter().flatten().any(old)
        });
        let mut seen = BTreeSet::new();
        let mut missing: Vec<(usize, Node)> = Vec::new();
        let mut written = false;
        for (index, hook) in wanted.iter().enumerate() {
            // The profile itself names it twice.
            if !seen.insert(hook.identity.clone()) {
                continue;
            }
            let digest = hook.entry.digest();
            let same: Vec<_> = (present.iter())
                .filter(|old| old.identity == hook.identity)
                .collect();
            let old = same.iter().find(|old| old.entry.same(hook.entry));
            let form = forms[index].map(|place| &present[place]);
            let state = match (old.or(same.first()), owned.get(&hook.identity)) {
                (None, _) if form.is_some() => State::Change,
                (None, _) => State::Add,
                (Some(old), _) if old.entry.same(hook.entry) => State::Same,
                (Some(old), Some(last)) if *last == old.entry.digest() => State::Renew,
                (Some(old), _) if old.is_alike(hook) => State::Change,
                _ => State::Yours,
            };
            let key = format!("{}#{}", shown(path), index + 1);
            let several = |old: &&Hook| old.is_alike(hook) && !named.contains(&old.identity);
            let detail = match state {
                State::Change => Some(IN_PLACE_OF.to_owned()),
                State::Add if present.iter().filter(several).count() > 1 => {
                    Some(SEVERAL.to_owned())
                }
                _ => None,
            };
            let write = self.unit(key.clone(), state, detail);
            if state == State::Add {
                // A former hook for the same calls is most likely the one that this one replaces.
                let (beside, rest) = left
                    .into_iter()
                    .partition(|(matcher, _)| matcher == hook.matcher);
                left = rest;
                for (_, old) in beside {
                    self.left_hook(path, old, Some(&key));
                }
                self.out.owned.groups.insert(hook.identity.clone());
            }
            if !write {
                continue;
            }
            written = true;
            owned.insert(hook.identity.clone(), digest);
            if let Some(form) = form {
                self.out.replaced.insert(form.identity.clone());
                owned.remove(&form.identity);
                let made = &mut self.out.owned.groups;
                if moves(form.group) {
                    if made.remove(&form.identity) {
                        made.insert(hook.identity.clone());
                    }
                    let mut at = steps(path);
                    at.push(Step::Index(form.group));
                    if moved.insert(form.group) {
                        let mut matcher = at.clone();
                        matcher.push(Step::Key(MATCHER.to_owned()));
                        let of = |groups: &[Node], group: usize| {
                            groups.get(group)?.get(MATCHER).cloned()
                        };
                        match (of(groups, hook.group), of(old_groups, form.group)) {
                            (Some(new), _) => self.out.edits.push(Edit::Set(matcher, new)),
                            (None, Some(_)) => self.out.edits.push(Edit::Remove(matcher)),
                            (None, None) => {}
                        }
                    }
                    at.extend([Step::Key(HOOKS.to_owned()), Step::Index(form.place)]);
                    self.out.edits.push(Edit::Set(at, hook.entry.clone()));
                    continue;
                }
                // The others of the group keep their matcher. When none is left, the group goes, too.
                made.insert(form.identity.clone());
                made.insert(hook.identity.clone());
                let (group, place) = (form.group, form.place);
                let old = Removal::Hook(path.to_vec(), group, place, form.identity.clone());
                self.removals.push(old);
            }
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
            self.out.owned.leaves.insert(pointer, Leaf::Hooks(owned));
            self.mark(path, true);
        }
        for (_, old) in left {
            self.left_hook(path, old, None);
        }
        self.removals[removals..].sort_by_key(|removal| match removal {
            Removal::Hook(_, group, place, _) => (*group, *place),
            _ => (0, 0),
        });
        Ok(())
    }

    /// What the program made and a person took away since is a person's when it comes back.
    fn start(&mut self) {
        let current = self.current;
        let made = &mut self.out.owned.made;
        if self.rules.fresh {
            made.clear();
            made.insert(pointer(&[]));
            return;
        }
        made.retain(|made| {
            serde_json::from_str::<Vec<String>>(made)
                .is_ok_and(|path| matches!(here(current, &path), Here::Value(_)))
        });
    }

    /// Notes the maps above `path` that this apply makes, and with `list` the list at it, too.
    fn mark(&mut self, path: &[String], list: bool) {
        for end in 1..path.len() + usize::from(list) {
            let exists = match here(self.current, &path[..end]) {
                Here::Value(value) if end < path.len() => value.as_map().is_some(),
                Here::Value(value) => value.as_list().is_some(),
                Here::Missing | Here::Blocked => false,
            };
            if !exists {
                self.out.owned.made.insert(pointer(&path[..end]));
            }
        }
    }

    /// Adds a unit that the profile no longer names. One that is `changed` belongs to a person.
    fn leftover(&mut self, key: String, changed: bool, hint: Option<String>) -> bool {
        let id = format!("{}:{key}", self.rules.id);
        let write = !changed && (self.take)(&id);
        let detail = match (changed, write) {
            (true, _) => Some(CHANGED.to_owned()),
            (_, true) => Some("removed by --take".to_owned()),
            _ => hint,
        };
        self.out.units.push(LeafUnit {
            key,
            state: State::Left,
            detail,
            write,
        });
        write
    }

    fn elsewhere(&mut self, key: String) {
        self.unit(key, State::Skipped, Some(ELSEWHERE.to_owned()));
    }

    /// Entries that the program added and `named` does not hold, by their place on the computer.
    fn left_entries(&mut self, path: &[String], named: &BTreeSet<String>) {
        let Some(Leaf::List(owned)) = self.owned.leaves.get(&pointer(path)) else {
            return;
        };
        let Here::Value(Node::List(present)) = here(self.current, path) else {
            return;
        };
        let mut seen = BTreeSet::new();
        for (index, entry) in present.iter().enumerate() {
            let digest = entry.digest();
            // Only the first of two equal ones can be the program's.
            if !owned.contains(&digest) || named.contains(&digest) || !seen.insert(digest.clone()) {
                continue;
            }
            let key = format!("{}#left{}", shown(path), index + 1);
            let is_named = self.elsewhere.iter().any(|other| {
                matches!(here(&other.document, path), Here::Value(Node::List(entries))
                    if other.blind || entries.iter().any(|entry| entry.digest() == digest))
            });
            if is_named {
                self.elsewhere(key);
            } else if self.leftover(key, false, None) {
                self.removals
                    .push(Removal::Entry(path.to_vec(), index, digest));
            }
        }
    }

    /// The hooks that the program wrote and `named` does not hold, each with its matcher.
    fn left_hooks(&self, path: &[String], named: &BTreeSet<String>) -> Vec<(String, OldHook)> {
        let Some(Leaf::Hooks(owned)) = self.owned.leaves.get(&pointer(path)) else {
            return Vec::new();
        };
        let event = path.last().map(String::as_str).unwrap_or_default();
        let Here::Value(present) = here(self.current, path) else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        let present = hooks_of(event, present).unwrap_or_default();
        (present.into_iter().enumerate())
            .filter(|(_, hook)| !named.contains(&hook.identity))
            .filter_map(|(index, hook)| {
                let last = owned.get(&hook.identity)?;
                if !seen.insert(hook.identity.clone()) {
                    return None;
                }
                let is_named = self.elsewhere.iter().any(|other| {
                    let Here::Value(groups) = here(&other.document, path) else {
                        return false;
                    };
                    let hooks = hooks_of(event, groups).unwrap_or_default();
                    other.blind || hooks.iter().any(|other| other.identity == hook.identity)
                });
                let old = OldHook {
                    key: format!("{}#left{}", shown(path), index + 1),
                    changed: *last != hook.entry.digest(),
                    elsewhere: is_named,
                    group: hook.group,
                    place: hook.place,
                    identity: hook.identity,
                };
                Some((hook.matcher.to_owned(), old))
            })
            .collect()
    }

    /// `beside` is the new hook for the same calls.
    fn left_hook(&mut self, path: &[String], old: OldHook, beside: Option<&str>) {
        if old.elsewhere {
            return self.elsewhere(old.key);
        }
        let hint = beside.map(|new| {
            let id = self.rules.id;
            format!(
                "runs beside {new}; to replace it: --take '{id}:{}'",
                old.key
            )
        });
        if self.leftover(old.key, old.changed, hint) {
            let hook = Removal::Hook(path.to_vec(), old.group, old.place, old.identity);
            self.removals.push(hook);
        }
    }

    /// What the receipt knows and the profile no longer names. It stays until a person takes it.
    fn left(&mut self) {
        for (pointer, leaf) in &self.owned.leaves {
            if self.seen.contains(pointer) {
                continue;
            }
            let Ok(path) = serde_json::from_str::<Vec<String>>(pointer) else {
                continue;
            };
            match leaf {
                Leaf::List(_) => self.left_entries(&path, &BTreeSet::new()),
                Leaf::Hooks(_) => {
                    for (_, old) in self.left_hooks(&path, &BTreeSet::new()) {
                        self.left_hook(&path, old, None);
                    }
                }
                Leaf::Value(last) => {
                    let Here::Value(value) = here(self.current, &path) else {
                        continue;
                    };
                    let mut others = self.elsewhere.iter();
                    if others.any(|other| matches!(here(&other.document, &path), Here::Value(_))) {
                        self.elsewhere(shown(&path));
                    } else if self.leftover(shown(&path), value.digest() != *last, None) {
                        self.removals.push(Removal::Value(path, last.clone()));
                    }
                }
            }
        }
    }

    /// Takes the removals out behind all other edits, the later places first so that the earlier ones
    /// stay true. A group, list or map that this program made goes with its last content.
    fn remove(&mut self) -> Option<()> {
        if self.removals.is_empty() {
            return Some(());
        }
        let mut tree = self.current.clone();
        for edit in &self.out.edits {
            tree.change(edit)?;
        }
        let mut cuts: Vec<Vec<Step>> = Vec::new();
        let mut groups: BTreeMap<(String, usize), Vec<String>> = BTreeMap::new();
        let mut containers: BTreeSet<Vec<String>> = BTreeSet::new();
        for removal in std::mem::take(&mut self.removals) {
            let owned = &mut self.out.owned;
            let (path, emptied) = match removal {
                Removal::Value(path, last) => {
                    owned.leaves.remove(&pointer(&path));
                    // Another unit that was taken can have replaced it already.
                    if matches!(here(&tree, &path), Here::Value(value) if value.digest() == last) {
                        cuts.push(steps(&path));
                    }
                    (path, false)
                }
                Removal::Entry(path, index, digest) => {
                    let emptied = match owned.leaves.get_mut(&pointer(&path)) {
                        Some(Leaf::List(entries)) => {
                            entries.remove(&digest);
                            entries.is_empty()
                        }
                        _ => false,
                    };
                    let mut cut = steps(&path);
                    cut.push(Step::Index(index));
                    cuts.push(cut);
                    containers.insert(path.clone());
                    (path, emptied)
                }
                Removal::Hook(path, group, place, identity) => {
                    let emptied = match owned.leaves.get_mut(&pointer(&path)) {
                        Some(Leaf::Hooks(hooks)) => {
                            hooks.remove(&identity);
                            hooks.is_empty()
                        }
                        _ => false,
                    };
                    if owned.groups.remove(&identity) {
                        groups.insert((pointer(&path), group), path.clone());
                    }
                    let mut cut = steps(&path);
                    cut.extend([
                        Step::Index(group),
                        Step::Key(HOOKS.to_owned()),
                        Step::Index(place),
                    ]);
                    cuts.push(cut);
                    containers.insert(path.clone());
                    (path, emptied)
                }
            };
            if emptied {
                self.out.owned.leaves.remove(&pointer(&path));
            }
            containers.extend((0..path.len()).map(|end| path[..end].to_vec()));
        }
        // Entries and hooks were collected in the order of the computer.
        for cut in cuts.into_iter().rev() {
            self.cut(&mut tree, cut)?;
        }
        for ((_, group), path) in groups.into_iter().rev() {
            let Here::Value(event) = here(&tree, &path) else {
                continue;
            };
            let hooks = event
                .as_list()
                .and_then(|event| event.get(group)?.get(HOOKS));
            if hooks.is_some_and(Node::is_empty) {
                let mut cut = steps(&path);
                cut.push(Step::Index(group));
                self.cut(&mut tree, cut)?;
            }
        }
        // A longer path sorts behind its beginning, so the inner ones come first.
        for path in containers.into_iter().rev() {
            let empty = matches!(here(&tree, &path), Here::Value(value) if value.is_empty());
            if !empty || !self.out.owned.made.remove(&pointer(&path)) {
                continue;
            }
            if path.is_empty() {
                self.out.emptied = true;
            } else {
                self.cut(&mut tree, steps(&path))?;
            }
        }
        Some(())
    }

    fn cut(&mut self, tree: &mut Node, path: Vec<Step>) -> Option<()> {
        let edit = Edit::Remove(path);
        tree.change(&edit)?;
        self.out.edits.push(edit);
        Some(())
    }
}

/// A hook that an earlier apply wrote and the profile no longer names.
struct OldHook {
    key: String,
    identity: String,
    changed: bool,
    elsewhere: bool,
    group: usize,
    place: usize,
}
