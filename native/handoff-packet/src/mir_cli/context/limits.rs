//! What one `context pull` may ask for, and what its project allows: the family
//! `context_pull` of its `harness/project-policy.json`.
use crate::executor_execute::repr;
use crate::mir_core::context::profile_task_context::normalise_repo_path;
use crate::mir_core::memory::distill::FactScope;
use crate::plugin_pre_tool_entry::read_harness_object;
use crate::project_policy::{Family, read_family};
use serde_json::{Map, Value};
use std::path::Path;

pub(crate) const KEYS: [&str; 5] = [
    "max_query_bytes",
    "max_results",
    "max_answer_bytes",
    "fail_when_only_outdated",
    "facts",
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Limits {
    query_bytes: Option<u32>,
    results: Option<u32>,
    pub(super) answer_bytes: Option<u32>,
    pub(super) fail_when_only_outdated: bool,
    pub(super) facts: FactScope,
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
        facts: match fields.get(KEYS[4]).map(Value::as_str) {
            None | Some(Some("all")) => FactScope::All,
            Some(Some("linked_documents")) => FactScope::LinkedDocuments,
            Some(_) => return Err("invalid facts"),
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

/// The limits for this question and the number of its results, or why it is refused. The
/// project's own limits come first. Only a number that was `asked` for can be too large; the
/// default gives way.
pub(super) fn admit(
    root: &Path,
    query: &str,
    paths: &[&str],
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
    if let Some(asked) = asked.map(str::trim) {
        if k > most {
            return Err(format!(
                "--k is {asked}, context_pull.max_results allows {most}"
            ));
        }
        if !(1..=50).contains(&k) {
            return Err(format!("--k is {asked}, it must be between 1 and 50"));
        }
    }
    if crate::python_json::python_strip(query).is_empty() {
        return Err("the query is blank, it needs at least one word".into());
    }
    let outside = |path: &&&str| normalise_repo_path(path).is_none();
    if let Some(path) = paths.iter().find(outside) {
        return Err(format!(
            "--path is {}, it must name a file or folder inside the project, relative to its root and without '..'",
            repr(path)
        ));
    }
    Ok((limits, k.min(most)))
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
