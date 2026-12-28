"""Sub-agent execution policy loading for mir_executor."""

from __future__ import annotations

import json
import os
import pathlib
import stat
import sys
from dataclasses import dataclass, field
from typing import Any, Literal, cast

POLICY_ENV_VAR = "MIR_SUB_AGENT_POLICY"
POLICY_RELPATH = pathlib.Path("config") / "sub-agent-policy.json"
# The project's own mode, family `delegation`; without it the account file sets the mode.
PROJECT_POLICY_FILE = "harness/project-policy.json"
MAX_POLICY_BYTES = 65_536
# The deployed repository lock; its `policy` is a copy that counts only without an account file.
LOCK_RELPATH = pathlib.Path("config") / "model-routing.lock.json"
# The account file: the shared values of every project, written by a release or by
# `mir fleet model-routing`. Resolved from the account's passwd home, not $HOME, because agent
# sessions run with a HOME other than the account home.
if os.name == "nt":
    _ACCOUNT_HOME = pathlib.Path.home()
else:
    import pwd

    _ACCOUNT_HOME = pathlib.Path(pwd.getpwuid(os.getuid()).pw_dir)
DEFAULT_GLOBAL_POLICY_PATH = _ACCOUNT_HOME / ".mir/model-routing/sub-agent-policy.json"
SUB_AGENT_POLICY_MODES = frozenset(
    {
        "force_codex",
        "force_claude",
        "select",
        "user_command_priority",
        "unrestricted",
        "per_project",
    }
)

PolicyMode = Literal[
    "force_codex",
    "force_claude",
    "select",
    "user_command_priority",
    "unrestricted",
    "per_project",
]

# Legacy input spelling; resolved policy uses the central vocabulary.
MODE_ALIASES: dict[str, PolicyMode] = {"obey_user": "user_command_priority"}
DEFAULT_MODE: PolicyMode = "unrestricted"


