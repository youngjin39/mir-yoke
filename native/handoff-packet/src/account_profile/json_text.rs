//! JSON as text: read with the place of every value, and changed only at the places of an edit.
//! Order, spacing and unknown keys of the rest stay, because the document is never written anew.
use super::document::{Edit, Node, Step, nested};
use serde::de::IgnoredAny;
use serde_json::Value;
use std::{collections::HashSet, ops::Range};

const DEPTH: usize = 64;
const UNIT: &str = "  ";

struct Span {
    range: Range<usize>,
    kind: Kind,
}

enum Kind {
    Scalar,
    List(Vec<Span>),
    /// The key, the start of the key, and the value.
    Map(Vec<(String, usize, Span)>),
}

/// The document, or why it is none. The reason holds no text of the document.
pub(super) fn parse(text: &str) -> Result<Node, String> {
    let root = scan(text)?;
    if !matches!(root.kind, Kind::Map(_)) {
        return Err("the JSON document is no object".to_owned());
    }
    node(text, &root).ok_or_else(|| "not valid JSON".to_owned())
}

pub(super) fn change(text: &str, edit: &Edit) -> Option<String> {
    let root = scan(text).ok()?;
    match edit {
        Edit::Set(path, value) => put(text, &root, path, value),
        Edit::Append(path, values) => match find(&root, path) {
            Some(place) if matches!(place.kind, Kind::List(_)) => {
                let items = values.iter().map(|value| (None, value.clone())).collect();
                Some(insert(text, place, items))
            }
            _ => put(text, &root, path, &Node::List(values.clone())),
        },
        Edit::Remove(path) => {
            let (last, parents) = path.split_last()?;
            cut(text, find(&root, parents)?, last)
        }
    }
}

fn scan(text: &str) -> Result<Span, String> {
    // serde_json decides what JSON is; the scanner below only finds places in a valid document.
    serde_json::from_str::<IgnoredAny>(text)
        .map_err(|error| format!("not valid JSON (line {})", error.line()))?;
    let mut scanner = Scanner { text, at: 0 };
    scanner.value(0).map_err(str::to_owned)
}

struct Scanner<'a> {
    text: &'a str,
    at: usize,
}

impl Scanner<'_> {
    fn peek(&mut self) -> Option<u8> {
        let rest = self.text.as_bytes().get(self.at..)?;
        self.at += rest
            .iter()
            .take_while(|byte| byte.is_ascii_whitespace())
            .count();
        self.text.as_bytes().get(self.at).copied()
    }

    fn value(&mut self, depth: usize) -> Result<Span, &'static str> {
        const INVALID: &str = "not valid JSON";
        if depth > DEPTH {
            return Err("the JSON document is nested too deeply");
        }
        let first = self.peek().ok_or(INVALID)?;
        let start = self.at;
        let kind = match first {
            b'{' => {
                self.at += 1;
                let (mut members, mut seen) = (Vec::new(), HashSet::new());
                loop {
                    match self.peek().ok_or(INVALID)? {
                        b'}' => break,
                        b',' => self.at += 1,
                        _ => {
                            let key_start = self.at;
                            let key = self.string().ok_or(INVALID)?;
                            if !seen.insert(key.clone()) {
                                return Err("the JSON document repeats a key");
                            }
                            self.peek();
                            self.at += 1;
                            members.push((key, key_start, self.value(depth + 1)?));
                        }
                    }
                }
                self.at += 1;
                Kind::Map(members)
            }
            b'[' => {
                self.at += 1;
                let mut entries = Vec::new();
                loop {
                    match self.peek().ok_or(INVALID)? {
                        b']' => break,
                        b',' => self.at += 1,
                        _ => entries.push(self.value(depth + 1)?),
                    }
                }
                self.at += 1;
                Kind::List(entries)
            }
            b'"' => {
                self.string().ok_or(INVALID)?;
                Kind::Scalar
            }
            _ => {
                self.at += self.text.as_bytes()[self.at..]
                    .iter()
                    .take_while(|byte| {
                        !byte.is_ascii_whitespace() && !matches!(byte, b',' | b']' | b'}')
                    })
                    .count();
                Kind::Scalar
            }
        };
        Ok(Span {
            range: start..self.at,
            kind,
        })
    }

    fn string(&mut self) -> Option<String> {
        let start = self.at;
        let bytes = self.text.as_bytes();
        let mut end = start + 1;
        while *bytes.get(end)? != b'"' {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        self.at = end + 1;
        serde_json::from_str(self.text.get(start..self.at)?).ok()
    }
}

