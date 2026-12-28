"""Byte-for-byte native ontology oracles; no answer comes from the Python reference."""
from __future__ import annotations

import json
import sys

from support_mcp_native import ROOT, ask, both
from support_mcp_native import independent as independent
from support_mcp_native import native as native

VALIDATE, LOOKUP, IMPACT = 'ontology_validate', 'ontology_lookup', 'ontology_impact'
SAMPLE = {
    'contract': {'id': 'mir.common-semantics', 'version': '1.1.0'},
    'domain': {'concepts': [
        {'name': 'sample first', 'ref': 'source.py'},
        {'name': 'sample second', 'ref': 'missing.txt'},
        {'label': 'sample third', 'ref': 'check.json#sample'},
    ], 'invariants': [{'name': 'sample invariant', 'ref': 'source.py'}]},
    'questions': [{'label': 'sample question', 'evidence': ['source.py', 'source.py']}],
}


class Table:
    """Requests with a directory for each map; one server run answers all of them."""

    def __init__(self, base):
        self.base, self.rows, self.codes = base, [], {}

    def target(self, name, mapping, files=None):
        root = self.base / name
        raw = mapping if isinstance(mapping, bytes) else json.dumps(mapping).encode()
        for relative, text in {
            '.mir/repo-profile.toml': 'slug = "fixture"\n', '.mir/ontology-map.json': raw,
            'source.py': 'def sample():\n    pass\n', 'check.json': '{"sample": true}\n',
            **(files or {}),
        }.items():
            (root / relative).parent.mkdir(parents=True, exist_ok=True)
            (root / relative).write_bytes(text if isinstance(text, bytes) else text.encode())
        return root

    def add(self, name, code, root, tool, **arguments):
        self.codes[name] = code
        self.rows.append((name, tool, {'target_root': str(root), **arguments}))

    def answers(self, command):
        replies = both(command, self.rows)
        for name, code in self.codes.items():
            assert (name, (replies[name]['error'] or {}).get('code')) == (name, code)
        return {name: reply['data'] for name, reply in replies.items()}


def number(digits):
    return b'{"concepts":{"sample":{"name":"sample","value":' + b'9' * digits + b'}}}'


