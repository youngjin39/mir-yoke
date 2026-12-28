//! The agent of a delegated run: which brief names it, what its definition allows, and what is
//! refused before a job exists.
use super::run::{AGENT, Run, shown};
use handoff_packet::user_runtime_install::sha256_bytes;
use serde_json::json;

const HOOK_ROUTE: &str = "def resolve_agent_route(root, name):
    from tools.mir_executor.dispatch import AgentRoute
    assert name == 'offline-agent'
    return AgentRoute(name, 'codex', 'hook-model', 'low', 'offline-route', 'offline-digest',
                      'Offline hook instructions.', 'workspace-write')
";
const GENERATED: &str = ".codex/agents/offline-agent.toml";

#[test]
fn the_narrowest_source_gives_the_sandbox() {
    let read_only = "---\nexecution_backend: codex\nmodel: agent-model\neffort: high\n\
                     disallowedTools: \"Write,\n  Edit\"\n---\nOffline agent instructions.\n";
    for (name, definition, hook, generated, instructions, sandbox) in [
        (
            "the definition",
            None,
            false,
            None,
            "Offline agent instructions.",
            "workspace-write",
        ),
        (
            "a definition that may not write",
            Some(read_only),
            false,
            None,
            "Offline agent instructions.",
            "read-only",
        ),
        (
            "a hook",
            None,
            true,
            None,
            "Offline hook instructions.",
            "workspace-write",
        ),
        (
            "a hook for a definition that may not write",
            Some(read_only),
            true,
            None,
            "Offline hook instructions.",
            "read-only",
        ),
        (
            "a generated profile",
            None,
            false,
            Some("read-only"),
            "Generated offline instructions.",
            "read-only",
        ),
    ] {
        let run = Run::agent();
        if let Some(text) = definition {
            run.home.write(AGENT, text);
        }
        if hook {
            run.hooks(HOOK_ROUTE);
        }
        if let Some(mode) = generated {
            run.home.write(
                GENERATED,
                &format!(
                    "developer_instructions = \"Generated offline instructions.\"\n\
                     sandbox_mode = \"{mode}\"\n"
                ),
            );
        }
        let left = run.start();
        let (asked, job) = left.completed(name);
        assert_eq!(
            [&asked["instructions"], &asked["sandbox"]],
            [&json!(instructions), &json!(sandbox)],
            "{name}"
        );
        // The job keeps which definition it ran with.
        let used = if generated.is_some() {
            GENERATED
        } else {
            AGENT
        };
        let (path, digest) = if hook {
            ("offline-route", "offline-digest".to_owned())
        } else {
            (used, sha256_bytes(run.home.read(used).as_bytes()))
        };
        assert_eq!(
            [
                &job["agent_definition_path"],
                &job["agent_definition_sha256"]
            ],
            [&json!(path), &json!(digest)],
            "{name}"
        );
        let code = if sandbox == "read-only" {
            "initial\n"
        } else {
            "delegated change\n"
        };
        assert_eq!(run.home.read("code.txt"), code, "{name}");
    }
}

#[test]
fn a_hook_may_name_the_agent_and_change_what_is_read_after_it() {
    let validated = "from types import SimpleNamespace
VALIDATED = SimpleNamespace(target_agent='offline-agent')
def validate_brief(*args):
    return VALIDATED
def render_brief(value, root):
    assert value is VALIDATED
    return 'Rendered offline brief.'
";
    let swapped = "def pre_execute(args, root):\n    args.dispatch_brief = ROOT / 'other.json'\n";
    let account = "def resolve_agent_route(root, name):
    policy = root / 'offline-policy.json'
    policy.write_text(policy.read_text().replace('policy-model', 'policy-after-hook'))
";
    for (name, hooks, model, brief) in [
        (
            "the validated brief",
            "def validate_brief(*args):\n    return {'target_agent': 'offline-agent'}\n",
            "policy-model",
            None,
        ),
        (
            "the validated object",
            validated,
            "policy-model",
            Some("Rendered offline brief."),
        ),
        (
            "the brief that pre_execute leaves",
            swapped,
            "policy-model",
            None,
        ),
        (
            "the account after the route",
            account,
            "policy-after-hook",
            None,
        ),
    ] {
        let run = Run::agent();
        run.home.write("other.json", &run.home.read("brief.json"));
        if hooks != account {
            run.brief(json!({"target_agent": "retired-agent"}));
        }
        run.hooks(hooks);
        let left = run.start();
        let (asked, job) = left.completed(name);
        assert_eq!(job["target_agent"], "offline-agent", "{name}");
        assert_eq!(asked["model"], model, "{name}");
        // Without a rendered one the provider reads the text of the run.
        let brief = brief.unwrap_or("offline fixture");
        assert_eq!(asked["brief"], brief, "{name}");
    }
}

#[test]
fn a_wrong_agent_is_refused_before_a_job_exists() {
    let refused = |name: &str, change: &dyn Fn(&mut Run), line: &str| {
        let mut run = Run::agent();
        change(&mut run);
        let line = line.replace("<root>", &shown(&run.home.root));
        run.start().refused(name, &line);
    };
    refused(
        "no frontmatter",
        &|run| run.home.write(AGENT, "Missing frontmatter.\n"),
        "DispatchBrief error: agent definition requires leading frontmatter",
    );
    refused(
        "a route of another type",
        &|run| {
            run.hooks(
                "def resolve_agent_route(*args):\n    return {'execution_backend': 'codex'}\n",
            )
        },
        "DispatchBrief error: invalid route for target agent: 'offline-agent'",
    );
    refused(
        "an unknown sandbox",
        &|run| {
            run.home
                .write(GENERATED, "sandbox_mode = \"invalid-mode\"\n")
        },
        "DispatchBrief error: agent 'offline-agent' has invalid sandbox_mode",
    );
    refused(
        "half an identity, before the missing agent",
        &|run| {
            run.brief(json!({"target_agent": "retired-agent"}));
            run.arg(&["--change-id", "c-1"]);
        },
        "--change-id and --category must be supplied together",
    );
    // SAFETY: the call only reads. The superuser may read every file.
    #[cfg(unix)]
    if unsafe { libc::geteuid() } != 0 {
        refused(
            "an unreadable definition",
            &|run| {
                use std::os::unix::fs::PermissionsExt;
                let file = run.home.root.join(AGENT);
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o0)).unwrap();
            },
            &format!("DispatchBrief error: [Errno 13] Permission denied: '<root>/{AGENT}'"),
        );
    }
}
