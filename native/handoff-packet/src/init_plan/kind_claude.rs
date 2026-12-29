//! A kind's plugin switches in the Claude project settings: `enabledPlugins` entries inserted
//! only where their key is absent, into the bytes the conversion leaves, without re-serializing.
use super::{KindFile, KindPlan};
use crate::digest::sha256;
use crate::init_plan::convert::read_file;
use crate::init_plan::{Conversion, ConversionOperation, Refusal};
use crate::repo_kind::RepoKind;
use serde_json::{Map, Value, value::RawValue};
use std::path::Path;
use std::sync::OnceLock;

const SETTINGS: &str = ".claude/settings.json";
const MEMBER: &str = "enabledPlugins";
// The renderer rewrites the whole settings file, so a switch written there would be lost.
const RENDERER: &str = "scripts/render-hook-configs.py";
const MARKETPLACE: &str = include_str!("../../../../.claude-plugin/marketplace.json");

/// One switch per shipped plugin; `label` names its key in a `kind-skipped` line.
pub(super) struct Switch {
    pub(super) plugin: String,
    pub(super) key: String,
    label: String,
}

pub(super) fn switches() -> &'static [Switch] {
    static SWITCHES: OnceLock<Vec<Switch>> = OnceLock::new();
    SWITCHES.get_or_init(|| {
        let shipped: Value = serde_json::from_str(MARKETPLACE).unwrap_or_default();
        let marketplace = shipped["name"].as_str().unwrap_or_default();
        let plugins = shipped["plugins"].as_array().into_iter().flatten();
        plugins
            .filter_map(|plugin| plugin["name"].as_str())
            .map(|plugin| {
                let key = format!("{plugin}@{marketplace}");
                Switch {
                    plugin: plugin.to_owned(),
                    label: format!("{SETTINGS} {MEMBER}.{key}"),
                    key,
                }
            })
            .collect()
    })
}

