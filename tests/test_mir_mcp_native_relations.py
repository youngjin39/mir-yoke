"""Raw stdio oracles for native YAML relations using the retained Python server."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest
from support_mcp_native import GRAPHS_WITH_A_DOUBT, REFERENCE, ask, both, structured
from support_mcp_native import independent as independent
from support_mcp_native import native as native

FIXTURES = Path(__file__).with_name('fixtures') / 'mcp_native_relations'
GRAPH_LIMIT = 1024 * 1024
BESIDE = b'''# keys beside the edges
kind: declared
words: [has_req, "x"]  # one line
note: |
  text

  edges:
rows:
- [A, has_req, NO]
edges:
  - [A, has_req, B]
nested:
  edges:
    - [A, has_req, NO]
'''


def setup_target(target):
    files = {
        'spec/graph.yaml': (FIXTURES / 'graph.yaml').read_bytes(),
        'spec/empty.yaml': b'edges: []\n',
        'spec/malformed.yaml': b'edges:\n  - [A, has_req, 2026-11-24]\n',
        'spec/implicit-scalar.yaml': 'edges:\n  - [A, has_req, .ınf]\n'.encode(),
        'spec/invalid-utf8.yaml': b'edges:\n  - [A, has_req, "\xff"]\n',
        'spec/duplicate.yaml': b'edges: []\nedges: []\n',
        'spec/beside.yaml': BESIDE,
        'spec/max-rows.yaml': b'edges:\n' + b'  - [A, has_req, B]\n' * 10_000,
        'spec/too-many-rows.yaml': b'edges:\n' + b'  - [A, has_req, B]\n' * 10_001,
        'spec/max-field.yaml': b'edges:\n  - [A, has_req, "' + b'X' * 4096 + b'"]\n',
        'spec/oversize-field.yaml': b'edges:\n  - [A, has_req, "' + b'X' * 4097 + b'"]\n',
        'src/m.py': b'',
        'tests/check.py': b'',
        '.mir/repo-profile.toml': b'protected_paths = ["spec/private.yaml"]\n',
    }
    minimal = b'edges:\n  - [A, has_req, B]\n#'
    for name, size in [('max-graph', GRAPH_LIMIT), ('oversize-graph', GRAPH_LIMIT + 1)]:
        files[f'spec/{name}.yaml'] = minimal + b'x' * (size - len(minimal))
    for relative, contents in files.items():
        path = target / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(contents)
    return target


@pytest.fixture
def target(tmp_path):
    return setup_target(tmp_path / 'work tree')


def query(target, case, **options):
    arguments = {'target_root': str(target), 'anchor': 'FEAT', 'purpose': 'implementation'}
    return case, 'relations_query', {**arguments, **options}


def golden_cases():
    # Each row names the reference outcome as well as its concrete request.
    return {
        'implementation': ({}, None),
        'verification': ({'anchor': 'src/m.py::run', 'purpose': 'verification'}, None),
        'impact': ({'anchor': 'MOD', 'purpose': 'impact'}, None),
        'dependencies': ({'anchor': 'MOD', 'purpose': 'dependencies'}, None),
        'dependency-cycle': ({'anchor': 'MOD', 'purpose': 'dependencies', 'depth': 4}, None),
        'locators': ({'anchor': 'src/m.py', 'graph': 'spec/./graph.yaml'}, None),
        'normalized-locator': ({'anchor': 'src/./m.py::run'}, None),
        'truncated-locators': ({'anchor': 'src/m.py', 'max_edges': 1}, None),
        'truncated-edges': ({'max_edges': 1}, None),
        'empty-result': ({'anchor': 'ISOLATED'}, None),
        'empty-graph': ({'graph': 'spec/empty.yaml'}, 'E_SCHEMA'),
        'missing-graph': ({'graph': 'spec/missing.yaml'}, 'E_IO'),
        'malformed-graph': ({'graph': 'spec/malformed.yaml'}, 'E_FORMAT'),
        'implicit-scalar-case': ({'graph': 'spec/implicit-scalar.yaml'}, 'E_FORMAT'),
        'invalid-utf8': ({'graph': 'spec/invalid-utf8.yaml'}, 'E_FORMAT'),
        'duplicate-header': ({'graph': 'spec/duplicate.yaml'}, 'E_FORMAT'),
        'protected-graph': ({'graph': 'spec/private.yaml'}, 'E_PROTECTED'),
        'unsafe-graph': ({'graph': '../graph.yaml'}, 'E_PATH'),
        'unknown-anchor': ({'anchor': 'ABSENT'}, 'E_SCHEMA'),
        'anchor-case': ({'anchor': 'feat'}, 'E_SCHEMA'),
        'locator-case': ({'anchor': 'src/m.py::RUN'}, 'E_SCHEMA'),
        'missing-file-anchor': ({'anchor': 'missing/file.py::symbol'}, 'E_PATH'),
        'max-graph': ({'anchor': 'A', 'graph': 'spec/max-graph.yaml'}, None),
        'oversize-graph': ({'anchor': 'A', 'graph': 'spec/oversize-graph.yaml'}, 'E_LIMIT'),
        'max-rows': ({'anchor': 'A', 'graph': 'spec/max-rows.yaml'}, None),
        'too-many-rows': ({'anchor': 'A', 'graph': 'spec/too-many-rows.yaml'}, 'E_LIMIT'),
        'max-field': ({'anchor': 'A', 'graph': 'spec/max-field.yaml'}, None),
        'oversize-field': ({'anchor': 'A', 'graph': 'spec/oversize-field.yaml'}, 'E_LIMIT'),
        'control-anchor': ({'anchor': 'FEAT\u2028'}, 'E_SCHEMA'),
        'invalid-adapter': ({'adapter': 'json'}, 'E_SCHEMA'),
        'invalid-purpose': ({'purpose': 'Implementation'}, 'E_SCHEMA'),
        'invalid-depth': ({'depth': 5}, 'E_SCHEMA'),
        'boolean-depth': ({'depth': True}, 'E_SCHEMA'),
        'invalid-max-edges': ({'max_edges': 0}, 'E_SCHEMA'),
        'invalid-page-size': ({'page_size': 65}, 'E_SCHEMA'),
        'unknown-argument': ({'extra': True}, 'E_SCHEMA'),
        'invalid-cursor': ({'cursor': 'invalid'}, 'E_CURSOR'),
    }


def test_a_refusal_says_what_to_do(independent, target):
    cases = {
        'missing-graph': ({'graph': 'spec/missing.yaml'}, 'declares no relations'),
        'malformed-graph': ({'graph': 'spec/malformed.yaml'}, '`edges:`'),
        'unknown-anchor': ({'anchor': 'ABSENT'}, 'names this anchor'),
        'invalid-cursor': ({'cursor': 'invalid'}, None),
    }
    replies = both(independent, [query(target, case, **options)
                                 for case, (options, _) in cases.items()])
    for case, (_, words) in cases.items():
        data = replies[case]['data']
        assert (data is None) if words is None else (words in data['unknowns'][0]), case


def test_relations_golden_transcript(independent, target):
    cases = golden_cases()
    rows = [query(target, case, **options) for case, (options, _) in cases.items()]
    golden = (FIXTURES / 'oracle.stdout.jsonl').read_bytes().splitlines()
    for command in (REFERENCE, independent):
        assert list(ask(command, rows).values()) == golden
    replies = {case: structured(raw) for case, raw in zip(cases, golden, strict=True)}
    for case, (_, error) in cases.items():
        assert replies[case]['error'] == (None if error is None else {'code': error}), case
    implementation = replies['implementation']['data']
    assert [edge['source_line'] for edge in implementation['edges']] == [3, 4, 5, 6]
    assert implementation['notices'] == [
        'skipped unavailable endpoint: 1 edge(s)', 'skipped unsafe path endpoint: 1 edge(s)',
        'truncated: depth reached; frontier remains unexplored',
    ]
    assert replies['locators']['data']['resolved_anchors'] == ['src/m.py::run', 'src/./m.py::other']
    assert replies['empty-result']['data']['edges'] == []


def test_relations_beside_the_golden_transcript(independent, target):
    # Both spellings exist on every filesystem before querying the declared locator.
    exact, alternate = target / 'src/m.py', target / 'src/M.py'
    if not alternate.exists():
        alternate.write_bytes(exact.read_bytes())
    assert exact.is_file() and alternate.is_file()
    # A drive prefix is refused on every system, in the graph path and in an endpoint.
    # Invalid Windows names cannot be created there; guard refusal precedes I/O.
    drive = b'edges:\n  - [A, has_req, B]\n'
    for name, raw in {'1:graph.yaml': drive, '\u00e9:graph.yaml': drive, '1:foo': b''}.items():
        if sys.platform != 'win32':
            (target / name).write_bytes(raw)
    (target / 'spec/drive.yaml').write_bytes(
        b'edges:\n  - [A, implemented_in, 1:foo]\n  - [A, implemented_in, src/m.py]\n')
    replies = both(independent, [
        query(target, 'most edges', max_edges=64),
        query(target, 'too many edges', max_edges=65),
        ('no purpose', 'relations_query', {'target_root': str(target), 'anchor': 'A'}),
        query(target, 'exact', anchor='src/m.py'),
        query(target, 'other case', anchor='src/M.py'),
        query(target, 'drive', anchor='A', graph='1:graph.yaml'),
        query(target, 'drive that is not ASCII', anchor='A', graph='\u00e9:graph.yaml'),
        query(target, 'endpoint', anchor='A', graph='spec/drive.yaml'),
    ])
    assert {name: reply['error'] and reply['error']['code'] for name, reply in replies.items()} == {
        'most edges': None, 'too many edges': 'E_SCHEMA', 'no purpose': 'E_SCHEMA', 'exact': None,
        'other case': 'E_SCHEMA', 'drive': 'E_PATH', 'drive that is not ASCII': 'E_PATH',
        'endpoint': None}
    endpoint = replies['endpoint']['data']
    assert [edge['target'] for edge in endpoint['edges']] == ['src/m.py']
    assert endpoint['notices'] == ['skipped unsafe path endpoint: 1 edge(s)']


def test_other_keys_of_a_graph_are_skipped(independent, target):
    [reply] = both(independent, [query(target, 'x', anchor='A', graph='spec/beside.yaml')]).values()
    assert [(edge['target'], edge['source_line']) for edge in reply['data']['edges']] == [('B', 11)]
    rows = []
    for number, graph in enumerate(GRAPHS_WITH_A_DOUBT):
        (target / f'spec/{number}.yaml').write_text(graph)
        rows.append(query(target, graph, anchor='A', graph=f'spec/{number}.yaml'))
    codes = {name: reply['error'] for name, reply in both(independent, rows).items()}
    assert codes == dict.fromkeys(GRAPHS_WITH_A_DOUBT, {'code': 'E_FORMAT'})


def test_relations_cursor_continuation_and_binding(independent, target):
    def page(case, **options):
        return both(independent, [query(target, case, page_size=1, **options)])[case]

    first = page('first', anchor='src/m.py')
    cursor = first['next_cursor']
    assert cursor
    assert first['data']['resolved_anchors'] == ['src/m.py::run']
    assert [edge['target'] for edge in first['data']['edges']] == ['API, \u03c0']
    second = page('second', anchor='src/m.py', cursor=cursor)
    assert second['data']['resolved_anchors'] == ['src/./m.py::other']
    assert [edge['target'] for edge in second['data']['edges']] == ["it's a target"]
    assert second['next_cursor'] is None
    assert page('different-args', cursor=cursor)['error'] == {'code': 'E_CURSOR'}

    graph = target / 'spec/graph.yaml'
    graph.write_bytes(graph.read_bytes() + b'# changed after first page\n')
    assert page('stale-graph', anchor='src/m.py', cursor=cursor)['error'] == {'code': 'E_CURSOR'}

    fresh = page('fresh', anchor='src/m.py')['next_cursor']
    assert fresh and fresh != cursor
    replacement = target / 'replacement.py'
    replacement.write_bytes(b'')
    replacement.replace(target / 'src/m.py')
    stale = page('stale-endpoint', anchor='src/m.py', cursor=fresh)
    assert stale['error'] == {'code': 'E_CURSOR'}
