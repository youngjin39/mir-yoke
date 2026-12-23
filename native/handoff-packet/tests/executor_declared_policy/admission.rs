//! Which repository a run may work in, as the project declares it, and whose rules count when a
//! run of one home works in another.
use super::{
    executor_home::{Home, PYTHON},
    run::{CONFIG, HEAD, Run, full_brief, lines, shown},
};
use serde_json::{Value, json};
use std::fs;

fn error(message: &str) -> Value {
    json!({"kind": "ValueError", "message": message})
}

/// A rule that knows the family `sample`.
fn family(mode: &str, more: Value) -> Value {
    let mut rule = json!({"mode": mode, "aliases": {"sample": "."},
        "unknown": error("Unknown family {family_repr}; known: {known}."),
        "root_conflict": error("{family_repr} resolves to {family_root}, not {requested_root}")});
    for (key, value) in more.as_object().unwrap() {
        rule[key] = value.clone();
    }
    json!({"family": rule})
}

#[test]
fn a_family_is_resolved_or_refused_as_declared() {
    let reject = |failure: Value| json!({"family": {"mode": "reject", "failure": failure}});
    let unavailable =
        |failure: Value| family("alias_map", json!({"aliases": {}, "unavailable": failure}));
    let exit = json!({"kind": "SystemExit", "message": "1", "stderr": "no {family_repr} here\n"});
    let exit_text = "no 'sample' here\n[mir_executor] SystemExit: 1\n";
    let import = json!({"kind": "ImportError", "message": "No resolver."});
    let rows = [
        ("no family", reject(error("never")), None, None),
        (
            "refused",
            reject(error("Family {family_repr} is unavailable.")),
            Some("sample"),
            Some("argument parse error: Family 'sample' is unavailable."),
        ),
        (
            "refused as an exit",
            reject(exit.clone()),
            Some("sample"),
            Some(exit_text),
        ),
        (
            "an alias",
            family("alias_map", json!({})),
            Some("sample"),
            None,
        ),
        (
            "an alias in another spelling",
            family(
                "alias_map",
                json!({"aliases": {"sample-project": "."},
                "normalization": "lower_underscores"}),
            ),
            Some("SAMPLE_PROJECT"),
            None,
        ),
        (
            "an alias between spaces",
            family("alias_map", json!({"normalization": "strip_lower"})),
            Some(" SAMPLE "),
            None,
        ),
        (
            "an exact alias",
            family("alias_map", json!({})),
            Some("SAMPLE"),
            Some("argument parse error: Unknown family 'SAMPLE'; known: sample."),
        ),
        (
            "an unknown family with a text for its key error",
            family(
                "alias_map",
                json!({"unknown": error("Unknown: {key_error}"),
                "unknown_key_error": "no {family_repr}, only {known}"}),
            ),
            Some("missing'\u{e9}"),
            Some("argument parse error: Unknown: 'no \"missing\\'\u{e9}\", only sample'"),
        ),
        (
            "no resolver, as an exit",
            unavailable(exit),
            Some("sample"),
            Some(exit_text),
        ),
        (
            "no resolver, as an import error",
            unavailable(import),
            Some("sample"),
            Some("ImportError: No resolver."),
        ),
        (
            "the family of this repository",
            family("require_current", json!({})),
            Some("sample"),
            None,
        ),
        (
            "the family of another repository",
            family("require_current", json!({"aliases": {"sample": "other"}})),
            Some("sample"),
            Some("argument parse error: 'sample' resolves to <root>/other, not <root>"),
        ),
    ];
    for (name, admission, family, refusal) in rows {
        let mut run = Run::direct();
        run.declare(json!({"target_admission": admission}));
        if let Some(family) = family {
            run.arg(&["--family", family]);
        }
        let left = run.start();
        match refusal {
            None => drop(left.completed(name)),
            // The declared text stands before the line of the program.
            Some(line) if line == exit_text => {
                assert_eq!((left.code, &*left.stderr), (1, exit_text), "{name}");
                assert!(left.asked.is_empty() && left.jobs.is_empty(), "{name}");
            }
            Some(line) => left.refused(
                name,
                &line
                    .replace("<root>/other", &shown(&run.home.root.join("other")))
                    .replace("<root>", &shown(&run.home.root)),
            ),
        }
    }
}

