use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

mod kit_record;
const KIT_DIGESTS: &str = include_str!("../data/kit-digests.tsv");
const MANIFEST: &str = "config/bootstrap-adoption.json";
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const LOCK: &str = ".mir/capability-lock.json";
const KIT: &str = "harness/project-agent-kit.json";
const STARTER: &str = "HARNESS.md";

#[derive(Serialize, Debug, PartialEq)]
pub struct InitPlan {
    schema: &'static str,
    case: &'static str,
    reason: Option<&'static str>,
    git: &'static str,
    route: Option<&'static str>,
    channels: Vec<Channel>,
    managed: Vec<ManagedCopy>,
}

#[derive(Serialize, Debug, PartialEq)]
struct ManagedCopy {
    path: &'static str,
    state: &'static str,
}

#[derive(Serialize, Debug, PartialEq)]
struct Channel {
    channel: &'static str,
    marker: &'static str,
    revision: Option<String>,
    relation: &'static str,
}

enum Outcome {
    Empty,
    Existing,
    Adopted,
    Blocked(&'static str),
}

impl InitPlan {
    pub fn is_blocked(&self) -> bool {
        self.case == "blocked"
    }

    pub fn render_text(&self) -> String {
        use std::fmt::Write;

        let mut text = format!("case: {}\n", self.case);
        if self.is_blocked() {
            if let Some(reason) = self.reason {
                let _ = writeln!(text, "reason: {reason}");
            }
        } else if let Some(route) = self.route {
            let _ = writeln!(text, "route: {route}");
        }
        let _ = writeln!(text, "git: {}", self.git);
        for channel in &self.channels {
            let _ = writeln!(
                text,
                "channel: {} {} {} {}",
                channel.channel,
                channel.marker,
                channel.revision.as_deref().unwrap_or("-"),
                channel.relation
            );
        }
        for copy in &self.managed {
            let _ = writeln!(text, "managed: {} {}", copy.path, copy.state);
        }
        text
    }

    fn new(outcome: Outcome, git: &'static str, channels: Vec<Channel>) -> Self {
        let (case, reason, route) = match outcome {
            Outcome::Empty => ("empty", None, Some("new-project")),
            Outcome::Existing => ("existing", None, Some("restructure")),
            Outcome::Adopted => ("adopted", None, Some("update")),
            Outcome::Blocked(reason) => ("blocked", Some(reason), None),
        };
        Self {
            schema: "mir.init-plan@1",
            case,
            reason,
            git,
            route,
            channels,
            managed: Vec::new(),
        }
    }
}

/// Classifies a target and identifies copies of shipped Kit files.
pub fn plan(target: &Path, provider_revision: Option<&str>) -> InitPlan {
    let unreadable = || {
        let git = git_state(target, target.join(".git").symlink_metadata().is_ok());
        InitPlan::new(Outcome::Blocked("unreadable"), git, Vec::new())
    };
    match target.metadata() {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return InitPlan::new(Outcome::Blocked("not-a-directory"), "none", Vec::new()),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return InitPlan::new(Outcome::Blocked("missing"), "none", Vec::new());
        }
        Err(_) => return unreadable(),
    };
    let Ok((has_git, has_content)) = directory_entries(target) else {
        return unreadable();
    };
    let git = git_state(target, has_git);
    let mut channels = Vec::new();
    for (marker, name, section, key) in [
        (
            MANIFEST,
            "adoption-manifest",
            None,
            "mir_yoke_source_commit",
        ),
        (
            RECEIPT,
            "adoption-receipt",
            Some("source"),
            "mir_yoke_commit",
        ),
        (LOCK, "capability-lock", Some("source"), "commit"),
        (KIT, "project-agent-kit", Some("provider"), "revision"),
    ] {
        let mut channel = Channel {
            channel: name,
            marker,
            revision: None,
            relation: "unknown",
        };
        let object = match read_marker(&target.join(marker)) {
            Ok(Some(object)) => object,
            Ok(None) => continue,
            Err(()) => {
                return InitPlan::new(Outcome::Blocked("malformed-marker"), git, vec![channel]);
            }
        };
        let mut revision = match section {
            Some(section) => object.get(section).and_then(|section| section.get(key)),
            None => object.get(key),
        };
        if marker == RECEIPT {
            let mode = object.get("mode").and_then(Value::as_str);
            let cli_revision = object.get("cli").and_then(|cli| cli.get("source_commit"));
            if mode != Some("existing_repository_adoption")
                && (cli_revision.is_some() || revision.is_none())
            {
                channel.channel = "greenfield-receipt";
                revision = cli_revision;
            }
        }
        if let Some(value) = revision {
            let Some(revision) = value.as_str() else {
                return InitPlan::new(Outcome::Blocked("malformed-marker"), git, vec![channel]);
            };
            channel.revision = Some(revision.to_owned());
            channel.relation = match provider_revision {
                Some(provider) if provider == revision => "same",
                Some(_) => "different",
                None => "unknown",
            };
        }
        channels.push(channel);
    }
    if target
        .join(STARTER)
        .metadata()
        .is_ok_and(|metadata| metadata.is_file())
    {
        channels.push(Channel {
            channel: "starter",
            marker: STARTER,
            revision: None,
            relation: "unknown",
        });
    }
    let outcome = if !channels.is_empty() {
        Outcome::Adopted
    } else if has_content {
        Outcome::Existing
    } else if git == "inside" {
        Outcome::Blocked("empty-inside-work-tree")
    } else {
        Outcome::Empty
    };
    let managed = if matches!(outcome, Outcome::Existing | Outcome::Adopted) {
        managed_copies(target)
    } else {
        Vec::new()
    };
    let mut plan = InitPlan::new(outcome, git, channels);
    plan.managed = managed;
    plan
}

