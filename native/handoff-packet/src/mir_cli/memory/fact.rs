//! `mir memory inspect`, `replace` and `retire`: see, replace and retire single facts.
use super::{Caller, Error, Output, arguments, diagnostic, missing, option_like, python_path};
use crate::{
    executor_brief_authority::python_space,
    executor_execute::repr,
    executor_execute_parser::integer_text,
    mir_core::audit_log::{AuditLog, now_iso},
    mir_core::memory::{distill, predicates, provenance, sanitize, store},
    project_policy::{Family, read_family},
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, path::Path, time::SystemTime};

/// Each command and its help, which is its option table too: the usage has a required
/// option without a bracket.
pub(super) const COMMANDS: [(&str, &str); 3] = [
    (
        "inspect",
        "usage: mir memory inspect [-h] --fact-id FACT_ID [--db DB]\n\noptions:\n  \
         -h, --help         show this help message and exit\n  --fact-id FACT_ID  the number that a search shows; also as the only argument\n  --db DB\n",
    ),
    (
        "replace",
        "usage: mir memory replace [-h] --subject SUBJECT --predicate PREDICATE\n\
         \x20                         --object OBJ [--consent {ephemeral,persistent}]\n\
         \x20                         [--method {authored,extracted,measured,inferred,imported}]\n\
         \x20                         [--source SOURCE] [--db DB]\n\noptions:\n  \
         -h, --help            show this help message and exit\n  \
         --subject SUBJECT     whom or what the fact is about, a short name\n  \
         --predicate PREDICATE\n                        what is said of it, for example uses_database\n  \
         --object OBJ          the value or the sentence\n  --consent {ephemeral,persistent}\n  \
         --method {authored,extracted,measured,inferred,imported}\n                        \
         how the fact was reached\n  \
         --source SOURCE       where it comes from; only with --method\n  --db DB\n",
    ),
    (
        "retire",
        "usage: mir memory retire [-h] --fact-id FACT_IDS --reason REASON [--dry-run]\n\
         \x20                        [--db DB]\n\noptions:\n  \
         -h, --help          show this help message and exit\n  --fact-id FACT_IDS\n  \
         --reason REASON\n  --dry-run\n  --db DB\n",
    ),
];
type Fields<'a> = BTreeMap<&'static str, Vec<&'a str>>;
type Answer = Result<Output, Box<dyn std::error::Error>>;
type Clock<'a> = &'a dyn Fn() -> SystemTime;

/// An answer goes to standard output, a refusal to standard error.
fn output(code: i32, text: String) -> Output {
    match code {
        0 => (0, text.into_bytes(), vec![]),
        _ => (code, vec![], text.into_bytes()),
    }
}

fn usage_error((name, help): (&str, &str), message: &str) -> Output {
    let (usage, _) = help.split_once("\noptions:\n").unwrap_or_default();
    output(2, format!("{usage}mir memory {name}: error: {message}\n"))
}

/// The values of each option, or the usage error or help that ends the command.
fn parse<'a>(
    (name, help): (&str, &'static str),
    argv: &[&'a str],
    caller: Caller<'a>,
) -> Result<Fields<'a>, Output> {
    let (usage, options) = help.split_once("\noptions:\n").unwrap_or_default();
    let fail = |message: String| usage_error((name, help), &message);
    let named = |text: &'static str| text.split_whitespace().filter(|w| w.starts_with("--"));
    let options: Vec<&str> = named(options).collect();
    let (mut fields, mut unknown) = (Fields::new(), caller.unknown());
    let mut tokens = argv.iter().skip(1).copied();
    while let Some(token) = tokens.next() {
        let option = if token.starts_with("-h") {
            Some("--help")
        } else if token != "--" && option_like(token) {
            let allowed = |name: &&str| arguments::allows(name, token);
            let options: Vec<&str> = options.iter().copied().filter(allowed).collect();
            let name = crate::mir_cli::argparse::resolve(token, &options).map_err(fail)?;
            name.and_then(|name| named(help).find(|option| *option == name))
        } else {
            None
        };
        let Some(option) = named(help).find(|name| Some(*name) == option) else {
            unknown.push(token);
            if token == "--" {
                unknown.extend(tokens.by_ref());
            }
            continue;
        };
        let value = match token.split_once('=') {
            Some((_, value)) if matches!(option, "--help" | "--dry-run") => {
                let option = option.replace("--help", "-h/--help");
                let message = format!("argument {option}: ignored explicit argument ");
                return Err(fail(message + &repr(value)));
            }
            Some((_, value)) => value,
            None if option == "--help" => return Err(output(0, help.into())),
            None if option == "--dry-run" => "",
            None => tokens
                .next()
                .filter(|value| !option_like(value))
                .ok_or_else(|| fail(format!("argument {option}: expected one argument")))?,
        };
        if let Some(problem) = problem(option, value) {
            return Err(fail(problem));
        }
        fields.entry(option).or_default().push(value);
    }
    // A search prints `#7`, and only a read takes the number without its option.
    if name == "inspect"
        && !fields.contains_key("--fact-id")
        && let [token] = unknown[..]
    {
        let id = token.strip_prefix('#').unwrap_or(token);
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
            fields.insert("--fact-id", vec![id]);
            unknown.clear();
        }
    }
    let absent: Vec<_> = named(usage).filter(|o| !fields.contains_key(o)).collect();
    if !absent.is_empty() {
        let message = "the following arguments are required: ".to_owned();
        return Err(fail(message + &absent.join(", ")));
    }
    if !unknown.is_empty() {
        let message = format!("unrecognized arguments: {}", unknown.join(" "));
        return Err(diagnostic(&message, true));
    }
    Ok(fields)
}

