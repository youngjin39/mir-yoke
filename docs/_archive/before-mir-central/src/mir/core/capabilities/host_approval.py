"""Validate host release approvals and read them from the account ledger."""

from __future__ import annotations

import hashlib
import json
import os
import re
import stat
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Literal, TypedDict

_MAX_BYTES = 65_536
_MAX_JSON_DEPTH = 127
_MAX_U32 = (1 << 32) - 1
_MAX_U64 = (1 << 64) - 1
_MAX_SAFE_INTEGER = (1 << 53) - 1
_MAX_UNSIGNED = (1 << 64) - 1
_LEDGER = "release-approvals"
_WINDOWS = os.name == "nt"

_HOST_ID = re.compile(r"(mac|win)-[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")
_LOGICAL_NAME = re.compile(r"[a-z0-9][a-z0-9-]*")
_PROVIDER = re.compile(r"https://github\.com/[a-z0-9][a-z0-9._-]*/[a-z0-9][a-z0-9._-]*\.git")
_DECISION_REF = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:/#-]{0,191}")
_RELEASE_TAG = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}")
_TIMESTAMP = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z")
_PATH_COMPONENT = re.compile(r"[a-z0-9][a-z0-9._-]*")
_DEVICE = re.compile(r"con|prn|aux|nul|(?:com|lpt)[1-9]")


@dataclass(frozen=True)
class AccountContext:
    """Caller-supplied OS facts with the root's original spelling."""

    state_root: str
    host_id: str
    account_id: str
    target: str


class _Asset(TypedDict):
    asset_name: str
    build_commit: str
    install_path: str
    name: str
    native_tag: str
    plugin: str
    sha256: str
    size: int


@dataclass(frozen=True)
class Candidate:
    """Release facts computed independently of the approval record."""

    assets: Sequence[_Asset]
    export_commit: str
    plugin_trees: Mapping[str, str]
    provider: str
    registration_union: Sequence[str]
    release_kind: str
    release_tag: str
    source_commit: str


@dataclass(frozen=True)
class Approval:
    account_id: str
    approved_at: str
    assets: list[_Asset]
    export_commit: str
    host_id: str
    owner_decision_ref: str
    plugin_trees: dict[str, str]
    provider: str
    registration_union: list[str]
    release_kind: str
    release_tag: str
    schema_version: int
    source_commit: str
    target: str


type _Reason = Literal["missing", "invalid", "mismatch"]


class Refusal(Exception):
    def __init__(self, reason: _Reason, member: str) -> None:
        self.reason = reason
        self.member = member
        super().__init__(f"host-approval {reason} {member}")


def _require(condition: object, member: str) -> None:
    if not condition:
        raise Refusal("invalid", member)


def _hex(value: str, length: int) -> bool:
    return len(value) == length and re.fullmatch(r"[0-9a-f]+", value) is not None


def _decimal_u32(value: str) -> bool:
    return re.fullmatch(r"0|[1-9][0-9]{0,9}", value) is not None and int(value) <= _MAX_U32


def _uid(account_id: str) -> int | None:
    value = account_id.removeprefix("uid:")
    if account_id.startswith("uid:") and _decimal_u32(value):
        return int(value)
    return None


def _valid_sid(account_id: str) -> bool:
    if not account_id.startswith("sid:S-1-"):
        return False
    authority, *subauthorities = account_id.removeprefix("sid:S-1-").split("-")
    if authority.startswith("0x"):
        digits = authority[2:]
        authority_ok = _hex(digits, 12) and int(digits, 16) > _MAX_U32
    else:
        authority_ok = _decimal_u32(authority)
    return authority_ok and 1 <= len(subauthorities) <= 15 and all(
        _decimal_u32(part) for part in subauthorities
    )


def _valid_timestamp(value: str) -> bool:
    if _TIMESTAMP.fullmatch(value) is None:
        return False
    try:
        datetime.fromisoformat(value)
    except ValueError:
        return False
    return True


