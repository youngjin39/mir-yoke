"""Frozen policy CLI bytes, production pin routing, and shared library coverage."""
from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import re
import runpy
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parents[1]
SUPPORT = runpy.run_path(str(ROOT / 'tests/test_executor_query_native_parity.py'))
binary = SUPPORT['binary']
install_pin = SUPPORT['install_pin']

GOLDEN = json.loads((ROOT / 'native/handoff-packet/tests/fixtures/g6/policy-cli.json').read_text())
_ORACLE = {}


def stream_expectation(data, *, platform=os.name):
    return data.replace(b'\n', b'\r\n') if platform == 'nt' else data


def frozen_expectation(value, tmp, repo, *, platform=os.name):
    if platform == 'nt':
        # Frozen paths below a token are POSIX-spelled; Windows prints the native form.
        value = re.sub(r'\$\{(?:TMP|REPO)\}[^;"\n]*',
                       lambda match: match.group().replace('/', '\\'), value)
    return stream_expectation(
        value.replace('${TMP}', tmp).replace('${REPO}', repo).encode(), platform=platform)


REFUSAL = (b'', stream_expectation(
    b'[mir policy] unsupported native policy input or environment; no routing result\n'), 2)
UNAVAILABLE = (b'', stream_expectation(
    b'[mir policy] pinned native policy resolver unavailable or incompatible; '
    b'no routing result\n'), 2)


@pytest.fixture(autouse=True)
def frozen_oracle(request, tmp_path, monkeypatch):
    records = GOLDEN['cases'].get(request.node.nodeid, [])
    cursor = 0
    monkeypatch.setitem(_ORACLE, 'request', request)

    def expected(home, argv, environment=None, cwd=None):
        nonlocal cursor

        def normalize(value):
            value = value.replace(str(tmp_path), '${TMP}')
            for root in (_ORACLE.get('repository'), ROOT):
                value = value.replace(str(root), '${REPO}') if root else value
            if value.startswith(('${TMP}', '${REPO}')):
                value = value.replace(os.sep, '/')
            return value

        files = {}
        for path in sorted(tmp_path.rglob('*')):
            if path.is_file() and '.mir/bin' not in path.relative_to(tmp_path).as_posix() and (
                path.parent.name == 'config' or path.name in (
                    'empty.json', 'override.toml', 'overlay.json', 'sub-agent-policy.json')):
                files[path.relative_to(tmp_path).as_posix()] = normalize(
                    path.read_text(encoding='utf-8'))
        inputs = {'argv': [normalize(arg) for arg in argv],
                  'environment': {key: normalize(value)
                                  for key, value in (environment or {}).items()},
                  'cwd': normalize(str(cwd or home)), 'files': files}
        assert cursor < len(records), 'Missing frozen oracle for ' + request.node.nodeid
        record = records[cursor]
        cursor += 1
        assert inputs == {key: value for key, value in record.items()
                          if key not in ('expected', 'captured', 'reasoning')}
        output = record['expected']
        def expand(value):
            return frozen_expectation(value, str(tmp_path), str(ROOT))

        return expand(output['stdout']), expand(output['stderr']), output['exit']

    monkeypatch.setitem(_ORACLE, 'expected', expected)
    failures = request.session.testsfailed
    yield
    if request.session.testsfailed == failures:
        assert cursor == len(records), 'Frozen oracle calls were removed or reordered'


@pytest.fixture(scope='module')
def account_binary():
    """POSIX has no CLI override for getpwuid; use the public query account seam.

    This crate example replaces only account discovery, not query parsing/resolution.
    Cases that name an existing file still execute the production CLI binary.
    """
    crate = ROOT / 'native/handoff-packet'
    command = ['cargo', 'build', '--release', '--locked', '--example', 'g6_policy_account']
    if os.environ.get('MIR_HANDOFF_CARGO_OFFLINE') == '1':
        command.append('--offline')
    subprocess.run(command, cwd=crate, check=True)
    target = Path(os.environ.get('CARGO_TARGET_DIR', 'target'))
    if not target.is_absolute():
        target = crate / target
    return target / 'release/examples' / ('g6_policy_account' + ('.exe' if os.name == 'nt' else ''))


