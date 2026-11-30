// The planner will call this private module when it gains a Kit rewrite operation.
#![allow(dead_code, reason = "the planner integration is a separate slice")]

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::collections::HashSet;
use std::fmt;

const MAX_RECORD_BYTES: usize = 1_048_576;
const LIFECYCLE_SOURCES: &[&str] = &[
    "harness/project-hooks.json",
    "scripts/render-hook-configs.py",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
];
const GENERATED_HOOKS: &[&str] = &[".claude/settings.json", ".codex/hooks.json"];
// The parity command appends --check to the render command.
const HOOK_RENDER: &[&str] = HOOK_PARITY.split_at(HOOK_PARITY.len() - 1).0;
const HOOK_PARITY: &[&str] = &[
    "scripts/mir.sh",
    "run-python",
    "--project-root",
    ".",
    "--",
    "scripts/render-hook-configs.py",
    "--check",
];
const CENTRAL_DELIVERY: &str = "\"plugin\"";
const CENTRAL_LIFECYCLE: &str = "[\n        \"harness/project-hooks.json\"\n      ]";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RecordRefusal {
    Size,
    Utf8,
    Json,
    DuplicateKey(&'static str),
    Format,
    Content(&'static str),
    AlreadyCentral,
    Version,
}

pub(crate) fn rewrite_to_central(bytes: &[u8]) -> Result<Vec<u8>, RecordRefusal> {
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(RecordRefusal::Size);
    }
    let source = std::str::from_utf8(bytes).map_err(|_| RecordRefusal::Utf8)?;
    let mut record = Object::parse(source, "record")?;
    // Reproduce the original wrapper bytes before editing any member.
    if record.emit_record()? != source {
        return Err(RecordRefusal::Format);
    }

    let version = record
        .raw("schema_version")
        .ok_or(RecordRefusal::Content("schema_version"))?;
    match serde_json::from_str::<i128>(version) {
        Ok(3) => {}
        Ok(4) => return Err(RecordRefusal::AlreadyCentral),
        Ok(_) => return Err(RecordRefusal::Version),
        Err(_) => {
            // RawValue preserves integer tokens even if they overflow i128.
            let digits = version.strip_prefix('-').unwrap_or(version);
            if digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(RecordRefusal::Version);
            }
            return Err(RecordRefusal::Content("schema_version"));
        }
    }

    let common = record.object_mut("common_harness")?;
    if common.raw("delivery").is_some() {
        return Err(RecordRefusal::Content("delivery"));
    }
    let paths = common.object_mut("paths")?;
    paths.require_list("lifecycle_sources", LIFECYCLE_SOURCES)?;
    paths.require_list("generated_hooks", GENERATED_HOOKS)?;
    *paths.field_mut("lifecycle_sources")? = Field::Source(CENTRAL_LIFECYCLE);
    paths.0.retain(|(key, _)| key != "generated_hooks");

    let commands = common.object_mut("commands")?;
    commands.require_list("hook_render", HOOK_RENDER)?;
    commands.require_list("hook_parity", HOOK_PARITY)?;
    commands
        .0
        .retain(|(key, _)| key != "hook_render" && key != "hook_parity");
    common
        .0
        .insert(0, ("delivery".into(), Field::Source(CENTRAL_DELIVERY)));
    *record.field_mut("schema_version")? = Field::Source("4");
    Ok(record.emit_record()?.into_bytes())
}

struct Object<'a>(Vec<(String, Field<'a>)>);