/// What is wrong with one argument. A name is canonical if no second spelling of it passes.
fn problem(option: &str, value: &str) -> Option<String> {
    let letter = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let plain = |c: char| letter(c) || "-_.:/".contains(c);
    let quoted = repr(value);
    let problem = match option {
        "--fact-id" if integer_text(value).is_none() => format!("invalid int value: {quoted}"),
        "--consent" if !matches!(value, "ephemeral" | "persistent") => {
            format!("invalid choice: {quoted} (choose from ephemeral, persistent)")
        }
        "--object" if value.len() > 65_536 => format!("{} bytes, more than 65536", value.len()),
        "--subject" | "--predicate" if !value.starts_with(letter) || !value.chars().all(plain) => {
            format!("not canonical: {quoted} (a-z, 0-9 and -_.:/, first a letter or digit)")
        }
        "--predicate" if predicates::canonicalize(value) != value => {
            let canonical = repr(&predicates::canonicalize(value));
            format!("not canonical: {quoted} (use {canonical})")
        }
        _ => return arguments::refused([(option, value)]),
    };
    Some(format!("argument {option}: {problem}"))
}

/// The same check for `memory insert`, where the policy of the project in `root` asks for it.
/// A policy that cannot be read refuses, as in the central jobs.
pub(super) fn check_insert(
    root: &Path,
    fields: &BTreeMap<&str, &str>,
) -> Result<Option<String>, Output> {
    let strict = |family: Map<String, Value>| match family.get("arguments") {
        Some(value) if value != "strict" => Err("invalid arguments"),
        value => Ok(value.is_some()),
    };
    let policy = crate::plugin_pre_tool_entry::read_harness_object(root, "project-policy.json");
    let family = policy.map_or_else(Family::Invalid, |bytes| {
        read_family(bytes.as_deref(), "memory_write", &["arguments"], strict)
    });
    match family {
        Family::Valid(true) => Ok(fields.iter().find_map(|(name, value)| problem(name, value))),
        Family::Invalid(reason) => {
            let file = "harness/project-policy.json (memory_write)";
            let line = format!("memory insert refused: {file}: {reason}\n");
            Err((2, line.into_bytes(), vec![]))
        }
        _ => Ok(None),
    }
}