fn node(text: &str, span: &Span) -> Option<Node> {
    Some(match &span.kind {
        Kind::Map(members) => Node::Map(
            members
                .iter()
                .map(|(key, _, value)| Some((key.clone(), node(text, value)?)))
                .collect::<Option<_>>()?,
        ),
        Kind::List(entries) => Node::List(
            entries
                .iter()
                .map(|entry| node(text, entry))
                .collect::<Option<_>>()?,
        ),
        Kind::Scalar => match serde_json::from_str(text.get(span.range.clone())?).ok()? {
            Value::Null => Node::Null,
            Value::Bool(value) => Node::Bool(value),
            Value::String(value) => Node::Text(value),
            Value::Number(number) => match (number.as_i64(), number.as_u64()) {
                (Some(value), _) => Node::Integer(value.into()),
                (_, Some(value)) => Node::Integer(value.into()),
                _ => Node::Float(number.as_f64()?),
            },
            Value::Array(_) | Value::Object(_) => return None,
        },
    })
}

fn step<'a>(span: &'a Span, step: &Step) -> Option<&'a Span> {
    match (step, &span.kind) {
        (Step::Key(key), Kind::Map(members)) => members
            .iter()
            .find(|(name, ..)| name == key)
            .map(|(.., value)| value),
        (Step::Index(index), Kind::List(entries)) => entries.get(*index),
        _ => None,
    }
}

fn find<'a>(root: &'a Span, path: &[Step]) -> Option<&'a Span> {
    path.iter().try_fold(root, step)
}

fn put(text: &str, root: &Span, path: &[Step], value: &Node) -> Option<String> {
    let mut at = root;
    for (index, next) in path.iter().enumerate() {
        if let Some(below) = step(at, next) {
            at = below;
            continue;
        }
        // The first step that is not there. In a map it becomes a new member; anything else at this
        // place gives way to a map.
        let Step::Key(key) = next else { return None };
        if matches!(at.kind, Kind::Map(_)) {
            let inner = nested(&path[index + 1..], value.clone())?;
            return Some(insert(text, at, vec![(Some(key.clone()), inner)]));
        }
        return Some(replace(text, at, &nested(&path[index..], value.clone())?));
    }
    Some(replace(text, at, value))
}

fn replace(text: &str, span: &Span, value: &Node) -> String {
    let layout = Layout::of(text);
    let new = layout.render(value, indent(text, span.range.start), layout.flat);
    splice(text, span.range.clone(), &new)
}

/// Takes one member or entry out, with its comma and the blanks that led to it or to the next one.
fn cut(text: &str, container: &Span, last: &Step) -> Option<String> {
    let (index, places): (_, Vec<(usize, usize)>) = match (last, &container.kind) {
        (Step::Key(key), Kind::Map(members)) => (
            members.iter().position(|(name, ..)| name == key)?,
            (members.iter())
                .map(|(_, start, value)| (*start, value.range.end))
                .collect(),
        ),
        (Step::Index(index), Kind::List(entries)) => (
            *index,
            (entries.iter())
                .map(|entry| (entry.range.start, entry.range.end))
                .collect(),
        ),
        _ => return None,
    };
    let (start, end) = *places.get(index)?;
    let range = if let Some((next, _)) = places.get(index + 1) {
        start..*next
    } else if let Some((_, before)) = index.checked_sub(1).and_then(|index| places.get(index)) {
        *before..end
    } else {
        container.range.start + 1..container.range.end - 1
    };
    Some(splice(text, range, ""))
}

