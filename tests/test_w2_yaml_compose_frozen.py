"""W2-YAML-F01: PyYAML 6.0.3 compose oracle; never recapture from a port.

B06/B07 entries preserve distinct actual compose arguments (including bytes).
Preorder node indices start at zero and include mapping keys. Empty streams are
null; strings above 512 characters use length/SHA-256. No node is constructed.
"""
from __future__ import annotations

import hashlib
import json
import re
from pathlib import Path

import pytest
import yaml
from support_w2 import CASES

FIXTURE = Path(__file__).parent / "../native/handoff-packet/tests/fixtures/w2/yaml-compose.json"


def _tree(node, seen):
    if node is None:
        return None
    identity = id(node)
    if identity in seen:
        return {"ref": seen[identity]}
    seen[identity] = len(seen)
    result = {"kind": node.id, "tag": node.tag,
              "line": node.start_mark.line, "column": node.start_mark.column}
    if isinstance(node, yaml.ScalarNode):
        value = node.value
        result.update(style=node.style, value=value if len(value) <= 512 else {
            "len": len(value), "sha256": hashlib.sha256(value.encode("utf-8")).hexdigest()})
    elif isinstance(node, yaml.SequenceNode):
        result["items"] = [_tree(item, seen) for item in node.value]
    else:
        result["pairs"] = [[_tree(key, seen), _tree(value, seen)] for key, value in node.value]
    return result


def _json_depth(value):
    deepest, stack = 0, [(value, 1)]
    while stack:
        item, depth = stack.pop()
        if isinstance(item, (dict, list)):
            deepest = max(deepest, depth)
            children = item.values() if isinstance(item, dict) else item
            stack.extend((child, depth + 1) for child in children)
    return deepest


def observe(case, tmp: Path):
    try:
        tree = _tree(yaml.compose(case), {})
    except (yaml.YAMLError, RecursionError) as exc:
        message = str(exc)
        error = [type(exc).__name__, message]
        if isinstance(exc, RecursionError) and re.search(r"0x[0-9a-fA-F]+|/", message):
            error = [type(exc).__name__]
        return {"error": error}
    # A tree over 64 KiB (the 10,001-row graph) or nested past 100 JSON levels (default JSON
    # readers stop at 128) is frozen as the digest of its compact JSON.
    text = json.dumps(tree, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
    if len(text) > 65536 or _json_depth(tree) > 100:
        return {"value": {"compact_tree": {
            "len": len(text), "sha256": hashlib.sha256(text.encode("ascii")).hexdigest()}}}
    return {"value": tree}


RECORDS = json.loads(FIXTURE.read_text(encoding="ascii")) if FIXTURE.exists() else {}


def test_every_case_has_a_frozen_record():
    assert sorted(RECORDS) == sorted(CASES)


@pytest.mark.parametrize("name", sorted(CASES))
def test_reference_matches_frozen_record(name, tmp_path):
    assert observe(CASES[name], tmp_path) == RECORDS[name]
