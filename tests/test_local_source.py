"""ADR-80 rule 2: a machine reads its own copy of the source, under the published address."""

import hashlib
import json
import os
import subprocess
from pathlib import Path

import pytest
from support_capability import DATA, api, manifest

from mir.core.capabilities.manager import CapabilityError, GitClient

CASES = json.loads(
    (Path(__file__).parent / "fixtures/local_source_cases.json").read_text(encoding="utf-8")
)["cases"]
# Nothing listens there: a read that leaves the machine fails at once.
URL = "https://127.0.0.1:1/example/source.git"
RELEASES = "https://127.0.0.1:1/example/source/releases/download/"


def git(folder: Path, *args: str) -> str:
    return subprocess.run(
        ["git", "-c", "user.name=t", "-c", "user.email=t@example.com", *args],
        cwd=folder, check=True, capture_output=True, text=True,
    ).stdout.strip()


@pytest.fixture
def record(tmp_path, monkeypatch):
    path = tmp_path / "local-source.json"
    monkeypatch.setenv("MIR_LOCAL_SOURCE", str(path))

    def write(copies):
        path.write_text(json.dumps({"schema_version": 1, "copies": copies}), encoding="utf-8")
        return path

    write.path = path
    return write


@pytest.fixture
def repository(tmp_path):
    """A repository whose newest commit was never published."""
    root = tmp_path / "own copy"
    root.mkdir()
    git(root, "init", "--quiet", "--initial-branch=main")
    for text in ("published", "local"):
        (root / "config").mkdir(exist_ok=True)
        (root / "config/a.json").write_text(text, encoding="utf-8")
        git(root, "add", ".")
        git(root, "commit", "--quiet", "-m", text)
    return root


@pytest.mark.skipif(os.name == "nt", reason="the paths of the cases are POSIX paths")
@pytest.mark.parametrize("case", CASES, ids=lambda case: case["name"])
def test_address_and_local_copy(case, record):
    if case["record"] is not None:
        record.path.write_text(case["record"], encoding="utf-8")
    if case.get("error"):
        with pytest.raises(ValueError, match="local source record"):
            api().local_copy(case["url"])
    else:
        expected = case["copy"]
        assert api().local_copy(case["url"]) == (Path(expected) if expected else None)


@pytest.mark.skipif(os.name == "nt", reason="links and modes of POSIX")
@pytest.mark.parametrize("kind", ["link", "folder", "group-writable"])
def test_record_of_somebody_else_is_refused(kind, record, tmp_path):
    path = record({})
    if kind == "link":
        path.rename(tmp_path / "other.json")
        path.symlink_to(tmp_path / "other.json")
    elif kind == "folder":
        path.unlink()
        path.mkdir()
    else:
        path.chmod(0o620)
    with pytest.raises(ValueError, match="local source record"):
        api().local_copy(URL)


@pytest.mark.skipif(os.name == "nt", reason="the account database of POSIX")
def test_default_record_belongs_to_the_account_and_not_to_home(monkeypatch, tmp_path):
    import pwd

    account, session = tmp_path / "account", tmp_path / "session"
    for home in (account, session):
        folder = home / ".local/state/mir"
        folder.mkdir(parents=True)
        copies = {URL: str(home / "copy")}
        (folder / "local-source.json").write_text(
            json.dumps({"schema_version": 1, "copies": copies}), encoding="utf-8"
        )
    monkeypatch.delenv("MIR_LOCAL_SOURCE")
    monkeypatch.setenv("HOME", str(session))
    entry = pwd.struct_passwd(("u", "x", os.getuid(), 0, "", str(account), "/bin/sh"))
    monkeypatch.setattr(pwd, "getpwuid", lambda uid: entry)
    assert api().local_copy(URL) == account / "copy"


def test_git_reads_the_unpublished_commit_from_the_local_copy(repository, record, tmp_path):
    commit = git(repository, "rev-parse", "HEAD")
    with pytest.raises(CapabilityError):
        GitClient().resolve(URL, "main")
    record({URL: str(repository)})
    assert GitClient().resolve(URL, "main") == commit
    GitClient().export(URL, "main", commit, ["config"], tmp_path / "checkout")
    assert (tmp_path / "checkout/config/a.json").read_text(encoding="utf-8") == "local"
    # An older commit than the branch, as a way back asks for it.
    before = git(repository, "rev-parse", "HEAD~1")
    GitClient().export(URL, "main", before, ["config"], tmp_path / "before")
    assert (tmp_path / "before/config/a.json").read_text(encoding="utf-8") == "published"


def test_uncommitted_files_of_the_local_copy_are_never_delivered(repository, record, tmp_path):
    (repository / "config/a.json").write_text("dirty", encoding="utf-8")
    record({URL: str(repository)})
    commit = GitClient().resolve(URL, "main")
    GitClient().export(URL, "main", commit, ["config"], tmp_path / "checkout")
    assert (tmp_path / "checkout/config/a.json").read_text(encoding="utf-8") == "local"


def test_a_missing_copy_or_a_bad_record_is_an_error_and_no_way_to_the_network(
    record, tmp_path
):
    record({URL: str(tmp_path / "absent")})
    calls = []

    def runner(args, **kwargs):
        calls.append(args)
        return subprocess.run(args, **kwargs)

    for call in (
        lambda: GitClient(runner).resolve(URL, "main"),
        lambda: GitClient(runner).export(URL, "main", "a" * 40, ["config"], tmp_path / "x"),
    ):
        with pytest.raises(CapabilityError):
            call()
    assert calls and not any(URL in args for args in calls if "remote" not in args)
    record.path.write_text("{", encoding="utf-8")
    with pytest.raises(CapabilityError, match="local source record"):
        GitClient(runner).resolve(URL, "main")


def test_a_client_with_its_own_environment_reads_the_address(record, repository):
    """The converted transport proves the origin of its bytes: no local copy stands in for it."""
    record({URL: str(repository)})
    seen = []

    def runner(args, **kwargs):
        seen.append(args)
        return subprocess.CompletedProcess(args, 0, f"{'a' * 40}\trefs/heads/main\n", "")

    assert GitClient(runner, env={}).resolve(URL, "main") == "a" * 40
    assert URL in seen[0]


@pytest.mark.parametrize("held", ["good", "tampered", "absent"])
def test_native_file_comes_from_the_local_copy_and_keeps_its_digest(
    held, record, tmp_path, monkeypatch, capsys
):
    monkeypatch.setenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", "1")
    store = tmp_path / "artifacts"
    (store / "native-0123").mkdir(parents=True)
    if held != "absent":
        (store / "native-0123/tool").write_bytes(DATA if held == "good" else b"x" * len(DATA))
    record({RELEASES: str(store)})
    records = manifest(f"{RELEASES}native-0123/tool")
    assert api().validate_artifacts(records, {"mir-lifecycle-hooks"}, portable=True) == records
    root = tmp_path / "plugin"
    root.mkdir()
    api().place_artifacts(root, "mir-lifecycle-hooks", records, target="aarch64-apple-darwin")
    placed = [path for path in root.rglob("*") if path.is_file()]
    if held == "good":
        assert [hashlib.sha256(path.read_bytes()).hexdigest() for path in placed] == [
            hashlib.sha256(DATA).hexdigest()
        ]
    else:  # tampered: the digest refuses it; absent: the address is asked, and nobody answers
        assert not placed
        assert "Warning: native artifact" in capsys.readouterr().err