fn managed_copies(target: &Path) -> Vec<ManagedCopy> {
    let mut index = BTreeMap::<_, Vec<_>>::new();
    for (path, digest) in KIT_DIGESTS.lines().filter_map(|line| line.split_once('\t')) {
        index.entry(path).or_default().push(digest);
    }
    index
        .into_iter()
        .filter_map(|(path, digests)| {
            let resolved = path
                .split('/')
                .fold(target.to_path_buf(), |mut path, part| {
                    path.push(part);
                    path
                });
            managed_state(&resolved, &digests).map(|state| ManagedCopy { path, state })
        })
        .collect()
}

fn managed_state(path: &Path, digests: &[&str]) -> Option<&'static str> {
    match path.metadata() {
        Ok(metadata) if metadata.is_file() => {
            let shipped = fs::read(path)
                .map(|bytes| crate::digest::sha256(&bytes))
                .is_ok_and(|digest| digests.contains(&digest.as_str()));
            Some(if shipped { "shipped" } else { "changed" })
        }
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            None
        }
        _ => Some("changed"),
    }
}

fn directory_entries(target: &Path) -> io::Result<(bool, bool)> {
    let mut has_git = false;
    let mut has_content = false;
    for entry in target.read_dir()? {
        if entry?.file_name() == ".git" {
            has_git = true;
        } else {
            has_content = true;
        }
    }
    Ok((has_git, has_content))
}

fn git_state(target: &Path, has_git: bool) -> &'static str {
    if has_git {
        return "root";
    }
    let resolved = target
        .canonicalize()
        .or_else(|_| std::path::absolute(target));
    let target = resolved.as_deref().unwrap_or(target);
    if target
        .ancestors()
        .skip(1)
        .any(|ancestor| ancestor.join(".git").symlink_metadata().is_ok())
    {
        "inside"
    } else {
        "none"
    }
}

fn read_marker(path: &Path) -> Result<Option<Value>, ()> {
    if path
        .symlink_metadata()
        .is_err_and(|error| matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
    {
        return Ok(None);
    }
    let contents = fs::read_to_string(path).map_err(|_| ())?;
    let value: Value = serde_json::from_str(&contents).map_err(|_| ())?;
    if value.is_object() {
        Ok(Some(value))
    } else {
        Err(())
    }
}
