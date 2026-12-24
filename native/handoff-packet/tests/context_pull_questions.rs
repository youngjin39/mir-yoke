//! What a person or an agent gets from `mir context pull` for a Korean question, for a path
//! without a match and for bad arguments, and that the prompt hook goes along with it.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use handoff_packet::mir_core::context::profile_task_context::build_profile_task_context;
use memory_readers::Case;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write as _,
    process::{Command, Stdio},
};

const ARCHITECTURE: &str = "architecture docs/plan.md";

fn project() -> (Value, Case) {
    let text = include_str!("fixtures/context-pull-questions.json");
    let data = serde_json::from_str(text).unwrap();
    let case = Case::new(&data, &json!({}), |_, _| ());
    (data, case)
}

/// Kind and path of each selected reference.
fn selected(context: &Value) -> Vec<String> {
    let refs = context["selected_refs"].as_array().unwrap().iter();
    refs.map(|r| {
        format!(
            "{} {}",
            r["kind"].as_str().unwrap(),
            r["path"].as_str().unwrap()
        )
    })
    .collect()
}

/// The same from the answer of a pull, in text or in JSON.
fn shown(answer: &str) -> Vec<String> {
    match serde_json::from_str::<Value>(answer) {
        Ok(answer) => selected(&answer["repository_context"]),
        Err(_) => {
            let refs = answer
                .lines()
                .filter_map(|l| l.strip_prefix("[context-ref] "));
            refs.map(str::to_owned).collect()
        }
    }
}

/// The prompt hook of the project.
fn hook(case: &Case, prompt: &str) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_project-hooks"))
        .arg("prompt-submit")
        .env_clear()
        .env("CLAUDE_PROJECT_DIR", case.project())
        .current_dir(case.project())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let event = json!({ "prompt": prompt }).to_string();
    let mut input = child.stdin.take().unwrap();
    input.write_all(event.as_bytes()).unwrap();
    drop(input);
    case.outcome(child.wait_with_output().unwrap())
}

/// Path and class of each stored document.
const STORED: &str = "SELECT group_concat(line, ', ') FROM (SELECT a.slug || ':' || relative_path
    || ' ' || coalesce(doc_category, '-') || ' ' || coalesce(layer, '-') || ' ' || d.status line
    FROM external_documents d JOIN external_archives a ON a.id = d.archive_id
    ORDER BY a.id, relative_path)";

/// Runs the steps of one case, as the recipe of the case file says.
fn play(name: &str) {
    let (data, case) = project();
    for (i, step) in data["steps"][name].as_array().unwrap().iter().enumerate() {
        let id = format!("{name}, step {}", i + 1);
        for (path, text) in step["write"].as_object().into_iter().flatten() {
            let path = case.project().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            match text.as_str() {
                Some(text) => fs::write(path, text).unwrap(),
                None => fs::remove_file(path).unwrap(),
            }
        }
        if let Some(sql) = step["sql"].as_str() {
            Connection::open(&case.db)
                .unwrap()
                .execute_batch(sql)
                .unwrap();
        }
        let mut out = match step["prompt"].as_str() {
            Some(prompt) => hook(&case, prompt),
            None => case.run(&step["argv"]),
        };
        if step["prompt"].is_string() && step["refs"].is_array() {
            let line = out[1].as_str().unwrap();
            let query = line.split('"').nth(1).expect(line);
            out = case.run(&json!(["context", "pull", query]));
        }
        let answer = out[1].as_str().unwrap();
        for (check, wanted) in step.as_object().unwrap() {
            match check.as_str() {
                "out" => assert_eq!(out, *wanted, "{id}"),
                "refs" => assert_eq!(json!(shown(answer)), *wanted, "{id}: {out}"),
                "json" => {
                    let answer: Value = serde_json::from_str(answer).expect(&id);
                    assert_eq!(out[0], 0, "{id}");
                    for (field, wanted) in wanted.as_object().unwrap() {
                        assert_eq!(answer[field], *wanted, "{id}: {field}");
                    }
                }
                "hits" => {
                    let answer: Value = serde_json::from_str(answer).expect(&id);
                    let name = |hit: &Value| {
                        let [archive, path] = ["archive_slug", "relative_path"].map(|k| &hit[k]);
                        format!("{}:{}", archive.as_str().unwrap(), path.as_str().unwrap())
                    };
                    let hits: Vec<_> = answer["chunks"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(name)
                        .collect();
                    assert_eq!(json!(hits), *wanted, "{id}: {}", step["argv"]);
                }
                "stored" => {
                    let c = Connection::open(&case.db).unwrap();
                    let stored: String = c.query_row(STORED, [], |r| r.get(0)).unwrap();
                    assert_eq!(json!(stored), *wanted, "{id}");
                }
                "vector tables" => {
                    let c = Connection::open(&case.db).unwrap();
                    let sql = "SELECT count(*) FROM sqlite_master WHERE name='external_chunks_vec'";
                    let tables: i64 = c.query_row(sql, [], |r| r.get(0)).unwrap();
                    assert_eq!(json!(tables), *wanted, "{id}");
                }
                "id" | "argv" | "prompt" | "write" | "sql" => (),
                other => panic!("{id}: {other}"),
            }
        }
    }
}

#[test]
fn a_korean_word_names_its_group_with_and_without_a_particle() {
    let (data, case) = project();
    let refs = |question: &str| {
        let context = build_profile_task_context(case.project(), question, &[], "normal");
        selected(&context.unwrap().to_value())
    };
    let mut count = 0;
    for (group, entry) in data["words"].as_object().unwrap() {
        let mut wanted = vec![ARCHITECTURE.to_owned()];
        let of_group = entry["refs"].as_array().unwrap().iter();
        wanted.extend(of_group.map(|r| r.as_str().unwrap().to_owned()));
        for word in entry["words"].as_array().unwrap() {
            let [alone, with_particle, english] = [0, 1, 2].map(|i| word[i].as_str().unwrap());
            assert!(with_particle.starts_with(alone) && with_particle != alone);
            for question in [alone, with_particle] {
                assert_eq!(refs(question), wanted, "{group}: {english}, {question}");
            }
            count += 1;
        }
        for list in ["later", "joined"] {
            for word in entry[list].as_array().unwrap() {
                assert_eq!(refs(word.as_str().unwrap()), wanted, "{group}: {word}");
            }
        }
    }
    assert_eq!(count, 22);
    for row in data["no group"].as_array().unwrap() {
        let question = row[0].as_str().unwrap();
        assert_eq!(refs(question), [ARCHITECTURE], "{}", row[1]);
    }
}

#[test]
fn a_korean_question_shows_the_references_of_its_group() {
    play("a korean question");
}

#[test]
fn the_prompt_hook_keeps_korean_words_of_two_syllables() {
    play("a prompt of short korean words");
}

#[test]
fn an_empty_path_scope_says_so() {
    play("an empty path scope");
}

#[test]
fn a_path_finds_the_documents_of_every_archive_in_the_project() {
    play("archives of other folders");
    play("the project is one archive");
}

#[test]
fn a_store_without_archives_gets_no_vector_table() {
    play("nothing to sync");
}

#[test]
fn a_bad_argument_is_refused_by_name() {
    play("bad arguments");
}
