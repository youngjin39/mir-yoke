"""Read-side coverage of the shared host release approval contract."""

from __future__ import annotations

import hashlib
import json
import os
import signal
from copy import deepcopy
from dataclasses import replace
from pathlib import Path
from typing import Any

import pytest

from mir.core.capabilities import host_approval
from mir.core.capabilities.host_approval import (
    AccountContext,
    Approval,
    Candidate,
    Refusal,
    approval_id,
    load_record,
    record_path,
    validate_bytes,
)

FIXTURES = Path(__file__).parent / "fixtures" / "host-release-approval"
FIXTURE_HASHES = {
    "README.md": "0e045f6f7cd7c15b15d9f311624f5fe4cfc5281ed16c4320d1005eea3c0f31cd",
    "cases.json": "943ad3f9a9e00d520d65e36aa965302d46a257b955c3a733ba26126175360b20",
    "mac-approved.json": "c21e40d82b0913b3f6e2c363b2ac1118dc7322e904f1baad2ea6022959c7bdd7",
    "preview-cases.json": "cf84dad14f1681e6600c7ff66a27b14d0c14589ac533732ff3047a200d728fc6",
    "registry-change.json": "46bf711ff0c9ecafc3501c1686de14c48a43ee0f4db423d9ccfd525e8b603804",
    "stand-in.py": "70868a5af2ef631468a3add0aaea734cd2abd270e800084d85e18b02b26a66cd",
    "windows-approved.json": "9f9da19538d34b038a107fc7b89f9ce3e38c0fa465842248ec44f74b9e8b882a",
    "wire-cases.json": "11cefc74509900516293df732477c87b87fcd3f5411fe37692faec283e753504",
}
CASES = json.loads((FIXTURES / "cases.json").read_bytes())
RECORDS = {record["file"]: record for record in CASES["records"]}
MAC = RECORDS["mac-approved.json"]
WINDOWS = RECORDS["windows-approved.json"]
WINDOWS_IO = next(
    case["setup"] for case in CASES["ledger"] if case["setup"]["kind"] == "synthetic_windows"
)

WRITER_ONLY = {
    "other bytes at record name",
    "restrictive and permissive umask",
    "exact retry and conflicting release",
}  # writer lives in the control plane
UNSAFE_ENTRY_KINDS = {
    "symlink", "hard_link", "mode", "context_owner", "uppercase_input_id",
    "uppercase_filename", "wrong_content_id", "repeated_byte", "fifo",
}
WINDOWS_IO_KINDS = {"synthetic_windows", "windows_invalid_inputs"}
DECOYS = [case for case in CASES["ledger"] if case["setup"]["kind"] == "decoy"]
UNSAFE_ENTRIES = [
    case for case in CASES["ledger"] if case["setup"]["kind"] in UNSAFE_ENTRY_KINDS
]
WINDOWS_ENTRIES = [
    case for case in CASES["ledger"] if case["setup"]["kind"] in WINDOWS_IO_KINDS
]
POSIX_ONLY = pytest.mark.skipif(os.name == "nt", reason="POSIX release approval ledger")


def _bytes(record: dict[str, Any]) -> bytes:
    return (FIXTURES / record["file"]).read_bytes()


def _account(record: dict[str, Any], root: str | Path) -> AccountContext:
    return AccountContext(state_root=str(root), **record["account"])


def _candidate(record: dict[str, Any]) -> Candidate:
    return Candidate(**record["candidate"])


def _assert_refusal(error: Refusal, case: dict[str, Any]) -> None:
    assert (error.reason, error.member) == (case["reason"], case["member"])
    assert str(error) == f"host-approval {case['reason']} {case['member']}"


def _replace_bytes(case: dict[str, Any]) -> bytes:
    if "repeat" in case:
        return b"x" * case["repeat"]
    data = _bytes(case)
    if "replace" in case:
        old, new = (part.encode("utf-8") for part in case["replace"])
        assert data.count(old) == 1
        data = data.replace(old, new, 1)
    return data


