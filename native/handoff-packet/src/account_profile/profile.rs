//! The profile folder: `profile.toml` and the files that it names, read strictly.
use super::{
    Checked, FILE_BYTES, Home, Refusal, System,
    document::Node,
    json_text, render,
    screen::{self, Shapes},
    target::reparse,
    toml_text,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    path::Path,
};

const SCHEMA: &str = "mir.account-profile@1";
const MANIFEST: &str = "profile.toml";
const FILES: usize = 1000;
const DEPTH: usize = 12;
/// The modes that a new file can get. No other account may write, and no bit changes an owner.
const MODES: [(&str, u32); 6] = [
    ("0600", 0o600),
    ("0640", 0o640),
    ("0644", 0o644),
    ("0700", 0o700),
    ("0750", 0o750),
    ("0755", 0o755),
];
/// Tables of a Codex `config.toml` that hold trust: which folders and which hooks a person trusts.
/// `hooks` is refused as a whole, because its `state` holds the trust and `hooks.json` the hooks.
pub(super) const CODEX_TRUST: [&str; 2] = ["projects", "hooks"];
const BUILT_IN: [&str; 3] = ["home", "claude_home", "codex_home"];

/// Where and on which computers a unit applies.
#[derive(Debug)]
pub(super) struct Entry {
    pub(super) id: String,
    pub(super) to: Home,
    pub(super) path: String,
    pub(super) systems: Vec<System>,
    pub(super) hosts: Vec<String>,
}

#[derive(Debug)]
pub(super) struct FileUnit {
    pub(super) entry: Entry,
    pub(super) source: String,
    /// With LF, before placeholders and host sections.
    pub(super) text: String,
    pub(super) mode: Option<u32>,
    pub(super) expand: bool,
    pub(super) host_sections: Vec<(String, Vec<String>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Json,
    Toml,
}

#[derive(Debug)]
pub(super) struct SettingsUnit {
    pub(super) entry: Entry,
    pub(super) format: Format,
    pub(super) source: String,
    pub(super) common: Node,
    pub(super) for_system: Vec<(System, Node)>,
    pub(super) for_host: Vec<(String, Node)>,
    /// Lists beyond `permissions` whose entries are merged one by one.
    pub(super) lists: Vec<String>,
}

#[derive(Debug)]
pub(super) struct Manual {
    pub(super) id: String,
    pub(super) text: String,
    pub(super) systems: Vec<System>,
}

#[derive(Debug)]
pub(super) struct Profile {
    pub(super) files: Vec<FileUnit>,
    pub(super) settings: Vec<SettingsUnit>,
    pub(super) manual: Vec<Manual>,
    pub(super) not_carried: Vec<(String, String)>,
    /// What `not_carried` names as known, by the ids that `--unlisted` prints.
    pub(super) covers: Vec<String>,
    values: render::Values,
    system_values: Vec<(System, render::Values)>,
    host_values: Vec<(String, render::Values)>,
    pub(super) hosts: BTreeSet<String>,
    /// Every placeholder that some text of the profile uses.
    pub(super) used: BTreeSet<String>,
    /// The digest of each file that a plan can depend on.
    pub(super) digests: BTreeMap<String, String>,
}

impl Profile {
    /// The profile's values for one computer, the narrower one last.
    pub(super) fn values(&self, system: System, host: Option<&str>) -> render::Values {
        let mut values = self.values.clone();
        let narrower = (self.system_values.iter())
            .filter(|(name, _)| *name == system)
            .map(|(_, values)| values)
            .chain(
                (self.host_values.iter())
                    .filter(|(name, _)| Some(name.as_str()) == host)
                    .map(|(_, values)| values),
            );
        for more in narrower {
            values.extend(more.clone());
        }
        values
    }

