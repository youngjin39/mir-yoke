"""The recorded capability cases.

Each names the Python test that pins the behaviour: for a refusal one that meets the same message,
for the others the nearest test of the same rule.
"""

from __future__ import annotations

import hashlib
import json
import shutil
from collections.abc import Callable
from pathlib import Path

from provider import (
    AGENTS,
    HOOK_EVENTS,
    NATIVE,
    NATIVE_SERVER,
    PLATFORM,
    RELEASED,
    REVIEW,
    RUN,
    SOURCES,
    TARGET,
    URL,
    older_sources,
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
    "mcp-claude": {"after": "attest/mcp-claude"},
    "mcp-attested": {"after": "attest/mcp-both"},
    "mcp-active": {"after": "finalize/mcp"},
    "smaller": {"after": "update/smaller"},
    "first": {"after": "older/first-form"},
    "first-two": {"after": "older/first-form-of-a-peer"},
    "second": {"after": "older/second-form"},
    "mixed": {"after": "sync/older-enrollment"},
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
# A state file that is no text is a fault. Beside a guard it counts as half written, as any other.
for family, start in {"status": "active", "check": "active", "finalize": "attested"}.items():
    case(
        f"{family}/no-text-beside-a-guard",
        "reader_consistency:reader_unmarked_home_guard_present_retries_then_busy",
        "",
        state=start,
        edit=both(
            lambda root: (root / "cap/consumers.json").write_bytes(b"\xff"),
            folder("cap/.apply.lock"),
        ),
        polls=True,
    )
    case(
        f"{family}/no-text",
        "reader_consistency:reader_unmarked_home_guard_present_retries_then_busy",
        "",
        state=start,
        edit=lambda root: (root / "cap/consumers.json").write_bytes(b"\xff"),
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
    "claude-row-of-a-package-that-is-off",
    write(
        "runtime/claude/rows",
        f'{{"id": "mir-mcp@mir-yoke", "scope": "user", "enabled": false, {CLAUDE_CORE}}}\n',
    ),
)
alone(
    "codex-two-rows-of-one-package",
    write(
        "runtime/codex/rows",
        '{"name": "mir-core", "version": "1.0.0", "enabled": true, "scope": "user"}\n',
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
# The runtime is held against the receipt, not against the rules for a package of this release.
MORE = {**REVISIONS["A"], "plugins/mir-core/agents/x.md": "x"}
alone(
    "claude-package-with-one-file-more-in-the-receipt",
    write("user/.claude/plugins/cache/mir-yoke/mir-core/1.0.0/agents/x.md", "x"),
    patch("cap/active.json", "plugins", "mir-core", value=tree_digest(MORE, "plugins/mir-core")),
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
alone(
    "skill-that-leads-nowhere",
    folder("user/.claude/skills"),
    lambda root: (root / "user/.claude/skills/run").symlink_to(root / "none"),
)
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

# --- Enrolled projects, each part of the state against the others ---------------------------------
# The native console answers every case of this family without Python.
case(
    "attest/mcp-both",
    "mcp:claude_attestation_keeps_symlinked_install_path",
    f"{AS_CODEX} {EVIDENCE}",
    state="mcp-claude",
    env=CODEX,
    edit=mcp_evidence("codex-cli-desktop", "codex-session"),
)
case("finalize/mcp", "mcp:drift_blocks_finalization_and_ready", RESTARTED, state="mcp-attested")
FAKE = "security:fake_registry_consumer_blocks_status_apply_and_rollback_registration"
LEDGER = "security:current_consumer_binding_ledger_mutation_blocks_status_apply_and_rollback"
DETACHED = "peer_detach:detached_status_reports_persisted_row_without_borrowed_discovery"
DISCOVERY = "cli:attest_requires_expected_skills_and_new_session"
MARKED = "reader_consistency:reader_drift_with_guard_absent_is_unmarked_plus_field"
SERVER = "mcp:mcp_attestation_rejects_incomplete_or_wrong_evidence"
RECEIPT, ROWS, BINDINGS = "cap/active.json", "cap/consumers.json", "cap/consumer-bindings.json"
OWN = ("consumers", "<root>/project")
PEER = ("consumers", "<root>/peer")


def enrolled(name: str, pinned_by: str, *edits: Edit, argv: str = "", **more: object) -> None:
    CASES.append(
        {
            "name": f"enrolled/{name}",
            "pinned_by": [f"tests/test_capability_{pinned_by.replace(':', '.py::test_')}"],
            "state": more.pop("state", "active"),
            "argv": ["status", "--json", *argv.split()],
            "edit": both(*edits),
            **more,
        }
    )


def to_lock(*keys: object, value: object) -> Edit:
    return patch(f"project/{LOCK}", *keys, value=value)


def to_row(*keys: object, value: object) -> Edit:
    return patch(ROWS, *OWN, *keys, value=value)


enrolled("lock-without-row", FAKE, patch(ROWS, *OWN, value=None))
enrolled("row-without-lock", FAKE, remove(f"project/{LOCK}"))
enrolled("row-that-is-text", FAKE, patch(ROWS, *OWN, value="x"))
enrolled("rows-that-are-a-list", FAKE, patch(ROWS, "consumers", value=[]))
enrolled("registry-of-another-commit", FAKE, patch(ROWS, "active_commit", value="0" * 40))
enrolled(
    "registry-and-receipt-of-another-commit",
    FAKE,
    patch(ROWS, "active_commit", value="0" * 40),
    patch(RECEIPT, "commit", value="0" * 40),
)
enrolled(
    "registry-of-an-older-form-without-a-lock",
    FAKE,
    remove(f"project/{LOCK}"),
    patch(ROWS, "schema_version", value=2),
)
enrolled(
    "row-of-another-commit-with-an-older-configuration",
    FAKE,
    remove(f"project/{LOCK}"),
    write(f"project/{SOURCES}", text(older_sources(2))),
    patch(ROWS, "active_commit", value="0" * 40),
)
enrolled(
    "registry-and-receipt-of-no-commit",
    FAKE,
    patch(ROWS, "active_commit", value="x"),
    patch(RECEIPT, "commit", value="x"),
)
for name, value in {"without-packages": {}, "with-a-list-of-packages": ["x"]}.items():
    enrolled(
        f"account-{name}",
        FAKE,
        patch(RECEIPT, "plugins", value=value),
        patch(ROWS, "active_plugins", value=value),
        patch(ROWS, "consumers", value={}),
    )
enrolled(
    "detached-row-of-an-older-form-without-a-lock",
    FAKE,
    remove(f"project/{LOCK}"),
    write(f"project/{SOURCES}", text(older_sources(2))),
    patch(ROWS, "schema_version", value=2),
    to_row("detached", value=True),
)
enrolled(
    "peer-row-without-packages",
    FAKE,
    patch(ROWS, *PEER, "plugins", value=[]),
    state="two",
)
enrolled(
    "peer-row-without-a-binding",
    FAKE,
    patch(ROWS, *PEER, "binding", value=None),
    patch(BINDINGS, *PEER, value=None),
    state="two",
)
enrolled(
    "digest-that-is-a-number",
    FAKE,
    to_row("plugins", "mir-core", value=1),
    to_lock("plugins", "mir-core", "sha256", value=1),
)
enrolled("lock-with-more-of-a-package", FAKE, to_lock("plugins", "mir-core", "x", value=1))
enrolled("row-with-one-package-more", FAKE, to_row("plugins", "mir-mcp", value="0" * 64))
enrolled(
    "no-commit-in-row-and-lock", FAKE, to_row("commit", value=None), to_lock("source", value="x")
)
enrolled(
    "provider-configuration-that-is-gone",
    FAKE,
    link("cap/active/config", "elsewhere"),
    remove("cap/active/config"),
)
enrolled(
    "provider-configuration-that-leads-nowhere",
    FAKE,
    patch(RECEIPT, "config_sha256", value=None),
    link("cap/active/config", "elsewhere"),
    lambda root: (root / "elsewhere").rename(root / "none"),
)
enrolled("registry-of-a-newer-form", FAKE, patch(ROWS, "schema_version", value=4))
enrolled("registry-of-other-plugins", FAKE, patch(ROWS, "active_plugins", value={}))
for name, value in {
    "commit": "x",
    "plugins": {"mir-core": "x"},
    "profile": "other",
    "binding": "0" * 64,
}.items():
    enrolled(
        f"peer-row-of-another-{name}", FAKE, patch(ROWS, *PEER, name, value=value), state="two"
    )
enrolled(
    "peer-row-of-an-unknown-package",
    FAKE,
    patch(ROWS, *PEER, "plugins", "other", value="0" * 64),
    state="two",
)
enrolled("row-of-another-commit", FAKE, to_row("commit", value="0" * 40))
enrolled("row-of-another-digest", FAKE, to_row("plugins", "mir-core", value="0" * 64))
enrolled("row-of-fewer-packages", FAKE, to_row("plugins", "mir-extra", value=None))
enrolled("row-without-packages", FAKE, to_row("plugins", value={}))
enrolled("row-of-another-binding", FAKE, to_row("binding", value="0" * 64))
enrolled(
    "evidence-of-an-unknown-kind",
    FAKE,
    patch(RECEIPT, "discovery", "<root>/project", "claude-code", "attestation_kind", value="x"),
)
enrolled("row-that-is-not-detached", DETACHED, to_row("detached", value=False))
enrolled(
    "ledger-that-is-a-folder",
    LEDGER,
    remove(BINDINGS),
    lambda root: (root / BINDINGS).mkdir(0o600),
)
enrolled("ledger-of-a-newer-form", LEDGER, patch(BINDINGS, "schema_version", value=2))
enrolled("ledger-without-rows", LEDGER, patch(BINDINGS, "consumers", value=[]))
enrolled("ledger-of-another-digest", LEDGER, patch(BINDINGS, *OWN, value="x"))
enrolled("ledger-gone", LEDGER, remove(BINDINGS))
enrolled("ledger-link", LEDGER, link(BINDINGS, "elsewhere"), generation="stable")

LOCKED = "security:adr89_should_advance_provider_and_leave_peer_local_integration_pending"
for name, keys, value in (
    ("lock-of-another-commit", ("source", "commit"), "0" * 40),
    ("lock-without-commit", ("source", "commit"), None),
    ("lock-without-source", ("source",), None),
    ("lock-of-another-digest", ("plugins", "mir-core", "sha256"), "0" * 64),
    ("lock-of-fewer-packages", ("plugins", "mir-extra"), None),
    ("lock-of-a-foreign-package", ("plugins", "other"), {"sha256": "0" * 64}),
    ("lock-of-an-older-form", ("schema_version",), 1),
    ("lock-without-marketplaces", ("marketplaces",), None),
    ("lock-of-another-marketplace", ("marketplaces", ".claude-plugin/marketplace.json"), {}),
    ("lock-of-another-binding", ("consumer_binding",), "0" * 64),
    ("lock-without-binding", ("consumer_binding",), None),
    ("lock-without-registration", ("registration",), None),
    ("lock-that-was-not-finalized", ("registration", "status"), "restart_required"),
    ("lock-of-another-agent", ("agents", AGENTS[0], "sha256"), "0" * 64),
    ("lock-without-agents", ("agents",), None),
    ("lock-with-a-list-of-agents", ("agents",), []),
    ("lock-with-a-list-of-commands", ("commands",), []),
    ("lock-with-a-list-of-packages", ("plugins",), []),
    ("lock-with-a-profile-number", ("profile",), 1),
    ("lock-without-profile", ("profile",), None),
    ("lock-with-the-server-only", ("plugins", "mir-mcp"), {}),
):
    enrolled(name, LOCKED, to_lock(*keys, value=value))
enrolled("lock-of-another-command", LOCKED, to_lock("commands", RUN, "codex_skill", value="x"))
enrolled("command-gone", LOCKED, remove(f"project/{RUN}"))
enrolled("lock-link", LOCKED, link(f"project/{LOCK}", "elsewhere"))
enrolled(
    "lock-of-another-contract",
    LOCKED,
    to_lock("plugins", "mir-mcp", "mcp", "runtimes", value=[]),
    state="mcp-active",
)
enrolled("collision", LOCKED, write("project/.agents/skills/run/SKILL.md", "# Mine\n"))
enrolled("project-file-gone", LOCKED, remove("project/config/project-hooks.json"))
enrolled("empty-profile", LOCKED, argv="--profile=")
enrolled(
    "server-that-the-configuration-does-not-know",
    LOCKED,
    patch(f"project/{SOURCES}", "schema_version", value=4),
    patch(f"project/{SOURCES}", "plugins", "mir-mcp", value=None),
    patch(
        f"project/{SOURCES}",
        "plugin_component_policy",
        "admitted_package_kinds",
        value=["skills", "skills-hooks"],
    ),
    state="mcp",
)

for name, keys, value in (
    ("another-skill", ("claude-code", "observed_skills"), ["mir-core:run"]),
    ("another-commit", ("claude-code", "commit"), "0" * 40),
    ("other-packages", ("claude-code", "plugins"), {}),
    ("no-session", ("claude-code", "session_id"), None),
    ("a-session-with-a-space", ("claude-code", "session_id"), "a b"),
    ("a-session-with-a-dash", ("claude-code", "session_id"), "-a"),
    ("a-long-session", ("claude-code", "session_id"), "a" * 257),
    ("the-installing-session", ("codex-cli-desktop", "session_id"), "installing-session"),
    ("a-foreign-observation", ("claude-code", "observed_mcp"), {"x": 1}),
    ("one-runtime", ("claude-code",), None),
):
    keys = ("discovery", "<root>/project", *keys)
    enrolled(f"discovery-of-{name}", DISCOVERY, patch(RECEIPT, *keys, value=value))


def hooks_seen(kind: str, events: list[str]) -> Edit:
    """Claude Code attested the hook package, with this kind of proof."""

    def edit(root: Path) -> None:
        lock = json.loads((root / f"project/{LOCK}").read_text(encoding="utf-8"))
        packages = {name: row["sha256"] for name, row in lock["plugins"].items()}
        names = [word for word in HOOK_SKILLS.split() if ":" in word]
        row = {
            "commit": lock["source"]["commit"],
            "plugins": packages,
            "session_id": "a",
            "observed_skills": names,
            "observed_hooks": [f"mir-lifecycle-hooks:{event}" for event in events],
            "attestation_kind": kind,
        }
        value = {"claude-code": row}
        patch(RECEIPT, "discovery", "<root>/project", value=value)(root)

    return edit


SEEN = "cli:finalize_requires_fresh_observation_of_selected_plugin_hooks"
enrolled(
    "hooks-seen",
    SEEN,
    hooks_seen("operator-observed-runtime-catalog-and-hooks", HOOK_EVENTS),
    state="hooks",
)
enrolled(
    "hooks-seen-without-one",
    SEEN,
    hooks_seen("operator-observed-runtime-catalog-and-hooks", HOOK_EVENTS[1:]),
    state="hooks",
)
enrolled("hooks-seen-otherwise", SEEN, hooks_seen("other", HOOK_EVENTS), state="hooks")

for name, root, more in (
    ("in-the-project", "<root>/project/x", {}),
    ("above-the-project", "<root>", {}),
    ("in-the-home", "<root>/cap/x", {}),
    ("in-codex", "<root>/codex", {}),
    ("in-claude", "<root>/user/.claude/x", {}),
    ("of-the-root", "/", {}),
    ("of-a-relative-path", "x", {}),
    ("of-a-path-with-a-parent", "/srv/../x", {}),
    ("of-a-path-with-a-slash", "/srv/x/", {}),
    ("that-is-sound", "/srv/x", {}),
    ("of-another-commit", "/srv/x", {"commit": "x"}),
    ("of-another-digest", "/srv/x", {"plugins": {"mir-core": "x"}}),
    ("without-packages", "/srv/x", {"plugins": []}),
    ("without-a-profile", "/srv/x", {"profile": 1}),
    ("of-another-binding", "/srv/x", {"binding": "0" * 64}),
    ("of-no-binding", "/srv/x", {"binding": 1}),
    ("that-is-not-detached", "/srv/x", {"detached": 1}),
    ("of-a-package-that-left", "/srv/x", {"plugins": {"other": "0" * 64}}),
    ("of-a-package-of-its-own", "/srv/x", {"plugins": {"mir-mcp": "0" * 64}}),
    ("of-a-name-with-a-zero", "/srv/\0x", {}),
):
    row = {
        "commit": "1" * 40,
        "plugins": {"mir-core": "0" * 64},
        "profile": "code_app",
        "binding": "d" * 64,
        "detached": True,
        **more,
    }
    enrolled(
        f"detached-row-{name}",
        DETACHED,
        patch(ROWS, "consumers", root, value=row),
        patch(BINDINGS, "consumers", root, value="d" * 64),
    )

# --- What an operator saw of the server -----------------------------------------------------------
# The provider is ready while one project proves the server in both runtimes.
PROOF = ("discovery", "<root>/project", "codex-cli-desktop")
alone("server-observed", state="mcp-active")
enrolled("server-observed", SERVER, state="mcp-active")
enrolled(
    "server-observed-with-other-tools",
    SERVER,
    patch(RECEIPT, *PROOF, "observed_mcp", "mir-mcp", "tools_list", "sha256", value="c" * 64),
    state="mcp-active",
)
alone("server-observed-once", patch(RECEIPT, *PROOF, value=None), state="mcp-active")
alone("server-never-observed", patch(RECEIPT, "discovery", value=[]), state="mcp-active")
alone(
    "server-observed-by-an-older-kind",
    patch(RECEIPT, *PROOF, "attestation_kind", value="operator-observed-runtime-catalog-and-hooks"),
    state="mcp-active",
)
alone("server-of-another-commit", to_row("commit", value="0" * 40), state="mcp-active")
alone("server-of-another-digest", to_row("plugins", "mir-core", value="0" * 64), state="mcp-active")
alone(
    "server-that-no-project-selects", to_row("plugins", "mir-mcp", value=None), state="mcp-active"
)
alone("server-of-a-detached-project", to_row("detached", value=True), state="mcp-active")
for name, keys, value in (
    ("nothing", (), None),
    ("another-digest", ("installed_sha256",), "0" * 64),
    ("another-client", ("client",), "claude-code"),
    ("no-client-version", ("client_version",), " "),
    ("a-long-client-version", ("client_version",), "x" * 4097),
    ("another-session", ("session_id",), "other"),
    ("a-relative-folder", ("session_cwd",), "project"),
    ("a-relative-folder-that-exists", ("session_cwd",), "."),
    ("a-folder-that-is-gone", ("session_cwd",), "<root>/none"),
    ("a-file-as-its-folder", ("session_cwd",), f"<root>/{RECEIPT}"),
    ("a-folder-of-the-provider", ("session_cwd",), "<root>/cap/active/config"),
    ("another-platform", ("platform",), "windows"),
    ("a-relative-interpreter", ("interpreter", "executable"), "python3"),
    ("an-old-interpreter", ("interpreter", "version"), "3.10.9"),
    ("a-short-version", ("interpreter", "version"), "3.12"),
    ("a-version-with-a-word", ("interpreter", "version"), "3.12.x"),
    ("a-version-with-a-gap", ("interpreter", "version"), "3..1"),
    ("a-version-with-a-letter", ("interpreter", "version"), "3.x.1"),
    ("another-major-version", ("interpreter", "version"), "4.12.1"),
    ("more-of-the-interpreter", ("interpreter", "x"), 1),
    ("another-backend", ("backend",), {"kind": "node"}),
    ("a-native-backend-without-a-record", ("backend",), {"kind": "native"}),
    ("another-server", ("server",), "other"),
    ("another-protocol", ("protocol_version",), "2024-11-05"),
    ("the-other-protocol", ("protocol_version",), "2025-11-25"),
    ("another-launcher", ("launcher", "command"), "python"),
    ("an-environment", ("launcher", "env"), {"A": "b"}),
    ("another-tool", ("tools", 0, "name"), "other"),
    ("more-of-a-tool", ("tools", 0, "x"), 1),
    ("a-tool-without-a-raw-name", ("tools", 0, "raw_name"), ""),
    ("two-tools-of-one-raw-name", ("tools", 0, "raw_name"), "mcp__mir-mcp__ontology_lookup"),
    ("fewer-tools", ("tools",), []),
    ("fewer-calls", ("safe_calls", "handoff_pins"), None),
    ("more-of-a-call", ("safe_calls", "handoff_pins", "x"), 1),
    ("a-failed-call", ("safe_calls", "handoff_pins", "is_error"), True),
    ("a-call-that-is-not-good", ("safe_calls", "handoff_pins", "ok"), "yes"),
    ("a-call-without-a-digest", ("safe_calls", "handoff_pins", "result_sha256"), "x"),
    ("a-call-without-arguments", ("safe_calls", "handoff_pins", "arguments"), []),
    ("a-call-with-a-foreign-argument", ("safe_calls", "handoff_pins", "arguments", "x"), 1),
    ("a-relative-root", ("safe_calls", "handoff_pins", "arguments", "target_root"), "x"),
    ("more-fields", ("x",), 1),
    ("another-size", ("tools_list", "bytes"), 0),
    ("a-large-list", ("tools_list", "bytes"), 16385),
    ("a-size-with-a-point", ("tools_list", "bytes"), 1.0),
    ("no-tokens", ("tools_list", "tokens"), 0),
    ("many-tokens", ("tools_list", "tokens"), 6001),
    ("no-first-tokens", ("tools_list", "initial_tokens"), 0),
    ("fewer-than-no-tokens", ("tools_list", "after_call_tokens"), -1),
    ("tokens-in-words", ("tools_list", "initial_tokens"), "many"),
    ("a-list-without-a-digest", ("tools_list", "sha256"), "x"),
    ("no-tokenizer", ("tools_list", "tokenizer"), ""),
    ("another-loading", ("tools_list", "deferred_loading"), "x"),
    ("a-deferred-list", ("tools_list", "deferred_loading"), "observed"),
    ("more-of-the-list", ("tools_list", "x"), 1),
):
    keys = (*PROOF, "observed_mcp", *(("mir-mcp", *keys) if keys else ()))
    alone(f"server-observed-with-{name}", patch(RECEIPT, *keys, value=value), state="mcp-active")


def of_both(*keys: str, value: object) -> Edit:
    """The same change of what each runtime showed."""
    return both(
        *(
            patch(RECEIPT, *PROOF[:2], runtime, *keys, value=value)
            for runtime in ("claude-code", PROOF[2])
        )
    )


for name, key, value in (
    ("the-same-large-list", "bytes", 16385),
    ("the-same-empty-list", "bytes", 0),
    ("the-same-damaged-digest", "sha256", "x"),
):
    size = ("observed_mcp", "mir-mcp", "tools_list", key)
    alone(f"server-observed-by-both-with-{name}", of_both(*size, value=value), state="mcp-active")


def native_server(**changes: object) -> Edit:
    """An install placed the native server of the receipt beside the script, and Codex used it."""
    package = "codex/plugins/cache/mir-yoke/mir-mcp/1.0.0"
    pin = json.loads(REVISIONS["native"][LOCK])["native_artifacts"]["tool"]["targets"][TARGET]
    placed = {"target": TARGET, "sha256": pin["sha256"], "size": pin["size"]}
    record = {"plugin": "mir-mcp", "install_path": "bin/mir-mcp", "targets": {TARGET: pin}}
    backend = {"kind": "native", "target": TARGET, "artifact_sha256": pin["sha256"]}
    return both(
        write(f"{package}/bin/mir-mcp", NATIVE, 0o755),
        write(f"{package}/bin/native-artifacts.json", text({"mir-mcp": placed})),
        patch(RECEIPT, "native_artifacts", value={"mir-mcp": record}),
        patch(RECEIPT, *PROOF, "observed_mcp", "mir-mcp", "backend", value={**backend, **changes}),
    )


alone("native-server-observed", native_server(), state="mcp-active")
alone("native-server-of-another-digest", native_server(artifact_sha256="x"), state="mcp-active")
alone("native-server-of-another-target", native_server(target="x"), state="mcp-active")
alone(
    "native-server-that-does-not-run",
    native_server(),
    lambda root: (root / "codex/plugins/cache/mir-yoke/mir-mcp/1.0.0/bin/mir-mcp").chmod(0o644),
    state="mcp-active",
)
alone(
    "native-server-that-was-not-placed",
    native_server(),
    remove("codex/plugins/cache/mir-yoke/mir-mcp/1.0.0/bin/mir-mcp"),
    remove("codex/plugins/cache/mir-yoke/mir-mcp/1.0.0/bin/native-artifacts.json"),
    state="mcp-active",
)
alone(
    "native-server-in-a-link",
    native_server(),
    link("codex/plugins/cache/mir-yoke/mir-mcp/1.0.0/bin", "elsewhere"),
    state="mcp-active",
)

# The Python program ended these two with a traceback (`DIFFERS` of the runner).
alone("undeclared-package", lambda root: (root / "cap/active").rename(root / "elsewhere"))
SMALLER = sources()
del SMALLER["plugins"]["mir-extra"], SMALLER["commands"]["allowlist"][REVIEW]
SMALLER["profiles"]["packs"]["code_app"] |= {"plugins": ["mir-core"], "commands": [RUN]}
enrolled("undeclared-package", LOCKED, write(f"project/{SOURCES}", text(SMALLER)))

alone(
    "server-observed-by-both-with-another-size",
    patch(RECEIPT, *PROOF, "observed_mcp", "mir-mcp", "tools_list", "bytes", value=77),
    state="mcp-active",
)
# The runtime shows the server, but not every package of the account.
enrolled(
    "server-observed-beside-a-package-that-is-gone",
    SERVER,
    lambda root: (root / "codex/plugins/cache/mir-yoke/mir-extra").rename(root / "elsewhere"),
    state="mcp-active",
)


# A project proves the server only when it selects it, with the packages of the account.
alone(
    "server-of-a-project-without-it",
    to_row("plugins", "mir-mcp", value=None),
    of_both("plugins", "mir-mcp", value=None),
    of_both("observed_mcp", value={}),
    state="mcp-active",
)
alone(
    "server-of-a-project-with-another-package",
    to_row("plugins", "mir-core", value="0" * 64),
    of_both("plugins", "mir-core", value="0" * 64),
    state="mcp-active",
)

# --- Accounts that no writer of this release leaves behind ----------------------------------------
alone("receipt-with-an-unsafe-native-record", patch(RECEIPT, "native_artifacts", value={"x": {}}))
alone("receipt-of-an-unknown-package", patch(RECEIPT, "plugins", value={"x": "x"}))
alone("provider-linked", link("cap/active", "elsewhere"))
alone("receipt-that-is-a-folder", remove(RECEIPT), folder(RECEIPT))
alone("registry-empty", write(ROWS, ""))
alone("ledger-empty", write(BINDINGS, "", 0o600))
alone("ledger-open", lambda root: (root / BINDINGS).chmod(0o644))
alone("codex-settings-unreadable", write("codex/config.toml", "="))
alone(
    "hooks-of-a-receipt-without-approvals",
    patch(RECEIPT, "consumer_digest_acknowledgements", value=None),
    state="hooks",
)
alone(
    "receipt-with-an-older-list-of-approvals",
    patch(RECEIPT, "consumer_digest_acknowledgements", value=None),
    patch(RECEIPT, "mcp_digest_acknowledgements", value=[]),
)
alone(
    "server-of-a-receipt-without-approvals",
    patch(RECEIPT, "consumer_digest_acknowledgements", value=None),
    patch(RECEIPT, "mcp_digest_acknowledgements", value={"mir-mcp": DIGESTS["mir-mcp"]}),
    state="mcp-active",
)
alone(
    "server-of-a-receipt-with-other-approvals",
    patch(RECEIPT, "consumer_digest_acknowledgements", value=[]),
    state="mcp-active",
)
alone(
    "server-of-a-receipt-with-an-older-list",
    patch(RECEIPT, "consumer_digest_acknowledgements", value=None),
    patch(RECEIPT, "mcp_digest_acknowledgements", value=[]),
    state="mcp-active",
)


def without_server(root: Path) -> None:
    """The active provider and its receipt, as a release without the server leaves them."""
    receipt = json.loads((root / RECEIPT).read_text(encoding="utf-8"))
    del receipt["materialized_plugins"]["mir-mcp"]
    for path in [SOURCES, *receipt["marketplaces"]]:
        document = json.loads((root / "cap/active" / path).read_text(encoding="utf-8"))
        plugins = document["plugins"]
        if isinstance(plugins, dict):
            del plugins["mir-mcp"]
        else:
            document["plugins"] = [row for row in plugins if row["name"] != "mir-mcp"]
        body = text(document)
        (root / "cap/active" / path).write_text(body, encoding="utf-8")
        digest = hashlib.sha256(body.encode()).hexdigest()
        if path == SOURCES:
            receipt["config_sha256"] = digest
        else:
            receipt["marketplaces"][path] = {"sha256": digest}
    (root / RECEIPT).write_text(text(receipt), encoding="utf-8")


alone("receipt-with-a-server-that-is-gone", without_server)
alone("provider-without-a-server", without_server, patch(RECEIPT, "mcp_packages", value={}))
for name, edit in {
    "named-home-of-another-source": patch(RECEIPT, "source_url", value="x"),
    "named-home-of-another-place": patch(RECEIPT, "materialized_root", value="<root>/x"),
    "named-home-without-a-receipt": remove(RECEIPT),
}.items():
    alone(name, edit, env=HOME)
alone("named-home-that-is-held", folder("cap/.apply.lock"), env=HOME, polls=True)
alone(
    "named-home-that-is-held-without-a-provider",
    lambda root: (root / "cap/active").rename(root / "elsewhere"),
    folder("cap/.apply.lock"),
    env=HOME,
    polls=True,
)
alone("named-home-that-is-busy", env=HOME, generation="busy", polls=True)
# The usual home, of each system, has a configuration that nobody may read meanwhile.
alone(
    "named-home-that-is-busy-beside-a-broken-one",
    *(
        write(f"user/{caches}/mir/capabilities/active/{SOURCES}", "{")
        for caches in ("Library/Caches", ".cache")
    ),
    env=HOME,
    generation="busy",
    polls=True,
)
alone("named-place-that-is-no-provider", codex_settings("/cap/active", "/cap"), env=HOME)
alone("named-place-that-is-gone", codex_settings("/cap/active", "/none/active"), env=HOME)
alone(
    "marker-that-cannot-be-read-beside-a-guard",
    folder("cap/.apply.lock"),
    generation={"phase": "stable", "replace": ['"phase"', '"x":1,"phase"']},
    polls=True,
)
enrolled(
    "configuration-that-leads-nowhere",
    LOCKED,
    link(f"project/{SOURCES}", "elsewhere"),
    lambda root: (root / "elsewhere").rename(root / "none"),
)
alone(
    "named-home-that-is-held-beside-bad-approvals",
    folder("cap/.apply.lock"),
    write(f"project/{ACKS}", "{}\n"),
    env=HOME,
    polls=True,
)
alone("named-home-that-was-interrupted", env=HOME, generation="interrupted")
alone(
    "home-by-option-beside-a-named-one",
    folder("other"),
    argv=["status", "--json", "--capability-home", "<root>/other"],
    env=HOME,
)
alone("no-project", argv=["status", "--json", "--project-root", "<root>/none"])
alone("home-that-is-a-file", write("cap", ""), state="clean")
alone(
    "home-that-is-linked",
    lambda root: (root / "elsewhere").mkdir(),
    lambda root: (root / "cap").symlink_to(root / "elsewhere"),
    state="clean",
)
for name, phase, more in (
    ("sound", "stable", {}),
    ("open", "stable", {"mode": "644"}),
    ("linked", "stable", {"linked": True}),
    ("large", "stable", {"replace": ['"home"', " " * 4096 + '"home"']}),
    ("twice", "stable", {"replace": ['"phase"', '"phase":"busy","phase"']}),
    ("newer", "stable", {"replace": ['"schema_version":1', '"schema_version":2']}),
    ("decimal", "stable", {"replace": ['"schema_version":1', '"schema_version":1.0']}),
    ("of-another-home", "stable", {"replace": ['"home":{"device":', '"home":{"device":1']}),
    ("of-a-larger-home", "stable", {"replace": ['"home":{', '"home":{"x":1,']}),
    ("of-another-phase", "stable", {"replace": ['"phase":"stable"', '"phase":"x"']}),
    ("of-another-epoch", "stable", {"replace": ['"epoch":"a', '"epoch":"A']}),
    ("with-more-fields", "stable", {"replace": ['"phase"', '"x":1,"phase"']}),
    ("with-more-hashes", "stable", {"replace": ['"pins":{', '"pins":{"x":1,']}),
    ("of-another-hash", "stable", {"replace": ['"receipt_sha256":null', '"receipt_sha256":"x"']}),
    ("of-another-provider", "stable", {"replace": ['"active":null', '"active":{}']}),
    (
        "of-half-a-device",
        "stable",
        {"replace": ['"active":null', '"active":{"device":0.5,"inode":1}']},
    ),
    (
        "of-half-an-inode",
        "stable",
        {"replace": ['"active":null', '"active":{"device":1,"inode":0.5}']},
    ),
    (
        "that-moved",
        "stable",
        {"replace": ['"receipt_sha256":null', f'"receipt_sha256":"{"0" * 64}"']},
    ),
    ("busy-by-nobody", "busy", {"replace": ['"pid":1', '"pid":0']}),
    ("busy-by-a-word", "busy", {"replace": ['"pid":1', '"pid":true']}),
    ("busy-by-another", "busy", {"replace": ['"instance_id":"c', '"instance_id":"C']}),
    ("busy-by-more", "busy", {"replace": ['"owner":{', '"owner":{"x":1,']}),
    ("busy-behind-another", "busy", {"replace": ['"guard":{', '"guard":{"x":1,']}),
    ("busy-after-another", "busy", {"replace": ['"prior_epoch":"b', '"prior_epoch":"B']}),
    ("busy-with-more", "busy", {"replace": ['"phase"', '"x":1,"phase"']}),
):
    alone(
        f"marker-{name}",
        folder("cap"),
        state="clean",
        generation={"phase": phase, **more} if more else phase,
    )

# The home changes once while a runtime answers: the reader starts again.
for name, change in {
    "state-that-changes": "echo >> cap/consumers.json",
    "home-that-is-replaced": "mv cap moved; mkdir cap; mv moved/* cap; "
    f"echo >> cap/active/{SOURCES}",
}.items():
    alone(
        f"{name}-meanwhile",
        write(
            "other/claude",
            f"""#!/bin/sh
cd "$MIR_CASE_ROOT"
[ -d once ] || {{ mkdir once; {change}; }}
exec bin/claude "$@"
""",
            0o755,
        ),
        env={"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"},
        polls=name == "home-that-is-replaced",  # The Python program notices it earlier.
    )

# --- What an apply would change -------------------------------------------------------------------
# The native console answers every preview without Python.
PLAN = "cli:check_is_read_only_for_project_and_capability_home"
APPROVALS = "mcp:missing_ack_blocks_only_explicit_mcp_registration"
MANAGED = "state_checks:agent_changes_name_each_state_of_a_project_file"
CATCH_UP = "security:adr89_pending_peer_catchup_uses_receipt_bound_candidate_config"
RETIRED = "cli:retired_project_files"
UPDATE_FIRST = "security:schema4_sync_requires_update_for_legacy_lock_missing_selected_plugin"
SPLIT = "reader_consistency:reader_preview_of_a_lasting_enrollment_split_is_not_ready"
CONTRACT = "mcp:update_accepts_enrollment_with_older_wellformed_mcp_contract"
CORE_ONLY = "--profile infra_runtime"

case("update/smaller", RETIRED, "--apply", remote="smaller")


def preview(name: str, pinned_by: str, *edits: Edit, argv: str = "check", **more: object) -> None:
    CASES.append(
        {
            "name": f"previews/{name}",
            "pinned_by": [f"tests/test_capability_{pinned_by.replace(':', '.py::test_')}"],
            "state": more.pop("state", "active"),
            "argv": [*argv.split(), "--json"],
            "edit": both(*edits),
            **more,
        }
    )


def settings(*keys: object, value: object) -> Edit:
    return patch(f"project/{SOURCES}", *keys, value=value)


# The source.
preview("branch", PLAN, settings("source", "ref", value="B"), state="clean")
preview("branch-that-is-gone", PLAN, settings("source", "ref", value="none"), state="clean")
ELSEWHERE = {"schema_version": 1, "copies": {"https://example.invalid/other": "<root>/x"}}
preview("no-local-copy", PLAN, write("local-source.json", text(ELSEWHERE)), state="clean")
LISTED = """#!/bin/sh
[ "$1" = ls-remote ] || exec "$MIR_CASE_ROOT/bin/git" "$@"
a=$("$MIR_CASE_GIT" -C "$MIR_CASE_ROOT/source.git" rev-parse refs/heads/A)
b=$("$MIR_CASE_GIT" -C "$MIR_CASE_ROOT/source.git" rev-parse refs/heads/B)
"""
OTHER_GIT = {"PATH": "<root>/other:/usr/bin:/bin"}
for name, answer in {
    "tag": "printf '%s\\trefs/tags/main\\n%s\\trefs/tags/main^{}\\n' $a $b",
    "branch-before-a-tag": "printf '%s\\trefs/heads/main\\n%s\\trefs/tags/main\\n' $b $a",
    "noise": "printf 'x\\n%s\\tx\\ty\\n%s0\\tx\\nX%s\\tx\\n%s\\tx\\n' $a $a ${a#?} $b",
    "nothing": "",
    "fault-on-stdout": "echo ' told ' && exit 3",
    "fault-with-both": "echo told && echo ' louder ' >&2 && exit 3",
    "silent-fault": "exit 3",
}.items():
    preview(
        f"source-lists-{name}",
        PLAN,
        write("other/git", f"{LISTED}{answer}\n", 0o755),
        state="clean",
        env=OTHER_GIT,
    )
REFUSED = f"""{LISTED}printf '%s\\trefs/heads/main\\n' $a
""".replace("] || exec", '] || [ "$3" = fetch ] || exec', 1).replace(
    "\na=", '\n[ "$3" != fetch ] || { echo "refused $*" >&2; exit 1; }\na=', 1
)
preview(
    "address-of-the-network",
    PLAN,
    write("local-source.json", text(ELSEWHERE)),
    write("other/git", REFUSED, 0o755),
    state="clean",
    env=OTHER_GIT,
)
preview("commit-that-is-gone", PLAN, to_lock("source", "commit", value="0" * 40), argv="sync")
preview("commit-that-is-no-commit", PLAN, to_lock("source", "commit", value="A" * 40), argv="sync")
preview("lock-without-a-commit", PLAN, to_lock("source", "commit", value=None), argv="sync")
preview("lock-without-a-source", PLAN, to_lock("source", value="x"), remote="B")
preview("path-that-is-gone", PLAN, state="clean", remote="retired")

# The native programs.
for name in ("native-local", "native-broken"):
    preview(name, "native_artifacts:portable_lock_rejects_host_sources", state="clean", remote=name)
preview(
    "native-switched-off",
    "native_artifacts:manager_materializes_and_verifies_artifacts",
    state="clean",
    remote="native",
    env={"MIR_CAPABILITY_NATIVE_ARTIFACTS": "0"},
)
preview("native-by-default", PLAN, state="clean", remote="native")

# The approvals of active packages.
preview(
    "approval-in-the-configuration",
    APPROVALS,
    settings("active_package_digest_acknowledgements", value={"mir-mcp": DIGESTS["mir-mcp"]}),
    argv="check --mcp",
    state="clean",
)
preview(
    "approval-in-the-provider",
    APPROVALS,
    remove(f"project/{SOURCES}"),
    remove(f"project/{LOCK}"),
    patch(
        f"cap/active/{SOURCES}",
        "active_package_digest_acknowledgements",
        value={"mir-mcp": DIGESTS["mir-mcp"]},
    ),
    argv="check --mcp",
)
WITH_HOOKS = write(f"project/{SOURCES}", REVISIONS["hooks"][SOURCES])
preview("two-approvals-missing", APPROVALS, WITH_HOOKS, argv="check --mcp", remote="hooks")
preview(
    "one-approval-of-two-missing",
    APPROVALS,
    WITH_HOOKS,
    acknowledge("mir-lifecycle-hooks"),
    argv="check --mcp",
    remote="hooks",
)
OUTDATED = f'{{"mir-mcp": "{"0" * 64}", "mir-lifecycle-hooks": "{"1" * 64}"}}'
preview(
    "two-stale-approvals",
    APPROVALS,
    WITH_HOOKS,
    write(f"project/{ACKS}", f'{{"active_package_digest_acknowledgements": {OUTDATED}}}\n'),
    remote="hooks",
)
preview(
    "stale-approval-of-skills",
    APPROVALS,
    acknowledge("mir-core", "mir-lifecycle-hooks", digest="0" * 64),
)
preview(
    "package-of-another-project",
    APPROVALS,
    remove(f"project/{ACKS}"),
    argv="check --no-mcp",
    state="mcp-active",
)
preview("newer-hooks-without-approval", APPROVALS, argv="update", remote="hooks")
preview(
    "newer-hooks",
    APPROVALS,
    acknowledge("mir-lifecycle-hooks"),
    argv="update",
    remote="hooks",
)
preview("project-without-configuration", PLAN, remove(f"project/{SOURCES}"))

# A project that another one left behind.
for operation in ("check", "sync", "update"):
    preview(f"behind-{operation}", CATCH_UP, argv=operation, state="ahead", remote="B")
preview("behind-the-newest", CATCH_UP, argv="update", state="ahead", remote="A")
preview("behind-with-a-profile", CATCH_UP, argv=f"update {CORE_ONLY}", state="ahead", remote="B")
for name, edit in {
    "a-changed-provider": patch(f"cap/active/{SOURCES}", "source", "ref", value="other"),
    "a-linked-provider": link("cap/active/config", "elsewhere"),
    "a-linked-configuration": link(f"cap/active/{SOURCES}", "elsewhere"),
    "no-provider": lambda root: (root / "cap/active").rename(root / "elsewhere"),
    "no-receipt": remove(RECEIPT),
    "a-receipt-without-a-digest": patch(RECEIPT, "config_sha256", value=None),
    "a-receipt-of-another-source": patch(RECEIPT, "source_url", value="x"),
    "a-registry-of-the-second-form": patch(ROWS, "schema_version", value=2),
    "a-registry-of-no-commit": patch(ROWS, "active_commit", value="x"),
    "a-row-that-is-text": patch(ROWS, *OWN, value="x"),
}.items():
    preview(f"behind-with-{name}", CATCH_UP, edit, argv="update", state="ahead", remote="B")

# The project still names what the commit of its lock has no more.
for operation in ("check", "sync", "update"):
    preview(f"smaller-{operation}", RETIRED, argv=operation, state="smaller", remote="smaller")
SMALL = {"state": "smaller", "remote": "smaller"}
for name, edit, argv in (
    ("by-the-command", to_lock("agents", AGENTS[0], value={}), "check"),
    ("by-the-agent", to_lock("commands", REVIEW, value={}), "check"),
    (
        "with-everything-locked",
        both(to_lock("agents", AGENTS[0], value={}), to_lock("commands", REVIEW, value={})),
        "check",
    ),
    ("with-lists", both(to_lock("agents", value=[]), to_lock("commands", value=[])), "check"),
    ("with-another-commit", patch(ROWS, "active_commit", value="0" * 40), "check"),
    ("with-the-second-form", patch(ROWS, "schema_version", value=2), "check"),
    ("with-a-changed-provider", patch(RECEIPT, "config_sha256", value="x"), "check"),
    ("with-an-unknown-profile", to_lock("profile", value="none"), "check --profile code_app"),
    ("with-a-profile", to_lock("profile", value="code_app"), "check --profile hybrid_pipeline"),
):
    preview(f"smaller-{name}", RETIRED, edit, argv=argv, **SMALL)
preview(
    "smaller-update-beside-a-changed-provider",
    RETIRED,
    patch(RECEIPT, "config_sha256", value="x"),
    argv="update",
    **SMALL,
)
preview(
    "smaller-without-a-commit",
    RETIRED,
    to_lock("source", "commit", value=""),
    patch(ROWS, "active_commit", value=""),
    **SMALL,
)
preview("smaller-is-newer", RETIRED, argv="update", remote="smaller")
preview("smaller-is-newer-to-check", RETIRED, remote="smaller")

# A package that the profile has and the lock has not.
for name, edits, more in (
    ("newer", (), {"remote": "B"}),
    ("same", (), {}),
    ("no-commit", (to_lock("source", "commit", value="x"),), {"remote": "B"}),
    ("older-form", (write(f"project/{SOURCES}", text(older_sources(2))),), {"remote": "B"}),
    ("a-list", (to_lock("plugins", value=[]),), {"remote": "B"}),
    ("checked", (), {"remote": "B", "argv": "check"}),
):
    without = () if name == "a-list" else (to_lock("plugins", "mir-extra", value=None),)
    more = {"argv": "sync", **more}
    preview(f"new-package-{name}", UPDATE_FIRST, *without, *edits, **more)

# Agents and commands.
MINE = "# Mine\n"
MINE_DIGEST = hashlib.sha256(MINE.encode()).hexdigest()
MAIN, OTHER, LOCAL = AGENTS


def theirs(path: str) -> str:
    return str(REVISIONS["A"][path])


for name, edit, state in (
    ("other-same", write(f"project/{OTHER}", theirs(OTHER)), "clean"),
    ("other-changed", write(f"project/{OTHER}", MINE), "clean"),
    (
        "other-as-locked",
        both(
            write(f"project/{OTHER}", MINE), to_lock("agents", OTHER, value={"sha256": MINE_DIGEST})
        ),
        "active",
    ),
    ("other-folder", folder(f"project/{OTHER}"), "clean"),
    ("local-same", write(f"project/{LOCAL}", theirs(LOCAL)), "clean"),
    ("local-changed", write(f"project/{LOCAL}", MINE), "clean"),
    ("local-folder", folder(f"project/{LOCAL}"), "clean"),
    ("main-same", write(f"project/{MAIN}", theirs(MAIN)), "clean"),
    ("main-folder", folder(f"project/{MAIN}"), "clean"),
    ("main-gone", remove(f"project/{MAIN}"), "active"),
    ("main-linked", link(f"project/{MAIN}", "elsewhere"), "active"),
    (
        "main-linked-to-nothing",
        lambda root: link(f"project/{MAIN}", "elsewhere")(root) or (root / "elsewhere").unlink(),
        "active",
    ),
    ("main-locked-as-text", to_lock("agents", MAIN, value="x"), "active"),
    ("main-locked-as-a-number", to_lock("agents", MAIN, "sha256", value=5), "active"),
    ("agents-that-are-a-list", to_lock("agents", value=[]), "active"),
    ("commands-that-are-text", to_lock("commands", value="x"), "active"),
    ("agents-below-a-link", link("project/.claude/agents", "elsewhere"), "active"),
    ("commands-below-a-link", link("project/.claude/commands", "elsewhere"), "active"),
    ("command-changed", write(f"project/{RUN}", MINE), "active"),
    ("command-same", write(f"project/{RUN}", theirs(RUN)), "clean"),
):
    preview(name, MANAGED, edit, state=state)
preview(
    "main-new-and-linked-to-nothing",
    MANAGED,
    folder("project/.claude/agents"),
    lambda root: (root / "project" / MAIN).symlink_to(root / "nothing"),
    state="clean",
)
preview("other-profile", MANAGED, argv=f"check {CORE_ONLY}")
preview("newer-for-a-changed-command", MANAGED, write(f"project/{RUN}", MINE), remote="B")
preview("files-that-are-gone", MANAGED, link("project/.codex", "elsewhere"), state="clean")
preview("project-skill", MANAGED, folder("project/.claude/skills/review"))


def retired(path: str, kind: str = "commands", **changes: object) -> Edit:
    return to_lock(kind, path, value={"sha256": MINE_DIGEST, "project_path": path, **changes})


OLD = ".claude/commands/old.md"
for name, edits in {
    "gone": (retired(OLD),),
    "same": (retired(OLD), write(f"project/{OLD}", MINE)),
    "changed": (retired(OLD), write(f"project/{OLD}", "# Other\n")),
    "folder": (retired(OLD), folder(f"project/{OLD}")),
    "linked": (retired(OLD), write(f"project/{OLD}", MINE), link(f"project/{OLD}", "elsewhere")),
    "agent": (
        retired(".claude/agents/old.md", "agents"),
        write("project/.claude/agents/old.md", MINE),
    ),
    "of-another-kind": (retired(".claude/agents/old.md"),),
    "deeper": (retired(".claude/commands/a/old.md"),),
    "without-a-name": (retired(".claude/commands/.md"),),
    "text": (retired(".claude/commands/old.txt"),),
    "of-another-disk": (retired(".claude/commands/c:old.md"),),
    "backslash": (retired(".claude/commands/a\\old.md"),),
    "elsewhere": (retired(OLD, project_path=RUN),),
    "without-a-digest": (retired(OLD, sha256="x"),),
    "in-capitals": (retired(".claude/commands/RUN.md"),),
    "in-other-letters": (retired(".claude/agents/\ufb01xture-main.md", "agents"),),
}.items():
    preview(f"retired-{name}", RETIRED, *edits)

preview(
    "retired-in-letters-that-one-disk-takes-as-one",
    RETIRED,
    write(f"project/{SOURCES}", str(REVISIONS["letters"][SOURCES])),
    retired(".claude/agents/\u00c9T\u00c9.md", "agents"),
    remote="letters",
)

# Is the project ready? Only when every part of its enrollment agrees.
preview(
    "lock-without-a-row", SPLIT, patch(BINDINGS, *OWN, value=None), patch(ROWS, *OWN, value=None)
)
preview("lock-alone", SPLIT, patch(BINDINGS, *OWN, value=None))
preview("row-alone", SPLIT, remove(f"project/{LOCK}"), patch(BINDINGS, *OWN, value=None))
preview("binding-alone", SPLIT, remove(f"project/{LOCK}"), patch(ROWS, *OWN, value=None))
preview("nothing-left", SPLIT, UNLOCKED, patch(BINDINGS, *OWN, value=None))
preview("ledger-open", SPLIT, lambda root: (root / BINDINGS).chmod(0o644))


def bound(value: str) -> Edit:
    return both(
        patch(BINDINGS, *OWN, value=value),
        to_row("binding", value=value),
        to_lock("consumer_binding", value=value),
    )


preview("other-binding-everywhere", SPLIT, bound("0" * 64))
for name, edit in {
    "short-binding": bound("0" * 63),
    "ledger-of-another-binding": patch(BINDINGS, *OWN, value="0" * 64),
    "row-of-another-binding": to_row("binding", value="0" * 64),
    "lock-of-another-binding": to_lock("consumer_binding", value="0" * 64),
    "lock-without-a-binding": to_lock("consumer_binding", value=None),
    "no-binding-anywhere": both(
        to_lock("consumer_binding", value=None),
        to_row("binding", value=None),
        patch(BINDINGS, *OWN, value=None),
    ),
    "row-of-another-commit": to_row("commit", value="0" * 40),
    "no-commit-anywhere": both(to_row("commit", value="x"), to_lock("source", "commit", value="x")),
    "lock-of-another-address": to_lock("source", "url", value="x"),
    "lock-of-another-branch": to_lock("source", "ref", value="x"),
    "lock-with-more-of-a-source": to_lock("source", "x", value=1),
    "lock-of-the-first-form": to_lock("schema_version", value=1),
    "row-with-another-package": to_row("plugins", "mir-mcp", value="0" * 64),
    "package-of-another-digest": to_row("plugins", "mir-core", value="0" * 64),
    "package-of-another-path": to_lock("plugins", "mir-core", "path", value="x"),
    "package-of-another-kind": to_lock("plugins", "mir-core", "package_kind", value="x"),
    "package-with-more": to_lock("plugins", "mir-core", "x", value=1),
    "package-that-is-text": to_lock("plugins", "mir-core", value="x"),
    "list-in-the-lock": both(to_lock("plugins", value=[]), to_row("plugins", value={})),
    "list-in-the-row": both(to_lock("plugins", value={}), to_row("plugins", value=[])),
    "row-with-fewer-packages": to_row("plugins", "mir-extra", value=None),
    "undeclared-package": both(
        to_row("plugins", "other", value="0" * 64),
        to_lock("plugins", "other", value={"sha256": "0" * 64}),
    ),
    "receipt-with-an-unsafe-native-record": patch(RECEIPT, "native_artifacts", value={"x": {}}),
    "receipt-gone": remove(RECEIPT),
    "provider-gone": lambda root: (root / "cap/active").rename(root / "elsewhere"),
    "provider-package-linked": link("cap/active/plugins/mir-core", "elsewhere"),
    "provider-package-that-leads-nowhere": both(
        lambda root: (root / "cap/active/plugins/mir-core").rename(root / "elsewhere"),
        lambda root: (root / "cap/active/plugins/mir-core").symlink_to(root / "none"),
    ),
    "provider-package-changed": write(f"cap/active/{CORE}", MINE),
}.items():
    preview(f"enrollment-{name}", SPLIT, edit)
preview("enrollment-row-without-a-binding", SPLIT, to_row("binding", value=None))
preview("enrollment-row-without-packages", SPLIT, to_row("plugins", value=[]))
preview(
    "enrollment-native-changed",
    SPLIT,
    write("cap/active/plugins/mir-core/bin/tool", "other\n", 0o755),
    state="native",
    remote="native",
)
preview("enrollment-native", SPLIT, state="native", remote="native")
preview(
    "second-form-without-a-binding",
    SPLIT,
    write(f"project/{SOURCES}", text(older_sources(2))),
    to_lock("consumer_binding", value="x"),
)
for name, keys, value in (
    ("same", ("server",), "mir-mcp"),
    ("more", ("x",), 1),
    ("path", ("path",), "x"),
    ("kind", ("package_kind",), "x"),
    ("server", ("server",), "x"),
    ("runtimes", ("runtimes",), ["claude-code"]),
    ("other-files", ("files",), ["mir_mcp.py"]),
    ("no-files", ("files",), []),
    ("same-files", ("files",), ["mir_mcp.py", "mir_mcp.py"]),
    ("files-with-a-number", ("files",), ["mir_mcp.py", 1]),
    ("files-with-nothing", ("files",), ["mir_mcp.py", ""]),
    ("files-without-the-schemas", ("files",), ["x"]),
    ("other-tools", ("tools",), ["x"]),
    ("text-tools", ("tools",), "x"),
    ("one-launcher", ("launchers", "codex"), None),
    ("launchers-list", ("launchers",), []),
    ("other-launcher", ("launchers", "codex"), {"command": "x", "args": ["y"]}),
    ("launcher-text", ("launchers", "codex"), "x"),
    ("launcher-with-more", ("launchers", "codex", "x"), 1),
    ("launcher-without-a-command", ("launchers", "codex", "command"), ""),
    ("launcher-without-arguments", ("launchers", "codex", "args"), []),
    ("launcher-with-an-empty-argument", ("launchers", "codex", "args"), [""]),
    ("launcher-with-text", ("launchers", "codex", "args"), "x"),
    ("launcher-without-a-folder", ("launchers", "codex", "cwd"), ""),
):
    preview(
        f"server-{name}",
        CONTRACT,
        to_lock("plugins", "mir-mcp", "mcp", *keys, value=value),
        state="mcp",
    )
preview(
    "server-that-is-null", CONTRACT, to_lock("plugins", "mir-mcp", "mcp", value=[]), state="mcp"
)

# --- The first native writer: attest and finalize -------------------------------------------------
# The native console answers every case of this family without Python.
ATTEST = "cli:attest_requires_expected_skills_and_new_session"
FINALIZE = "cli:finalize_requires_runtime_path_hash_evidence"
UNDER_GUARD = "cli:apply_attestation_and_finalization_revalidate_state_inside_apply_guard"
SERIAL = "cli:should_serialize_concurrent_sync_before_preserving_both_consumers"
UNSAFE = "security:project_mir_lock_parent_must_be_a_real_project_directory"
ATTESTING = f"attest {AS_CLAUDE} --apply"
FINALIZING = f"finalize {RESTARTED}"


def writer(name: str, pinned_by: str, argv: str, *edits: Edit, **more: object) -> None:
    first = argv.split()[0] == "attest"
    CASES.append(
        {
            "name": f"writers/{name}",
            "pinned_by": [f"tests/test_capability_{pinned_by.replace(':', '.py::test_')}"],
            "state": more.pop("state", "synced" if first else "attested"),
            "argv": [*argv.split(), "--json"],
            "edit": both(*edits),
            "env": {**(CLAUDE if first else {}), **more.pop("env", {})},
            **more,
        }
    )


for name, argv in {
    "attest": f"attest {AS_CLAUDE}",
    "attest-apply": ATTESTING,
    "finalize": "finalize",
    "finalize-apply": FINALIZING,
}.items():
    writer(f"clean-{name}", UNDER_GUARD, argv, state="clean")
    writer(f"other-commit-{name}", UNDER_GUARD, argv, to_lock("source", "commit", value="0" * 40))
    writer(f"no-commit-{name}", UNDER_GUARD, argv, to_lock("source", value=None))
    writer(f"plugins-that-are-a-list-{name}", UNDER_GUARD, argv, to_lock("plugins", value=[]))
    writer(f"changed-provider-{name}", UNDER_GUARD, argv, write(f"cap/active/{CORE}", MINE))
    writer(f"below-a-link-{name}", UNSAFE, argv, link("project/.mir", "elsewhere"))
    writer(f"lock-linked-{name}", UNSAFE, argv, link(f"project/{LOCK}", "elsewhere"))
    writer(f"home-linked-{name}", UNSAFE, argv, link("cap", "elsewhere"))
    writer(
        f"home-held-by-name-{name}", SERIAL, argv, folder("cap/.apply.lock"), env=HOME, polls=True
    )
    writer(f"guard-that-is-a-file-{name}", SERIAL, argv, write("cap/.apply.lock", ""), polls=True)
    writer(f"interrupted-{name}", UNDER_GUARD, argv, faults=["once|codex plugin list --json|INT|"])

# What the operator saw.
RUN_SKILL = "--observed-skill mir-core:run"
for name, words, more in (
    ("more-skills", f"{AS_CLAUDE} --observed-skill other:one --observed-hook other:two", {}),
    ("no-hooks-and-no-skills", f"--runtime claude-code {RUN_SKILL}", {"state": "hooks"}),
    ("no-hooks", HOOK_SKILLS, {"state": "hooks"}),
    ("no-runtime", AS_CLAUDE, {"edits": [write("runtime/claude/installed", "")]}),
    ("no-session", AS_CLAUDE, {"env": {"CLAUDE_SESSION_ID": None}}),
    ("empty-session", AS_CLAUDE, {"env": {"CLAUDE_SESSION_ID": ""}}),
    (
        "second-session-name",
        AS_CLAUDE,
        {"env": {"CLAUDE_SESSION_ID": "", "CLAUDE_CODE_SESSION_ID": "second"}},
    ),
    ("both-session-names", AS_CLAUDE, {"env": {"CLAUDE_CODE_SESSION_ID": "second"}}),
    ("bad-session", AS_CLAUDE, {"env": {"CLAUDE_SESSION_ID": "a b"}}),
    ("codex-session", AS_CODEX, {"env": {"CODEX_SESSION_ID": "second"}}),
    ("claude-session-for-codex", AS_CODEX, {}),
    (
        "unasked-server",
        f"{AS_CLAUDE} --mcp-evidence <root>/tmp/evidence.json",
        {"edits": [mcp_evidence("claude-code", "claude-session")]},
    ),
    ("installing-session", AS_CODEX, {"env": {"CODEX_THREAD_ID": "installing-session"}}),
    (
        "installing-session-and-no-runtime",
        AS_CODEX,
        {
            "env": {"CODEX_THREAD_ID": "installing-session"},
            "edits": [write("runtime/codex/installed", "")],
        },
    ),
    (
        "no-runtime-and-no-skills",
        f"--runtime claude-code {RUN_SKILL}",
        {"edits": [write("runtime/claude/installed", "")]},
    ),
    ("other-runtime-gone", AS_CLAUDE, {"without": ["codex"]}),
    ("again", AS_CLAUDE, {"state": "attested", "env": {"CLAUDE_SESSION_ID": "third"}}),
    ("other-project", AS_CLAUDE, {"state": "two"}),
    ("no-discovery", AS_CLAUDE, {"edits": [patch(RECEIPT, "discovery", value={})]}),
    ("bad-discovery", AS_CLAUDE, {"edits": [patch(RECEIPT, "discovery", value=[])]}),
    (
        "bad-own-discovery",
        AS_CLAUDE,
        {
            "edits": [
                patch(RECEIPT, "discovery", value={}),
                lambda root: patch(RECEIPT, "discovery", f"{root}/project", value=[])(root),
            ]
        },
    ),
    ("no-installation", AS_CLAUDE, {"edits": [patch(RECEIPT, "installation_sessions", value=[])]}),
    ("more-in-the-receipt", AS_CLAUDE, {"edits": [patch(RECEIPT, "x", value={"y": [1.5, None]})]}),
    ("open-files", AS_CLAUDE, {"edits": [lambda root: (root / RECEIPT).chmod(0o644)]}),
):
    more = dict(more)
    edits = more.pop("edits", [])
    writer(f"seen-{name}", ATTEST, f"attest {words}", *edits, **more)
    writer(f"seen-{name}-apply", ATTEST, f"attest {words} --apply", *edits, **more)
writer("seen-with-spaces", ATTEST, ATTESTING, state="synced")
CASES[-1]["argv"] = [
    *("attest", "--runtime", "claude-code", "--apply", "--json", "--observed-hook", " "),
    *(
        word
        for name in (" mir-core:run", "mir-core:keep\n", "\tmir-extra:review", " ")
        for word in ("--observed-skill", name)
    ),
]

# The end of the activation.
for name, edits, more in (
    ("not-restarted", (), {"argv": "finalize --apply"}),
    (
        "not-restarted-and-no-runtime",
        (write("runtime/claude/installed", ""),),
        {"argv": "finalize --apply"},
    ),
    ("restarted-preview", (), {"argv": "finalize --after-restart"}),
    ("again", (), {"state": "active"}),
    ("again-preview", (), {"state": "active", "argv": "finalize"}),
    ("nothing-seen-and-no-runtime", (write("runtime/claude/installed", ""),), {"state": "synced"}),
    ("no-registration", (to_lock("registration", value=[]),), {}),
    (
        "more-in-the-files",
        (
            patch(RECEIPT, "x", value=[1.5]),
            to_lock("x", value="\u00e9"),
            to_lock("registration", "x", value=1),
        ),
        {},
    ),
    ("after-a-stop-between-the-files", (to_lock("registration", "status", value="active"),), {}),
):
    more = {"argv": FINALIZING, **more}
    writer(f"end-{name}", FINALIZE, more.pop("argv"), *edits, **more)
enrolled(
    "after-a-stop-between-the-files",
    LOCKED,
    to_lock("registration", "status", value="active"),
    state="attested",
)

# The home or the guard changes while a runtime answers.
DURING = """#!/bin/sh
cd "$MIR_CASE_ROOT"
"""
for name, change in {
    "guard-replaced": "rmdir cap/.apply.lock; mkdir first; mkdir cap/.apply.lock; rmdir first",
    "guard-gone": "rmdir cap/.apply.lock",
    "guard-that-became-a-link": "rmdir cap/.apply.lock; mkdir other/x; ln -s other/x "
    "cap/.apply.lock",
}.items():
    script = f'{DURING}{change}\nexec "$MIR_CASE_ROOT/bin/claude" "$@"\n'
    edit = write("other/claude", script, 0o755)
    path = {"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"}
    writer(f"{name}-during-attest", SERIAL, ATTESTING, edit, env=path)
    writer(f"{name}-during-finalize", SERIAL, FINALIZING, edit, env=path)
writer(
    "guard-gone-beside-a-refusal",
    SERIAL,
    ATTESTING,
    write(
        "other/claude",
        f'{DURING}rmdir cap/.apply.lock\nexec "$MIR_CASE_ROOT/bin/claude" "$@"\n',
        0o755,
    ),
    write("runtime/claude/installed", ""),
    env={"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"},
)
writer(
    "attest-with-a-package-that-nobody-knows",
    LOCKED,
    ATTESTING,
    to_lock("plugins", "x", value={}),
)


# --- An apply that stops between two changes ------------------------------------------------------
# `stops.py` counts the changes. The update below makes these, in this order.
RETIRING = [
    "guard", "stage", "old-provider-aside", "new-provider", "agent", "command", "retired-command",
    "derived-files", "receipt", "registry", "ledger", "lock", "old-provider", "stage-again",
    "guard-again",
]  # fmt: skip
# What an operator does after a hard stop: the guard goes, the old provider and the files of the
# project come back. After the lock only the guard and the old provider have to go.
HANDS_BACK = """rmdir cap/.apply.lock
if [ -d cap/.active.previous ]; then rm -rf cap/active; mv cap/.active.previous cap/active; fi
for file in agents/fixture-main commands/run commands/review; do
  git --git-dir=source.git show "A:.claude/$file.md" > "project/.claude/$file.md"
done"""
HANDS_FORWARD = "rmdir cap/.apply.lock; rm -rf cap/.active.previous"
AGAIN = ["update", "--apply", "--json"]


PARTLY = ["tmp/mir-capability-check-<random>", "cap/tmp/apply-<random>"]


def stop(name: str, argv: str, pinned_by: str, **more: object) -> None:
    case(f"stops/{name}", pinned_by, argv, partly=PARTLY, **more)
    CASES[-1]["argv"].pop(0)


undone = "cli:should_restore_local_state_when_apply_is_interrupted"
for number, change in enumerate(RETIRING, 1):
    if number <= RETIRING.index("lock") + 1:
        for how, name in (("fault", "refused"), ("INT", "interrupted")):
            stop(
                f"{name}-before-{change}",
                "update --apply",
                undone,
                remote="retired",
                stops=[f"{number}:{how}"],
            )
    hands = HANDS_BACK if number <= RETIRING.index("lock") + 1 else HANDS_FORWARD
    stop(
        f"killed-before-{change}",
        "update --apply",
        "backup_cleanup:backup_cleanup_and_rename_failure_reports_blocked",
        remote="retired",
        stops=[f"{number}:KILL"],
        then=[AGAIN, hands, AGAIN] if number > 1 else [AGAIN],
    )
# An interrupt while a runtime works. The words are those of the update above.
WORDS = [
    "claude plugin marketplace add <root>/cap/active --scope user",
    *(
        f"claude plugin uninstall mir-{name}@mir-yoke --scope user"
        for name in ("core", "extra", "mcp")
    ),
    *(f"claude plugin install mir-{name}@mir-yoke --scope user" for name in ("core", "extra")),
    "claude plugin list --json",
    "codex plugin marketplace add <root>/cap/active --json",
    *(f"codex plugin remove mir-{name}@mir-yoke --json" for name in ("core", "extra", "mcp")),
    *(f"codex plugin add mir-{name}@mir-yoke --json" for name in ("core", "extra")),
    "codex plugin list --json",
]  # fmt: skip
for words in WORDS:
    program, _, *what = words.split()
    what = "-".join(what[: 2 if what[0] == "marketplace" else 1]) + (
        f"-{what[1].partition('@')[0]}" if what[1].startswith("mir-") else ""
    )
    stop(
        f"interrupted-during-{program}-{what}",
        "update --apply",
        undone,
        remote="retired",
        faults=[f"once|{words}|INT|"],
    )
# A first enrollment has nothing to go back to: provider, documents and packages leave again.
for number, change in enumerate(
    ["home", "guard", "temporary", "stage", "new-provider", "agent", "command", "other-command",
     "derived-files", "receipt", "registry", "ledger", "lock"], 1,
):  # fmt: skip
    stop(
        f"first-refused-before-{change}",
        "sync --apply",
        "cli:sync_apply_fails_when_required_codex_cli_is_missing",
        state="clean",
        stops=[f"{number}:fault"],
    )


# --- Applies on what is seldom there --------------------------------------------------------------
def rare(name: str, pinned_by: str, argv: str, *edits: Edit, **more: object) -> None:
    case(f"applies/{name}", pinned_by, argv, edit=both(*edits), **more)
    CASES[-1]["argv"].pop(0)


def registering(change: str) -> dict:
    """Something happens while Claude is told where the provider is: the apply is on its way."""
    script = f'{DURING}[ "$3" != add ] || {{ {change}; }}\nexec "$MIR_CASE_ROOT/bin/claude" "$@"\n'
    path = {"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"}
    return {"env": path, "edit": write("other/claude", script, 0o755)}


def late(name: str, pinned_by: str, argv: str, change: str, *edits: Edit, **more: object) -> None:
    held = registering(change)
    rare(name, pinned_by, argv, held.pop("edit"), *edits, **held, **more)


SYNC, UPDATE = "sync --apply", "update --apply"
SAMPLED = "peer_detach:detached_legacy_peer_sample_classifies_local_faults"
AMBIGUOUS = "peer_detach:detached_legacy_peer_walk_refuses_ambiguous_entries"
LATE = "peer_detach:detached_legacy_schema3_late_peer_change_preserves_runtime_plan"
RECHECKED = "peer_detach:detached_legacy_late_detachment_rechecks_shared_state"
# A peer that is not what it was, before the apply.
for name, pin, edits in [
    ("whose-folder-is-gone", SAMPLED, [lambda root: shutil.rmtree(root / "peer")]),
    ("whose-state-is-gone", SAMPLED, [lambda root: shutil.rmtree(root / "peer/.mir")]),
    ("with-a-damaged-lock", SAMPLED, [write(f"peer/{LOCK}", "{")]),
    ("with-another-binding", SAMPLED, [patch(f"peer/{LOCK}", "consumer_binding", value="c" * 64)]),
    ("with-another-profile", SAMPLED, [patch(f"peer/{LOCK}", "profile", value="infra_runtime")]),
    ("that-is-a-link", SAMPLED, [link("peer", "moved")]),
    ("whose-state-is-a-link", AMBIGUOUS, [link("peer/.mir", "moved")]),
    ("whose-lock-is-a-link", AMBIGUOUS, [link(f"peer/{LOCK}", "moved")]),
    ("whose-lock-is-a-folder", AMBIGUOUS, [remove(f"peer/{LOCK}"), folder(f"peer/{LOCK}")]),
    ("that-is-a-file", AMBIGUOUS, [link("peer", "moved"), remove("peer"), write("peer", "")]),
]:
    rare(f"peer-{name}", pin, SYNC, *edits, state="two")
    rare(f"peer-{name}-at-an-update", pin, UPDATE, *edits, state="two", remote="B")
# A second name of the own lock. The tree of a case does not hold that, so `git` makes it.
rare(
    "peer-whose-lock-is-the-own-one",
    SAMPLED,
    SYNC,
    write(
        "other/git",
        f'{DURING}ln -f project/{LOCK} peer/{LOCK}\ncd "$OLDPWD"\n'
        'exec "$MIR_CASE_ROOT/bin/git" "$@"\n',
        0o755,
    ),
    state="two",
    env={"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"},
)
# One that changes while the apply works.
gone = f"rm -f peer/{LOCK}"
late("peer-gone-late", LATE, SYNC, gone, state="two")
late("peer-gone-late-at-an-update", LATE, UPDATE, gone, state="two", remote="B")
late(
    "peer-link-late",
    RECHECKED,
    SYNC,
    "[ -d moved ] || { mv peer moved; ln -s moved peer; }",
    state="two",
)
late(
    "peer-gone-late-with-other-packages",
    "peer_detach:detached_legacy_schema3_late_union_change_is_refused",
    "sync --profile infra_runtime --apply",
    gone,
    state="two",
)
late(
    "peer-gone-late-and-a-changed-registry",
    RECHECKED,
    SYNC,
    f"{gone}; printf ' ' >> cap/consumers.json",
    state="two",
)
late(
    "peer-gone-late-without-a-proof",
    "peer_detach:detached_legacy_late_fault_with_refused_proof_refuses",
    SYNC,
    gone,
    write("runtime/codex/installed", ""),
    state="two",
)
late("own-lock-changed-late", RECHECKED, SYNC, f"printf ' ' >> project/{LOCK}")

rare("peer-intact-without-a-proof", LATE, SYNC, write("runtime/codex/installed", ""), state="two")
# A row that says detached and is not sound.
NAMED = "peer_detach:detached_names_report_typed_invalid_history"
for name, who, value, edits in [
    ("project-detached-in-words", "project", "yes", []),
    ("project-detached-with-a-damaged-digest", "project", True, [("plugins", "mir-core", "x")]),
    ("peer-detached-with-a-damaged-digest", "peer", True, [("plugins", "mir-core", "x")]),
    ("peer-detached-without-a-binding", "peer", True, [("binding", None)]),
]:
    ROW = ("cap/consumers.json", "consumers", f"<root>/{who}")
    unbound = patch("cap/consumer-bindings.json", "consumers", f"<root>/{who}", value=None)
    rare(
        name,
        NAMED,
        SYNC,
        patch(*ROW, "detached", value=value),
        *(patch(*ROW, *keys, value=last) for *keys, last in edits),
        *([unbound] if name.endswith("binding") else []),
        state="two",
    )


def renamed(path: str, old: str, new: str) -> Edit:
    """Another spelling of a project in a state document."""

    def edit(root: Path) -> None:
        body = (root / path).read_text(encoding="utf-8")
        (root / path).write_text(body.replace(f'{root}/{old}"', f'{root}/{new}"'), encoding="utf-8")

    return edit


THIRD = {
    "commit": "a" * 40,
    "plugins": {"mir-core": "c" * 64},
    "profile": "default",
    "binding": "d" * 64,
    "detached": True,
}
third = both(
    patch("cap/consumers.json", "consumers", "<root>/third", value=THIRD),
    patch("cap/consumer-bindings.json", "consumers", "<root>/third", value=THIRD["binding"]),
)
left = patch("cap/consumers.json", "consumers", "<root>/peer", "detached", value=True)
WALKED = "peer_detach:detached_legacy_persisted_peer_stays_detached_without_lock_open"
rare("peer-detached", WALKED, SYNC, left, state="two")
rare(
    "root-folder-detached",
    WALKED,
    SYNC,
    patch("cap/consumers.json", "consumers", "/", value=THIRD),
    patch("cap/consumer-bindings.json", "consumers", "/", value=THIRD["binding"]),
)
rare("peer-detached-without-a-proof", WALKED, SYNC, left, write("runtime/codex/installed", ""),
     state="two")  # fmt: skip
for name, path in {
    "registry": "cap/consumers.json",
    "receipt": "cap/active.json",
    "lock": f"project/{LOCK}",
}.items():
    rare(f"peer-detached-and-a-linked-{name}", WALKED, SYNC, left, link(path, "moved"), state="two")
rare("peer-detached-that-is-a-link", WALKED, SYNC, left, link("peer", "moved"), state="two")
# The other project updated before this one, so a sync there leaves this one where it is.
behind = {"state": "ahead", "cwd": "peer"}
gone_now = [lambda root: (root / "project").rename(root / "moved")]
rare("project-that-is-behind", SAMPLED, SYNC, **behind)
rare("project-that-is-behind-and-gone", SAMPLED, SYNC, *gone_now, **behind)
rare("project-that-is-behind-and-gone-beside-a-detached-one", SAMPLED, SYNC, third, *gone_now,
     **behind)  # fmt: skip
rare(
    "peer-that-is-the-capability-home",
    "peer_detach:detached_legacy_peer_walk_refuses_protected_identity",
    SYNC,
    renamed("cap/consumers.json", "peer", "cap"),
    renamed("cap/consumer-bindings.json", "peer", "cap"),
    state="two",
)
rare(
    "peer-with-another-spelling",
    "peer_detach:detached_legacy_peer_key_needs_canonical_spelling",
    SYNC,
    renamed("cap/consumers.json", "peer", "./peer"),
    renamed("cap/consumer-bindings.json", "peer", "./peer"),
    state="two",
)
# A project may only leave while every part of the state before the apply agrees.
PROVEN = "peer_detach:detached_legacy_schema3_prior_refuses_receipt_or_ledger_drift"
OTHER_SOURCE = "https://example.invalid/other.git"
OTHER_COPY = {OTHER_SOURCE: "<root>/source.git"}
UNLIKE = {name: value for name, value in THIRD.items() if name != "detached"}
for name, edits in {
    "another-ledger": [patch(BINDINGS, "consumers", "<root>/other", value="d" * 64)],
    "another-spelling": [
        patch(ROWS, "consumers", "<root>/./third", value=UNLIKE),
        patch(BINDINGS, "consumers", "<root>/./third", value=UNLIKE["binding"]),
    ],
    "another-source-of-the-provider": [patch("cap/active.json", "source_url", value="other")],
    "another-form-of-the-receipt": [patch("cap/active.json", "schema_version", value=3)],
    "another-set-of-packages": [patch(ROWS, "active_plugins", "mir-core", value="c" * 64)],
    "another-package-of-the-project": [
        patch(ROWS, "consumers", "<root>/project", "plugins", "mir-core", value="c" * 64),
        patch(f"project/{LOCK}", "plugins", "mir-core", "sha256", value="c" * 64),
    ],
    "another-provider": [write("cap/active/plugins/mir-core/skills/more.md", "")],
    "another-source-of-the-project": [
        write("local-source.json", text({"schema_version": 1, "copies": OTHER_COPY})),
        patch(f"project/{SOURCES}", "source", "url", value=OTHER_SOURCE),
        patch(f"project/{LOCK}", "source", "url", value=OTHER_SOURCE),
    ],
    "a-new-project": [
        patch(ROWS, "consumers", "<root>/project", value=None),
        patch(BINDINGS, "consumers", "<root>/project", value=None),
        remove(f"project/{LOCK}"),
    ],
}.items():
    rare(f"peer-detached-and-{name}", PROVEN, SYNC, left, *edits, state="two")


def not_provided(root: Path) -> None:
    """A project that left at the commit of the provider, with a package of other bytes."""
    third(root)
    path = root / ROWS
    registry = json.loads(path.read_text(encoding="utf-8"))
    registry["consumers"][f"{root}/third"]["commit"] = registry["active_commit"]
    path.write_text(text(registry), encoding="utf-8")


rare("another-package-of-a-detached-project", PROVEN, SYNC, not_provided, state="two")

# So have both runtimes, by their own answer.
WITNESS = "peer_detach:direct_prior_requires_runtime_membership_witnesses"


CACHED = "user/.claude/plugins/cache/mir-yoke/mir-core/1.0.0"


def pass_on(program: str) -> Edit:
    return write(
        f"other/{program}", f'#!/bin/sh\nexec "$MIR_CASE_ROOT/bin/{program}" "$@"\n', 0o755
    )


def meanwhile(change: str) -> Edit:
    script = f'{DURING}{change}\ncd "$OLDPWD"\nexec "$MIR_CASE_ROOT/bin/codex" "$@"\n'
    return write("other/codex", script, 0o755)


def answering(runtime: str, words: str, change: str) -> Edit:
    script = (
        f'#!/bin/sh\nif [ "$*" = "plugin {words} --json" ]; then\n'
        f'"$MIR_CASE_ROOT/bin/{runtime}" "$@" | sed \'{change}\'\nelse\n'
        f'exec "$MIR_CASE_ROOT/bin/{runtime}" "$@"\nfi\n'
    )
    return write(f"other/{runtime}", script, 0o755)


MARKETS, PACKAGES = "marketplace list", "list"
WHOLE = "'\"$MIR_CASE_ROOT\"'/cap/active/plugins"
LOCAL = '{"source": "local", "path": "./plugins/mir-core"}'
ALSO = 's/"enabled": true/"enabled": true, {}/'
for name, runtime, words, change in [
    ("no-list-of-markets", "claude", MARKETS, "s/.*/{}/"),
    ("a-market-without-a-name", "claude", MARKETS, 's/"name": "mir-yoke", //'),
    ("a-market-twice", "claude", MARKETS, r"s/\[\(.*\)\]/[\1, \1]/"),
    ("a-foreign-market", "claude", MARKETS, r's/\[\(.*\)\]/[\1, {"name": "other"}]/'),
    ("a-market-of-another-kind", "claude", MARKETS, 's/"directory"/"github"/'),
    ("a-market-elsewhere", "claude", MARKETS, 's/"path": "/&x/'),
    ("a-market-installed-elsewhere", "claude", MARKETS, 's/"installLocation": "/&x/'),
    ("a-market-of-a-project", "claude", MARKETS, 's/{/{"scope": "project", /'),
    ("a-market-of-the-user", "claude", MARKETS, 's/{/{"scope": "user", /'),
    ("more-than-markets", "codex", MARKETS, 's/{/{"more": 1, /'),
    ("a-codex-market-elsewhere", "codex", MARKETS, 's/"root": "/&x/'),
    ("a-codex-market-of-another-source", "codex", MARKETS, 's/"source": "/&x/'),
    ("a-package-of-two-minds", "claude", PACKAGES, ALSO.format('"status": "disabled"')),
    ("a-package-of-an-odd-status", "claude", PACKAGES, ALSO.format('"status": "odd"')),
    ("a-package-with-a-status", "claude", PACKAGES, 's/"enabled": true/"status": "enabled"/g'),
    ("a-package-enabled-in-words", "claude", PACKAGES, 's/"enabled": true/"enabled": "yes"/'),
    ("a-package-that-is-off", "claude", PACKAGES, 's/"enabled": true/"enabled": false/'),
    ("a-package-of-a-project", "claude", PACKAGES, 's/"scope": "user"/"scope": "project"/'),
    ("a-package-without-a-scope", "claude", PACKAGES, 's/"scope": "user", //'),
    ("a-package-without-a-market", "claude", PACKAGES, "s/@mir-yoke//"),
    ("a-package-of-two-names", "claude", PACKAGES, ALSO.format('"name": "other"')),
    ("a-package-of-two-markets", "claude", PACKAGES, ALSO.format('"marketplaceName": "other"')),
    ("a-package-of-an-odd-market", "claude", PACKAGES, ALSO.format('"marketplaceName": 1')),
    ("a-foreign-package", "claude", PACKAGES, r's/\]$/, {"id": "a@other", "enabled": false}]/'),
    (
        "a-foreign-package-that-is-off",
        "claude",
        PACKAGES,
        r's/\]$/, {"id": "a@other", "status": "disabled"}]/',
    ),
    (
        "a-foreign-package-of-an-odd-status",
        "claude",
        PACKAGES,
        r's/\]$/, {"id": "a@other", "status": "odd"}]/',
    ),
    *(
        (
            f"a-package-that-names-{name}",
            "codex",
            PACKAGES,
            f's|"enabled": true|"enabled": true, {place}|',
        )
        for name, place in [
            ("its-folder", '"path": "plugins/mir-core"'),
            ("its-folder-from-here", '"path": "./plugins/mir-core"'),
            ("its-whole-folder", f'"path": "{WHOLE}/mir-core"'),
            ("another-folder", '"path": "other/mir-core"'),
            ("its-source", f'"source": {LOCAL}'),
            ("its-source-at-another-place", f'"path": {LOCAL}'),
            ("a-source-of-another-kind", f'"source": {LOCAL.replace("local", "git")}'),
        ]
    ),
    ("a-package-twice", "claude", PACKAGES, r"s/\[\({[^}]*}\)/[\1, \1/"),
    ("a-package-installed-elsewhere", "claude", PACKAGES, 's/"installPath": "/&x/'),
    ("two-lists-of-packages", "codex", PACKAGES, 's/{/{"plugins": [], /'),
    ("a-list-of-another-name", "codex", PACKAGES, 's/"installed"/"plugins"/'),
    ("a-package-of-another-source", "codex", PACKAGES, ALSO.format('"marketplaceSource": {}')),
]:
    rare(
        f"peer-detached-and-{name}",
        WITNESS,
        SYNC,
        left,
        answering(runtime, words, change),
        state="two",
        env={"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"},
    )
BESIDE = {"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"}
for name, edits, more in [
    ("a-changed-cache", [write(f"{CACHED}/more.md", "")], {}),
    ("no-settings-of-codex", [write("codex/config.toml", "")], {}),
    (
        "no-claude",
        [pass_on("git"), pass_on("codex")],
        {"env": {"PATH": "<root>/other:/usr/bin:/bin"}},
    ),
    ("a-claude-that-fails", [], {"faults": ["always|claude plugin list --json|1|no answer"]}),
    # Each of the two calls has 30 seconds.
    (
        "a-hanging-list-of-markets",
        [],
        {"faults": ["once|claude plugin marketplace list --json|HANG|"]},
    ),
    ("a-hanging-list-of-packages", [], {"faults": ["once|codex plugin list --json|HANG|"]}),
    # Something changes while the runtimes answer.
    (
        "a-late-receipt",
        [meanwhile("sed -i.old 's/installing/other/' cap/active.json")],
        {"env": BESIDE},
    ),
    (
        "a-late-provider",
        [meanwhile("echo > cap/active/plugins/mir-core/skills/more.md")],
        {"env": BESIDE},
    ),
]:
    rare(f"peer-detached-and-{name}", WITNESS, SYNC, left, *edits, state="two", **more)

ANSWERS = [
    ("a-market-in-an-object", "claude", MARKETS, r's/^\(.*\)$/{"marketplaces": \1}/'),
    ("a-source-as-codex-names-it", "claude", PACKAGES, ALSO.format('"marketplaceSource": {}')),
    ("a-foreign-package-without-a-name", "claude", PACKAGES, r's/\]$/, {"id": "@other"}]/'),
    ("a-foreign-package-without-a-market", "claude", PACKAGES, r's/\]$/, {"id": "a@"}]/'),
    ("a-foreign-package-of-two-markets", "claude", PACKAGES, r's/\]$/, {"id": "a@b@c"}]/'),
    ("a-package-of-a-doubled-market", "claude", PACKAGES, ALSO.format('"marketplaceName": "a@b"')),
    (
        "an-install-path-of-codex",
        "codex",
        PACKAGES,
        's|"enabled": true|"enabled": true, "installPath": "plugins/mir-core"|',
    ),
]
for name, runtime, words, change in ANSWERS:
    rare(f"peer-detached-and-{name}", WITNESS, SYNC, left, answering(runtime, words, change),
         state="two", env=BESIDE)  # fmt: skip
rare("peer-with-a-package-that-nobody-declares", SAMPLED, SYNC,
     patch("cap/consumers.json", "consumers", "<root>/peer", "plugins", "x", value="0" * 64),
     state="two")  # fmt: skip
# The settings of Codex, where another program or a person wrote.
SETTINGS = "codex/config.toml"
SETTLED = "enabled = true\n"


def settings(old: str, new: str) -> Edit:
    def edit(root: Path) -> None:
        body = (root / SETTINGS).read_text(encoding="utf-8")
        assert old in body
        (root / SETTINGS).write_text(body.replace(old, new, 1), encoding="utf-8")

    return edit


for name, edit in {
    "a-link": link(SETTINGS, "moved"),
    "a-market-of-a-project": settings('"local"\n', '"local"\nscope = "project"\n'),
    "a-market-of-the-user": settings('"local"\n', '"local"\nscope = "user"\n'),
    "a-market-of-another-kind": settings('"local"', '"git"'),
    "a-market-elsewhere": settings('source = "', 'source = "/x'),
    "a-package-of-a-project": settings(SETTLED, f'{SETTLED}scope = "project"\n'),
    "a-package-that-is-off": settings(SETTLED, "enabled = false\n"),
    "a-foreign-package": settings("[plugins.", '[plugins."a@b"]\n[plugins.'),
    "a-package-without-a-market": settings("[plugins.", '[plugins."a"]\n[plugins.'),
    "a-package-without-a-name": settings("[plugins.", '[plugins."@b"]\n[plugins.'),
    "a-package-of-an-empty-market": settings("[plugins.", '[plugins."a@"]\n[plugins.'),
    "one-package-more": settings("[plugins.", f'[plugins."x@mir-yoke"]\n{SETTLED}[plugins.'),
}.items():
    rare(f"peer-detached-and-settings-with-{name}", WITNESS, SYNC, left, edit, state="two")

for name, keys in {
    "peer-without-a-source-name": ("source", "ref"),
    "peer-with-another-source": ("source", "url"),
    "peer-with-another-package-path": ("plugins", "mir-core", "path"),
}.items():
    other = patch(f"peer/{LOCK}", *keys, value="" if keys[-1] == "ref" else "other")
    rare(name, SAMPLED, SYNC, other, state="two")
    rare(f"{name}-at-an-update", SAMPLED, UPDATE, other, state="two", remote="B")

# What is in the way of the provider.
PRIOR = "backup_cleanup:backup_cleanup_failure_preserves_committed_state"
rare("backup-that-is-a-file", PRIOR, SYNC, write("cap/.active.previous", ""))
rare("backup-that-is-a-link", PRIOR, SYNC, lambda r: (r / "cap/.active.previous").symlink_to("x"))
rare("provider-that-is-a-file", PRIOR, SYNC, write("cap/active", ""), state="clean")
rare("provider-without-a-receipt", PRIOR, SYNC, folder("cap/active"), state="clean",
     faults=[f"once|{CODEX_ADD}|1|cannot add"])  # fmt: skip
rare("provider-that-is-a-link", PRIOR, SYNC, link("cap/active", "moved"))
rare("stage-folder-that-is-a-file", PRIOR, SYNC, write("cap/tmp", ""), state="clean")

# The derived files of the project.
DERIVATIVES = "cli:apply_rejects_symlinked_codex_before_derivative_generation"
GENERATOR = "security:agent_derivative_generator_selection"
GENERATE = "scripts/generate_codex_derivatives"


def linked(path: str) -> Edit:
    return lambda root: (root / "project" / path).symlink_to(root / "elsewhere")


rare("linked-instructions", DERIVATIVES, UPDATE, remove("project/AGENTS.md"), linked("AGENTS.md"),
     remote="B")  # fmt: skip
rare("linked-tools", DERIVATIVES, UPDATE, linked("tools"), remote="B")
rare("linked-codex-folder", DERIVATIVES, UPDATE, link("project/.codex", "moved"), remote="B")
rare("linked-nested-instructions", DERIVATIVES, UPDATE, write("project/src/a/CLAUDE.md", ""),
     linked("src/a/AGENTS.md"), remote="B")  # fmt: skip
rare("linked-instructions-without-a-source", DERIVATIVES, UPDATE, folder("project/src/a"),
     linked("src/a/AGENTS.md"), remote="B")  # fmt: skip
rare("linked-generator", GENERATOR, UPDATE, link(f"project/{GENERATE}.sh", "moved"), remote="B")
PYTHON = "from pathlib import Path\nPath('python.txt').write_text('derived\\n')\n"
rare("python-generator", GENERATOR, UPDATE, write(f"project/{GENERATE}.py", PYTHON), remote="B")
rare(
    "python-generator-that-fails",
    GENERATOR,
    UPDATE,
    write(f"project/{GENERATE}.py", "raise SystemExit('broken')\n"),
    remote="B",
)

# The server that this source released: it starts by itself, or the script stays its launcher.
STARTS = "mcp:direct_registration_requires_source_build_and_start_probe"
OF_THE_RELEASE = tree_digest({**REVISIONS["A"], **REVISIONS["released"]}, "plugins/mir-mcp")
SERVED = [acknowledge("mir-mcp", digest=OF_THE_RELEASE), write(f"native/{RELEASED}", NATIVE_SERVER)]
for name, env in {"starts": {}, "does-not-start": {"MIR_CASE_ANSWER": "7"}}.items():
    rare(
        f"server-that-{name}",
        STARTS,
        "sync --mcp --apply",
        *SERVED,
        state="clean",
        remote="released",
        env={**WITH_NATIVE, **env},
        then=[["status", "--json"], ["sync", "--mcp", "--apply"]],
    )
rare(
    "server-that-was-not-placed",
    STARTS,
    "sync --mcp --apply",
    SERVED[0],
    write(f"native/{RELEASED}", "damaged"),
    state="clean",
    remote="released",
    env=WITH_NATIVE,
)


# --- Enrollments of 0.8.0 or older ----------------------------------------------------------------
def older(name: str, pinned_by: str, argv: str, *edits: Edit, **more: object) -> None:
    case(f"older/{name}", pinned_by, argv, edit=both(*edits), **more)
    CASES[-1]["argv"].pop(0)


def configured(form: int, *projects: str) -> Edit:
    held = REVISIONS[("first", "second")[form - 1]][SOURCES]
    return both(*(write(f"{project}/{SOURCES}", held) for project in projects))


def as_080(root: Path) -> None:
    """The account as 0.8.0 left it: every document in its first form, and the provider without its
    configuration."""

    def change(path: str, form: int, *gone: str) -> None:
        document = json.loads((root / path).read_text(encoding="utf-8"))
        held = {key: value for key, value in document.items() if key not in gone}
        for package in held["plugins"].values() if path.endswith(LOCK) else ():
            del package["package_kind"]
        (root / path).write_text(text({**held, "schema_version": form}), encoding="utf-8")

    change("cap/active.json", 1, "marketplaces", "materialized_plugins", "config_sha256")
    change("cap/consumers.json", 1, "active_plugins")
    for project in ("project", "peer"):
        if (root / project / LOCK).exists():
            change(f"{project}/{LOCK}", 1, "marketplaces", "commands")
    (root / "cap/consumer-bindings.json").unlink()
    shutil.rmtree(root / "cap/active/config")


REAL = "legacy_080:update_real_080"
FORGED = "legacy_080:update_refuses_forged_080"
READABLE = "security:previous_public_schema1_capability_source_remains_readable"
GENUINE = "security:partial_or_invented_legacy_enrollment_state_is_rejected"
ITSELF = {"schema_version": 1, "consumers": {"<root>/project": "d" * 64}}
NOBODY = {"schema_version": 1, "consumers": {"<root>/other": "d" * 64}}
MATRIX = "security:legacy_and_bound_marketplace_evidence_compatibility_matrix"
FIRST = {"remote": "first"}
older("first-form", READABLE, SYNC, configured(1, "project", "peer"), state="clean", **FIRST)
older("first-form-of-a-peer", READABLE, SYNC, state="first", cwd="peer", **FIRST)
older(
    "second-form",
    "security:should_keep_schema2_sources_readable_without_managed_commands",
    SYNC,
    configured(2, "project", "peer"),
    state="clean",
    remote="second",
)
SEEN = (
    "--observed-skill mir-core:run --observed-skill mir-core:keep --observed-skill mir-extra:review"
)
ATTEST = f"attest --runtime codex-cli-desktop {SEEN} --apply"
FINALIZE = "finalize --after-restart --apply"
for state, edits, more in [
    ("first", [], FIRST),
    ("second", [], {"remote": "second"}),
    ("080", [as_080], {"state": "first", **FIRST}),
    ("mixed", [], {}),
]:
    more = {"state": state, **more}
    for name, argv, words in [
        ("status", "status", {}),
        ("check", "check", {}),
        ("sync", "sync", {}),
        ("sync-apply", SYNC, {"then": [["status", "--json"]]}),
        ("attest", ATTEST, {"env": CODEX, "then": [FINALIZE.split(), ["status", "--json"]]}),
        ("finalize", FINALIZE, {}),
    ]:
        older(f"{state}-{name}", MATRIX, argv, *edits, **words, **more)
    # The source moved on to a release of today.
    for name, argv in [("update", "update"), ("update-apply", UPDATE)]:
        remote = {"remote": "B" if state == "mixed" else "A"}
        older(f"{state}-{name}", REAL, argv, *edits, **{**more, **remote})
CACHE = "cap/active/plugins/mir-core/skills/run/__pycache__/x.pyc"
# What is no whole enrollment of 0.8.0.
ROW = ("consumers", "<root>/project")
for name, pin, edits in [
    ("without-a-lock", FORGED, [remove(f"project/{LOCK}")]),
    ("without-a-row", FORGED, [patch(ROWS, *ROW, value=None)]),
    ("without-agents", FORGED, [to_lock("agents", value={})]),
    ("another-digest", FORGED, [to_lock("plugins", "mir-core", "sha256", value="0" * 64)]),
    ("another-root", FORGED, [patch(RECEIPT, "materialized_root", value="<root>/project")]),
    ("another-provider", FORGED, [write("cap/active/plugins/mir-core/skills/run/SKILL.md", "x")]),
    ("another-source", FORGED, [patch(RECEIPT, "source_url", value="other")]),
    ("another-commit", FORGED, [patch(RECEIPT, "commit", value="0" * 40)]),
    ("another-receipt", FORGED, [patch(RECEIPT, "plugins", "mir-core", value="0" * 64)]),
    ("no-receipt", FORGED, [remove(RECEIPT)]),
    ("more-in-the-row", GENUINE, [to_row("x", value=1)]),
    ("a-short-commit", GENUINE, [to_row("commit", value="0")]),
    ("a-short-commit-everywhere", GENUINE, [
        to_row("commit", value="0"),
        to_lock("source", "commit", value="0"),
        patch(ROWS, "active_commit", value="0"),
        patch(RECEIPT, "commit", value="0"),
    ]),
    ("a-python-cache", GENUINE, [write(CACHE, "x")]),
    ("packages-as-a-list", GENUINE, [to_row("plugins", value=[])]),
    ("a-binding-in-the-row", GENUINE, [to_row("binding", value="0" * 64)]),
    ("another-profile-in-the-row", GENUINE, [to_row("profile", value="infra_runtime")]),
    ("one-package-less", GENUINE, [to_row("plugins", "mir-extra", value=None)]),
    ("another-package", GENUINE, [
        to_row("plugins", "x", value="0" * 64),
        to_lock("plugins", "x", value={"path": "plugins/x", "sha256": "0" * 64}),
    ]),
    ("a-short-digest", GENUINE, [
        to_row("plugins", "mir-core", value="0"),
        to_lock("plugins", "mir-core", "sha256", value="0"),
    ]),
    ("more-in-the-lock", GENUINE, [to_lock("x", value=1)]),
    ("more-of-a-package", GENUINE, [to_lock("plugins", "mir-core", "x", value=1)]),
    ("a-lock-of-the-second-form", GENUINE, [to_lock("schema_version", value=2)]),
    ("a-lock-of-another-source", GENUINE, [to_lock("source", "url", value="other")]),
    ("a-lock-of-another-name", GENUINE, [to_lock("source", "ref", value="other")]),
    ("a-lock-of-another-commit", GENUINE, [to_lock("source", "commit", value="0" * 40)]),
    ("no-profile", GENUINE, [to_lock("profile", value=1), to_row("profile", value=1)]),
    ("another-agent", GENUINE, [
        to_lock("agents", ".claude/agents/x.md",
                value={"project_path": ".claude/agents/x.md", "sha256": "0" * 64}),
    ]),
    ("an-agent-elsewhere", GENUINE, [to_lock("agents", AGENTS[0], "project_path", value="x")]),
    ("an-agent-of-a-short-digest", GENUINE, [to_lock("agents", AGENTS[2], "sha256", value="0")]),
    ("a-kept-agent-of-a-short-digest", GENUINE,
     [to_lock("agents", AGENTS[0], "sha256", value="0")]),
    ("an-odd-registration", GENUINE, [to_lock("registration", "status", value="x")]),
    ("no-time", GENUINE, [to_lock("synced_at", value=1)]),
    ("a-linked-lock-folder", GENUINE, [link("project/.mir", "moved")]),
    ("a-linked-configuration", REAL, [link(f"project/{SOURCES}", "moved.json")]),
    ("a-linked-folder", REAL, [link("project/.claude/commands", "moved")]),
    ("an-edited-agent", REAL, [write(f"project/{AGENTS[2]}", "mine\n")]),
    ("an-agent-that-is-gone", REAL, [remove(f"project/{AGENTS[2]}")]),
    ("a-ledger-that-is-damaged", REAL, [write(BINDINGS, "{")]),
    ("another-name-in-the-ledger", REAL, [write(BINDINGS, text(NOBODY), 0o600)]),
    ("its-own-name-in-the-ledger", REAL, [write(BINDINGS, text(ITSELF), 0o600)]),
    ("a-registry-of-another-form", REAL, [patch(ROWS, "schema_version", value=4)]),
]:  # fmt: skip
    edits = [folder("project/.claude/commands")] * (name == "a-linked-folder") + edits
    older(f"080-with-{name}", pin, UPDATE, as_080, *edits, state="first")

# Two projects of 0.8.0. The registry stays in an older form until both have a binding.
ONE_BY_ONE = OLDER
older("080-two-update-apply", ONE_BY_ONE, UPDATE, as_080, state="first-two", remote="A")
older("080-two-sync-apply", ONE_BY_ONE, SYNC, as_080, state="first-two", **FIRST)
older("mixed-sync-apply-of-the-other", ONE_BY_ONE, SYNC, state="mixed", cwd="peer")
older(
    "mixed-status-of-the-other",
    ONE_BY_ONE,
    "status",
    state="mixed",
    cwd="peer",
)


def to_peer(*keys: object, value: object) -> Edit:
    return patch(f"peer/{LOCK}", *keys, value=value)


def null(path: str, *keys: object) -> Edit:
    """A member whose value is `null`; `patch` would remove it."""

    def edit(root: Path) -> None:
        patch(path, *keys, value="null")(root)
        body = (root / path).read_text(encoding="utf-8")
        (root / path).write_text(body.replace('"null"', "null"), encoding="utf-8")

    return edit


for name, edits in {
    "a-changed-lock-of-0.8.0": [to_peer("synced_at", value=1)],
    "an-agent-of-a-short-digest": [to_peer("agents", AGENTS[0], "sha256", value="0")],
    "a-peer-that-is-gone": [lambda root: shutil.rmtree(root / "peer")],
    "a-linked-peer": [link("peer", "moved")],
    "a-linked-lock-folder": [link("peer/.mir", "moved")],
    "a-linked-lock": [link(f"peer/{LOCK}", "moved")],
    "a-lock-that-is-damaged": [write(f"peer/{LOCK}", "{")],
    "another-commit-of-the-peer": [patch(ROWS, *PEER, "commit", value="0" * 40)],
    "no-packages-of-the-peer": [patch(ROWS, *PEER, "plugins", value={})],
    "a-row-that-is-text": [patch(ROWS, *PEER, value="x")],
    "a-digest-that-is-null": [null(ROWS, *PEER, "plugins", "x")],
    "a-package-that-nobody-has": [patch(ROWS, *PEER, "plugins", "x", value="0" * 64)],
    "another-digest-of-the-peer": [patch(ROWS, *PEER, "plugins", "mir-core", value="0" * 64)],
    "another-spelling-of-the-peer": [renamed(ROWS, "peer", "./peer")],
    "another-name-in-the-ledger": [patch(BINDINGS, "consumers", "<root>/other", value="d" * 64)],
    "another-set-of-packages": [patch(ROWS, "active_plugins", "mir-core", value="c" * 64)],
    "a-mark-without-a-meaning": [patch(ROWS, *PEER, "detached", value="x")],
    "a-form-of-0.8.0": [patch(ROWS, "schema_version", value=1)],
}.items():
    for operation, argv in [("status", "status"), ("sync-apply", SYNC)]:
        older(f"mixed-{operation}-with-{name}", GENUINE, argv, *edits, state="mixed")
older("mixed-sync-apply-with-a-python-cache", GENUINE, SYNC, write(CACHE, "x"), state="mixed")
older("mixed-sync-apply-with-a-damaged-server", GENUINE, SYNC,
      lambda root: (root / "cap/active/plugins/mir-mcp/x").symlink_to("y"),
      state="mixed")  # fmt: skip
# With a configuration of an older form the rows alone say what is active.
KNOWN_PEER = write(
    BINDINGS, text({"schema_version": 1, "consumers": {"<root>/peer": "d" * 64}}), 0o600
)
for name, edits in {
    "a-peer-that-is-gone": [lambda root: shutil.rmtree(root / "peer")],
    "another-spelling-of-the-peer": [renamed(ROWS, "peer", "./peer")],
    "another-commit-of-the-peer": [patch(ROWS, *PEER, "commit", value="0" * 40)],
    "packages-as-a-list": [patch(ROWS, *PEER, "plugins", value=[])],
    "a-list-of-packages": [patch(ROWS, *PEER, "plugins", value=["mir-core"])],
    "no-packages-of-the-peer": [patch(ROWS, *PEER, "plugins", value={})],
    "a-package-that-nobody-has": [patch(ROWS, *PEER, "plugins", "x", value="0" * 64)],
    "a-package-without-a-digest": [patch(ROWS, *PEER, "plugins", "x", value=[])],
    "another-digest-of-the-peer": [patch(ROWS, *PEER, "plugins", "mir-core", value="0" * 64)],
    "a-binding-and-another-digest-in-the-lock": [
        KNOWN_PEER,
        to_peer("plugins", "mir-core", "sha256", value="0" * 64),
    ],
    "a-binding-and-another-commit-in-the-lock": [
        KNOWN_PEER,
        to_peer("source", "commit", value="0" * 40),
    ],
    "another-name-in-the-ledger": [write(BINDINGS, text(NOBODY), 0o600)],
    "a-binding": [KNOWN_PEER],
}.items():
    older(f"first-two-status-with-{name}", MATRIX, "status", *edits, state="first-two")
# The same from the other side: here the peer is the one that has a binding.
for name, edits in {
    "another-commit-in-the-lock": [to_lock("source", "commit", value="0" * 40)],
    "a-lock-of-another-source": [to_lock("source", "url", value="other")],
    "a-lock-of-0.8.0": [to_lock("schema_version", value=1)],
    "another-binding-in-the-lock": [to_lock("consumer_binding", value="0" * 64)],
    "another-binding-in-the-row": [to_row("binding", value="0" * 64)],
    "one-package-less": [to_lock("plugins", "mir-extra", value=None)],
    "another-path-of-a-package": [to_lock("plugins", "mir-core", "path", value="x")],
    "packages-as-a-list": [to_lock("plugins", value=[])],
    "a-provider-that-is-a-link": [
        lambda root: (root / "cap/active/plugins/mir-core/skills/x").symlink_to("run")
    ],
}.items():
    older(f"mixed-peer-with-{name}", GENUINE, SYNC, *edits, state="mixed", cwd="peer")

# A project with a configuration of an older form, in an account of today.
KEEPS = "peer_detach:old_source_apply_on_detached_schema3_registry_keeps_base_outcome"
REFUSES = "peer_detach:old_source_preflight_refuses_unbound_or_malformed_marker"
OLD_SOURCE = configured(2, "project")
older("back-status", KEEPS, "status", OLD_SOURCE, state="two")
older("back-check", KEEPS, "check", OLD_SOURCE, state="two")
older("back-attest", KEEPS, ATTEST, OLD_SOURCE, state="two", env=CODEX)
older("back-sync-apply", KEEPS, SYNC, OLD_SOURCE, state="two", then=[["status", "--json"]])
older("back-check-with-a-ledger-that-is-damaged", REFUSES, "check", OLD_SOURCE,
      write(BINDINGS, "{"), state="two")  # fmt: skip
for schema in (1, 2):
    older(
        f"marks-that-leave-with-form-{schema}",
        "peer_detach:legacy_apply_removes_reserved_marker_on_migration",
        SYNC,
        patch(ROWS, "schema_version", value=schema),
        patch(ROWS, *PEER, "detached", value=False),
        patch(ROWS, *PEER, "note", value="keep"),
        state="two",
    )

# An enrollment that such a configuration writes has no binding. The way out is an update, which
# takes the configuration of the source.
for schema in (1, 2):
    for state, name in (("clean", "nobody"), ("two", "back")):
        more = {"state": state, "then": [UPDATE.split(), ["status", "--json"]]}
        older(
            f"{name}-update-with-form-{schema}", REAL, UPDATE, configured(schema, "project"), **more
        )
    older(f"nobody-sync-with-form-{schema}", READABLE, "sync", configured(schema, "project"),
          state="clean", remote=("first", "second")[schema - 1])  # fmt: skip
older("nobody-update-from-an-older-source", READABLE, UPDATE, state="clean", **FIRST)
older("080-update-from-an-older-source", READABLE, UPDATE, as_080, state="first", **FIRST)
older("080-preview-from-an-older-source", READABLE, "update", as_080, state="first", **FIRST)
older("080-two-sync", ONE_BY_ONE, "sync", as_080, state="first-two", **FIRST)

# The evidence of 0.8.0 without a part of it.
for name, edits in {
    "no-receipt": [remove(RECEIPT)],
    "marketplaces-in-the-lock": [to_lock("marketplaces", value={})],
    "marketplaces-in-the-receipt": [patch(RECEIPT, "marketplaces", value={})],
    "packages-in-the-receipt": [patch(RECEIPT, "materialized_plugins", value={})],
    "a-receipt-of-another-form": [patch(RECEIPT, "schema_version", value=3)],
    "a-receipt-of-no-form": [patch(RECEIPT, "schema_version", value=None)],
    "a-lock-of-another-form": [to_lock("schema_version", value=3)],
    "a-lock-of-the-second-form": [to_lock("schema_version", value=2)],
    "another-provider": [write("cap/active/plugins/mir-core/skills/run/SKILL.md", "x")],
    "another-package-in-the-receipt": [patch(RECEIPT, "plugins", "mir-core", value="0" * 64)],
}.items():
    older(f"080-status-with-{name}", MATRIX, "status", as_080, *edits, state="first")
older("first-status-with-a-lock-of-0.8.0", MATRIX, "status", to_lock("schema_version", value=1),
      to_lock("marketplaces", value=None), state="first")  # fmt: skip

# An apply that fails: the packages of 0.8.0 do not come back.
BACK = "mcp:legacy_mcp_only_receipt_still_restores_without_provider_renewal"
FAILING = {"faults": [f"once|{CODEX_ADD}|1|cannot add"]}
NO_ROWS = {"schema_version": 3, "active_commit": None, "consumers": []}
older("rows-of-another-form", REFUSES, SYNC,
      write(ROWS, text({**NO_ROWS, "schema_version": 4, "consumers": {}}), 0o600),
      state="clean")  # fmt: skip
older("rows-as-a-list", REFUSES, SYNC, write(ROWS, text(NO_ROWS), 0o600), state="clean")
older("mixed-sync-that-fails", BACK, SYNC, state="mixed", **FAILING)
older("080-update-that-fails", BACK, UPDATE, as_080, state="first", remote="A", **FAILING,
      then=[UPDATE.split(), ["status", "--json"]])  # fmt: skip

# The move from 0.8.0, stopped before each of its changes.
MOVING = [
    "guard", "stage", "old-provider-aside", "new-provider", "agent", "agent-that-leaves", "command",
    "other-command", "configuration", "derived-files", "receipt", "registry", "ledger", "lock",
    "old-provider", "stage-again", "guard-again",
]  # fmt: skip
TO_080 = """rmdir cap/.apply.lock
if [ -d cap/.active.previous ]; then rm -rf cap/active; mv cap/.active.previous cap/active; fi
for file in .claude/agents/fixture-main.md .claude/agents/fixture-local.md \\
  config/capability-sources.json; do
  git --git-dir=source.git show "first:$file" > "project/$file"
done
rm -f project/.claude/commands/run.md project/.claude/commands/review.md"""
for number, change in enumerate(MOVING, 1):
    before = number <= MOVING.index("lock") + 1
    more = {"state": "first", "remote": "A", "partly": PARTLY}
    if before:
        older(
            f"080-refused-before-{change}", REAL, UPDATE, as_080, stops=[f"{number}:fault"], **more
        )
    then = [AGAIN, TO_080 if before else HANDS_FORWARD, AGAIN] if number > 1 else [AGAIN]
    older(
        f"080-killed-before-{change}",
        REAL,
        UPDATE,
        as_080,
        stops=[f"{number}:KILL"],
        then=then,
        **more,
    )


# --- The bootstrap --------------------------------------------------------------------------------
def bootstrap(name: str, pinned_by: str, argv: str, *edits: Edit, **more: object) -> None:
    """`activate PROFILE` or `finalize STATUS`, see `bootstrap.py`; the answer is its result."""
    case(f"bootstrap/{name}", pinned_by, argv, edit=both(*edits), pretty=True, **more)
    CASES[-1]["argv"].pop(0)


PHASES = (
    "tests/test_bootstrap_cli.py::test_capability_install_requires_restart_before_ready "
    "tests/test_bootstrap_cli.py::test_content_workspace_completes_phase2_after_restart"
)
SEAM = "tests/test_w2_b30_bootstrap_capabilities_frozen.py::test_reference_matches_frozen_record"
ACTIVATE, FINISH = "activate code_app", "finalize restart_required"
CLEAN = {"state": "clean"}
bootstrap("first", PHASES, ACTIVATE, **CLEAN)
bootstrap("again", PHASES, ACTIVATE)
bootstrap("newer-source", PHASES, ACTIVATE, remote="B")
bootstrap("a-second-project", PHASES, ACTIVATE, cwd="peer")
bootstrap("another-profile", PHASES, "activate infra_runtime", **CLEAN)
bootstrap("unknown-profile", SEAM, "activate other", **CLEAN)
bootstrap("a-file-in-the-way", SEAM, ACTIVATE, write(f"project/{AGENTS[0]}", "# Mine\n"),
          **CLEAN)  # fmt: skip
bootstrap("busy", SEAM, ACTIVATE, folder("cap/.apply.lock"))
# What the installer warns of is no word of a bootstrap that went well, and part of the reason of
# one that did not.
OTHER_BYTES = write("native/tool", "other\n")
NATIVE_SOURCE = {"remote": "native", "env": WITH_NATIVE, **CLEAN}
bootstrap("a-warning", PHASES, ACTIVATE, OTHER_BYTES, **NATIVE_SOURCE)
bootstrap("a-warning-and-a-failure", SEAM, ACTIVATE, OTHER_BYTES, **NATIVE_SOURCE,
          faults=[f"once|{CODEX_ADD}|1|cannot add"])  # fmt: skip
bootstrap("no-usable-records", PHASES, ACTIVATE, remote="native-local", **CLEAN)
bootstrap("a-server-that-does-not-start", PHASES, ACTIVATE, SERVED[1],
          remote="released", env={**WITH_NATIVE, "MIR_CASE_ANSWER": "7"}, **CLEAN)  # fmt: skip
bootstrap("refused-once", SEAM, ACTIVATE, faults=[f"once|{CODEX_ADD}|1|cannot add"])
bootstrap("interrupted", SEAM, ACTIVATE, faults=[f"once|{CLAUDE_INSTALL}|INT|"], **CLEAN)
bootstrap("an-older-form", SEAM, ACTIVATE, configured(1, "project"), remote="first", **CLEAN)
bootstrap("finalize", PHASES, FINISH, state="attested")
bootstrap("finalize-again", PHASES, FINISH)
bootstrap("finalize-too-early", SEAM, FINISH, state="synced")
bootstrap("finalize-without-an-activation", SEAM, FINISH, **CLEAN)
bootstrap("finalize-after-another-status", SEAM, "finalize ready", state="attested")

# A fault of the lookup while somebody writes counts as half written as well.
case(
    "status/settings-that-break-beside-a-guard",
    "reader_consistency:reader_unmarked_home_guard_present_retries_then_busy",
    "",
    edit=both(folder("cap/.apply.lock"), meanwhile("printf '\\377' > codex/config.toml")),
    env={"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"},
    polls=True,
)