@pytest.fixture
def home(tmp_path, binary):
    root = tmp_path / 'provider home'
    package = root / 'tools/mir_executor'
    package.mkdir(parents=True)
    for name in ('__init__.py', 'entrypoint.py', 'policy.py'):
        shutil.copy2(ROOT / 'tools/mir_executor' / name, package / name)
    for name in ('__init__.py', '__main__.py', 'cli/__init__.py',
                 'cli/__main__.py', 'cli/policy.py'):
        target = root / 'src/mir' / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / 'src/mir' / name, target)
    install_pin(binary, root)
    (root / 'empty.json').write_text('{}', encoding='utf-8')
    rendered = root / 'account-home/.mir/model-routing/sub-agent-policy.json'
    rendered.parent.mkdir(parents=True)
    rendered.write_text(json.dumps({'routing': {'default': {
        'model': 'account-model', 'reasoning_effort': 'high'}}}), encoding='utf-8')
    return root


def invoke(home, argv, *, binary=None, frozen=False, environment=None, cwd=None,
           child_environment=None):
    environment = {'HOME': str(home / 'account-home'),
                   'USERPROFILE': str(home / 'account-home'), **(environment or {})}
    if frozen:
        return _ORACLE['expected'](home, argv, environment, cwd)
    env = dict(os.environ, PYTHONUTF8='1', PYTHONDONTWRITEBYTECODE='1',
               PYTHONPATH=os.pathsep.join((str(home / 'src'), str(home))),
               MIR_NATIVE_HOOKS='1', MIR_EXECUTOR_IMPL='native',
               MIR_EXECUTOR_QUERY_IMPL='native', MIR_SUB_AGENT_POLICY='')
    env.update(environment or {})
    # A case that names no file runs in an account that has none: any valid file, even an
    # empty one, would stand above the lock.
    account = 'account-home' if 'MIR_SUB_AGENT_POLICY' in environment else 'no-account'
    if os.name == 'nt' and account == 'no-account':
        env['USERPROFILE'] = str(home / account)
    env.update(child_environment or {})
    # A missing/empty overlay can reach passwd-home even with a synthetic HOME.
    # Only these POSIX calls use the public account seam; never consult the host file.
    overlay = env.get('MIR_SUB_AGENT_POLICY', '')
    named = Path(overlay.replace('~/', environment['HOME'] + '/', 1))
    if not named.is_absolute():
        named = (cwd or home) / named
    isolated = os.name != 'nt' and (not overlay or not named.exists())
    if isolated:
        env['G6_POLICY_ACCOUNT_HOME'] = str(home / account)
        driver = _ORACLE['request'].getfixturevalue('account_binary')
    command = ([str(driver if isolated else binary), '--home-root', str(home),
                'policy-resolve', *argv]
               if binary else [sys.executable, '-m', 'mir', 'policy', 'resolve', *argv])
    pin = home / '.mir/bin/executor-query.json'
    saved = pin.read_bytes() if isolated and not binary and pin.exists() else None
    if saved is not None:
        # Keep the real pinned launcher path, with a driver supplying account identity.
        destination = pin.parent / ('executor-query.exe' if os.name == 'nt' else 'executor-query')
        saved_binary = destination.read_bytes()
        shutil.copy2(driver, destination)
        pin.write_text(json.dumps({'path': destination.relative_to(home).as_posix(),
                                   'sha256': hashlib.sha256(destination.read_bytes()).hexdigest()}))
    try:
        result = subprocess.run(command, cwd=cwd or home, env=env,
                                capture_output=True, check=False, timeout=20)
    finally:
        if saved is not None:
            pin.write_bytes(saved)
            destination.write_bytes(saved_binary)
    return result.stdout, result.stderr, result.returncode