def _valid_placement(path: str, windows: bool) -> bool:
    return path.endswith(".exe") == windows and all(
        _PATH_COMPONENT.fullmatch(part)
        and not part.endswith(".")
        and not _DEVICE.fullmatch(part.split(".", 1)[0])
        for part in path.split("/")
    )


def _validate_schema(record: Approval) -> None:
    _require(record.schema_version == 1, "schema_version")
    _require(_HOST_ID.fullmatch(record.host_id), "host_id")
    windows = record.host_id.startswith("win-")
    _require(
        _valid_sid(record.account_id) if windows else _uid(record.account_id) is not None,
        "account_id",
    )
    targets = (
        ("x86_64-pc-windows-msvc",) if windows else ("aarch64-apple-darwin", "x86_64-apple-darwin")
    )
    _require(record.target in targets, "target")
    _require(_valid_timestamp(record.approved_at), "approved_at")
    _require(_DECISION_REF.fullmatch(record.owner_decision_ref), "owner_decision_ref")
    _require(_PROVIDER.fullmatch(record.provider), "provider")
    _require(_hex(record.export_commit, 40), "export_commit")
    _require(_hex(record.source_commit, 40), "source_commit")

    tag = record.release_tag
    _require(record.release_kind in ("stable", "native-prerelease"), "release_kind")
    if record.release_kind == "stable":
        _require(not tag.startswith("native-"), "release_tag")
    else:
        _require(tag == f"native-{record.source_commit[:12]}", "release_tag")
    _require(
        _RELEASE_TAG.fullmatch(tag) and ".." not in tag and not tag.endswith((".", ".lock")),
        "release_tag",
    )
    _require(record.plugin_trees, "plugin_trees")
    for name, digest in record.plugin_trees.items():
        _require(_hex(digest, 64), f"plugin_trees.{name}")
    union = record.registration_union
    _require(
        union
        and union == sorted(set(union))
        and all(name in record.plugin_trees for name in union),
        "registration_union",
    )

    names = [row["name"] for row in record.assets]
    _require(names and names == sorted(set(names)), "assets")
    placements: dict[str, set[str]] = {}
    suffix = ".exe" if windows else ""
    for row in record.assets:
        name = row["name"]
        plugin = row["plugin"]
        path = row["install_path"]
        prefix = f"assets.{name}"
        _require(plugin in record.plugin_trees, f"{prefix}.plugin")
        _require(row["asset_name"] == f"{name}-{record.target}{suffix}", f"{prefix}.asset_name")
        _require(_hex(row["build_commit"], 40), f"{prefix}.build_commit")
        _require(row["native_tag"] == f"native-{row['build_commit'][:12]}", f"{prefix}.native_tag")
        _require(_hex(row["sha256"], 64), f"{prefix}.sha256")
        _require(1 <= row["size"] <= _MAX_SAFE_INTEGER, f"{prefix}.size")
        _require(_valid_placement(path, windows), f"{prefix}.install_path")
        used = placements.setdefault(plugin, set())
        _require(
            all(
                path != other
                and not path.startswith(f"{other}/")
                and not other.startswith(f"{path}/")
                for other in used
            ),
            f"{prefix}.install_path",
        )
        used.add(path)

    hooks = next((row for row in record.assets if row["name"] == "project-hooks"), None)
    if hooks is None:
        raise Refusal("invalid", "assets.project-hooks")
    _require(record.source_commit == hooks["build_commit"], "source_commit")


_RECORD_FIELDS = {
    "account_id": str,
    "approved_at": str,
    "assets": list,
    "export_commit": str,
    "host_id": str,
    "owner_decision_ref": str,
    "plugin_trees": dict,
    "provider": str,
    "registration_union": list,
    "release_kind": str,
    "release_tag": str,
    "schema_version": int,
    "source_commit": str,
    "target": str,
}
_ASSET_FIELDS = {
    "asset_name": str,
    "build_commit": str,
    "install_path": str,
    "name": str,
    "native_tag": str,
    "plugin": str,
    "sha256": str,
    "size": int,
}


