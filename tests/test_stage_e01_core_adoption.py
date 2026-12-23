"""Independent E01 records from the pinned provider, including durable file effects.

Regenerate: python tests/test_stage_e01_core_adoption.py --write --scratch "$E01_SCRATCH"
The scratch argument must name a synthetic, disposable migration fixture directory.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

from support_adoption import basic, cases, record

PIN = "9ce2c2efcf10862b907f7c801b8ff40a9dbfb04f"
REFERENCE_PATCH = {
    "src/mir/core/adoption/_filesystem.py": (
        "77463d2151d68e11e177d61612217b2e50b0e8fd61c9c16f120a10c643503c13"
    ),
    "src/mir/core/adoption/slim.py": (
        "e9d8479dd3ac87cb6f02fb5391976cc031f87c3834231eb38ff955a8255eb8c3"
    ),
    "src/mir/core/adoption/runtime.py": (
        "29cfc15e43004c60c2ce78225a7a147fa7d2fa5e5d742a7fad0fda41b86a617b"
    ),
}
REPO = Path(__file__).resolve().parents[1]
FIXTURE = REPO / "native/handoff-packet/tests/fixtures/stage-e01-core-adoption.json"


def private_cases():
    rows = [
        {
            "name": name,
            "initial": basic(),
            "options": {},
            "steps": [{"operation": operation, "input": {"path": path, "label": "lexical"}}],
        }
        for name, operation, path in [
            ("safe_file.lexical_escape", "private_safe_file", "<outside>"),
            ("safe_directory.lexical_escape", "private_safe_directory", "<outside>"),
            ("safe_parent.lexical_escape", "private_safe_parent", "<outside>"),
            ("safe_directory.unavailable", "private_safe_directory", "<root>/missing"),
        ]
    ]
    rows.append(
        {
            "name": "safe_parent.lstat_failure",
            "initial": {**basic(), "node": {"kind": "dir", "mode": 0o755}},
            "options": {},
            "steps": [
                {
                    "operation": "private_safe_parent_lstat_failure",
                    "input": {"path": "<root>/node", "label": "lexical"},
                }
            ],
        }
    )
    return rows


def generate(scratch):
    # Never import the checkout's Python implementation as the reference.
    archive = subprocess.check_output(["git", "archive", PIN, "src"], cwd=REPO)
    reference = scratch / "pinned-reference"
    reference.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(reference, filter="data")
    # Commit-free pin: overlay only content-addressed patched reference files on git archive.
    for name, digest in REFERENCE_PATCH.items():
        body = (REPO / name).read_bytes()
        assert hashlib.sha256(body).hexdigest() == digest, name
        (reference / name).write_bytes(body)
    sys.path.insert(0, str(reference / "src"))
    from mir.core.adoption import boundary, slim

    assert Path(slim.__file__).is_relative_to(reference)
    run_dir = scratch / "records"
    if run_dir.exists():
        for parent, directories, _files in os.walk(run_dir):
            for name in directories:
                path = Path(parent) / name
                if not path.is_symlink():
                    path.chmod(0o755)
        shutil.rmtree(run_dir)
    run_dir.mkdir()
    old_umask = os.umask(0o022)
    try:
        helpers = [record(case, run_dir, boundary, slim) for case in private_cases()]
        return {
            "reference": PIN,
            "reference_patch": REFERENCE_PATCH,
            "records": [record(case, run_dir, boundary, slim) for case in cases()],
            "private_helpers": [
                {
                    "name": row["name"],
                    "initial": row["initial"],
                    "operation": row["steps"][0]["operation"],
                    "input": row["steps"][0]["input"],
                    "expected": row["expected"][0]["result"],
                    "reference_lines": row["reference_lines"],
                }
                for row in helpers
            ],
        }
    finally:
        os.umask(old_umask)


def test_oracle_is_complete_and_pinned():
    frozen = json.loads(FIXTURE.read_text())
    assert frozen["reference"] == PIN
    assert frozen["reference_patch"] == REFERENCE_PATCH
    for name, digest in REFERENCE_PATCH.items():
        assert hashlib.sha256((REPO / name).read_bytes()).hexdigest() == digest
    assert [row["name"] for row in frozen["records"]] == [case["name"] for case in cases()]
    assert all(len(row["steps"]) == len(row["expected"]) for row in frozen["records"])
    assert [row["name"] for row in frozen["private_helpers"]] == [
        case["name"] for case in private_cases()
    ]


def source_function(name):
    source = (REPO / "native/handoff-packet/src/mir_cli/bootstrap_core_adoption.rs").read_text()
    body = source.split("fn " + name + "(", 1)[1]
    return body.split("\nfn ", 1)[0].split("\npub", 1)[0]


def test_subset_admission_precedes_recovery_effects():
    apply = source_function("apply_adopter_slim")
    assert apply.index("admit_path(external)?") < apply.index("slim_root(root, host)?")
    assert apply.index("preflight_inputs(&root)?") < apply.index("recover(&root, host)?")
    recover = source_function("core_adoption_operation").split('"recover" =>', 1)[1]
    assert recover.index("admit_path(&root)?") < recover.index("recover(&root, host)")
    direct = source_function("core_adoption_operation").split('"rollback_journal" =>', 1)[1]
    direct = direct.split('"recover" =>', 1)[0]
    assert direct.index("admit_direct_rollback(") < direct.index("rollback_journal(root")
    preflight = source_function("preflight_inputs")
    assert "check_marker_names(&root.join(relative))?" in preflight
    assert "admit_path(&path)?" in source_function("check_marker_names")
    assert "path.to_str().ok_or_else(outside_subset)" in source_function("admit_path")
    marker = source_function("check_marker_names")
    assert "fs::read_dir(&path).map_err(|_| outside_subset())?" in marker
    assert "entry.map_err(|_| outside_subset())?.path()" in marker


def test_readers_preserve_python_json_text_and_profile_boundaries():
    source = (REPO / "native/handoff-packet/src/mir_cli/bootstrap_core_adoption.rs").read_text()
    assert "serde_json::from_" not in source
    assert "read_to_string" not in source
    assert ".trim(" not in source
    parser = source_function("parse_json")
    assert "crate::python_json::parse(text)" in parser
    assert parser.index("if supported") < parser.index("value.to_serde()")
    assert "parse_json(&read_text(path)?)" in source_function("json_text")
    assert "authored::decode(fs::read(path)" in source_function("read_text")
    profile = source_function("load_profile")
    unmapped = profile.index('if message == "unmapped TOML parse error" {')
    assert unmapped < profile.index('Error::new("TOMLDecodeError", message)')
    assert profile.index("fs::read(&path)") < profile.index("bootstrap_adoption::decode(bytes)")
    assert profile.index("admit_profile(&profile)?") < profile.index(
        "serde_json::to_value(profile)"
    )


def test_schema_preflight_reads_one_declared_schema_only():
    schema = source_function("preflight_schema")
    assert schema.count("preflight_value(") == 1
    assert "preflight_schema(" not in schema
    assert "jsonschema" not in schema


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--write", action="store_true")
    args = parser.parse_args()
    data = generate(args.scratch.resolve())
    if args.write:
        FIXTURE.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")
    else:
        assert data == json.loads(FIXTURE.read_text())
    print(f"{len(data['records'])} pinned core adoption records")
