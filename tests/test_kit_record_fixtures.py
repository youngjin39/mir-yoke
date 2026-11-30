from __future__ import annotations

import json
from pathlib import Path

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "native/handoff-packet/tests/fixtures/kit-record"
SCHEMA = ROOT / "recipes/project-agent-kit/project-agent-kit.schema.json"


def test_kit_record_fixtures_match_schema_and_python_rewrite() -> None:
    schema = json.loads(SCHEMA.read_bytes())
    Draft202012Validator.check_schema(schema)
    validator = Draft202012Validator(schema)
    original = (FIXTURES / "form3.json").read_bytes()
    central = (FIXTURES / "form4.json").read_bytes()
    form3, form4 = json.loads(original), json.loads(central)

    for expected_version, data, record in ((3, original, form3), (4, central, form4)):
        validator.validate(record)
        assert record["schema_version"] == expected_version
        assert (json.dumps(record, indent=2, ensure_ascii=False) + "\n").encode() == data

    assert form3.keys() == form4.keys()
    assert {key for key in form3 if form3[key] != form4[key]} == {
        "schema_version",
        "common_harness",
    }

    expected = json.loads(original)
    expected["schema_version"] = 4
    common = expected["common_harness"]
    expected["common_harness"] = {"delivery": "plugin", **common}
    common["paths"]["lifecycle_sources"] = ["harness/project-hooks.json"]
    del common["paths"]["generated_hooks"]
    del common["commands"]["hook_render"]
    del common["commands"]["hook_parity"]
    assert (json.dumps(expected, indent=2, ensure_ascii=False) + "\n").encode() == central
