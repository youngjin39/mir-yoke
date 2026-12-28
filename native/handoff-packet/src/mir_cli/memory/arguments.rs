//! Arguments of `mir memory` that no project can want. No setting turns these checks off;
//! the names that only a strict project refuses are in `fact.rs`.
use crate::{
    executor_brief_authority::python_space,
    executor_execute::repr,
    mir_core::memory::provenance::{METHODS, is_automatic},
};
use std::collections::BTreeMap;

/// The refusal for the first of these arguments that is wrong.
pub(super) fn refused<'a>(
    arguments: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<String> {
    let mut arguments = arguments.into_iter();
    arguments.find_map(|(name, value)| {
        let problem = problem(name, value)?;
        Some(format!("argument {name}: {problem}"))
    })
}

fn problem(name: &str, value: &str) -> Option<String> {
    let text = value.trim_matches(python_space);
    Some(match name {
        "keyword" | "--subject" | "--predicate" | "--object" if text.is_empty() => {
            "must not be blank".into()
        }
        "--method" if !METHODS.contains(&value) => {
            let methods = METHODS.join(", ");
            format!("invalid choice: {} (choose from {methods})", repr(value))
        }
        "--source" if text.is_empty() => "must not be blank".into(),
        "--source" if value.chars().any(ends_line) => {
            format!(
                "must be one line without control characters: {}",
                repr(value)
            )
        }
        "--source" if value.chars().count() > 300 => {
            format!("{} characters, more than 300", value.chars().count())
        }
        "--subject" | "--predicate" if value.chars().any(ends_line) => {
            format!("must stay on its line: {}", repr(value))
        }
        // The name of a subject is printed where a path can stand.
        "--subject" if text.starts_with(SLASHES) || text.split(SLASHES).any(|p| p == "..") => {
            format!("must not lead out of the project: {}", repr(value))
        }
        _ => return None,
    })
}

/// The options of `insert` and `replace` that say how a fact was reached. No abbreviation
/// names them: `--s` was the subject before they came.
pub(super) const ORIGIN: [&str; 2] = ["--method", "--source"];

/// Whether `token` can stand for the option `name`.
pub(super) fn allows(name: &str, token: &str) -> bool {
    !ORIGIN.contains(&name) || token.split('=').next() == Some(name)
}

/// The method of the call and its source, or what is wrong with the two together.
pub(super) type Origin<'a> = Option<(&'a str, Option<&'a str>)>;
pub(super) fn origin<'a>(fields: &BTreeMap<&str, &'a str>) -> Result<Origin<'a>, String> {
    match ORIGIN.map(|name| fields.get(name).copied()) {
        [None, None] => Ok(None),
        [None, Some(_)] => Err("argument --source: only together with --method".into()),
        [Some(method), None] if is_automatic(method) => Err(format!(
            "argument --method: {method} needs --source, which says where the fact came from"
        )),
        [Some(method), source] => Ok(Some((method, source))),
    }
}

const SLASHES: [char; 2] = ['/', '\\'];

/// Control characters, and the two line ends that are none.
fn ends_line(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// The limit of a query. One that no integer of SQLite holds is `None`.
pub(super) fn limit(value: Option<i64>) -> Option<&'static str> {
    let fits = value.is_some_and(|limit| (1..=1000).contains(&limit));
    (!fits).then_some("argument --limit: must be from 1 to 1000")
}
