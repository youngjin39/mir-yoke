//! What a project allows one `context pull`: the family `context_pull` of its
//! `harness/project-policy.json`. A project that sets nothing has no limit.
use crate::plugin_pre_tool_entry::read_harness_object;
use crate::project_policy::{Family, read_family};
use serde_json::{Map, Value};
use std::path::Path;

pub(crate) const KEYS: [&str; 4] = [
    "max_query_bytes",
    "max_results",
    "max_answer_bytes",
    "fail_when_only_outdated",
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Limits {
    query_bytes: Option<u32>,
    results: Option<u32>,
    pub(super) answer_bytes: Option<u32>,
    pub(super) fail_when_only_outdated: bool,
}

/// The values of the family. Each one is a text, as in every family.
pub(crate) fn decode(fields: &Map<String, Value>) -> Result<Limits, &'static str> {
    let count = |key: &str, reason| {
        let Some(value) = fields.get(key) else {
            return Ok(None);
        };
        let text = value.as_str().unwrap_or_default();
        // One spelling for each number: no sign, blank or leading zero.
        let number = text.parse().ok();
        let number = number.filter(|n: &u32| *n > 0 && n.to_string() == text);
        number.map(Some).ok_or(reason)
    };
    Ok(Limits {
        query_bytes: count(KEYS[0], "invalid max_query_bytes")?,
        results: count(KEYS[1], "invalid max_results")?,
        answer_bytes: count(KEYS[2], "invalid max_answer_bytes")?,
        fail_when_only_outdated: match fields.get(KEYS[3]).map(Value::as_str) {
            None | Some(Some("false")) => false,
            Some(Some("true")) => true,
            Some(_) => return Err("invalid fail_when_only_outdated"),
        },
    })
}

/// The limits of the project in `root` and the values as it wrote them, or the reason why
/// they cannot be read.
pub(crate) fn read(root: &Path) -> Result<(Limits, Map<String, Value>), String> {
    let values = |fields: Map<String, Value>| Ok((decode(&fields)?, fields));
    let family = match read_harness_object(root, "project-policy.json") {
        Ok(bytes) => read_family(bytes.as_deref(), "context_pull", &KEYS, values),
        Err(reason) => Family::Invalid(reason),
    };
    match family {
        Family::Absent => Ok(Default::default()),
        Family::Valid(found) => Ok(found),
        Family::Invalid(reason) => Err(format!(
            "harness/project-policy.json (context_pull): {reason}"
        )),
    }
}

/// The limits for this question and the number of its results, or why it is refused. Only a
/// number that was `asked` for can be too large; the default gives way.
pub(super) fn admit(
    root: &Path,
    query: &str,
    asked: Option<&str>,
    k: i64,
) -> Result<(Limits, i64), String> {
    let (limits, _) = read(root)?;
    let size = query.len();
    if let Some(most) = limits.query_bytes.filter(|most| size > *most as usize) {
        return Err(format!(
            "the query has {size} bytes, context_pull.max_query_bytes allows {most}"
        ));
    }
    let most = limits.results.map_or(i64::MAX, i64::from);
    match asked {
        Some(asked) if k > most => Err(format!(
            "--k is {}, context_pull.max_results allows {most}",
            asked.trim()
        )),
        _ => Ok((limits, k.min(most))),
    }
}

/// The answer that `render` gives with as many of the `total` hits as the limit allows, or
/// why there is none. `render` gets the number of hits that it shows.
pub(super) fn fit(
    limits: &Limits,
    total: usize,
    render: impl Fn(usize) -> String,
) -> Result<String, String> {
    let whole = render(total);
    let Some(most) = limits.answer_bytes.map(|most| most as usize) else {
        return Ok(whole);
    };
    if whole.len() <= most {
        return Ok(whole);
    }
    let shown: Vec<_> = (0..total).collect();
    let fitting = shown.partition_point(|n| render(*n).len() <= most);
    if fitting > 0 {
        return Ok(render(fitting - 1));
    }
    Err(format!(
        "the answer has {} bytes without a hit, context_pull.max_answer_bytes allows {most}",
        render(0).len()
    ))
}

#[cfg(test)]
mod tests {
    use super::{Limits, decode};
    use serde_json::json;

    #[test]
    fn a_count_has_one_spelling() {
        let of = |value| decode(json!({ "max_results": value }).as_object().unwrap());
        for (text, count) in [("1", 1), ("20", 20), ("4294967295", u32::MAX)] {
            let limits = Limits {
                results: Some(count),
                ..Limits::default()
            };
            assert_eq!(of(json!(text)), Ok(limits), "{text}");
        }
        for value in [
            json!("0"),
            json!("020"),
            json!("+20"),
            json!(" 20"),
            json!("-1"),
            json!("4294967296"),
            json!(""),
            json!("20.0"),
            json!(20),
            json!(null),
        ] {
            assert_eq!(of(value.clone()), Err("invalid max_results"), "{value}");
        }
    }
}
