"""Cells of the frozen B33 checker record that no other test of the live script holds.

The whole record is replayed by `plugin_b33_ontology_check`; the copies of the script are
byte-identical (`test_mir_mcp_package.py`), so one of them is enough here.
"""
import contextlib
import hashlib
import importlib.util
import io
import json
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / 'plugins/mir-core/skills/ontology/scripts/ontology_check.py'
FIXTURE = ROOT / 'native/handoff-packet/tests/fixtures/w2/b33-ontology-check.json'
def load():
    spec = importlib.util.spec_from_file_location('ontology_check', SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module
M = load()
def clean(value, tmp):
    if isinstance(value, str):
        value = value.replace(str(tmp), '<tmp>').replace(str(tmp.parent), '<parent>')
        if len(value) > 240:
            return {'length': len(value), 'sha256': hashlib.sha256(value.encode()).hexdigest(),
                    'first': value[:120], 'last': value[-120:]}
    if isinstance(value, (list, tuple)):
        return [clean(v, tmp) for v in value]
    if isinstance(value, dict):
        return {k: clean(v, tmp) for k, v in value.items()}
    return value
def observe(case, tmp):
    try:
        return {'value': clean(case(tmp), tmp)}
    except Exception as exc:  # noqa: BLE001 - freeze reference exception class and message
        return {'error': [type(exc).__name__, str(exc).replace(str(tmp), '<tmp>')]}
def matrix(tmp, values, call):
    return [observe(lambda tmp, v=v: call(v), tmp) for v in values]
def setup(tmp):
    (tmp / '.mir').mkdir(exist_ok=True)
    for name, text in [('a.py', 'def alpha():\n    pass\n'), ('a.md', '# Alpha\n'),
                       ('.mir/repo-profile.toml', 'slug = "sample"\n')]:
        (tmp / name).write_text(text, encoding='ascii')
    contract = dict(schema='mir-semantic-contract/v1', contract_id='sample', version='1.1.0',
                    rules=[{'id': 'r'}], concepts=[{'id': 'c'}],
                    relations=[dict(id='rel', **{'from': ['c'], 'to': ['*']})],
                    error_cases=[dict(id='e', rules=['r'])], axes={'state': {'values': {'ok': ''}}},
                    mapping=dict(required_keys=['namespace'],
                                 knowledge_supply_values=['connected']))
    mapping = dict(schema='mir-semantic-mapping/v1', namespace='sample',
                   contract=dict(id='sample', version='1.1.0', version_range='>=1.0.0 <2.0.0'),
                   canonical_index=['a.py'], concepts={'c': {'status': 'mapped', 'local':
                   [{'name': 'alpha', 'ref': 'a.py#alpha'}]}}, vocabularies=[dict(name='v',
                   ref='a.md', values={'ready': {'state': 'ok'}})],
                   relations=[dict(local='r', common='rel', **{'from': ['c'], 'to': '*'})],
                   domain=dict(concepts=[{'ref': 'a.py'}], relations=[{'ref': 'a.py'}],
                               invariants=[{'ref': 'a.py', 'check': 'a.py:2'}, {'ref': 'a.md'}]),
                   questions=[dict(id='q', question='alpha sample', evidence=['a.py', 'absent'])],
                   error_cases=[dict(id='e', status='covered', check='a.py#alpha')],
                   knowledge_supply=dict(memory_keeper='connected', binding='resident_stdio'),
                   entrypoints=[{'ref': 'a.py'}])
    for name, data in [('contract.json', contract), ('.mir/ontology-map.json', mapping)]:
        (tmp / name).write_text(json.dumps(data, ensure_ascii=True), encoding='ascii')
    return contract, mapping
def refs(tmp):
    setup(tmp)
    (tmp / 'escape').symlink_to(tmp.parent)
    (tmp / 'loop').symlink_to('loop')
    checker = M.Checker(None)
    values = [None, '', '/abs', 'C:\\abs', 'C:rel', 'a\\b', '../x', 'escape', 'absent',
              '.', 'a.py', 'a.py#alpha', 'a.py#missing', 'a.py:0', 'a.py:99', 'a.md:1']
    result = matrix(tmp, values, lambda ref: str(checker.covered_check(ref, '/r', tmp)))
    checker.refs([{'ref': 'a.py'}, 'a.md'], '/refs', tmp)
    return [result, checker.errors, checker.warnings, sorted(checker.checked_refs),
            M.impact({'canonical_index': ['loop']}, tmp, ['loop'])]
def symbols(tmp):
    rows = [(s, t, n) for s in ['.md', '.markdown', '.mdx', '.json', '.py', '.rs', '.js',
            '.ts', '.go', '.kt', '.kts', '.dart', '.toml', '.sh', '.bash', '.zsh', '.txt']
            for t in ['# Alpha\n# Alpha\n```\n# Hidden\n```\n<!-- # Secret -->',
                      'pub fn alpha() {}\nalpha = 1\n[alpha]\nfunction alpha() {',
                      '/* fun hidden() */\n// fun secret()\nfun alpha() {}',
                      '{"a/b": [{"~x": 0}], "alpha": {}}', '{bad', 'test("alpha", x)']
            for n in ['', 'alpha', 'pkg.alpha', 'alpha-1', 'hidden', 'secret', '/a~1b/0/~0x',
                      '/a~1b/00', '/bad~2']]
    return matrix(tmp, rows, lambda row: M.resolves_symbol(row[1], row[2], row[0])) + matrix(
        tmp, [None, lambda text: json.loads(text)],
        lambda validate: M.resolves_symbol('{bad', 'alpha', '.json', validate))
def fake_git(tmp, action, state='ok'):
    calls = []
    def run(argv, **kwargs):
        calls.append([argv, kwargs])
        if state == 'timeout':
            raise M.subprocess.TimeoutExpired('git', kwargs.get('timeout', 5))
        if state == 'oserror':
            raise OSError('blocked')
        out = (b'a.py\0old\0' if 'diff' in argv else
               b'abc\n' if 'rev-parse' in argv or 'log' in argv else b'')
        return SimpleNamespace(returncode=int(state == 'fail'), stdout=out, stderr=b'bad\xff\n')
    def diff(argv, root):
        return run(argv, capture_output=True, check=False, timeout=10)
    with (mock.patch.object(M.subprocess, 'run', side_effect=run),
          mock.patch.object(M, 'worktree_diff', side_effect=diff)):
        value = observe(lambda tmp: action(), tmp)
    return [value, calls]
def pins(tmp, state):
    setup(tmp)
    report = dict.fromkeys(['mapping_path', 'mapping_version', 'mapping_sha256', 'contract_id',
                            'contract_version', 'contract_sha256'], None)
    with mock.patch.object(M, 'datetime') as clock:
        clock.now.return_value.isoformat.return_value = 'fixed'
        return fake_git(tmp, lambda: M.handoff_pins(tmp, ['a.py', 'absent'], report), state)
def cli(tmp, args):
    setup(tmp)
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err), \
            mock.patch.object(sys, 'argv', ['ontology_check.py']), \
            mock.patch.object(M, 'datetime') as clock:
        clock.now.return_value.isoformat.return_value = 'fixed'
        def invoke():
            try:
                return M.main([*args, '--contract', str(tmp / 'contract.json')])
            except SystemExit as exc:
                return exc.code
        result = fake_git(tmp, invoke)
    return [result, out.getvalue(), err.getvalue()]
