//! What a declared brief profile leaves to the command: who owns the prompt, the changed paths
//! and the verifiers, which names a verifier has, and how a packet reaches the provider.
use super::{
    executor_home::PYTHON,
    run::{AGENT, PACKET, Run, agrees, closed_brief, full_brief},
};
use serde_json::{Value, json};

/// A run whose brief owns everything that the command could say as well.
fn owned() -> Run {
    let mut run = Run::agent();
    run.arg(&["--model", "offline-fixture", "--reasoning-effort", "medium"]);
    run.without("--allow-path").without("--verify-cmd");
    run.configure(json!({"verifiers": {"python-tests": agrees()}}));
    run.declare(json!({"brief_profile": {"name": "closed_verifier_v2"},
        "brief_controls": {"mode": "brief_owned"}}));
    run.home
        .write("brief.json", &closed_brief("python-tests").to_string());
    run
}

#[test]
fn a_brief_that_owns_a_run_is_not_told_twice() {
    let controls = |allow: Value, verify: Value| {
        owned().resumed(|job, options| {
            job["codex_args"] = json!([]);
            options["allow_paths"] = allow;
            options["verify_cmds"] = verify;
        })
    };
    let told = |words: &[&str]| {
        let mut run = owned();
        run.home
            .write("prompt.json", r#"["exec", "explicit prompt"]"#);
        run.arg(words);
        run
    };
    let limited = || {
        let run = owned();
        run.declare(json!({"brief_profile": {"name": "closed_verifier_v2",
            "input_limit_bytes": 16}, "brief_controls": {"mode": "brief_owned"}}));
        run
    };
    let wrong = || {
        let run = owned();
        run.brief(json!({"unexpected": true}));
        run
    };
    let prompt = "--dispatch-brief cannot be combined with Codex prompt arguments";
    let paths = "--dispatch-brief owns the merge allowlist; omit --allow-path";
    let verifiers = "--dispatch-brief owns verification IDs; omit --verify-cmd";
    let (path, verifier) = (json!(["code.txt"]), json!(["python-tests"]));
    for (name, run, line) in [
        ("nothing told", owned(), ""),
        (
            "a prompt",
            told(&["--codex-args", "exec explicit prompt"]),
            prompt,
        ),
        (
            "a file with a prompt",
            told(&["--codex-args-file", "prompt.json"]),
            prompt,
        ),
        ("a path", told(&["--allow-path", "code.txt"]), paths),
        (
            "a verifier",
            told(&["--verify-cmd", "python-tests"]),
            verifiers,
        ),
        (
            "a brief that is too long",
            limited(),
            "DispatchBrief input exceeds configured input_limit_bytes",
        ),
        (
            "a brief of another shape",
            wrong(),
            "1 validation error for DispatchBrief",
        ),
        (
            "a resume with the same",
            controls(path.clone(), verifier.clone()),
            "",
        ),
        (
            "a resume with other paths",
            controls(json!(["other.txt"]), verifier.clone()),
            paths,
        ),
        (
            "a resume without paths",
            controls(json!([]), verifier),
            paths,
        ),
        (
            "a resume with other verifiers",
            controls(path.clone(), json!(["ruff"])),
            verifiers,
        ),
        (
            "a resume without verifiers",
            controls(path, json!([])),
            verifiers,
        ),
    ] {
        let left = run.start();
        if line.is_empty() {
            left.completed(name);
            assert_eq!(run.home.read("code.txt"), "delegated change\n", "{name}");
            continue;
        }
        let when = if name.starts_with("a resume") {
            "resume root error"
        } else {
            "argument parse error"
        };
        let told = left.stderr.lines().next().unwrap_or_default();
        assert_eq!(told, format!("[mir_executor] {when}: {line}"), "{name}");
        assert_eq!((left.code, left.asked.len()), (1, 0), "{name}");
        assert!(left.jobs.iter().all(|job| job["status"] == "failed"));
    }
}

#[test]
fn a_verifier_is_known_by_its_name_or_by_its_words() {
    let words = format!("'{}' -c pass", PYTHON.display());
    for (name, command, known) in [
        ("its name", "offline", true),
        ("its words", words.as_str(), true),
        ("neither", "unregistered", false),
        ("an open quote", "unterminated \"", false),
    ] {
        let mut run = Run::delegated();
        run.declare(json!({"target_admission": {},
            "verifier_aliases": {"configuration_root": "initial"}}));
        run.without("--verify-cmd").arg(&["--verify-cmd", command]);
        let left = run.start();
        // The provider has worked, and the gate before the merge decides.
        assert_eq!(left.asked.len(), 1, "{name}");
        let (code, text, status) = if known {
            (0, "delegated change\n", "completed")
        } else {
            (1, "initial\n", "failed")
        };
        assert_eq!(left.code, code, "{name}: {left:?}");
        assert_eq!(run.home.read("code.txt"), text, "{name}");
        assert_eq!(left.jobs[0]["status"], status, "{name}");
        assert_eq!(
            left.stdout
                .contains(&format!("reason='unknown-verifier:{command}'")),
            !known,
            "{name}: {}",
            left.stdout
        );
    }
}

/// A run that takes packets only. The text comes in a brief, in a file or in the command.
fn packet(mode: &str, text: &str) -> Run {
    let mut run = Run::delegated();
    run.packets();
    run.declare(json!({"brief_profile": {"name": "development_packet_v1"}}));
    if mode == "brief" {
        run.home.write("brief.json", &full_brief(text).to_string());
        run.home.write(
            AGENT,
            "---\nexecution_backend: codex\n---\nOffline profile.\n",
        );
        return run;
    }
    run.without("--dispatch-brief");
    if mode == "file" {
        run.home.write("packet.txt", text);
        run.arg(&["--codex-args-file", "packet.txt"]);
    } else {
        let quoted = format!("'{text}'");
        let words = if mode == "exec" {
            format!("exec {quoted}")
        } else {
            quoted
        };
        run.arg(&["--codex-args", &words]);
    }
    run
}

#[test]
fn a_packet_reaches_the_provider_on_every_way() {
    let rendered = r#"{"kind": "fix", "packet": "mir.development-packet/1", "refs": ["src/module.rs"], "task": "Bounded update", "verify": ["offline"]}"#;
    // A brief names the agent, so the packet does, too.
    let named = rendered.replace(
        "\"task\":",
        "\"target_agent\": \"offline-agent\", \"task\":",
    );
    for (mode, rendered) in [
        ("brief", &*named),
        ("file", rendered),
        ("exec", rendered),
        ("words", rendered),
    ] {
        let left = packet(mode, PACKET).start();
        let (asked, _) = left.completed(mode);
        assert_eq!(
            [&asked["text"], &asked["brief"]],
            [PACKET, rendered],
            "{mode}"
        );
    }
    let run = packet("brief", PACKET);
    run.brief(json!({"extra": true}));
    run.start().refused(
        "a brief of another shape",
        "DispatchBrief error: 1 validation error for DispatchBrief\nextra\n  \
         Extra inputs are not permitted [type=extra_forbidden, input_value=True, \
         input_type=bool]\n    For further information visit \
         https://errors.pydantic.dev/2.13/v/extra_forbidden",
    );
}

#[test]
fn a_command_that_holds_no_packet_is_refused() {
    let packet_only = "DispatchBrief error: development dispatch accepts only a typed packet \
                       (mir.development-packet/1)";
    for (words, line) in [
        ("exec 'open", "argument parse error: No closing quotation"),
        ("exec open\\", "argument parse error: No escaped character"),
        ("ordinary prose", packet_only),
    ] {
        let mut run = packet("words", PACKET);
        *run.args.last_mut().unwrap() = words.to_owned();
        run.start().refused(words, line);
    }
}

#[test]
fn a_text_that_only_python_can_read_is_left_to_it() {
    let deep = format!("{{\"task\":{}0{}}}", "[".repeat(129), "]".repeat(129));
    for (mode, text) in [
        ("brief", r#"{"task":"\ud800"}"#),
        ("brief", &deep),
        ("exec", r#"{"task":NaN}"#),
        ("exec", r#"{"task":1e99999}"#),
        ("file", r#"{"task":Infinity}"#),
        ("file", r#"{"task":-Infinity}"#),
    ] {
        let run = packet(mode, text);
        run.hooks("");
        let left = run.start();
        assert_eq!(
            (left.code, &*left.stdout, &*left.stderr),
            (64, "", ""),
            "{mode}: {text}"
        );
        assert!(left.asked.is_empty() && left.jobs.is_empty(), "{text}");
        assert!(!run.home.has("imported"), "{text}");
    }
    let bad = r#"{"task":"\ud800"}"#;
    for place in ["arguments", "options", "row"] {
        let run = packet("brief", PACKET);
        run.home.write(
            "bad.json",
            &full_brief("X")
                .to_string()
                .replace("\"X\"", &json!(bad).to_string()),
        );
        let file = run.home.root.join("bad.json");
        let run = run.resumed(|job, options| match place {
            "arguments" => job["codex_args"] = json!(["exec", bad]),
            "options" => options["dispatch_brief"] = json!(file),
            _ => {
                job["dispatch_brief_path"] = json!(file);
                job["dispatch_options_json"] = Value::Null;
            }
        });
        run.hooks("def pre_execute(*args):\n    record('pre_execute')\n");
        let before = run.home.jobs();
        let left = run.start();
        assert_eq!(
            (left.code, &*left.stdout, &*left.stderr),
            (64, "", ""),
            "{place}"
        );
        assert_eq!(left.jobs, before, "{place}");
        assert!(
            left.asked.is_empty() && !run.home.has("imported"),
            "{place}"
        );
    }
}

#[test]
fn a_direct_run_has_no_brief_to_check() {
    let run = Run::direct();
    run.hooks("def validate_brief(*args):\n    raise ValueError('unexpected')\n");
    run.start().completed("the project's own check");
    let run = Run::direct();
    run.configure(json!({"input_limit_bytes": 4.0}));
    run.declare(json!({"brief_profile": {"name": "base_v1", "input_bound": "expanded_goal"}}));
    run.start().completed("the declared bound");
}