def compare(binary, home, argv, **kwargs):
    expected = invoke(home, argv, frozen=True, **kwargs)
    direct = invoke(home, argv, binary=binary, **kwargs)
    refusal_case = any(name in _ORACLE['request'].node.name for name in (
        'malformed_and_unusual_config', 'argparse_declines', 'double_root',
        'route4-', 'empty_profile', 'replay_malformed_json'))
    if refusal_case and direct != expected:
        assert direct == REFUSAL, (argv, direct, expected)
    else:
        assert direct == expected, (argv, direct, expected)
    assert invoke(home, argv, **kwargs) == direct
    return direct


@pytest.mark.parametrize('root', [None, 'relative-target', 'absolute-target'])
def test_pin_routes_before_importing_python_policy(binary, home, root):
    argv = ['--category', 'unit']
    if root:
        target = home / root
        (target / 'config').mkdir(parents=True)
        (target / 'config/model-routing.lock.json').write_text(json.dumps({
            'policy': {'routing': {'default': {'model': 'target-model'}}}}))
        argv += ['--repo-root', str(target) if root.startswith('absolute') else root]
    expected = invoke(home, argv, frozen=True)
    (home / 'tools/mir_executor/policy.py').write_text(
        "raise RuntimeError('Python policy imported')\n", encoding='utf-8')
    assert invoke(home, argv) == expected
    for selector in ('MIR_EXECUTOR_IMPL', 'MIR_EXECUTOR_QUERY_IMPL'):
        result = invoke(home, argv, environment={selector: 'python'})
        assert result == UNAVAILABLE


@pytest.mark.parametrize('kind', ['missing', 'old'])
def test_missing_and_older_pin_fall_back(binary, home, kind):
    argv = ['--category', 'unit']
    named = {'MIR_SUB_AGENT_POLICY': str(home / 'empty.json')}  # Keep the pinned file itself.
    invoke(home, argv, frozen=True)  # Consume the immutable historical fallback record.
    if kind == 'missing':
        (home / '.mir/bin/executor-query.json').unlink()
    else:
        # Real executable boundary for the legacy unknown-query protocol on every OS.
        # A retained baseline build additionally exercises the actual old binary.
        source = home / 'legacy_query.rs'
        source.write_text('fn main() { std::process::exit(64); }', encoding='utf-8')
        legacy = home / binary.name
        subprocess.run(['rustc', '--crate-name', 'legacy_query', str(source),
                        '-o', str(legacy)], check=True, timeout=60)
        old = os.environ.get('MIR_POLICY_OLD_BINARY')
        if old:
            shutil.copy2(old, legacy)
        shutil.rmtree(home / '.mir/bin')
        install_pin(legacy, home)
        assert invoke(home, argv, binary=legacy, child_environment=named) == (b'', b'', 64)
    assert invoke(home, argv, child_environment=named) == UNAVAILABLE


CATEGORIES = list(json.loads((ROOT / 'config/model-routing.lock.json').read_text())[
    'policy']['routing']['by_category']) + ['unknown', '']
ROUTES = [None, {}, {'model': None, 'reasoning_effort': None},
          {'model': ' m\u00e9\U0001f600 ', 'reasoning_effort': ' high '},
          {'model': '\u001cmodel\u001f', 'reasoning_effort': '\u001elow'},
          {'model': 7, 'prefer': ['bad', None, {}, {'reasoning_effort': 'xhigh'}]},
          {'prefer': False}, {'prefer': [{'model': 'preferred'}, {'model': 'second'}]}]


@pytest.mark.parametrize('format', ['json', 'text'])
@pytest.mark.parametrize('route', ROUTES)
def test_generated_central_categories(binary, home, route, format):
    config = home / 'config'
    config.mkdir()
    policy = {'delegation': {'mode': 'force_codex'}, 'routing': {
        'default': {'model': 'default', 'reasoning_effort': 'medium'},
        'by_category': dict.fromkeys(CATEGORIES, route)}}
    (config / 'model-routing.lock.json').write_text(json.dumps({'policy': policy}))
    for category in CATEGORIES:
        result = compare(binary, home, ['--category=' + category, '--format=' + format])
        if route != ROUTES[4]:
            assert result[2] == 0