def _reject_noninteger(_value: str) -> int:
    raise ValueError("Expected an integer")


def _json_integer(value: str) -> int:
    number = int(value)
    if not -(1 << 63) <= number <= _MAX_U64:
        raise ValueError("JSON integer out of range")
    return number


def _no_nested_members(value: object) -> None:
    if isinstance(value, dict):
        _require(not value, "record")
    elif isinstance(value, list):
        for item in value:
            _no_nested_members(item)


def _known_members(
    value: object, fields: Mapping[str, type], containers: tuple[str, ...] = ()
) -> None:
    if not isinstance(value, dict):
        _no_nested_members(value)
        return
    _require(value.keys() <= fields.keys(), "record")
    for name, item in value.items():
        if name not in containers:
            _no_nested_members(item)


def _typed_members(value: dict[str, object], fields: Mapping[str, type], prefix: str = "") -> None:
    for name, expected in fields.items():
        item = value.get(name)
        matches = type(item) is expected
        if name == "registration_union" and isinstance(item, list):
            matches = all(isinstance(entry, str) for entry in item)
        if expected is int and type(item) is int:
            matches = item >= 0
        _require(matches, f"{prefix}{name}")


def _check_json_framing(data: bytes) -> None:
    _require(data.isascii() and b"\\" not in data, "record")
    depth = 0
    quoted = False
    for byte in data:
        if byte == ord('"'):
            quoted = not quoted
        elif not quoted:
            if byte in b"[{":
                depth += 1
                _require(depth <= _MAX_JSON_DEPTH, "record")
            elif byte in b"]}":
                depth -= 1
                _require(depth >= 0, "record")


def _decode_schema(data: bytes) -> Approval:
    _check_json_framing(data)
    try:
        value = json.loads(
            data, parse_int=_json_integer, parse_float=_reject_noninteger,
            parse_constant=_reject_noninteger,
        )
        # Re-encoding the parsed value detects duplicate keys and alternate byte spellings.
        canonical = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
        canonical += "\n"
        _require(data == canonical.encode("ascii") and isinstance(value, dict), "record")
        _known_members(value, _RECORD_FIELDS, ("assets", "plugin_trees"))
        assets = value.get("assets")
        trees = value.get("plugin_trees")
        if isinstance(assets, list):
            for row in assets:
                _known_members(row, _ASSET_FIELDS)
        else:
            _no_nested_members(assets)
        if isinstance(trees, dict):
            for name, digest in trees.items():
                _require(_LOGICAL_NAME.fullmatch(name), "record")
                _no_nested_members(digest)
        else:
            _no_nested_members(trees)
    except (ValueError, RecursionError):
        raise Refusal("invalid", "record") from None

    _typed_members(value, _RECORD_FIELDS)
    for name, digest in trees.items():
        _require(isinstance(digest, str), f"plugin_trees.{name}")
    for row in assets:
        name = row.get("name") if isinstance(row, dict) else None
        _require(isinstance(name, str) and _LOGICAL_NAME.fullmatch(name), "assets")
        _typed_members(row, _ASSET_FIELDS, f"assets.{name}.")
    approval = Approval(**value)
    _validate_schema(approval)
    return approval


def _compare(observed: object, expected: object, member: str) -> None:
    if not expected:
        raise Refusal("missing", member)
    if observed != expected:
        raise Refusal("mismatch", member)


def _compare_text(observed: str, expected: object, member: str) -> None:
    _require(isinstance(expected, str), member)
    _compare(observed, expected, member)