@pytest.mark.parametrize("record", CASES["records"], ids=lambda record: record["file"])
def test_canonical_record_matches_candidate(record: dict[str, Any], tmp_path: Path) -> None:
    root = tmp_path
    if record is WINDOWS:
        root = WINDOWS_IO["state_root_windows" if os.name == "nt" else "state_root_unix"]
    account = _account(record, root)
    data = _bytes(record)
    record_id = record["id"]
    assert approval_id(data) == record_id
    approval = validate_bytes(data, record_id, account, _candidate(record))
    assert approval == Approval(**json.loads(data))
    assert record_path(account, record_id) == (
        Path(root) / "release-approvals" / account.host_id / f"{record_id}.json"
    )


@pytest.mark.parametrize("case", CASES["bad_bytes"], ids=lambda case: case["name"])
def test_rejects_bad_bytes_and_ids(case: dict[str, Any], tmp_path: Path) -> None:
    record = RECORDS[case["file"]]
    account = _account(record, tmp_path)
    candidate = _candidate(record)
    if "candidate_provider" in case:
        candidate = replace(candidate, provider=case["candidate_provider"])
    data = _replace_bytes(case)
    record_id = case.get("id", hashlib.sha256(data).hexdigest())
    with pytest.raises(Refusal) as error:
        validate_bytes(data, record_id, account, candidate)
    _assert_refusal(error.value, case)


def _mutate(record: dict[str, Any], case: dict[str, Any]) -> None:
    *parents, member = case["path"].split(".")
    target = record
    for part in parents:
        target = target[int(part) if isinstance(target, list) else part]
    target[int(member) if isinstance(target, list) else member] = case["value"]


@pytest.mark.parametrize("case", CASES["candidate_mutations"], ids=lambda case: (
    case.get("name", f"{case['path']} {case['reason']} {case['member']}")
))
def test_rejects_wrong_candidate_members(case: dict[str, Any], tmp_path: Path) -> None:
    record = deepcopy(MAC)
    _mutate(record, case)
    if "also" in case:
        _mutate(record, case["also"])
    with pytest.raises(Refusal) as error:
        validate_bytes(_bytes(record), record["id"], _account(record, tmp_path), _candidate(record))
    _assert_refusal(error.value, case)


@pytest.mark.parametrize(
    ("path", "value", "member"),
    [
        pytest.param("assets", {}, "assets", id="asset collection type"),
        pytest.param("assets.0", 1, "assets", id="asset row type"),
        pytest.param("assets.0.name", 1, "assets", id="asset name type"),
        pytest.param("assets.0.name", None, "assets", id="absent asset name"),
        pytest.param("assets.0.asset_name", 1, "assets.project-hooks.asset_name", id="asset text"),
        pytest.param("assets.0.size", 123.0, "assets.project-hooks.size", id="float size"),
        pytest.param("assets.0.size", True, "assets.project-hooks.size", id="boolean size"),
        pytest.param("assets.0.size", -1, "assets.project-hooks.size", id="negative size"),
        pytest.param("assets.0.size", 1 << 64, "assets.project-hooks.size", id="oversized size"),
        pytest.param("assets.0.size", None, "assets.project-hooks.size", id="absent size"),
        pytest.param("export_commit", None, "export_commit", id="absent export commit"),
        pytest.param("plugin_trees", [], "plugin_trees", id="tree collection type"),
        pytest.param("plugin_trees", {1: "fixture"}, "plugin_trees", id="tree name type"),
        pytest.param(
            "plugin_trees.project-hooks", 1, "plugin_trees.project-hooks", id="digest type",
        ),
        pytest.param("provider", 1, "provider", id="provider type"),
        pytest.param("registration_union", "fixture", "registration_union", id="union type"),
        pytest.param("registration_union", [False], "registration_union", id="union entry type"),
        pytest.param("release_kind", False, "release_kind", id="release kind type"),
        pytest.param("release_tag", 1, "release_tag", id="tag type"),
        pytest.param("source_commit", False, "source_commit", id="source commit type"),
    ],
)
def test_rejects_malformed_candidate_members(
    path: str, value: Any, member: str, tmp_path: Path
) -> None:
    candidate = _candidate(deepcopy(MAC))
    if value is None:
        if path.startswith("assets."):
            del candidate.assets[0][path.rsplit(".", 1)[1]]
        else:
            object.__delattr__(candidate, path)
    else:
        record = deepcopy(MAC)
        _mutate(record, {"path": f"candidate.{path}", "value": value})
        candidate = _candidate(record)
    data = _bytes(MAC)
    if value is True:
        record = json.loads(data)
        record["assets"][0]["size"] = 1
        data = _canonical_fixture_bytes(record)
    with pytest.raises(Refusal) as error:
        validate_bytes(data, approval_id(data), _account(MAC, tmp_path), candidate)
    _assert_refusal(error.value, {"reason": "invalid", "member": member})