STATES = ['ok', 'fail', 'timeout', 'oserror']
CASES = {
    'refs': refs, 'symbols': symbols,
    'version': lambda tmp: matrix(tmp, [None, 1, '', '01.0.0', '1.2.3', '1.2.3-01',
                                        '1.2.3-a.2+build', '1.2.3-0'], M.version_key),
    'helpers': lambda tmp: [M.pointer('/a', '~x/y'), M.ref_path('a.py:3#x'),
                            M.touches('./a', ['a/b']),
                            matrix(tmp, ['0', '-1', '1', 'bad', '1.5'], M.positive_int)],
    'git': lambda tmp: matrix(tmp, STATES, lambda s: fake_git(tmp, lambda: M.changed_paths(
        SimpleNamespace(paths=None, git_diff='HEAD'), tmp), s)),
    'pins': lambda tmp: matrix(tmp, STATES, lambda s: pins(tmp, s)),
    'paths': lambda tmp: matrix(tmp, [(['a', './a', 'z'], None), (['../a'], None),
        ([str(tmp / 'a')], None), (['/outside'], None), (None, '-bad')],
        lambda v: M.changed_paths(SimpleNamespace(paths=v[0], git_diff=v[1]), tmp)),
    'main': lambda tmp: matrix(tmp, [['contract'], ['mapping', '--handoff', 'a.py'],
        ['mapping', '--json'], ['impact', '--paths', 'a.py', '--strict'],
        ['impact', '--git-diff', '--json'], ['lookup', 'alpha'], ['lookup', 'alpha', '--json'],
        ['lookup', 'alpha', '--limit', '0'], [], ['unknown']],
        lambda args: cli(tmp, args if args in (['contract'], []) else [*args, '--repo', str(tmp)])),
}


def test_live_script_matches_its_frozen_cells(tmp_path):
    records = json.loads(FIXTURE.read_text(encoding='ascii'))
    for name, case in CASES.items():
        root = tmp_path / name
        root.mkdir()
        assert observe(case, root) == records[name], name