/// `None` when `argv` names another command.
pub(super) fn main(
    argv: &[&str],
    [explicit_db, root]: [&Path; 2],
    clock: Clock,
    caller: Caller,
) -> Option<Result<Output, Error>> {
    let command = *COMMANDS.iter().find(|c| argv.first() == Some(&c.0))?;
    let fields = match parse(command, argv, caller) {
        Ok(fields) => fields,
        Err(output) => return Some(Ok(output)),
    };
    let last = |name| fields.get(name).and_then(|values| values.last().copied());
    let origin = arguments::ORIGIN.map(|name| Some((name, last(name)?)));
    let origin = match arguments::origin(&origin.into_iter().flatten().collect()) {
        Ok(origin) => origin,
        Err(problem) => return Some(Ok(usage_error(command, &problem))),
    };
    let text = |name| last(name).unwrap_or_default();
    let shown = python_path(last("--db").map_or(explicit_db, Path::new));
    let db = root.join(&shown);
    if !db.is_file() {
        return Some(Ok(missing(&shown)));
    }
    // An id keeps its digits: one that no database can hold is unknown like any other.
    let ids = fields.get("--fact-id").into_iter().flatten();
    let ids: Vec<String> = ids.filter_map(|id| integer_text(id)).collect();
    let (reason, dry_run) = (text("--reason"), fields.contains_key("--dry-run"));
    let blank = reason.trim_matches(python_space).is_empty();
    let wrong = if blank || ids.iter().any(|id| id == "0" || id.starts_with('-')) {
        "--reason must be nonempty and --fact-id must be positive"
    } else if (1..ids.len()).any(|i| ids[..i].contains(&ids[i])) {
        "duplicate --fact-id"
    } else {
        ""
    };
    if command.0 == "retire" && !wrong.is_empty() {
        return Some(Ok(output(2, format!("error: {wrong}\n"))));
    }
    let write = !dry_run && command.0 != "inspect";
    let answer = caller.with_db(&db, write, |conn| match command.0 {
        "inspect" => inspect(conn, &ids[ids.len() - 1]),
        "retire" => retire(conn, &ids, reason, dry_run, clock),
        _ => {
            let triple = ["--subject", "--predicate", "--object"].map(text);
            replace(conn, triple, last("--consent"), origin, clock)
        }
    });
    Some(answer.or_else(|e| caller.refused(command.0, [&db, &shown], e)))
}

/// The columns as they are stored, the names behind both entity ids, the source, and the
/// reason of a retirement. Only the audit log has that one, and a null would leave no key.
fn inspect(conn: &Connection, id: &str) -> Answer {
    let sql = format!(
        "SELECT json_patch(json_object('id', f.id, 'status', f.status,
         'subject', s.slug, 'subject_entity_id', f.subject_entity_id, 'predicate', f.predicate,
         'object', coalesce(f.object_literal, o.slug), 'object_literal', f.object_literal,
         'object_entity_id', f.object_entity_id, 'polarity', f.polarity,
         'confidence', f.confidence, 'valid_from', f.valid_from, 'valid_to', f.valid_to,
         'scope', f.scope, 'project_path', f.project_path, 'vec_indexed_at', f.vec_indexed_at,
         'created_from', f.created_from, 'source', json(CASE
           WHEN f.created_from IS NULL THEN json_object('kind', 'manual')
           WHEN {0} IS NOT NULL THEN json_object('kind', 'method', 'method', {0},
               'source_ref', c.metadata ->> '$.source_ref')
           WHEN CASE json_valid(c.metadata) WHEN 1 THEN json_type(c.metadata, '$.path') END
             = 'text' THEN json_object('kind', 'file', 'path', c.metadata ->> '$.path',
               'text_hash', c.text_hash)
           ELSE json_object('kind', 'malformed', 'metadata_json', c.metadata,
             'text_hash', c.text_hash) END)), json_object('retire_reason',
           (SELECT a.payload ->> '$.reason' FROM audit_log a
            WHERE f.status = 'rejected' AND a.event = 'memory.retire'
              AND a.payload ->> '$.fact_id' = f.id ORDER BY a.id DESC LIMIT 1)))
         FROM facts f LEFT JOIN entities s ON s.id = f.subject_entity_id
         LEFT JOIN entities o ON o.id = f.object_entity_id
         LEFT JOIN (SELECT id, text_hash, CAST(metadata_json AS TEXT) AS metadata
           FROM content_items) c ON c.id = f.created_from WHERE f.id = ?",
        provenance::METHOD
    );
    let fact = conn.query_row(&sql, [id], |r| {
        Ok(String::from_utf8_lossy(r.get_ref(0)?.as_bytes()?).into_owned())
    });
    let Some(fact) = fact.optional()? else {
        return Ok(output(1, format!("error: fact id={id} is unknown\n")));
    };
    let text = crate::executor_policy_query::ascii_json_text(&fact);
    Ok(output(0, text + "\n"))
}

/// Ends one fact and removes its vector, by which a search would still find it.
fn end(conn: &Connection, id: i64, status: &str, now: SystemTime) -> Result<(), store::Error> {
    conn.execute(
        "UPDATE facts SET status = ?, valid_to = ? WHERE id = ?",
        params![status, now_iso(now)?, id],
    )?;
    let sql = "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='facts_vec'";
    if conn.query_row(sql, [], |r| r.get::<_, i64>(0))? > 0 {
        conn.execute("DELETE FROM facts_vec WHERE rowid = ?", [id])?;
    }
    Ok(())
}

