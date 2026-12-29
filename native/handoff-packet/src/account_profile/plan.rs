//! From a profile and one computer to the state of every unit, and the exact bytes of an apply.
use super::{
    Checked, Home, Refusal, Request, System,
    document::Node,
    json_text,
    merge::{Rules, merge},
    profile::{self, Entry, FileUnit, Format, Profile, SettingsUnit},
    receipt::{self, Content, Leaves, Receipt, Written},
    render,
    store::Change,
    target::{Found, Held, check_home, look},
    toml_text,
};
use crate::digest::sha256;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const NEW_FILE: u32 = 0o644;
/// A settings file can hold a secret of the person who works there later.
const NEW_SETTINGS: u32 = 0o600;
const BOM: &str = "\u{feff}";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Same,
    Add,
    Renew,
    Yours,
    Left,
    Skipped,
    Refused,
}

impl State {
    pub const ALL: [Self; 7] = [
        Self::Add,
        Self::Renew,
        Self::Yours,
        Self::Same,
        Self::Left,
        Self::Skipped,
        Self::Refused,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Add => "add",
            Self::Renew => "renew",
            Self::Yours => "yours",
            Self::Left => "left",
            Self::Skipped => "skipped",
            Self::Refused => "refused",
        }
    }
}

/// A file, or one leaf of a settings file.
#[derive(Clone, Debug)]
pub struct Unit {
    /// What `--take` names: the id of the profile, for a leaf with `:` and its key path.
    pub id: String,
    pub state: State,
    pub to: Home,
    pub path: String,
    pub detail: Option<String>,
    /// An apply of this plan writes it.
    pub write: bool,
}

#[derive(Debug)]
pub struct Plan {
    pub units: Vec<Unit>,
    pub digest: String,
    /// What a person does alone, as id and text.
    pub manual: Vec<(String, String)>,
    /// What stays on the first computer, and why.
    pub not_carried: Vec<(String, String)>,
    pub notes: Vec<String>,
    pub(super) request: Request,
    pub(super) changes: Vec<Change>,
}

impl Plan {
    pub fn count(&self, state: State) -> usize {
        self.units.iter().filter(|unit| unit.state == state).count()
    }

    pub fn request(&self) -> &Request {
        &self.request
    }
}

struct Planner<'a> {
    request: &'a Request,
    values: render::Values,
    receipt: Receipt,
    units: Vec<Unit>,
    changes: Vec<Change>,
    /// The digest of each file as it is now, by its complete path.
    preimages: BTreeMap<String, Value>,
}

/// Reads the profile and the computer. Nothing is written.
pub fn plan(request: &Request) -> Checked<Plan> {
    let homes = &request.homes;
    for (name, home) in [
        ("Claude", &homes.claude),
        ("Codex", &homes.codex),
        ("Mir", &homes.mir),
        ("state", &homes.state),
    ] {
        check_home(name, home)?;
    }
    let profile = profile::load(&request.profile)?;
    if let Some(host) = &request.host
        && !profile.hosts.contains(host)
    {
        return Err(Refusal::new(format!(
            "the profile knows no host {}; it knows: {}",
            host.escape_debug(),
            profile.hosts.iter().cloned().collect::<Vec<_>>().join(", ")
        )));
    }
    let (receipt, receipt_bytes) = Receipt::read(homes)?;
    let mut planner = Planner {
        request,
        values: values(&profile, request)?,
        receipt: receipt.clone(),
        units: Vec::new(),
        changes: Vec::new(),
        preimages: BTreeMap::new(),
    };
    planner.check_targets(&profile)?;
    for unit in &profile.files {
        planner.file(unit)?;
    }
    for unit in &profile.settings {
        planner.settings(unit)?;
    }
    planner.left(&profile);
    planner.check_taken()?;

    let mut notes = Vec::new();
    if let Some(last) = &receipt.host
        && request.host.as_ref() != Some(last)
    {
        notes.push(format!(
            "the last apply was made with --host {last}; without it the parts for that host go away"
        ));
    }
    let Planner {
        receipt: mut after,
        units,
        mut changes,
        preimages,
        ..
    } = planner;
    if !changes.is_empty() {
        after.host.clone_from(&request.host);
        let bytes = after.bytes()?;
        if receipt_bytes.as_ref() != Some(&bytes) {
            changes.push(Change {
                id: receipt::ID.to_owned(),
                path: homes.state.join(receipt::FILE),
                before: receipt_bytes.clone().map(|bytes| (bytes, Some(0o600))),
                after: Some((bytes, Some(0o600))),
            });
        }
    }
    let writes: Vec<_> = (changes.iter())
        .map(|change| {
            let after = change.after.as_ref();
            json!([
                change.path.to_str(),
                after.map(|(bytes, mode)| json!([sha256(bytes), mode]))
            ])
        })
        .collect();
    let states: Vec<_> = (units.iter())
        .map(|unit| json!([unit.id, unit.state.name(), unit.detail]))
        .collect();
    let subject = json!({
        "profile": profile.digests,
        "system": request.system.name(),
        "host": request.host,
        "values": request.values,
        "take": request.take,
        "homes": [homes.home.to_str(), homes.claude.to_str(), homes.codex.to_str(), homes.mir.to_str(), homes.state.to_str()],
        "receipt": receipt_bytes.as_deref().map(sha256),
        "preimages": preimages,
        "states": states,
        "writes": writes,
    });
    let manual = (profile.manual.into_iter())
        .filter(|step| step.systems.is_empty() || step.systems.contains(&request.system))
        .map(|step| (step.id, step.text))
        .collect();
    Ok(Plan {
        units,
        digest: sha256(subject.to_string().as_bytes()),
        manual,
        not_carried: profile.not_carried,
        notes,
        request: request.clone(),
        changes,
    })
}

