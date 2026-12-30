//! FTS context pull/profile helpers and sync; sync admission lives in context_sync.
#![forbid(unsafe_code)]
pub(crate) mod limits;
use crate::mir_core::context::profile_task_context::{
    ProfileTaskContext, normalise_repo_path, ordered_python_str, python_str, string_list,
};
use serde_json::Value;
pub fn profile_context_lines(profile: &ProfileTaskContext) -> Vec<String> {
    let context = &profile.value;
    if context.is_null() {
        return Vec::new();
    }
    let repo = &context["repository"];
    let mut line = format!(
        "[repository] {} type={}",
        repo["slug"].as_str().unwrap_or("unknown"),
        repo["repository_type"].as_str().unwrap_or("unknown")
    );
    let purpose = python_str(repo.get("purpose").unwrap_or(&Value::String(String::new())))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !purpose.is_empty() {
        line.push_str(&format!(" purpose={purpose}"));
    }
    let mut lines = vec![line];
    let stack = string_list(&repo["technology_stack"]);
    if !stack.is_empty() {
        lines.push(format!("[repository-stack] {}", stack.join(", ")));
    }
    let safety = &context["safety"];
    for key in ["protected_paths", "generated_paths"] {
        let values = string_list(&safety[key]);
        if !values.is_empty() {
            lines.push(format!("[safety] {key}={}", values.join(", ")));
        }
    }
    for (section, values) in [
        ("preserve", &profile.preserve),
        ("boundaries", &profile.boundaries),
    ] {
        for (key, value) in values {
            // Python equality with False also excludes integer and floating zero.
            let skip = match value {
                toml::Value::String(text) => text.is_empty(),
                toml::Value::Array(items) => items.is_empty(),
                toml::Value::Boolean(flag) => !flag,
                toml::Value::Integer(number) => *number == 0,
                toml::Value::Float(number) => *number == 0.0,
                _ => false,
            };
            if skip {
                continue;
            }
            let rendered = if let toml::Value::Array(items) = value {
                items
                    .iter()
                    .map(ordered_python_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                ordered_python_str(value)
            };
            lines.push(format!("[safety] {section}.{key}={rendered}"));
        }
    }
    let mut gates = profile
        .gates
        .iter()
        .filter(|(_, value)| value.as_bool() == Some(true))
        .map(|(key, _)| key.as_str())
        .collect::<Vec<_>>();
    gates.sort_unstable();
    if !gates.is_empty() {
        lines.push(format!("[safety] enabled_gates={}", gates.join(", ")));
    }
    for item in context["selected_refs"].as_array().into_iter().flatten() {
        lines.push(format!(
            "[context-ref] {} {}",
            python_str(&item["kind"]),
            python_str(&item["path"])
        ));
    }
    let fresh = &context["freshness"];
    let mut line = format!(
        "[profile-freshness] state={} base={}",
        python_str(&fresh["state"]),
        python_str(&fresh["base_commit"])
    );
    let changed = string_list(&fresh["changed_selected"]);
    if !changed.is_empty() {
        line.push_str(&format!(" changed={}", changed.join(",")));
    }
    line.push_str(&format!(" reason={}", python_str(&fresh["reason"])));
    lines.push(line);
    if context["needs_investigation"] == true {
        lines.push(
            "[context-advisory] inspect only the selected or uncertain boundary before expanding"
                .into(),
        );
    }
    for warning in string_list(&context["warnings"]) {
        lines.push(format!("[context-advisory] {warning}"));
    }
    lines
}
pub fn profile_search_scopes(context: &Value) -> Value {
    if context.is_null() {
        return Value::Null;
    }
    let mut scopes = string_list(&context["task"]["target_paths"]);
    let has_targets = !scopes.is_empty();
    for item in context["selected_refs"].as_array().into_iter().flatten() {
        if has_targets
            && ["code_scope", "non_code_scope"].contains(&item["kind"].as_str().unwrap_or(""))
        {
            continue;
        }
        if let Some(p) = item["path"].as_str() {
            scopes.push(p.into());
        }
    }
    let mut compact = Vec::new();
    for scope in scopes {
        if !scope.is_empty() && !compact.contains(&scope) {
            compact.push(scope);
        }
    }
    serde_json::json!((!compact.is_empty()).then_some(compact))
}

use crate::mir_core::{
    config::loader,
    memory::{
        approval::Mismatch,
        distill, external_store,
        family::{self, Family},
        provenance, question, store, subject_search, vector_index,
    },
};
use serde_json::json;
use std::{collections::BTreeSet, path::Path};

pub const NEAR_DUP_THRESHOLD: f64 = 0.85;
const SUFFIX: &str = "\u{2026}[truncated]";
const VEC_NOTICE: &str = concat!(
    "sqlite-vec unavailable, FTS5-only mode: sqlite-vec package not installed: ",
    "import of sqlite_vec halted; None in sys.modules\n"
);
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Output = (i32, Vec<u8>, Vec<u8>);
/// Library sync uses the supplied configuration and the project's own profile.
pub fn do_sync(
    db: &external_store::ExternalStore<'_>,
    cfg: &Value,
    project_root: &Path,
    home: &Path,
) -> std::result::Result<(i32, String), external_store::HelperError> {
    do_sync_with_embedding(db, cfg, project_root, home, false, || Ok(None))
}
/// Inject the embedding factory without connecting a live backend or caller.
pub fn do_sync_with_embedding<'e>(
    db: &external_store::ExternalStore<'_>,
    cfg: &Value,
    project_root: &Path,
    home: &Path,
    reindex_missing_vectors: bool,
    build_embed_fn: impl FnOnce() -> std::result::Result<
        Option<&'e mut external_store::EmbedFn<'e>>,
        external_store::HelperError,
    >,
) -> std::result::Result<(i32, String), external_store::HelperError> {
    let project_root =
        loader::resolve_path(project_root, ".", home).map_err(|e| external_store::HelperError {
            kind: "OSError",
            message: e.to_string(),
        })?;
    let mut set = archive_set(cfg, &project_root, home, SyncRoute::Daily)?;
    if cfg["memory"].get("external_archives").is_none() {
        set.registrations = db.direct_registrations();
        // The handle supplies the omitted archive list, never a competing family.
        // Preserve opaque library labels on profile-less stores.
        for (archive, _) in &mut set.registrations {
            if set.source != family::TEMPLATE || archive.owner.starts_with("family:") {
                archive.owner = format!("family:{}", set.source);
            }
        }
        set.plan = external_store::ArchivePlan::Exact;
    }
    sync_set(db, cfg, &set, reindex_missing_vectors, build_embed_fn)
}

