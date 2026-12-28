//! Every path that a document or the Profile names exists.
use super::{Report, Settings, git, read};
use crate::executor_verifier::matches as fnmatch;
use regex::Regex;
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
};

const MISSING: &str = "missing path";
const PROFILE: &str = ".mir/repo-profile.toml";
/// Beside a code span with a known ending, one that starts like this names a path.
const FOLDERS: [&str; 11] = [
    ".claude/",
    ".codex/",
    ".agents/",
    ".ai-harness/",
    ".codex-sync/",
    ".mir/",
    "docs/",
    "tasks/",
    "scripts/",
    "tests/",
    "src/",
];
const ENDINGS: [&str; 9] = [
    "/", ".md", ".json", ".py", ".sh", ".toml", ".yaml", ".yml", ".txt",
];
/// Folders whose documents tell about the past.
const PAST: [&str; 3] = ["_archive", "archive", "history"];

/// A file whose code spans count, not only its links: the instructions of the project.
fn instruction(file: &str) -> bool {
    matches!(
        file,
        "AGENTS.md"
            | "README.md"
            | "ARCHITECTURE.md"
            | "llms.txt"
            | ".codex-sync/README.md"
            | "docs/memory-map.md"
            | "tasks/lessons.md"
    ) || (file.rsplit('/').next() == Some("CLAUDE.md") && !file.starts_with('.'))
        || role_or_skill(file)
}

fn role_or_skill(file: &str) -> bool {
    let (folder, name) = file.rsplit_once('/').unwrap_or(("", file));
    folder == ".claude/agents" || (name == "SKILL.md" && folder.starts_with(".claude/skills/"))
}

pub(super) fn past(file: &str) -> bool {
    file.split('/').any(|part| PAST.contains(&part))
}

/// The path `name` seen from `folder`, or nothing when it leads out of the project.
fn inside(folder: &str, name: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in folder.split('/').chain(name.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The path in a link or a code span, without its line or heading; nothing for a pattern, a
/// placeholder, an address or a file of the computer.
fn path(raw: &str) -> Option<&str> {
    let raw = raw.split('#').next()?;
    let numbers = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_digit())
            && text.chars().all(|c| c.is_ascii_digit() || c == '-')
    };
    let path = match raw.rsplit_once(':') {
        Some((path, line)) if numbers(line) => path,
        _ => raw,
    };
    let other =
        |c: char| c.is_whitespace() || c.is_control() || "*?[]{}<>()$|\\:,;\"'…".contains(c);
    let pattern = ["...", "YYMM", "YYYY"]
        .iter()
        .any(|part| path.contains(part));
    let plain = !path.contains(other) && !pattern;
    (plain && !path.starts_with(['/', '~', '-', '@']) && !path.is_empty()).then_some(path)
}

/// Does this code span name a path, and not a branch, a method or a pair of words?
fn names_path(span: &str, file: &str) -> bool {
    if !span.contains('/') {
        let shouted = |name: &str| name.chars().all(|c| c.is_ascii_uppercase() || c == '_');
        return matches!(
            span,
            "CLAUDE.md" | "AGENTS.md" | "ARCHITECTURE.md" | "README.md"
        ) || (file == "ARCHITECTURE.md" && span.strip_suffix(".md").is_some_and(shouted));
    }
    span.starts_with("./")
        || span.starts_with("../")
        || FOLDERS.iter().any(|folder| span.starts_with(folder))
        || (!span.starts_with('.') && ENDINGS.iter().any(|ending| span.ends_with(ending)))
}

struct Named {
    line: usize,
    name: String,
    /// The places where it may lie; none when it leads out of the project.
    places: Vec<String>,
    /// It is taken for a path only because its first folder is here: that is worth a warning.
    likely: bool,
}

struct Reader<'a> {
    root: &'a Path,
    link: Regex,
    span: Regex,
    listed: Regex,
    /// A link to a file of the computer: the start of its target.
    own: Regex,
}

