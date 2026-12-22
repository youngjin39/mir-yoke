//! Configuration and memory defaults for the bootstrap coordinator's library host.
use super::{Error, memory};
use crate::{
    mir_cli::context::{SyncRoute, archive_set, sync_set},
    mir_core::{
        config::loader,
        memory::{external_store::ExternalStore, family::TEMPLATE, store},
    },
};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn config_error(error: loader::ConfigLoadError) -> Error {
    Error::new(error.class, error.message)
}

pub(super) fn load_config(root: &Path, home: &Path) -> Result<Value, Error> {
    loader::load_config(Some(root), home, root)
        .map(|config| config.to_dict())
        .map_err(config_error)
}

pub(super) fn resolve_memory_db(root: &Path, cfg: &Value, home: &Path) -> Result<PathBuf, Error> {
    let config = loader::ResolvedConfig::from_dict(cfg)
        .map_err(|e| config_error(loader::validation_error("ResolvedConfig", cfg, e)))?;
    loader::resolve_memory_db(root, &config, home).map_err(config_error)
}

pub(super) fn abspath(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            part => normalized.push(part.as_os_str()),
        }
    }
    normalized
}

pub(super) fn context_main(
    root: &Path,
    db: &Path,
    home: &Path,
    now: &str,
) -> Result<(i32, String), Error> {
    let cfg = load_config(root, home)?;
    let connection = memory::connect(db)?;
    // ExternalStore uses datetime.isoformat()'s automatic fractional precision.
    let clock = || now.replace(".000000+00:00", "+00:00");
    let store = ExternalStore::new(&connection, &clock)
        .map_err(|e| Error::new(e.kind, e.message))?
        .for_bootstrap();
    // Keep the released template on first bootstrap and its retries. A staged
    // copy already adopted by daily sync must still pass normal family checks.
    let archives = &cfg["memory"]["external_archives"];
    let adopted: bool = connection
        .conn
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM external_archives a
               JOIN json_each(?1) configured ON configured.value ->> 'slug' = a.slug
               WHERE a.owner <> ?2 OR EXISTS(
                 SELECT 1 FROM external_documents d WHERE d.archive_id=a.id AND d.source_slug <> ?3
               )
             )",
            rusqlite::params![archives.to_string(), format!("family:{TEMPLATE}"), TEMPLATE],
            |row| row.get(0),
        )
        .map_err(|e| memory::store_error(store::Error::Sql(e)))?;
    let route = if adopted {
        SyncRoute::Daily
    } else {
        SyncRoute::Bootstrap
    };
    let set = archive_set(&cfg, root, home, route).map_err(|e| Error::new(e.kind, e.message))?;
    sync_set(&store, &cfg, &set, false, || Ok(None)).map_err(|e| Error::new(e.kind, e.message))
}