def test_malformed_candidate_member_respects_comparison_order(tmp_path: Path) -> None:
    candidate = _candidate(deepcopy(MAC))
    candidate.assets[0]["sha256"] = "a" * 64
    del candidate.assets[0]["size"]
    candidate = replace(candidate, export_commit=None)
    with pytest.raises(Refusal) as error:
        validate_bytes(_bytes(MAC), MAC["id"], _account(MAC, tmp_path), candidate)
    _assert_refusal(error.value, {"reason": "mismatch", "member": "assets.project-hooks.sha256"})


def test_reports_first_complete_member_name(tmp_path: Path) -> None:
    case = CASES["nested_precedence"]
    data = _replace_bytes(case)
    candidate = replace(_candidate(MAC), assets=case["candidate_assets"])
    with pytest.raises(Refusal) as error:
        validate_bytes(data, hashlib.sha256(data).hexdigest(), _account(MAC, tmp_path), candidate)
    _assert_refusal(error.value, case)


def test_reports_smallest_member_among_many(tmp_path: Path) -> None:
    # Many differing names make an unordered report fail on almost every run.
    candidate = _candidate(MAC)
    extra = {f"aa-extra-{index:02d}": "e" * 64 for index in range(24)}
    candidate = replace(candidate, plugin_trees={**candidate.plugin_trees, **extra})
    with pytest.raises(Refusal) as error:
        validate_bytes(_bytes(MAC), MAC["id"], _account(MAC, tmp_path), candidate)
    _assert_refusal(error.value, {"reason": "mismatch", "member": "plugin_trees.aa-extra-00"})


@pytest.mark.parametrize("case", CASES["state_roots"], ids=lambda case: case["name"])
def test_rejects_noncanonical_state_roots(case: dict[str, Any]) -> None:
    account = _account(MAC, case["windows" if os.name == "nt" else "unix"])
    record_id = MAC["id"]
    candidate = _candidate(MAC)
    with pytest.raises(Refusal) as error:
        record_path(account, record_id)
    _assert_refusal(error.value, case)
    with pytest.raises(Refusal) as error:
        validate_bytes(_bytes(MAC), record_id, account, candidate)
    _assert_refusal(error.value, case)
    if os.name == "posix":
        with pytest.raises(Refusal) as error:
            load_record(account, record_id, candidate)
        _assert_refusal(error.value, case)


@POSIX_ONLY
def test_rejects_unencodable_state_root(tmp_path: Path) -> None:
    account = _account(MAC, str(tmp_path / "\ud800"))
    record_id = MAC["id"]
    candidate = _candidate(MAC)
    for action in (
        lambda: record_path(account, record_id),
        lambda: validate_bytes(_bytes(MAC), record_id, account, candidate),
        lambda: load_record(account, record_id, candidate),
    ):
        with pytest.raises(Refusal, match=r"^host-approval invalid state_root$"):
            action()


def _canonical_fixture_bytes(value: dict[str, Any]) -> bytes:
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode("ascii")


def _ledger(tmp_path: Path) -> tuple[AccountContext, bytes, str, Path]:
    root = tmp_path.resolve() / "state"
    _private_dir(root)
    account = replace(_account(MAC, root), account_id=f"uid:{root.stat().st_uid}")
    value = json.loads(_bytes(MAC))
    value["account_id"] = account.account_id
    data = _canonical_fixture_bytes(value)
    record_id = hashlib.sha256(data).hexdigest()
    path = root / "release-approvals" / account.host_id / f"{record_id}.json"
    return account, data, record_id, path


