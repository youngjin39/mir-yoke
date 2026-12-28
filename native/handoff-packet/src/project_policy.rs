//! Decode one family of a project policy without accessing the filesystem.

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{Map, Value, value::RawValue};
use std::{collections::BTreeMap, fmt, path::Path};

#[derive(Debug, PartialEq)]
pub enum Family<T> {
    Absent,
    Valid(T),
    Invalid(&'static str),
}

type Fields<'a> = BTreeMap<String, &'a RawValue>;

struct Object<'a> {
    fields: Fields<'a>,
    duplicate: bool,
}

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = Object<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = BTreeMap::new();
                let mut duplicate = false;
                while let Some((key, value)) = map.next_entry()? {
                    if fields.insert(key, value).is_some() {
                        duplicate = true;
                    }
                }
                Ok(Object { fields, duplicate })
            }
        }
        deserializer.deserialize_map(ObjectVisitor)
    }
}

fn object(bytes: &[u8]) -> Result<Fields<'_>, &'static str> {
    if !crate::plugin_declaration::starts_with_object(bytes) || std::str::from_utf8(bytes).is_err()
    {
        return Err("invalid JSON object");
    }
    let Object { fields, duplicate } =
        serde_json::from_slice(bytes).map_err(|_| "invalid JSON object")?;
    if duplicate {
        return Err("duplicate key");
    }
    Ok(fields)
}

fn check_nested_keys(raw: &RawValue) -> Result<(), &'static str> {
    let text = raw.get();
    match text.as_bytes().first() {
        Some(b'{') => {
            for child in object(text.as_bytes())?.into_values() {
                check_nested_keys(child)?;
            }
        }
        Some(b'[') => {
            let items: Vec<&RawValue> =
                serde_json::from_str(text).map_err(|_| "invalid JSON array")?;
            for child in items {
                check_nested_keys(child)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validate the envelope, then decode only the requested family's closed object.
/// The caller supplies that family's value rules through decode.
pub fn read_family<T>(
    bytes: Option<&[u8]>,
    family: &str,
    known_keys: &[&str],
    decode: impl FnOnce(Map<String, Value>) -> Result<T, &'static str>,
) -> Family<T> {
    fn select<'a>(bytes: &'a [u8], family: &str) -> Result<Option<&'a RawValue>, &'static str> {
        let mut fields = object(bytes)?;
        if fields.remove("schema_version").map(RawValue::get) != Some("1") {
            return Err("schema_version must be integer 1");
        }
        if fields.values().any(|raw| !raw.get().starts_with('{')) {
            return Err("family values must be objects");
        }
        Ok(fields.remove(family))
    }

    let Some(bytes) = bytes else {
        return Family::Absent;
    };
    let raw = match select(bytes, family) {
        Ok(Some(raw)) => raw,
        Ok(None) => return Family::Absent,
        Err(reason) => return Family::Invalid(reason),
    };
    // Decode first to apply serde_json's depth limit before checking nested keys.
    let Ok(fields) = serde_json::from_str::<Map<String, Value>>(raw.get()) else {
        return Family::Invalid("invalid family object");
    };
    if let Err(reason) = check_nested_keys(raw) {
        return Family::Invalid(reason);
    }
    // An older binary must decline rather than undo a restriction it does not know.
    if fields.keys().any(|key| !known_keys.contains(&key.as_str())) {
        return Family::Invalid("unknown key");
    }
    match decode(fields) {
        Ok(value) => Family::Valid(value),
        Err(reason) => Family::Invalid(reason),
    }
}

/// Why the recovery file of `pre_compact` may not lie here. The plan refuses it, and the job
/// when it writes. The case of the letters does not count, as on most volumes of a Mac.
pub fn recovery_conflict(path: &str) -> Option<&'static str> {
    let folded = path.to_ascii_lowercase();
    let requested = Path::new(&folded);
    let log = Path::new(crate::invocation_log::LOG);
    if requested.starts_with(log) || log.starts_with(requested) {
        return Some("recovery_file conflicts with the invocation log");
    }
    (folded.split('/').any(|part| part == ".git") || folded.starts_with(".mir/memory.db"))
        .then_some("recovery_file is in the repository or on the memory")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stop(bytes: Option<&[u8]>) -> Family<Map<String, Value>> {
        read_family(bytes, "stop_audit", &["review"], Ok)
    }

    #[test]
    fn absent_file_and_absent_family_are_distinct_from_an_empty_family() {
        assert_eq!(stop(None), Family::Absent);
        assert_eq!(
            stop(Some(br#"{"schema_version":1,"future":{"x":1,"x":2}}"#)),
            Family::Absent
        );
        assert_eq!(
            stop(Some(br#"{"schema_version":1,"stop_audit":{}}"#)),
            Family::Valid(Map::new())
        );
    }

    #[test]
    fn checks_the_whole_envelope_before_selecting_a_family() {
        for bytes in [
            r#"[]"#,
            r#"{}"#,
            r#"{"schema_version":"1"}"#,
            r#"{"schema_version":1e0}"#,
            r#"{"schema_version":2}"#,
            r#"{"schema_version":1,"future":[]}"#,
        ] {
            assert!(
                matches!(stop(Some(bytes.as_bytes())), Family::Invalid(_)),
                "{bytes}"
            );
        }
    }

    #[test]
    fn only_the_selected_family_is_closed_and_validated() {
        let policy =
            br#"{"schema_version":1,"stop_audit":{"review":"off"},"later":{"unknown":true}}"#;
        assert_eq!(
            stop(Some(policy)),
            Family::Valid(Map::from_iter([("review".into(), json!("off"))]))
        );
        assert_eq!(
            read_family(Some(policy), "later", &[], Ok),
            Family::Invalid("unknown key")
        );
        let invalid = read_family(Some(policy), "stop_audit", &["review"], |_| {
            Err::<(), _>("invalid review")
        });
        assert_eq!(invalid, Family::Invalid("invalid review"));
    }

    #[test]
    fn duplicate_keys_are_rejected_at_the_root_and_inside_the_selected_family() {
        for bytes in [
            r#"{"schema_version":1,"schema_\u0076ersion":1}"#,
            r#"{"schema_version":1,"stop_audit":{"review":0,"review":1}}"#,
            r#"{"schema_version":1,"stop_audit":{"review":[{"value":0,"value":1}]}}"#,
        ] {
            assert_eq!(
                stop(Some(bytes.as_bytes())),
                Family::Invalid("duplicate key")
            );
        }
    }
}
