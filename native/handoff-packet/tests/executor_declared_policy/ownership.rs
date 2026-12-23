//! A rule has one owner. What the project declares, its own hook may not decide as well; what it
//! does not declare stays with its hook.
use super::run::{PACKET, Run, agrees, closed_brief, full_brief};
use serde_json::{Value, json};

/// What a delegated run calls, in this order: the hook, and what it writes down.
const CALLS: [(&str, &str); 14] = [
    ("writer_scope", "writer_enter"),
    ("pre_execute", "pre_execute"),
    ("validate_brief", "validate_brief"),
    ("render_brief", "render_brief"),
    ("resolve_agent_route", "resolve_agent_route"),
    ("job_identity", "job_identity"),
    ("on_job_event", "job_inserted"),
    ("on_job_event", "dispatch_state"),
    ("on_job_event", "dispatch_state"),
    ("after_provider_call", "after_provider_call"),
    ("after_run", "after_run"),
    ("on_job_event", "dispatch_state"),
    ("on_job_event", "dispatch_finalized"),
    ("writer_scope", "writer_exit"),
];

/// A declaration that breaks no rule of its own section, and the hooks that it takes over.
fn declarations() -> Vec<(&'static str, Value, &'static [&'static str])> {
    let failure = json!({"kind": "ValueError", "message": "refused"});
    let route = json!({"source": "codex", "criteria": "declared", "backend": "policy",
        "sandbox": "read_only", "invalid_lock": "empty"});
    let profile = |name: &str| json!({"brief_profile": {"name": name}});
    let host = |hook: &str| {
        json!({"hooks": {"executable": "host", "argv": [], "sha256": "0".repeat(64),
            "hooks": [hook]}})
    };
    vec![
        (
            "target admission",
            json!({"target_admission": {}}),
            &["pre_execute"],
        ),
        (
            "target authorization",
            json!({"target_admission": {"authorize_target": true, "repository_local": failure}}),
            &["authorize_target", "pre_execute"],
        ),
        (
            "verifier aliases",
            json!({"agent_route": route, "verifier_aliases": {"configuration_root": "initial"}}),
            &["pre_execute", "resolve_agent_route"],
        ),
        (
            "brief controls",
            json!({"brief_profile": {"name": "closed_verifier_v2"},
                "brief_controls": {"mode": "brief_owned"}}),
            &["pre_execute", "validate_brief"],
        ),
        (
            "agent route",
            json!({"agent_route": route}),
            &["resolve_agent_route"],
        ),
        (
            "brief profile",
            profile("closed_verifier_v2"),
            &["validate_brief"],
        ),
        (
            "capability profile",
            profile("capability_v1"),
            &["render_brief", "validate_brief"],
        ),
        (
            "execution profile",
            profile("execution_v1"),
            &["render_brief", "validate_brief"],
        ),
        (
            "packet profile",
            profile("development_packet_v1"),
            &["render_brief", "validate_brief"],
        ),
        (
            "job identity",
            json!({"job_identity": {"name": "codex_mcp_v1", "package": "sample",
                "package_version": "1.0"}}),
            &["job_identity"],
        ),
        (
            "scope identity",
            json!({"job_identity": {"name": "scope_capabilities_v1"}}),
            &["job_identity"],
        ),
        (
            "provider output",
            json!({"result_policy": {"provider_output": "sanitize_persisted_text"}}),
            &["after_provider_call"],
        ),
        (
            "attempt artifact",
            json!({"result_policy": {"attempt_artifact": "result_json"}}),
            &["after_run"],
        ),
        ("writer hook", host("writer_scope"), &["writer_scope"]),
        ("event hook", host("on_job_event"), &["on_job_event"]),
    ]
}

/// Hooks that write down that they ran.
fn sources(names: &[&str]) -> String {
    let one = |name: &&str| match *name {
        "writer_scope" => {
            "@contextmanager\ndef writer_scope(root):\n    record('writer_enter')\n    \
             try:\n        yield\n    finally:\n        record('writer_exit')\n"
                .to_owned()
        }
        "on_job_event" => "def on_job_event(event, payload):\n    record(event)\n".to_owned(),
        name => format!("def {name}(*args):\n    record('{name}')\n"),
    };
    names.iter().map(one).collect()
}

fn flows() -> [(&'static str, Run); 3] {
    [
        ("direct", Run::direct()),
        ("delegated", Run::delegated()),
        ("resumed", Run::delegated().resumed(|_, _| ())),
    ]
}

#[test]
fn a_declared_rule_and_its_hook_are_refused_before_the_import() {
    let refused = |name: &str, run: &Run, hook: &str, imported: bool| {
        let left = run.start();
        // A resume that has started the hooks prints the line without the name of the program.
        let line = left.stderr.trim_start_matches("[mir_executor] ");
        let expected = format!(
            "native local policy configuration error: {hook} is also present in local.py\n"
        );
        assert_eq!((left.code, line), (1, &*expected), "{name}");
        assert!(left.asked.is_empty() && left.events.is_empty(), "{name}");
        assert_eq!(run.home.has("imported"), imported, "{name}");
    };
    for (name, policy, hooks) in declarations() {
        for hook in hooks {
            let run = Run::direct();
            run.configure(json!({"development_packet": {"ref_prefixes": ["src/"]}}));
            run.declare(policy.clone());
            run.hooks(&sources(&[hook]));
            refused(&format!("{name}, {hook}"), &run, hook, false);
        }
    }
    // One that is only seen when the module runs, and both in the other flows.
    let computed = "globals()['pre_' + 'execute'] = lambda *args: record('computed')\n";
    for (name, run) in flows() {
        run.declare(json!({"target_admission": {}}));
        run.hooks(computed);
        refused(&format!("{name}, computed"), &run, "pre_execute", true);
    }
    for (name, run) in flows().into_iter().skip(1) {
        run.declare(json!({"target_admission": {}}));
        run.hooks(&sources(&["pre_execute"]));
        refused(name, &run, "pre_execute", false);
    }
}

#[test]
fn a_hook_that_is_not_declared_stays_with_the_project() {
    let nothing: (_, _, &[_]) = ("nothing", Value::Null, &[]);
    for (name, policy, covered) in [nothing].into_iter().chain(declarations()) {
        if name.ends_with(" hook") {
            continue; // The declared host has a table of its own.
        }
        let mut run = Run::agent();
        run.arg(&["--model", "offline-fixture", "--reasoning-effort", "medium"]);
        let mut brief = full_brief("offline fixture");
        if matches!(name, "brief profile" | "brief controls") {
            brief = closed_brief("python-tests");
            run.configure(json!({"verifiers": {"offline": agrees(), "python-tests": agrees()}}));
        }
        if name == "packet profile" {
            brief = full_brief(PACKET);
            run.packets();
        }
        if name == "brief controls" {
            run.without("--allow-path").without("--verify-cmd");
        }
        if name == "capability profile" {
            run.home.write(
                ".mir/repo-profile.toml",
                "[paths]\ncode_paths = [\"code.txt\"]\nprotected_paths = [\".env*\"]\n[execution]\n\
                 codex_allowed_modes = [\"bounded_review\"]\ncodex_blocked_modes = [\"blocked\"]\n",
            );
        }
        run.home.write("brief.json", &brief.to_string());
        if !policy.is_null() {
            run.declare(policy);
        }
        let own: Vec<_> = CALLS
            .into_iter()
            .filter(|(hook, _)| !covered.contains(hook))
            .collect();
        let mut names: Vec<_> = own.iter().map(|(hook, _)| *hook).collect();
        names.sort_unstable();
        names.dedup();
        run.hooks(&sources(&names));
        let left = run.start();
        left.completed(name);
        let expected: Vec<_> = own.iter().map(|(_, event)| *event).collect();
        // The check of the brief is called again before the run, so only its first call counts.
        let mut events = left.events.clone();
        let mut checks = 0;
        events.retain(|event| {
            checks += usize::from(event == "validate_brief");
            event != "validate_brief" || checks == 1
        });
        assert_eq!(events, expected, "{name}");
    }
}

#[test]
fn an_identity_without_a_version_stays_with_the_project() {
    let policy = json!({"job_identity": {"name": "codex_mcp_v1", "package": "sample"}});
    for (name, run) in flows().into_iter().take(2) {
        run.declare(policy.clone());
        run.hooks("def job_identity(args, root, prompt, model):\n    return 'its own'\n");
        let left = run.start();
        assert_eq!(left.completed(name).1["identity_json"], "its own", "{name}");
    }
}