@pytest.mark.parametrize('payload', ['{', '[]', 'null', '\ufeff{}', '[policy]\nmode="select"',
                                    '{"mode": []}', '{"routing": {"default_model": NaN}}',
                                    '{"routing":{"default_model":"\\ud800"}}'])
@pytest.mark.parametrize('location', ['local', 'lock', 'overlay'])
def test_malformed_and_unusual_config(binary, home, payload, location):
    config = home / 'config'
    config.mkdir()
    path = {'local': config / 'sub-agent-policy.json',
            'lock': config / 'model-routing.lock.json',
            'overlay': home / 'override.toml'}[location]
    path.write_text(payload, encoding='utf-8')
    env = {'MIR_SUB_AGENT_POLICY': str(path)} if location == 'overlay' else {}
    compare(binary, home, ['--category', 'unit'], environment=env)


@pytest.mark.parametrize('account,model', [('valid', 'account-model'), ('gap', None),
                                           ('invalid', 'lock-model')])
def test_account_file_above_the_lock(binary, home, account, model):
    config = home / 'config'
    config.mkdir()
    (config / 'model-routing.lock.json').write_text(
        '{"policy": {"routing": {"default": {"model": "lock-model"}}}}')
    (home / 'overlay.json').write_text({
        'valid': '{"routing": {"default": {"model": "account-model"}}}',
        'gap': '{"delegation": {"mode": "select"}}', 'invalid': '{"a": 1, "a": 1}'}[account])
    stdout, _, code = compare(binary, home, ['--category', 'unit'], environment={
        'MIR_SUB_AGENT_POLICY': str(home / 'overlay.json')})
    assert (json.loads(stdout)['model'], code) == (model, 0)


@pytest.mark.parametrize('argv', [[], ['--category'], ['--category', 'unit', '--format', 'bad'],
                                ['--help'], ['--category', 'unit', '--unknown'],
                                ['--category=unit', '--category=edge'], ['--cat', 'unit']])
def test_argparse_declines_preserve_python_bytes(binary, home, argv):
    compare(binary, home, argv)


@pytest.mark.parametrize('root', [None, '.', 'child', 'absent', 'child/..'])
def test_relative_absent_and_cross_repository_root(binary, home, root):
    (home / 'child').mkdir()
    argv = ['--category', 'unit', '--format', 'text']
    if root is not None:
        argv += ['--repo-root', root]
    assert compare(binary, home, argv)[2] == 0


@pytest.mark.parametrize('overlay', ['missing', 'relative', 'tilde', 'unset'])
def test_overlay_path_and_account_home(binary, home, overlay):
    environment = {'HOME': str(home), 'USERPROFILE': str(home)}
    if overlay == 'missing':
        environment['MIR_SUB_AGENT_POLICY'] = str(home / 'absent.json')
    elif overlay == 'relative':
        environment['MIR_SUB_AGENT_POLICY'] = 'empty.json'
    elif overlay == 'tilde':
        environment['MIR_SUB_AGENT_POLICY'] = '~/empty.json'
    else:
        environment['MIR_SUB_AGENT_POLICY'] = ''
    # Windows reads account identity from USERPROFILE; POSIX runs take it from the seam.
    child = ({'USERPROFILE': str(home / 'account-home')}
             if os.name == 'nt' and overlay in ('missing', 'unset') else None)
    compare(binary, home, ['--category', 'unit'], environment=environment,
            child_environment=child)


@pytest.mark.skipif(os.name == 'nt', reason='POSIX double-root spelling')
def test_double_root_warning_declines(binary, home):
    assert compare(binary, home, ['--category', 'unit'], environment={
        'MIR_SUB_AGENT_POLICY': '//mir-query-absent-policy.json',
    }) == REFUSAL


# Reuse every original test and its parametrization; each loader call also checks
# real policy CLI bytes for the same files and environment. Original assertions
# remain the oracle for injected default_global_policy_path seams.
_spec = importlib.util.spec_from_file_location(
    'policy_reference_cases', ROOT / 'tools/mir_executor/tests/test_policy.py')
