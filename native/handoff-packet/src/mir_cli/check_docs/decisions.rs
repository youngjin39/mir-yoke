//! Decision records `docs/decisions/adr-*.md`: their status, the records that they replace and
//! the index that lists them.
use super::{Report, paths::past, read};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const FOLDER: &str = "docs/decisions/";
const LINK: &str = "decision link";
const STATUS: &str = "decision status";
const KNOWN: [&str; 8] = [
    "proposed",
    "accepted",
    "deferred",
    "superseded",
    "rejected",
    "deprecated",
    "draft",
    "archived",
];

/// A value of the front matter with its line.
type Entry = (usize, String);

struct Record<'a> {
    file: &'a str,
    status: Option<Entry>,
    /// Records that this one replaces, and records that replace it, as they are written.
    replaces: Vec<Entry>,
    replaced_by: Vec<Entry>,
}

/// The values of one key: behind it, as `[a, b]`, or as `- a` in the lines below.
fn values(front: &[(usize, &str)], key: &str) -> Vec<Entry> {
    let mut found = Vec::new();
    let mut open = false;
    for (number, line) in front {
        let item = line.trim_start().strip_prefix("- ");
        let rest = match (line.split_once(':'), item) {
            (_, Some(item)) if open => item,
            (Some((name, rest)), None) => {
                open = name.trim_end() == key;
                rest
            }
            _ => continue,
        };
        if !open {
            continue;
        }
        let rest = rest.split(" #").next().unwrap_or_default().trim();
        let list = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']'));
        for value in list.unwrap_or(rest).split(',') {
            let value = value.trim().trim_matches(['"', '\'']);
            if !matches!(value, "" | "null" | "~" | "(none)" | "none") {
                found.push((*number, value.to_owned()));
            }
        }
    }
    found
}

fn record<'a>(file: &'a str, text: &str) -> Record<'a> {
    let mut lines = text.lines().enumerate().map(|(i, line)| (i + 1, line));
    let opened = lines
        .next()
        .is_some_and(|(_, line)| line.trim_end() == "---");
    let front = lines.take_while(|(_, line)| opened && line.trim_end() != "---");
    let front: Vec<_> = front.collect();
    Record {
        file,
        status: values(&front, "status").into_iter().next(),
        replaces: values(&front, "supersedes"),
        replaced_by: values(&front, "superseded_by"),
    }
}

