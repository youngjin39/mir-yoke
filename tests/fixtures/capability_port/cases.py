"""The recorded capability cases. Each names the Python test that pins the same behaviour."""

from __future__ import annotations

import json
from collections.abc import Callable
from pathlib import Path

from provider import (
    AGENTS,
    NATIVE,
    PLATFORM,
    SOURCES,
    URL,
    revisions,
    sources,
    text,
    tree_digest,
)

LOCK = ".mir/capability-lock.json"
ACKS = "config/capability-acknowledgements.local.json"
CORE = "plugins/mir-core/skills/run/SKILL.md"
REVISIONS = revisions()
DIGESTS = {
    "mir-mcp": tree_digest(REVISIONS["A"], "plugins/mir-mcp"),
    "mir-lifecycle-hooks": tree_digest(REVISIONS["hooks"], "plugins/mir-lifecycle-hooks"),
}
CASES: list[dict] = []
Edit = Callable[[Path], object]


# --- What a case may do to its start tree ---------------------------------------------------------
def write(path: str, body: str, mode: int = 0o644) -> Edit:
    def edit(root: Path) -> None:
        target = root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(body.replace("<root>", str(root)), encoding="utf-8")
        target.chmod(mode)

    return edit


def remove(path: str) -> Edit:
    return lambda root: (root / path).unlink()


def folder(path: str) -> Edit:
    return lambda root: (root / path).mkdir(parents=True)


def link(path: str, target: str) -> Edit:
    """Move what is at `path` to `target`, below the case root, and leave a link there."""

    def edit(root: Path) -> None:
        (root / path).rename(root / target)
        (root / path).symlink_to(root / target)

    return edit


def patch(path: str, *keys: object, value: object) -> Edit:
    """Set one member of a JSON document; None removes it."""

    def edit(root: Path) -> None:
        def key_of(holder: object, key: object) -> object:
            return key.replace("<root>", str(root)) if isinstance(key, str) else key

        document = json.loads((root / path).read_text(encoding="utf-8"))
        holder = document
        for key in keys[:-1]:
            holder = holder[key_of(holder, key)]
        last = key_of(holder, keys[-1])
        if value is None:
            del holder[last]
        else:
            holder[last] = value
        (root / path).write_text(text(document), encoding="utf-8")

    return edit


def both(*edits: Edit) -> Edit:
    def edit(root: Path) -> None:
        for one in edits:
            one(root)

    return edit


def acknowledge(*names: str, digest: str | None = None) -> Edit:
    held = {name: digest or DIGESTS[name] for name in names}
    return write(f"project/{ACKS}", text({"active_package_digest_acknowledgements": held}))


def mcp_evidence(runtime: str, session: str, **changes: object) -> Edit:
    """What an operator writes down for the exact MCP calls of one runtime session."""
    home = "home/.claude" if runtime == "claude-code" else "codex"
    installed = f"<root>/{home}/plugins/cache/mir-yoke/mir-mcp/1.0.0"
    claude = runtime == "claude-code"
    script = f"{installed}/mir_mcp.py" if claude else "./mir_mcp.py"
    arguments = {
        "ontology_validate": {},
        "ontology_lookup": {"query": "lock"},
        "ontology_impact": {"paths": ["CLAUDE.md"]},
        "handoff_pins": {"paths": ["CLAUDE.md"]},
        "relations_query": {"anchor": "MOD-1"},
    }
    row = {
        "installed_sha256": DIGESTS["mir-mcp"],
        "client": runtime,
        "client_version": "fixture-1",
        "session_id": session,
        "session_cwd": "<root>/project",
        "platform": PLATFORM,
        "interpreter": {"executable": "/usr/bin/python3", "version": "3.12.13"},
        "backend": {"kind": "python"},
        "server": "mir-mcp",
        "protocol_version": "2026-07-28",
        "launcher": {
            "command": "python3",
            "args": ["-I", "-B", "-u", script],
            "env": {},
            **({} if claude else {"cwd": installed}),
        },
        "tools": [{"name": name, "raw_name": f"mcp__mir-mcp__{name}"} for name in arguments],
        "safe_calls": {
            name: {
                "arguments": {"target_root": "<root>/project", **more},
                "result_sha256": "a" * 64,
                "is_error": False,
                "ok": True,
            }
            for name, more in arguments.items()
        },
        "tools_list": {
            "sha256": "b" * 64,
            "bytes": 8000,
            "tokens": 3000,
            "tokenizer": "fixture-counter",
            "initial_tokens": 3000,
            "after_call_tokens": 3200,
            "deferred_loading": "eager",
        },
        **changes,
    }

    return write("tmp/evidence.json", text({"mir-mcp": row}))