impl<'a> Reader<'a> {
    fn new(root: &'a Path) -> Result<Self, String> {
        let regex = |text| Regex::new(text).map_err(|error| error.to_string());
        Ok(Self {
            root,
            link: regex(r"\[[^\]]*\]\(([^)\s]+)\)")?,
            span: regex(r"`([^`]+)`")?,
            // `- src/`, `src/ - ...` and `src/ # ...`: the folders of ARCHITECTURE.md.
            listed: regex(
                r"^(?:[-*]\s+([A-Za-z_.][\w.-]*/(?:[\w./-]*/)?)(?:[\s:]|$)|([A-Za-z_.][\w.-]*/)\s*[-#])",
            )?,
            own: regex(r"\]\(<?((?:/(?:Users|home|Volumes)/|~/|file:|[A-Za-z]:[\\/])[^)>]*)")?,
        })
    }

    /// The links that work on one computer only, outside code.
    fn own_links(&self, text: &str) -> Vec<(usize, String)> {
        let mut found = Vec::new();
        let mut fenced = false;
        for (index, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
            } else if !fenced {
                let line = self.span.replace_all(line, " ");
                let targets = self.own.captures_iter(&line);
                found.extend(targets.map(|target| (index + 1, target[1].to_owned())));
            }
        }
        found
    }

    /// Does this code span start with a folder at the top of the project, such as `lib/`?
    fn product(&self, span: &str) -> bool {
        let (first, rest) = span.split_once('/').unwrap_or_default();
        !first.is_empty() && !rest.is_empty() && self.root.join(first).is_dir()
    }

    /// A role or a skill also speaks of files that its work makes elsewhere: there a code span
    /// counts only when it starts with a folder that is here.
    fn elsewhere(&self, folder: &str, span: &str) -> bool {
        let first = span.split('/').next().unwrap_or_default();
        let here = [self.root.to_owned(), self.root.join(folder)];
        !FOLDERS.iter().any(|folder| span.starts_with(folder))
            && !here.iter().any(|folder| folder.join(first).exists())
    }

    /// What `text` names. `spans` takes the code spans too.
    fn named(&self, file: &str, text: &str, spans: bool) -> Vec<Named> {
        let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
        let mut found: Vec<Named> = Vec::new();
        let mut seen = HashSet::new();
        let mut fence = None;
        for (index, line) in text.lines().enumerate() {
            let mut add = |name: &str, likely: bool| {
                if !seen.insert((index, name.to_owned())) {
                    return;
                }
                let own = name.starts_with("./") || name.starts_with("../");
                let folders = [Some(folder), (!own).then_some("")];
                let places = folders.into_iter().flatten();
                found.push(Named {
                    line: index + 1,
                    name: name.to_owned(),
                    places: places.filter_map(|folder| inside(folder, name)).collect(),
                    likely,
                });
            };
            if file == "ARCHITECTURE.md"
                && let Some(folder) = self.listed.captures(line)
                && let Some(folder) = folder.get(1).or(folder.get(2))
            {
                add(folder.as_str(), false);
            }
            let start = line.trim_start();
            if let Some(mark) = ["```", "~~~"].into_iter().find(|m| start.starts_with(m)) {
                fence = match fence {
                    None => Some(mark),
                    Some(open) if open == mark => None,
                    other => other,
                };
                continue;
            }
            if fence.is_some() {
                continue;
            }
            for link in self.link.captures_iter(&self.span.replace_all(line, " ")) {
                if let Some(name) = path(&link[1]).filter(|name| name.contains(['/', '.'])) {
                    add(name, false);
                }
            }
            if spans {
                // The text of a link says the same as its target, often shorter.
                for span in self.span.captures_iter(&self.link.replace_all(line, " ")) {
                    // `docs/...` is no path, but `docs/a.md.` is one with the end of a sentence.
                    if span[1].ends_with("..") {
                        continue;
                    }
                    let span = span[1].trim_end_matches(['.', ',', ';', ':', ')']);
                    let Some(name) = path(span) else { continue };
                    if role_or_skill(file) && self.elsewhere(folder, name) {
                        continue;
                    }
                    if names_path(name, file) {
                        add(name, false);
                    } else if self.product(name) {
                        add(name, true);
                    }
                }
            }
        }
        found
    }
}