@dataclass(frozen=True)
class SubAgentPolicy:
    """Resolved sub-agent execution policy."""

    mode: PolicyMode
    per_project: dict[str, Any]
    routing: dict[str, Any] = field(default_factory=dict)
    monitoring: dict[str, Any] = field(default_factory=dict)

    delegation: dict[str, Any] = field(default_factory=dict)
    default_backend: str = "codex"
    unresolved_mode: str | None = None

    def effective_delegation_mode(self) -> str:
        """Return the resolved provider-neutral mode."""
        return self.mode

    def delegation_mode(self) -> str:
        """Return the canonical delegation mode."""
        return self.mode

    def project_declaration(self) -> dict[str, Any]:
        """Return the project-owned backend declaration location."""
        return _dict_value(self.delegation.get("project_declaration"))

    def acceptance_evidence_required(self) -> list[str]:
        """Return the evidence classes required for delegated acceptance."""
        return _string_list(self.acceptance_evidence().get("required"))

    def delegation_resolution_order(self) -> list[str]:
        """Return the resolution order for older resolver callers."""
        return self.resolution_order()

    def delegation_project_declaration(self) -> dict[str, Any]:
        """Return the project declaration for older resolver callers."""
        return self.project_declaration()

    def resolution_order(self) -> list[str]:
        """Return the configured delegation resolution order."""
        return _string_list(self.delegation.get("resolution_order")) or [
            "user_command",
            "project_declaration",
            "default_backend",
        ]

    def acceptance_evidence(self) -> dict[str, Any]:
        """Return required delegated-step evidence."""
        evidence = self.delegation.get("acceptance_evidence", {})
        return dict(evidence) if isinstance(evidence, dict) else {}

    def routing_default_model(self) -> str | None:
        """Return the policy default model route, if configured."""
        default = self._routing_default()
        return _string_value(default.get("model")) or _string_value(
            self.routing.get("default_model")
        )

    def routing_default_reasoning_effort(self) -> str | None:
        """Return the policy default reasoning effort route, if configured."""
        default = self._routing_default()
        return _string_value(default.get("reasoning_effort")) or _string_value(
            self.routing.get("default_reasoning_effort")
        )

    def routing_model_rank(self) -> list[str]:
        """Return global model routing priority from highest to lowest."""
        return _string_list(self.routing.get("model_rank"))

    def routing_effort_rank(self) -> list[str]:
        """Return global reasoning effort routing priority from highest to lowest."""
        return _string_list(self.routing.get("effort_rank"))

    def routing_by_category(self, category: str | None = None) -> dict[str, Any]:
        """Return all category-specific routing entries or one category route."""
        by_category = self.routing.get("by_category", {})
        if not isinstance(by_category, dict):
            return {}
        if category is not None:
            route = by_category.get(category, {})
            if not isinstance(route, dict):
                return {}
            return dict(route)
        return dict(by_category)

    def routing_for_category(self, category: str) -> dict[str, Any]:
        """Return the routing entry for one TDD category, if configured."""
        return self.routing_by_category(category)

    def routing_prefer_for_category(self, category: str) -> list[dict[str, Any]]:
        """Return ordered category routing preferences, if configured."""
        prefer = self.routing_by_category(category).get("prefer")
        if not isinstance(prefer, list):
            return []

        entries: list[dict[str, Any]] = []
        for item in prefer:
            if not isinstance(item, dict):
                continue
            entry: dict[str, Any] = {}
            model = _string_value(item.get("model"))
            if model is not None:
                entry["model"] = model
            reasoning_effort = _string_value(item.get("reasoning_effort"))
            if reasoning_effort is not None:
                entry["reasoning_effort"] = reasoning_effort
            if entry:
                entries.append(entry)
        return entries

    def resolve_category(self, category: str) -> dict[str, str | None]:
        """Resolve model/effort routing for one category."""
        category_route = self.routing_for_category(category)
        category_prefer = self.routing_prefer_for_category(category)
        primary_route = category_prefer[0] if category_prefer else category_route

        model = _string_value(primary_route.get("model"))
        reasoning_effort = _string_value(primary_route.get("reasoning_effort"))
        if model is None:
            model = self.routing_default_model()
        if reasoning_effort is None:
            reasoning_effort = self.routing_default_reasoning_effort()
        return {"model": model, "reasoning_effort": reasoning_effort}

    def monitoring_stall_timeout_seconds(self) -> float | None:
        """Return the no-progress stall timeout, if configured."""
        value = self.monitoring.get("stall_timeout_seconds")
        if isinstance(value, bool):
            return None
        if isinstance(value, int | float) and value > 0:
            return float(value)
        return None

    def _routing_default(self) -> dict[str, Any]:
        default = self.routing.get("default", {})
        if not isinstance(default, dict):
            return {}
        return default


def _string_value(value: Any) -> str | None:
    if not isinstance(value, str):
        return None
    value = value.strip()
    return value or None


def _string_list(value: Any) -> list[str]:
    if not isinstance(value, list):
        return []
    strings: list[str] = []
    for item in value:
        string_item = _string_value(item)
        if string_item is not None:
            strings.append(string_item)
    return strings


def _read_mode_file(
    path: pathlib.Path,
) -> tuple[dict[str, Any], list[dict[str, Any]]] | None:
    """Read one layer of the mode as strictly as the native hook; a ValueError is its reason.

    Return the object with every object in it that repeats a key, or None for an absent file.
    """
    repeated: list[dict[str, Any]] = []

    def pairs(items: list[tuple[str, Any]]) -> dict[str, Any]:
        fields = dict(items)
        if len(fields) != len(items):
            repeated.append(fields)
        return fields

    def reject(constant: str) -> None:
        raise ValueError(constant)

    try:
        if not stat.S_ISREG(path.lstat().st_mode):
            raise ValueError("file is not a regular file")
        with path.open("rb") as file:
            raw = file.read(MAX_POLICY_BYTES + 1)
    except (FileNotFoundError, NotADirectoryError):
        return None
    except OSError as exc:
        raise ValueError("cannot read file") from exc
    if len(raw) > MAX_POLICY_BYTES:
        raise ValueError("file exceeds 65536 bytes")
    if not raw.lstrip().startswith(b"{"):
        raise ValueError("first non-space byte must be '{'")
    try:
        return json.loads(raw.decode(), object_pairs_hook=pairs, parse_constant=reject), repeated
    except (ValueError, RecursionError) as exc:
        raise ValueError("invalid JSON object") from exc