fn values(profile: &Profile, request: &Request) -> Checked<render::Values> {
    let mut values = profile.values(request.system, request.host.as_deref());
    for (name, text) in &request.values {
        // A typing error would leave the profile's own value in force.
        if !profile.used.contains(name) && !profile.is_declared(name) {
            return Err(Refusal::new(format!(
                "--value {}: the profile has no such placeholder",
                name.escape_debug()
            )));
        }
        values.insert(name.clone(), text.clone());
    }
    let homes = &request.homes;
    for (name, home) in [
        ("home", &homes.home),
        ("claude_home", &homes.claude),
        ("codex_home", &homes.codex),
    ] {
        let home = home
            .to_str()
            .ok_or_else(|| Refusal::new("a home folder has a name that is no Unicode"))?;
        // Windows reads both, and a shell or a JSON string there would eat a backslash.
        let home = match request.system {
            System::Windows => home.replace('\\', "/"),
            System::Macos | System::Linux => home.to_owned(),
        };
        values.insert(name.to_owned(), home);
    }
    Ok(values)
}

/// Text files with LF and with CRLF count as equal.
fn with_lf(bytes: &[u8]) -> Cow<'_, [u8]> {
    match std::str::from_utf8(bytes) {
        Ok(text) if text.contains("\r\n") => Cow::Owned(text.replace("\r\n", "\n").into_bytes()),
        _ => Cow::Borrowed(bytes),
    }
}

/// `text` with the line ends that the file on the computer has.
fn like(text: String, old: &[u8]) -> Vec<u8> {
    let count = |mark: &[u8]| old.windows(mark.len()).filter(|part| *part == mark).count();
    let (crlf, all) = (count(b"\r\n"), count(b"\n"));
    if crlf > 0 && crlf == all {
        return text.replace('\n', "\r\n").into_bytes();
    }
    text.into_bytes()
}