def test_ontology_refusals(independent, tmp_path):
    table = Table(tmp_path)
    plain = table.target('plain', SAMPLE)
    for name, code, tool, arguments in [
        ('page size 0', 'E_SCHEMA', VALIDATE, {'page_size': 0}),
        ('page size 65', 'E_SCHEMA', VALIDATE, {'page_size': 65}),
        ('page size is a boolean', 'E_SCHEMA', VALIDATE, {'page_size': True}),
        ('empty cursor', 'E_SCHEMA', VALIDATE, {'cursor': ''}),
        ('unknown argument', 'E_SCHEMA', VALIDATE, {'query': 'x'}),
        ('unknown scope', 'E_SCHEMA', VALIDATE, {'scope': 'unknown'}),
        ('empty query', 'E_SCHEMA', LOOKUP, {'query': ''}),
        ('limit 17', 'E_SCHEMA', LOOKUP, {'query': 'x', 'limit': 17}),
        ('no paths', 'E_SCHEMA', IMPACT, {'paths': []}),
        ('a path twice', 'E_SCHEMA', IMPACT, {'paths': ['x', 'x']}),
        ('a path is a boolean', 'E_SCHEMA', IMPACT, {'paths': [False]}),
        ('cursor of nothing', 'E_CURSOR', LOOKUP, {'query': 'x', 'cursor': 'invalid'}),
    ]:
        table.add(name, code, plain, tool, **arguments)
    for name, code, mapping in [
        ('no map', 'E_IO', b''),
        ('map is cut short', 'E_FORMAT', b'{'),
        ('map is a list', 'E_FORMAT', b'[]'),
        ('contract is a list', 'E_FORMAT', b'{"contract":[]}'),
        ('contract version is a number', 'E_FORMAT', b'{"contract":{"version":1}}'),
        ('map with a duplicate key', 'E_FORMAT', b'{"a":1,"a":2}'),
        ('map is not UTF-8', 'E_IO', b'\xff'),
        ('integer with 4300 digits', None, number(4300)),
        ('integer with 4301 digits', 'E_FORMAT', number(4301)),
        ('depth goes before digits', 'E_LIMIT',
         b'{"value":' + b'[' * 32 + b'9' * 4301 + b']' * 32 + b'}'),
        ('reference outside', 'E_PATH', b'{"domain":{"concepts":[{"ref":"../outside"}]}}'),
        ('match over the envelope', 'E_LIMIT', {'domain': {'concepts': [{
            'name': 'sample', 'evidence': [f'source.py#{"x" * 200}{i}' for i in range(100)]}]}}),
    ]:
        table.add(name, code, table.target(name, mapping), LOOKUP, query='sample')
    (tmp_path / 'no map/.mir/ontology-map.json').unlink()
    guarded = table.target('profile', SAMPLE, {
        '.mir/repo-profile.toml': 'slug="fixture"\nprotected_paths=["source.py"]\n'})
    table.add('protected path of the call', 'E_PROTECTED', guarded, IMPACT, paths=['source.py'])
    table.add('protected map', 'E_PROTECTED', table.target('protected map', SAMPLE, {
        '.mir/repo-profile.toml': 'slug="fixture"\nprotected_paths=[".mir/ontology-map.json"]\n'}),
        LOOKUP, query='sample')
    for digits, code in {4300: None, 4301: 'E_FORMAT'}.items():
        root = table.target(f'json {digits}', SAMPLE, {
            'check.json': b'{"sample":true,"value":' + b'9' * digits + b'}'})
        table.add(f'symbol file with {digits} digits', code, root, VALIDATE)
    if sys.platform != 'win32':
        linked = table.target('linked', SAMPLE) / '.mir/ontology-map.json'
        linked.rename(tmp_path / 'outside.json')
        linked.symlink_to(tmp_path / 'outside.json')
        table.add('map is a link', 'E_PATH', linked.parents[1], VALIDATE)
    table.answers(independent)


