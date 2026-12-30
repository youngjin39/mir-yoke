"""Portable semantic contract distribution and deterministic mapping regressions."""

from __future__ import annotations

import ast
import contextlib
import copy
import hashlib
import importlib.util
import io
import json
import subprocess
import sys
from pathlib import Path

import pytest
from support_quiet_git import quiet

ROOT = Path(__file__).resolve().parents[1]
SKILL = ROOT / "plugins/mir-core/skills/ontology"
CHECKER = SKILL / "scripts/ontology_check.py"
CONTRACT = SKILL / "references/common-contract.json"
# Owner source is optional in a public checkout; never use it at runtime.
OWNER_CONTRACT = ROOT.parents[1] / ("09." + "Mini_Harness") / "config/ontology/common-contract.json"
CONCEPTS = (
    "Project Agent Capability Requirement Concept Artifact Decision Task Run Evidence "
    "Assessment Policy"
).split()


@pytest.fixture
def mapping_repo(tmp_path: Path) -> tuple[Path, dict]:
    (tmp_path / ".mir").mkdir()
    (tmp_path / ".mir/repo-profile.toml").write_text('[repo]\nslug = "example-notes"\n')
    (tmp_path / "check.py").write_text("def test_x():\n    pass\n")
    (tmp_path / "model.md").write_text("# Model\nGeneric model and checks.\n")
    mapping = {
        "schema": "mir-semantic-mapping/v1",
        "contract": {
            "id": "mir.common-semantics",
            "version": "1.0.0",
            "version_range": ">=1.0.0 <2.0.0",
        },
        "namespace": "example-notes",
        "canonical_index": ["model.md"],
        "concepts": {
            concept: {"status": "absent", "reason": "No local record yet."} for concept in CONCEPTS
        },
        "vocabularies": [
            {
                "name": "note state",
                "ref": "model.md:2",
                "values": {
                    "published": {"lifecycle": "accepted", "temporal": "current"},
                    "pinned": {"local_only": "Presentation preference."},
                },
            }
        ],
        "relations": [{"local": "cites", "common": "derived_from", "ref": "model.md"}],
        "domain": {
            "concepts": [{"name": "Note", "ref": "model.md#Model"}],
            "relations": [{"name": "cites", "ref": "model.md"}],
            "invariants": [{"rule": "A note keeps its id.", "ref": "model.md"}],
        },
        "questions": [
            {
                "id": f"Q{i}",
                "question": f"Which notes answer question {i}?",
                "evidence": ["model.md"],
            }
            for i in range(1, 4)
        ],
        "error_cases": [{"id": "E01", "status": "covered", "check": "check.py:2"}],
        "knowledge_supply": {"memory_keeper": "connected", "binding": "model.md"},
        "entrypoints": ["model.md"],
    }
    mapping["concepts"]["Artifact"] = {
        "status": "mapped",
        "local": [{"name": "Note", "ref": "model.md"}],
    }
    return tmp_path, mapping


@pytest.fixture(scope="module")
def checker():
    spec = importlib.util.spec_from_file_location("ontology_check_table", CHECKER)
    module = importlib.util.module_from_spec(spec)
    # Compile from source so a test never writes __pycache__ into a plugin tree.
    exec(compile(CHECKER.read_bytes(), str(CHECKER), "exec"), module.__dict__)
    return module


def findings(checker, repo, mapping, contract=CONTRACT):
    """The errors of one mapping by pointer; the table walks the checker in this process."""
    (repo / ".mir/ontology-map.json").write_text(json.dumps(mapping))
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = checker.main(
            ["mapping", "--repo", str(repo), "--json", "--contract", str(contract)])
    errors = json.loads(out.getvalue())["errors"]
    assert code == int(bool(errors))
    found = {}
    for error in errors:
        found[error["pointer"]] = "; ".join(
            filter(None, [found.get(error["pointer"]), error["message"]]))
    return found


def run_mapping(repo: Path, mapping: dict, *args: str) -> subprocess.CompletedProcess:
    (repo / ".mir/ontology-map.json").write_text(json.dumps(mapping))
    if "--contract" not in args:
        # Pin legacy regressions independently of the owner's parallel distribution update.
        legacy = json.loads(CONTRACT.read_text(encoding="utf-8"))
        legacy["version"] = "1.0.0"
        legacy_path = repo / "legacy-contract.json"
        legacy_path.write_text(json.dumps(legacy))
        args = (*args, "--contract", str(legacy_path))
    return subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), *args],
        capture_output=True,
        text=True, encoding="utf-8",
        check=False,
    )


def test_contract_distribution_is_byte_identical_to_owner() -> None:
    if not OWNER_CONTRACT.is_file():
        pytest.skip("Mir Harness owner contract is absent in this public checkout.")
    assert CONTRACT.read_bytes() == OWNER_CONTRACT.read_bytes()
    assert (
        hashlib.sha256(CONTRACT.read_bytes()).hexdigest()
        in (SKILL / "references/SOURCE.md").read_text(encoding="utf-8")
    )


def test_contract_self_check_passes() -> None:
    result = subprocess.run(
        [sys.executable, str(CHECKER), "contract"],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "0 errors" in result.stdout


def test_checker_uses_python39_syntax_and_standard_library_only() -> None:
    tree = ast.parse(CHECKER.read_text(encoding="utf-8"), feature_version=(3, 9))
    imports = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            imports.update(alias.name.split(".")[0] for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            imports.add(node.module.split(".")[0])
    assert imports <= {
        "__future__",
        "argparse",
        "contextlib",
        "os",
        "shutil",
        "tempfile",
        "time",
        "hashlib",
        "datetime",
        "json",
        "pathlib",
        "re",
        "sys",
        "subprocess",
    }


def test_valid_mapping_passes(mapping_repo: tuple[Path, dict]) -> None:
    result = run_mapping(*mapping_repo, "--json")
    assert result.returncode == 0, result.stdout + result.stderr
    report = json.loads(result.stdout)
    assert report == {
        "ok": True,
        "errors": [],
        "warnings": [],
        "contract_version": "1.0.0",
        "mapping_version": "1.0.0",
        "mapping_path": ".mir/ontology-map.json",
        "mapping_sha256": hashlib.sha256(
            (mapping_repo[0] / ".mir/ontology-map.json").read_bytes()
        ).hexdigest(),
        "contract_id": "mir.common-semantics",
        "contract_sha256": hashlib.sha256(
            (mapping_repo[0] / "legacy-contract.json").read_bytes()
        ).hexdigest(),
        "line_ref_count": 2,
    }


@pytest.mark.parametrize("json_output", [False, True])
@pytest.mark.parametrize("explicit_contract", [False, True])
def test_should_report_byte_exact_pins_when_mapping_is_loaded(
    mapping_repo: tuple[Path, dict], json_output: bool, explicit_contract: bool
) -> None:
    repo, mapping = mapping_repo
    map_path = repo / ".mir/ontology-map.json"
    # CRLF and trailing whitespace make re-serialized JSON an incorrect digest source.
    map_path.write_bytes((json.dumps(mapping, indent=2) + "\n ").replace("\n", "\r\n").encode())
    contract_path = CONTRACT
    args = ["--json"] if json_output else []
    if explicit_contract:
        contract_path = repo / "selected-contract.json"
        contract_path.write_bytes(CONTRACT.read_bytes() + b"\r\n ")
        args.extend(["--contract", str(contract_path)])
    result = subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), *args],
        capture_output=True, text=True, encoding="utf-8", check=False,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    pins = {
        "mapping_path": ".mir/ontology-map.json",
        "mapping_version": "1.0.0",
        "mapping_sha256": hashlib.sha256(map_path.read_bytes()).hexdigest(),
        "contract_id": "mir.common-semantics",
        "contract_version": json.loads(contract_path.read_bytes())["version"],
        "contract_sha256": hashlib.sha256(contract_path.read_bytes()).hexdigest(),
    }
    if json_output:
        report = json.loads(result.stdout)
        assert {key: report[key] for key in pins} == pins
    else:
        for value in pins.values():
            assert value in result.stdout


@pytest.mark.parametrize("missing", ["mapping", "contract"])
def test_should_report_nullable_pins_when_source_is_missing(
    mapping_repo: tuple[Path, dict], missing: str
) -> None:
    repo, mapping = mapping_repo
    args = []
    if missing == "contract":
        (repo / ".mir/ontology-map.json").write_text(json.dumps(mapping))
        args = ["--contract", str(repo / "absent-contract.json")]
    result = subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), "--json", *args],
        capture_output=True, text=True, encoding="utf-8", check=False,
    )
    assert result.returncode == 2
    report = json.loads(result.stdout)
    assert not report["ok"]
    assert report["mapping_path"] is None
    assert report["mapping_sha256"] is None
    assert report["mapping_version"] is None
    if missing == "contract":
        assert report["contract_id"] is None
        assert report["contract_sha256"] is None
        assert report["contract_version"] is None
    else:
        assert report["contract_id"] == "mir.common-semantics"
        assert report["contract_sha256"] == hashlib.sha256(CONTRACT.read_bytes()).hexdigest()