impl Planner<'_> {
    fn applies(&self, entry: &Entry) -> Result<(), &'static str> {
        if !entry.systems.is_empty() && !entry.systems.contains(&self.request.system) {
            return Err("for another system");
        }
        let host = self.request.host.as_ref();
        if !entry.hosts.is_empty() && !host.is_some_and(|host| entry.hosts.contains(host)) {
            return Err("for another host");
        }
        Ok(())
    }

    /// Two units that apply here must not write one file. Two of the systems ignore the case.
    fn check_targets(&self, profile: &Profile) -> Checked<()> {
        let files = profile.files.iter().map(|unit| &unit.entry);
        let mut seen = BTreeSet::new();
        for entry in files.chain(profile.settings.iter().map(|unit| &unit.entry)) {
            if self.applies(entry).is_err() {
                continue;
            }
            let path = self.path(entry).to_string_lossy().to_lowercase();
            if !seen.insert(path) {
                return Err(Refusal::new(format!(
                    "{}: another unit already writes {} in the {} folder",
                    entry.id,
                    entry.path,
                    entry.to.name()
                )));
            }
        }
        Ok(())
    }

    fn path(&self, entry: &Entry) -> PathBuf {
        let home = self.request.homes.of(entry.to).to_path_buf();
        entry
            .path
            .split('/')
            .fold(home, |path, part| path.join(part))
    }

    fn unit(
        &mut self,
        entry: &Entry,
        id: String,
        state: State,
        detail: Option<String>,
        write: bool,
    ) {
        self.units.push(Unit {
            id,
            state,
            to: entry.to,
            path: entry.path.clone(),
            detail,
            write,
        });
    }

    fn whole(&mut self, entry: &Entry, state: State, detail: Option<String>, write: bool) {
        self.unit(entry, entry.id.clone(), state, detail, write);
    }

    /// The file on the computer, or `None` with a unit that says why it is left alone.
    fn found(&mut self, entry: &Entry) -> Option<Option<Held>> {
        if let Err(reason) = self.applies(entry) {
            self.whole(entry, State::Skipped, Some(reason.to_owned()), false);
            return None;
        }
        let found = look(self.request.homes.of(entry.to), Path::new(&entry.path));
        let (held, preimage) = match found {
            Found::Missing => (Some(None), Value::Null),
            Found::File(held) => {
                let preimage = json!([sha256(&held.bytes), held.mode, held.read_only]);
                (Some(Some(held)), preimage)
            }
            Found::Refused(reason) => {
                self.whole(entry, State::Refused, Some(reason.to_owned()), false);
                (None, json!(reason))
            }
        };
        let path = self.key(entry);
        self.preimages.insert(path, preimage);
        held
    }

    /// The receipt's name of a file.
    fn key(&self, entry: &Entry) -> String {
        self.path(entry).to_string_lossy().into_owned()
    }

    fn file(&mut self, unit: &FileUnit) -> Checked<()> {
        let entry = &unit.entry;
        let Some(held) = self.found(entry) else {
            return Ok(());
        };
        let host = self.request.host.as_ref();
        let left_out: Vec<_> = (unit.host_sections.iter())
            .filter(|(_, hosts)| !host.is_some_and(|host| hosts.contains(host)))
            .map(|(heading, _)| heading.as_str())
            .collect();
        let mut text = render::without_sections(&unit.source, &unit.text, &left_out)?;
        if unit.expand {
            text = render::expand(&unit.source, &text, &self.values)?;
        }
        let mode = unit
            .mode
            .filter(|_| self.request.system != System::Windows && cfg!(unix));
        let key = self.key(entry);
        let last = match self.receipt.files.get(&key).map(|file| &file.content) {
            Some(Content::File { sha256, mode }) => Some((sha256.clone(), *mode)),
            _ => None,
        };
        let sections = (!left_out.is_empty())
            .then(|| format!("sections of other hosts left out: {}", left_out.len()));
        let digest = sha256(text.as_bytes());
        let (state, mut detail) = match &held {
            None => (
                State::Add,
                last.map(|_| "was removed since the last apply".to_owned()),
            ),
            Some(held) => {
                let now = sha256(&with_lf(&held.bytes));
                let has_mode = |mode: Option<u32>| mode.is_none() || mode == held.mode;
                if now == digest && has_mode(mode) {
                    (State::Same, None)
                } else if last.is_some_and(|(last, mode)| last == now && has_mode(mode)) {
                    (State::Renew, None)
                } else {
                    let detail = (now == digest).then(|| "only its mode differs".to_owned());
                    (State::Yours, detail)
                }
            }
        };
        let taken = state == State::Yours && self.request.take.contains(&entry.id);
        let write = taken || matches!(state, State::Add | State::Renew);
        if write && held.as_ref().is_some_and(|held| held.read_only) {
            self.whole(entry, State::Refused, Some("read-only".to_owned()), false);
            return Ok(());
        }
        if taken {
            detail = Some("replaced by --take".to_owned());
        }
        let detail = match (detail, sections) {
            (Some(detail), Some(sections)) => Some(format!("{detail}; {sections}")),
            (detail, sections) => detail.or(sections),
        };
        self.whole(entry, state, detail, write);
        if !write {
            return Ok(());
        }
        let bytes = match &held {
            Some(held) => like(text, &held.bytes),
            None => text.into_bytes(),
        };
        let content = Content::File {
            sha256: digest,
            mode,
        };
        self.write(entry, held, bytes, mode, NEW_FILE, content);
        Ok(())
    }

    fn write(
        &mut self,
        entry: &Entry,
        held: Option<Held>,
        bytes: Vec<u8>,
        mode: Option<u32>,
        new: u32,
        content: Content,
    ) {
        let mode = mode.or(held.as_ref().map_or(Some(new), |held| held.mode));
        self.changes.push(Change {
            id: entry.id.clone(),
            path: self.path(entry),
            before: held.map(|held| (held.bytes, held.mode)),
            after: Some((bytes, mode)),
        });
        let written = Written {
            id: entry.id.clone(),
            content,
        };
        self.receipt.files.insert(self.key(entry), written);
    }

    /// The document of the profile for this computer: the common one, then the system, then the host.
    fn document(&self, unit: &SettingsUnit) -> Checked<Node> {
        let mut document = unit.common.clone();
        for (_, over) in (unit.for_system.iter()).filter(|(name, _)| *name == self.request.system) {
            document.overlay(over);
        }
        let host = self.request.host.as_ref();
        for (_, over) in (unit.for_host.iter()).filter(|(name, _)| Some(name) == host) {
            document.overlay(over);
        }
        render::expand_node(&unit.source, &mut document, &self.values)?;
        Ok(document)
    }

    fn settings(&mut self, unit: &SettingsUnit) -> Checked<()> {
        let entry = &unit.entry;
        let Some(held) = self.found(entry) else {
            return Ok(());
        };
        let desired = self.document(unit)?;
        let refuse = |planner: &mut Self, reason: String| {
            planner.whole(entry, State::Refused, Some(reason), false);
            Ok(())
        };
        let text = match &held {
            None if unit.format == Format::Json => "{}\n",
            None => "",
            Some(held) => match std::str::from_utf8(&held.bytes) {
                Ok(text) => text,
                Err(_) => return refuse(self, "no UTF-8 text".to_owned()),
            },
        };
        let (mark, text) = match text.strip_prefix(BOM) {
            Some(rest) => (BOM, rest),
            None => ("", text),
        };
        let parse = |text: &str| match unit.format {
            Format::Json => json_text::parse(text),
            Format::Toml => toml_text::parse(text),
        };
        let current = match parse(text) {
            Ok(current) => current,
            Err(reason) => return refuse(self, reason),
        };
        let key = self.key(entry);
        let owned = match self.receipt.files.get(&key).map(|file| &file.content) {
            Some(Content::Settings(leaves)) => leaves.clone(),
            _ => Leaves::new(),
        };
        let rules = Rules {
            id: &entry.id,
            source: &unit.source,
            client: entry.to != Home::Mir,
            lists: &unit.lists,
        };
        let take = &self.request.take;
        let merged = merge(&rules, &desired, &current, &owned, &|id| take.contains(id))?;
        let writes = !merged.edits.is_empty();
        if writes && held.as_ref().is_some_and(|held| held.read_only) {
            return refuse(self, "read-only".to_owned());
        }
        if writes && unit.format == Format::Toml && !toml_text::is_faithful(text) {
            return refuse(self, "cannot be edited without a loss".to_owned());
        }
        // The text is edited step by step; its meaning must then be that of the same steps on the tree.
        let (mut new, mut expected) = (text.to_owned(), current);
        for edit in &merged.edits {
            let edited = match unit.format {
                Format::Json => json_text::change(&new, edit),
                Format::Toml => toml_text::change(&new, edit),
            };
            let (Some(edited), Some(())) = (edited, expected.change(edit)) else {
                return refuse(self, "cannot take the settings of the profile".to_owned());
            };
            new = edited;
        }
        if writes && !parse(&new).is_ok_and(|document| document.same(&expected)) {
            return refuse(self, "cannot take the settings of the profile".to_owned());
        }
        for leaf in merged.units {
            let id = format!("{}:{}", entry.id, leaf.key);
            self.unit(entry, id, leaf.state, leaf.detail, leaf.write);
        }
        if writes {
            let bytes = format!("{mark}{new}").into_bytes();
            let content = Content::Settings(merged.leaves);
            self.write(entry, held, bytes, None, NEW_SETTINGS, content);
        }
        Ok(())
    }

    /// Files that an earlier apply wrote and that no unit of the profile names here any more.
    fn left(&mut self, profile: &Profile) {
        let files = profile.files.iter().map(|unit| &unit.entry);
        let named: BTreeSet<String> = files
            .chain(profile.settings.iter().map(|unit| &unit.entry))
            .filter(|entry| self.applies(entry).is_ok())
            .map(|entry| self.key(entry))
            .collect();
        let mut left = Vec::new();
        for (path, written) in &self.receipt.files {
            if named.contains(path) {
                continue;
            }
            for to in Home::ALL {
                let home = self.request.homes.of(to);
                let Ok(relative) = Path::new(path).strip_prefix(home) else {
                    continue;
                };
                if !matches!(look(home, relative), Found::Missing) {
                    left.push(Unit {
                        id: written.id.clone(),
                        state: State::Left,
                        to,
                        path: relative.to_string_lossy().replace('\\', "/"),
                        detail: None,
                        write: false,
                    });
                }
                break;
            }
        }
        self.units.extend(left);
    }

    /// A `--take` that names nothing is a typing error, and the plan would not be the one that was meant.
    fn check_taken(&self) -> Checked<()> {
        let known = |id: &String| {
            let mut units = self.units.iter();
            units.any(|unit| {
                unit.id == *id
                    && !matches!(unit.state, State::Left | State::Skipped | State::Refused)
            })
        };
        match self.request.take.iter().find(|id| !known(id)) {
            None => Ok(()),
            Some(id) => Err(Refusal::new(format!(
                "--take {}: the plan has no such unit to replace",
                id.escape_debug()
            ))),
        }
    }
}