# --- States ---------------------------------------------------------------------------------------
def clean(root: Path) -> None:
    """Two projects that were never enrolled, two empty accounts, no capability home."""
    for name in ("home/.claude", "codex", "tmp"):
        (root / name).mkdir(parents=True)
    for project in ("project", "peer"):
        for path, body in {
            SOURCES: text(sources()),
            "CLAUDE.md": "# Fixture\n",
            "config/project-hooks.json": "{}\n",
            ".claude/settings.json": "{}\n",
            ".codex/hooks.json": "{}\n",
            ".codex/config.toml": "",
            "scripts/generate_codex_derivatives.sh": 'printf "generated\\n" > AGENTS.md\n',
        }.items():
            write(f"{project}/{path}", body)(root)
    copies = {URL: f"{root}/source.git", "https://example.invalid/native/": f"{root}/native/"}
    write("local-source.json", text({"schema_version": 1, "copies": copies}))(root)
    write("native/tool", NATIVE)(root)


STATES: dict[str, dict] = {
    "clean": {"tree": clean},
    "synced": {"after": "sync/first-apply"},
    "claude-attested": {"after": "attest/claude-apply"},
    "attested": {"after": "attest/codex-apply"},
    "active": {"after": "finalize/apply"},
    "two": {"after": "sync/second-consumer"},
    "ahead": {"after": "update/peer-first"},
    "mcp": {"after": "sync/mcp-apply"},
}


def case(name: str, pinned_by: str, argv: str, *, state: str = "active", **more: object) -> None:
    """`argv` follows the command, whose name is the family of the case; `--json` unless pretty."""
    command = name.split("/")[0]
    words = [command, *argv.split()]
    if not more.pop("pretty", False):
        words.append("--json")
    pins = [f"tests/test_capability_{pin.replace(':', '.py::test_')}" for pin in pinned_by.split()]
    CASES.append({"name": name, "pinned_by": pins, "state": state, "argv": words, **more})


CLAUDE = {"CLAUDE_SESSION_ID": "claude-session"}
CODEX = {"CODEX_THREAD_ID": "codex-session"}
SKILLS = (
    "--observed-skill mir-core:run --observed-skill mir-core:keep --observed-skill mir-extra:review"
)
AS_CLAUDE, AS_CODEX = f"--runtime claude-code {SKILLS}", f"--runtime codex-cli-desktop {SKILLS}"
HOME = {"MIR_CAPABILITY_HOME": None}