def _compare_named[T](
    observed: Mapping[str, T],
    expected: Mapping[str, T],
    prefix: str,
    compare_value: Callable[[T, T, str], None],
) -> None:
    differences: list[Refusal] = []
    for name in observed.keys() | expected.keys():
        member = f"{prefix}.{name}"
        if name not in observed:
            differences.append(Refusal("mismatch", member))
        elif name not in expected:
            differences.append(Refusal("missing", member))
        else:
            try:
                compare_value(observed[name], expected[name], member)
            except Refusal as error:
                differences.append(error)
    if differences:
        # Valid names are ASCII, so string order is byte order.
        raise min(differences, key=lambda error: error.member)


def _compare_asset(
    observed: Mapping[str, object], expected: Mapping[str, object], prefix: str
) -> None:
    for field, expected_type in _ASSET_FIELDS.items():
        if field != "name":
            member = f"{prefix}.{field}"
            value = expected.get(field)
            _require(type(value) is expected_type, member)
            if type(value) is int:
                # The other reader holds this member as an unsigned 64-bit integer.
                _require(0 <= value <= _MAX_UNSIGNED, member)
            _compare(observed[field], value, member)


def _compare_tuple(record: Approval, account: AccountContext, candidate: Candidate) -> None:
    _compare(record.account_id, account.account_id, "account_id")
    observed = {row["name"]: row for row in record.assets}
    assets = getattr(candidate, "assets", None)
    _require(
        isinstance(assets, Sequence) and not isinstance(assets, (str, bytes, bytearray)),
        "assets",
    )
    expected: dict[str, Mapping[str, object]] = {}
    for row in assets:
        _require(isinstance(row, Mapping), "assets")
        name = row.get("name")
        _require(isinstance(name, str) and _LOGICAL_NAME.fullmatch(name), "assets")
        _require(name not in expected, "assets")
        expected[name] = row
    _compare_named(observed, expected, "assets", _compare_asset)
    _compare_text(record.export_commit, getattr(candidate, "export_commit", None), "export_commit")
    _compare(record.host_id, account.host_id, "host_id")
    trees = getattr(candidate, "plugin_trees", None)
    _require(isinstance(trees, Mapping), "plugin_trees")
    _require(
        all(isinstance(name, str) and _LOGICAL_NAME.fullmatch(name) for name in trees),
        "plugin_trees",
    )
    _compare_named(record.plugin_trees, trees, "plugin_trees", _compare_text)
    provider = getattr(candidate, "provider", None)
    _require(isinstance(provider, str), "provider")
    if provider:
        _require(_PROVIDER.fullmatch(provider), "provider")
    _compare(record.provider, provider, "provider")
    union = getattr(candidate, "registration_union", None)
    _require(
        isinstance(union, Sequence) and not isinstance(union, (str, bytes, bytearray))
        and all(isinstance(name, str) for name in union),
        "registration_union",
    )
    _compare(record.registration_union, list(union), "registration_union")
    _compare_text(record.release_kind, getattr(candidate, "release_kind", None), "release_kind")
    _compare_text(record.release_tag, getattr(candidate, "release_tag", None), "release_tag")
    _compare_text(record.source_commit, getattr(candidate, "source_commit", None), "source_commit")
    _compare(record.target, account.target, "target")