    pub(super) fn is_declared(&self, name: &str) -> bool {
        self.values.contains_key(name)
            || (self.system_values.iter().map(|(_, values)| values))
                .chain(self.host_values.iter().map(|(_, values)| values))
                .any(|values| values.contains_key(name))
    }
}

pub(super) fn load(folder: &Path) -> Checked<Profile> {
    let sources = Sources::read(folder)?;
    let text = sources.text(MANIFEST)?;
    let document =
        toml_text::parse(text).map_err(|reason| Refusal::new(format!("{MANIFEST}: {reason}")))?;
    let mut asked = BTreeSet::new();
    // The other tables take no value that a client reads, and a heading may end in such a word.
    for table in ["values", "host"] {
        if let Some(node) = document.get(table) {
            screen::check_keys(&format!("{MANIFEST}: {table}"), node, &mut asked)?;
        }
    }
    let mut fields = Fields::new(MANIFEST, document)?;
    if fields.required("schema")? != SCHEMA {
        return Err(Refusal::new(format!("{MANIFEST}: schema is not {SCHEMA}")));
    }
    let mut profile = Profile {
        files: Vec::new(),
        settings: Vec::new(),
        manual: Vec::new(),
        not_carried: Vec::new(),
        covers: Vec::new(),
        values: BTreeMap::new(),
        system_values: Vec::new(),
        host_values: Vec::new(),
        hosts: BTreeSet::new(),
        used: BTreeSet::new(),
        digests: BTreeMap::new(),
    };
    let mut named = vec![MANIFEST.to_owned()];
    read_values(&mut fields, &mut profile)?;
    for (index, node) in fields.list("file")?.into_iter().enumerate() {
        let mut fields = Fields::new(&format!("{MANIFEST}: file {}", index + 1), node)?;
        let unit = file_unit(&mut fields, &sources, &mut asked)?;
        fields.end()?;
        named.push(unit.source.clone());
        profile.hosts.extend(
            unit.host_sections
                .iter()
                .flat_map(|(_, hosts)| hosts.clone()),
        );
        if unit.expand {
            profile.used.extend(render::names(&unit.text));
        }
        profile.files.push(unit);
    }
    for (index, node) in fields.list("settings")?.into_iter().enumerate() {
        let mut fields = Fields::new(&format!("{MANIFEST}: settings {}", index + 1), node)?;
        let (unit, sources) = settings_unit(&mut fields, &sources, &mut asked, &mut profile.used)?;
        fields.end()?;
        named.extend(sources);
        profile
            .hosts
            .extend(unit.for_host.iter().map(|(host, _)| host.clone()));
        profile.settings.push(unit);
    }
    for (index, node) in fields.list("manual")?.into_iter().enumerate() {
        let mut fields = Fields::new(&format!("{MANIFEST}: manual {}", index + 1), node)?;
        let step = Manual {
            id: fields.id()?,
            text: fields.line("text")?,
            systems: fields.systems()?,
        };
        fields.end()?;
        profile.manual.push(step);
    }
    for (index, node) in fields.list("not_carried")?.into_iter().enumerate() {
        let mut fields = Fields::new(&format!("{MANIFEST}: not_carried {}", index + 1), node)?;
        let left_out = (fields.line("what")?, fields.line("reason")?);
        profile.covers.extend(fields.texts("covers")?);
        fields.end()?;
        profile.not_carried.push(left_out);
    }
    fields.end()?;
    let entries = || {
        let files = profile.files.iter().map(|unit| &unit.entry);
        files.chain(profile.settings.iter().map(|unit| &unit.entry))
    };
    let mut ids = BTreeSet::new();
    let steps = profile.manual.iter().map(|step| &step.id);
    for id in entries().map(|entry| &entry.id).chain(steps) {
        if !ids.insert(id) {
            return Err(Refusal::new(format!("{MANIFEST}: the id {id} is repeated")));
        }
    }
    let hosts: Vec<_> = entries().flat_map(|entry| entry.hosts.clone()).collect();
    profile.hosts.extend(hosts);
    // A credential key may use a placeholder, but its value must not come out of the profile.
    if let Some(name) = asked.iter().find(|name| profile.is_declared(name)) {
        return Err(Refusal::new(format!(
            "{MANIFEST}: the value {name} is used by a key that looks like a credential; a profile carries none, pass it with --value"
        )));
    }
    for name in named {
        let digest = crate::digest::sha256(sources.text(&name)?.as_bytes());
        profile.digests.insert(name, digest);
    }
    Ok(profile)
}

fn read_values(fields: &mut Fields, profile: &mut Profile) -> Checked<()> {
    if let Some(node) = fields.take("values") {
        let at = format!("{MANIFEST}: values");
        let mut common = Vec::new();
        for (key, value) in members(&at, node)? {
            match (System::find(&key), value) {
                (Some(system), value @ Node::Map(_)) => {
                    let at = format!("{at}.{key}");
                    let values = texts(&at, members(&at, value)?)?;
                    profile.system_values.push((system, values));
                }
                (_, value) => common.push((key, value)),
            }
        }
        profile.values = texts(&at, common)?;
    }
    if let Some(node) = fields.take("host") {
        for (host, node) in members(&format!("{MANIFEST}: host"), node)? {
            let at = format!("{MANIFEST}: host {}", host.escape_debug());
            check_host(&at, &host)?;
            let mut fields = Fields::new(&at, node)?;
            if let Some(node) = fields.take("values") {
                let values = texts(&at, members(&at, node)?)?;
                profile.host_values.push((host.clone(), values));
            }
            fields.end()?;
            profile.hosts.insert(host);
        }
    }
    Ok(())
}

fn texts(at: &str, members: Vec<(String, Node)>) -> Checked<render::Values> {
    let mut values = render::Values::new();
    for (name, value) in members {
        let shown = name.escape_debug();
        if !render::is_name(&name) || BUILT_IN.contains(&name.as_str()) {
            return Err(Refusal::new(format!(
                "{at}: {shown} cannot be the name of a value"
            )));
        }
        let Node::Text(text) = value else {
            return Err(Refusal::new(format!("{at}: the value {shown} is no text")));
        };
        if !render::names(&text).is_empty() {
            return Err(Refusal::new(format!(
                "{at}: the value {shown} holds a placeholder"
            )));
        }
        values.insert(name, text);
    }
    Ok(values)
}

fn file_unit(
    fields: &mut Fields,
    sources: &Sources,
    asked: &mut BTreeSet<String>,
) -> Checked<FileUnit> {
    let entry = fields.entry()?;
    let source = fields.path("source")?;
    // Both clients keep trust and values of a person in these files, so they are merged, never replaced.
    if matches!(
        (entry.to, entry.path.to_ascii_lowercase().as_str()),
        (Home::Claude, "settings.json") | (Home::Codex, "config.toml")
    ) {
        return Err(Refusal::new(format!(
            "{}: {} is a settings file; name it under [[settings]]",
            fields.at, entry.path
        )));
    }
    let text = sources.text(&source)?.replace("\r\n", "\n");
    let document = match format(&source) {
        Some(Format::Json) => json_text::parse(&text).ok(),
        Some(Format::Toml) => toml_text::parse(&text).ok(),
        None => None,
    };
    if let Some(document) = document {
        screen::check_keys(&source, &document, asked)?;
    }
    let mode = match fields.text("mode")? {
        None => None,
        Some(mode) => Some(
            MODES
                .iter()
                .find(|(name, _)| *name == mode)
                .map(|(_, mode)| *mode)
                .ok_or_else(|| fields.wrong("mode"))?,
        ),
    };
    let mut host_sections = Vec::new();
    if let Some(node) = fields.take("host_sections") {
        let at = format!("{}: host_sections", fields.at);
        for (heading, hosts) in members(&at, node)? {
            if render::heading_level(&heading).is_none() {
                return Err(Refusal::new(format!(
                    "{at}: {} is no Markdown heading",
                    heading.escape_debug()
                )));
            }
            host_sections.push((heading, hosts_of(&at, hosts)?));
        }
        // Every heading must be found, also on a computer that keeps all sections.
        let headings: Vec<_> = host_sections
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        for heading in headings {
            render::without_sections(&source, &text, &[heading])?;
        }
    }
    Ok(FileUnit {
        entry,
        source,
        text,
        mode,
        expand: fields.flag("expand")?,
        host_sections,
    })
}

fn settings_unit(
    fields: &mut Fields,
    sources: &Sources,
    asked: &mut BTreeSet<String>,
    used: &mut BTreeSet<String>,
) -> Checked<(SettingsUnit, Vec<String>)> {
    let entry = fields.entry()?;
    let source = fields.path("source")?;
    let format = format(&entry.path).ok_or_else(|| {
        Refusal::new(format!(
            "{}: a settings file ends in .json or .toml",
            fields.at
        ))
    })?;
    let mut read = |source: &str| -> Checked<Node> {
        if self::format(source) != Some(format) {
            return Err(Refusal::new(format!(
                "{source} and the settings file it is for have different formats"
            )));
        }
        let text = sources.text(source)?;
        let document = match format {
            Format::Json => json_text::parse(text),
            Format::Toml => toml_text::parse(text),
        }
        .map_err(|reason| Refusal::new(format!("{source}: {reason}")))?;
        screen::check_keys(source, &document, asked)?;
        render::node_names(source, &document, used)?;
        let trust = CODEX_TRUST.iter().find(|key| document.get(key).is_some());
        if let Some(key) = trust.filter(|_| (entry.to, format) == (Home::Codex, Format::Toml)) {
            return Err(Refusal::new(format!(
                "{source}: the table {key} of Codex holds what a person trusts on one computer and is not carried; own hooks belong into hooks.json"
            )));
        }
        Ok(document)
    };
    let common = read(&source)?;
    let mut named = vec![source.clone()];
    let mut for_system = Vec::new();
    if let Some(node) = fields.take("system") {
        let at = format!("{}: system", fields.at);
        for (name, node) in members(&at, node)? {
            let system = System::find(&name).ok_or_else(|| {
                Refusal::new(format!("{at}: {} is no system", name.escape_debug()))
            })?;
            let source = relative(&at, node)?;
            for_system.push((system, read(&source)?));
            named.push(source);
        }
    }
    let mut for_host = Vec::new();
    if let Some(node) = fields.take("host") {
        let at = format!("{}: host", fields.at);
        for (host, node) in members(&at, node)? {
            check_host(&at, &host)?;
            let source = relative(&at, node)?;
            for_host.push((host, read(&source)?));
            named.push(source);
        }
    }
    let lists = fields.texts("lists")?;
    let unit = SettingsUnit {
        entry,
        format,
        source,
        common,
        for_system,
        for_host,
        lists,
    };
    Ok((unit, named))
}

pub(super) fn format(path: &str) -> Option<Format> {
    let path = path.to_ascii_lowercase();
    if path.ends_with(".json") {
        Some(Format::Json)
    } else {
        path.ends_with(".toml").then_some(Format::Toml)
    }
}

/// A path that means the same on every system: parts divided by `/`, all below the folder.
pub(super) fn is_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && !path.contains(['\\', ':'])
        && !path.contains(char::is_control)
        && path
            .split('/')
            // Windows drops a dot or a blank at the end, so this covers `.` and `..`, too.
            .all(|part| !part.is_empty() && !part.ends_with(['.', ' ']))
}