# --- status ---------------------------------------------------------------------------------------
case(
    "status/not-enrolled",
    "cli:local_config_without_enrollment_reports_not_enrolled",
    "",
    state="clean",
)
case("status/synced", "cli:sync_materializes_exact_lock_and_requires_restart", "", state="synced")
case("status/active", "cli:sync_materializes_exact_lock_and_requires_restart", "")
case("status/active-indented", "cli:cli_accepts_bootstrap_argument_order", "", pretty=True)
case(
    "status/profile-option",
    "reader_status:reader_status_forwards_profile_to_the_bracketed_body",
    "--profile infra_runtime",
)
case(
    "status/project-option",
    "cli:cli_accepts_bootstrap_argument_order",
    "--project-root <root>/project --capability-home <root>/cap",
    cwd="tmp",
    env=HOME,
)
case(
    "status/provider-only",
    "cli:should_report_healthy_provider_for_global_only_consumer_without_local_config",
    "",
    edit=both(remove(f"project/{SOURCES}"), remove(f"project/{LOCK}")),
)
case(
    "status/provider-only-from-codex-record",
    "cli:should_find_global_only_provider_from_codex_marketplace_without_home_argument",
    "",
    env=HOME,
    edit=both(remove(f"project/{SOURCES}"), remove(f"project/{LOCK}")),
)
case(
    "status/provider-only-config-drift",
    "cli:should_mark_global_only_provider_unhealthy_when_active_config_digest_drifts",
    "",
    edit=both(
        remove(f"project/{SOURCES}"),
        remove(f"project/{LOCK}"),
        patch(f"cap/active/{SOURCES}", "source", "ref", value="other"),
    ),
)
case(
    "status/provider-only-source-drift",
    "cli:should_mark_global_only_provider_unhealthy_when_receipt_source_drifts",
    "",
    edit=both(
        remove(f"project/{SOURCES}"),
        remove(f"project/{LOCK}"),
        patch("cap/active.json", "source_url", value="https://example.invalid/other.git"),
    ),
)
case(
    "status/provider-only-collision",
    "cli:global_only_status_reports_common_skill_collision_without_tree_snapshot",
    "",
    edit=both(
        remove(f"project/{SOURCES}"),
        remove(f"project/{LOCK}"),
        write("home/.claude/skills/run/SKILL.md", "# Mine\n"),
    ),
)
case(
    "status/agent-diverged",
    "state_checks:agent_changes_name_each_state_of_a_project_file",
    "",
    edit=write(f"project/{AGENTS[0]}", "# Mine\n"),
)
case(
    "status/claude-missing",
    "cli:sync_apply_fails_ready_when_supported_clis_are_missing",
    "",
    without=["claude"],
)
case(
    "status/codex-row-missing",
    "cli:codex_hidden_cli_entry_cannot_bypass_persistent_enabled_set",
    "",
    edit=write("codex/config.toml", '[plugins."mir-core@mir-yoke"]\nenabled = true\n'),
)
case(
    "status/claude-project-row-only",
    "cli:claude_project_scoped_plugin_cannot_satisfy_central_activation",
    "",
    edit=both(
        write("runtime/claude/installed", ""),
        write(
            "runtime/claude/rows",
            '{"id": "mir-core@mir-yoke", "version": "1.0.0", "scope": "project", '
            '"enabled": true, "projectPath": "<root>/project", "installPath": '
            '"<root>/home/.claude/plugins/cache/mir-yoke/mir-core/1.0.0"}\n',
        ),
    ),
)
case(
    "status/claude-project-row-beside",
    "cli:claude_project_rows_beside_the_account_row_keep_the_install_verified",
    "",
    edit=write(
        "runtime/claude/rows",
        '{"id": "mir-core@mir-yoke", "version": "1.0.0", '
        '"scope": "project", "enabled": true, "projectPath": "<root>/project", "installPath": '
        '"<root>/home/.claude/plugins/cache/mir-yoke/mir-core/1.0.0"}\n',
    ),
)
case(
    "status/claude-list-fails",
    "cli:source_path_is_not_an_installed_path_fallback",
    "",
    faults=["always|claude plugin list --json|1|cannot list"],
)
case(
    "status/codex-cache-link",
    "cli:codex_probe_rejects_symlinked_cache_component",
    "",
    edit=link("codex/plugins/cache/mir-yoke", "elsewhere"),
)
case(
    "status/cache-drift",
    "cli:source_path_is_not_an_installed_path_fallback",
    "",
    edit=write("codex/plugins/cache/mir-yoke/mir-core/1.0.0/skills/run/SKILL.md", "# Mine\n"),
)
case(
    "status/provider-tampered",
    "reader_consistency:reader_quiescent_marketplace_tamper_keeps_real_verdict",
    "",
    edit=write(f"cap/active/{CORE}", "# Mine\n"),
)
case(
    "status/provider-missing",
    "reader_status:reader_status_between_active_renames_never_reports_tamper",
    "",
    edit=lambda root: (root / "cap/active").rename(root / "elsewhere"),
)
case(
    "status/fake-consumer",
    "security:fake_registry_consumer_blocks_status_apply_and_rollback_registration",
    "",
    edit=patch(
        "cap/consumers.json",
        "consumers",
        "<root>/fake",
        value={"commit": "0" * 40, "plugins": {}, "profile": "code_app", "binding": "0" * 64},
    ),
)
case(
    "status/ledger-changed",
    "security:current_consumer_binding_ledger_mutation_blocks_status_apply_and_rollback",
    "",
    edit=patch("cap/consumer-bindings.json", "consumers", "<root>/project", value="0" * 64),
)
case(
    "status/ledger-readable-by-others",
    "security:partial_or_invented_legacy_enrollment_state_is_rejected",
    "",
    edit=lambda root: (root / "cap/consumer-bindings.json").chmod(0o644),
)
case(
    "status/two-consumers", "cli:should_keep_global_plugin_union_for_two_consumers", "", state="two"
)
case(
    "status/provider-moved-by-peer",
    "security:adr89_should_advance_provider_and_leave_peer_local_integration_pending",
    "",
    state="ahead",
)
case(
    "status/detached-row",
    "peer_detach:detached_status_reports_persisted_row_without_borrowed_discovery",
    "",
    state="two",
    edit=patch("cap/consumers.json", "consumers", "<root>/project", "detached", value=True),
)
case(
    "status/guard-held",
    "reader_status:reader_status_busy_is_neutral_in_cli_payload",
    "",
    edit=folder("cap/.apply.lock"),
    polls=True,
)
case(
    "status/marker-stable",
    "reader_status:reader_status_quiescent_equals_base",
    "",
    generation="stable",
)
case(
    "status/marker-busy",
    "reader_status:reader_status_busy_is_neutral_in_cli_payload",
    "",
    generation="busy",
    polls=True,
)
case(
    "status/marker-interrupted",
    "reader_consistency:reader_interrupted_marker_is_not_retried",
    "",
    generation="interrupted",
)
case(
    "status/marker-drift",
    "reader_consistency:reader_drift_with_guard_absent_is_unmarked_plus_field",
    "",
    generation="stable-drift",
)
case(
    "status/approved-release-receipt",
    "peer_detach:receipt_of_an_approved_release_is_no_evidence_until_an_apply_replaces_it",
    "",
    edit=patch("cap/active.json", "schema_version", value=3),
)
case(
    "status/invalid-native-record",
    "state_checks:lock_with_an_invalid_native_record_is_refused",
    "",
    edit=patch(f"project/{LOCK}", "native_artifacts", value={"tool": {}}),
)
case(
    "status/state-folder-link",
    "security:project_mir_lock_parent_must_be_a_real_project_directory",
    "",
    edit=link("project/.mir", "elsewhere"),
)
case(
    "status/malformed-config",
    "cli:explicit_malformed_config_should_not_fall_back_to_provider_status",
    "",
    edit=write(f"project/{SOURCES}", "{"),
)
case(
    "status/malformed-registry",
    "state_checks:state_document_must_be_an_object",
    "",
    edit=write("cap/consumers.json", "[]\n"),
)
case("status/unknown-profile", "state_checks:unknown_profile_names_the_choices", "--profile other")
case("status/mcp", "mcp:explicit_selection_is_locked_separately_from_active_union", "", state="mcp")
case(
    "status/mcp-ack-gone",
    "mcp:local_ack_file_admits_sync_update_and_revalidation",
    "",
    state="mcp",
    edit=remove(f"project/{ACKS}"),
)

