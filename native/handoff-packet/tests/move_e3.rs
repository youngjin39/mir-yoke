#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use memory_readers::Case;
use serde_json::{Value, json};
use std::fs;

const START: &str = "<!-- mir:generated:start -->\n";
const END: &str = "\n<!-- mir:generated:end -->\n";

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/e3.json")).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn render(t: &Case, args: &[&str]) -> Value {
    t.run(&json!([&["memory", "render"][..], args].concat()))
}

/// The map without the rows of the paths in `out`, which each stand in one row.
fn map(data: &Value, out: &Value) -> String {
    let mut rows: Vec<_> = data["rows"].as_array().unwrap().iter().map(text).collect();
    if out == "all" {
        rows = vec![text(&data["empty"])];
    }
    for path in out.as_array().into_iter().flatten() {
        let (cell, before) = (format!(" | {} | ", text(path)), rows.len());
        rows.retain(|row| !row.contains(&cell));
        assert_eq!(rows.len() + 1, before, "{path}");
    }
    text(&data["head"]).to_owned() + &rows.join("\n")
}

fn block(body: &str) -> String {
    format!("{START}{body}{END}")
}

#[test]
fn ninth_prefix_is_not_dropped() {
    let data = fixture();
    let t = Case::new(&data, &json!({}), |_, _| ());
    let nine: Vec<_> = data["nine"].as_array().unwrap().iter().map(text).collect();
    for count in [8, 9] {
        let mut args = vec!["--target", "memory-map"];
        for prefix in &nine[..count] {
            args.extend(["--exclude-path", prefix]);
        }
        let out = json!(data["nine_out"].as_array().unwrap()[..count]);
        let want = json!([0, block(&map(&data, &out)), ""]);
        assert_eq!(render(&t, &args), want, "{count} prefixes");
    }
}

#[test]
fn a_prefix_is_literal_text() {
    let data = fixture();
    let mut t = Case::new(&data, &json!({}), |_, _| ());
    let before = t.files();
    for case in data["cases"].as_array().unwrap() {
        let args: Vec<_> = case["argv"].as_array().unwrap().iter().map(text).collect();
        let body = map(&data, &case["out"]) + "\n\n" + text(&data["lessons"]);
        assert_eq!(
            render(&t, &args),
            json!([0, block(&body), ""]),
            "{}",
            case["id"]
        );
    }
    assert!(t.files() == before, "a dry run wrote");
}

#[test]
fn only_the_map_loses_rows() {
    let data = fixture();
    let t = Case::new(&data, &json!({}), |_, _| ());
    let whole = map(&data, &json!([]));
    let less = map(&data, &json!(["vendor/readme.md"]));
    let lessons = text(&data["lessons"]);
    let out = t.project().join("out.md");
    for (target, map) in [("memory-map", true), ("lessons", false), ("all", true)] {
        for (args, rows) in [
            (&["--exclude-path", "vendor/"][..], &less),
            (&[][..], &whole),
        ] {
            let mut sections = vec![];
            if map {
                sections.push(rows.as_str());
            }
            if target != "memory-map" {
                sections.push(lessons);
            }
            let want = block(&sections.join("\n\n"));
            let args = [&["--target", target, "--output-path", "out.md"][..], args].concat();
            assert_eq!(render(&t, &args), json!([0, want, ""]), "{target}");
            assert!(!out.exists(), "{target}: a dry run wrote");
            let args = [&["--apply"][..], &args[..]].concat();
            let applied = json!([0, "render applied \u{2192} out.md\n", ""]);
            // With markers their inside is replaced, without them a block is appended.
            let old = format!("before\n{START}old{END}after");
            for (old, new) in [
                (old, format!("before\n{want}after")),
                ("no marker\n".into(), format!("no marker\n\n\n{want}")),
            ] {
                fs::write(&out, old).unwrap();
                assert_eq!(render(&t, &args), applied, "{target}");
                assert_eq!(fs::read_to_string(&out).unwrap(), new, "{target}");
            }
            fs::remove_file(&out).unwrap();
        }
    }
}

#[test]
fn usage_help_and_errors_are_those_of_argparse() {
    let data = fixture();
    let t = Case::new(&data, &json!({}), |_, _| ());
    assert_eq!(render(&t, &["--help"]), data["help"]);
    for case in data["errors"].as_array().unwrap() {
        let args: Vec<_> = case["argv"].as_array().unwrap().iter().map(text).collect();
        assert_eq!(render(&t, &args), case["want"], "{args:?}");
    }
}
