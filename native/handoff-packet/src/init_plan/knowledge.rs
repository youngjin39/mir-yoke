//! Current project evidence, independent of conversion payloads.
use super::convert::read_file;
use serde::Serialize;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::path::Path;
use toml_edit::{Document, TableLike};

const CORE: &str = "mir-core@mir-yoke";

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct Knowledge {
    claude: &'static str,
    codex: &'static str,
    binding: &'static str,
}

pub(super) fn read(root: &Path) -> Knowledge {
    let fact = |path: &str, missing, parse: fn(&str) -> Option<&'static str>| match read_file(
        root,
        Path::new(path),
    ) {
        Ok(None) => missing,
        Ok(Some(bytes)) => std::str::from_utf8(&bytes)
            .ok()
            .and_then(parse)
            .unwrap_or("unknown"),
        Err(_) => "unknown",
    };
    Knowledge {
        claude: fact(".claude/settings.json", "unset", claude),
        codex: fact(".codex/config.toml", "unset", codex),
        binding: fact(".mir/ontology-map.json", "absent", binding),
    }
}

fn switch(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}

fn codex(text: &str) -> Option<&'static str> {
    let document = text.parse::<Document>().ok()?;
    let mut table: &dyn TableLike = document.as_table();
    for key in ["plugins", CORE] {
        let Some(item) = table.get(key) else {
            return Some("unset");
        };
        table = item.as_table_like()?;
    }
    match table.get("enabled") {
        None => Some("unset"),
        Some(item) => item.as_bool().map(switch),
    }
}

// A normal JSON map would hide duplicate keys. Only duplicates on selected paths matter.
struct Fields<const N: usize>([&'static str; N]);

impl<'de, const N: usize> Visitor<'de> for Fields<N> {
    type Value = [Option<&'de RawValue>; N];

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut values = [None; N];
        while let Some(key) = map.next_key::<String>()? {
            if let Some(i) = self.0.iter().position(|name| *name == key) {
                if values[i].replace(map.next_value()?).is_some() {
                    return Err(serde::de::Error::custom("duplicate evidence key"));
                }
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(values)
    }
}

fn fields<'a, const N: usize>(
    text: &'a str,
    names: [&'static str; N],
) -> Option<[Option<&'a RawValue>; N]> {
    use serde::Deserializer;
    let mut de = serde_json::Deserializer::from_str(text);
    let values = de.deserialize_map(Fields(names)).ok()?;
    de.end().ok()?;
    Some(values)
}

fn claude(text: &str) -> Option<&'static str> {
    let [Some(plugins)] = fields(text, ["enabledPlugins"])? else {
        return Some("unset");
    };
    match fields(plugins.get(), [CORE])? {
        [None] => Some("unset"),
        [Some(value)] => serde_json::from_str(value.get()).ok().map(switch),
    }
}

fn string(value: &RawValue) -> Option<String> {
    serde_json::from_str(value.get()).ok()
}

fn binding(text: &str) -> Option<&'static str> {
    let [schema, contract, supply] = fields(text, ["schema", "contract", "knowledge_supply"])?;
    let [id, version] = fields(contract?.get(), ["id", "version"])?;
    if string(schema?)? != "mir-semantic-mapping/v1"
        || string(id?)? != "mir.common-semantics"
        || string(version?)? != "1.1.0"
    {
        return None;
    }
    let [keeper, binding] = fields(supply?.get(), ["memory_keeper", "binding"])?;
    let mode = match binding {
        None => "unspecified",
        Some(value) => match string(value)?.as_str() {
            "on_demand_stdio" => "on_demand_stdio",
            "resident_stdio" => "resident_stdio",
            _ => return None,
        },
    };
    match string(keeper?)?.as_str() {
        "connected" => Some(mode),
        "parent_supplied" => Some("parent_supplied"),
        "not_connected" => Some("not_connected"),
        _ => None,
    }
}
