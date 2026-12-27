"""Byte transcript oracle for the native core; no installed runtime is used."""
from __future__ import annotations

import json
import runpy
import subprocess
import sys
import time
from datetime import UTC, datetime

from support_mcp_native import META, REFERENCE, SCRIPT, both, request, run, still, structured, wire
from support_mcp_native import independent as independent
from support_mcp_native import native as native

VERSION, CAPABILITIES, CLIENT = (
    'io.modelcontextprotocol/' + key for key in ('protocolVersion', 'clientCapabilities',
                                                 'clientInfo'))
INITIALIZE = wire({'jsonrpc': '2.0', 'id': 0, 'method': 'initialize', 'params': {
    'protocolVersion': 'any', 'capabilities': {}, 'clientInfo': {'name': 'a', 'version': '1'}}})
UNVERSIONED = wire({'jsonrpc': '2.0', 'id': 2, 'method': 'tools/list',
                    'params': {'_meta': {'progressToken': 0}}})


def listing(meta=META, **extra):
    return wire(request(params={'_meta': meta}, **extra))


def literal(identity):
    """A frame around a number that json.dumps would rewrite."""
    return listing(id='NUMBER').replace(b'"NUMBER"', identity.encode())


def tool(name, arguments, **extra):
    return wire(request('tools/call', {'name': name, 'arguments': arguments}, **extra))


# One rule in each row: a name, the frame, and what the server says to it.
FRAMES = [
    ('list', listing(), 'result'),
    ('discover', wire(request('server/discover')), 'result'),
    ('client info', listing({**META, CLIENT: {'name': 'a', 'version': '1'}}), 'result'),
    ('client info without its fields', listing({**META, CLIENT: {}}), 'E_SCHEMA'),
    ('method that is not served', wire(request('ping')), 'E_SCHEMA'),
    ('no answer without an id', wire({'jsonrpc': '2.0', 'method': 'notifications/cancelled',
                                      'params': {'requestId': 1}}), None),
    ('initialized before initialize', wire({'jsonrpc': '2.0',
                                            'method': 'notifications/initialized'}), 'E_SCHEMA'),
    ('no metadata', b'{"jsonrpc":"2.0","id":1,"method":"tools/list"}\n', 'E_VERSION'),
    ('null metadata', listing(None), 'E_SCHEMA'),
    ('no version', listing({CAPABILITIES: {}}), 'E_SCHEMA'),
    ('no capabilities', listing({VERSION: META[VERSION]}), 'E_SCHEMA'),
    ('future version', listing({**META, VERSION: 'future'}), 'E_VERSION'),
    ('id is a string', listing(id='id'), 'result'),
    ('id is a boolean', listing(id=True), 'E_SCHEMA'),
    ('id is a float', listing(id=1.0), 'E_SCHEMA'),
    ('id is minus zero', literal('-0'), 'result'),
    ('id at the safe integer', listing(id=2 ** 53 - 1), 'result'),
    ('id above the safe integer', listing(id=2 ** 53), 'E_SCHEMA'),
    ('id is a float too large for a float', literal('1e400'), 'E_SCHEMA'),
    ('id is a float with many digits', literal('9' * 4301 + 'e-4301'), 'E_SCHEMA'),
    ('integer with 4300 digits', literal('-' + '9' * 4300), 'E_SCHEMA'),
    ('integer with 4301 digits', literal('-' + '9' * 4301), 'E_FORMAT'),
    ('leading zero', literal('00'), 'E_FORMAT'),
    ('no digit after the point', literal('1.'), 'E_FORMAT'),
    ('not a number', literal('NaN'), 'E_FORMAT'),
    ('byte order mark', b'\xef\xbb\xbf' + listing(), 'result'),
    ('not UTF-8', b'\xff\n', 'E_FORMAT'),
    ('cut short', b'{\n', 'E_FORMAT'),
    ('lone surrogate', b'"\\ud800"\n', 'E_FORMAT'),
    ('duplicate key', b'{"x":{"k":1,"k":2}}\n', 'E_FORMAT'),
    ('depth 32', b'[' * 32 + b'0' + b']' * 32 + b'\n', 'E_SCHEMA'),
    ('depth 33', b'[' * 33 + b'0' + b']' * 33 + b'\n', 'E_LIMIT'),
    ('text of 4096 bytes', wire('é' * 2048), 'E_SCHEMA'),
    ('text of 4098 bytes', wire('é' * 2049), 'E_LIMIT'),
    ('key of 4097 bytes', wire({'x' * 4097: {}}), 'E_LIMIT'),
    ('frame of 65536 bytes', b'[]' + b' ' * 65533 + b'\n', 'E_SCHEMA'),
    ('frame of 65537 bytes', b'x' * 65537 + b'\n', 'E_LIMIT'),
    ('unknown tool', tool('unknown', {}), 'E_SCHEMA'),
    ('tool name is a boolean', tool(False, {}), 'E_SCHEMA'),
    ('arguments are a list', tool('ontology_lookup', []), 'E_SCHEMA'),
    ('last frame, full and not terminated',
     listing().rstrip(b'\n').ljust(65536, b' '), 'result'),
]
LEGACY = [
    ('unversioned metadata before initialize', UNVERSIONED, 'E_SCHEMA'),
    ('initialize', INITIALIZE, 'result'),
    ('initialize again while pending', INITIALIZE, 'E_SCHEMA'),
    ('unversioned metadata while pending', UNVERSIONED, 'E_SCHEMA'),
    ('initialized', wire({'jsonrpc': '2.0', 'method': 'notifications/initialized'}), None),
    ('unversioned metadata in a session', UNVERSIONED, 'result'),
    ('call in a session', wire({'jsonrpc': '2.0', 'id': 'legacy', 'method': 'tools/call',
                                'params': {'name': 'ontology_validate', 'arguments': []}}),
     'E_SCHEMA'),
    ('versioned metadata stays modern', listing(), 'result'),
    ('future version in a session', listing({**META, VERSION: 'future'}), 'E_VERSION'),
    ('no capabilities in a session', listing({VERSION: META[VERSION]}), 'E_SCHEMA'),
    ('initialize in a session', INITIALIZE, 'E_SCHEMA'),
    ('oversized last frame, not terminated', b'x' * 65537, 'E_LIMIT'),
]