def test_ontology_validate(independent, tmp_path):
    table = Table(tmp_path)
    contract = json.loads((ROOT / 'plugins/mir-mcp/ontology/references/common-contract.json')
                          .read_text(encoding='utf-8'))
    valid = {
        'schema': 'mir-semantic-mapping/v1',
        'contract': {'id': contract['contract_id'], 'version': contract['version'],
                     'version_range': '>=1.0.0 <2.0.0'},
        'namespace': '\ud55c\uae00', 'canonical_index': ['source.py'],
        'concepts': {item['id']: {'status': 'not_applicable', 'reason': 'fixture'}
                     for item in contract['concepts']},
        'vocabularies': [], 'relations': [],
        'domain': {'concepts': [], 'relations': [], 'invariants': []},
        'questions': [{'id': f'q{i}', 'question': 'sample?', 'evidence': ['source.py']}
                      for i in range(3)],
        'error_cases': [], 'knowledge_supply': {'memory_keeper': 'not_connected'},
        'entrypoints': ['source.py'],
    }
    broken = {
        **valid, 'schema': False, 'canonical_index': [None, {'ref': 'source.py'}],
        'concepts': {'Concept': {'status': 'mapped', 'local': [None]}},
        'relations': [{'common': [], 'local': '', 'from': [], 'to': '*'},
                      {'common': 'realized_by', 'local': 'x', 'from': [], 'to': []}],
        'vocabularies': [{'name': '', 'ref': 'source.py', 'values': {
            'a': {'unknown': 'bad'}, 'b': {}, 'c': {'local_only': '', 'x': 'y'},
            'd': {'epistemic': 'bad'}}}],
        'questions': [None, {'id': '', 'question': '', 'evidence': []}],
        'domain': {'invariants': [{'ref': 'check.json#sample', 'check': 'source.py:99'}]},
        'error_cases': [{'id': 'unknown', 'status': 'covered', 'check': 'missing.txt'}],
        'knowledge_supply': {'memory_keeper': 'connected', 'binding': 'wrong'},
    }
    profile = {'.mir/repo-profile.toml': 'slug="\ud55c\uae00"\n'}
    root = table.target('valid', valid, profile)
    table.add('valid', None, root, VALIDATE)
    table.add('contract', None, table.target('sample', SAMPLE), VALIDATE, scope='contract')
    table.add('broken', None, table.target('broken', broken), VALIDATE, scope='mapping',
              page_size=64)
    versions = {
        'older': ('1.0.0', '>=1.0.0 <2.0.0', '/contract/version'),
        'newer': ('1.2.0', '>=1.0.0 <2.0.0', '/contract/version'),
        'release candidate': ('1.1.0-rc.1', '>=1.0.0 <2.0.0', '/contract/version'),
        'outside its range': ('1.1.0', '>=2.0.0 <3.0.0', '/contract/version_range'),
        'over 64 bits': ('18446744073709551616.1.0', '>=1.0.0 <2.0.0', '/contract/version'),
        'candidate over 64 bits': ('1.1.0-18446744073709551616', '>=1.0.0 <2.0.0',
                                   '/contract/version'),
    }
    for name, (version, span, _) in versions.items():
        declared = {**valid['contract'], 'version': version, 'version_range': span}
        table.add(name, None, table.target(name, {**valid, 'contract': declared}, profile),
                  VALIDATE)
    table.add('digest and concepts', None, table.target('digest', {
        **valid, 'concepts': [], 'contract': {**valid['contract'], 'sha256': 'wrong'}}, profile),
        VALIDATE, page_size=64)
    data = table.answers(independent)
    pointers = {name: {finding['pointer'] for finding in value['findings']}
                for name, value in data.items()}
    assert data['valid']['valid'] is data['contract']['valid'] is True
    assert not pointers['valid']
    assert {'/schema', '/namespace', '/canonical_index/0', '/concepts/Evidence',
            '/concepts/Concept/local/0/name', '/relations/0/common', '/relations/1/from',
            '/vocabularies/0/values/a/unknown', '/vocabularies/0/values/c',
            '/vocabularies/0/values/d/epistemic', '/questions',
            '/questions/0/id', '/domain/concepts', '/domain/invariants/0/check',
            '/error_cases/0/id', '/error_cases/0/check', '/knowledge_supply/binding',
            } <= pointers['broken']
    for name, (*_, pointer) in versions.items():
        assert pointer in pointers[name], name
    assert {'/contract/sha256', '/concepts'} <= pointers['digest and concepts']


# A path, its text, a symbol, and whether the symbol is declared there.
SYMBOLS = [
    ('a.md', '<!-- # Hidden -->\n# Title\n# Title\n', 'title-1', True),
    ('b.md', '~~~\n# Hidden\n~~~\n# Visible\n', 'hidden', False),
    ('c.md', 'first\u2028# Heading\n', 'heading', True),
    ('code.kt', '// fun sample()\n@Example\nprivate fun sample() {}', 'scope.sample', True),
    ('code.dart', '/*\nclass thing {}\n*/\nclass things {}', 'thing', False),
    ('thing.sh', 'run ( )\n{ echo ok; }', 'run', True),
    ('config.toml', '[[\nsection\n]] # a comment', 'section', True),
    ('a.js', 'const sample$extra = 1\nsample == 4', 'sample', False),
    ('b.js', 'test("sample", f);', 'sample', True),
    ('a.py', 'def sample(): pass\n', '', False),
]
# A number in the map, a query, and how many of its words the number holds.
NUMBERS = [('1e-7', '1e 07', 2), ('1e16', '1e 16', 2), ('1e15', '1000000000000000 0', 2),
           ('1.234567890123456789', '2345678901234567', 1), ('-1e9999', 'infinity', 1),
           (str(2 ** 80), str(2 ** 80), 1)]


