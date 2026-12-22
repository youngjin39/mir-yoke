use handoff_packet::executor_dispatch_provider::{CodexRequest, codex_call_options};
use serde_json::json;

#[test]
fn cached_missing_definition_refuses_options() {
    let tmp = tempfile::tempdir().unwrap();
    let route = json!({"target_agent":"retired-agent", "execution_backend":"codex", "sandbox":"workspace-write"});
    let mut request = CodexRequest::new("probe", tmp.path());
    request.agent_route = Some(&route);
    let error = codex_call_options(tmp.path(), &request)
        .err()
        .expect("undefined route must refuse");
    assert!(
        error
            .to_string()
            .contains("no definition for target agent 'retired-agent'")
    );
}

#[test]
fn deferred_invalid_target_never_routes() {
    // A resume defers this name error past its identity check; both route
    // paths still refuse the name, with or without a route offered for it.
    use handoff_packet::executor_policy::{
        Policy, agent_route, narrow_agent_route, require_agent_definition,
    };
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join(".claude/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("Sample_Agent.md"),
        "---\nexecution_backend: codex\n---\nFixture instructions.\n",
    )
    .unwrap();
    let expected = "invalid target_agent: 'Sample_Agent'";
    assert_eq!(
        require_agent_definition(tmp.path(), "Sample_Agent").unwrap_err(),
        expected
    );
    let route = json!({"target_agent":"Sample_Agent", "execution_backend":"codex", "sandbox":"workspace-write"});
    assert_eq!(
        narrow_agent_route(tmp.path(), "Sample_Agent", route).unwrap_err(),
        expected
    );
    let policy = Policy::resolve(&json!({}));
    assert_eq!(
        agent_route(tmp.path(), "Sample_Agent", &policy).unwrap_err(),
        expected
    );
}