/// What the Profile says about paths: those that may be absent, and those that it names.
#[derive(Default)]
struct Profile {
    absent: Vec<String>,
    named: Vec<Named>,
}

fn profile(root: &Path) -> Result<Profile, String> {
    if !root.join(PROFILE).is_file() {
        return Ok(Profile::default());
    }
    let text = read(root, PROFILE)?;
    let table: toml::Table =
        toml::from_str(&text).map_err(|error| format!("{PROFILE}: {}", error.message()))?;
    let list = |section: &str, key: &str| -> Vec<String> {
        let values = table.get(section).and_then(|section| section.get(key));
        let values = values.and_then(toml::Value::as_array).into_iter().flatten();
        values
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    };
    let absent = [
        ("paths", "generated_paths"),
        ("boundaries", "secrets"),
        ("context_validation", "generated_paths"),
        ("context_validation", "secret_paths"),
        ("context_validation", "runtime_paths"),
        ("context_validation", "optional_paths"),
    ];
    // `mir context pull` gives these to a session.
    let given = [
        "architecture_refs",
        "configuration_paths",
        "verification_paths",
        "workflow_refs",
        "exception_refs",
    ];
    let named = given.iter().flat_map(|key| list("paths", key));
    let named = named.filter_map(|name| {
        let place = inside("", path(&name)?);
        let line = text.lines().position(|line| line.contains(&name));
        Some(Named {
            line: line.map_or(1, |line| line + 1),
            places: place.into_iter().collect(),
            likely: false,
            name,
        })
    });
    Ok(Profile {
        named: named.collect(),
        absent: absent.iter().flat_map(|(s, k)| list(s, k)).collect(),
    })
}

/// Does the Profile's pattern cover this path? One that ends with `/` covers a whole folder.
fn covers(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim().trim_start_matches("./");
    let fits = |pattern: &str| fnmatch(pattern, path).unwrap_or(false);
    match pattern.strip_suffix('/') {
        Some(folder) => fits(folder) || fits(&format!("{folder}/*")),
        // `out/**` covers the folder `out` too.
        None => fits(pattern) || fits(pattern.strip_suffix("/**").unwrap_or(pattern)),
    }
}

/// The paths that Git ignores. Each one is asked for as a file and as a folder. Git refuses the
/// whole list for a path behind a link, so such a path is not asked for.
fn ignored(root: &Path, paths: &BTreeSet<&str>) -> Result<HashSet<String>, String> {
    const PROBE: &str = "/.mir-check-docs";
    let linked = |path: &str| {
        let above = path.match_indices('/').map(|(end, _)| &path[..end]);
        above.chain([path]).any(|part| root.join(part).is_symlink())
    };
    let asked = paths
        .iter()
        .filter(|path| !path.is_empty() && !linked(path));
    let asked: String = asked
        .map(|path| format!("{path}\0{path}{PROBE}\0"))
        .collect();
    if asked.is_empty() {
        return Ok(HashSet::new());
    }
    let args = ["check-ignore", "--no-index", "-z", "--stdin"];
    match git(root, &args, asked.into_bytes()) {
        Ok((Some(0 | 1), out)) => Ok(String::from_utf8_lossy(&out)
            .split('\0')
            .map(|path| path.strip_suffix(PROBE).unwrap_or(path).to_owned())
            .collect()),
        Ok(_) => Err("Git does not say which paths it ignores".into()),
        Err(error) => Err(format!("Git did not start: {error}")),
    }
}

