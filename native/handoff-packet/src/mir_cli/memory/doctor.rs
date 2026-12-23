//! The vector part of `memory doctor`. Only the console asks for it: frozen cases pin what
//! the library answers.
use super::vector::encode;
use crate::mir_core::memory::{fact_search, fact_vectors::Plan, store};
use serde_json::{Value, json};

/// What the embedding service did with one text; `None` if the configuration enables none.
pub(super) type Service = Option<Result<(), String>>;

/// The service can be slow, so it answers before the inspection takes its lease.
pub(super) fn ask(memory: &Value) -> Service {
    let settings = &memory["embedding"];
    let answer = || match encode(settings, "mir memory doctor") {
        Ok(_) => Ok(()),
        Err(reason) => Err(without_secrets(&reason)),
    };
    (settings["enabled"] == true).then(answer)
}

/// A report is stored and sent on: an address in it loses its user, password and query.
fn without_secrets(reason: &str) -> String {
    let secrets = regex::Regex::new(r"(://)\S*@|\?\S*");
    let masked = secrets.map(|secrets| secrets.replace_all(reason, "$1").into_owned());
    masked.unwrap_or_else(|e| e.to_string())
}

/// Fields and errors of the Python provider in its order, and the fields for missing vectors.
/// These add no error: that provider knows nothing of them.
pub(super) fn check(
    store: &store::Connection,
    memory: &Value,
    service: &Service,
    vector: &mut Value,
    errors: &mut Vec<String>,
) -> rusqlite::Result<()> {
    let (c, settings) = (&store.conn, &memory["embedding"]);
    let count = |of: &str| {
        let sql = format!("SELECT COUNT(*) FROM {of}");
        c.query_row(&sql, [], |r| r.get::<_, i64>(0))
    };
    if memory["vector_mode"] == "off" {
        return Ok(());
    }
    match service {
        None => (),
        Some(Ok(())) => vector["embedding"] = json!("ready"),
        Some(Err(reason)) => {
            vector["embedding"] = json!("unavailable");
            vector["embedding_reason"] = json!(reason);
            // The mode `required` is only valid with a required service.
            if settings["required"] == true {
                errors.push(format!(
                    "required embedding backend is unavailable: {reason}"
                ));
            }
        }
    }
    if memory["vector_mode"] == "required" {
        let unmarked = count("external_documents WHERE vec_indexed_at IS NULL")?;
        let mut rows = 0;
        if let Some(reason) = store.vec_reason() {
            errors.push(format!("required sqlite-vec is unavailable: {reason}"));
        } else if !c.table_exists(None, "external_chunks_vec")? {
            errors.push("required external_chunks_vec table is missing".into());
        } else {
            rows = count("external_chunks_vec")?;
            let chunks = count("external_chunks")?;
            if rows != chunks {
                errors.push(format!(
                    "vector row count {rows} does not match chunk count {chunks}"
                ));
            }
        }
        if unmarked > 0 {
            errors.push(format!(
                "{unmarked} external documents have no vector index evidence"
            ));
        }
        vector["documents_missing_vectors"] = json!(unmarked);
        vector["chunk_rows"] = json!(rows);
    }
    let ready = store.vec_available && vector["embedding"] == "ready";
    vector["status"] = json!(if ready { "ready" } else { "unavailable" });
    if settings["enabled"] == true && store.vec_available {
        let encoder = settings["fingerprint"].as_str().unwrap_or_default().trim();
        let missing = Plan::new(c, encoder, -1)?.missing.len();
        let index = match fact_search::unusable(c, encoder)? {
            _ if missing == 0 => "ready".into(),
            Some(reason) => reason.into(),
            None => format!("{missing} facts have no vector, run 'mir memory backfill-vec'"),
        };
        vector["facts_missing_vectors"] = json!(missing);
        vector["fact_index"] = json!(index);
        let bare = if c.table_exists(None, "external_chunks_vec")? {
            "external_chunks WHERE id NOT IN (SELECT rowid FROM external_chunks_vec_rowids)"
        } else {
            "external_chunks"
        };
        vector["chunks_missing_vectors"] = json!(count(bare)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The console links the extension, so its absence is only seen here.
    #[test]
    fn without_the_extension_the_provider_s_answer_holds() {
        let data = include_str!("../../../tests/fixtures/move/dv.json");
        let data: Value = serde_json::from_str(data).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let options = store::ConnectOptions {
            timeout: None,
            vec_loading: store::VecLoading::Unavailable("synthetic reason"),
        };
        let store = store::connect(&folder.path().join("memory.db"), options).unwrap();
        store::apply_migrations(&store.conn).unwrap();
        let archive = "INSERT INTO external_archives(id,slug,root_path,mode,owner,created_at)
            VALUES (1,'docs','docs','indexed','family:docs','2030-01-01');";
        let marked = "UPDATE external_documents SET vec_indexed_at='then' WHERE id=1;";
        let seed = data["seed"].as_str().unwrap();
        let sql = [archive, seed, marked].concat();
        store.conn.execute_batch(&sql).unwrap();
        let memory = json!({"vector_mode": "required", "embedding":
            {"enabled": true, "required": true, "fingerprint": "synthetic-v1"}});
        let mut vector = json!({"mode": "required", "sqlite_vec": "unavailable",
            "embedding": "disabled", "status": "off"});
        let mut errors = Vec::new();
        check(&store, &memory, &Some(Ok(())), &mut vector, &mut errors).unwrap();
        let want = &data["without_extension"];
        assert_eq!(vector, want["vector"]);
        assert_eq!(json!(errors), want["errors"]);
    }
}
