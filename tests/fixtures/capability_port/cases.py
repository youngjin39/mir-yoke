"""The recorded capability cases.

Each names the Python test that pins the behaviour: for a refusal one that meets the same message,
for the others the nearest test of the same rule.
"""

from __future__ import annotations

import json
from collections.abc import Callable
from pathlib import Path

from provider import (
    AGENTS,
    HOOK_EVENTS,
    NATIVE,
    PLATFORM,
    REVIEW,
    RUN,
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


def lock_folders(path: str) -> Edit:
    """Nothing below `path` can be removed, so a clean-up fails at its first file."""

    def edit(root: Path) -> None:
        for one in [root / path, *(root / path).rglob("*")]:
            if one.is_dir():
                one.chmod(0o555)

    return edit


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


def older_enrollment(root: Path) -> None:
    """Both projects as a release before the enrollment ledger left them."""
    registry = json.loads((root / "cap/consumers.json").read_text(encoding="utf-8"))
    registry["schema_version"] = 1
    del registry["active_plugins"]
    for project, row in registry["consumers"].items():
        path = Path(project) / LOCK
        lock = json.loads(path.read_text(encoding="utf-8"))
        lock["schema_version"] = 1
        for name in ("consumer_binding", "marketplaces", "commands"):
            del lock[name]
        lock["plugins"] = {
            name: {"path": held["path"], "sha256": held["sha256"]}
            for name, held in lock["plugins"].items()
        }
        path.write_text(text(lock), encoding="utf-8")
        del row["binding"]
    (root / "cap/consumers.json").write_text(text(registry), encoding="utf-8")
    (root / "cap/consumer-bindings.json").unlink()


def acknowledge(*names: str, digest: str | None = None) -> Edit:
    held = {name: digest or DIGESTS[name] for name in names}
    return write(f"project/{ACKS}", text({"active_package_digest_acknowledgements": held}))


def mcp_evidence(runtime: str, session: str, **changes: object) -> Edit:
    """What an operator writes down for the exact MCP calls of one runtime session."""
    home = "user/.claude" if runtime == "claude-code" else "codex"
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
    for name in ("user/.claude", "codex", "tmp"):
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
    "hooks": {"after": "sync/hooks-apply"},
    "native": {"after": "sync/native-apply"},
    "newer": {"after": "update/newer"},
}


def case(name: str, pinned_by: str, argv: str, *, state: str = "active", **more: object) -> None:
    """`argv` follows the command, whose name is the family of the case; `--json` unless pretty."""
    command = name.split("/")[0]
    words = [command, *argv.split()]
    if not more.pop("pretty", False):
        words.append("--json")
    pins = [
        pin if "::" in pin else f"tests/test_capability_{pin.replace(':', '.py::test_')}"
        for pin in pinned_by.split()
    ]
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
        write("user/.claude/skills/run/SKILL.md", "# Mine\n"),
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
            '"<root>/user/.claude/plugins/cache/mir-yoke/mir-core/1.0.0"}\n',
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
        '"<root>/user/.claude/plugins/cache/mir-yoke/mir-core/1.0.0"}\n',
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
    "security:current_consumer_binding_ledger_mutation_blocks_status_apply_and_rollback",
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
    edit=write("user/.agents/skills/run/SKILL.md", "# Mine\n"),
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
    "mcp:provider_hook_ack_never_admits_provider_only_sync",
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
    "credential": "active_hook_package_rejects_credential_bearing_content",
}.items():
    case(
        f"check/remote-{revision}",
        f"security:{pin}",
        "--mcp" if revision == "credential" else "",
        state="clean",
        remote=revision,
    )
