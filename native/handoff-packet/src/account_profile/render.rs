//! Placeholders and host sections: from the text of a profile to the text of one computer.
use super::{Checked, Refusal, document::Node};
use std::collections::{BTreeMap, BTreeSet};

/// Every value that a placeholder can have on this computer.
pub(super) type Values = BTreeMap<String, String>;

pub(super) fn is_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// The text in pieces: `Err` holds the name of a placeholder, `Ok` everything else.
fn pieces(text: &str) -> Vec<Result<&str, &str>> {
    let (mut pieces, mut from, mut at) = (Vec::new(), 0, 0);
    while let Some(open) = text[at..].find("{{").map(|open| at + open) {
        let name = text[open + 2..]
            .split_once("}}")
            .map(|(name, _)| name)
            .filter(|name| is_name(name));
        let Some(name) = name else {
            at = open + 1;
            continue;
        };
        pieces.push(Ok(&text[from..open]));
        pieces.push(Err(name));
        from = open + name.len() + 4;
        at = from;
    }
    pieces.push(Ok(&text[from..]));
    pieces
}

pub(super) fn names(text: &str) -> BTreeSet<String> {
    pieces(text)
        .into_iter()
        .filter_map(|piece| piece.err().map(str::to_owned))
        .collect()
}

/// The names in every string of a document. A key takes no placeholder.
pub(super) fn node_names(file: &str, node: &Node, found: &mut BTreeSet<String>) -> Checked<()> {
    match node {
        Node::Text(text) => found.extend(names(text)),
        Node::List(entries) => {
            for entry in entries {
                node_names(file, entry, found)?;
            }
        }
        Node::Map(members) => {
            for (key, value) in members {
                if let Some(name) = names(key).first() {
                    return Err(Refusal::new(format!(
                        "{file}: the placeholder {name} stands in the name of a key; only values take one"
                    )));
                }
                node_names(file, value, found)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A text that carries no value of its own: placeholders of a profile, or a reference such as
/// `${NAME}` that the client reads from its environment, with an optional `Bearer` before it.
pub(super) fn is_placeholder_only(text: &str) -> bool {
    let rest: String = pieces(text).into_iter().filter_map(Result::ok).collect();
    let rest = rest.trim();
    let rest = rest.strip_prefix("Bearer").unwrap_or(rest).trim();
    let variable = rest
        .strip_prefix("${")
        .and_then(|name| name.strip_suffix('}'));
    rest.is_empty()
        || variable.is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
}

pub(super) fn expand(file: &str, text: &str, values: &Values) -> Checked<String> {
    pieces(text)
        .into_iter()
        .map(|piece| match piece {
            Ok(text) => Ok(text),
            Err(name) => values.get(name).map(String::as_str).ok_or_else(|| {
                Refusal::new(format!(
                    "{file}: the placeholder {name} has no value; pass --value {name}=<text> or add it to profile.toml"
                ))
            }),
        })
        .collect()
}

pub(super) fn expand_node(file: &str, node: &mut Node, values: &Values) -> Checked<()> {
    match node {
        Node::Text(text) => *text = expand(file, text, values)?,
        Node::List(entries) => {
            for entry in entries {
                expand_node(file, entry, values)?;
            }
        }
        Node::Map(members) => {
            for (_, value) in members {
                expand_node(file, value, values)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The level of a Markdown heading line, `None` for every other line.
pub(super) fn heading_level(line: &str) -> Option<usize> {
    let level = line.bytes().take_while(|byte| *byte == b'#').count();
    ((1..=6).contains(&level) && line[level..].starts_with([' ', '\t'])).then_some(level)
}

/// The headings of a text with LF, each with its line and level. A fenced block holds none.
fn headings(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut fence: Option<(char, usize)> = None;
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let start = line.trim_start();
        let mark = start
            .chars()
            .next()
            .filter(|mark| matches!(mark, '`' | '~'));
        let width = mark.map_or(0, |mark| {
            start.chars().take_while(|next| *next == mark).count()
        });
        match (fence, mark) {
            (None, Some(mark)) if width >= 3 => fence = Some((mark, width)),
            (Some((open, wide)), Some(mark))
                if mark == open && width >= wide && start[width..].trim().is_empty() =>
            {
                fence = None;
            }
            (None, _) => {
                if let Some(level) = heading_level(line) {
                    found.push((index, level));
                }
            }
            _ => {}
        }
    }
    found
}

/// Leaves out each section of `sections`: from its heading to the next one of the same or a higher
/// level. Each heading must stand in the text exactly once, so that a typing error is seen.
pub(super) fn without_sections(file: &str, text: &str, sections: &[&str]) -> Checked<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let bare: Vec<&str> = lines.iter().map(|line| line.trim_end()).collect();
    let headings = headings(&bare);
    let mut keep = vec![true; lines.len()];
    for section in sections {
        let mut places = headings
            .iter()
            .enumerate()
            .filter(|(_, (line, _))| bare[*line] == *section);
        let (Some((index, (start, level))), None) = (places.next(), places.next()) else {
            return Err(Refusal::new(format!(
                "{file}: the section {} of host_sections must stand there exactly once",
                section.escape_debug()
            )));
        };
        let end = headings[index + 1..]
            .iter()
            .find(|(_, next)| next <= level)
            .map_or(lines.len(), |(line, _)| *line);
        keep[*start..end].fill(false);
    }
    let kept = lines.iter().zip(&keep).filter(|(_, keep)| **keep);
    let text: String = kept.map(|(line, _)| *line).collect();
    // A section at the end leaves the blank line that stood before it.
    if keep.last() == Some(&false) {
        return Ok(format!("{}\n", text.trim_end()));
    }
    Ok(text)
}