def test_ontology_lookup_and_impact(independent, tmp_path):
    table = Table(tmp_path)
    plain = table.target('plain', SAMPLE)
    table.add('order', None, plain, LOOKUP, query='SAMPLE_first', limit=16)
    table.add('no words', None, plain, LOOKUP, query='!!!')
    unicode = table.target('unicode', {'concepts': {'\ud55c\uae00': {'name': 'x'}, 'b': {
        'name': 'Stra\u00dfe'}, 'c': {'name': 'x\u00b2'}}})
    for query in ('\ud55c\uae00', 'STRASSE', 'X\u00b2'):
        table.add(query, None, unicode, LOOKUP, query=query, limit=1)
    numbers = table.target('numbers', b'{"concepts":{%s}}' % b','.join(
        b'"n%d":{"value":%s}' % (index, text.encode()) for index, (text, *_) in enumerate(NUMBERS)))
    for text, query, _ in NUMBERS:
        table.add(text, None, numbers, LOOKUP, query=query, limit=1)

    table.add('affected', None, plain, IMPACT, paths=['source.py', 'check.json'])
    table.add('map changed', None, plain, IMPACT, paths=['.mir/ontology-map.json'])
    table.add('declared check', None, table.target('declared', {
        'domain': {'invariants': [{'ref': 'src', 'check': 'test_sample.py'}]},
        'error_cases': [{'status': 'covered', 'check': 'test_sample.py'}],
    }, {'test_sample.py': 'def test_sample(): pass\n', 'src/source.py': 'sample = True\n'}),
        IMPACT, paths=['src/source.py'])
    table.add('covered lines', None, table.target('lines', {'domain': {'invariants': [
        {'ref': 'source.py', 'check': f'source.py{line}'}
        for line in ('#sample', ':\u0660\u0662', ':\u0660\u0663', ':18446744073709551616')]}}),
        IMPACT, paths=['source.py'])
    table.add('symbols', None, table.target('symbols', {'domain': {'invariants': [
        {'ref': f'{path}#{symbol}'} for path, _, symbol, _ in SYMBOLS]}},
        {path: text for path, text, *_ in SYMBOLS}), IMPACT, paths=['a.md'])
    table.add('finite numbers', None, table.target('finite', (
        b'{"domain":{"invariants":[{"ref":{"numbers":[-0.000e-4,1e-7,1e16]},'
        b'"evidence":["source.py"]}]}}')), IMPACT, paths=['source.py'])
    data = table.answers(independent)

    assert [match['label'] for match in data['order']['matches'][:3]] == [
        'sample first', 'sample second', 'sample third']
    assert data['no words']['matches'] == []
    assert [data[query]['matches'][0]['pointer'] for query in (
        '\ud55c\uae00', 'STRASSE', 'X\u00b2')] == ['/concepts/\ud55c\uae00', '/concepts/b',
                                                 '/concepts/c']
    assert [(match['pointer'], match['score']) for text, *_ in NUMBERS
            for match in data[text]['matches']] == [
        (f'/concepts/n{index}', score) for index, (*_, score) in enumerate(NUMBERS)]
    assert [entry['pointer'] for entry in data['affected']['affected_entries']] == [
        '/domain/concepts/0', '/domain/concepts/2', '/domain/invariants/0', '/questions/0']
    assert data['affected']['undeclared_check_links'] and data['affected']['stale_refs']
    assert (data['affected']['revalidate'], data['map changed']['revalidate']) == (False, True)
    assert data['map changed']['affected_entries'] == []
    declared = data['declared check']
    assert declared['checks_to_run'] == ['test_sample.py']
    assert declared['undeclared_check_links'] == declared['stale_refs'] == []
    assert [ref['pointer'] for ref in data['covered lines']['stale_refs']] == [
        f'/domain/invariants/{index}/check' for index in (2, 3)]
    assert [ref['pointer'] for ref in data['symbols']['stale_refs']] == [
        f'/domain/invariants/{index}/ref' for index, row in enumerate(SYMBOLS) if not row[3]]
    assert data['finite numbers']['undeclared_check_links'] == [
        {'pointer': '/domain/invariants/0', 'ref': {'numbers': [-0.0, 1e-7, 1e16]}}]