def _known_mode(fields: dict[str, Any]) -> PolicyMode | None:
    if "mode" not in fields:
        return None
    if not isinstance(fields["mode"], str) or fields["mode"] not in SUB_AGENT_POLICY_MODES:
        raise ValueError("invalid mode")
    return cast(PolicyMode, fields["mode"])


def _project_mode(repo_root: pathlib.Path) -> PolicyMode | None:
    path = repo_root / PROJECT_POLICY_FILE
    document = _read_mode_file(path)
    if document is None:
        return None
    if path.parent.is_symlink():
        raise ValueError("harness is not a real directory")
    data, repeated = document
    version = data.pop("schema_version", None)
    fields = data.get("delegation", {})
    if any(item is data or item is fields for item in repeated):
        raise ValueError("duplicate key")
    if type(version) is not int or version != 1:
        raise ValueError("schema_version must be integer 1")
    if not all(isinstance(family, dict) for family in data.values()):
        raise ValueError("family values must be objects")
    if fields.keys() - {"mode"}:
        raise ValueError("unknown key")
    return _known_mode(fields)


def _account_mode(path: pathlib.Path) -> PolicyMode | None:
    document = _read_mode_file(path)
    if document is None:
        return None
    data, repeated = document
    if repeated:
        raise ValueError("duplicate key")
    delegation = data.get("delegation", {})
    if not isinstance(delegation, dict):
        raise ValueError("delegation must be an object")
    fields = delegation if "mode" in delegation else data
    return MODE_ALIASES["obey_user"] if fields.get("mode") == "obey_user" else _known_mode(fields)


def _decided_mode(repo_root: pathlib.Path, account: pathlib.Path) -> PolicyMode:
    """The native hook's rule: the project's family, then the account file, then the default.

    An invalid layer blocks nothing: it is named in a warning and the next one decides.
    """
    layers = (
        (PROJECT_POLICY_FILE, _project_mode, repo_root),
        (str(account), _account_mode, account),
    )
    for name, read, source in layers:
        try:
            mode = read(source)
        except ValueError as exc:
            print(f"[mir policy] {name} (delegation): {exc}", file=sys.stderr)
            continue
        if mode is not None:
            return mode
    return DEFAULT_MODE


def _read_json_object(path: pathlib.Path) -> dict[str, Any]:
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError("sub-agent policy must be a JSON object")
    return data


def _declared_mode(data: dict[str, Any]) -> Any:
    """Owner decision 1-A: the central `delegation.mode` decides; a top-level `mode` is legacy."""
    delegation = data.get("delegation")
    if isinstance(delegation, dict) and "mode" in delegation:
        return delegation.get("mode")
    return data.get("mode")


def _resolve_policy(data: dict[str, Any]) -> SubAgentPolicy:
    declared = _declared_mode(data)
    mode = (
        MODE_ALIASES.get(declared, declared) if isinstance(declared, str) else declared
    )
    delegation = _dict_value(data.get("delegation"))
    default_backend = (
        _string_value(delegation.get("default_backend"))
        or _string_value(data.get("default_backend"))
        or "codex"
    )
    per_project = data.get("per_project", delegation.get("per_project", {}))
    routing = _dict_value(data.get("routing"))
    monitoring = _dict_value(data.get("monitoring"))
    if mode not in SUB_AGENT_POLICY_MODES or not isinstance(per_project, dict):
        unresolved = declared if isinstance(declared, str) and declared else None
        if unresolved:
            print(
                f"[mir policy] unresolved mode: {unresolved}; using select",
                file=sys.stderr,
            )
        return SubAgentPolicy(
            mode="select",
            per_project={},
            routing=dict(routing),
            monitoring=dict(monitoring),
            delegation=delegation,
            default_backend=default_backend,
            unresolved_mode=unresolved,
        )
    return SubAgentPolicy(
        mode=cast(PolicyMode, mode),
        per_project=dict(per_project),
        routing=dict(routing),
        monitoring=dict(monitoring),
        delegation=delegation,
        default_backend=default_backend,
    )