// Both writers check under SQLite's write lock: the console can be without a lease.
fn retire(conn: &Connection, ids: &[String], reason: &str, dry_run: bool, clock: Clock) -> Answer {
    let tx = (!dry_run).then(|| Transaction::new_unchecked(conn, TransactionBehavior::Immediate));
    let tx = tx.transpose()?;
    for id in ids {
        let sql = "SELECT coalesce(status, 'None') FROM facts WHERE id = ?";
        let status: Option<String> = conn.query_row(sql, [id], |r| r.get(0)).optional()?;
        let detail = match status.as_deref() {
            Some("active") => continue,
            Some(status) => format!("not active ({status})"),
            None => "unknown".into(),
        };
        return Ok(output(2, format!("error: fact id={id} is {detail}\n")));
    }
    let Some(tx) = tx else {
        return Ok(output(0, format!("dry_run: would_retire={}\n", ids.len())));
    };
    let now = clock();
    for id in ids {
        let id: i64 = id.parse()?;
        end(&tx, id, "rejected", now)?;
        let entry = json!({"fact_id": id, "reason": reason});
        AuditLog::with_clock(&tx, || now).audit_append("memory.retire", &entry, false)?;
    }
    tx.commit()?;
    Ok(output(0, format!("retired={}\n", ids.len())))
}

/// Afterwards `object` is the only active literal value of the pair. `supersede_existing`
/// goes by time and confidence: there a value from a fast clock would win over this one.
/// An automatic value (`provenance`) is refused where it would end a stated one, and a stated
/// value takes the place of an automatic fact with the same text, which nobody had stated.
fn replace(
    conn: &Connection,
    [subject, predicate, object]: [&str; 3],
    consent: Option<&str>,
    origin: arguments::Origin,
    clock: Clock,
) -> Answer {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // The text that a fact would store. A value with an end date is not the same value:
    // `memory gc` would soon leave the pair without any.
    let stored = sanitize::sanitize(object, consent).map_err(distill::WriteError::Helper)?;
    let automatic = origin.is_some_and(|(method, _)| provenance::is_automatic(method));
    let sql = format!(
        "SELECT f.id, f.object_literal IS ? AND f.valid_to IS NULL
         AND f.polarity IS NOT 'negated' AND (? OR {} IS NULL) FROM facts f
         JOIN entities e ON e.id = f.subject_entity_id
         WHERE e.slug = ? AND f.predicate = ? AND f.status = 'active'
         AND f.object_entity_id IS NULL ORDER BY f.id",
        provenance::AUTOMATIC
    );
    let active = tx
        .prepare(&sql)?
        .query_map(params![stored, automatic, subject, predicate], |r| {
            r.try_into()
        })?
        .collect::<rusqlite::Result<Vec<(i64, bool)>>>()?;
    let same = active.iter().rfind(|fact| fact.1).map(|fact| fact.0);
    let old = active.iter().filter(|fact| !fact.1).map(|fact| fact.0);
    let old: Vec<i64> = old.collect();
    let stated = provenance::protected(&tx, automatic, &old)?;
    if let (Some((method, _)), false) = (origin, stated.is_empty()) {
        let ids: Vec<String> = stated.iter().map(|id| format!("id={id}")).collect();
        let ids = ids.join(", ");
        let line = format!(
            "error: a value with the method {method} does not replace the stated fact {ids}: \
             use --method authored if a person or the source document said it, or keep both \
             with 'mir memory insert'\n"
        );
        return Ok(output(2, line));
    }
    let now = clock();
    let id = match same {
        Some(id) if old.is_empty() => return Ok(output(0, format!("fact id={id} unchanged\n"))),
        Some(id) => id,
        None => {
            let consent = consent.unwrap_or("ephemeral");
            let mut triple = distill::Triple::new(subject, predicate, object);
            if let Some((method, source)) = origin {
                let source = provenance::record(&tx, method, source, consent, now)?;
                triple.source_content_id = Some(source);
            }
            distill::insert_triple(&tx, &triple, consent, || now)?
        }
    };
    for id in &old {
        end(&tx, *id, "superseded", now)?;
    }
    let entry = json!({"fact_id": id, "subject_slug": subject, "predicate": predicate,
        "superseded": old});
    AuditLog::with_clock(&tx, || now).audit_append("memory.replace", &entry, false)?;
    tx.commit()?;
    let line = format!("fact id={id} superseded={}\n", old.len());
    Ok(output(0, line))
}