pub(super) fn run_doctor(root: &Path, db: &Path, home: &Path) -> Result<(i32, Value), Error> {
    crate::mir_cli::memory::run_doctor(root, Some(db), home, std::time::SystemTime::now, |path| {
        crate::mir_core::memory::store::connect(
            path,
            crate::mir_core::memory::store::ConnectOptions {
                timeout: None,
                vec_loading: crate::mir_core::memory::store::VecLoading::Bundled,
            },
        )
    })
    .map_err(|e| Error::new(e.python_class(), e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project() -> tempfile::TempDir {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("docs")).unwrap();
        fs::create_dir(root.join(".mir")).unwrap();
        fs::write(root.join("docs/one.md"), "Sentinel.").unwrap();
        fs::write(root.join(".mir/repo-profile.toml"), "[repo]\nslug='cedar'").unwrap();
        fs::write(
            root.join("harness_a.toml"),
            "[memory]\n[[memory.external_archives]]\nslug='notes'\nroot='docs'\n",
        )
        .unwrap();
        let db = root.join(".mir/staged.db");
        store::apply_migrations(&memory::connect(&db).unwrap().conn).unwrap();
        tmp
    }

    fn identity(db: &Path) -> (String, String) {
        memory::connect(db).unwrap().conn.query_row(
            "SELECT owner,source_slug FROM external_archives a JOIN external_documents d ON a.id=d.archive_id WHERE slug='notes'",
            [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
    }

    #[test]
    fn bootstrap_keeps_template_until_daily_sync() {
        let tmp = project();
        let root = tmp.path();
        let db = root.join(".mir/staged.db");
        let markers = || -> Vec<i64> {
            memory::connect(&db).unwrap().conn.prepare("SELECT rowid FROM external_store_meta WHERE key LIKE 'schema_metadata_version%' ORDER BY rowid").unwrap()
              .query_map([],|r|r.get(0)).unwrap().collect::<Result<_,_>>().unwrap()
        };
        for marker in [3, 5] {
            assert_eq!(context_main(root, &db, root, "fixed").unwrap().0, 0);
            assert_eq!(
                identity(&db),
                ("family:your-harness".into(), "your-harness".into())
            );
            assert_eq!(markers(), [marker - 1, marker]);
        }
        let c = memory::connect(&db).unwrap();
        let store = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
        let cfg = load_config(root, root).unwrap();
        assert_eq!(
            crate::mir_cli::context::do_sync(&store, &cfg, root, root)
                .unwrap()
                .0,
            0
        );
        assert_eq!(identity(&db), ("family:cedar".into(), "cedar".into()));
        assert_eq!(markers(), [4, 5]);
        assert_eq!(context_main(root, &db, root, "fixed").unwrap().0, 0);
        assert_eq!(identity(&db), ("family:cedar".into(), "cedar".into()));
        assert_eq!(markers(), [6, 7]);
    }

    /// The released bytes leave no trace of a changed glob, not even a deleted row.
    #[test]
    fn bootstrap_never_records_a_changed_glob() {
        let tmp = project();
        let root = tmp.path();
        let db = root.join(".mir/staged.db");
        let config = root.join("harness_a.toml");
        let plain = fs::read_to_string(&config).unwrap();
        fs::write(&config, format!("{plain}historical_glob=['docs/one.md']\n")).unwrap();
        memory::connect(&db).unwrap().conn.execute_batch(
            "CREATE TABLE writes(entry TEXT); CREATE TRIGGER seen AFTER INSERT ON external_store_meta
             BEGIN INSERT INTO writes VALUES(NEW.rowid||' '||NEW.key); END",
        ).unwrap();
        let state = || -> (String, String) {
            memory::connect(&db)
                .unwrap()
                .conn
                .query_row(
                    "SELECT (SELECT status FROM external_documents),
                 (SELECT group_concat(entry,',') FROM (SELECT entry FROM writes ORDER BY rowid))",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
        let first = "2 schema_metadata_version:archive:1,3 schema_metadata_version";
        assert_eq!(context_main(root, &db, root, "fixed").unwrap().0, 0);
        assert_eq!(state(), ("expired".into(), first.into()));
        fs::write(&config, plain).unwrap();
        assert_eq!(context_main(root, &db, root, "fixed").unwrap().0, 0);
        let second = "4 schema_metadata_version:archive:1,5 schema_metadata_version";
        assert_eq!(state(), ("active".into(), format!("{first},{second}")));
    }

    #[test]
    fn bootstrap_ignores_unlisted_owners_and_sources() {
        for (owner, source) in [
            ("family:your-harness", None),
            ("catalog", None),
            ("family:other", None),
            ("family:your-harness", Some("catalog")),
        ] {
            let tmp = project();
            let root = tmp.path();
            let db = root.join(".mir/staged.db");
            let c = memory::connect(&db).unwrap();
            c.conn.execute("INSERT INTO external_archives(slug,root_path,mode,glob_include,owner,created_at) VALUES('shelf',?,'indexed','**/*.md',?,'fixed')",rusqlite::params![root.join("shelf").to_str(),owner]).unwrap();
            if let Some(source) = source {
                c.conn.execute("INSERT INTO external_documents(archive_id,relative_path,file_hash,source_slug) VALUES(1,'d.md','old',?)",[source]).unwrap();
            }
            assert_eq!(context_main(root, &db, root, "fixed").unwrap().0, 0);
            assert_eq!(
                identity(&db),
                ("family:your-harness".into(), "your-harness".into()),
                "{owner} {source:?}"
            );
            let unlisted: (String,Option<String>,Option<String>) = c.conn.query_row("SELECT owner,source_slug,last_scanned_at FROM external_archives a LEFT JOIN external_documents d ON a.id=d.archive_id WHERE slug='shelf'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
            assert_eq!(unlisted, (owner.into(), source.map(String::from), None));
        }
    }

    #[test]
    fn bootstrap_completes_partial_adoption() {
        for (sql, expected) in [
            ("UPDATE external_archives SET owner='family:cedar'", "cedar"),
            ("UPDATE external_documents SET source_slug='cedar'", "cedar"),
            (
                "UPDATE external_documents SET source_slug=NULL",
                "your-harness",
            ),
        ] {
            let tmp = project();
            let root = tmp.path();
            let db = root.join(".mir/staged.db");
            assert_eq!(context_main(root, &db, root, "fixed").unwrap().0, 0);
            memory::connect(&db)
                .unwrap()
                .conn
                .execute_batch(sql)
                .unwrap();
            assert_eq!(context_main(root, &db, root, "fixed").unwrap().0, 0);
            assert_eq!(
                identity(&db),
                (format!("family:{expected}"), expected.into()),
                "{sql}"
            );
        }
    }
}