pub(super) fn check(
    root: &Path,
    settings: &Settings,
    documents: &BTreeSet<String>,
    report: &mut Report,
) -> Result<(), String> {
    let Profile { absent, named } = profile(root)?;
    let reader = Reader::new(root)?;
    let mut all: Vec<(&str, Named)> = named.into_iter().map(|named| (PROFILE, named)).collect();
    let files: BTreeSet<_> = settings.check_paths.iter().chain(documents).collect();
    for file in files {
        let chosen = settings.check_paths.contains(file);
        if chosen && !root.join(file).is_file() {
            let message = format!("`{file}` does not exist (documents.check_paths)");
            report.find("harness/project-policy.json", 1, MISSING, message);
        } else if chosen || instruction(file) || (file.starts_with("docs/") && !past(file)) {
            let text = read(root, file)?;
            for (line, target) in reader.own_links(&text) {
                let message = format!("`{target}` works on one computer only");
                report.warn(file, line, "link to a computer", message);
            }
            let instruction = chosen || instruction(file);
            let named = reader.named(file, &text, instruction);
            // The generated ones repeat what sources of other projects say.
            let generated = matches!(file.as_str(), "docs/memory-map.md" | "tasks/lessons.md");
            if instruction && !generated {
                report.instructions.push((file.clone(), text));
            }
            all.extend(named.into_iter().map(|named| (file.as_str(), named)));
            report.documents += 1;
        }
    }
    report.paths = all.len();
    all.retain(|(_, named)| {
        !named.places.iter().any(|place| {
            root.join(place).exists() || absent.iter().any(|pattern| covers(pattern, place))
        })
    });
    let places = all.iter().flat_map(|(_, named)| &named.places);
    let ignored = ignored(root, &places.map(String::as_str).collect())?;
    for (file, named) in &all {
        let Named {
            line,
            name,
            places,
            likely,
        } = named;
        if places.is_empty() {
            let message = format!("`{name}` leads out of the project");
            report.find(file, *line, "path outside the project", message);
        } else if !places.iter().any(|place| ignored.contains(place)) {
            let message = format!("`{name}` does not exist");
            if *likely {
                report.warn(file, *line, MISSING, message);
            } else {
                report.find(file, *line, MISSING, message);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{covers, inside, names_path, past, path};

    #[test]
    fn a_path_loses_its_line_and_heading_and_a_pattern_is_none() {
        for (raw, wanted) in [
            ("docs/a.md", Some("docs/a.md")),
            ("docs/a.md:12", Some("docs/a.md")),
            ("docs/a.md:12-20", Some("docs/a.md")),
            ("docs/a.md#part", Some("docs/a.md")),
            ("docs/a.md:part", None),
            ("#part", None),
            ("docs/*.md", None),
            ("docs/<name>.md", None),
            ("docs/YYMMDD_a.md", None),
            ("docs/.../a.md", None),
            ("~/a.md", None),
            ("/etc/a.md", None),
            ("https://a.invalid/b.md", None),
            ("python3 a.py", None),
        ] {
            assert_eq!(path(raw), wanted, "{raw}");
        }
    }

    #[test]
    fn a_code_span_is_a_path_by_its_folder_or_its_ending() {
        for (span, file, wanted) in [
            ("docs/a", "CLAUDE.md", true),
            ("lib/a.py", "CLAUDE.md", true),
            ("lib/", "CLAUDE.md", true),
            ("./a", "CLAUDE.md", true),
            ("AGENTS.md", "CLAUDE.md", true),
            ("origin/main", "CLAUDE.md", false),
            (".cache/a.json", "CLAUDE.md", false),
            ("PLAN.md", "CLAUDE.md", false),
            ("PLAN.md", "ARCHITECTURE.md", true),
            ("plan.md", "ARCHITECTURE.md", false),
        ] {
            assert_eq!(names_path(span, file), wanted, "{span} in {file}");
        }
        assert!(past("docs/history/a.md") && !past("docs/history.md"));
    }

    #[test]
    fn a_path_is_resolved_inside_the_project_only() {
        assert_eq!(inside("docs/a", "../b.md").as_deref(), Some("docs/b.md"));
        assert_eq!(inside("", "./src/").as_deref(), Some("src"));
        assert_eq!(inside("docs", "../../b.md"), None);
    }

    #[test]
    fn a_pattern_of_the_profile_covers_its_folder() {
        for (pattern, place, wanted) in [
            ("out/", "out", true),
            ("out/", "out/a/b", true),
            ("out/**", "out", true),
            ("./out/*.json", "out/a.json", true),
            ("out/", "output", false),
            ("out/*.json", "out/a.md", false),
        ] {
            assert_eq!(covers(pattern, place), wanted, "{pattern} {place}");
        }
    }
}
