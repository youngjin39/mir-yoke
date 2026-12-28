//! Who names the backend, the model and the effort of a delegated run. For every pair of sources
//! one row has both, and one has them the other way round.
use super::{
    account_home::{AccountHome, STALE_LOCK},
    run::{ACCOUNT, AGENT, Run},
};
use Source::*;
use serde_json::{Value, json};

/// A source that names a backend, from the strongest to the weakest.
#[derive(Clone, Copy, Debug)]
enum Source {
    /// A mode of the account that forces one.
    Mode,
    /// `--execution-backend`.
    Command,
    /// The route that the project's own hook gives, with `hook-model` and `low`.
    Hook,
    /// The route that the project declares. It names Codex.
    Declared,
    /// The definition of the agent, with `agent-model` and `high`.
    Definition,
    /// The default of the account, with `policy-model` and `medium`.
    Account,
}

const CODEX_ROUTE: &str = r#"{"source": "claude", "criteria": "default", "backend": "codex",
    "sandbox": "unset", "invalid_lock": "empty"}"#;

fn route(run: &Run, backend: &str, model: &str, effort: &str, sandbox: &str) {
    run.hooks(&format!(
        "def resolve_agent_route(root, name):
    from tools.mir_executor.dispatch import AgentRoute
    return AgentRoute(name, '{backend}', {model}, {effort}, 'offline-route', 'offline-digest',
                      'Offline hook instructions.', '{sandbox}')\n"
    ));
}

/// Change the account file of a run.
fn account(run: &Run, keys: Value) {
    let mut account: Value = serde_json::from_str(&run.home.read("offline-policy.json")).unwrap();
    for (key, value) in keys.as_object().unwrap() {
        account[key] = value.clone();
    }
    run.home.write("offline-policy.json", &account.to_string());
}

/// The definition of the agent names a backend and nothing else.
fn plain(run: &Run, backend: &str) {
    run.home.write(
        AGENT,
        &format!("---\nexecution_backend: {backend}\n---\nOffline agent instructions.\n"),
    );
}

/// A run without an agent, in which only the command and the account can name anything.
fn agentless() -> Run {
    let mut run = Run::delegated();
    run.without("--model").without("--reasoning-effort");
    run.home.write("offline-policy.json", ACCOUNT);
    run
}

fn name(run: &mut Run, source: Source, backend: &str) {
    match source {
        Mode => account(run, json!({"mode": format!("force_{backend}")})),
        Command => drop(run.arg(&["--execution-backend", backend])),
        Hook => route(run, backend, "'hook-model'", "'low'", "workspace-write"),
        Declared => {
            assert_eq!(backend, "codex");
            run.declare(json!({"agent_route":
                serde_json::from_str::<Value>(CODEX_ROUTE).unwrap()}));
        }
        Definition => run.home.write(
            AGENT,
            &format!(
                "---\nexecution_backend: {backend}\nmodel: agent-model\neffort: high\n---\n\
                 Offline agent instructions.\n"
            ),
        ),
        Account => account(run, json!({"default_backend": backend})),
    }
}

#[test]
fn the_stronger_source_names_the_backend() {
    // The model comes with the backend: a route counts only for the backend that it names.
    let account = ("policy-model", "medium");
    let hook = ("hook-model", "low");
    for (upper, lower, codex, claude) in [
        (Mode, Command, account, account),
        (Mode, Hook, account, account),
        (Mode, Definition, account, account),
        (Mode, Account, account, account),
        (Command, Hook, account, account),
        (Command, Definition, account, account),
        (Command, Account, account, account),
        (Hook, Definition, hook, hook),
        (Hook, Account, hook, hook),
        // A definition names the model for Claude alone.
        (
            Definition,
            Account,
            ("policy-model", "high"),
            ("agent-model", "high"),
        ),
        // A declared route can name Codex alone.
        (Mode, Declared, account, account),
        (Command, Declared, account, account),
        (Declared, Definition, account, account),
        (Declared, Account, account, account),
    ] {
        for (first, second, (model, effort)) in
            [("codex", "claude", codex), ("claude", "codex", claude)]
        {
            if [(upper, first), (lower, second)]
                .iter()
                .any(|source| matches!(source, (Declared, "claude")))
            {
                continue;
            }
            let row = format!("{upper:?} {first} over {lower:?} {second}");
            let agent = !matches!(
                (upper, lower),
                (Mode, Command | Account) | (Command, Account)
            );
            let mut run = if agent { Run::agent() } else { agentless() };
            if agent {
                plain(&run, second);
            }
            name(&mut run, lower, second);
            name(&mut run, upper, first);
            let left = run.start();
            let (asked, job) = left.completed(&row);
            assert_eq!(
                [
                    "execution_backend",
                    "resolved_model",
                    "resolved_reasoning_effort"
                ]
                .map(|key| &job[key]),
                [first, model, effort],
                "{row}"
            );
            // Claude without an agent takes the model of its own settings.
            let told = agent || first == "codex";
            let told = |value: &str| if told { json!(value) } else { Value::Null };
            assert_eq!(
                ["backend", "model", "effort"].map(|key| asked[key].clone()),
                [json!(first), told(model), told(effort)],
                "{row}"
            );
        }
    }
}