def default_global_policy_path() -> pathlib.Path:
    """Resolve the rendered policy location; tests replace this to stay off the host file."""
    return DEFAULT_GLOBAL_POLICY_PATH


def _overlay_policy_path() -> pathlib.Path:
    """Return the env-named overlay, else the rendered policy (Mir Harness ADR-88).

    A variable naming a missing file (such as a retired path of this computer) used to drop
    the overlay silently, so every route resolved to null; fall back and warn instead.
    """
    overlay_env = os.environ.get(POLICY_ENV_VAR)
    if overlay_env:
        named = pathlib.Path(overlay_env).expanduser()
        if named.exists():
            return named
        print(
            f"[mir policy] {POLICY_ENV_VAR} names a missing file: {named}; "
            "falling back to the rendered policy",
            file=sys.stderr,
        )
    return default_global_policy_path()


def model_routing_lock_path(repo_root: pathlib.Path) -> pathlib.Path:
    """Resolve the deployed lock location; a standalone seam for wheel consumers."""
    return repo_root / LOCK_RELPATH


def _dict_value(value: Any) -> dict[str, Any]:
    return dict(value) if isinstance(value, dict) else {}


def _merge_policy(local: dict[str, Any], overlay: dict[str, Any]) -> dict[str, Any]:
    merged = {**local, **overlay}
    for key in ("delegation", "per_project", "monitoring"):
        if key in local or key in overlay:
            merged[key] = {
                **_dict_value(local.get(key)),
                **_dict_value(overlay.get(key)),
            }
    return merged


def _deployed_lock_policy(repo_root: pathlib.Path) -> dict[str, Any] | None:
    """Return the deployed lock's `policy`, or None when the repository has no lock."""
    lock_path = model_routing_lock_path(repo_root)
    if not lock_path.is_file():
        return None
    policy = _read_json_object(lock_path).get("policy")
    if not isinstance(policy, dict):
        raise ValueError("model-routing lock `policy` must be a JSON object")
    return policy


def _account_values(account: pathlib.Path) -> dict[str, Any] | None:
    """The shared values of a valid account file. An invalid one is named, the next one decides."""
    try:
        document = _read_mode_file(account)
        if document is not None and document[1]:
            raise ValueError("duplicate key")
    except ValueError as exc:
        print(f"[mir policy] {account} (routing): {exc}", file=sys.stderr)
        return None
    return None if document is None else document[0]


def _route_data(repo_root: pathlib.Path, account: pathlib.Path) -> dict[str, Any]:
    """Everything but the mode: the account file, else the lock's `policy`, above the local file."""
    shared = _account_values(account)
    if shared is None:
        shared = _deployed_lock_policy(repo_root)
    local_path = repo_root / POLICY_RELPATH
    local = _read_json_object(local_path) if local_path.is_file() else {}
    return local if shared is None else _merge_policy(local, shared)


def load_sub_agent_policy(repo_root: pathlib.Path) -> SubAgentPolicy:
    """Load sub-agent preferences, falling back to default routes.

    The mode comes from the project's own family or the account file. Every other shared value
    comes from the account file, or the file the environment names in its place; the `policy`
    of the deployed lock supplies them only without a valid one.
    """
    account = _overlay_policy_path()
    mode = _decided_mode(repo_root, account)
    try:
        data = _route_data(repo_root, account)
    except (OSError, ValueError) as exc:
        print(
            f"[mir policy] unreadable sub-agent policy ({exc}); using default routes",
            file=sys.stderr,
        )
        data = {}
    delegation = _dict_value(data.get("delegation"))
    if not isinstance(data.get("per_project", delegation.get("per_project", {})), dict):
        print("[mir policy] per_project must be a JSON object; ignored", file=sys.stderr)
        data = {**data, "per_project": {}}
    return _resolve_policy({**data, "delegation": {**delegation, "mode": mode}})