def put(mapping, pointer, value):
    """Set one place of the mapping, or delete it when the value is None."""
    for key in pointer[:-1]:
        mapping = mapping[key]
    if value is None:
        del mapping[pointer[-1]]
    else:
        mapping[pointer[-1]] = value


def test_invalid_mapping_fails_with_specific_message(checker, mapping_repo):
    repo, mapping = mapping_repo
    legacy = repo / "legacy-contract.json"
    legacy.write_text(json.dumps({**json.loads(CONTRACT.read_text(encoding="utf-8")),
                                  "version": "1.0.0"}))
    # The version rules answer one at a time.
    for key, value, message in [
        ("version_range", ">=2.0.0 <3.0.0", "version mismatch (E10)"),
        ("version_range", "^1.0", "invalid version_range"),
        ("version", "1.0.1", "newer than the loaded contract (E10)"),
        ("version", "2.0.0", "validated version outside its range (E10)"),
        ("version", "1", "invalid semver"),
        ("id", "another-contract", "contract id mismatch"),
    ]:
        changed = copy.deepcopy(mapping)
        changed["contract"][key] = value
        assert message in findings(checker, repo, changed, legacy)[f"/contract/{key}"]
    # Every other rule answers in the same report.
    mapping["vocabularies"][0]["values"].update(
        value={"lifecycle": "ready"}, empty={}, both={"local_only": "x", "lifecycle": "accepted"})
    mapping["error_cases"] *= 3
    mapping = json.loads(json.dumps(mapping))
    rows = [
        (("concepts", "Project"), None, "missing concept"),
        (("concepts", "Agent", "status"), "ready", "invalid concept status"),
        (("concepts", "Task", "reason"), "", "needs a non-empty reason"),
        (("concepts", "Artifact", "local"), [], "mapped needs a non-empty local list"),
        (("vocabularies", 0, "values", "published", "state"), "x", "unknown axis"),
        (("relations", 0, "common"), "related_to", "unknown relation"),
        (("relations", 0, "local"), "", "non-empty local"),
        (("entrypoints", 0), "missing.md", "ref path does not exist"),
        (("namespace",), "another-project", "namespace mismatch"),
        (("canonical_index",), None, "missing required key"),
        (("domain", "concepts", 0, "ref"), None, "needs a ref"),
        (("domain", "invariants"), {}, "expected a list"),
        (("questions",), [], "at least one question"),
        (("error_cases", 0, "id"), "E99", "unknown error case"),
        (("error_cases", 1, "status"), "passed", "invalid error case status"),
        (("error_cases", 2, "check"), None, "covered needs a check ref"),
        (("knowledge_supply", "binding"), None, "connected needs a binding ref"),
    ]
    for pointer, value, _ in rows:
        put(mapping, pointer, value)
    mapping["entrypoints"] += ["../model.md", "/model.md"]
    expected = {"/" + "/".join(map(str, pointer)): message for pointer, _, message in rows} | {
        "/vocabularies/0/values/value/lifecycle": "unknown axis value",
        "/vocabularies/0/values/empty": "non-empty axis map",
        "/vocabularies/0/values/both": "local_only cannot be combined with axes",
        "/entrypoints/1": "ref escapes repository", "/entrypoints/2": "absolute ref",
    }
    found = findings(checker, repo, mapping, legacy)
    assert {at: message for at, message in expected.items() if message not in found.get(at, "")
            } == {}
    mapping["knowledge_supply"]["memory_keeper"] = "available"
    assert "invalid knowledge supply" in findings(checker, repo, mapping, legacy)[
        "/knowledge_supply/memory_keeper"]


