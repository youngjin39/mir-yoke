"""Compare verifier process bytes with the unchanged Python reference."""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from itertools import zip_longest
from pathlib import Path

import pytest

from mir.core.adoption.runtime import create_runtime_manifest

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / "native/handoff-packet"
META = {"source_url": "https://example.invalid/provider.git", "source_commit": "a" * 40,
        "constraints_sha256": "b" * 64}
pytestmark = pytest.mark.skipif(shutil.which("cargo") is None, reason="cargo unavailable")


@pytest.fixture(scope="module")
def binary():
    return build_binary("runtime-verify")


def build_binary(name):
    command = ["cargo", "build", "--release", "--locked", "--bin", name]
    if os.environ.get("MIR_HANDOFF_CARGO_OFFLINE") == "1":
        command.append("--offline")
    subprocess.run(command, cwd=CRATE, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    if not target.is_absolute():
        target = CRATE / target
    return target / "release" / (name + ".exe" if os.name == "nt" else name)


def new_closure(folder):
    root = folder / "runtime with spaces \ud55c"
    (root / "bin").mkdir(parents=True)
    (root / "bin/tool").write_bytes(b"#!/bin/sh\nexit 0\n")
    (root / "bin/tool").chmod(0o755)
    (root / "library").mkdir()
    (root / "library/module.py").write_bytes(b"VALUE = 1\n")
    (root / "z\U0001f600.txt").write_bytes(bytes(range(256)))
    manifest = root / "runtime-manifest.json"
    create_runtime_manifest(root, manifest, **META)
    return root, manifest


@pytest.fixture
def closure(tmp_path):
    return new_closure(tmp_path)


def runtime_args(root, manifest, metadata):
    argv = ["--runtime-root", str(root), "--manifest", str(manifest)]
    for key, value in metadata.items():
        argv.extend(["--" + key.replace("_", "-"), value])
    return argv


def pair(binary, root, manifest, metadata=None):
    argv = runtime_args(root, manifest, META if metadata is None else metadata)
    env = dict(os.environ, PYTHONUTF8="1", PYTHONPATH=str(ROOT / "src"))
    reference = [sys.executable, "-c", "import sys; from mir.cli.runtime_manifest import main; "
                 "sys.exit(main(['verify', *sys.argv[1:]]))", *argv]
    outputs = [subprocess.run(command, capture_output=True, timeout=15, env=env)
               for command in (reference, [str(binary), *argv])]
    return [(p.stdout, p.stderr, p.returncode) for p in outputs]


UNREADABLE = "runtime manifest is unreadable"
OUTSIDE = "runtime manifest is outside the runtime root"
SCHEMA = "runtime manifest schema is invalid"
SOURCE = "runtime manifest source evidence differs"
ENTRIES = "runtime manifest entries are invalid"
DRIFT = "runtime closure differs from manifest"
UNREADABLE_CLOSURE = "runtime closure is unreadable"

# Each row changes one thing of a valid closure and names the finding, or None for a pass.
# The JSON shapes that only the parser tells apart are frozen records of the native target.
BODIES = {
    "malformed": (UNREADABLE, b"{"),
    "encoding": ("'utf-8' codec can't decode byte 0xff in position 0: invalid start byte", b"\xff"),
    "array": (SCHEMA, b"[]"),
}
DOCUMENTS = {
    "schema": (SCHEMA, lambda document: document.update(schema_version=2, entries={})),
    "missing-metadata": (SOURCE, lambda document: [document.pop(name) for name in META]),
    "entries": (ENTRIES, lambda document: document.update(entries={})),
    "missing-entries": (ENTRIES, lambda document: document.pop("entries")),
    "entry-extra": (DRIFT, lambda document: document["entries"][0].update(extra=True)),
    "entry-null": (DRIFT, lambda document: document["entries"].insert(0, None)),
    "entry-order": (DRIFT, lambda document: document["entries"].reverse()),
}
FILES = {
    "valid": (None, lambda root: None),
    "digest": (DRIFT, lambda root: (root / "library/module.py").write_bytes(b"VALUE = 2\n")),
    "added": (DRIFT, lambda root: (root / "new").write_bytes(b"new")),
    "deleted": (DRIFT, lambda root: (root / "bin/tool").unlink()),
    "mode": (DRIFT, lambda root: (root / "bin/tool").chmod(0o444)),
    "transient-directory": (None, lambda root: [
        ((root / name).mkdir(), (root / name / "ignored").write_bytes(b"ignored"))
        for name in ("__pycache__", ".pytest_cache", ".ruff_cache", "directory.pyc")]),
    "transient-file": (None, lambda root: [
        (root / name).write_bytes(b"ignored") for name in ("a.pyc", "b.pyo")]),
    "manifest-missing": (UNREADABLE, lambda root: (root / "runtime-manifest.json").unlink()),
    "manifest-directory": (UNREADABLE, lambda root: (
        (root / "runtime-manifest.json").unlink(), (root / "runtime-manifest.json").mkdir())),
}
# The manifest is written after these: each one is a member that the closure records.
SUFFIXES = (".exe", ".bat", ".cmd", ".com", ".EXE", ".BAT", ".CMD", ".COM")
LINKS = {
    "link": [("link", "bin/tool")],
    "link-directory": [("link", "library")],
    "link-dangling": [("link", "absent \ud55c target")],
    "link-suffixes": [(f"link{index}{suffix}", "bin/tool") for index, suffix in enumerate(SUFFIXES)]
    + [("link.txt", "tool.exe")],
}


def links_available(folder):
    folder.mkdir()
    try:
        (folder / "probe").symlink_to("absent")
    except OSError:
        return False
    return True


def rows(links):
    """Every row that this host can hold, with the finding it must report."""
    table = {name: finding for part in (BODIES, DOCUMENTS, FILES)
             for name, (finding, _) in part.items()}
    table |= {"metadata-" + name: SOURCE for name in META}
    table |= {"root-missing": UNREADABLE, "manifest-outside": OUTSIDE, "suffixes": None}
    if links:
        table |= dict.fromkeys(LINKS) | {
            "link-absolute": None, "link-drift": DRIFT, "link-metadata": SOURCE,
            "manifest-link": None,
        }
    if os.name != "nt":
        table |= {"file-unreadable": UNREADABLE_CLOSURE, "directory-unreadable": DRIFT}
    return table


def arrange(folder, row):
    """Build the closure of one row; return what the verifier is asked."""
    root, manifest = new_closure(folder)
    metadata = dict(META)
    if row in BODIES:
        manifest.write_bytes(BODIES[row][1])
    elif row in DOCUMENTS:
        document = json.loads(manifest.read_text())
        DOCUMENTS[row][1](document)
        manifest.write_text(json.dumps(document))
    elif row in FILES:
        FILES[row][1](root)
    elif row.startswith("metadata-"):
        metadata[row.removeprefix("metadata-")] = "different"
        (root / "new").write_bytes(b"the source is judged before the closure")
    elif row == "root-missing":
        root = folder / "absent"
    elif row == "manifest-outside":
        manifest = shutil.copyfile(manifest, folder / "outside.json")
    elif row == "suffixes":
        for mode in (0o644, 0o444):
            for index, suffix in enumerate((*SUFFIXES, "/.exe")):
                member = root / f"{mode:o}-{index}{suffix}"
                member.parent.mkdir(exist_ok=True)
                member.write_bytes(b"runtime executable")
                member.chmod(mode)
        create_runtime_manifest(root, manifest, **META)
    elif row.endswith("-unreadable"):
        (root / ("library" if row.startswith("directory") else "library/module.py")).chmod(0)
    elif row == "manifest-link":
        alias = root / "manifest-alias.json"
        alias.symlink_to(manifest.name)
        create_runtime_manifest(root, manifest, **META)
        manifest = alias
    else:
        (root / "tool.exe").write_bytes(b"symlink target")
        absolute = [("link", str(root / "library/module.py"))]
        for name, target in LINKS.get(row, absolute):
            (root / name).symlink_to(target, target_is_directory=target == "library")
        create_runtime_manifest(root, manifest, **META)
        if row == "link-drift":
            (root / "link").unlink()
            (root / "link").symlink_to("bin/tool")
        elif row == "link-metadata":
            metadata["source_commit"] = "different"
    return root, manifest, metadata


def test_runtime_verify_bytes(binary, tmp_path):
    table = rows(links_available(tmp_path / "probe"))
    wrong = {}
    for row, finding in table.items():
        root, manifest, metadata = arrange(tmp_path / row, row)
        reference, native = pair(binary, root, manifest, metadata)
        stdout, stderr, status = reference
        said = stderr.decode().removeprefix("runtime manifest error: ").rstrip("\r\n") or None
        if native != reference or (stdout, said, status) != (b"", finding, 2 if finding else 0):
            wrong[row] = {"native": native, "reference": reference}
            if row.startswith("link"):
                wrong[row]["entries"] = describe_closure_difference(root, manifest)
        for path in (root / "library", root / "library/module.py"):
            if path.exists():
                path.chmod(0o755)
    assert not wrong


def test_runtime_verify_unsupported_args(binary):
    for args, expected in (
        ([], (b"", b"", 64)),
        (["--help"], (b"", b"", 64)),
        (["--unknown", "x"], (b"", b"", 64)),
        (["--version"], (b"runtime-verify 0.1.0\n", b"", 0)),
    ):
        result = subprocess.run([str(binary), *args], capture_output=True, timeout=10)
        assert (result.stdout, result.stderr, result.returncode) == expected, args


@pytest.mark.skipif(os.name == "nt", reason="POSIX special files")
def test_runtime_verify_unsupported_special_file(binary, closure):
    root, manifest = closure
    os.mkfifo(root / "pipe")
    argv = ["--runtime-root", str(root), "--manifest", str(manifest)]
    for key, value in META.items():
        argv.extend(["--" + key.replace("_", "-"), value])
    result = subprocess.run([str(binary), *argv], capture_output=True, timeout=10)
    assert (result.stdout, result.stderr, result.returncode) == (b"", b"", 64)


@pytest.mark.skipif(os.name == "nt", reason="POSIX symlink loop")
def test_runtime_verify_symlink_loop(binary, closure):
    root, manifest = closure
    manifest.unlink()
    manifest.symlink_to(manifest.name)
    reference, native = pair(binary, root, manifest)
    assert native == (reference[0], reference[1].splitlines()[-1] + b"\n", 1)


def test_runtime_verify_empty_home(binary, closure, monkeypatch):
    root, manifest = closure
    monkeypatch.chdir(root.parent)
    monkeypatch.setenv("USERPROFILE" if os.name == "nt" else "HOME", "")
    reference, native = pair(binary, Path("~") / root.name, manifest)
    # On Windows ntpath.expanduser keeps its platform-specific empty-home rule.
    if os.name != "nt":
        assert reference[2] == 2
    assert native == reference


def describe_closure_difference(root, manifest):
    # Creation and verification use the same native closure collector.
    original = manifest.read_bytes()
    python_entries = json.loads(original)["entries"]
    try:
        native_creator = build_binary("runtime-manifest")
        result = subprocess.run(
            [str(native_creator), "create", *runtime_args(root, manifest, META)],
            capture_output=True, timeout=15, check=True,
        )
        native_entries = json.loads(manifest.read_bytes())["entries"]
    except subprocess.CalledProcessError as error:
        return f"native closure collection failed with exit {error.returncode}: {error.stderr!r}"
    finally:
        manifest.write_bytes(original)
    for python_entry, native_entry in zip_longest(python_entries, native_entries):
        if python_entry != native_entry:
            return (f"first differing closure entry: Python={python_entry!r}, "
                    f"native={native_entry!r}")
    return f"closure entries match after native creation: {result.stdout!r}"