def approval_id(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def record_path(account: AccountContext, approval_id: str) -> Path:
    """Derive the fixed ledger path without filesystem access."""
    spelling = account.state_root
    _require(
        isinstance(spelling, str) and "\x00" not in spelling
        and os.path.normpath(spelling) == spelling,
        "state_root",
    )
    try:
        os.fsencode(spelling)
    except UnicodeEncodeError:
        raise Refusal("invalid", "state_root") from None
    root = Path(spelling)
    _require(root.is_absolute() and root != root.parent and root.anchor != "//", "state_root")
    _require(_HOST_ID.fullmatch(account.host_id), "host_id")
    _require(_hex(approval_id, 64), "approval_id")
    return root / _LEDGER / account.host_id / f"{approval_id}.json"


def validate_bytes(
    data: bytes, approval_id: str, account: AccountContext, candidate: Candidate
) -> Approval:
    record_path(account, approval_id)
    return _validate_content(data, approval_id, account, candidate)


def _validate_content(
    data: bytes, record_id: str, account: AccountContext, candidate: Candidate
) -> Approval:
    _require(len(data) <= _MAX_BYTES, "record")
    _require(approval_id(data) == record_id, "approval_id")
    record = _decode_schema(data)
    _compare_tuple(record, account, candidate)
    return record


def _check_entry_name(parent: int, name: str, *, opened: bool) -> None:
    folded = os.fsencode(name).lower()
    alias = False
    with os.scandir(parent) as entries:
        for entry in entries:
            if entry.name == name:
                return
            if not opened and os.fsencode(entry.name).lower() == folded:
                alias = True
    if opened or alias:
        raise Refusal("invalid", "record")
    raise Refusal("missing", "record")


def _open_entry(parent: int, name: str, flags: int) -> int:
    try:
        descriptor = os.open(name, flags, dir_fd=parent)
    except FileNotFoundError:
        _check_entry_name(parent, name, opened=False)
        raise
    checked = False
    try:
        _check_entry_name(parent, name, opened=True)
        checked = True
        return descriptor
    finally:
        if not checked:
            os.close(descriptor)


def _private_metadata(descriptor: int, owner: int, mode: int) -> os.stat_result:
    metadata = os.fstat(descriptor)
    # Extended ACLs are outside the same-user trust boundary and are not inspected.
    _require(metadata.st_uid == owner and stat.S_IMODE(metadata.st_mode) == mode, "record")
    return metadata


def _checked_file(descriptor: int, owner: int) -> os.stat_result:
    metadata = _private_metadata(descriptor, owner, 0o600)
    _require(stat.S_ISREG(metadata.st_mode) and metadata.st_nlink == 1, "record")
    return metadata


def _read_file(descriptor: int, owner: int) -> bytes:
    before = _checked_file(descriptor, owner)
    _require(before.st_size <= _MAX_BYTES, "record")
    data = bytearray()
    while len(data) < _MAX_BYTES:
        chunk = os.read(descriptor, _MAX_BYTES - len(data))
        if not chunk:
            break
        data.extend(chunk)
    after = _checked_file(descriptor, owner)
    _require(before.st_size == len(data) == after.st_size, "record")
    return bytes(data)


def _read_ledger(root: Path, path: Path, owner: int) -> bytes:
    directory_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    parent = os.open(root.anchor, directory_flags)
    try:
        # Ancestors are caller-owned context. Resolve each one without following links.
        for name in root.parts[1:-1]:
            previous = parent
            parent = os.open(name, directory_flags, dir_fd=previous)
            os.close(previous)
        for name in (root.name, _LEDGER, path.parent.name):
            previous = parent
            parent = _open_entry(previous, name, directory_flags)
            os.close(previous)
            _private_metadata(parent, owner, 0o700)

        reader_flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
        descriptor = _open_entry(parent, path.name, reader_flags)
        try:
            return _read_file(descriptor, owner)
        finally:
            os.close(descriptor)
    finally:
        os.close(parent)


def load_record(account: AccountContext, approval_id: str, candidate: Candidate) -> Approval:
    if _WINDOWS:
        raise Refusal("invalid", "record")
    path = record_path(account, approval_id)
    _require(account.host_id.startswith("mac-"), "record")
    owner = _uid(account.account_id)
    if owner is None:
        raise Refusal("invalid", "account_id")
    _require(
        all(hasattr(os, flag) for flag in ("O_NOFOLLOW", "O_DIRECTORY", "O_NONBLOCK"))
        and os.open in getattr(os, "supports_dir_fd", ())
        and getattr(os, "scandir", None) in getattr(os, "supports_fd", ()),
        "record",
    )
    try:
        data = _read_ledger(Path(account.state_root), path, owner)
    except FileNotFoundError:
        raise Refusal("missing", "record") from None
    except (OSError, MemoryError):
        raise Refusal("invalid", "record") from None
    return _validate_content(data, approval_id, account, candidate)