def test_a_match_without_a_name_is_called_by_its_words(independent, tmp_path):
    table = Table(tmp_path)
    root = table.target('words', {
        'questions': [{'id': 'Q1', 'question': 'Who owns the sample?', 'evidence': ['source.py']}],
        'domain': {'invariants': [{'id': 'INV-SAMPLE', 'ref': 'source.py'},
                                  {'rule': 'The sample stays.', 'ref': 'source.py'}],
                   'concepts': [{'name': 7, 'ref': 'sample.py'}]}})
    table.add('labels', None, root, LOOKUP, query='sample', limit=16)
    matches = table.answers(independent)['labels']['matches']
    labels = {match['pointer']: match['label'] for match in matches}
    assert labels == {
        '/questions/0': 'Who owns the sample?', '/domain/invariants/0': 'INV-SAMPLE',
        '/domain/invariants/1': 'The sample stays.', '/domain/concepts/0': '/domain/concepts/0'}


def test_a_protected_reference_is_hidden_and_the_rest_answers(independent, tmp_path):
    table = Table(tmp_path)
    secret = 'DO_NOT_DISCLOSE_SENTINEL'
    root = table.target('guarded', {
        'contract': {'id': 'mir.common-semantics', 'version': '1.1.0'},
        'domain': {
            'concepts': [{'name': 'open sample', 'ref': 'source.py'},
                         {'name': 'closed sample', 'ref': 'private/a.py#hidden_name'},
                         {'name': 'other', 'ref': 'private/b.py', 'evidence': ['private/a.py:3']}],
            'invariants': [{'name': 'mixed sample', 'ref': 'source.py',
                            'check': 'private/a.py#hidden_name'}]},
        'error_cases': [{'case': 'x', 'status': 'covered', 'check': 'private/a.py#hidden_case'},
                        {'case': 'y', 'status': 'covered', 'check': 'private/b.py'}]},
        {'private/a.py': secret, 'private/b.py': secret,
         '.mir/repo-profile.toml': 'slug="fixture"\nprotected_paths=["private/**"]\n'})
    table.add('lookup', None, root, LOOKUP, query='sample', limit=16)
    table.add('its words', None, root, LOOKUP, query='private hidden', limit=16)
    table.add('impact', None, root, IMPACT, paths=['source.py'])
    table.add('validate', None, root, VALIDATE, scope='mapping', page_size=64)
    data = table.answers(independent)
    assert {match['label']: match['refs'] for match in data['lookup']['matches']} == {
        'open sample': ['source.py'], 'closed sample': ['[protected1]'],
        'mixed sample': ['source.py', '[protected1]']}
    assert data['its words']['matches'] == []
    impact = data['impact']
    assert [entry['refs'] for entry in impact['affected_entries']] == [
        ['source.py'], ['source.py', '[protected1]']]
    # One path has one mark: the case with the same check still belongs to the invariant.
    assert impact['checks_to_run'] == ['[protected1]'] and impact['stale_refs'] == []
    findings = data['validate']['findings']
    hidden = [f['pointer'] for f in findings if f['code'] == 'W_PROTECTED']
    assert sorted(hidden) == sorted([
        '/domain/concepts/1/ref', '/domain/concepts/2/ref', '/domain/concepts/2/evidence/0',
        '/domain/invariants/0/check', '/error_cases/0/check', '/error_cases/1/check'])
    shown = json.dumps(data)
    assert secret not in shown and 'private' not in shown and 'hidden' not in shown