enum Field<'a> {
    Source(&'a str),
    Object(Object<'a>),
}

impl<'a> Object<'a> {
    fn parse(source: &'a str, scope: &'static str) -> Result<Self, RecordRefusal> {
        let mut object: Self = serde_json::from_str(source).map_err(|_| RecordRefusal::Json)?;
        let mut keys = HashSet::new();
        for (key, field) in &mut object.0 {
            if !keys.insert(key.as_str()) {
                return Err(RecordRefusal::DuplicateKey(scope));
            }
            let child = match (scope, key.as_str()) {
                ("record", "common_harness") => Some("common_harness"),
                ("common_harness", "paths") => Some("paths"),
                ("common_harness", "commands") => Some("commands"),
                _ => None,
            };
            if let (Some(child), Field::Source(text)) = (child, &*field)
                && text.starts_with('{')
            {
                *field = Field::Object(Self::parse(text, child)?);
            }
        }
        Ok(object)
    }

    fn raw(&self, member: &str) -> Option<&'a str> {
        self.0.iter().find_map(|(key, field)| match field {
            Field::Source(text) if key == member => Some(*text),
            _ => None,
        })
    }

    fn field_mut(&mut self, member: &'static str) -> Result<&mut Field<'a>, RecordRefusal> {
        self.0
            .iter_mut()
            .find(|(key, _)| key == member)
            .map(|(_, field)| field)
            .ok_or(RecordRefusal::Content(member))
    }

    fn object_mut(&mut self, member: &'static str) -> Result<&mut Self, RecordRefusal> {
        match self.field_mut(member)? {
            Field::Object(object) => Ok(object),
            Field::Source(_) => Err(RecordRefusal::Content(member)),
        }
    }

    fn require_list(&self, member: &'static str, expected: &[&str]) -> Result<(), RecordRefusal> {
        let items = self
            .raw(member)
            .and_then(|text| serde_json::from_str::<Vec<String>>(text).ok());
        match items.as_deref() {
            Some(items) if items == expected => Ok(()),
            _ => Err(RecordRefusal::Content(member)),
        }
    }

    fn emit_record(&self) -> Result<String, RecordRefusal> {
        let mut output = String::new();
        self.emit(&mut output, 0)?;
        output.push('\n');
        Ok(output)
    }

    fn emit(&self, output: &mut String, depth: usize) -> Result<(), RecordRefusal> {
        output.push('{');
        let indent = "  ".repeat(depth + 1);
        for (index, (key, field)) in self.0.iter().enumerate() {
            if index != 0 {
                output.push(',');
            }
            output.push('\n');
            output.push_str(&indent);
            output.push_str(&serde_json::to_string(key).map_err(|_| RecordRefusal::Json)?);
            output.push_str(": ");
            match field {
                Field::Source(text) => output.push_str(text),
                Field::Object(object) => object.emit(output, depth + 1)?,
            }
        }
        if !self.0.is_empty() {
            output.push('\n');
            output.push_str(&indent[2..]);
        }
        output.push('}');
        Ok(())
    }
}

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OrderedEntries;

        impl<'de> Visitor<'de> for OrderedEntries {
            type Value = Object<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut fields = Vec::new();
                while let Some((key, raw)) = map.next_entry::<String, &RawValue>()? {
                    fields.push((key, Field::Source(raw.get())));
                }
                Ok(Object(fields))
            }
        }

        deserializer.deserialize_map(OrderedEntries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const FORM3: &str = include_str!("../../tests/fixtures/kit-record/form3.json");
    const FORM4: &str = include_str!("../../tests/fixtures/kit-record/form4.json");
    const SCHEMA: &str =
        include_str!("../../../../recipes/project-agent-kit/project-agent-kit.schema.json");
    const COMMON_START: &str = "  \"common_harness\": ";
    const PATHS_START: &str = "    \"paths\": {\n";
    const COMMANDS_START: &str = "    \"commands\": {\n";
    const LIFECYCLE_START: &str = "      \"lifecycle_sources\": [\n";
    const GENERATED_MEMBER: &str = ",\n      \"generated_hooks\": [\n        \".claude/settings.json\",\n        \".codex/hooks.json\"\n      ]";
    const PARITY_MEMBER: &str = ",\n      \"hook_parity\": [\n        \"scripts/mir.sh\",\n        \"run-python\",\n        \"--project-root\",\n        \".\",\n        \"--\",\n        \"scripts/render-hook-configs.py\",\n        \"--check\"\n      ]";

    #[test]
    fn rewrites_form3_to_exact_form4() {
        assert_eq!(
            rewrite_to_central(FORM3.as_bytes()).unwrap(),
            FORM4.as_bytes()
        );
    }

    #[test]
    fn pins_owned_values_to_kit_schema() {
        let schema: Value = serde_json::from_str(SCHEMA).unwrap();
        let common = &schema["properties"]["common_harness"]["properties"];
        let form3 = &schema["then"]["properties"]["common_harness"]["properties"];
        let form4 = &schema["else"]["properties"]["common_harness"]["properties"];
        assert_eq!(
            form3["paths"]["properties"]["lifecycle_sources"]["const"],
            serde_json::json!(LIFECYCLE_SOURCES)
        );
        assert_eq!(
            common["paths"]["properties"]["generated_hooks"]["const"],
            serde_json::json!(GENERATED_HOOKS)
        );
        assert_eq!(
            common["commands"]["properties"]["hook_render"]["const"],
            serde_json::json!(HOOK_RENDER)
        );
        assert_eq!(
            common["commands"]["properties"]["hook_parity"]["const"],
            serde_json::json!(HOOK_PARITY)
        );
        assert_eq!(
            form4["paths"]["properties"]["lifecycle_sources"]["const"],
            serde_json::from_str::<Value>(CENTRAL_LIFECYCLE).unwrap()
        );
        assert_eq!(
            common["delivery"]["const"],
            serde_json::from_str::<Value>(CENTRAL_DELIVERY).unwrap()
        );
    }

    fn unowned_top_level_bytes(source: &str) -> [&[u8]; 3] {
        let version = source.find("  \"schema_version\": ").unwrap();
        let after_version = source.find(",\n  \"project_slug\": ").unwrap();
        let common = source.find(COMMON_START).unwrap();
        let after_common = source.find(",\n  \"foundation\": ").unwrap();
        let bytes = source.as_bytes();
        [
            &bytes[..version],
            &bytes[after_version..common],
            &bytes[after_common..],
        ]
    }

    #[test]
    fn preserves_opaque_intent_bytes() {
        let intent = "  \"intent\": {\n    \"raw\": \"caf\u{e9}\",\n    \"escape\": \"\\u00E9\",\n    \"number\": 1.0,\n    \"nested\": {\"empty\": {}},\n    \"array\": []";
        let start = FORM3.find("  \"intent\": ").unwrap();
        let end = FORM3.find("\n  },\n  \"provider\": ").unwrap();
        let source = format!("{}{intent}{}", &FORM3[..start], &FORM3[end..]);
        let output = String::from_utf8(rewrite_to_central(source.as_bytes()).unwrap()).unwrap();
        assert_eq!(
            unowned_top_level_bytes(&source),
            unowned_top_level_bytes(&output)
        );
        assert!(output.contains("\"schema_version\": 4"));
        assert!(output.contains("\"delivery\": \"plugin\""));
    }

    fn sorted_top_level(source: &str) -> String {
        let body = source
            .strip_prefix("{\n  \"")
            .unwrap()
            .strip_suffix("\n}\n")
            .unwrap();
        let mut entries: Vec<_> = body.split(",\n  \"").collect();
        entries.sort_unstable();
        format!("{{\n  \"{}\n}}\n", entries.join(",\n  \""))
    }

    #[test]
    fn keeps_sorted_top_level_order() {
        let source = sorted_top_level(FORM3);
        assert_ne!(source, FORM3);
        assert_eq!(
            rewrite_to_central(source.as_bytes()).unwrap(),
            sorted_top_level(FORM4).as_bytes()
        );
    }

    #[test]
    fn preserves_extra_members_at_each_depth() {
        fn with_extras(source: &str) -> String {
            source.replacen("  \"project_slug\": ", "  \"extra-top\": {\"n\": 1e+0, \"n\": 2},\n  \"project_slug\": ", 1)
                .replacen(PATHS_START, "    \"extra-common\": [ 1, 2 ],\n    \"paths\": {\n      \"extra-path\": -0,\n", 1)
                .replacen(COMMANDS_START, "    \"commands\": {\n      \"extra-command\": \"\\u0041\",\n", 1)
        }
        assert_eq!(
            rewrite_to_central(with_extras(FORM3).as_bytes()).unwrap(),
            with_extras(FORM4).as_bytes()
        );
    }

    fn omit_common_harness() -> String {
        let start = FORM3.find(COMMON_START).unwrap();
        let end = FORM3.find("  \"foundation\": ").unwrap();
        format!("{}{}", &FORM3[..start], &FORM3[end..])
    }

    macro_rules! refusal_cases {
        ($($test:ident: $input:expr => $refusal:expr,)*) => {
            $(
                #[test]
                fn $test() {
                    let input = $input;
                    let refusal = rewrite_to_central(input.as_bytes())
                        .expect_err("the converter returned rewritten bytes for a refused record");
                    assert_eq!(refusal, $refusal);
                }
            )*
        };
    }

    refusal_cases! {
        format_four_space_indent: FORM3.replace("  ", "    ") => RecordRefusal::Format,
        format_tab_indent: FORM3.replace("  ", "\t") => RecordRefusal::Format,
        format_missing_final_lf: FORM3.trim_end_matches('\n') => RecordRefusal::Format,
        format_crlf: FORM3.replace('\n', "\r\n") => RecordRefusal::Format,
        format_trailing_space_after_comma: FORM3.replacen(",\n", ", \n", 1) => RecordRefusal::Format,
        format_compact_object: r#"{"a":1}"# => RecordRefusal::Format,
        format_space_before_colon: FORM3.replacen(": ", " : ", 1) => RecordRefusal::Format,
        format_extra_final_line: format!("{FORM3}\n") => RecordRefusal::Format,
        content_float_version: FORM3.replacen(": 3,", ": 3.0,", 1) => RecordRefusal::Content("schema_version"),
        content_string_version: FORM3.replacen(": 3,", ": \"3\",", 1) => RecordRefusal::Content("schema_version"),
        content_six_lifecycle_sources: FORM3.replacen("        \"harness/project-hooks.json\",\n", "", 1)
            => RecordRefusal::Content("lifecycle_sources"),
        content_reordered_lifecycle_sources: FORM3.replacen(concat!("        \"harness/project-hooks.json\",\n", "        \"scripts/render-hook-configs.py\",\n"),
            concat!("        \"scripts/render-hook-configs.py\",\n", "        \"harness/project-hooks.json\",\n"), 1)
            => RecordRefusal::Content("lifecycle_sources"),
        content_eight_lifecycle_sources: FORM3.replacen(LIFECYCLE_START, &format!("{LIFECYCLE_START}        \"extra.sh\",\n"), 1)
            => RecordRefusal::Content("lifecycle_sources"),
        content_missing_generated_hooks: FORM3.replacen(GENERATED_MEMBER, "", 1) => RecordRefusal::Content("generated_hooks"),
        content_changed_hook_render: FORM3.replacen("      \"hook_render\": [\n        \"scripts/mir.sh\",", "      \"hook_render\": [\n        \"scripts/other.sh\",", 1)
            => RecordRefusal::Content("hook_render"),
        content_missing_hook_parity: FORM3.replacen(PARITY_MEMBER, "", 1) => RecordRefusal::Content("hook_parity"),
        content_delivery_already_present: FORM3.replacen(PATHS_START, &format!("    \"delivery\": null,\n{PATHS_START}"), 1)
            => RecordRefusal::Content("delivery"),
        content_common_harness_missing: omit_common_harness() => RecordRefusal::Content("common_harness"),
        content_common_harness_not_object: omit_common_harness().replacen("  \"foundation\": ", "  \"common_harness\": [],\n  \"foundation\": ", 1)
            => RecordRefusal::Content("common_harness"),
        version_two: FORM3.replacen(": 3,", ": 2,", 1) => RecordRefusal::Version,
        version_five: FORM3.replacen(": 3,", ": 5,", 1) => RecordRefusal::Version,
        version_already_central: FORM4 => RecordRefusal::AlreadyCentral,
        json_array: "[\n  3\n]\n" => RecordRefusal::Json,
        duplicate_top_level: FORM3.replacen("  \"schema_version\": 3,", "  \"schema_version\": 3,\n  \"schema_versio\\u006e\": 3,", 1)
            => RecordRefusal::DuplicateKey("record"),
        duplicate_common: FORM3.replacen(PATHS_START, &format!("    \"paths\": {{}},\n{PATHS_START}"), 1)
            => RecordRefusal::DuplicateKey("common_harness"),
        duplicate_paths: FORM3.replacen(PATHS_START, &format!("{PATHS_START}      \"config\": null,\n"), 1)
            => RecordRefusal::DuplicateKey("paths"),
        duplicate_commands: FORM3.replacen(COMMANDS_START, &format!("{COMMANDS_START}      \"hook_render\": [],\n"), 1)
            => RecordRefusal::DuplicateKey("commands"),
    }

    #[test]
    fn refuses_invalid_utf8_and_oversized_input() {
        assert_eq!(rewrite_to_central(b"\xff"), Err(RecordRefusal::Utf8));
        let oversized = vec![b' '; MAX_RECORD_BYTES + 1];
        assert_eq!(rewrite_to_central(&oversized), Err(RecordRefusal::Size));
    }

    #[test]
    fn checks_original_emission_and_refuses_to_rewrite_twice() {
        let record = Object::parse(FORM3, "record").unwrap();
        assert_eq!(record.emit_record().unwrap(), FORM3);
        let first = rewrite_to_central(FORM3.as_bytes()).unwrap();
        assert_eq!(
            rewrite_to_central(&first),
            Err(RecordRefusal::AlreadyCentral)
        );
    }
}