def said(raw):
    value = json.loads(raw)
    if 'error' in value:
        return value['error']['data']['code']
    error = value['result'].get('structuredContent', {}).get('error')
    return error['code'] if error else 'result'


def test_transcripts(independent):
    for table in (FRAMES, LEGACY):
        payload = b''.join(frame for _, frame, _ in table)
        answered = [(name, outcome) for name, _, outcome in table if outcome]
        replies = run(REFERENCE, payload).splitlines(), run(independent, payload).splitlines()
        for (name, outcome), expected, actual in zip(answered, *replies, strict=True):
            assert (name, said(expected)) == (name, outcome)
            assert actual == expected, name


def test_every_tool_answers_as_the_reference(independent, tmp_path):
    target, empty = tmp_path / 'target', tmp_path / 'empty'
    for relative, text in {
        '.mir/repo-profile.toml': 'slug = "test"\n',
        '.mir/ontology-map.json': json.dumps({
            'contract': {'id': 'mir.common-semantics', 'version': '1.1.0'},
            'domain': {'concepts': [{'name': 'sample', 'ref': 'source.py'}]}}),
        'spec/graph.yaml': 'edges:\n  - [REQ, implemented_in, source.py]\n',
        'source.py': 'def sample(): pass\n',
    }.items():
        (target / relative).parent.mkdir(parents=True, exist_ok=True)
        (target / relative).write_text(text)
    empty.mkdir()
    rows = [(f'{name} {root.name}', name, {'target_root': str(root), **arguments})
            for root in (target, empty)
            for name, arguments in [('ontology_validate', {}), ('ontology_lookup', {'query': 'x'}),
                                    ('ontology_impact', {'paths': ['source.py']}),
                                    ('handoff_pins', {'paths': ['source.py']}),
                                    ('relations_query', {'anchor': 'REQ',
                                                         'purpose': 'implementation'})]]
    before = datetime.now(UTC)
    replies = both(independent, rows, still)
    after = datetime.now(UTC)
    # No Git repository: the handoff reports partial evidence; an empty root has no map or graph.
    assert [name for name, value in replies.items() if value['ok']] == [
        name for name, _, _ in rows[:5] if name != 'handoff_pins target']
    observed = replies['handoff_pins target']['data']['observed_at']
    assert observed.endswith('Z') and before <= datetime.fromisoformat(observed) <= after