_reference = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_reference)
for _name in dir(_reference):
    if _name.startswith('test_'):
        if (os.name == 'nt' and _name
                == 'test_adr88_default_global_policy_path_is_the_rendered_harness_policy'):
            continue  # The original imports Unix-only pwd; Windows is checked below.
        globals()['test_replay_' + _name[5:]] = getattr(_reference, _name)


@pytest.fixture(autouse=True)
def replay_policy_loader(request, monkeypatch):
    if not request.node.name.startswith('test_replay_'):
        return
    binary = request.getfixturevalue('binary')
    home = request.getfixturevalue('home')
    original = _reference.load_sub_agent_policy
    from tools.mir_executor import policy as policy_module

    # The record names the repository files it was captured with. Replay those files, so
    # a new routing lock leaves the record valid. The original test reads the live lock.
    recorded = request.getfixturevalue('tmp_path_factory').mktemp('recorded')
    for name, text in GOLDEN['provenance']['repository_files'].items():
        path = recorded / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(text.encode())
    monkeypatch.setattr(_reference, 'REPO_ROOT', recorded)
    monkeypatch.setitem(_ORACLE, 'repository', recorded)

    # Match the original corpus's autouse conftest, which isolates the host fallback.
    monkeypatch.delenv('MIR_SUB_AGENT_POLICY', raising=False)
    monkeypatch.setattr(policy_module, 'default_global_policy_path',
                        lambda: home / 'absent-global-policy.json')

    def checked(root):
        result = original(root)
        environment = {name: os.environ[name] for name in ('MIR_SUB_AGENT_POLICY',)
                       if name in os.environ}
        for category in ('unit', 'architecture', 'missing'):
            for format in ('json', 'text'):
                compare(binary, home, ['--category', category, '--format', format,
                                       '--repo-root', str(root)], environment=environment)
        return result

    monkeypatch.setattr(_reference, 'load_sub_agent_policy', checked)

    def checked_run(command, **kwargs):
        assert command[1:5] == ['-m', 'mir', 'policy', 'resolve']
        compare(binary, home, command[5:], environment={
            'MIR_SUB_AGENT_POLICY': kwargs['env']['MIR_SUB_AGENT_POLICY']})
        return subprocess.run(command, **kwargs)

    monkeypatch.setattr(_reference, 'subprocess', SimpleNamespace(run=checked_run))


@pytest.mark.skipif(os.name != 'nt', reason='Windows account-home branch')
def test_windows_profile_fallback_ignores_home(binary, home):
    profile = home / 'account'
    rendered = profile / '.mir/model-routing/sub-agent-policy.json'
    rendered.parent.mkdir(parents=True)
    rendered.write_text(json.dumps({'routing': {'default': {'model': 'profile-model'}}}))
    assert compare(binary, home, ['--category', 'unit'], environment={
        'USERPROFILE': str(profile), 'HOME': str(home / 'wrong'),
        'MIR_SUB_AGENT_POLICY': '',
    })[2] == 0


@pytest.mark.skipif(os.name != 'nt', reason='Windows account-home branch')
def test_windows_empty_profile_declines_to_python(binary, home):
    assert compare(binary, home, ['--category', 'unit'], environment={
        'USERPROFILE': '', 'MIR_SUB_AGENT_POLICY': '',
    }) == REFUSAL


@pytest.mark.parametrize('encoding', ['cp1252', 'ascii'])
def test_non_utf8_policy_streams_refuse_explicitly(binary, home, encoding):
    environment = {  # The named file keeps the production binary, which checks the streams.
        'PYTHONIOENCODING': encoding, 'MIR_SUB_AGENT_POLICY': str(home / 'empty.json')}
    assert invoke(home, ['--category', 'unit'], environment=environment) == UNAVAILABLE
    assert invoke(home, ['--category', 'unit'], binary=binary, environment=environment) == REFUSAL