/// Does `written` mean this record? It is a file name, or its start such as `adr-7`.
fn means(written: &str, stem: &str) -> bool {
    let name = written.rsplit('/').next().unwrap_or(written);
    let rest = stem.strip_prefix(name.strip_suffix(".md").unwrap_or(name));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

pub(super) fn check(
    root: &Path,
    documents: &BTreeSet<String>,
    report: &mut Report,
) -> Result<(), String> {
    let mut records = BTreeMap::new();
    // A record that went to an archive still exists; what it says is no longer checked.
    let mut archived = Vec::new();
    for file in documents {
        let (folder, name) = file.rsplit_once('/').unwrap_or(("", file));
        let Some(stem) = name.strip_suffix(".md").filter(|n| n.starts_with("adr-")) else {
            continue;
        };
        if format!("{folder}/") == FOLDER {
            records.insert(stem, record(file, &read(root, file)?));
        } else if past(folder) {
            archived.push(stem);
        }
    }
    report.decisions = records.len();
    let indexes = ["README.md", "INDEX.md"].map(|name| format!("{FOLDER}{name}"));
    let indexes: Vec<_> = indexes.iter().filter(|i| documents.contains(*i)).collect();
    let mut listed = String::new();
    for index in &indexes {
        listed += &read(root, index)?;
    }
    for (stem, record) in &records {
        let file = record.file;
        match &record.status {
            None => report.find(file, 1, STATUS, "the record has no status".into()),
            Some((line, status)) if !KNOWN.contains(&status.as_str()) => {
                let known = KNOWN.join(", ");
                let message = format!("`{status}` is none of {known}");
                report.find(file, *line, STATUS, message);
            }
            Some((line, status)) if status == "accepted" && !record.replaced_by.is_empty() => {
                let message = "the record is accepted and names a record that replaces it";
                report.find(file, *line, STATUS, message.into());
            }
            Some(_) => {}
        }
        let sides = [
            (&record.replaces, "supersedes", "superseded_by"),
            (&record.replaced_by, "superseded_by", "supersedes"),
        ];
        for (entries, key, back) in sides {
            for (line, written) in entries {
                let others = records.iter().filter(|(stem, _)| means(written, stem));
                let mut exists = archived.iter().any(|stem| means(written, stem));
                for (_, other) in others {
                    exists = true;
                    let answers = match back {
                        "supersedes" => &other.replaces,
                        _ => &other.replaced_by,
                    };
                    if !answers.iter().any(|(_, name)| means(name, stem)) {
                        let message = format!(
                            "{key} names `{}`, which has no {back} for this record",
                            other.file
                        );
                        report.find(file, *line, LINK, message);
                    }
                }
                if !exists {
                    let message = format!("{key} names `{written}`, and there is no such record");
                    report.find(file, *line, LINK, message);
                }
            }
        }
        if let Some(index) = indexes.first()
            && !listed.contains(&format!("{stem}.md"))
        {
            let message = format!("`{index}` does not name this record");
            report.find(file, 1, "decision index", message);
        }
    }
    let known: Vec<_> = records.keys().copied().chain(archived).collect();
    for (file, line, number) in without_record(&known, &report.instructions) {
        let message = format!("`ADR-{number}` has no record in this project");
        report.warn(&file, line, "decision number", message);
    }
    Ok(())
}

/// The decision numbers in the instructions that no record has, each once per file. A project
/// without records takes its decisions from elsewhere.
fn without_record(known: &[&str], instructions: &[(String, String)]) -> Vec<(String, usize, u32)> {
    let number = |text: &str| -> Option<u32> {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        text[..digits].parse().ok()
    };
    let known: BTreeSet<_> = known.iter().filter_map(|stem| number(&stem[4..])).collect();
    let mut found = Vec::new();
    if known.is_empty() {
        return found;
    }
    for (file, text) in instructions {
        let mut seen = BTreeSet::new();
        for (index, line) in text.lines().enumerate() {
            for (at, _) in line.match_indices("ADR-") {
                let alone = !line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '-');
                if let Some(number) = number(&line[at + 4..]).filter(|_| alone)
                    && !known.contains(&number)
                    && seen.insert(number)
                {
                    found.push((file.clone(), index + 1, number));
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{means, record, values};

    #[test]
    fn the_front_matter_gives_one_value_or_a_list_with_the_lines() {
        let front = [
            (2, "supersedes: [adr-1, \"adr-2\"] # both"),
            (3, "superseded_by:"),
            (4, "  - adr-4"),
            (5, "  - adr-5.md"),
            (6, "status: null"),
        ];
        let found = |key| {
            let list = values(&front, key).into_iter();
            list.map(|(line, name)| format!("{line} {name}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(found("supersedes"), ["2 adr-1", "2 adr-2"]);
        assert_eq!(found("superseded_by"), ["4 adr-4", "5 adr-5.md"]);
        assert!(found("status").is_empty());
        // Only the text between the two marks at the top counts.
        assert!(record("a.md", "status: accepted\n").status.is_none());
        let text = "---\nid: 1\n---\nstatus: accepted\n";
        assert!(record("a.md", text).status.is_none());
    }

    #[test]
    fn a_short_name_means_a_record_only_up_to_a_hyphen() {
        for (written, wanted) in [
            ("adr-7", true),
            ("adr-7-first.md", true),
            ("docs/decisions/adr-7-first.md", true),
            ("adr-7-fir", false),
            ("adr-70", false),
            ("ADR-7", false),
        ] {
            assert_eq!(means(written, "adr-7-first"), wanted, "{written}");
        }
        assert!(!means("adr-7", "adr-70-later"));
    }
}