/// Adds members or entries behind the last one, laid out like the first one.
fn insert(text: &str, container: &Span, items: Vec<(Option<String>, Node)>) -> String {
    let layout = Layout::of(text);
    let open = container.range.start;
    let ends = match &container.kind {
        Kind::Map(members) => members
            .first()
            .zip(members.last())
            .map(|(first, last)| (first.1, last.2.range.end)),
        Kind::List(entries) => entries
            .first()
            .zip(entries.last())
            .map(|(first, last)| (first.range.start, last.range.end)),
        Kind::Scalar => None,
    };
    let item = |(key, value): &(Option<String>, Node), indent: &str, flat: bool| {
        let value = layout.render(value, indent, flat);
        match key {
            Some(key) => format!("{}: {value}", Value::from(key.as_str())),
            None => value,
        }
    };
    if let Some((first, last)) = ends {
        let lead = &text[open + 1..first];
        let new: String = match lead.rfind('\n') {
            Some(line) => {
                let indent = &lead[line + 1..];
                let line = format!(",{}{indent}", layout.line);
                (items.iter())
                    .map(|new| format!("{line}{}", item(new, indent, false)))
                    .collect()
            }
            None => (items.iter())
                .map(|new| format!(", {}", item(new, "", true)))
                .collect(),
        };
        return splice(text, last..last, &new);
    }
    let close = container.range.end - 1;
    let new = if layout.flat {
        let new: Vec<_> = items.iter().map(|new| item(new, "", true)).collect();
        new.join(", ")
    } else {
        let outer = indent(text, open);
        let inner = format!("{outer}{}", layout.unit);
        let new: Vec<_> = (items.iter())
            .map(|new| format!("{}{inner}{}", layout.line, item(new, &inner, false)))
            .collect();
        format!("{}{}{outer}", new.join(","), layout.line)
    };
    splice(text, open + 1..close, &new)
}

fn splice(text: &str, range: Range<usize>, new: &str) -> String {
    format!("{}{new}{}", &text[..range.start], &text[range.end..])
}

/// The blanks at the start of the line that holds `at`.
fn indent(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |line| line + 1)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// How a document is laid out: its line end, one step of indentation, or all on one line.
struct Layout<'a> {
    line: &'static str,
    unit: &'a str,
    flat: bool,
}

impl<'a> Layout<'a> {
    fn of(text: &'a str) -> Self {
        let unit = text
            .lines()
            .map(|line| &line[..line.len() - line.trim_start_matches([' ', '\t']).len()])
            .find(|blank| !blank.is_empty());
        Self {
            line: if text.contains("\r\n") { "\r\n" } else { "\n" },
            unit: unit.unwrap_or(UNIT),
            // An empty document says nothing about its layout and gets lines.
            flat: !text.trim_end().contains('\n') && text.trim().len() > 2,
        }
    }

    fn render(&self, value: &Node, indent: &str, flat: bool) -> String {
        let inner = format!("{indent}{}", self.unit);
        let (open, close, items): (_, _, Vec<String>) = match value {
            Node::List(entries) if !entries.is_empty() => {
                let items = entries.iter().map(|entry| self.render(entry, &inner, flat));
                ('[', ']', items.collect())
            }
            Node::Map(members) if !members.is_empty() => {
                let items = members.iter().map(|(key, value)| {
                    let value = self.render(value, &inner, flat);
                    format!("{}: {value}", Value::from(key.as_str()))
                });
                ('{', '}', items.collect())
            }
            Node::List(_) => return "[]".to_owned(),
            Node::Map(_) => return "{}".to_owned(),
            Node::Null => return "null".to_owned(),
            Node::Bool(value) => return value.to_string(),
            Node::Integer(value) => return value.to_string(),
            Node::Float(value) => return Value::from(*value).to_string(),
            Node::Text(text) | Node::Date(text) => return Value::from(text.as_str()).to_string(),
        };
        if flat {
            return format!("{open}{}{close}", items.join(", "));
        }
        let line = self.line;
        let lines: Vec<_> = items
            .iter()
            .map(|item| format!("{line}{inner}{item}"))
            .collect();
        format!("{open}{}{line}{indent}{close}", lines.join(","))
    }
}