#[test]
fn a_family_is_judged_before_the_brief() {
    let unknown = "Unknown family 'missing'; known: sample.";
    let unbound = "DispatchBrief error: DispatchBrief path must match its resume_state_ref";
    for (name, line) in [("missing", unknown), ("sample", unbound)] {
        let mut run = Run::delegated();
        run.declare(json!({"brief_profile": {"name": "execution_v1"},
            "brief_controls": {"mode": "execution_subset"},
            "verifier_aliases": {"configuration_root": "target"},
            "target_admission": family("alias_map", json!({}))}));
        run.home
            .write("brief.json", &full_brief("offline fixture").to_string());
        run.arg(&["--family", name]);
        run.start()
            .refused(name, &format!("argument parse error: {line}"));
    }
}

#[test]
fn a_run_starts_at_the_root_of_the_repository_it_works_in() {
    let rule = json!({"repository_local": error("Run from the target repository Git root.")});
    let line = "argument parse error: Run from the target repository Git root.";
    let alias = family("alias_map", json!({}));
    for (name, admission, place, refusal) in [
        ("the root", &rule, ".", None),
        ("a folder below", &rule, "below", Some(line)),
        ("another repository", &rule, "other", Some(line)),
        (
            "an alias from another repository",
            &alias,
            "other",
            Some("argument parse error: 'sample' resolves to <root>, not <other>"),
        ),
    ] {
        let mut run = Run::direct();
        let mut admission = admission.clone();
        if name.starts_with("an alias") {
            admission["family"]["aliases"]["sample"] = json!(run.home.root);
            run.arg(&["--family", "sample"]);
        }
        // The home of the program is the place that the run names; it is started in the root.
        run.declare(json!({"target_admission": admission}));
        let config = run.home.read(CONFIG);
        let other = if place == "." {
            run.home.root.clone()
        } else {
            run.home.root.join(place)
        };
        run.home.write(&format!("{place}/{CONFIG}"), &config);
        if place == "other" {
            run.home.git(&["init", "--quiet", "other"]);
        }
        run.owner = Some(other.clone());
        run.arg(&["--repo-root", place]);
        let left = run.start();
        match refusal {
            None => drop(left.completed(name)),
            Some(line) => left.refused(
                name,
                &line
                    .replace("<other>", &shown(&other))
                    .replace("<root>", &shown(&run.home.root)),
            ),
        }
    }
}

/// A run of one home whose family is another home. The provider and the run stay in the first.
pub fn cross(more: Value) -> (Run, Home) {
    let (mut run, target) = (Run::direct(), Home::new());
    let mut policy = json!({"target_admission": family("alias_map",
        json!({"aliases": {"sample": target.root}, "root_conflict": null}))});
    policy["target_admission"]["family"]
        .as_object_mut()
        .unwrap()
        .remove("root_conflict");
    for (key, value) in more.as_object().unwrap() {
        policy[key] = value.clone();
    }
    run.declare(policy);
    run.arg(&["--family", "sample"]);
    // The hooks of the target are Python.
    run.env
        .push(("MIR_EXECUTOR_PYTHON", PYTHON.clone().into_os_string()));
    (run, target)
}

/// A host that may not start: its digest is wrong.
fn host(hook: &str) -> Value {
    json!({"executable": "host", "argv": [], "sha256": "0".repeat(64), "hooks": [hook]})
}

pub fn computed(source: &str, hook: &str) -> String {
    let (head, tail) = hook.rsplit_once('_').unwrap();
    let source = source.replace(hook, "kept_export");
    format!("{source}globals()['{head}' + '_{tail}'] = kept_export\n")
}

const WRITER: &str = "@contextmanager
def writer_scope(root):
    assert not (root / 'tasks/jobs.db').exists()
    record(['enter', str(root.resolve())])
    try:
        yield
    finally:
        record(['exit', (root / 'tasks/jobs.db').exists()])
";
pub const EVENTS: &str = "def on_job_event(event, payload):\n    record(event)\n";