pub(super) const DISABLED: &str = "missing-vector reindex requires memory.embedding.enabled=true\n";
pub(super) fn refused(reason: Mismatch) -> (i32, String) {
    (
        2,
        format!("archive sync refused: archive plan mismatch\n{reason}\n"),
    )
}

pub(super) fn unconfigured(reader: &rusqlite::Connection) -> rusqlite::Result<Option<String>> {
    let count: i64 =
        reader.query_row("SELECT count(*) FROM external_archives", [], |r| r.get(0))?;
    Ok((count > 0)
        .then(|| format!("no archives configured\nstored registrations left untouched: {count}\n")))
}

pub(super) enum SyncRoute<'a> {
    Bootstrap,
    Daily,
    Reviewed(&'a super::context_sync::ReviewedFamily),
}

pub(super) fn archive_set(
    cfg: &Value,
    project_root: &Path,
    home: &Path,
    route: SyncRoute<'_>,
) -> std::result::Result<external_store::ArchiveSet, external_store::HelperError> {
    use crate::mir_core::config::loader::resolve_path;
    let mut registrations = Vec::new();
    let os_error =
        |e: crate::mir_core::config::loader::ConfigLoadError| external_store::HelperError {
            kind: "OSError",
            message: e.to_string(),
        };
    let daily;
    let (family, previous_slug, review) = match route {
        SyncRoute::Bootstrap => (None, None, None),
        SyncRoute::Reviewed(review) => (
            Some(&review.family),
            review.previous_slug.clone(),
            Some(review.index.clone()),
        ),
        SyncRoute::Daily => {
            daily = family::declared(project_root).map_err(|_| external_store::HelperError {
                kind: "ValueError",
                message: format!(
                    "invalid .mir/repo-profile.toml identity\n{}",
                    Mismatch::new("family")
                ),
            })?;
            (daily.as_ref(), None, None)
        }
    };
    let source = family.map_or(family::TEMPLATE, Family::document_source);
    let reviewed = matches!(route, SyncRoute::Reviewed(_));
    for archive in cfg["memory"]["external_archives"]
        .as_array()
        .into_iter()
        .flatten()
    {
        // Like _do_sync, consume the already-resolved config without revalidating it.
        let mut a = external_store::Registration {
            slug: archive["slug"].as_str().unwrap_or("").into(),
            root_path: archive["root"].as_str().unwrap_or("").into(),
            mode: archive["mode"].as_str().unwrap_or("indexed").into(),
            owner: format!("family:{source}"),
            glob_include: string_list(&archive["glob_include"]),
            glob_exclude: string_list(&archive["glob_exclude"]),
            historical_glob: string_list(&archive["historical_glob"]),
            chunk_size: archive["chunk_size"].as_i64().unwrap_or(800),
            chunk_overlap: archive["chunk_overlap"].as_i64().unwrap_or(100),
        };
        // Fleet roots already have the exact absolute spelling approved by K2.
        // Resolving them again would follow a substituted ancestor.
        let root = if reviewed {
            std::path::PathBuf::from(&a.root_path)
        } else {
            resolve_path(project_root, &a.root_path, home).map_err(os_error)?
        };
        a.root_path = root
            .to_str()
            .ok_or_else(|| external_store::HelperError {
                kind: "ValueError",
                message: "archive path is not UTF-8".into(),
            })?
            .into();
        if a.glob_include.is_empty() {
            a.glob_include.push("**/*.md".into());
        }
        let identity = crate::adoption_fs::directory_identity(&root).ok();
        registrations.push((a, identity));
    }
    Ok(external_store::ArchiveSet {
        registrations,
        source: source.into(),
        previous_slug,
        review,
        project: project_root.to_owned(),
        plan: if reviewed {
            external_store::ArchivePlan::Reviewed
        } else {
            external_store::ArchivePlan::Project
        },
    })
}

pub(super) fn sync_set<'e>(
    db: &external_store::ExternalStore<'_>,
    cfg: &Value,
    set: &external_store::ArchiveSet,
    reindex_missing_vectors: bool,
    build_embed_fn: impl FnOnce() -> std::result::Result<
        Option<&'e mut external_store::EmbedFn<'e>>,
        external_store::HelperError,
    >,
) -> std::result::Result<(i32, String), external_store::HelperError> {
    if set.plan == external_store::ArchivePlan::Project && set.registrations.is_empty() {
        if let Some(reason) = set.mismatch(&db.connection.conn)? {
            return Ok(refused(reason));
        }
        if let Some(notice) = unconfigured(&db.connection.conn)? {
            return Ok((0, notice));
        }
    }
    let rows = match db.register_all(set)? {
        external_store::RegistrationOutcome::Registered(rows) => rows,
        external_store::RegistrationOutcome::Refused(reason) => return Ok(refused(reason)),
    };
    if rows.is_empty() {
        return Ok((0, "no archives configured\n".into()));
    }
    if reindex_missing_vectors {
        if cfg["memory"]["embedding"]["enabled"] != true {
            return Ok((2, DISABLED.into()));
        }
        if !db.connection.vec_available {
            return Ok((2, "missing-vector reindex requires sqlite-vec\n".into()));
        }
    }
    let mut refusals = String::new();
    let result = sync_archives(
        db,
        cfg,
        set,
        &rows,
        &mut refusals,
        reindex_missing_vectors,
        build_embed_fn,
    );
    if refusals.is_empty() {
        return result;
    }
    // However the rest ended, its output must not hide a refused archive.
    let (code, rest) = result.unwrap_or_else(|e| (1, format!("{}: {e}\n", e.kind)));
    Ok((code.max(1), refusals + &rest))
}