# --- check ----------------------------------------------------------------------------------------
case("check/clean", "cli:check_is_read_only_for_project_and_capability_home", "", state="clean")
case(
    "check/profile",
    "cli:profile_materializes_only_its_selected_agent_pack",
    "--profile hybrid_pipeline",
    state="clean",
)
case("check/current", "cli:check_is_read_only_for_project_and_capability_home", "")
case("check/newer", "cli:provider_update_refreshes_selected_native_plugin_caches", "", remote="B")
case(
    "check/agent-diverged",
    "security:agent_divergence_refuses_remote_update",
    "",
    edit=write(f"project/{AGENTS[0]}", "# Mine\n"),
)
case(
    "check/unlocked-agent",
    "security:initial_sync_refuses_an_existing_unlocked_agent",
    "",
    state="clean",
    edit=write(f"project/{AGENTS[0]}", "# Mine\n"),
)
case(
    "check/collision",
    "security:standalone_collision_fails_without_deleting_it",
    "",
    state="clean",
    edit=write("home/.agents/skills/run/SKILL.md", "# Mine\n"),
)
case(
    "check/missing-project-files",
    "security:should_report_missing_managed_integration_files",
    "",
    state="clean",
    edit=remove("project/.codex/hooks.json"),
)
case(
    "check/mcp-without-ack",
    "mcp:missing_ack_blocks_only_explicit_mcp_registration",
    "--mcp",
    state="clean",
)
case(
    "check/mcp",
    "mcp:cli_exposes_explicit_mcp_selection_and_receipt_input",
    "--mcp",
    state="clean",
    edit=acknowledge("mir-mcp"),
)
case(
    "check/mcp-stale-ack",
    "mcp:remote_mcp_ack_cannot_replace_local_approval",
    "--mcp",
    state="clean",
    edit=acknowledge("mir-mcp", digest="0" * 64),
)
case(
    "check/malformed-ack",
    "mcp:malformed_local_ack_file_fails_closed",
    "",
    state="clean",
    edit=write(f"project/{ACKS}", "{}\n"),
)
case(
    "check/hooks-without-ack",
    "security:stale_active_hook_digest_blocks_runtime_registration",
    "",
    state="clean",
    remote="hooks",
    edit=write(f"project/{SOURCES}", REVISIONS["hooks"][SOURCES]),
)
case(
    "check/hooks",
    "security:should_bind_h1_lifecycle_plugin_to_its_package_version_and_events",
    "",
    state="clean",
    remote="hooks",
    edit=both(
        write(f"project/{SOURCES}", REVISIONS["hooks"][SOURCES]), acknowledge("mir-lifecycle-hooks")
    ),
)
for revision, pin in {
    "link": "git_export_rejects_remote_link_submodule_and_executable_modes",
    "submodule": "git_export_rejects_remote_link_submodule_and_executable_modes",
    "executable": "git_export_rejects_remote_link_submodule_and_executable_modes",
    "version-drift": "marketplace_inventory_and_version_are_exact",
    "skill-drift": "skill_package_manifest_rejects_active_or_runtime_specific_components",
    "broken-link": "materialized_plugin_rejects_unsafe_content",
    "credential": "active_hook_package_rejects_credential_bearing_content",
    "missing-path": "git_export_rejects_remote_link_submodule_and_executable_modes",
}.items():
    case(
        f"check/remote-{revision}",
        f"security:{pin}",
        "--mcp" if revision == "credential" else "",
        state="clean",
        remote=revision,
    )