fn relative(at: &str, node: Node) -> Checked<String> {
    match node {
        Node::Text(path) if is_relative(&path) => Ok(path),
        _ => Err(Refusal::new(format!(
            "{at}: a path must be relative, with / between its parts and without .."
        ))),
    }
}

fn is_label(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn check_host(at: &str, host: &str) -> Checked<()> {
    if is_label(host) {
        return Ok(());
    }
    Err(Refusal::new(format!("{at}: not a valid host name")))
}

fn members(at: &str, node: Node) -> Checked<Vec<(String, Node)>> {
    match node {
        Node::Map(members) => Ok(members),
        _ => Err(Refusal::new(format!("{at} is no table"))),
    }
}

fn hosts_of(at: &str, node: Node) -> Checked<Vec<String>> {
    let Node::List(entries) = node else {
        return Err(Refusal::new(format!("{at}: hosts are a list of names")));
    };
    let mut hosts = Vec::new();
    for entry in entries {
        let host = entry.as_text().unwrap_or_default();
        check_host(at, host)?;
        hosts.push(host.to_owned());
    }
    Ok(hosts)
}

/// The members of one table. Each is taken once; what is left at the end is an unknown key.
struct Fields {
    at: String,
    members: Vec<(String, Node)>,
}

impl Fields {
    fn new(at: &str, node: Node) -> Checked<Self> {
        Ok(Self {
            at: at.to_owned(),
            members: members(at, node)?,
        })
    }

    fn take(&mut self, key: &str) -> Option<Node> {
        let index = self.members.iter().position(|(name, _)| name == key)?;
        Some(self.members.remove(index).1)
    }

    fn end(&self) -> Checked<()> {
        match self.members.first() {
            None => Ok(()),
            Some((key, _)) => Err(Refusal::new(format!(
                "{}: unknown key {}",
                self.at,
                key.escape_debug()
            ))),
        }
    }

    fn wrong(&self, key: &str) -> Refusal {
        Refusal::new(format!("{}: {key} has no valid value", self.at))
    }

    fn text(&mut self, key: &str) -> Checked<Option<String>> {
        match self.take(key) {
            None => Ok(None),
            Some(Node::Text(text)) => Ok(Some(text)),
            Some(_) => Err(self.wrong(key)),
        }
    }

    fn required(&mut self, key: &str) -> Checked<String> {
        self.text(key)?
            .ok_or_else(|| Refusal::new(format!("{}: {key} is missing", self.at)))
    }

    /// A text that is printed: one line.
    fn line(&mut self, key: &str) -> Checked<String> {
        let text = self.required(key)?;
        if text.trim().is_empty() || text.contains(char::is_control) {
            return Err(self.wrong(key));
        }
        Ok(text)
    }

    fn path(&mut self, key: &str) -> Checked<String> {
        let path = self.required(key)?;
        relative(&format!("{}: {key}", self.at), Node::Text(path))
    }

    fn id(&mut self) -> Checked<String> {
        let id = self.required("id")?;
        // `receipt` names the program's own record in a backup.
        if !is_label(&id) || id == super::receipt::ID {
            return Err(self.wrong("id"));
        }
        Ok(id)
    }

    fn flag(&mut self, key: &str) -> Checked<bool> {
        match self.take(key) {
            None => Ok(false),
            Some(Node::Bool(flag)) => Ok(flag),
            Some(_) => Err(self.wrong(key)),
        }
    }

    fn list(&mut self, key: &str) -> Checked<Vec<Node>> {
        match self.take(key) {
            None => Ok(Vec::new()),
            Some(Node::List(entries)) => Ok(entries),
            Some(_) => Err(self.wrong(key)),
        }
    }

    fn texts(&mut self, key: &str) -> Checked<Vec<String>> {
        self.list(key)?
            .into_iter()
            .map(|entry| match entry {
                Node::Text(text) => Ok(text),
                _ => Err(self.wrong(key)),
            })
            .collect()
    }

    fn systems(&mut self) -> Checked<Vec<System>> {
        self.texts("systems")?
            .iter()
            .map(|name| System::find(name).ok_or_else(|| self.wrong("systems")))
            .collect()
    }

    fn entry(&mut self) -> Checked<Entry> {
        let id = self.id()?;
        let to = self.required("to")?;
        let to = Home::ALL
            .into_iter()
            .find(|home| home.name() == to)
            .ok_or_else(|| self.wrong("to"))?;
        let path = self.path("path")?;
        if path.split('/').any(screen::is_credential_file) {
            return Err(Refusal::new(format!(
                "{}: {path} is the name of a credential file",
                self.at
            )));
        }
        let hosts = match self.take("hosts") {
            None => Vec::new(),
            Some(node) => hosts_of(&format!("{}: hosts", self.at), node)?,
        };
        Ok(Entry {
            id,
            to,
            path,
            systems: self.systems()?,
            hosts,
        })
    }
}

/// The texts of a profile folder. Every file in it is screened, also one that nothing names: the folder
/// travels as a whole.
struct Sources(BTreeMap<String, String>);

impl Sources {
    fn read(folder: &Path) -> Checked<Self> {
        let folder = folder
            .canonicalize()
            .ok()
            .filter(|folder| folder.is_dir())
            .ok_or_else(|| Refusal::new("the profile is no folder that can be read"))?;
        let shapes = Shapes::new()?;
        let mut files = BTreeMap::new();
        let mut folders = vec![(folder, String::new(), 0)];
        while let Some((folder, name, depth)) = folders.pop() {
            let unreadable =
                |_| Refusal::new(format!("a folder of the profile cannot be read: {name}"));
            for entry in fs::read_dir(&folder).map_err(unreadable)? {
                let entry = entry.map_err(unreadable)?;
                let Ok(own) = entry.file_name().into_string() else {
                    return Err(Refusal::new(format!(
                        "the profile holds a file whose name is no Unicode: {name}"
                    )));
                };
                // The history of the private repository that holds the profile.
                if name.is_empty() && own == ".git" {
                    continue;
                }
                let relative = format!("{name}{own}");
                let shown = relative.escape_debug();
                if screen::is_credential_file(&own) {
                    return Err(Refusal::new(format!(
                        "{shown} is the name of a credential file; a profile carries no credential"
                    )));
                }
                let path = entry.path();
                let about = fs::symlink_metadata(&path)
                    .map_err(|_| Refusal::new(format!("{shown} cannot be read")))?;
                if reparse(&about) {
                    return Err(Refusal::new(format!(
                        "{shown} is a link; a profile holds files"
                    )));
                }
                if about.is_dir() {
                    if depth == DEPTH {
                        return Err(Refusal::new(format!("{shown} lies too deep")));
                    }
                    folders.push((path, format!("{relative}/"), depth + 1));
                    continue;
                }
                if files.len() == FILES {
                    return Err(Refusal::new(format!(
                        "the profile holds more than {FILES} files"
                    )));
                }
                let bytes = about
                    .is_file()
                    .then(|| read_limited(&path))
                    .flatten()
                    .ok_or_else(|| {
                        Refusal::new(format!("{shown} is no readable file of at most 1 MiB"))
                    })?;
                let text = String::from_utf8_lossy(&bytes);
                shapes.check(&shown.to_string(), &text)?;
                files.insert(relative, bytes);
            }
        }
        // Only text can be compared across systems; a file that nothing names may be anything.
        let texts = files
            .into_iter()
            .filter_map(|(name, bytes)| Some((name, String::from_utf8(bytes).ok()?)))
            .collect();
        Ok(Self(texts))
    }

    fn text(&self, name: &str) -> Checked<&str> {
        self.0.get(name).map(String::as_str).ok_or_else(|| {
            Refusal::new(format!(
                "{name} is missing in the profile or is no UTF-8 text"
            ))
        })
    }
}

fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = File::open(path).ok()?;
    file.take(FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= FILE_BYTES).then_some(bytes)
}