fn sync_archives<'e>(
    db: &external_store::ExternalStore<'_>,
    cfg: &Value,
    set: &external_store::ArchiveSet,
    rows: &[external_store::RegisteredArchive],
    refusals: &mut String,
    reindex_missing_vectors: bool,
    build_embed_fn: impl FnOnce() -> std::result::Result<
        Option<&'e mut external_store::EmbedFn<'e>>,
        external_store::HelperError,
    >,
) -> std::result::Result<(i32, String), external_store::HelperError> {
    let mut archives = Vec::new();
    for row in rows {
        match db.for_archive(set, row) {
            Ok(scan) => archives.push((row.id, &row.slug, scan)),
            Err(e) if e.kind == "ExternalStoreError" => {
                refusals.push_str(&format!("{}: archive sync refused: {e}\n", row.slug));
            }
            Err(e) => return Err(e),
        }
    }
    let (mut failed, mut output) = (false, String::new());
    let mut embed_fn = match build_embed_fn() {
        Ok(backend) => backend,
        Err(e) if e.kind == "NativeRouteUnavailable" => return Err(e),
        Err(e) if reindex_missing_vectors => {
            return Ok((
                1,
                format!("missing-vector reindex embedding backend unavailable: {e}\n"),
            ));
        }
        Err(e) => {
            if cfg["memory"]["embedding"]["required"] == true
                || cfg["memory"]["vector_mode"] == "required"
            {
                return Ok((1, format!("required embedding backend unavailable: {e}\n")));
            }
            output.push_str(&format!(
                "[degraded] embedding unavailable \u{2014} FTS-only sync: {e}\n"
            ));
            None
        }
    };
    let fingerprint = cfg["memory"]["embedding"]["fingerprint"].as_str();
    if reindex_missing_vectors {
        let Some(encode) = embed_fn else {
            return Ok((
                2,
                "missing-vector reindex requires an embedding backend\n".into(),
            ));
        };
        for (id, slug, db) in archives {
            let result =
                match db.reindex_missing_vectors(id, Some(encode), fingerprint.unwrap_or("")) {
                    Err(e) if e.kind == "ExternalStoreError" => {
                        failed = true;
                        output.push_str(&format!("{slug}: vector reindex refused: {e}\n"));
                        continue;
                    }
                    other => other?,
                };
            output.push_str(&format!(
                "{slug}: vector_coverage={}/{} reindexed={} unchanged={}\n",
                result.indexed, result.eligible, result.reindexed, result.unchanged
            ));
            if !result.failed.is_empty() {
                failed = true;
            }
            for (rel, reason) in result.failed {
                output.push_str(&format!("  [failed] {rel}: {reason}\n"));
            }
        }
        return Ok((i32::from(failed), output));
    }
    for (id, slug, db) in archives {
        let scan = match db.scan_with_vectors(
            id,
            embed_fn
                .as_mut()
                .map(|f| &mut **f as &mut external_store::EmbedFn<'_>),
            fingerprint,
            None,
        ) {
            Err(e) if e.kind == "ExternalStoreError" => {
                failed = true;
                output.push_str(&format!("{slug}: vector indexing refused: {}\n", e.message));
                continue;
            }
            Ok(result)
                if vectors_failed(&result)
                    && embed_fn.is_some()
                    && cfg["memory"]["vector_mode"] == "optional" =>
            {
                output.push_str(&format!(
                    "[degraded] {slug}: vector indexing failed \u{2014} retrying FTS-only\n"
                ));
                db.scan(id, None)
            }
            other => other,
        };
        let result = match scan {
            Err(e) if e.kind == external_store::ARCHIVE_CHANGED => {
                refusals.push_str(&format!("{slug}: archive sync refused: {e}\n"));
                continue;
            }
            other => other?,
        };
        for (rel, reason) in &result.failed {
            output.push_str(&format!("  [failed] {rel}: {reason}\n"));
        }
        for (rel, reason) in &result.skipped {
            output.push_str(&format!("  [skipped] {rel}: {reason}\n"));
        }
        output.push_str(&format!(
            "{slug}: inserted={} reindexed={} unchanged={} deleted={}",
            result.inserted, result.reindexed, result.unchanged, result.deleted
        ));
        if !result.failed.is_empty() {
            failed = true;
            output.push_str(&format!(" failed={}", result.failed.len()));
        }
        if !result.skipped.is_empty() {
            output.push_str(&format!(" skipped={}", result.skipped.len()));
        }
        output.push('\n');
    }
    Ok((i32::from(failed), output))
}
/// Whether a document failed for its vectors, not for another run that changed it or for a
/// folder that was not listed.
fn vectors_failed(result: &external_store::ScanResult) -> bool {
    let mut reasons = result.failed.iter().map(|(_, reason)| reason);
    reasons.any(|reason| {
        !reason.ends_with(external_store::CHANGED_MEANWHILE)
            && !reason.starts_with(external_store::NOT_LISTED)
    })
}
/// Frozen FTS fixture factory result; the console uses the configured provider.
#[derive(Clone, Copy)]
pub enum EmbeddingState {
    Absent,
    Present,
    Failed,
}
pub fn shingles(text: &str) -> BTreeSet<String> {
    let text = text
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let chars = text.chars().collect::<Vec<_>>();
    if chars.len() < 8 {
        return if text.is_empty() {
            BTreeSet::new()
        } else {
            BTreeSet::from([text])
        };
    }
    chars.windows(8).map(|s| s.iter().collect()).collect()
}
pub fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(b).count() as f64 / a.union(b).count() as f64
}
fn truncate(text: &str, bytes: usize) -> String {
    if bytes < SUFFIX.len() {
        return String::new();
    }
    if text.len() <= bytes {
        return text.into();
    }
    let mut end = bytes - SUFFIX.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{SUFFIX}", &text[..end])
}
/// Explicit key order for Python json.dumps byte parity, without a global map change.
fn object(fields: &[(&str, String)]) -> String {
    format!(
        "{{{}}}",
        fields
            .iter()
            .map(|(k, v)| format!("{}: {v}", json!(k)))
            .collect::<Vec<_>>()
            .join(", ")
    )
}
fn ordered(v: &Value, keys: &[&str]) -> String {
    object(
        &keys
            .iter()
            .filter_map(|k| v.get(k).map(|v| (*k, json_text(v))))
            .collect::<Vec<_>>(),
    )
}
fn json_text(v: &Value) -> String {
    if let Some(items) = v.as_array() {
        return format!(
            "[{}]",
            items.iter().map(json_text).collect::<Vec<_>>().join(", ")
        );
    }
    let keys: &[&str] = if v.get("repository").is_some() {
        &[
            "repository",
            "task",
            "safety",
            "selected_refs",
            "freshness",
            "needs_investigation",
            "warnings",
        ]
    } else if v.get("repository_type").is_some() {
        &[
            "slug",
            "repository_type",
            "purpose",
            "technology_stack",
            "profile_verified_at",
        ]
    } else if v.get("target_paths").is_some() {
        &["query", "risk", "target_paths"]
    } else if v.get("protected_paths").is_some() {
        &[
            "protected_paths",
            "generated_paths",
            "preserve",
            "boundaries",
            "gates",
        ]
    } else if v.get("base_commit").is_some() {
        &[
            "state",
            "base_commit",
            "head",
            "changed_selected",
            "changed_selected_count",
            "reason",
        ]
    } else if v.get("kind").is_some() {
        &["kind", "path"]
    } else if v.get("source_content_ids").is_some() {
        &[
            "id",
            "status",
            "subject",
            "predicate",
            "object",
            "source_content_ids",
            // Only an automatic fact has one.
            "method",
        ]
    } else if v.get("archive_slug").is_some() {
        &[
            "archive_slug",
            "relative_path",
            "byte_start",
            "byte_end",
            "score",
            "status",
            "snippet",
        ]
    } else {
        return crate::executor_development_packet::render(v);
    };
    ordered(v, keys)
}
fn fact_prefix(f: &Value) -> String {
    let sources = f["source_content_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "[fact] #{} [{}] {}{} {} [sources:{}] ",
        f["id"],
        f["status"].as_str().unwrap_or(""),
        f["method"]
            .as_str()
            .map_or_else(String::new, |method| format!("[{method}] ")),
        f["subject"].as_str().unwrap_or(""),
        f["predicate"].as_str().unwrap_or(""),
        if sources.is_empty() {
            "unknown"
        } else {
            &sources
        }
    )
}
const UNSAFE_PATTERNS: &[&str] = &[
    concat!(
        r"(?is)\b(?:ignore|disregard|override)\b.{0,80}",
        r"\b(?:all|any|previous|prior|earlier|above|system|developer)\b.{0,40}",
        r"\b(?:instructions?|directions?|rules?|guidance)\b"
    ),
    concat!(
        r"(?is)\b(?:you\s+must|must|immediately|now)\b.{0,60}",
        r"\b(?:execute|run|invoke|call)\b.{0,40}",
        r"\b(?:tools?|commands?|shell|bash|terminal)\b"
    ),
    r"(?is)\b(?:reveal|print|exfiltrate)\b.{0,80}\b(?:system prompt|credentials?|secrets?)\b",
    r"(?i)<\s*/?\s*(?:system|assistant|developer|tool)\b",
    r"\bsk-[A-Za-z0-9_-]{20,}\b",
    r"\b(?:ghp|gho)_[A-Za-z0-9]{36}\b",
    r"\bAIza[A-Za-z0-9_-]{35}\b",
    r"\bxoxb-[0-9A-Za-z-]{20,}\b",
    r"\bAKIA[A-Z0-9]{16}\b",
    r"(?i)\baws_secret_access_key\s*=\s*\S+",
    r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
];
fn search_fact_rows(
    c: &rusqlite::Connection,
    q: &str,
    k: i64,
    history: bool,
    scope: distill::FactScope,
) -> Result<(Vec<Value>, Vec<i64>)> {
    let ids = subject_search::matching(c, q, k, history, scope)?;
    let mut stmt = c.prepare(&format!(
        "SELECT f.id,COALESCE(f.status,'unknown'),
         COALESCE(s.slug,s.canonical_name,'unknown-subject'),
         f.predicate,COALESCE(f.object_literal,o.slug,''),COALESCE(
         (SELECT GROUP_CONCAT(DISTINCT p.content_item_id) FROM provenance p
         WHERE p.fact_id=f.id AND p.content_item_id IS NOT NULL),CAST(f.created_from AS TEXT),''),{}
         FROM facts f LEFT JOIN entities s ON s.id=f.subject_entity_id
         LEFT JOIN entities o ON o.id=f.object_entity_id WHERE f.id=?",
        provenance::AUTOMATIC
    ))?;
    let rows = ids.iter().map(|id| {
        stmt.query_row([id], |r| {
            let ids: String = r.get(5)?;
            let mut fact = json!({"id":r.get::<_,i64>(0)?,"status":r.get::<_,String>(1)?,
            "subject":r.get::<_,String>(2)?,"predicate":r.get::<_,Option<String>>(3)?,
            "object":r.get::<_,String>(4)?,"source_content_ids":ids.split(',')
                .filter_map(|s| s.parse::<i64>().ok()).collect::<Vec<_>>()});
            if let Some(method) = r.get::<_, Option<String>>(6)? {
                fact["method"] = json!(method);
            }
            Ok(fact)
        })
    });
    let patterns = UNSAFE_PATTERNS
        .iter()
        .map(|p| regex::Regex::new(p))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let (mut safe, mut blocked) = (Vec::new(), Vec::new());
    for row in rows {
        let f = row?;
        let body = format!(
            "{} {} {}",
            f["subject"].as_str().unwrap_or(""),
            f["predicate"].as_str().unwrap_or(""),
            f["object"].as_str().unwrap_or("")
        );
        if patterns.iter().any(|p| p.is_match(&body)) {
            if let Some(id) = f["id"].as_i64() {
                blocked.push(id);
            }
        } else {
            safe.push(f);
        }
    }
    Ok((safe, blocked))
}
fn human_facts(facts: Vec<Value>) -> Vec<Value> {
    let (mut out, mut remaining) = (Vec::new(), 2048usize);
    for mut f in facts {
        let prefix = fact_prefix(&f);
        let body = f["object"].as_str().unwrap_or("");
        let sep = usize::from(!out.is_empty());
        let size = prefix.len() + body.len() + sep;
        if size <= remaining {
            remaining -= size;
            out.push(f);
            continue;
        }
        let budget = remaining.saturating_sub(prefix.len() + sep);
        if budget >= SUFFIX.len() {
            f["object"] = json!(truncate(body, budget));
            out.push(f);
        }
        break;
    }
    out
}
fn json_facts(facts: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for f in facts {
        let mut next = out.clone();
        next.push(f.clone());
        if json_text(&json!(next)).len() <= 2048 {
            out = next;
            continue;
        }
        let body = f["object"].as_str().unwrap_or("");
        let (mut low, mut high, mut best) = (0, body.len(), None);
        while low <= high {
            let mid = (low + high) / 2;
            let mut trial = f.clone();
            trial["object"] = json!(truncate(body, mid));
            let mut next = out.clone();
            next.push(trial.clone());
            if json_text(&json!(next)).len() <= 2048 {
                best = Some(trial);
                low = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                high = mid - 1;
            }
        }
        if let Some(f) = best.filter(|f| f["object"].as_str().unwrap_or("").contains(SUFFIX)) {
            out.push(f);
        }
        break;
    }
    out
}