#[test]
fn a_model_of_the_command_counts_over_every_route() {
    for lower in [Hook, Declared, Definition, Account] {
        let mut run = if matches!(lower, Account) {
            agentless()
        } else {
            Run::agent()
        };
        name(&mut run, lower, "codex");
        run.arg(&["--model", "command-model", "--reasoning-effort", "xhigh"]);
        let left = run.start();
        let (asked, _) = left.completed(&format!("{lower:?}"));
        assert_eq!(
            [&asked["model"], &asked["effort"]],
            ["command-model", "xhigh"],
            "{lower:?}"
        );
    }
    // A route that names no model leaves it to the account.
    let run = Run::agent();
    route(&run, "codex", "None", "None", "workspace-write");
    let left = run.start();
    let (asked, _) = left.completed("a hook without a model");
    assert_eq!(
        [&asked["model"], &asked["effort"]],
        ["policy-model", "medium"]
    );
}

#[test]
fn the_mode_comes_from_the_project_before_the_account() {
    let mode = |mode: &str| json!({"schema_version": 1, "delegation": {"mode": mode}}).to_string();
    for (project, account_mode, lock, backend) in [
        (Some("force_codex"), Some("force_claude"), false, "codex"),
        (Some("force_claude"), Some("force_codex"), false, "claude"),
        (None, Some("force_claude"), false, "claude"),
        // The copy in the lock names no mode.
        (None, None, true, "codex"),
    ] {
        let run = Run::agent();
        plain(&run, "codex");
        if let Some(project) = project {
            run.home
                .write("harness/project-policy.json", &mode(project));
        }
        if let Some(mode) = account_mode {
            account(&run, json!({"mode": mode}));
        }
        if lock {
            let copy = STALE_LOCK.replace("force_codex", "force_claude");
            run.home.write("config/model-routing.lock.json", &copy);
        }
        let row = format!("{project:?} over {account_mode:?}, lock {lock}");
        let left = run.start();
        assert_eq!(left.completed(&row).0["backend"], backend, "{row}");
    }
}

#[test]
fn the_values_come_from_the_uppermost_file() {
    let layers = ["named", "account", "lock", "local"];
    let values = |layer: &str| {
        json!({"routing": {"default": {"model": format!("{layer}-model"),
            "reasoning_effort": "medium"}}})
    };
    for (skipped, uppermost) in layers.iter().enumerate() {
        let (run, home) = (Run::agent(), AccountHome::new());
        plain(&run, "codex");
        std::fs::remove_file(run.home.root.join("offline-policy.json")).unwrap();
        for layer in &layers[skipped..] {
            let text = values(layer).to_string();
            match *layer {
                "named" => run.home.write("offline-policy.json", &text),
                "account" => home.set(Some(&text)),
                "lock" => run.home.write(
                    "config/model-routing.lock.json",
                    &json!({"policy": values(layer)}).to_string(),
                ),
                _ => run.home.write("config/sub-agent-policy.json", &text),
            }
        }
        let left = run.start_with(|command| {
            #[cfg(unix)]
            home.apply_to_child_only(command);
            #[cfg(not(unix))]
            home.apply(command);
        });
        let model = format!("{uppermost}-model");
        assert_eq!(
            left.completed(uppermost).0["model"],
            json!(model),
            "{uppermost}"
        );
    }
}

#[test]
fn a_declared_route_hears_the_command_only_when_it_says_so() {
    // The model of the category belongs to the route, so it counts only for its backend.
    for (requested, saved, model) in [
        (true, false, "category-model"),
        (true, true, "category-model"),
        (false, false, "policy-model"),
    ] {
        let mut run = Run::agent();
        account(
            &run,
            json!({"mode": "user_command_priority", "default_backend": "codex", "routing": {
                "default": {"model": "policy-model", "reasoning_effort": "medium"},
                "by_category": {"implementation": {"model": "category-model"}}}}),
        );
        run.declare(
            json!({"agent_route": {"source": "claude", "criteria": "default",
            "backend": "policy", "sandbox": "unset", "invalid_lock": "empty",
            "requested_backend": requested}}),
        );
        if saved {
            run = run.resumed(|_, options| {
                options["execution_backend"] = json!("claude");
                options["model"] = Value::Null;
                options["reasoning_effort"] = Value::Null;
            });
        } else {
            run.arg(&["--execution-backend", "claude"]);
        }
        let row = format!("requested {requested}, saved {saved}");
        let left = run.start();
        let (asked, _) = left.completed(&row);
        assert_eq!(
            [&asked["backend"], &asked["model"]],
            ["claude", model],
            "{row}"
        );
    }
}