#[test]
fn the_hooks_and_the_job_belong_to_the_selected_repository() {
    // The host that the first home declares would refuse to start, so it was not started.
    for (hook, late) in [
        (None, false),
        (Some("writer_scope"), false),
        (Some("writer_scope"), true),
        (Some("on_job_event"), false),
        (Some("on_job_event"), true),
    ] {
        let name = format!("{hook:?}, computed {late}");
        let (run, target) = cross(match hook {
            Some(hook) => json!({"hooks": host(hook)}),
            None => json!({}),
        });
        let (mut writer, mut events) = (WRITER.to_owned(), EVENTS.to_owned());
        if late {
            writer = computed(WRITER, "writer_scope");
            events = computed(EVENTS, "on_job_event").replace("kept_export", "other_export");
        }
        target.local(&format!("{HEAD}{writer}{events}"));
        let left = run.start();
        assert_eq!(left.code, 0, "{name}: {left:?}");
        assert_eq!(left.asked[0]["cwd"], json!(run.home.root), "{name}");
        assert!(left.jobs.is_empty(), "{name}");
        assert_eq!(target.jobs().len(), 1, "{name}");
        assert_eq!(
            lines(&target, "events"),
            [
                json!(["enter", target.root]),
                json!("job_inserted"),
                json!(["exit", true])
            ],
            "{name}"
        );
    }
}

#[test]
fn what_the_first_home_declares_counts_in_the_selected_repository_too() {
    let route = json!({"source": "codex", "criteria": "declared", "backend": "policy",
        "sandbox": "read_only", "invalid_lock": "empty"});
    for (more, hook) in [
        (json!({}), "pre_execute"),
        (json!({"agent_route": route}), "resolve_agent_route"),
    ] {
        for late in [false, true] {
            let (run, target) = cross(more.clone());
            let source = format!("def {hook}(*args):\n    record('ran')\n");
            let source = if late {
                computed(&source, hook)
            } else {
                source
            };
            target.local(&format!("{HEAD}{source}"));
            let left = run.start();
            left.refused(
                &format!("{hook}, computed {late}"),
                &format!(
                    "native local policy configuration error: {hook} is also present in local.py"
                ),
            );
            assert!(target.jobs().is_empty() && !target.has("events"), "{hook}");
            assert_eq!(target.has("imported"), late, "{hook}");
        }
    }
}

#[test]
fn the_first_home_judges_the_selected_repository() {
    let rule = |more: Value| {
        let mut rule =
            json!({"repository_local": error("Not its root."), "authorize_target": true});
        for (key, value) in more.as_object().unwrap() {
            rule[key] = value.clone();
        }
        json!({"target_admission": rule})
    };
    for alias in [false, true] {
        let (mut run, target) = (Run::direct(), Home::new());
        if alias {
            run.declare(rule(family(
                "alias_map",
                json!({"aliases": {"sample": target.root}}),
            )));
            run.arg(&["--family", "sample"]);
        } else {
            run.declare(rule(json!({})));
            run.arg(&["--repo-root", &shown(&target.root)]);
        }
        let prefix = if alias { "argument parse error: " } else { "" };
        run.start().refused(
            &format!("alias {alias}"),
            &format!(
                "{prefix}authorize_target refused {}: ValueError: Not its root.",
                shown(&target.root)
            ),
        );
        assert!(target.jobs().is_empty());
    }
}

#[test]
fn only_a_declared_admission_lets_a_delegated_run_into_another_repository() {
    let (mut run, target) = (Run::delegated(), Home::new());
    run.declare(
        json!({"agent_route": {"source": "codex", "criteria": "declared",
        "backend": "policy", "sandbox": "read_only", "invalid_lock": "empty"}}),
    );
    run.arg(&["--repo-root", &shown(&target.root)]);
    let trace = run.home.root.join("trace");
    run.env
        .push(("MIR_EXECUTOR_DECLINE_TRACE", trace.clone().into()));
    let left = run.start();
    assert_eq!((left.code, &*left.stdout, &*left.stderr), (64, "", ""));
    assert!(left.asked.is_empty() && target.jobs().is_empty());
    let trace = fs::read_to_string(trace).unwrap();
    assert!(
        trace.trim_end().ends_with(": execute home/root mismatch"),
        "{trace}"
    );
}

#[test]
fn a_broken_configuration_without_a_policy_is_read_after_the_hook() {
    let run = Run::direct();
    run.home.write(CONFIG, "{broken");
    run.hooks("def pre_execute(args, root):\n    record('ran')\n");
    let left = run.start();
    assert_eq!((left.code, &left.events[..]), (1, &[json!("ran")][..]));
    assert!(left.asked.is_empty() && left.jobs.is_empty(), "{left:?}");
}