/// Plans the kind's switches as a write added to `writes`, which go before the declaration. A
/// rendered file the conversion deletes is replaced there; a document the conversion edits gets
/// the switches there and keeps the conversion's edit, chained on that write, in its place.
/// `record_only` (the repository already holds a declaration) writes nothing and lists a
/// settings file that stays as skipped.
pub(super) fn plan_switches(
    target: &Path,
    kind: &RepoKind,
    record_only: bool,
    plan: &mut KindPlan,
    writes: &mut Vec<ConversionOperation>,
    conversion: &mut Conversion,
) {
    let path = Path::new(SETTINGS);
    let pending = (conversion.operations.iter()).position(|operation| operation.path == SETTINGS);
    if record_only {
        // A file the conversion deletes is not kept.
        let kept = match pending.map(|index| conversion.operations[index].op) {
            Some(op) => op != "delete",
            None => !matches!(read_file(target, path), Ok(None)),
        };
        if kept {
            plan.skipped.push(SETTINGS);
        }
        return;
    }
    if conversion.state == "refused" {
        return;
    }
    // The bytes the switches go into: none for a rendered file the conversion deletes.
    let (base, preimage) = match pending.map(|index| &conversion.operations[index]) {
        Some(operation) if operation.op == "delete" => (None, operation.sha256.clone()),
        Some(operation) => (operation.bytes.clone(), None),
        None => match read_file(target, path) {
            Ok(bytes) => {
                let digest = bytes.as_deref().map(sha256);
                (bytes, digest)
            }
            Err(refusal) => return refuse(conversion, refusal),
        },
    };
    // A document that is no JSON object, or whose member is no object, takes no switch.
    let parsed = (base.as_deref())
        .map_or(Some("{}\n"), |bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| Some((text, serde_json::from_str::<Map<String, Value>>(text).ok()?)))
        .filter(|(_, root)| root.get(MEMBER).is_none_or(Value::is_object));
    let Some((text, root)) = parsed else {
        return refuse(conversion, Refusal::at_settings("kind-settings-unreadable"));
    };
    let existing = root.get(MEMBER).and_then(Value::as_object);
    let mut members = Vec::new();
    for switch in switches() {
        if existing.is_some_and(|entries| entries.contains_key(&switch.key)) {
            plan.skipped.push(&switch.label);
        } else {
            members.push((
                switch.key.as_str(),
                Value::from(kind.plugins.contains(&switch.plugin)),
            ));
        }
    }
    if members.is_empty() {
        return;
    }
    // The renderer counts only when it still exists after the plan.
    let renderer_deleted = (conversion.operations.iter())
        .any(|operation| (operation.op, operation.path) == ("delete", RENDERER));
    if target.join(RENDERER).symlink_metadata().is_ok() && !renderer_deleted {
        return refuse(conversion, Refusal::at_settings("kind-settings-rendered"));
    }
    let Some(edited) = add_switches(text, &members) else {
        return refuse(conversion, Refusal::at_settings("kind-settings-unreadable"));
    };
    let summary: Vec<_> = members
        .iter()
        .map(|(key, on)| format!("{key}={on}"))
        .collect();
    plan.defaults.push(KindFile {
        path: SETTINGS,
        detail: format!("{MEMBER} {}", summary.join(",")),
    });
    match pending.map(|index| (index, conversion.operations[index].op)) {
        // The conversion's own edit (a registration removal) keeps its place after the
        // declaration and is chained on a first write that only adds the switches: every prefix
        // keeps the local registrations or holds the declaration, and both hold the switches.
        Some((index, "write")) => {
            let disk = match read_file(target, path) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    return refuse(conversion, Refusal::at_settings("kind-settings-unreadable"));
                }
                Err(refusal) => return refuse(conversion, refusal),
            };
            let first = std::str::from_utf8(&disk)
                .ok()
                .and_then(|text| add_switches(text, &members));
            let Some(first) = first else {
                return refuse(conversion, Refusal::at_settings("kind-settings-unreadable"));
            };
            let own = &mut conversion.operations[index];
            // The editor deletes only inside the `hooks` value and the switches go outside it,
            // so these bytes equal the conversion's edit of the first write's bytes.
            let chained = super::write(SETTINGS, edited.into_bytes());
            let mut write = super::write(SETTINGS, first.into_bytes());
            write.preimage = own.preimage.take();
            own.bytes = chained.bytes;
            own.sha256 = chained.sha256;
            own.preimage = write.sha256.clone();
            writes.push(write);
        }
        // A rendered file the conversion deletes is replaced, ahead of the declaration, by one
        // holding only the switches; the write takes the delete's digest as its pre-image.
        Some((index, _)) => {
            conversion.operations.remove(index);
            let mut write = super::write(SETTINGS, edited.into_bytes());
            write.preimage = preimage;
            writes.push(write);
        }
        None => {
            // Apply creates no parent folder.
            if target.join(".claude").symlink_metadata().is_err() {
                writes.push(ConversionOperation {
                    op: "mkdir",
                    path: ".claude",
                    sha256: None,
                    bytes: None,
                    preimage: None,
                });
            }
            let mut write = super::write(SETTINGS, edited.into_bytes());
            write.preimage = preimage;
            writes.push(write);
        }
    }
    // The folder keeps a file.
    (conversion.operations)
        .retain(|operation| (operation.op, operation.path) != ("prune", ".claude"));
}

/// `text` with `members` inserted first into its `enabledPlugins` object (added first to the
/// document when absent). `None` unless the result parses to the old entries plus the new ones:
/// the text search takes the first member and the parser the last, so a duplicate key differs.
fn add_switches(text: &str, members: &[(&str, Value)]) -> Option<String> {
    let root = serde_json::from_str::<Map<String, Value>>(text).ok()?;
    let mut expected = match root.get(MEMBER) {
        None => Map::new(),
        Some(value) => value.as_object()?.clone(),
    };
    let open = skip(text, 0);
    let text = match root.get(MEMBER) {
        None => insert(text, open, &[(MEMBER, Value::Object(Map::new()))]),
        Some(_) => text.to_owned(),
    };
    let object =
        member(&text, open, MEMBER).filter(|&at| text.as_bytes().get(at) == Some(&b'{'))?;
    let edited = insert(&text, object, members);
    expected.extend(
        members
            .iter()
            .map(|(key, on)| ((*key).to_owned(), on.clone())),
    );
    let proven = serde_json::from_str::<Map<String, Value>>(&edited)
        .is_ok_and(|root| root.get(MEMBER) == Some(&Value::Object(expected)));
    proven.then_some(edited)
}

impl Refusal {
    fn at_settings(code: &'static str) -> Self {
        Self {
            code,
            path: Some(SETTINGS.into()),
            detail: None,
        }
    }
}

fn refuse(conversion: &mut Conversion, refusal: Refusal) {
    conversion.refusals.push(refusal);
    conversion.state = "refused";
    conversion.operations.clear();
}

fn skip(text: &str, at: usize) -> usize {
    at + text[at..]
        .bytes()
        .take_while(u8::is_ascii_whitespace)
        .count()
}