def test_a_refusal_of_a_map_says_what_to_do(independent, tmp_path):
    table = Table(tmp_path)
    expected = {
        'no map': ('E_IO', b'{}', 'has no map'),
        'no JSON': ('E_FORMAT', b'{', 'the form that this tool reads'),
        'protected map': ('E_PROTECTED', b'{}', 'Ask about another path'),
    }
    for name, (code, mapping, _) in expected.items():
        root = table.target(name, mapping)
        if name == 'no map':
            (root / '.mir/ontology-map.json').unlink()
        if name == 'protected map':
            (root / '.mir/repo-profile.toml').write_text('protected_paths=[".mir/*-map.json"]\n')
        table.add(name, code, root, LOOKUP, query='x')
    raw = ask(independent, table.rows)
    data = table.answers(independent)
    for name, (code, _, words) in expected.items():
        [reason] = data[name]['unknowns']
        assert words in reason and '.env' not in reason
        text = json.loads(raw[name])['result']['content'][0]['text']
        assert json.loads(text) == {'code': code, 'unknowns': [reason]}


def test_a_refusal_of_the_pins_does_not_speak_of_a_missing_map(independent, tmp_path):
    table = Table(tmp_path)
    table.add('no root', 'E_IO', tmp_path / 'no root', 'handoff_pins', paths=['a.txt'])
    [reason] = table.answers(independent)['no root']['unknowns']
    assert 'Check the path' in reason and 'has no map' not in reason


def test_ontology_pages(independent, tmp_path):
    table = Table(tmp_path)
    plain = table.target('plain', SAMPLE)
    tools = {VALIDATE: {}, LOOKUP: {'query': 'sample'}, IMPACT: {'paths': ['source.py']}}

    def pages(rows):
        return both(independent, [(name, tool, {'target_root': str(root), 'page_size': 1, **extra})
                                  for name, tool, root, extra in rows])

    first = pages([(tool, tool, plain, extra) for tool, extra in tools.items()])
    cursors = {tool: reply['next_cursor'] for tool, reply in first.items()}
    second = pages([(tool, tool, plain, {**extra, 'cursor': cursors[tool]})
                    for tool, extra in tools.items()])
    for tool in tools:
        assert second[tool]['ok'] and second[tool]['data'] != first[tool]['data'], tool
    changed = pages([('size', LOOKUP, plain, {
        **tools[LOOKUP], 'page_size': 2, 'cursor': cursors[LOOKUP]})])
    (plain / '.mir/ontology-map.json').write_text('{}')
    changed |= pages([(tool, tool, plain, {**extra, 'cursor': cursors[tool]})
                      for tool, extra in tools.items()])
    assert {name: reply['error'] for name, reply in changed.items()} == dict.fromkeys(
        ('size', *tools), {'code': 'E_CURSOR'})

    # The page is cut before its numbers are written: a bad one refuses only its own page.
    # A page over the limit of the envelope shrinks and goes on.
    big = {'domain': {'invariants': [
        {'ref': {'padding': ['x' * 4000] * 3}, 'evidence': ['source.py']},
        {'ref': {'padding': 'x' * 4000, 'number': 'NUMBER'}, 'evidence': ['source.py']}]}}
    roots = {text: table.target(text, json.dumps(big).replace('"NUMBER"', text).encode())
             for text in ('1e9999', '0.0')}
    size = pages([(f'{text} {size}', IMPACT, root, {**tools[IMPACT], 'page_size': size})
                  for text, root in roots.items() for size in (1, 2)])
    assert size['1e9999 1']['ok'] and size['1e9999 2']['error'] == {'code': 'E_FORMAT'}
    assert size['0.0 2']['data'] == size['0.0 1']['data'] and size['0.0 2']['next_cursor']