def test_warnings_do_not_fail_mapping(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    mapping["questions"] = mapping["questions"][:1]
    mapping["contract"]["sha256"] = "0" * 64
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 0
    report = json.loads(result.stdout)
    assert report["ok"] and not report["errors"]
    assert len(report["warnings"]) == 2


def test_older_validated_version_is_a_warning(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract["version"] = "1.1.0"
    path = repo / "contract.json"
    path.write_text(json.dumps(contract))
    result = run_mapping(repo, mapping, "--contract", str(path))
    assert result.returncode == 0, result.stdout + result.stderr
    assert "WARN /contract/version" in result.stdout
    assert "re-validate (E10)" in result.stdout


def test_oversized_mapping_warns_but_passes(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    mapping["concepts"]["Project"]["notes"] = "x" * 33000
    result = run_mapping(repo, mapping)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "WARN /: mapping is" in result.stdout
    assert "over the 32768-byte budget" in result.stdout


def test_growing_mapping_under_budget_does_not_warn(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    mapping["concepts"]["Project"]["notes"] = "x" * 16000
    result = run_mapping(repo, mapping)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "WARN /: mapping is" not in result.stdout


def test_missing_profile_is_mapping_error(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    (repo / ".mir/repo-profile.toml").unlink()
    result = run_mapping(repo, mapping)
    assert result.returncode == 1
    assert "missing Profile" in result.stdout


def test_symlink_ref_cannot_escape_repo(mapping_repo: tuple[Path, dict], tmp_path: Path) -> None:
    repo, mapping = mapping_repo
    (repo / "outside").symlink_to(ROOT, target_is_directory=True)
    mapping["entrypoints"] = ["outside/README.md"]
    result = run_mapping(repo, mapping)
    assert result.returncode == 1
    assert "ref escapes repository" in result.stdout


@pytest.mark.parametrize(
    ("key", "replacement", "message"),
    [
        ("schema", "bad", "invalid contract schema"),
        ("version", "1.0", "invalid semver"),
        ("axes", {"lifecycle": {"values": {}}}, "non-empty value map"),
        (
            "relations",
            [{"id": "bad", "from": ["NoConcept"], "to": ["*"]}],
            "unknown endpoint concept",
        ),
        ("error_cases", [{"id": "E01", "rules": ["NO-RULE"]}], "unknown rule"),
        ("concepts", [{"id": "Project"}, {"id": "Project"}], "duplicate id"),
    ],
)
def test_invalid_contract_fails(tmp_path: Path, key: str, replacement: object, message: str):
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract[key] = replacement
    path = tmp_path / "contract.json"
    path.write_text(json.dumps(contract))
    result = subprocess.run(
        [sys.executable, str(CHECKER), "contract", "--contract", str(path)],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 1
    assert message in result.stdout


def test_missing_mapping_is_io_exit(mapping_repo: tuple[Path, dict]) -> None:
    repo, _ = mapping_repo
    result = subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), "--json"],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 2
    assert not json.loads(result.stdout)["ok"]


@pytest.mark.parametrize(
    ("key", "replacement", "message"),
    [
        ("required_keys", [{}], "expected a non-empty string"),
        ("knowledge_supply_values", None, "expected a list"),
    ],
)
def test_malformed_contract_mapping_spec_is_reported(
    tmp_path: Path,
    key: str,
    replacement: object,
    message: str,
) -> None:
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract["mapping"][key] = replacement
    path = tmp_path / "contract.json"
    path.write_text(json.dumps(contract))
    result = subprocess.run(
        [sys.executable, str(CHECKER), "contract", "--contract", str(path)],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 1
    assert message in result.stdout


def test_semver_prerelease_obeys_range(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract["version"] = "1.0.0-rc.1+build"
    path = repo / "contract.json"
    path.write_text(json.dumps(contract))
    result = run_mapping(repo, mapping, "--contract", str(path))
    assert result.returncode == 1
    assert "version mismatch (E10)" in result.stdout


def test_invalid_json_is_io_problem(mapping_repo: tuple[Path, dict]) -> None:
    repo, _ = mapping_repo
    (repo / ".mir/ontology-map.json").write_text("{")
    result = subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), "--json"],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 2
    assert "IO problem" in json.loads(result.stdout)["errors"][0]["message"]


def test_symlink_loop_ref_reports_io_json(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    (repo / "loop").symlink_to("loop")
    mapping["canonical_index"] = ["loop"]
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 2
    assert "IO problem" in json.loads(result.stdout)["errors"][0]["message"]
    assert not result.stderr


@pytest.mark.parametrize(
    "ref", ["check.py", "check.py:1", "check.py:2", "check.py#test_x", "check.py#Class.test_x"]
)
def test_should_accept_existing_covered_check(mapping_repo, ref):
    repo, mapping = mapping_repo
    mapping["error_cases"][0]["check"] = ref
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 0, result.stdout
    assert json.loads(result.stdout)["warnings"] == []


@pytest.mark.parametrize(
    ("ref", "message"),
    [
        ("missing.py", "ref path does not exist"),
        ("check.py:3", "check line exceeds file line count"),
        ("check.py:999999", "check line exceeds file line count"),
        ("check.py:0", "check line must be positive"),
        ("check.py#Class.test_missing", "check name not found"),
        ("/check.py", "absolute ref"),
        ("C:/check.py", "absolute ref"),
        ("../check.py", "ref escapes repository"),
        ("nested/../check.py", "ref escapes repository"),
        (".", "check ref must name a file"),
    ],
)
def test_should_reject_invalid_covered_check(mapping_repo, ref, message):
    repo, mapping = mapping_repo
    mapping["error_cases"][0]["check"] = ref
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 1, result.stdout
    assert any(
        finding["pointer"] == "/error_cases/0/check" and message in finding["message"]
        for finding in json.loads(result.stdout)["errors"]
    )


@pytest.mark.parametrize("suffix", [".md", ".txt", ".rst"])
def test_should_warn_when_covered_check_is_document(mapping_repo, suffix):
    repo, mapping = mapping_repo
    (repo / ("check" + suffix)).write_text("def test_x(): pass\n")
    mapping["error_cases"][0]["check"] = "check" + suffix + "#Class.test_x"
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 0, result.stdout
    assert json.loads(result.stdout)["warnings"] == [
        {
            "pointer": "/error_cases/0/check",
            "message": "covered needs a repeatable check; a document is not one",
        }
    ]


def test_should_reject_covered_check_symlink_escape(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "outside").symlink_to(ROOT, target_is_directory=True)
    mapping["error_cases"][0]["check"] = "outside/tests/test_ontology_skill.py"
    result = run_mapping(repo, mapping)
    assert result.returncode == 1
    assert "ERROR /error_cases/0/check: ref escapes repository" in result.stdout


@pytest.fixture
def contract11(mapping_repo):
    repo, mapping = mapping_repo
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract["version"] = "1.1.0"
    path = repo / "contract.json"
    path.write_text(json.dumps(contract))
    mapping["contract"]["version"] = "1.1.0"
    mapping["knowledge_supply"] = {"memory_keeper": "connected", "binding": "on_demand_stdio"}
    mapping["relations"] = [
        {
            "local": "builds",
            "common": "realized_by",
            "from": ["Requirement"],
            "to": ["Artifact"],
            "ref": "model.md",
        }
    ]
    return repo, mapping, path


def test_should_reject_invalid_endpoints_at_11(checker, contract11):
    repo, mapping, contract = contract11
    valid = mapping["relations"][0]
    rows = [("from", None), ("to", None), ("from", ["Artifact"]), ("from", "*"),
            ("from", ["Unknown"]), ("to", ["*"]), ("to", []), ("from", "Requirement"),
            ("from", [None])]
    mapping["relations"] = [{**valid, side: value} for side, value in rows]
    del mapping["relations"][0]["from"], mapping["relations"][1]["to"]
    mapping["relations"][5]["common"] = "depends_on"  # which allows "*", but not in a list
    mapping["domain"]["relations"] = [{**valid, "from": ["Artifact"]}]
    at = [pointer.split("/") for pointer in findings(checker, repo, mapping, contract)]
    assert {(int(parts[2]), parts[3]) for parts in at if parts[1] == "relations"} == {
        (index, side) for index, (side, _) in enumerate(rows)}
    assert [parts[2:5] for parts in at if parts[1] == "domain"] == [["relations", "0", "from"]]


def test_should_accept_allowed_endpoints_at_11(checker, contract11):
    repo, mapping, contract = contract11
    mapping["relations"] = [{"local": "example", "name": "example", "ref": "model.md", **relation}
                            for relation in [
        {"common": "realized_by", "from": ["Requirement", "Capability"], "to": ["Artifact"]},
        {"common": "depends_on", "from": "*", "to": ["Project"]},
        {"common": "depends_on", "from": ["Requirement"], "to": "*"},
        {"local_only": "Local meaning needs no endpoints."},
    ]]
    mapping["domain"]["relations"] = mapping["relations"]
    assert findings(checker, repo, mapping, contract) == {}


@pytest.mark.parametrize("version", ["1.0.0", "1.1.0"])
@pytest.mark.parametrize("common", ["unknown_relation", None, ["part_of"]])
def test_should_reject_unknown_common_when_declared_in_domain_relation(contract11, version, common):
    repo, mapping, contract = contract11
    mapping["contract"]["version"] = version
    mapping["knowledge_supply"] = {"memory_keeper": "not_connected"}
    mapping["domain"]["relations"][0].update(
        common=common, **{"from": ["Project"], "to": ["Project"]}
    )
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1, result.stdout
    assert {"pointer": "/domain/relations/0/common", "message": "unknown relation"} in json.loads(
        result.stdout
    )["errors"]


def test_should_reject_local_concept_endpoint_when_declared_in_domain_relation(contract11):
    repo, mapping, contract = contract11
    mapping["domain"]["concepts"][0]["id"] = "Note"
    mapping["domain"]["relations"][0].update(
        common="depends_on", **{"from": ["Note"], "to": ["Artifact"]}
    )
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1, result.stdout
    errors = json.loads(result.stdout)["errors"]
    assert {"pointer": "/domain/relations/0/from/0", "message": "endpoint not allowed"} in errors


@pytest.mark.parametrize("valid_ref", [True, False])
def test_should_check_only_ref_when_domain_relation_has_no_common(contract11, valid_ref):
    repo, mapping, contract = contract11
    mapping["domain"]["relations"] = [
        {"ref": "model.md" if valid_ref else "missing.md", "from": [], "to": ["Unknown"]}
    ]
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == (0 if valid_ref else 1), result.stdout
    errors = json.loads(result.stdout)["errors"]
    assert [error["pointer"] for error in errors] == (
        [] if valid_ref else ["/domain/relations/0/ref"]
    )


def test_should_preserve_legacy_endpoints_when_domain_relation_declares_common(contract11):
    repo, mapping, contract = contract11
    mapping["contract"]["version"] = "1.0.0"
    mapping["knowledge_supply"] = {"memory_keeper": "not_connected"}
    mapping["domain"]["relations"][0].update(
        common="realized_by", **{"from": ["Unknown"], "to": []}
    )
    result = run_mapping(repo, mapping, "--contract", str(contract))
    assert result.returncode == 0, result.stdout


@pytest.mark.parametrize("binding", ["on_demand_stdio", "resident_stdio", None])
def test_should_accept_optional_stdio_binding_at_11(contract11, binding):
    repo, mapping, contract = contract11
    if binding is None:
        del mapping["knowledge_supply"]["binding"]
    else:
        mapping["knowledge_supply"]["binding"] = binding
    result = run_mapping(repo, mapping, "--contract", str(contract))
    assert result.returncode == 0, result.stdout


def test_should_reject_unknown_binding_at_11(contract11):
    repo, mapping, contract = contract11
    mapping["knowledge_supply"]["binding"] = "model.md"
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1
    assert any("invalid binding" in e["message"] for e in json.loads(result.stdout)["errors"])


def run_query(repo, command, *args):
    return subprocess.run(
        [sys.executable, str(CHECKER), command, "--repo", str(repo), *args],
        text=True, encoding="utf-8",
        capture_output=True,
    )


def test_should_select_affected_entries_and_owned_checks(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "check.py").write_text(
        "from pathlib import Path\nPath('ran-check').write_text('executed')\n"
        "def test_x():\n    pass\n"
    )
    mapping["concepts"]["Artifact"]["local"].append({"name": "Check", "ref": "check.py"})
    run_mapping(repo, mapping)
    result = run_query(repo, "impact", "--paths", "model.md", "--json")
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    pointers = {e["pointer"] for e in report["affected_entries"]}
    assert {
        "/canonical_index/0",
        "/concepts/Artifact",
        "/relations/0",
        "/domain/concepts/0",
        "/questions/0",
    } <= pointers
    assert report["checks_to_run"] == ["check.py:2"]
    assert report["stale_refs"] == []
    assert not report["revalidate"]
    assert not (repo / "ran-check").exists()


def test_should_report_deleted_refs_and_strict_failure(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    (repo / "model.md").unlink()
    normal = run_query(repo, "impact", "--paths", "model.md", "--json")
    strict = run_query(repo, "impact", "--paths", "model.md", "--strict", "--json")
    assert normal.returncode == 0, normal.stderr
    assert strict.returncode == 1
    assert json.loads(normal.stdout)["stale_refs"]
    assert not json.loads(strict.stdout)["ok"]


def test_should_revalidate_changed_map_and_select_changed_check(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    result = run_query(repo, "impact", "--paths", ".mir/ontology-map.json", "check.py")
    assert result.returncode == 0, result.stderr
    assert "re-validate" in result.stdout
    assert "checks to run" in result.stdout and "check.py:2" in result.stdout


def test_should_fail_strict_when_mapping_is_invalid_without_stale_refs(mapping_repo):
    repo, mapping = mapping_repo
    mapping["namespace"] = "wrong"
    run_mapping(repo, mapping)
    result = run_query(repo, "impact", "--paths", "unrelated.py", "--strict", "--json")
    assert result.returncode == 1, result.stderr
    assert json.loads(result.stdout)["stale_refs"] == []


def test_should_include_staged_unstaged_deletions_and_rename_sources(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    # Keep the alternate index inside an independently committed fixture repository.
    import os

    env = {**os.environ, "GIT_INDEX_FILE": str(repo / ".git/fixture-index")}

    def git(*args):
        return subprocess.run(
            ["git", "-C", str(repo), *args], env=env, text=True, encoding="utf-8",
            capture_output=True, check=True,
        ).stdout.strip()

    git("init", "-q")
    git("add", ".")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture baseline")
    tree = "HEAD"
    (repo / "model.md").rename(repo / "renamed model.md")
    git("add", "-A")
    (repo / "check.py").write_text("def test_x():\n    return 1\n")
    result = subprocess.run(
        [sys.executable, str(CHECKER), "impact", "--repo", str(repo), "--git-diff", tree, "--json"],
        env=env,
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert {"model.md", "renamed model.md", "check.py"} <= set(report["changed_paths"])
    assert report["checks_to_run"] == ["check.py:2"]
    assert report["stale_refs"]


def test_should_match_directory_refs_and_leave_unrelated_entries_unselected(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "docs").mkdir()
    (repo / "docs/note.md").write_text("note")
    mapping["canonical_index"].append("docs")
    run_mapping(repo, mapping)
    report = json.loads(run_query(repo, "impact", "--paths", "docs/note.md", "--json").stdout)
    assert [e["pointer"] for e in report["affected_entries"]] == ["/canonical_index/1"]
    assert report["checks_to_run"] == []


def test_should_lookup_ranked_bounded_evidence_without_dumping_map(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    result = run_query(repo, "lookup", "notes model", "--limit", "2", "--json")
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert report["contract"] == mapping["contract"]
    assert len(report["matches"]) == 2
    assert all(m["evidence"] for m in report["matches"])
    assert "vocabularies" not in report
    assert json.loads(run_query(repo, "lookup", "zzzz", "--json").stdout)["matches"] == []
    assert run_query(repo, "lookup", "notes", "--limit", "0").returncode == 2
    text = run_query(repo, "lookup", "Note", "--limit", "3").stdout
    assert "mir.common-semantics" in text and "1.0.0" in text and "model.md" in text


MK_CLIENT = SKILL / "scripts/mk_query.py"
FAKE_MCP = ROOT / "tests/fixtures/ontology_mcp_server.py"


def assert_process_exited(pid):
    if sys.platform != "win32":
        import os

        with pytest.raises(ProcessLookupError):
            os.kill(pid, 0)
        return

    import ctypes
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel.WaitForSingleObject.restype = wintypes.DWORD
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.CloseHandle.restype = wintypes.BOOL
    handle = kernel.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE, read-only wait.
    if not handle:
        assert ctypes.get_last_error() == 87  # ERROR_INVALID_PARAMETER: PID no longer exists.
        return
    try:
        assert kernel.WaitForSingleObject(handle, 0) == 0  # WAIT_OBJECT_0: process exited.
    finally:
        kernel.CloseHandle(handle)


@pytest.fixture
def mk_client(tmp_path, monkeypatch):
    host = tmp_path / "host"
    host.mkdir()
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("HOME", str(host))
    monkeypatch.setenv("USERPROFILE", str(host))
    config = host / ".mir/knowledge-supply.json"
    config.parent.mkdir()
    monkeypatch.setenv("MIR_KNOWLEDGE_SUPPLY_CONFIG", str(config))

    def run(mode="normal", soft=True, extra=(), timeout=2):
        config.write_text(
            json.dumps(
                {
                    "memory_keeper": {
                        "command": [sys.executable, str(FAKE_MCP), mode],
                        "cwd": str(host),
                        "timeout_sec": timeout,
                    }
                }
            )
        )
        return subprocess.run(
            [
                sys.executable,
                str(MK_CLIENT),
                "--repo",
                str(repo),
                *(["--soft"] if soft else []),
                *extra,
            ],
            text=True, encoding="utf-8",
            capture_output=True,
            timeout=8,
        )

    return run, config, host, repo


@pytest.mark.parametrize("mode", ["normal", "text"])
def test_should_return_pack_and_reap_server(mk_client, mode):
    run, config, host, repo = mk_client
    result = run(mode, extra=("query", "ontology", "--namespaces", "ns:core", "--k", "2"))
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["schema_version"] == "mir-context-pack-v1"
    assert json.loads(result.stdout)["degradation"] == []
    messages = [json.loads(line) for line in
                (host / "messages.jsonl").read_text(encoding="utf-8").splitlines()]
    assert messages[0]["params"]["clientInfo"]["name"] == "repo-agent"
    assert messages[1]["method"] == "notifications/initialized"
    assert messages[2]["params"] == {
        "name": "federation_serve",
        "arguments": {"query": "ontology", "namespaces": ["ns:core"], "k": 2},
    }
    assert_process_exited(int((host / "pid").read_text(encoding="utf-8")))


@pytest.mark.parametrize(
    ("mode", "status"),
    [
        ("empty", "empty"),
        ("error", "unavailable"),
        ("tool_error", "unavailable"),
        ("timeout", "unavailable"),
        ("init_timeout", "unavailable"),
        ("malformed", "unavailable"),
    ],
)
@pytest.mark.parametrize("soft", [True, False])
def test_should_degrade_independently_and_reap_on_failure(mk_client, mode, status, soft):
    run, config, host, repo = mk_client
    # Only the timeout modes need a short deadline; a responsive server keeps the default
    # so a slow runner cannot turn an empty result into a timeout.
    result = run(mode, soft=soft, extra=("query", "ontology"),
                 timeout=0.3 if mode.endswith("timeout") else 2)
    assert result.returncode == (0 if soft else 2), result.stderr
    assert json.loads(result.stdout)["status"] == status
    assert json.loads(result.stdout)["reason"]
    assert_process_exited(int((host / "pid").read_text(encoding="utf-8")))


def test_should_pass_personal_namespace_refusal_unchanged(mk_client):
    run, config, host, repo = mk_client
    result = run("refusal", extra=("query", "ontology", "--namespaces", "ns:personal"))
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == {
        "status": "refused",
        "reason": "personal namespace is unavailable",
        "namespace": "ns:personal",
    }


def test_should_fence_namespaces(mk_client):
    run, config, host, repo = mk_client
    shared = {"ns:core", "ns:shared-ops", "ns:fleet-ops", "ns:skills"}
    labels = ["ns:engineering", *sorted(shared), "ns:personal", "ns:unknown", None]
    nodes = [{"node_id": i, "namespace": label, "content": f"SYNTHETIC-CONTENT-{i}"}
             for i, label in enumerate(labels, 1)]
    citations = [{"node_ref": f"federation:{i}", "namespace": label,
                  "source_ref": f"SYNTHETIC-SOURCE-{i}"} for i, label in enumerate(labels, 1)]
    search = {"scope": "retrieval", "reasons": ["vector_search_failed"]}
    # The four shared namespaces by default; an explicit list replaces them, and a refusal
    # and an older degradation pass through the fence.
    for mode, namespaces, allowed, extra in [
        ("namespace_pack", (), shared, {}),
        ("namespace_pack_text", ("ns:engineering",), {"ns:engineering"},
         {"status": "refused", "degradation": [search]}),
    ]:
        pack = {"schema_version": "mir-context-pack-v1", "nodes": [*nodes, 1],
                "citations": citations}
        (host / "pack.json").write_text(json.dumps({**pack, **extra}))
        result = run(mode, extra=(
            "query", "ontology", *(("--namespaces", *namespaces) if namespaces else ())))
        assert (result.returncode, result.stderr) == (0, "")
        report = json.loads(result.stdout)
        assert report.get("status") == extra.get("status")
        assert report["nodes"] == [node for node in nodes if node["namespace"] in allowed]
        assert report["citations"] == [c for c in citations if c["namespace"] in allowed]
        assert report["degradation"] == [
            *extra.get("degradation", []), {"scope": "client", "reasons": ["namespace_filtered"]}]
        for node, citation in zip(nodes, citations, strict=True):
            if node["namespace"] not in allowed:
                assert node["content"] not in result.stdout
                assert citation["source_ref"] not in result.stdout


def test_should_keep_empty_contract_when_namespace_filter_removes_all_nodes(mk_client):
    run, config, host, repo = mk_client
    pack = {
        "nodes": [{"namespace": "ns:personal", "content": "SYNTHETIC-DROPPED"}],
        "citations": [{"namespace": "ns:personal", "source_ref": "SYNTHETIC-CITATION"}],
    }
    search = {"scope": "retrieval", "reasons": ["vector_search_failed"]}
    for soft, older in [(True, [search]), (False, [])]:
        (host / "pack.json").write_text(json.dumps({**pack, "degradation": older}))
        result = run("namespace_pack", soft=soft,
                     extra=("query", "ontology", "--namespaces", "ns:engineering"))
        assert (result.returncode, result.stderr) == (0 if soft else 2, "")
        assert json.loads(result.stdout) == {
            "status": "empty", "reason": "ContextPack contains no nodes",
            "degradation": [*older, {"scope": "client", "reasons": ["namespace_filtered"]}]}


def test_should_degrade_without_config_or_on_spawn_failure(mk_client, monkeypatch):
    run, config, host, repo = mk_client
    for soft in (True, False):
        result = subprocess.run(
            [
                sys.executable,
                str(MK_CLIENT),
                "--repo",
                str(repo),
                *(["--soft"] if soft else []),
                "query",
                "ontology",
            ],
            text=True, encoding="utf-8",
            capture_output=True,
        )
        assert result.returncode == (0 if soft else 2), result.stderr
        assert json.loads(result.stdout)["status"] == "unavailable"
    run(extra=("query", "ontology"))
    data = json.loads(config.read_text(encoding="utf-8"))
    data["memory_keeper"]["command"] = ["missing-ontology-mcp-command"]
    config.write_text(json.dumps(data))
    result = subprocess.run(
        [sys.executable, str(MK_CLIENT), "--repo", str(repo), "--soft", "query", "ontology"],
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["status"] == "unavailable"


def test_should_use_home_config_and_feedback(mk_client, monkeypatch):
    run, config, host, repo = mk_client
    run(extra=("query", "ontology"))
    monkeypatch.delenv("MIR_KNOWLEDGE_SUPPLY_CONFIG")
    result = subprocess.run(
        [sys.executable, str(MK_CLIENT), "--repo", str(repo), "feedback", "federation:42", "used"],
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == {"node_ref": "federation:42", "verdict": "used"}


def test_should_refuse_repository_config_without_spawning(mk_client, monkeypatch):
    run, config, host, repo = mk_client
    run(extra=("query", "ontology"))
    (host / "pid").unlink()
    local = repo / "knowledge-supply.json"
    local.write_text(config.read_text(encoding="utf-8"))
    monkeypatch.setenv("MIR_KNOWLEDGE_SUPPLY_CONFIG", str(local))
    result = subprocess.run(
        [sys.executable, str(MK_CLIENT), "--repo", str(repo), "--soft", "query", "ontology"],
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["status"] == "unavailable"
    assert not (host / "pid").exists()


@pytest.mark.parametrize("raw", ["{", "[]", '{"error_cases": null}'])
def test_should_report_invalid_map_in_impact_without_traceback(mapping_repo, raw):
    repo, mapping = mapping_repo
    (repo / ".mir/ontology-map.json").write_text(raw)
    for strict in (False, True):
        result = run_query(
            repo,
            "impact",
            "--paths",
            ".mir/ontology-map.json",
            "--json",
            *(["--strict"] if strict else []),
        )
        assert result.returncode == (1 if strict else 0), result.stderr
        report = json.loads(result.stdout)
        assert not report["ok"] and report["revalidate"]
        assert not result.stderr


@pytest.mark.parametrize("section", ["relations", "domain"])
def test_should_reject_wildcard_array_even_for_unrestricted_relation(contract11, section):
    repo, mapping, contract = contract11
    mapping["relations"][0].update(common="depends_on", **{"from": ["*"], "to": "*"})
    at = "/relations/0/from"
    if section == "domain":
        mapping["domain"]["relations"] = mapping["relations"]
        mapping["relations"] = []
        at = "/domain" + at
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1
    assert any(
        e["pointer"].startswith(at) for e in json.loads(result.stdout)["errors"]
    )


def test_should_use_head_when_git_diff_base_is_omitted(mapping_repo, monkeypatch, capsys):
    import importlib.util

    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    spec = importlib.util.spec_from_file_location("ontology_checker", CHECKER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    calls = []

    def fake_git(args, **kwargs):
        calls.append(args)
        return subprocess.CompletedProcess(args, 0, b"check.py\0", b"")

    monkeypatch.setattr(module.subprocess, "run", fake_git)
    monkeypatch.setattr(module, "worktree_diff", lambda argv, root: fake_git(argv))
    assert module.main(["impact", "--repo", str(repo), "--git-diff", "--json"]) == 0
    assert calls[0][-2:] == ["HEAD", "--"]
    assert json.loads(capsys.readouterr().out)["checks_to_run"] == ["check.py:2"]


@pytest.mark.parametrize("mode", ["empty_object", "empty_content"])
def test_should_report_empty_mcp_result(mk_client, mode):
    run, config, host, repo = mk_client
    result = run(mode, extra=("query", "ontology"))
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["status"] == "empty"


def test_should_run_client_from_isolated_skill_copy(mk_client, tmp_path):
    import shutil

    run, config, host, repo = mk_client
    run(extra=("query", "ontology"))
    isolated = tmp_path / "isolated"
    shutil.copytree(SKILL, isolated)
    result = subprocess.run(
        [
            sys.executable,
            str(isolated / "scripts/mk_query.py"),
            "--repo",
            str(repo),
            "query",
            "ontology",
        ],
        cwd=host,
        text=True, encoding="utf-8",
        capture_output=True,
        timeout=8,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["nodes"]


def test_should_use_only_python39_stdlib_in_mk_client():
    tree = ast.parse(MK_CLIENT.read_text(encoding="utf-8"), feature_version=(3, 9))
    allowed = {
        "__future__",
        "argparse",
        "json",
        "math",
        "os",
        "pathlib",
        "pwd",
        "queue",
        "signal",
        "subprocess",
        "sys",
        "threading",
    }
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            assert all(alias.name.split(".")[0] in allowed for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            assert node.module.split(".")[0] in allowed


def test_should_include_paths_when_staged_and_unstaged_edits_cancel(mapping_repo):
    import os

    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    env = {**os.environ, "GIT_INDEX_FILE": str(repo / ".git/fixture-index")}

    def git(*args):
        return subprocess.run(
            ["git", "-C", str(repo), *args], env=env, text=True, encoding="utf-8",
            capture_output=True, check=True,
        ).stdout.strip()

    git("init", "-q")
    git("add", ".")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture baseline")
    tree = "HEAD"
    original = (repo / "model.md").read_text(encoding="utf-8")
    (repo / "model.md").write_text("staged different text")
    git("add", "model.md")
    (repo / "model.md").write_text(original)
    result = subprocess.run(
        [sys.executable, str(CHECKER), "impact", "--repo", str(repo), "--git-diff", tree, "--json"],
        env=env,
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert "model.md" in json.loads(result.stdout)["changed_paths"]


def test_should_treat_planned_check_as_an_ordinary_ref(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "check.py").write_text("def future_check(): pass\n")
    mapping["error_cases"][0].update(status="planned", check="check.py#future_check")
    assert run_mapping(repo, mapping).returncode == 0
    result = run_query(repo, "impact", "--paths", "model.md", "--strict", "--json")
    assert result.returncode == 0, result.stdout
    assert json.loads(result.stdout)["stale_refs"] == []
    assert json.loads(result.stdout)["checks_to_run"] == []


def test_should_preserve_refusal_even_with_empty_nodes(mk_client):
    run, config, host, repo = mk_client
    result = run("refusal_empty", extra=("query", "ontology", "--namespaces", "ns:personal"))
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == {
        "status": "refused",
        "reason": "personal namespace is unavailable",
        "namespace": "ns:personal",
        "nodes": [],
    }


def test_should_preserve_legacy_binding_ref_validation(mapping_repo):
    repo, mapping = mapping_repo
    mapping["knowledge_supply"]["binding"] = "on_demand_stdio"
    result = run_mapping(repo, mapping)
    assert result.returncode == 1
    assert "ref path does not exist" in result.stdout


def test_should_report_deleted_map_as_strict_validation_failure(mapping_repo):
    repo, mapping = mapping_repo
    for strict in (False, True):
        result = run_query(
            repo,
            "impact",
            "--paths",
            ".mir/ontology-map.json",
            "--json",
            *(["--strict"] if strict else []),
        )
        assert result.returncode == (1 if strict else 0), result.stdout
        report = json.loads(result.stdout)
        assert report["revalidate"] and not report["ok"]


def test_should_fall_back_to_account_home_when_home_is_an_agent_home(tmp_path, monkeypatch):
    import importlib.util
    import types

    pytest.importorskip("pwd", reason="Account-home fallback uses the POSIX account database")
    agent_home = tmp_path / "agent-home"
    agent_home.mkdir()
    account = tmp_path / "account"
    (account / ".mir").mkdir(parents=True)
    (account / ".mir/knowledge-supply.json").write_text(
        json.dumps(
            {"memory_keeper": {"command": [sys.executable, "-c", "pass"], "cwd": str(account)}}
        )
    )
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("HOME", str(agent_home))
    monkeypatch.delenv("MIR_KNOWLEDGE_SUPPLY_CONFIG", raising=False)
    spec = importlib.util.spec_from_file_location("mk_query_home", MK_CLIENT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    monkeypatch.setattr(
        module.pwd, "getpwuid", lambda uid: types.SimpleNamespace(pw_dir=str(account))
    )
    command, _cwd, timeout = module.load_config(repo.resolve())
    assert command == [sys.executable, "-c", "pass"]
    assert timeout == 30


def test_should_not_pass_secrets_or_unrelated_environment_to_the_server(mk_client, monkeypatch):
    run, config, host, repo = mk_client
    monkeypatch.setenv("OMLX_API_KEY", "fixture-secret")
    monkeypatch.setenv("SOME_SERVICE_TOKEN", "fixture-secret")
    result = run(extra=("query", "ontology"))
    assert result.returncode == 0, result.stderr
    names = set(json.loads((host / "env.json").read_text(encoding="utf-8")))
    assert "PATH" in names
    assert not names & {"OMLX_API_KEY", "SOME_SERVICE_TOKEN", "MIR_KNOWLEDGE_SUPPLY_CONFIG"}


def test_should_return_pack_when_sandbox_denies_signalling_the_reaped_group(tmp_path, monkeypatch):
    import importlib.util
    import os

    if os.name != "posix":
        pytest.skip("Process-group signalling is POSIX-only")

    # Under the Codex seatbelt, killpg on a group whose leader has exited fails with
    # EPERM instead of ESRCH; cleanup must not turn a delivered pack into "unavailable".
    monkeypatch.chdir(tmp_path)
    spec = importlib.util.spec_from_file_location("mk_query_eperm", MK_CLIENT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)

    def deny(pid, sig):
        raise PermissionError(1, "Operation not permitted")

    monkeypatch.setattr(module.os, "killpg", deny)
    result = module.call(
        [sys.executable, str(FAKE_MCP), "normal"], str(tmp_path), 5,
        "federation_serve", {"query": "ontology"}, "repo-agent",
    )
    assert result["schema_version"] == "mir-context-pack-v1"


def test_should_reject_unresolved_symbols_in_every_ref_field(checker, mapping_repo):
    repo, mapping = mapping_repo
    mapping["domain"]["identity_schemes"] = [{"ref": "model.md#Model"}]
    fields = [
        ("canonical_index", 0), ("concepts", "Artifact", "local", 0, "ref"),
        ("vocabularies", 0, "ref"), ("relations", 0, "ref"),
        ("domain", "concepts", 0, "ref"), ("domain", "relations", 0, "ref"),
        ("domain", "invariants", 0, "ref"), ("questions", 0, "evidence", 0),
        ("error_cases", 0, "check"), ("knowledge_supply", "binding"), ("entrypoints", 0),
        ("domain", "identity_schemes", 0, "ref"),
    ]
    for field in fields:
        put(mapping, field, "check.py#missing_symbol")
    found = findings(checker, repo, mapping)
    assert {at for at, message in found.items() if "symbol anchor not found" in message} == {
        "/" + "/".join(map(str, field)) for field in fields}


def anchors(checker, repo, mapping, texts):
    """The files whose anchor does not resolve, for a table of name#anchor and text."""
    for anchor, text in texts.items():
        (repo / anchor.partition("#")[0]).write_text(text)
    mapping["entrypoints"] = list(texts)
    found = findings(checker, repo, mapping)
    assert all("symbol anchor not found" in message for message in found.values())
    return [anchor for index, anchor in enumerate(texts) if f"/entrypoints/{index}" in found]


def test_should_resolve_declarations_and_reject_removed_symbols(checker, mapping_repo):
    repo, mapping = mapping_repo
    declared = {f"{keyword}.txt#anchor_name": f"{keyword} anchor_name() {{}}\n" for keyword in (
        "def", "class", "function", "const", "let", "var", "interface", "type", "enum",
        "struct", "fn", "func", "val", "fun")}
    declared |= {
        "value.txt#anchor_name": "anchor_name = 1\n",
        "typed.txt#anchor_name": "anchor_name: str\n",
        "async.txt#test_anchor_name": "async def test_anchor_name(): pass\n",
        "title.txt#anchor name": 'test("anchor name", () => {});\n',
        "heading.md#Anchor heading": "## Anchor heading ##\n",
        "key.json#anchor_name": '{"anchor_name": 1}\n',
        "table.txt#anchor.table": "[anchor.table]\n",
        "tables.txt#anchor.table": "[[anchor.table]]\n",
    }
    assert anchors(checker, repo, mapping, declared) == []
    # Mentioning the name as prose/comment must not keep a moved definition valid.
    old = {anchor: f'// "{anchor.partition("#")[2]}": only an old comment\n' for anchor in declared}
    assert anchors(checker, repo, mapping, old) == list(declared)


def test_should_report_legacy_lines_as_information_without_warnings(mapping_repo):
    repo, mapping = mapping_repo
    report = json.loads(run_mapping(repo, mapping, "--json").stdout)
    assert report["errors"] == report["warnings"] == []
    assert report["line_ref_count"] == 2
    assert "INFO 2 line-number refs" in run_mapping(repo, mapping).stdout


@pytest.mark.parametrize("anchor", ["", "test_missing"])
def test_should_reject_empty_or_unresolved_covered_symbols(mapping_repo, anchor):
    repo, mapping = mapping_repo
    (repo / "check.py").write_text("# test_missing is only a comment\ndef test_x(): pass\n")
    mapping["error_cases"][0]["check"] = "check.py#" + anchor
    result = run_mapping(repo, mapping)
    assert result.returncode == 1, result.stdout
    assert "symbol anchor not found" in result.stdout


@pytest.mark.parametrize("kind", ["line", "symbol"])
def test_should_reanchor_changed_lines_and_resolve_changed_symbols(mapping_repo, kind):
    repo, mapping = mapping_repo
    mapping["vocabularies"][0]["ref"] = "model.md#Model"
    mapping["error_cases"][0]["check"] = "check.py#test_x"
    mapping["entrypoints"] = ["check.py:1" if kind == "line" else "check.py#test_x"]
    run_mapping(repo, mapping)
    for args in (("init", "-q"), ("add", "."),
                 ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                  "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture baseline")):
        subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)
    # An unchanged legacy line stays compatible even under strict Git impact.
    before = run_query(repo, "impact", "--git-diff", "HEAD", "--strict", "--json")
    assert before.returncode == 0, before.stdout
    (repo / "check.py").write_text("# moved down\ndef test_x(): pass\n")
    moved = run_query(repo, "impact", "--git-diff", "HEAD", "--strict", "--json")
    if kind == "line":
        assert moved.returncode == 1, moved.stdout
        assert "re-anchor to a symbol: /entrypoints/0" in moved.stdout
    else:
        assert moved.returncode == 0, moved.stdout
        (repo / "check.py").write_text("def test_other(): pass\n")
        missing = run_query(repo, "impact", "--git-diff", "HEAD", "--strict", "--json")
        assert missing.returncode == 1, missing.stdout
        assert "symbol anchor not found" in missing.stdout



def test_should_not_resolve_python_comments_as_markdown_headings(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "check.py").write_text("# removed_name\ndef test_x(): pass\n")
    mapping["entrypoints"] = ["check.py#removed_name"]
    result = run_mapping(repo, mapping)
    assert result.returncode == 1, result.stdout


def test_should_resolve_fleet_anchor_forms_and_reject_mentions(checker, mapping_repo):
    repo, mapping = mapping_repo
    forms = {
        "slug.md#ninth-inspection-round-2026-10-12": "## Ninth inspection round (2026-10-12)\n",
        "repeat.md#repeat-2": "## Repeat\n## Repeat-1\n## Repeat\n",
        "defs.json#$defs/source_artifact": '{"$defs": {"source_artifact": {}}}',
        "root.json#/a/b/c": '{"a": {"b": {"c": null}}}',
        "escape.json#a~1b/~0name/0": '{"a/b": {"~name": [false]}}',
        "key.json#a~1b": '{"a/b": {}}',
        "data.kt#AnchorName": "internal data class AnchorName(val x: Int)\n",
        "sealed.kt#AnchorName": "sealed class AnchorName\n",
        "generic.kt#anchorName":
            "@Synchronized internal fun <T> anchorName(block: () -> T): T = block()\n",
        "object.kt#AnchorName": "object AnchorName {}\n",
        "dart.dart#AnchorName": "@Deprecated('old') final class AnchorName {}\n",
        "a.sh#anchor_name": "anchor_name () {\n  :\n}\n",
        "b.sh#anchor_name": "function anchor_name {\n  :\n}\n",
        "c.sh#anchor_name": "function anchor_name() {\n  :\n}\n",
    }
    assert anchors(checker, repo, mapping, forms) == []
    # Removal must invalidate the same anchor, even if a comment/prose still mentions it.
    mentions = {
        ".md": ["Prose mentions {name}.\n", "<!--\n{text}\n-->\n", "```md\n{text}\n```\n"],
        ".json": ['{{"mention": "{name}"}}',
                  '{{"elsewhere": {{"c": null}}, "a": {{"b": {{"wrong": null}}}}}}'],
        ".sh": ["# {name}\n", "// {text}"],
        **dict.fromkeys([".kt", ".dart"], ["// {text}", "/*\n{text}\n*/\n",
                                           "A class {name} appears in prose.\n"]),
    }
    for turn in range(3):
        gone = {anchor: kinds[turn].format(name=anchor.partition("#")[2], text=text)
                for anchor, text in forms.items()
                for kinds in [mentions[Path(anchor.partition("#")[0]).suffix]] if turn < len(kinds)}
        assert anchors(checker, repo, mapping, gone) == list(gone)
    # Prefix names and malformed/out-of-range pointers must never count as the exact anchor.
    near = {anchor + "_missing": text for anchor, text in forms.items()}
    document = '{"a/b": {"~name": [false]}, "a": {"b": {"c": null}}, "a~2b": 0}'
    near |= {f"near{index}.json#{pointer}": document for index, pointer in enumerate([
        "/a/b/../c", "/a/b/c/child", "/a~2b", "a~1b/~0name/00", "a~1b/~0name/-",
        "a~1b/~0name/1"])}
    assert anchors(checker, repo, mapping, near) == list(near)


@pytest.mark.parametrize("source", ["docs/adr-091.md", "src/consumer.py"])
def test_should_select_declared_invariant_checks_without_execution(
    mapping_repo, source, monkeypatch,
):
    repo, mapping = mapping_repo
    target = repo / source
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text("# Definition\n")
    (repo / "unaffected.md").write_text("# Other\n")
    (repo / "checks.py").write_text(
        "from pathlib import Path\nPath('ran-invariant').touch()\n"
        "def test_invariant(): pass\ndef test_other(): pass\n"
    )
    check = "checks.py#test_invariant"
    mapping["domain"]["invariants"] = [
        {"ref": source, "check": check},
        {"ref": source, "check": check},
        {"ref": "unaffected.md", "check": "checks.py#test_other"},
        {"ref": source},
    ]
    run_mapping(repo, mapping)
    # Exercise the byte-copied consumer runner against the candidate checker too.
    runner = repo / "scripts/mir_ontology.py"
    runner.parent.mkdir()
    runner.write_bytes((SKILL / "scripts/mir_ontology_runner.py").read_bytes())
    monkeypatch.setenv("MIR_ONTOLOGY_CHECKER", str(CHECKER))
    result = subprocess.run(
        [sys.executable, str(runner), "impact", "--paths", source, "--strict", "--json"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert result.returncode == 0, result.stdout
    report = json.loads(result.stdout)
    assert report["checks_to_run"] == [check]
    assert report["undeclared_check_links"] == [{
        "pointer": "/domain/invariants/3", "ref": source,
        "message": "no check declared; no test link inferred",
    }]
    assert not (repo / "ran-invariant").exists()


@pytest.mark.parametrize("check", ["missing.py#test_x", ".", 7])
def test_should_reject_invalid_declared_invariant_check(mapping_repo, check):
    repo, mapping = mapping_repo
    mapping["domain"]["invariants"][0]["check"] = check
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 1, result.stdout
    assert any(e["pointer"] == "/domain/invariants/0/check"
               for e in json.loads(result.stdout)["errors"])


@pytest.fixture
def handoff_repo(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)

    def git(*args):
        return subprocess.run(
            ["git", "-C", str(repo), *args], check=True, capture_output=True,
            text=True, encoding="utf-8",
        ).stdout.strip()

    git("init", "-q")
    quiet(repo)
    # Pins compare working bytes with Git blobs, independently of host autocrlf defaults.
    git("config", "core.autocrlf", "false")
    git("add", ".")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-qm", "fixture")
    (repo / "later.md").write_text("Later unrelated change.\n")
    git("add", "later.md")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-qm", "unrelated change")
    return repo, git("rev-parse", "HEAD")


def handoff_command(repo, *args):
    return subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo),
         "--contract", str(repo / "legacy-contract.json"), *args],
        capture_output=True, text=True, encoding="utf-8",
    )


@pytest.mark.parametrize("json_output", [False, True])
@pytest.mark.parametrize("modified", [False, True])
def test_should_supply_handoff_pins_and_preserve_existing_output(
    handoff_repo, json_output, modified,
):
    from datetime import UTC, datetime

    repo, head = handoff_repo
    source = repo / "model.md"
    if modified:
        source.write_bytes(source.read_bytes() + b"\r\ncurrent bytes\r\n")
    args = ["--json"] if json_output else []
    baseline = handoff_command(repo, *args)
    before = datetime.now(UTC)
    result = handoff_command(repo, *args, "--handoff", "model.md", str(repo / "check.py"))
    after = datetime.now(UTC)
    assert result.returncode == baseline.returncode == 0, result.stderr
    if json_output:
        report = json.loads(result.stdout)
        block = report.pop("handoff")
        assert json.dumps(report) + "\n" == baseline.stdout
    else:
        prefix, raw = result.stdout.split("handoff pins:\n", 1)
        assert prefix == baseline.stdout
        expected = json.loads(handoff_command(repo, "--json").stdout)
        assert baseline.stdout == (
            "INFO 2 line-number refs (1.x compatibility)\n"
            f"INFO mapping .mir/ontology-map.json sha256 {expected['mapping_sha256']}; "
            f"contract mir.common-semantics sha256 {expected['contract_sha256']}\n"
            "0 errors, 0 warnings; contract 1.0.0, mapping 1.0.0\n"
        )
        block = json.loads(raw)
    assert block["repository_root"] == str(repo.resolve())
    assert block["head"] == head
    assert block["dirty"] is modified
    assert before <= datetime.fromisoformat(block["observed_at"].replace("Z", "+00:00")) <= after
    assert block["unknowns"] == []
    source_revision = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD^"],
        check=True, capture_output=True, text=True, encoding="utf-8",
    ).stdout.strip()
    assert source_revision != head
    assert block["sources"] == [
        {"path": name, "revision": source_revision, "revision_kind": "last_change_commit",
         "sha256": hashlib.sha256((repo / name).read_bytes()).hexdigest(),
         "modified_vs_head": modified if name == "model.md" else False}
        for name in ("model.md", "check.py")
    ]
    for key, value in json.loads(handoff_command(repo, "--json").stdout).items():
        if key.startswith(("mapping_", "contract_")):
            assert block[key] == value


@pytest.mark.parametrize("json_output", [False, True])
def test_should_list_unknown_handoff_paths_without_failing(handoff_repo, json_output):
    repo, _ = handoff_repo
    (repo / "new.md").write_bytes(b"untracked\r\n")
    outside = repo.parent / "outside.md"
    outside.write_text("outside")
    (repo / "escape.md").symlink_to(outside)
    result = handoff_command(
        repo, *(["--json"] if json_output else []), "--handoff",
        "new.md", "missing.md", str(outside), "escape.md",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    block = (json.loads(result.stdout)["handoff"] if json_output
             else json.loads(result.stdout.split("handoff pins:\n", 1)[1]))
    assert block["dirty"] is True
    assert block["sources"][0]["revision"] == "untracked"
    assert block["sources"][0]["sha256"] == hashlib.sha256(b"untracked\r\n").hexdigest()
    assert len(block["sources"]) == 4
    for source in block["sources"][1:]:
        assert source["sha256"] is None
        assert any(source["path"] in reason for reason in block["unknowns"])


@pytest.mark.parametrize("git_state", ["unavailable", "not-a-repo", "unborn"])
def test_should_report_unknown_git_pins_without_failing(mapping_repo, monkeypatch, git_state):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    if git_state == "unavailable":
        monkeypatch.setenv("PATH", "")
    elif git_state == "unborn":
        subprocess.run(["git", "init", "-q", str(repo)], check=True, capture_output=True)
    result = handoff_command(repo, "--json", "--handoff", "model.md")
    assert result.returncode == 0, result.stdout + result.stderr
    block = json.loads(result.stdout)["handoff"]
    assert block["head"] is None
    expected_digest = hashlib.sha256((repo / "model.md").read_bytes()).hexdigest()
    assert block["sources"][0]["sha256"] == expected_digest
    assert any("head" in reason for reason in block["unknowns"])
    if git_state != "unborn":
        assert block["dirty"] is None
        assert block["sources"][0]["revision"] is None


@pytest.mark.parametrize("consumer", [False, True])
def test_should_forward_handoff_through_both_shims(mapping_repo, monkeypatch, consumer):
    repo, mapping = mapping_repo
    if consumer:
        run_mapping(repo, mapping)
        runner = repo / "scripts/mir_ontology.py"
        runner.parent.mkdir()
        runner.write_bytes((SKILL / "scripts/mir_ontology_runner.py").read_bytes())
    else:
        repo = ROOT
        runner = ROOT / "scripts/mir_ontology.py"
    monkeypatch.setenv("MIR_ONTOLOGY_CHECKER", str(CHECKER))
    result = subprocess.run(
        [sys.executable, str(runner), "mapping", "--json", "--handoff", "scripts/mir_ontology.py"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    block = json.loads(result.stdout)["handoff"]
    assert block["repository_root"] == str(repo.resolve())
    assert_h1_inventory(block, ["scripts/mir_ontology.py"])
    assert block["sources"][0]["sha256"] == hashlib.sha256(runner.read_bytes()).hexdigest()


@pytest.mark.parametrize("missing_map", [False, True])
def test_should_allow_handoff_without_paths_and_preserve_validation_exit(mapping_repo, missing_map):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    if missing_map:
        (repo / ".mir/ontology-map.json").unlink()
    baseline = handoff_command(repo, "--json")
    result = handoff_command(repo, "--json", "--handoff")
    assert result.returncode == baseline.returncode == (2 if missing_map else 0)
    report = json.loads(result.stdout)
    block = report.pop("handoff")
    assert report == json.loads(baseline.stdout)
    assert block["sources"] == []
    if missing_map:
        assert block["mapping_sha256"] is None
        assert any("mapping_sha256" in reason for reason in block["unknowns"])


# H1 Y1: inventories describe availability, never verification or permission.
def assert_h1_inventory(block, requested):
    inventory = block["pin_inventory"]
    assert len({item["pointer"] for item in inventory}) == len(inventory)
    expected = {
        "/repository_root": ("repository_root", "path", True),
        "/head": ("head", "commit", True),
        "/mapping_path": ("mapping.identity", "path", True),
        "/mapping_version": ("mapping.version", "version", True),
        "/mapping_sha256": ("mapping.digest", "sha256", True),
        "/contract_id": ("contract.identity", "id", True),
        "/contract_version": ("contract.version", "version", True),
        "/contract_sha256": ("contract.digest", "sha256", True),
    }
    for index in range(len(requested)):
        expected[f"/sources/{index}/sha256"] = (f"sources[{index}].digest", "sha256", True)
        expected[f"/sources/{index}/revision"] = (
            f"sources[{index}].revision", "last_change_commit", False,
        )
    assert {item["pointer"] for item in inventory} == set(expected)
    for item in inventory:
        pin, kind, required = expected[item["pointer"]]
        assert (item["pin"], item["kind"], item["required"]) == (pin, kind, required)
        value = block
        for token in item["pointer"].strip("/").split("/"):
            if isinstance(value, list):
                value = value[int(token)] if int(token) < len(value) else None
            else:
                value = value.get(token) if isinstance(value, dict) else None
        available = value not in (None, "", "untracked")
        assert item["availability"] == ("available" if available else "unknown")
        assert set(item) == {"pin", "pointer", "kind", "required", "availability"}
        if required and not available:
            assert any(pin + ":" in reason for reason in block["unknowns"])
        if available and kind in ("commit", "last_change_commit", "sha256"):
            assert len(value) == (64 if kind == "sha256" else 40)
    for source in block["sources"]:
        assert source.get("revision_kind") == (
            "last_change_commit" if source["revision"] not in (None, "untracked") else None
        )


@pytest.mark.parametrize("state", ["tracked", "untracked", "missing", "outside", "symlink"])
def test_should_inventory_h1_sources_with_text_json_parity(handoff_repo, state):
    repo, _ = handoff_repo
    source = repo / "source with spaces.md"
    source.write_bytes(b"original\n")
    if state == "tracked":
        subprocess.run(["git", "-C", str(repo), "add", source.name], check=True)
        subprocess.run([
            "git", "-C", str(repo), "-c", "user.name=Fixture", "-c",
            "user.email=fixture@example.invalid", "commit", "-qm", "space path",
        ], check=True, capture_output=True)
    source.write_bytes(b"modified\r\nbytes\r\n")
    if state == "missing":
        source.unlink()
    elif state in ("outside", "symlink"):
        outside = repo.parent / "outside with spaces.md"
        outside.write_bytes(b"excluded synthetic bytes")
        source.unlink()
        if state == "symlink":
            source.symlink_to(outside)
        else:
            source = outside
    paths = [str(source)]
    before = {p.relative_to(repo): p.read_bytes() for p in repo.rglob("*") if p.is_file()}
    text = handoff_command(repo, "--handoff", *paths)
    result = handoff_command(repo, "--json", "--handoff", *paths)
    assert result.returncode == text.returncode == 0
    block = json.loads(result.stdout)["handoff"]
    text_block = json.loads(text.stdout.split("handoff pins:\n", 1)[1])
    assert_h1_inventory(block, paths)
    block.pop("observed_at")
    text_block.pop("observed_at")
    assert block == text_block
    if state in ("tracked", "untracked"):
        assert block["sources"][0]["sha256"] == hashlib.sha256(source.read_bytes()).hexdigest()
    else:
        assert block["sources"][0]["sha256"] is None
    after = {p.relative_to(repo): p.read_bytes() for p in repo.rglob("*") if p.is_file()}
    assert before == after


@pytest.mark.parametrize(
    "state", ["missing-map", "no-git", "unborn", "no-sources", "no-git-binary"],
)
def test_should_inventory_h1_unavailable_and_zero_source_cases(mapping_repo, monkeypatch, state):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    if state == "missing-map":
        (repo / ".mir/ontology-map.json").unlink()
    elif state == "unborn":
        subprocess.run(["git", "init", "-q", str(repo)], check=True, capture_output=True)
    elif state == "no-git-binary":
        monkeypatch.setenv("PATH", "")
    paths = [] if state == "no-sources" else ["model.md", "missing source.md"]
    baseline = handoff_command(repo, "--json")
    result = handoff_command(repo, "--json", "--handoff", *paths)
    assert result.returncode == baseline.returncode == (2 if state == "missing-map" else 0)
    report = json.loads(result.stdout)
    block = report.pop("handoff")
    assert report == json.loads(baseline.stdout)
    assert_h1_inventory(block, paths)


def test_should_finalize_h1_inventory_when_root_resolution_fails():
    import importlib.util

    spec = importlib.util.spec_from_file_location("h1_checker", CHECKER)
    checker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(checker)

    class UnresolvedRoot:
        def resolve(self):
            raise OSError("synthetic root unavailable")

    report = dict.fromkeys(("mapping_path", "mapping_version", "mapping_sha256",
                            "contract_id", "contract_version", "contract_sha256"))
    paths = ["task source.md", "second.md"]
    block = checker.handoff_pins(UnresolvedRoot(), paths, report)
    assert_h1_inventory(block, paths)
    assert any("synthetic root unavailable" in reason for reason in block["unknowns"])
    assert checker.finalize_handoff_pins(block, paths) == block


    # Static guidance coverage only; this does not establish actual agent adherence.


@pytest.mark.parametrize("package", ["core", "mcp"])
def test_real_git_private_index_binary_attributes(package, tmp_path):
    import importlib.util
    import os
    import shutil
    import threading
    import time
    from types import SimpleNamespace

    script = (CHECKER if package == "core" else
              ROOT / "plugins/mir-mcp/ontology/scripts/ontology_check.py")
    spec = importlib.util.spec_from_file_location("private_index_checker", script)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    repo = tmp_path / "repo"
    repo.mkdir()
    def git(*args, cwd=repo):
        return subprocess.run(
            ["git", "-C", str(cwd), *args], capture_output=True, check=True).stdout
    git("init", "-q")
    git("config", "core.hooksPath", "/dev/null")
    (repo / ".gitattributes").write_text("tracked-*1 binary\ntracked-*2 -diff\n")
    files = [repo / f"tracked-{i:04}" for i in range(3000)]
    for path in files:
        path.write_bytes(b"source\0" if path.name.endswith("0") else b"source\n")
    git("add", ".")
    base = git("write-tree").decode().strip()
    index = repo / ".git/index"
    before, mtime = index.read_bytes(), index.stat().st_mtime_ns
    for edited in [False, True]:
        for path in files:
            later = time.time_ns() + 2_000_000_000
            os.utime(path, ns=(later, later))
        if edited:
            for path in files[:3]:
                path.write_bytes(b"edited\0")
        reference = tmp_path / ("edited" if edited else "stat")
        shutil.copytree(repo, reference, copy_function=shutil.copy2)
        expected = git("diff", "--no-ext-diff", "--no-textconv", "--no-renames",
                       "--name-only", "-z", "--", cwd=reference).decode().split("\0")
        seen, stop = [], threading.Event()
        def observe(stop=stop, seen=seen):
            while not stop.is_set():
                if (repo / ".git/index.lock").exists():
                    seen.append(True)
                time.sleep(0.0001)
        watcher = threading.Thread(target=observe)
        watcher.start()
        try:
            actual = module.changed_paths(SimpleNamespace(paths=None, git_diff=base), repo)
        finally:
            stop.set()
            watcher.join()
        assert actual == sorted(set(expected) - {""})
        assert not seen
        assert index.read_bytes() == before
        assert index.stat().st_mtime_ns == mtime


@pytest.mark.parametrize("absent", [False, True])
def test_private_index_descriptor_timestamp_and_cleanup(tmp_path, monkeypatch, absent):
    import importlib.util
    import os
    import time
    spec = importlib.util.spec_from_file_location("index_checker", CHECKER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    source = tmp_path / ("index\n" if os.name != "nt" else "index")
    if not absent:
        source.write_bytes(b"synthetic index bytes")
        stamp = time.time_ns() - 123456789
        os.utime(source, ns=(stamp, stamp))
    monkeypatch.setenv("GIT_INDEX_FILE", "inherited")
    monkeypatch.setenv("MARKER", "kept")
    with pytest.raises(RuntimeError, match="cancel"):
        with module.private_git_index(tmp_path, time.monotonic() + 10,
                                      lambda: os.fsencode(source) + b"\n") as env:
            private = Path(env["GIT_INDEX_FILE"])
            assert env["MARKER"] == "kept"
            assert os.environ["GIT_INDEX_FILE"] == "inherited"
            assert private.with_suffix(".lock").exists()
            assert not private.parent.is_relative_to(tmp_path)
            if os.name != "nt":
                assert private.parent.stat().st_mode & 0o777 == 0o700
            if absent:
                assert not private.exists()
            else:
                assert private.read_bytes() == source.read_bytes()
                assert private.stat().st_mtime_ns == source.stat().st_mtime_ns
            raise RuntimeError("cancel")
    assert not private.parent.exists()


def test_private_index_setup_failure_and_deadline(tmp_path):
    import importlib.util
    import os
    import time
    spec = importlib.util.spec_from_file_location("index_checker", CHECKER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    with pytest.raises(OSError):
        with module.private_git_index(tmp_path, time.monotonic() + 10,
                                      lambda: os.fsencode(tmp_path) + b"\n"):
            pytest.fail("setup error yielded an index")
    with pytest.raises(subprocess.TimeoutExpired):
        with module.private_git_index(tmp_path, time.monotonic() - 1,
                                      lambda: os.fsencode(tmp_path / "absent") + b"\n"):
            pytest.fail("expired deadline yielded an index")