def test_reference_mode(native):
    reference = [*REFERENCE, '--internal-reference']
    assert run(reference, listing()) == run(native, listing())
    result = subprocess.run([*reference, 'extra'], input=listing(), capture_output=True, timeout=5)
    assert (result.returncode, result.stdout) == (2, b'')


def forwarded(tmp_path, **extra):
    """Unicode that the native tables do not know goes to the reference."""
    (tmp_path / '.mir').mkdir(exist_ok=True)
    (tmp_path / '.mir/ontology-map.json').write_text(
        '{"concepts":{"sample":{"name":"\u1c8a"}}}', encoding='utf-8')
    return tool('ontology_lookup', {'target_root': str(tmp_path), 'query': '\u1c89'}, **extra)


def test_forward_to_the_reference(native, tmp_path):
    payload = forwarded(tmp_path).rstrip(b'\n').ljust(65536, b' ')
    expected = run(REFERENCE, payload)
    assert structured(expected)['ok'] is True
    assert run(native, payload) == expected


def test_forward_reads_one_bounded_answer_for_each_request(native, tmp_path):
    answer = b'{ "jsonrpc": "2.0", "id": 1, "result": {"opaque": 1e400} }'
    child, log = tmp_path / 'child.py', tmp_path / 'requests'
    log.touch()
    child.write_text(f'''import sys, time
seen = len(open({str(log)!r}, "rb").readlines())
open({str(log)!r}, "ab").write(sys.stdin.buffer.readline())
if seen == 0: sys.stdout.write("x" * 20000)
if seen == 1: raise SystemExit(1)
if seen == 2: print("invalid")
if seen == 3: sys.stdout.buffer.write({answer!r} + b"\\n")
if seen == 4: time.sleep(60)
''')
    outcomes = ['E_LIMIT', 'E_IO', 'E_FORMAT', 'result', 'E_TIMEOUT']
    frames = [forwarded(tmp_path, id=identity) for identity in range(len(outcomes))]
    start = time.monotonic()
    replies = run([*native[:-1], str(child)], b''.join(frames) + listing()).splitlines()
    assert time.monotonic() - start < 15
    assert [said(reply) for reply in replies] == [*outcomes, 'result']
    assert replies[3] == answer, 'the bytes of the child pass unchanged'
    # The parent speaks here, not a server that has the tables: it says what the reference says.
    timed_out = json.loads(replies[4])['result']
    [reason] = timed_out['structuredContent']['data']['unknowns']
    assert timed_out['content'] == [{'type': 'text', 'text': json.dumps(
        {'code': 'E_TIMEOUT', 'unknowns': [reason]}, separators=(',', ':'))}]
    assert reason == runpy.run_path(str(SCRIPT))['TIMED_OUT']
    # Each request went out once, whole, and a failure did not stop the next one.
    assert [json.loads(line) for line in log.read_bytes().splitlines()] == [
        json.loads(frame) for frame in frames]


def test_cancel_during_call(native, tmp_path):
    slow = tmp_path / 'slow.py'
    slow.write_text(f'''import importlib.util, sys, time
spec = importlib.util.spec_from_file_location("reference", {str(SCRIPT)!r})
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
original = m.execute
def execute(*args):
    time.sleep(0.3)
    return original(*args)
m.execute = execute
m.main(reference="--internal-reference" in sys.argv)
''')
    call = forwarded(tmp_path)

    def transcript(command):
        child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE)
        child.stdin.write(call)
        child.stdin.flush()
        time.sleep(0.1)
        output, error = child.communicate(wire({
            'jsonrpc': '2.0', 'method': 'notifications/cancelled',
            'params': {'requestId': 1}}) + listing(), timeout=15)
        assert child.returncode == 0 and not error
        return output
    replies = transcript([*native[:-1], str(slow)])
    assert [said(reply) for reply in replies.splitlines()] == ['result', 'result']
    assert replies == transcript([*REFERENCE[:-1], str(slow)])


def test_broken_pipe(native):
    for command in (native, [sys.executable, '-I', '-B', '-u', str(SCRIPT)]):
        child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE)
        child.stdout.close()
        child.stdin.write(listing())
        child.stdin.close()
        assert child.wait(timeout=5) == 0
        assert child.stderr.read() == b''