/// The end of the JSON value that starts at `at`.
fn value_end(text: &str, at: usize) -> Option<usize> {
    let mut stream = serde_json::Deserializer::from_str(&text[at..]).into_iter::<&RawValue>();
    stream.next()?.ok()?;
    Some(at + stream.byte_offset())
}

/// Where the value of the first member `key` of the object opening at `open` starts.
fn member(text: &str, open: usize, key: &str) -> Option<usize> {
    let mut at = skip(text, open + 1);
    while text.as_bytes().get(at) == Some(&b'"') {
        let end = value_end(text, at)?;
        let name: String = serde_json::from_str(&text[at..end]).ok()?;
        let value = skip(text, skip(text, end) + 1);
        if name == key {
            return Some(value);
        }
        at = skip(text, value_end(text, value)?);
        if text.as_bytes().get(at) == Some(&b',') {
            at = skip(text, at + 1);
        }
    }
    None
}

/// `text` with `members` inserted right after the brace at `open`, laid out like the object's
/// first member; an empty object gets one member per line, one indentation step deeper.
fn insert(text: &str, open: usize, members: &[(&str, Value)]) -> String {
    let first = skip(text, open + 1);
    let key_end = (text.as_bytes()[first] == b'"').then(|| value_end(text, first));
    let (inserted, rest) = if let Some(Some(end)) = key_end {
        let (lead, colon) = (
            &text[open + 1..first],
            &text[end..skip(text, skip(text, end) + 1)],
        );
        let inserted = members
            .iter()
            .map(|(key, value)| format!("{lead}{}{colon}{value},", Value::from(*key)));
        (inserted.collect::<String>(), open + 1)
    } else {
        let line = text[..open].rfind('\n').map_or(0, |at| at + 1);
        let width = text[line..]
            .bytes()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        let indent = &text[line..line + width];
        let unit = if indent.is_empty() { "  " } else { indent };
        let lines: Vec<_> = (members.iter())
            .map(|(key, value)| format!("\n{indent}{unit}{}: {value}", Value::from(*key)))
            .collect();
        // Only the blanks inside the empty braces are replaced.
        (format!("{}\n{indent}", lines.join(",")), first)
    };
    format!("{}{inserted}{}", &text[..=open], &text[rest..])
}

#[cfg(test)]
mod tests {
    use super::SETTINGS;
    use crate::digest::sha256;
    use crate::init_plan::{Conversion, apply_conversion};
    use std::fs;

    const DISK: &[u8] = b"{}\n";
    const FIRST: &[u8] = b"{\"a\": 1}\n";

    /// Two writes to the settings file; the second declares `preimage`.
    fn chained(preimage: Option<String>) -> Conversion {
        let mut first = super::super::write(SETTINGS, FIRST.to_vec());
        first.preimage = Some(sha256(DISK));
        let mut second = super::super::write(SETTINGS, b"{\"b\": 2}\n".to_vec());
        second.preimage = preimage;
        Conversion {
            state: "convertible",
            operations: vec![first, second],
            refusals: Vec::new(),
            notes: Vec::new(),
            renewal: None,
        }
    }

    #[test]
    fn chained_write_with_other_preimage_refused_before_any_write() {
        let tree = tempfile::tempdir().unwrap();
        let target = tree.path();
        fs::create_dir(target.join(".claude")).unwrap();
        fs::write(target.join(SETTINGS), DISK).unwrap();
        // None, the disk's digest and another document's digest: only the first write's digest
        // chains.
        for preimage in [None, Some(sha256(DISK)), Some(sha256(b"{\"a\": 2}\n"))] {
            let error = apply_conversion(target, &chained(preimage.clone())).unwrap_err();
            assert_eq!((error.applied, error.operation), (0, None), "{preimage:?}");
            assert_eq!(
                error.cause.to_string(),
                ".claude/settings.json: write pre-image changed",
                "{preimage:?}"
            );
            assert_eq!(fs::read(target.join(SETTINGS)).unwrap(), DISK);
        }
        // Control: chained on the first write's digest, both writes apply (this synthetic tree
        // then fails only the final converted check).
        let error = apply_conversion(target, &chained(Some(sha256(FIRST)))).unwrap_err();
        assert_eq!((error.applied, error.operation), (2, None), "{error:?}");
        assert_eq!(fs::read(target.join(SETTINGS)).unwrap(), b"{\"b\": 2}\n");
    }
}