case(
    "check/unknown-ref",
    "state_checks:export_refuses_a_fetched_commit_that_differs_from_the_required_one",
    "",
    state="clean",
    edit=patch(f"project/{SOURCES}", "source", "ref", value="absent"),
)
case(
    "check/unsafe-local-source",
    "native_artifacts:portable_lock_rejects_host_sources",
    "",
    state="clean",
    edit=lambda root: (root / "local-source.json").chmod(0o666),
)
case(
    "check/guard-held",
    "reader_consistency:reader_unmarked_home_guard_present_retries_then_busy",
    "",
    edit=folder("cap/.apply.lock"),
    polls=True,
)
case(
    "check/marker-interrupted",
    "reader_consistency:reader_interrupted_marker_is_not_retried",
    "",
    generation="interrupted",
)
case(
    "check/marker-drift",
    "reader_consistency:reader_drift_with_guard_absent_is_unmarked_plus_field",
    "",
    generation="stable-drift",
)
case(
    "check/enrollment-split",
    "reader_consistency:reader_preview_of_a_lasting_enrollment_split_is_not_ready",
    "",
    edit=patch("cap/consumers.json", "consumers", "<root>/project", value=None),
)
case(
    "check/native",
    "native_artifacts:manager_materializes_and_verifies_artifacts",
    "",
    state="clean",
    remote="native",
    env={"MIR_CAPABILITY_NATIVE_ARTIFACTS": "1"},
)
case(
    "check/source-not-https",
    "security:source_url_rejects_non_https_and_credentials",
    "",
    state="clean",
    edit=patch(f"project/{SOURCES}", "source", "url", value="http://example.invalid/fixture.git"),
)