case(
    "check/unsafe-local-source",
    "tests/test_local_source.py::test_a_missing_copy_or_a_bad_record_is_an_error_and_no_way_to_the_network",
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

# --- sync, writing --------------------------------------------------------------------------------
KINDS = write(f"project/{SOURCES}", REVISIONS["kinds"][SOURCES])
WITH_NATIVE = {"MIR_CAPABILITY_NATIVE_ARTIFACTS": "1"}
CODEX_ADD = "codex plugin add mir-core@mir-yoke --json"
CLAUDE_INSTALL = "claude plugin install mir-core@mir-yoke --scope user"
STALE = "cap/.active.stale-0123456789abcdef"

case(
    "sync/hooks-apply",
    "mcp:local_ack_file_admits_sync_update_and_revalidation",
    "--apply",
    state="clean",
    remote="hooks",
    edit=both(
        write(f"project/{SOURCES}", REVISIONS["hooks"][SOURCES]), acknowledge("mir-lifecycle-hooks")
    ),
)
case(
    "sync/native-apply",
    "native_artifacts:manager_materializes_and_verifies_artifacts",
    "--apply",
    state="clean",
    remote="native",
    env=WITH_NATIVE,
)
case(
    "sync/native-tampered",
    "native_artifacts:lifecycle_failure_reports_native_unavailable",
    "--apply",
    state="clean",
    remote="native",
    env=WITH_NATIVE,
    edit=write("native/tool", "other\n"),
)
case(
    "sync/native-opt-out",
    "native_artifacts:default_placement_and_explicit_opt_out",
    "--apply",
    state="clean",
    remote="native",
    env={"MIR_CAPABILITY_NATIVE_ARTIFACTS": "0"},
)
case("sync/again", "backup_cleanup:normal_cleanup_keeps_result_and_files_identical", "--apply")
case(
    "sync/other-profile",
    "cli:profile_materializes_only_its_selected_agent_pack",
    "--profile infra_runtime --apply",
)
case(
    "sync/kinds",
    "repo_kinds:apply_places_declared_kind_files",
    "--apply",
    remote="kinds",
    state="clean",
    edit=KINDS,
)
case(
    "sync/kinds-unexpected",
    "repo_kinds:apply_refuses_unexpected_kind_folder_entry",
    "--apply",
    remote="kinds-unexpected",
    state="clean",
    edit=KINDS,
)
case(
    "sync/without-mcp",
    "mcp:explicit_selection_is_locked_separately_from_active_union",
    "--no-mcp --apply",
    state="mcp",
)
case(
    "sync/mcp-kept",
    "mcp:explicit_selection_is_locked_separately_from_active_union",
    "--apply",
    state="mcp",
)
case(
    "sync/mcp-without-ack", "mcp:missing_ack_blocks_only_explicit_mcp_registration", "--mcp --apply"
)
case(
    "sync/approved-release-receipt",
    "peer_detach:receipt_of_an_approved_release_is_no_evidence_until_an_apply_replaces_it",
    "--apply",
    edit=patch("cap/active.json", "schema_version", value=3),
)
case(
    "sync/guard-held",
    "cli:should_serialize_concurrent_sync_before_preserving_both_consumers",
    "--apply",
    edit=folder("cap/.apply.lock"),
)
case(
    "sync/previous-left",
    "backup_cleanup:backup_cleanup_and_rename_failure_reports_blocked",
    "--apply",
    edit=folder("cap/.active.previous"),
)
case(
    "sync/stale-swept",
    "backup_cleanup:next_apply_sweeps_deferred_backup",
    "--apply",
    edit=write(f"{STALE}/left.txt", "left\n"),
)
case(
    "sync/stale-link-kept",
    "backup_cleanup:stale_sweep_never_changes_a_nested_link_target",
    "--apply",
    edit=both(folder("elsewhere"), lambda root: (root / STALE).symlink_to(root / "elsewhere")),
)
case(
    "sync/cleanup-deferred",
    "backup_cleanup:backup_cleanup_failure_preserves_committed_state",
    "--apply",
    edit=lock_folders("cap/active"),
    partly="cap/.active.stale-<random>",
)
case(
    "sync/claude-missing",
    "cli:missing_claude_cli_prevents_successful_registration",
    "--apply",
    state="clean",
    without=["claude"],
)
case(
    "sync/codex-missing",
    "cli:sync_apply_fails_when_required_codex_cli_is_missing",
    "--apply",
    state="clean",
    without=["codex"],
)
case(
    "sync/first-refused",
    "cli:sync_apply_fails_when_required_codex_cli_is_missing",
    "--apply",
    state="clean",
    faults=[f"once|{CODEX_ADD}|1|cannot add"],
)
case(
    "sync/refused-once",
    "cli:should_restore_exact_plugin_set_when_profile_update_rolls_back",
    "--apply",
    faults=[f"once|{CODEX_ADD}|1|cannot add"],
)
case(
    "sync/refused-always",
    "cli:failed_reregistration_restores_provider_agents_and_state",
    "--apply",
    faults=[f"always|{CODEX_ADD}|1|cannot add"],
)
case(
    "sync/profile-refused",
    "cli:should_restore_exact_plugin_set_when_profile_update_rolls_back",
    "--profile infra_runtime --apply",
    faults=[f"once|{CODEX_ADD}|1|cannot add"],
)
case(
    "sync/interrupted",
    "cli:should_restore_local_state_when_apply_is_interrupted",
    "--apply",
    faults=[f"once|{CLAUDE_INSTALL}|INT|"],
)
case(
    "sync/derivatives-fail",
    "state_checks:derivative_failure_is_reported_or_raised",
    "--apply",
    edit=write("project/scripts/generate_codex_derivatives.sh", "echo broken >&2\nexit 3\n"),
)
case(
    "sync/derivatives-missing",
    "security:agent_derivative_missing_generator_names_bash_fallback",
    "--apply",
    state="clean",
    edit=remove("project/scripts/generate_codex_derivatives.sh"),
)
case(
    "sync/collision",
    "security:standalone_collision_fails_without_deleting_it",
    "--apply",
    state="clean",
    edit=write("user/.claude/skills/run/SKILL.md", "# Mine\n"),
)
case(
    "sync/unlocked-agent",
    "security:initial_sync_refuses_an_existing_unlocked_agent",
    "--apply",
    state="clean",
    edit=write(f"project/{AGENTS[0]}", "# Mine\n"),
)
case(
    "sync/agent-diverged",
    "security:agent_divergence_refuses_remote_update",
    "--apply",
    edit=write(f"project/{AGENTS[0]}", "# Mine\n"),
)
case(
    "sync/command-link",
    "security:should_refuse_existing_command_symlink_on_first_sync",
    "--apply",
    state="clean",
    edit=both(
        write("elsewhere/run.md", "# Mine\n"),
        folder("project/.claude/commands"),
        lambda root: (root / "project" / RUN).symlink_to(root / "elsewhere/run.md"),
    ),
)
case(
    "sync/state-folder-link",
    "security:project_mir_lock_parent_must_be_a_real_project_directory",
    "--apply",
    edit=link("project/.mir", "elsewhere"),
)
case(
    "sync/fake-consumer",
    "security:fake_registry_consumer_blocks_status_apply_and_rollback_registration",
    "--apply",
    edit=patch(
        "cap/consumers.json",
        "consumers",
        "<root>/fake",
        value={"commit": "0" * 40, "plugins": {}, "profile": "code_app", "binding": "0" * 64},
    ),
)
case(
    "sync/ledger-changed",
    "security:current_consumer_binding_ledger_mutation_blocks_status_apply_and_rollback",
    "--apply",
    edit=patch("cap/consumer-bindings.json", "consumers", "<root>/project", value="0" * 64),
)
case(
    "sync/lock-forged",
    "security:partial_or_invented_legacy_enrollment_state_is_rejected",
    "--apply",
    edit=patch(f"project/{LOCK}", "plugins", "mir-extra", value=None),
)
case(
    "sync/peer-gone",
    "peer_detach:detached_legacy_schema3_apply_commits_history_and_exact_candidate_union",
    "--apply",
    state="two",
    edit=remove(f"peer/{LOCK}"),
)
case(
    "sync/peer-gone-unproven",
    "peer_detach:detached_legacy_new_detachment_requires_prior_proof",
    "--apply",
    state="two",
    edit=both(remove(f"peer/{LOCK}"), write("runtime/claude/installed", "")),
)
case(
    "sync/peer-gone-refused",
    "peer_detach:detached_legacy_schema3_rollback_uses_prior_receipt_and_rows",
    "--apply",
    state="two",
    edit=remove(f"peer/{LOCK}"),
    faults=[f"once|{CODEX_ADD}|1|cannot add"],
)
case(
    "sync/detached-returns",
    "peer_detach:detached_peer_can_return_only_through_own_authenticated_apply",
    "--apply",
    state="two",
    edit=patch("cap/consumers.json", "consumers", "<root>/project", "detached", value=True),
)
case(
    "sync/peer-behind",
    "security:adr89_pending_peer_catchup_uses_receipt_bound_candidate_config",
    "--apply",
    state="ahead",
    remote="B",
)

case(
    "sync/newly-selected-plugin",
    "security:schema4_sync_requires_update_for_legacy_lock_missing_selected_plugin",
    "--apply",
    remote="hooks",
    edit=both(
        write(f"project/{SOURCES}", REVISIONS["hooks"][SOURCES]), acknowledge("mir-lifecycle-hooks")
    ),
)

# --- update, writing ------------------------------------------------------------------------------
case(
    "update/newer",
    "cli:provider_update_refreshes_selected_native_plugin_caches",
    "--apply",
    remote="B",
)
case(
    "update/first",
    "security:schema4_sync_requires_update_for_legacy_lock_missing_selected_plugin",
    "--apply",
    state="clean",
)
case(
    "update/peer-catches-up",
    "security:adr89_pending_peer_catchup_uses_receipt_bound_candidate_config",
    "--apply",
    state="ahead",
    remote="B",
)
case(
    "update/refused-once",
    "cli:should_restore_exact_plugin_set_when_profile_update_rolls_back",
    "--apply",
    remote="B",
    faults=[f"once|{CODEX_ADD}|1|cannot add"],
)
case(
    "update/peer-refused-once",
    "security:adr89_rollback_restores_provider_with_its_prior_bound_config",
    "--apply",
    state="two",
    remote="B",
    faults=[f"once|{CODEX_ADD}|1|cannot add"],
)
case(
    "update/agent-diverged",
    "security:agent_divergence_refuses_remote_update",
    "--apply",
    remote="B",
    edit=write(f"project/{AGENTS[0]}", "# Mine\n"),
)
case(
    "update/command-diverged",
    "security:should_refuse_remote_update_when_managed_command_diverges",
    "--apply",
    remote="B",
    edit=write(f"project/{RUN}", "# Mine\n"),
)
case("update/retired", "cli:retired_project_files", "--apply", remote="retired")
case(
    "update/retired-diverged",
    "cli:retired_project_files",
    "--apply",
    remote="retired",
    edit=write(f"project/{REVIEW}", "# Mine\n"),
)
case(
    "update/retired-refused-once",
    "cli:retired_command_restored_after_registration_failure",
    "--apply",
    remote="retired",
    edit=lambda root: (root / "project" / REVIEW).chmod(0o640),
    faults=[f"once|{CODEX_ADD}|1|cannot add"],
)
case("update/kinds", "repo_kinds:apply_places_declared_kind_files", "--apply", remote="kinds")
case("update/native", "native_artifacts:placement", "--apply", remote="native", env=WITH_NATIVE)
PROJECT_ROW = write(
    "runtime/claude/rows",
    '{"id": "mir-core@mir-yoke", "version": "1.0.0", '
    '"scope": "project", "enabled": true, "projectPath": "<root>/project", '
    '"installPath": "<root>/user/.claude/plugins/cache/mir-yoke/mir-core/1.0.0"}\n',
)
case(
    "update/claude-project-row",
    "cli:claude_project_rows_move_only_stale_paths",
    "--apply",
    remote="B",
    edit=PROJECT_ROW,
)
case(
    "update/claude-project-row-refused",
    "cli:claude_project_rows_return_to_old_path_on_rollback",
    "--apply",
    remote="B",
    edit=PROJECT_ROW,
    faults=["always|claude plugin update mir-core@mir-yoke --scope project --json|1|cannot update"],
)

# --- finalize and attest, writing -----------------------------------------------------------------
RESTARTED = "--apply --after-restart"
case(
    "finalize/without-restart",
    "generation:generation_attest_finalize_preview_or_refusal_keeps_epoch",
    "--apply",
    state="attested",
)
case(
    "finalize/one-runtime-attested",
    "cli:finalize_requires_runtime_path_hash_evidence",
    RESTARTED,
    state="claude-attested",
)
case(
    "finalize/runtime-drift",
    "mcp:drift_blocks_finalization_and_ready",
    RESTARTED,
    state="attested",
    edit=write("codex/plugins/cache/mir-yoke/mir-core/1.0.0/skills/run/SKILL.md", "# Mine\n"),
)
case(
    "finalize/provider-tampered",
    "cli:apply_attestation_and_finalization_revalidate_state_inside_apply_guard",
    RESTARTED,
    state="attested",
    edit=write(f"cap/active/{CORE}", "# Mine\n"),
)
case(
    "finalize/guard-held",
    "cli:should_serialize_concurrent_sync_before_preserving_both_consumers",
    RESTARTED,
    state="attested",
    edit=folder("cap/.apply.lock"),
)
case(
    "finalize/mcp-not-attested",
    "cli:finalize_requires_runtime_path_hash_evidence",
    RESTARTED,
    state="mcp",
)
case(
    "attest/missing-skill",
    "cli:attest_requires_expected_skills_and_new_session",
    "--runtime claude-code --observed-skill mir-core:run --apply",
    state="synced",
    env=CLAUDE,
)
case(
    "attest/installing-session",
    "cli:attest_requires_expected_skills_and_new_session",
    f"{AS_CODEX} --apply",
    state="synced",
    env={"CODEX_THREAD_ID": "installing-session"},
)
case(
    "attest/runtime-drift",
    "mcp:drift_blocks_finalization_and_ready",
    f"{AS_CLAUDE} --apply",
    state="synced",
    env=CLAUDE,
    edit=write("runtime/claude/installed", ""),
)
case(
    "attest/provider-tampered",
    "cli:apply_attestation_and_finalization_revalidate_state_inside_apply_guard",
    f"{AS_CLAUDE} --apply",
    state="synced",
    env=CLAUDE,
    edit=write(f"cap/active/{CORE}", "# Mine\n"),
)
case(
    "attest/guard-held",
    "cli:should_serialize_concurrent_sync_before_preserving_both_consumers",
    f"{AS_CLAUDE} --apply",
    state="synced",
    env=CLAUDE,
    edit=folder("cap/.apply.lock"),
)
HOOK_SKILLS = f"{AS_CLAUDE} --observed-skill mir-lifecycle-hooks:continue"
HOOKS = " ".join(f"--observed-hook mir-lifecycle-hooks:{event}" for event in HOOK_EVENTS)
case(
    "attest/hooks",
    "cli:cli_accepts_runtime_skill_and_hook_attestation",
    f"{HOOK_SKILLS} {HOOKS} --apply",
    state="hooks",
    env=CLAUDE,
)
case(
    "attest/hooks-missing",
    "cli:finalize_requires_fresh_observation_of_selected_plugin_hooks",
    f"{HOOK_SKILLS} --apply",
    state="hooks",
    env=CLAUDE,
)
EVIDENCE = "--mcp-evidence <root>/tmp/evidence.json --apply"
case(
    "attest/mcp-claude",
    "mcp:claude_attestation_keeps_symlinked_install_path",
    f"{AS_CLAUDE} {EVIDENCE}",
    state="mcp",
    env=CLAUDE,
    edit=mcp_evidence("claude-code", "claude-session"),
)
case(
    "attest/mcp-codex",
    "mcp:mcp_attestation_rejects_incomplete_or_wrong_evidence",
    f"{AS_CODEX} {EVIDENCE}",
    state="mcp",
    env=CODEX,
    edit=mcp_evidence("codex-cli-desktop", "codex-session"),
)
case(
    "attest/mcp-other-session",
    "mcp:mcp_attestation_rejects_incomplete_or_wrong_evidence",
    f"{AS_CODEX} {EVIDENCE}",
    state="mcp",
    env=CODEX,
    edit=mcp_evidence("codex-cli-desktop", "other-session"),
)
case(
    "attest/mcp-without-evidence",
    "mcp:mcp_attestation_rejects_incomplete_or_wrong_evidence",
    f"{AS_CODEX} --apply",
    state="mcp",
    env=CODEX,
)

# --- What the reader says of the later states -----------------------------------------------------
case("status/hooks", "cli:registration_plan_names_hook_trust_and_observation", "", state="hooks")
case(
    "status/native",
    "native_artifacts:manager_materializes_and_verifies_artifacts",
    "",
    state="native",
    env=WITH_NATIVE,
)
case(
    "status/native-tampered",
    "native_artifacts:manager_materializes_and_verifies_artifacts",
    "",
    state="native",
    env=WITH_NATIVE,
    edit=write("cap/active/plugins/mir-core/bin/tool", "other\n", 0o755),
)
case(
    "status/newer", "cli:provider_update_refreshes_selected_native_plugin_caches", "", state="newer"
)

# --- An enrollment of a release before the ledger -------------------------------------------------
OLDER = "security:legacy_consumers_enroll_bindings_one_at_a_time_without_registry_deadlock"
case("status/older-enrollment", OLDER, "", state="two", edit=older_enrollment)
case("sync/older-enrollment", OLDER, "--apply", state="two", edit=older_enrollment)
case(
    "sync/older-enrollment-invented",
    "security:partial_or_invented_legacy_enrollment_state_is_rejected",
    "--apply",
    state="two",
    edit=both(older_enrollment, patch(f"project/{LOCK}", "consumer_binding", value="0" * 64)),
)
case(
    "status/older-receipt",
    "security:should_reject_simultaneous_state_schema_downgrade_under_schema3",
    "",
    edit=both(
        patch(f"project/{LOCK}", "schema_version", value=1),
        patch(f"project/{LOCK}", "marketplaces", value=None),
        patch("cap/active.json", "schema_version", value=1),
        patch("cap/active.json", "marketplaces", value=None),
        patch("cap/active.json", "materialized_plugins", value=None),
        patch("cap/consumers.json", "schema_version", value=1),
        patch("cap/consumers.json", "active_plugins", value=None),
    ),
)

# --- The same accounts, seen from a project that is not enrolled ----------------------------------
# The native console answers every case of this family without Python.
ALONE = "cli:should_report_healthy_provider_for_global_only_consumer_without_local_config"
UNLOCKED = both(
    remove(f"project/{LOCK}"),
    patch("cap/consumers.json", "consumers", "<root>/project", value=None),
)


def codex_settings(old: str, new: str) -> Edit:
    def edit(root: Path) -> None:
        path = root / "codex/config.toml"
        body = path.read_text(encoding="utf-8")
        assert old in body
        path.write_text(body.replace(old, new), encoding="utf-8")

    return edit


def alone(name: str, *edits: Edit, state: str = "active", **more: object) -> None:
    """No configuration and no lock: the project only uses what the account has."""
    files = [SOURCES] if state == "clean" else [SOURCES, LOCK]
    edit = both(*(remove(f"project/{path}") for path in files), *edits)
    CASES.append(
        {
            "name": f"unenrolled/{name}",
            "pinned_by": [f"tests/test_capability_{ALONE.replace(':', '.py::test_')}"],
            "state": state,
            "argv": ["status", "--json"],
            "edit": edit,
            **more,
        }
    )


for seen in [one for one in CASES if one["name"].startswith("status/")]:
    name = seen["name"].partition("/")[2]
    if name in {
        "claude-missing",
        "codex-row-missing",
        "claude-project-row-only",
        "claude-project-row-beside",
        "claude-list-fails",
        "codex-cache-link",
        "cache-drift",
        "provider-tampered",
        "approved-release-receipt",
        "hooks",
        "native",
        "native-tampered",
        "mcp",
        "newer",
    }:
        kept = {key: seen[key] for key in ("env", "without", "faults") if key in seen}
        alone(name, *([seen["edit"]] if "edit" in seen else []), state=seen["state"], **kept)
alone("no-provider", state="clean")
alone("no-provider-default-home", state="clean", env=HOME)
alone("codex-missing", without=["codex"])
alone("codex-home-missing", env={"CODEX_HOME": "<root>/none"})
alone("codex-settings-missing", remove("codex/config.toml"))
alone("codex-market-without-source", codex_settings("source = ", "path = "))
alone(
    "more-packages-than-the-receipt", patch("cap/active.json", "plugins", "mir-extra", value=None)
)
alone("codex-list-is-no-json", write("runtime/codex/rows", "{\n"))


def only_row(runtime: str, row: str) -> Edit:
    """The runtime lists this one row."""
    return both(
        write(f"runtime/{runtime}/installed", ""), write(f"runtime/{runtime}/rows", row + "\n")
    )


CLAUDE_CORE = '"installPath": "<root>/user/.claude/plugins/cache/mir-yoke/mir-core/1.0.0"'
alone(
    "codex-version-unsafe",
    only_row("codex", '{"name": "mir-core", "version": "../1", "enabled": true}'),
)
alone(
    "codex-other-provider",
    codex_settings("/cap/active", "/elsewhere/active"),
)
alone("codex-remote-provider", codex_settings('"local"', '"git"'))
alone("codex-switched-off", codex_settings("enabled = true", "enabled = false"))
alone("codex-without-market", codex_settings("marketplaces.mir-yoke", "marketplaces.other"))
alone(
    "claude-disabled",
    only_row("claude", f'{{"id": "mir-core@mir-yoke", "enabled": false, {CLAUDE_CORE}}}'),
)
alone(
    "claude-without-path",
    only_row("claude", '{"id": "mir-core@mir-yoke", "scope": "user", "enabled": true}'),
)
alone(
    "claude-row-of-another-path",
    write(
        "runtime/claude/rows",
        '{"id": "mir-core@mir-yoke", "scope": "project", "enabled": true, "path": "<root>/x"}\n'
        '{"id": "mir-extra@mir-yoke", "scope": "user", "status": "enabled"}\n',
    ),
)
alone(
    "claude-installed-elsewhere",
    only_row(
        "claude",
        '{"name": "mir-core", "scope": "user", "status": "enabled", "path": "<root>/none/./x"}',
    ),
)
alone(
    "claude-empty-fields",
    only_row(
        "claude",
        '{"name": "", "id": "mir-core@mir-yoke", "scope": "user", "enabled": true, '
        f'"installedPath": "", {CLAUDE_CORE}}}',
    ),
)
alone("codex-cache-folder-link", link("codex/plugins/cache", "elsewhere"))
alone("remote-provider-in-the-record", codex_settings('"local"', '"git"'), env=HOME)
alone(
    "server-with-a-python-cache",
    write("codex/plugins/cache/mir-yoke/mir-mcp/1.0.0/__pycache__/x.pyc", ""),
    state="mcp",
)
AHEAD = tree_digest({**REVISIONS["A"], CORE: "# Newer\n"}, "plugins/mir-core")
alone(
    "runtimes-ahead-of-the-provider",
    write("codex/plugins/cache/mir-yoke/mir-core/1.0.0/skills/run/SKILL.md", "# Newer\n"),
    write("user/.claude/plugins/cache/mir-yoke/mir-core/1.0.0/skills/run/SKILL.md", "# Newer\n"),
    patch("cap/active.json", "plugins", "mir-core", value=AHEAD),
    patch("cap/consumers.json", "active_plugins", "mir-core", value=AHEAD),
)
alone("receipt-of-another-digest", patch("cap/active.json", "plugins", "mir-core", value="0" * 64))
alone("receipt-without-plugins", patch("cap/active.json", "plugins", value=None))
alone("receipt-of-another-place", patch("cap/active.json", "materialized_root", value="<x>"))
alone(
    "receipt-of-another-marketplace",
    patch(
        "cap/active.json", "marketplaces", ".claude-plugin/marketplace.json", value={"sha256": "0"}
    ),
)
alone("receipt-with-a-server", patch("cap/active.json", "mcp_packages", value={"mir-mcp": {}}))
alone("receipt-of-more-packages", patch("cap/active.json", "materialized_plugins", value={}))
alone(
    "receipt-with-an-approval",
    patch("cap/active.json", "consumer_digest_acknowledgements", "mir-core", value="0" * 64),
)
alone("receipt-without-configuration", patch("cap/active.json", "config_sha256", value=None))
alone("registry-of-another-commit", patch("cap/consumers.json", "active_commit", value="0" * 40))
alone("registry-of-other-plugins", patch("cap/consumers.json", "active_plugins", value={}))
alone(
    "hooks-unapproved",
    patch("cap/active.json", "consumer_digest_acknowledgements", value={}),
    state="hooks",
)

# The project has a configuration of its own: a skill of either home may stand in the way.
own = {
    "pinned_by": [
        "tests/test_capability_cli.py::test_local_config_without_enrollment_reports_not_enrolled"
    ]
}
for name, state, edit, words in (
    ("own-configuration", "active", UNLOCKED, "--json"),
    (
        "own-configuration-provider-missing",
        "active",
        both(UNLOCKED, lambda root: (root / "cap/active").rename(root / "elsewhere")),
        "--json",
    ),
    (
        "own-configuration-of-an-older-receipt",
        "active",
        both(
            UNLOCKED,
            patch("cap/active.json", "config_sha256", value=None),
            remove(f"cap/active/{SOURCES}"),
            lambda root: (root / "cap/active/config").rmdir(),
        ),
        "--json",
    ),
    (
        "own-configuration-collision",
        "clean",
        write("project/.claude/skills/run/SKILL.md", "# Mine\n"),
        "--json",
    ),
    ("leftover-lock", "active", remove(f"project/{SOURCES}"), "--json"),
    ("own-configuration-with-hooks", "hooks", UNLOCKED, "--json"),
    (
        "own-configuration-incomplete",
        "active",
        both(
            UNLOCKED,
            remove("project/config/project-hooks.json"),
            link("project/.claude/settings.json", "elsewhere.json"),
            link("project/.codex", "elsewhere"),
            write("project/.agents/skills/keep/SKILL.md", "# Mine\n"),
            write("user/.agents/skills/review/SKILL.md", "# Mine\n"),
            write("cap/active/plugins/mir-core/skills/more/SKILL.md", "# More\n"),
            write("project/.claude/skills/more/SKILL.md", "# Mine\n"),
        ),
        "--profile infra_runtime",
    ),
    ("named-configuration", "active", UNLOCKED, f"--config <root>/peer/{SOURCES} --json"),
):
    CASES.append(
        {
            "name": f"unenrolled/{name}",
            "state": state,
            "argv": ["status", *words.split()],
            "edit": edit,
            **own,
        }
    )