def _private_dir(path: Path) -> None:
    path.mkdir()
    path.chmod(0o700)


def _ledger_parents(path: Path) -> None:
    _private_dir(path.parent.parent)
    _private_dir(path.parent)


def _put(path: Path, data: bytes) -> None:
    path.write_bytes(data)
    path.chmod(0o600)


@POSIX_ONLY
@pytest.mark.parametrize(
    "capability", ["O_NOFOLLOW", "O_DIRECTORY", "O_NONBLOCK", "supports_dir_fd", "supports_fd"]
)
def test_missing_os_capability_refuses_before_open(
    capability: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    account, _, record_id, _ = _ledger(tmp_path)

    def unexpected_open(*args: Any, **kwargs: Any) -> int:
        pytest.fail("opened a descriptor without the required OS capability")

    with monkeypatch.context() as patch:
        patch.setattr(os, "open", unexpected_open)
        patch.setattr(os, "supports_dir_fd", {unexpected_open})
        if capability.startswith("O_"):
            patch.delattr(os, capability, raising=False)
        else:
            patch.setattr(os, capability, set())
        with pytest.raises(Refusal, match=r"^host-approval invalid record$"):
            load_record(account, record_id, _candidate(MAC))


@POSIX_ONLY
@pytest.mark.parametrize("fault", ["scan", "handoff"])
def test_closes_ledger_descriptors_on_error(
    fault: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    account, data, record_id, path = _ledger(tmp_path)
    _ledger_parents(path)
    _put(path, data)
    real_open, real_close = os.open, os.close
    live = set()

    def tracked_open(*args: Any, **kwargs: Any) -> int:
        descriptor = real_open(*args, **kwargs)
        live.add(descriptor)
        return descriptor

    def tracked_close(descriptor: int) -> None:
        live.remove(descriptor)
        real_close(descriptor)
        if fault == "handoff" and live:
            raise OSError("synthetic close error")

    def broken_scan(*args: Any, **kwargs: Any) -> None:
        raise MemoryError("synthetic directory scan error")

    try:
        with monkeypatch.context() as patch:
            patch.setattr(os, "open", tracked_open)
            patch.setattr(os, "supports_dir_fd", {tracked_open})
            patch.setattr(os, "close", tracked_close)
            if fault == "scan":
                patch.setattr(os, "scandir", broken_scan)
                patch.setattr(os, "supports_fd", {broken_scan})
                patch.setattr(os, "listdir", broken_scan)
            with pytest.raises(Refusal, match=r"^host-approval invalid record$"):
                load_record(account, record_id, _candidate(MAC))
        assert not live
    finally:
        for descriptor in live:
            real_close(descriptor)


@POSIX_ONLY
@pytest.mark.parametrize("case", DECOYS, ids=lambda case: case["name"])
def test_loads_only_from_account_ledger(
    case: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    account, data, record_id, path = _ledger(tmp_path)
    setup = case["setup"]
    decoy_root = tmp_path / setup["root"]
    _private_dir(decoy_root)
    monkeypatch.chdir(decoy_root)
    decoy = decoy_root / path.name
    if setup["full_suffix"]:
        decoy = decoy_root / path.relative_to(account.state_root)
        _ledger_parents(decoy)
    _put(decoy, data)

    with pytest.raises(Refusal) as error:
        load_record(account, record_id, _candidate(MAC))
    _assert_refusal(error.value, case)

    _ledger_parents(path)
    _put(path, data)
    assert load_record(account, record_id, _candidate(MAC)) == Approval(**json.loads(data))


@pytest.mark.parametrize(
    "case",
    [pytest.param(case, marks=POSIX_ONLY) for case in UNSAFE_ENTRIES] + WINDOWS_ENTRIES,
    ids=lambda case: case["name"],
)
def test_rejects_unsafe_ledger_entries(
    case: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    setup = case["setup"]
    kind = setup["kind"]
    if kind in WINDOWS_IO_KINDS:
        _check_windows_io(case, tmp_path, monkeypatch)
        return
    account, data, record_id, path = _ledger(tmp_path)
    _ledger_parents(path)
    entry = {"state": Path(account.state_root), "host": path.parent, "record": path}[
        setup.get("entry", "record")
    ]
    sibling = tmp_path / "other"
    if kind == "symlink":
        if entry == path:
            _put(sibling, data)
        else:
            _put(path, data)
            entry.rename(sibling)
        entry.symlink_to(sibling)
    elif kind == "hard_link":
        _put(sibling, data)
        os.link(sibling, entry)
    elif kind == "mode":
        _put(path, data)
        entry.chmod(setup["mode"])
    elif kind == "context_owner":
        _put(path, data)
        assert account.account_id != setup["different_uid"]
        account = replace(account, account_id=setup["different_uid"])
    elif kind == "uppercase_input_id":
        assert setup["id"] == MAC["id"].upper()
        _put(path, data)
        record_id = record_id.upper()
    elif kind == "uppercase_filename":
        assert setup["filename"] == f"{MAC['id']}.json".upper()
        _put(path.with_name(path.name.upper()), data)
    elif kind == "wrong_content_id":
        record_id = setup["id"]
        _put(path.with_name(f"{record_id}.json"), data)
    elif kind == "repeated_byte":
        _put(path, setup["byte"].encode("ascii") * setup["size"])

        def unexpected_read(*args: Any) -> bytes:
            pytest.fail("read from an oversize record")

        monkeypatch.setattr(os, "read", unexpected_read)
    elif kind == "fifo":
        os.mkfifo(entry, setup["mode"])
        entry.chmod(setup["mode"])
    else:
        pytest.fail(f"Unhandled ledger setup: {kind}")

    if kind == "fifo":
        def timeout(_signum: int, _frame: Any) -> None:
            pytest.fail("opening the FIFO blocked")

        previous = signal.signal(signal.SIGALRM, timeout)
    try:
        if kind == "fifo":
            signal.setitimer(signal.ITIMER_REAL, 2)
        with pytest.raises(Refusal) as error:
            load_record(account, record_id, _candidate(MAC))
    finally:
        if kind == "fifo":
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous)
    _assert_refusal(error.value, case)


def _check_windows_io(
    case: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    setup = case["setup"]
    if setup["kind"] == "synthetic_windows":
        record = RECORDS[setup["file"]]
        root = setup["state_root_windows" if os.name == "nt" else "state_root_unix"]
        account = _account(record, root)
        record_id = record["id"]
    else:
        record = WINDOWS
        account = replace(
            _account(record, setup["state_root"]), host_id=setup["host_id"]
        )
        record_id = setup["id"]
        if os.name != "nt":
            monkeypatch.setattr(host_approval, "_WINDOWS", True)
        # The schema input belongs to the writer. The bytes validator still checks its path first.
        value = json.loads(_bytes(record))
        value["schema_version"] = setup["schema_version"]
        with pytest.raises(Refusal, match=r"^host-approval invalid state_root$"):
            validate_bytes(_canonical_fixture_bytes(value), record_id, account, _candidate(record))
        data = _canonical_fixture_bytes(value)
        with pytest.raises(Refusal, match=r"^host-approval invalid schema_version$"):
            validate_bytes(
                data, hashlib.sha256(data).hexdigest(), _account(record, tmp_path),
                _candidate(record),
            )
    with pytest.raises(Refusal) as error:
        load_record(account, record_id, _candidate(record))
    _assert_refusal(error.value, case)


def test_fixture_set_is_pinned() -> None:
    assert {
        path.name: hashlib.sha256(path.read_bytes()).hexdigest()
        for path in FIXTURES.iterdir()
    } == FIXTURE_HASHES


def test_every_case_is_consumed() -> None:
    assert set(CASES) == {
        "records", "bad_bytes", "candidate_mutations", "nested_precedence", "state_roots", "ledger",
    }
    assert len(RECORDS) == len(CASES["records"])
    available = [case["name"] for case in CASES["ledger"]]
    exercised = [case["name"] for case in DECOYS + UNSAFE_ENTRIES + WINDOWS_ENTRIES]
    assert sorted(available) == sorted([*exercised, *WRITER_ONLY])
    assert len(available) == len(set(available))
