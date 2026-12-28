//! A resume goes through the same declarations again: the saved job may not carry over what they
//! refuse today, and what they give today does not change what the job was.
use super::run::{AGENT, Run, full_brief};
use serde_json::{Value, json};

const BANNER: &str = "[RESUME] job_id=saved allow_harness_self_modify=False\n";
const WRITER: &str = "@contextmanager
def writer_scope(root):
    record('enter')
    try:
        yield
    finally:
        record('exit')
def pre_execute(args, root):
    record('pre_execute')
";

#[test]
fn a_resume_does_not_take_over_another_agent() {
    let missing = "no definition for target agent";
    let changed = "resume target agent changed; refusing resume";
    let retired = "def validate_brief(*args):\n    return {'target_agent': 'retired-agent'}\n";
    for (name, saved, options, hook, line) in [
        (
            "its definition is gone",
            "operation.implement",
            false,
            "",
            format!("{missing} 'offline-agent'"),
        ),
        (
            "the check of the brief names another",
            "operation.implement",
            false,
            retired,
            format!("{missing} 'retired-agent'"),
        ),
        (
            "another agent",
            "previous-agent",
            true,
            "",
            changed.to_owned(),
        ),
        (
            "an alias",
            "codex-final-reviewer",
            true,
            "",
            changed.to_owned(),
        ),
        (
            "an alias without saved options",
            "codex-final-reviewer",
            false,
            "",
            changed.to_owned(),
        ),
    ] {
        let run = Run::agent();
        if name.starts_with("an alias") {
            run.home
                .write("brief.json", r#"{"expanded_goal": "offline fixture"}"#);
        } else if name == "its definition is gone" {
            std::fs::remove_file(run.home.root.join(AGENT)).unwrap();
        }
        run.hooks(&format!("{WRITER}{hook}"));
        let run = run.resumed(|job, _| {
            job["target_agent"] = json!(saved);
            if !options {
                job["dispatch_options_json"] = Value::Null;
            }
        });
        let before = run.home.jobs();
        let left = run.start();
        let line = format!("[mir_executor] DispatchBrief error: {line}\n");
        assert_eq!(
            (left.code, &*left.stdout, &*left.stderr),
            (1, BANNER, &*line),
            "{name}"
        );
        // It is judged after the check of the brief, so the writer was let in.
        assert_eq!(left.events, ["enter", "pre_execute", "exit"], "{name}");
        assert!(left.asked.is_empty(), "{name}");
        assert_eq!(left.jobs, before, "{name}");
    }
}

#[test]
fn a_resume_runs_with_what_was_saved() {
    let mut run = Run::agent().resumed(|job, options| {
        options["model"] = json!("saved-model");
        options["reasoning_effort"] = json!("low");
        job["target_agent"] = json!("offline-agent");
    });
    run.hooks("");
    let left = run.start();
    let (asked, _) = left.completed("the saved job");
    assert_eq!([&asked["model"], &asked["effort"]], ["saved-model", "low"]);
    run.args[2] = "unknown".into();
    let left = run.start();
    let line = "[mir_executor] resume requires an existing job with a dispatch_brief_path\n";
    assert_eq!((left.code, &*left.stderr), (1, line), "an unknown job");
    assert_eq!((left.asked.len(), left.jobs.len()), (1, 1));
}

#[test]
fn a_resume_refuses_saved_arguments_that_are_no_list_of_texts() {
    for (saved, line) in [
        (json!({"exec": 1}), "stored codex_args must be a list"),
        (json!("exec"), "stored codex_args must be a list"),
        (json!(["exec", 1]), "stored codex_args must contain strings"),
    ] {
        let run = Run::agent().resumed(|_, _| ());
        // The registry writes only a list of texts, so the damage is done from outside.
        rusqlite::Connection::open(run.home.root.join("tasks/jobs.db"))
            .unwrap()
            .execute("UPDATE jobs SET codex_args=?", [saved.to_string()])
            .unwrap();
        run.hooks("");
        let left = run.start();
        assert_eq!(
            (left.code, &*left.stderr),
            (1, &*format!("[mir_executor] {line}\n")),
            "{saved}"
        );
        assert!(left.asked.is_empty(), "{saved}");
    }
}

#[test]
fn a_declared_resume_fills_what_the_job_lacks() {
    for saved in ["absent", "empty", "present"] {
        let run = Run::agent();
        run.declare(json!({"brief_profile": {"name": "base_v1"},
            "brief_controls": {"mode": "resume_fill"},
            "verifier_aliases": {"configuration_root": "initial"}}));
        run.home
            .write("brief.json", &full_brief("offline fixture").to_string());
        let run = run.resumed(|_, options| {
            for key in ["allow_paths", "verify_cmds"] {
                match saved {
                    "absent" => drop(options.as_object_mut().unwrap().remove(key)),
                    "empty" => options[key] = json!([]),
                    _ => (),
                }
            }
        });
        let left = run.start();
        left.completed(saved);
        assert_eq!(run.home.read("code.txt"), "delegated change\n", "{saved}");
    }
}

#[test]
fn a_resume_renders_the_saved_instruction() {
    for (name, words, text) in [
        ("a text", json!(["offline fixture"]), "offline fixture"),
        ("none, so the goal", json!([]), "the goal of the brief"),
        (
            "a command",
            json!(["exec", "--model", "fixture", "  resumed caf\u{e9}  "]),
            "  resumed caf\u{e9}  ",
        ),
    ] {
        let run = Run::agent();
        run.declare(json!({"brief_profile": {"name": "execution_v1"},
            "brief_controls": {"mode": "execution_subset"},
            "verifier_aliases": {"configuration_root": "target"},
            "target_admission": {"family": {"mode": "alias_map", "aliases": {},
                "unknown": {"kind": "ValueError", "message": "unknown"}}}}));
        let mut brief = full_brief("the goal of the brief");
        brief["tdd_change_refs"] = json!(["tasks/tdd.json#fixture"]);
        let place = "tasks/dispatch/task/slice.json";
        run.home.write(place, &brief.to_string());
        let file = run.home.root.join(place);
        let run = run.resumed(|job, options| {
            options["dispatch_brief"] = json!(file);
            job["dispatch_brief_path"] = json!(file);
            job["change_id"] = json!("fixture");
            job["codex_args"] = words.clone();
        });
        let left = run.start();
        let (asked, _) = left.completed(name);
        assert_eq!(asked["text"], text, "{name}");
        let brief = asked["brief"].as_str().unwrap();
        let step = format!("## Active step instruction\n\n{}\n", text.trim());
        assert!(brief.contains(&step), "{name}: {brief}");
    }
}

#[test]
fn a_resume_is_judged_by_the_declarations_of_today() {
    let bound = "DispatchBrief error: delegated input exceeds 4 bytes (15); refusing rather than \
                 truncating";
    let family = json!({"target_admission": {"family": {"mode": "reject", "failure": {
        "kind": "ValueError", "message": "Family {family_repr} is unavailable."}}}});
    let input = json!({"brief_profile": {"name": "base_v1", "input_bound": "expanded_goal"},
        "job_identity": {"name": "codex_mcp_v1", "package": "sample", "package_version": "1.0"}});
    for (name, policy, limit, line) in [
        ("the bound", &input, 4096, ""),
        ("a narrower bound", &input, 4, bound),
        (
            "the family",
            &family,
            4096,
            "resume root error: Family 'sample' is unavailable.",
        ),
    ] {
        let run = Run::agent();
        run.configure(json!({"input_limit_bytes": limit}));
        run.declare(policy.clone());
        run.home
            .write("brief.json", &full_brief("offline fixture").to_string());
        let run = run.resumed(|job, _| {
            if name == "the family" {
                job["family"] = json!("sample");
            }
        });
        let left = run.start();
        if line.is_empty() {
            left.completed(name);
        } else {
            assert_eq!(left.stderr, format!("[mir_executor] {line}\n"), "{name}");
            assert_eq!((left.code, left.asked.len()), (1, 0), "{name}");
            assert_eq!(left.jobs[0]["status"], "failed", "{name}");
        }
        // The job keeps the identity that it had: none.
        assert_eq!(left.jobs[0]["identity_json"], Value::Null, "{name}");
    }
}
