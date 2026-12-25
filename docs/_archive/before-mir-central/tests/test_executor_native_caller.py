"""Native query admission runs before the executor's heavyweight imports."""
from __future__ import annotations

import hashlib
import importlib
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import time
import types

import pytest

ROOT = pathlib.Path(__file__).resolve().parents[1]
pytestmark = pytest.mark.skipif(os.name == 'nt', reason='POSIX shell launcher fixtures')


def _install(root, body='echo native-query; exit 0\n'):
    executable = root / '.mir/bin/executor-query'
    executable.parent.mkdir(parents=True)
    executable.write_text('#!/bin/sh\n' + body)
    executable.chmod(0o755)
    (root / 'tools/mir_executor').mkdir(parents=True)
    manifest = root / '.mir/bin/executor-query.json'
    manifest.write_text(json.dumps({
        'path': '.mir/bin/executor-query',
        'sha256': hashlib.sha256(executable.read_bytes()).hexdigest(),
    }))
    return executable, manifest


@pytest.mark.parametrize('route', ['module', 'mir'])
def test_native_query_uses_both_production_routes_without_heavy_imports(tmp_path, route):
    _install(tmp_path)
    for name in ('__init__.py', '__main__.py', 'entrypoint.py'):
        shutil.copy2(ROOT / 'tools/mir_executor' / name, tmp_path / 'tools/mir_executor' / name)
    # A blocked import proves the launch point is before cli/executor/dispatch.
    code = '''
import importlib.abc, runpy, sys
class Block(importlib.abc.MetaPathFinder):
    def find_spec(self, fullname, path=None, target=None):
        if fullname in {"tools.mir_executor.cli", "tools.mir_executor.executor"}:
            raise AssertionError("heavy executor imported")
sys.meta_path.insert(0, Block())
sys.argv = ["mir", *sys.argv[1:]]
runpy.run_module(MODULE, run_name="__main__")
'''.replace('MODULE', repr('tools.mir_executor' if route == 'module' else 'mir.cli'))
    args = ([] if route == 'module' else ['executor']) + [
        'list-jobs', '--repo-root', str(tmp_path),
    ]
    env = dict(os.environ, PYTHONPATH=os.pathsep.join([str(tmp_path), str(ROOT / 'src')]))
    env.pop('MIR_EXECUTOR_QUERY_IMPL', None)
    env.pop('MIR_NATIVE_HOOKS', None)
    result = subprocess.run([sys.executable, '-c', code, *args], env=env,
                            cwd=tmp_path, capture_output=True, text=True)
    assert result.returncode == 0, result.stderr
    assert result.stdout == 'native-query\n'
    assert not (tmp_path / 'tasks/jobs.db').exists()


def test_native_exit_status_and_streams_are_forwarded(tmp_path, monkeypatch, capsys):
    _install(tmp_path, 'echo output; echo error >&2; exit 1\n')
    monkeypatch.delenv('MIR_EXECUTOR_QUERY_IMPL', raising=False)
    monkeypatch.delenv('MIR_NATIVE_HOOKS', raising=False)
    entrypoint = importlib.import_module('tools.mir_executor.entrypoint')
    monkeypatch.setattr(entrypoint, '_HOME_ROOT', tmp_path)
    assert entrypoint.main(['result', '--repo-root', str(tmp_path), '--job-id', 'x']) == 1
    output = capsys.readouterr()
    assert output.out == 'output\n'
    assert output.err == 'error\n'


@pytest.mark.parametrize('route', ['module', 'mir'])
def test_native_output_bytes_survive_production_entrypoints(tmp_path, route):
    _install(tmp_path, "printf '\\377\\376'; printf '\\375' >&2\n")
    for name in ('__init__.py', '__main__.py', 'entrypoint.py'):
        shutil.copy2(ROOT / 'tools/mir_executor' / name, tmp_path / 'tools/mir_executor' / name)
    command = [sys.executable, '-m', 'tools.mir_executor' if route == 'module' else 'mir.cli']
    if route == 'mir':
        command.append('executor')
    env = dict(os.environ, PYTHONPATH=os.pathsep.join([str(tmp_path), str(ROOT / 'src')]))
    env.pop('MIR_EXECUTOR_QUERY_IMPL', None)
    env.pop('MIR_NATIVE_HOOKS', None)
    result = subprocess.run(command + ['list-jobs'], env=env, cwd=tmp_path, capture_output=True)
    assert result.returncode == 0
    assert result.stdout == b'\xff\xfe'
    assert result.stderr == b'\xfd'