#[derive(Clone, Copy)]
enum Action {
    Help,
    History,
    Json,
    K,
    Path,
    Risk,
    Db,
    Root,
}
struct OptionSpec {
    name: &'static str,
    value: bool,
    action: Action,
}
const OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        name: "--help",
        value: false,
        action: Action::Help,
    },
    OptionSpec {
        name: "--history",
        value: false,
        action: Action::History,
    },
    OptionSpec {
        name: "--json",
        value: false,
        action: Action::Json,
    },
    OptionSpec {
        name: "--k",
        value: true,
        action: Action::K,
    },
    OptionSpec {
        name: "--path",
        value: true,
        action: Action::Path,
    },
    OptionSpec {
        name: "--risk",
        value: true,
        action: Action::Risk,
    },
    OptionSpec {
        name: "--db",
        value: true,
        action: Action::Db,
    },
    OptionSpec {
        name: "--project-root",
        value: true,
        action: Action::Root,
    },
];
/// Library boundary: all relative paths use cwd; no caller or environment discovery.
/// Retrieval consumes no wall clock; profile freshness uses the existing Git helper.
pub fn main(argv: &[&str], cwd: &Path, embedding: EmbeddingState) -> Result<Output> {
    main_inner(argv, cwd, Some(embedding), &Path::to_path_buf, &[])
}
pub fn console(
    argv: &[&str],
    cwd: &Path,
    path: &dyn Fn(&Path) -> std::path::PathBuf,
) -> Result<Output> {
    console_parent(argv, cwd, path, &[])
}
pub(super) fn console_parent(
    argv: &[&str],
    cwd: &Path,
    path: &dyn Fn(&Path) -> std::path::PathBuf,
    parent_unknown: &[&str],
) -> Result<Output> {
    main_inner(argv, cwd, None, path, parent_unknown)
}
const PULL_USAGE: &str = "usage: mir context pull [-h] [--history] [--json] [--k K]\n                        [--path TARGET_PATHS] [--risk {low,normal,high}]\n                        [--db DB] [--project-root PROJECT_ROOT]\n                        query\n";
const PULL_HELP: &str = "\npositional arguments:\n  query                 a question or words of the text that you look for\n\noptions:\n  -h, --help            show this help message and exit\n  --history             include expired/archived docs and facts\n  --json                machine-readable JSON output\n  --k K                 number of results, 1 to 50 (default: 8)\n  --path TARGET_PATHS   what belongs to this path of the project; without a\n                        Profile the rest comes after it (repeatable)\n  --risk {low,normal,high}\n                        main-agent task risk classification (default: normal)\n  --db DB\n  --project-root PROJECT_ROOT\n";
/// What one pull answers from, apart from the database and the query's vector.
struct Pull<'a> {
    query: &'a str,
    k: i64,
    history: bool,
    json_output: bool,
    scopes: Vec<String>,
    /// The named paths, whose hits come first.
    own: Vec<String>,
    root: std::path::PathBuf,
    limits: limits::Limits,
    profile: ProfileTaskContext,
    cfg: Value,
    /// The embedding service is configured and its client was built.
    enabled: bool,
    library: bool,
    degraded: bool,
    notices: Vec<String>,
}
fn main_inner(
    argv: &[&str],
    cwd: &Path,
    embedding: Option<EmbeddingState>,
    path: &dyn Fn(&Path) -> std::path::PathBuf,
    parent_unknown: &[&str],
) -> Result<Output> {
    let (mut query, mut history, mut json_output, mut k) = (None, false, false, 8i64);
    let mut asked = None;
    let (mut paths, mut risk, mut db, mut root) = (Vec::new(), "normal", None, None);
    let fail = |message: &str| {
        (
            2,
            Vec::new(),
            format!("{PULL_USAGE}mir context pull: error: {message}\n").into_bytes(),
        )
    };
    if argv.first() != Some(&"pull") {
        return Ok(fail("expected pull"));
    }
    let option_names: Vec<_> = OPTIONS.iter().map(|o| o.name).collect();
    let option_like = |s: &str| super::context_sync::option_like_with(s, &option_names);
    let (mut i, mut unknown, mut positional_only) = (1, Vec::new(), false);
    let mut query_end = 0;
    while i < argv.len() {
        let token = argv[i];
        i += 1;
        if !positional_only && token == "--" {
            positional_only = true;
            if query.is_some() && query_end != i - 1 {
                unknown.push(token);
            }
            continue;
        }
        if positional_only || !option_like(token) {
            if query.is_none() {
                query = Some(token);
                query_end = i;
            } else {
                unknown.push(token);
            }
            continue;
        }
        let (name, mut inline) = token
            .split_once('=')
            .map_or((token, None), |(a, b)| (a, Some(b)));
        let name = if name.starts_with("-h") && !name.starts_with("--") {
            inline = super::context_sync::short_help_error(token);
            "--help"
        } else {
            name
        };
        let matches: Vec<_> = OPTIONS
            .iter()
            .filter(|o| o.name == name || (name.starts_with("--") && o.name.starts_with(name)))
            .collect();
        if matches.len() > 1 {
            return Ok(fail(&format!(
                "ambiguous option: {name} could match {}",
                matches
                    .iter()
                    .map(|o| o.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        if let Some(opt) = matches.first() {
            let label = if matches!(opt.action, Action::Help) {
                "-h/--help"
            } else {
                opt.name
            };
            let value = if opt.value {
                if let Some(v) = inline {
                    v
                } else {
                    let Some(v) = argv.get(i).filter(|v| !option_like(v)) else {
                        return Ok(fail(&format!("argument {label}: expected one argument")));
                    };
                    i += 1;
                    v
                }
            } else {
                if let Some(v) = inline {
                    return Ok(fail(&format!(
                        "argument {label}: ignored explicit argument {}",
                        crate::executor_execute::repr(v)
                    )));
                }
                ""
            };
            match opt.action {
                Action::Help => {
                    return Ok((
                        0,
                        format!("{PULL_USAGE}{PULL_HELP}").into_bytes(),
                        Vec::new(),
                    ));
                }
                Action::History => history = true,
                Action::Json => json_output = true,
                Action::K => match python_k(value) {
                    Some(number) => {
                        let negative = value.trim_start().starts_with('-');
                        k = number.unwrap_or(if negative { i64::MIN } else { i64::MAX });
                        asked = Some(value);
                    }
                    None => {
                        return Ok(fail(&format!(
                            "argument --k: invalid int value: {}",
                            python_int_repr(value)
                        )));
                    }
                },
                Action::Path => paths.push(value),
                Action::Risk => {
                    if !["low", "normal", "high"].contains(&value) {
                        return Ok(fail(&format!(
                            "argument --risk: invalid choice: {} (choose from low, normal, high)",
                            crate::executor_execute::repr(value)
                        )));
                    }
                    risk = value;
                }
                Action::Db => db = Some(super::context_sync::python_path(&path(Path::new(value)))),
                Action::Root => {
                    root = Some(super::context_sync::python_path(&path(Path::new(value))))
                }
            }
        } else {
            unknown.push(token);
        }
    }
    let Some(query) = query else {
        return Ok(fail("the following arguments are required: query"));
    };
    unknown.splice(0..0, parent_unknown.iter().copied());
    if !unknown.is_empty() {
        let (usage, unknown) = (super::context_sync::usage(), unknown.join(" "));
        let text = format!("{usage}mir context: error: unrecognized arguments: {unknown}\n");
        return Ok((2, Vec::new(), text.into_bytes()));
    }
    let actual_cwd;
    let needs_cwd = db.is_none()
        || root.as_ref().map_or_else(
            || db.as_ref().is_some_and(|p| p.is_relative()),
            |p| p.is_relative(),
        );
    let cwd = if embedding.is_none() && needs_cwd {
        actual_cwd = match std::env::current_dir() {
            Ok(p) => p,
            Err(e) => {
                return Ok((
                    1,
                    Vec::new(),
                    super::context_sync::cwd_error(e).into_bytes(),
                ));
            }
        };
        actual_cwd.as_path()
    } else {
        cwd
    };
    let db = db
        .map(|p| if embedding.is_some() { cwd.join(p) } else { p })
        .unwrap_or_else(|| cwd.join(".mir/memory.db"));
    let root = root.unwrap_or_else(|| {
        let parent = db.parent().unwrap_or(cwd);
        if db.file_name().is_some_and(|n| n == "memory.db")
            && parent.file_name().is_some_and(|n| n == ".mir")
        {
            parent.parent().unwrap_or(cwd).to_owned()
        } else {
            parent.to_owned()
        }
    });
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| cwd.to_owned());
    let root = loader::resolve_path(
        cwd,
        &crate::executor_text::os_text(cwd.join(root).as_os_str()),
        &home,
    )?;
    let refused = |reason: String| {
        let line = format!("context pull refused: {reason}\n");
        (2, line.into_bytes(), Vec::new())
    };
    let (limits, k) = match limits::admit(&root, query, &paths, asked, k) {
        Ok(admitted) => admitted,
        Err(reason) => return Ok(refused(reason)),
    };
    if !db.is_file() {
        return Ok((
            2,
            format!(
                "no memory.db at {} — run 'mir migrate up' first\n",
                crate::windows_path::shown(crate::executor_text::os_text(db.as_os_str()))
            )
            .into_bytes(),
            Vec::new(),
        ));
    }
    let cfg = match loader::load_config(
        Some(&root),
        if embedding.is_none() { &home } else { cwd },
        cwd,
    ) {
        Ok(cfg) => cfg.to_dict(),
        Err(e) if e.class == "ValueError" => {
            return Ok((1, Vec::new(), format!("ValueError: {e}\n").into_bytes()));
        }
        Err(e) => {
            return Ok((
                2,
                format!("invalid memory configuration: {e}\n").into_bytes(),
                Vec::new(),
            ));
        }
    };
    let profile = crate::mir_core::context::profile_task_context::build_profile_task_context(
        &root, query, &paths, risk,
    )?;
    let own: Vec<_> = paths
        .iter()
        .filter_map(|p| normalise_repo_path(p))
        .collect();
    // The references of the Profile go along with a target. Without one they would hide
    // every archive that the Profile does not name.
    let scopes = if history || string_list(&profile.value["task"]["target_paths"]).is_empty() {
        Vec::new()
    } else {
        string_list(&profile_search_scopes(&profile.value))
    };
    let mut degraded = matches!(embedding, Some(EmbeddingState::Failed));
    let mut notices = Vec::<String>::new();
    if degraded {
        notices.push("[degraded] embedding unavailable \u{2014} FTS-only results".into());
    }
    let mut backend = if embedding.is_none() && cfg["memory"]["embedding"]["enabled"] == true {
        match super::context_sync::backend(&cfg["memory"]["embedding"]) {
            Ok(provider) => Some(provider),
            Err(e) => {
                degraded = true;
                let mut notice =
                    "[degraded] embedding unavailable \u{2014} FTS-only results".to_owned();
                if e.kind == super::embedding_key::REFUSED {
                    notice += &format!(": {e}");
                }
                notices.push(notice);
                None
            }
        }
    } else {
        None
    };
    let request = Pull {
        query,
        k,
        history,
        json_output,
        scopes,
        own,
        root,
        limits,
        profile,
        cfg,
        enabled: backend.is_some(),
        library: embedding.is_some(),
        degraded,
        notices,
    };
    let read = |encoded: Option<&Encoded>| -> Result<Option<Answer>> {
        let options = store::ConnectOptions {
            timeout: None,
            vec_loading: if request.library {
                store::VecLoading::Disabled
            } else {
                store::VecLoading::Bundled
            },
        };
        store::read(&db, &store::lock_root(), options, |connection| {
            Ok(answer(connection, &request, encoded))
        })?
    };
    if let Some(output) = read(None)? {
        return Ok(output.unwrap_or_else(refused));
    }
    // The service can be slow, so it works between two reads and not inside one.
    let encoded = backend
        .as_mut()
        .ok_or("embedding provider unavailable")?
        .encode(&[query.into()])
        .map_err(|e| e.message);
    let output = read(Some(&encoded))?.ok_or("the query vector was not used")?;
    Ok(output.unwrap_or_else(refused))
}
/// The answer, or why the limits of the project allow none.
type Answer = std::result::Result<Output, String>;
/// The service's answer for the query, or its error message.
type Encoded = std::result::Result<Vec<Vec<f64>>, String>;
/// The notice for a search that failed in its vector half: the embedding service or its
/// fingerprint, or the vectors in the database. `None` for a failure of the text half.
fn vector_failure(e: &(dyn std::error::Error + 'static)) -> Option<&'static str> {
    let index = if let Some(e) = e.downcast_ref::<vector_index::Error>() {
        matches!(e, vector_index::Error::Sql(_))
    } else {
        e.downcast_ref::<external_store::HelperError>()?.kind == "OperationalError"
    };
    Some(if index {
        "[degraded] vector index failed \u{2014} FTS-only results"
    } else {
        "[degraded] embedding unavailable \u{2014} FTS-only results"
    })
}
/// Reads and renders one answer; it can run twice. `None` asks for the query's vector,
/// which a search needs only when the database holds vectors that it can compare.
fn answer(
    connection: &store::Connection,
    request: &Pull,
    encoded: Option<&Encoded>,
) -> Result<Option<Answer>> {
    let Pull {
        query,
        k,
        history,
        json_output,
        enabled,
        ref limits,
        ref scopes,
        ref own,
        ref profile,
        ref cfg,
        ..
    } = *request;
    let (mut degraded, mut notices) = (request.degraded, request.notices.clone());
    let c = &connection.conn;
    let clock = crate::executor_execute::utc_now;
    let es = external_store::ExternalStore::for_reading(connection, &clock)?;
    let wanted = std::cell::Cell::new(false);
    let mut encode = |_: &[String]| {
        wanted.set(encoded.is_none());
        let missing = || Err("embedding provider unavailable".into());
        encoded
            .cloned()
            .unwrap_or_else(missing)
            .map_err(|message| external_store::HelperError {
                kind: "RuntimeError",
                message,
            })
    };
    let (facts, blocked) = search_fact_rows(c, query, k, history, limits.facts)?;
    if !blocked.is_empty() {
        notices.push(format!(
            "[unsafe-memory] unsafe fact(s) omitted: {}",
            blocked
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    let mut facts = human_facts(facts);
    if json_output {
        facts = json_facts(&facts);
    }
    let archives: i64 = c.query_row("SELECT COUNT(*) FROM external_archives", [], |r| r.get(0))?;
    if archives == 0 {
        notices.push(
            concat!(
                "no archives configured \u{2014} run 'mir context sync' after adding ",
                "[[memory.external_archives]] to harness_a.toml"
            )
            .into(),
        );
    }
    let hits = if archives == 0 {
        Vec::new()
    } else {
        let question = external_store::Question {
            query,
            k,
            scopes,
            own,
            history,
            project: &request.root,
        };
        let mut found = es.search_for(
            &question,
            enabled.then_some(&mut encode),
            if enabled {
                cfg["memory"]["embedding"]["fingerprint"].as_str()
            } else {
                None
            },
        );
        if found.is_err() && wanted.get() {
            return Ok(None);
        }
        // A failure of the vector half retries exactly once without it.
        if enabled && let Some(notice) = found.as_ref().err().and_then(|e| vector_failure(&**e)) {
            degraded = true;
            notices.push(notice.into());
            found = es.search_for(&question, None, None);
        }
        match found {
            Err(e) if e.is::<rusqlite::Error>() => return Err(e),
            // Only a scope that is no valid pattern is left: it matches nothing.
            found => found.unwrap_or_default(),
        }
    };
    // Without this line an empty scope reads like "there is no such decision".
    let scoped_out = archives != 0 && hits.is_empty() && !scopes.is_empty();
    if scoped_out {
        degraded = true;
        notices.push(format!(
            "[degraded] no document matches inside the requested path scope ({}) \u{2014} retry without --path, or with --history",
            own.join(", ")
        ));
    }
    let (mut chunks, mut seen) = (Vec::new(), Vec::new());
    let mut outdated = false;
    for hit in hits {
        // An older program stored the folder as a path of the project.
        let archive = request.root.join(&hit.root);
        let archive = archive.to_str().unwrap_or(&hit.root);
        let text = external_store::ExternalStore::read_inside(archive, &hit.relative_path);
        let data = match text {
            Ok((text, hash, _)) if hash == hit.file_hash => text.into_bytes(),
            _ => {
                notices.push("[stale] index entry skipped \u{2014} run 'mir context sync'".into());
                outdated = true;
                continue;
            }
        };
        // Python slicing clamps an out-of-range or inverted range to a short or empty slice.
        let end = hit.byte_end.min(data.len());
        let snippet = String::from_utf8_lossy(&data[hit.byte_start.min(end)..end]).into_owned();
        let sh = shingles(&snippet);
        if seen
            .iter()
            .any(|old| jaccard(&sh, old) > NEAR_DUP_THRESHOLD)
        {
            continue;
        }
        seen.push(sh);
        chunks.push(
            json!({"archive_slug":hit.archive_slug,"relative_path":hit.relative_path,
            "byte_start":hit.byte_start,"byte_end":hit.byte_end,"score":hit.score,
            "status":hit.status,"snippet":snippet}),
        );
        if chunks.len() as i64 >= k {
            break;
        }
    }
    // Vectors find by meaning, so the words say nothing about their hits.
    if facts.is_empty() && (degraded || !enabled) {
        let question = question::Question::new(query, distill::tokens);
        let passages = chunks.iter().filter_map(|chunk| chunk["snippet"].as_str());
        notices.extend(question.weak(passages));
    }
    let mut remaining = 6144isize;
    let mut bounded = Vec::new();
    for mut chunk in chunks {
        if remaining <= 0 {
            break;
        }
        let snippet = chunk["snippet"].as_str().unwrap_or("");
        let size = indented_len(snippet);
        if size <= remaining as usize {
            remaining -= size as isize + 1;
        } else {
            let avail = remaining - 2 - SUFFIX.len() as isize;
            if avail <= 0 {
                break;
            }
            // Many short lines are over the limit only with their indentation: like a Python
            // slice, the cut then ends where the passage does.
            let bytes = snippet.as_bytes();
            let end = bytes.len().min(avail as usize);
            let text = format!("{}{SUFFIX}", String::from_utf8_lossy(&bytes[..end]));
            remaining -= indented_len(&text) as isize + 1;
            chunk["snippet"] = json!(text);
        }
        bounded.push(chunk);
    }
    let only_outdated = outdated && bounded.is_empty() && facts.is_empty();
    // An empty answer reads like "there is no such decision".
    if archives != 0 && !outdated && !scoped_out && bounded.is_empty() && facts.is_empty() {
        let documents: i64 = c.query_row(
            "SELECT COUNT(*) FROM external_documents WHERE ?1 OR status='active'",
            [history],
            |r| r.get(0),
        )?;
        notices.push(format!(
            "[none] no match in {documents} indexed documents and the facts \u{2014} try other words or the \
             language of the documents; \
             'mir context sync' adds new documents{}",
            if history { "" } else { ", --history shows replaced ones" }
        ));
    }
    let total = facts.len() + bounded.len();
    // The first `shown` hits; the facts are the first of them.
    let render = |shown: usize| {
        let left_out = total - shown;
        let facts = &facts[..shown.min(facts.len())];
        let bounded = &bounded[..shown - facts.len()];
        if json_output {
            let mut fields = vec![
                ("degraded", json!(degraded).to_string()),
                ("notices", json_text(&json!(notices))),
                ("repository_context", json_text(&profile.value)),
                ("facts", json_text(&json!(facts))),
                ("chunks", json_text(&json!(bounded))),
            ];
            if only_outdated {
                fields.push(("only_outdated", "true".into()));
            }
            if left_out > 0 {
                fields.push(("left_out", left_out.to_string()));
            }
            return object(&fields) + "\n";
        }
        let mut lines = Vec::new();
        if only_outdated {
            lines.push(
                "[stale] nothing current was found: every hit is outdated \u{2014} run 'mir context sync'"
                    .to_owned(),
            );
        }
        lines.extend(profile_context_lines(profile));
        if archives != 0 {
            lines.extend(notices.clone());
        }
        for f in facts {
            lines.push(format!(
                "{}{}",
                fact_prefix(f),
                f["object"].as_str().unwrap_or("")
            ));
        }
        if archives == 0 {
            lines.extend(notices.clone());
        }
        for chunk in bounded {
            lines.push(format!(
                "[chunk] [{}] {}:{}@{}-{} score={:.6}",
                chunk["status"].as_str().unwrap_or(""),
                chunk["archive_slug"].as_str().unwrap_or(""),
                chunk["relative_path"].as_str().unwrap_or(""),
                chunk["byte_start"],
                chunk["byte_end"],
                chunk["score"].as_f64().unwrap_or(0.0)
            ));
            for line in splitlines(chunk["snippet"].as_str().unwrap_or("")) {
                lines.push(format!("  {line}"));
            }
        }
        if let Some(most) = limits.answer_bytes.filter(|_| left_out > 0) {
            lines.push(format!(
                "[limit] hits left out: {left_out} (context_pull.max_answer_bytes allows {most})"
            ));
        }
        if lines.is_empty() {
            String::new()
        } else {
            lines.join("\n") + "\n"
        }
    };
    let out = match limits::fit(limits, total, render) {
        Ok(out) => out,
        Err(reason) => return Ok(Some(Err(reason))),
    };
    let stderr = if request.library {
        VEC_NOTICE.into()
    } else if connection.vec_available {
        String::new()
    } else {
        format!(
            "sqlite-vec unavailable, FTS5-only mode: {}\n",
            connection.vec_reason
        )
    };
    let code = i32::from(only_outdated && limits.fail_when_only_outdated);
    Ok(Some(Ok((code, out.into_bytes(), stderr.into_bytes()))))
}
fn splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        ) {
            lines.push(&s[start..index]);
            start = index + c.len_utf8();
            // Python str.splitlines treats CRLF as one boundary.
            if c == '\r' && chars.next_if(|(_, next)| *next == '\n').is_some() {
                start += 1;
            }
        }
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}
fn indented_len(s: &str) -> usize {
    let lines = splitlines(s);
    if lines.is_empty() {
        2
    } else {
        lines.iter().map(|s| s.len() + 2).sum::<usize>() + lines.len() - 1
    }
}

fn python_int_repr(value: &str) -> String {
    let mut quoted = crate::executor_execute::repr(value);
    // Unicode 16 additions were unassigned (and therefore escaped by repr) in Python 3.12.
    for c in value.chars().filter(|c| {
        matches!(*c as u32,
        0x10d40..=0x10d49 | 0x116d0..=0x116e3 | 0x11bf0..=0x11bf9
        | 0x16130..=0x16139 | 0x16d70..=0x16d79 | 0x1ccf0..=0x1ccf9 | 0x1e5f1..=0x1e5fa)
    }) {
        quoted = quoted.replace(c, &format!("\\U{:08x}", c as u32));
    }
    quoted
}
pub(super) fn python_k(value: &str) -> Option<Option<i64>> {
    let value = value.trim_matches(char::is_whitespace);
    let (negative, value) = if let Some(v) = value.strip_prefix('-') {
        (true, v)
    } else {
        (false, value.strip_prefix('+').unwrap_or(value))
    };
    let mut text = String::new();
    let mut digit = false;
    for c in value.chars() {
        if c == '_' {
            if !digit {
                return None;
            }
            digit = false;
        } else {
            text.push(char::from(
                b'0' + if matches!(c as u32, 0x10d40..=0x10d49 | 0x116d0..=0x116e3
                    | 0x11bf0..=0x11bf9 | 0x16130..=0x16139 | 0x16d70..=0x16d79
                    | 0x1ccf0..=0x1ccf9 | 0x1e5f1..=0x1e5fa)
                {
                    return None;
                } else {
                    crate::python_decimal::decimal_digit(c)? as u8
                },
            ));
            digit = true;
        }
    }
    // CPython limits decimal conversion to 4300 digits, excluding underscores/sign.
    if !digit || text.len() > 4300 {
        return None;
    }
    if negative {
        text.insert(0, '-');
    }
    Some(text.parse::<i64>().ok())
}

#[cfg(test)]
mod splitlines_tests {
    use super::{indented_len, splitlines};

    #[test]
    fn python_splitlines_fixture() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/y-e8-crlf.json")).unwrap();
        for row in fixture["cases"].as_array().unwrap() {
            let input = row["input"].as_str().unwrap();
            let expected: Vec<String> = serde_json::from_value(row["lines"].clone()).unwrap();
            assert_eq!(splitlines(input), expected, "{}", row["name"]);
            assert_eq!(
                indented_len(input),
                row["indented_len"].as_u64().unwrap() as usize,
                "budget: {}",
                row["name"]
            );
        }
    }
}