# --- sync and update, preview ---------------------------------------------------------------------
case("sync/preview", "cli:check_is_read_only_for_project_and_capability_home", "", state="clean")
case(
    "sync/preview-current", "cli:check_is_read_only_for_project_and_capability_home", "", remote="B"
)
case("update/preview", "cli:check_is_read_only_for_project_and_capability_home", "", remote="B")
case("update/preview-kinds", "repo_kinds:apply_places_declared_kind_files", "", remote="kinds")

case("update/preview-retired", "cli:retired_project_files", "", remote="retired")

# --- finalize and attest, preview and refusal -----------------------------------------------------
case(
    "finalize/preview",
    "generation:generation_attest_finalize_preview_or_refusal_keeps_epoch",
    "",
    state="attested",
)
case(
    "finalize/preview-synced",
    "cli:finalize_requires_runtime_path_hash_evidence",
    "",
    state="synced",
)
case(
    "finalize/preview-guard-held",
    "reader_attest:reader_attest_finalize_busy_exits_zero_without_stderr",
    "",
    state="attested",
    edit=folder("cap/.apply.lock"),
    polls=True,
)
case("finalize/not-synced", "cli:finalize_requires_runtime_path_hash_evidence", "", state="clean")
case(
    "attest/preview",
    "reader_attest:reader_attest_finalize_quiescent_preview_matches_base",
    AS_CLAUDE,
    state="synced",
    env=CLAUDE,
)
case(
    "attest/preview-missing-skill",
    "cli:attest_requires_expected_skills_and_new_session",
    "--runtime claude-code --observed-skill mir-core:run",
    state="synced",
    env=CLAUDE,
)
case(
    "attest/preview-no-session",
    "cli:attest_requires_expected_skills_and_new_session",
    AS_CLAUDE,
    state="synced",
)
case(
    "attest/preview-marker-interrupted",
    "reader_attest:reader_attest_finalize_interrupted_marker_is_distinct",
    AS_CLAUDE,
    state="synced",
    env=CLAUDE,
    generation="interrupted",
)
case(
    "attest/not-synced",
    "cli:attest_requires_expected_skills_and_new_session",
    AS_CLAUDE,
    state="clean",
)

# --- States are the outcome of these --------------------------------------------------------------
case(
    "sync/first-apply",
    "cli:sync_materializes_exact_lock_and_requires_restart",
    "--apply",
    state="clean",
    env=CODEX | {"CODEX_THREAD_ID": "installing-session"},
)
case(
    "attest/claude-apply",
    "cli:cli_accepts_runtime_skill_and_hook_attestation",
    f"{AS_CLAUDE} --apply",
    state="synced",
    env=CLAUDE,
)
case(
    "attest/codex-apply",
    "cli:cli_accepts_runtime_skill_and_hook_attestation",
    f"{AS_CODEX} --apply",
    state="claude-attested",
    env=CODEX,
)
case(
    "finalize/apply",
    "cli:finalize_requires_runtime_path_hash_evidence",
    "--apply --after-restart",
    state="attested",
)
case(
    "sync/second-consumer",
    "cli:should_keep_global_plugin_union_for_two_consumers",
    "--profile hybrid_pipeline --apply",
    cwd="peer",
)
case(
    "sync/mcp-apply",
    "mcp:local_ack_file_admits_sync_update_and_revalidation",
    "--mcp --apply",
    state="clean",
    edit=acknowledge("mir-mcp"),
)
case(
    "update/peer-first",
    "security:adr89_should_advance_provider_and_leave_peer_local_integration_pending",
    "--apply",
    state="two",
    cwd="peer",
    remote="B",
)