@pytest.mark.parametrize('guard', ['missing', 'invalid', 'decline', 'encoding', 'disabled'])
def test_policy_unavailable_never_returns_empty_success(tmp_path, monkeypatch, capsys, guard):
    executable, manifest = _install(tmp_path, 'echo must-not-leak; exit 64\n')
    from mir.cli import policy
    from tools.mir_executor import entrypoint
    monkeypatch.setattr(entrypoint, '_HOME_ROOT', tmp_path)
    monkeypatch.delenv('MIR_EXECUTOR_QUERY_IMPL', raising=False)
    monkeypatch.delenv('MIR_EXECUTOR_IMPL', raising=False)
    monkeypatch.delenv('MIR_NATIVE_HOOKS', raising=False)
    if guard == 'missing':
        manifest.unlink()
    elif guard == 'invalid':
        manifest.write_text('{}')
    elif guard == 'encoding':
        # Windows legacy code-page streams use the same portable admission guard.
        monkeypatch.setattr(sys, 'stdout', types.SimpleNamespace(encoding='cp1252'))
    elif guard == 'disabled':
        monkeypatch.setenv('MIR_NATIVE_HOOKS', '0')
    assert policy.main(['resolve', '--category', 'unit']) == 2
    output = capsys.readouterr()
    assert output.out == ''
    assert 'pinned native policy resolver unavailable or incompatible' in output.err


@pytest.mark.parametrize('code', [0, 7, 64])
def test_sweep_owned_exit_is_final(tmp_path, monkeypatch, code):
    _install(tmp_path, f'printf owned > "$MIR_EXECUTOR_OWNED_RECEIPT"; exit {code}\n')
    from tools.mir_executor import entrypoint
    monkeypatch.setattr(entrypoint, '_HOME_ROOT', tmp_path)
    for key in ('MIR_EXECUTOR_IMPL', 'MIR_EXECUTOR_SWEEP_IMPL', 'MIR_NATIVE_HOOKS'):
        monkeypatch.delenv(key, raising=False)
    monkeypatch.setitem(sys.modules, 'tools.mir_executor.cli', None)
    assert entrypoint.main(['sweep', '--repo-root', str(tmp_path)]) == code


def _caller(root, **options):
    for name in ('__init__.py', '__main__.py', 'entrypoint.py'):
        shutil.copy2(ROOT / 'tools/mir_executor' / name, root / 'tools/mir_executor' / name)
    env = {key: value for key, value in os.environ.items() if not key.startswith('MIR_')}
    return subprocess.Popen([sys.executable, '-m', 'tools.mir_executor', 'execute'], cwd=root,
                            env=dict(env, PYTHONPATH=str(root)), **options)


def test_the_program_reads_the_callers_input_and_writes_its_output(tmp_path):
    _install(tmp_path, 'printf owned > "$MIR_EXECUTOR_OWNED_RECEIPT"; exec cat\n')
    payload = b'first\x00\xff\nsecond\r\n'
    child = _caller(tmp_path, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE)
    assert child.communicate(payload, timeout=30) == (payload, b'')
    assert child.returncode == 0


@pytest.mark.parametrize('number', [signal.SIGINT, signal.SIGTERM])
def test_a_signal_to_the_caller_reaches_the_program(tmp_path, number):
    _install(tmp_path, """printf owned > "$MIR_EXECUTOR_OWNED_RECEIPT"
trap 'echo stopped > stopped; exit 9' INT TERM
echo started > started
while :; do sleep 0.05; done
""")
    child = _caller(tmp_path, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 30
        while not (tmp_path / 'started').exists():
            assert child.poll() is None and time.monotonic() < deadline
            time.sleep(0.02)
        child.send_signal(number)
        assert child.wait(timeout=30) == 128 + number
        assert (tmp_path / 'stopped').exists()
    finally:
        child.kill()
        child.wait()
