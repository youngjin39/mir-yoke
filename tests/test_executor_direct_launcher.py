"""Direct execution retains live mutation transport and has only named declines."""
import runpy
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parents[1]


@pytest.fixture
def launcher(tmp_path, monkeypatch):
    namespace = runpy.run_path(str(ROOT / 'tools/mir_executor/entrypoint.py'))
    scope = namespace['main'].__globals__
    monkeypatch.setitem(scope, '_HOME_ROOT', tmp_path)
    monkeypatch.setitem(scope, '_status_codec_decline', lambda: False)
    monkeypatch.setitem(scope, '_python_local_hooks_disabled', lambda: False)
    return scope


@pytest.mark.parametrize('selector', ['MIR_EXECUTOR_IMPL', 'MIR_EXECUTOR_EXECUTE_IMPL',
                                     'MIR_NATIVE_HOOKS'])
def test_direct_requires_native_with_selectors(launcher, monkeypatch, selector):
    monkeypatch.setenv(selector, '0' if selector == 'MIR_NATIVE_HOOKS' else 'python')
    calls = []
    monkeypatch.setitem(launcher, '_native_command',
                        lambda argv, **kwargs: calls.append((argv, kwargs)) or 23)
    assert launcher['main'](['execute', '--unknown']) == 23
    assert calls == [(['execute', '--unknown'], {'required': True})]


def test_direct_unavailable_never_imports_python(launcher, monkeypatch, capsys):
    monkeypatch.setitem(launcher, '_native_command', lambda *args, **kwargs: None)
    assert launcher['main'](['execute']) == 2
    assert capsys.readouterr().err == (
        '[mir_executor] pinned native execute unavailable or incompatible; '
        'Python execute is retired\n')


def test_dispatch_keeps_existing_route(launcher, monkeypatch):
    calls = []
    monkeypatch.setitem(launcher, '_native_query', lambda argv: None)
    monkeypatch.setitem(launcher, '_native_command',
                        lambda argv, **kwargs: calls.append(kwargs) or 19)
    assert launcher['main'](['execute', '--dispatch']) == 19
    assert calls == [{}]


def test_dispatch_after_option_terminator_is_owned_direct(launcher, monkeypatch):
    calls = []
    monkeypatch.setitem(launcher, '_native_command',
                        lambda argv, **kwargs: calls.append(kwargs) or 2)
    assert launcher['main'](['execute', '--', '--dispatch']) == 2
    assert calls == [{'required': True}]


@pytest.fixture(params=['{"path": 1}', '[' * 20000 + '0' + ']' * 20000], ids=['bad', 'deep'])
def refused_pin(launcher, request):
    """A pin file that names no program. The parser gives up on the nested one."""
    pin = launcher['_HOME_ROOT'] / '.mir/bin/executor-query.json'
    pin.parent.mkdir(parents=True)
    pin.write_text(request.param, encoding='ascii')


@pytest.mark.parametrize('command', ['status', 'result', 'list-jobs', 'cancel', 'sweep', 'execute'])
def test_refused_pin_ends_a_native_command(launcher, refused_pin, capsys, command):
    assert launcher['main']([command]) == 2
    out, err = capsys.readouterr()
    assert (out, err) == ('', (
        f'[mir_executor] pinned native {command} unavailable or incompatible; '
        f'Python {command} is retired\n'))


@pytest.mark.parametrize('argv', [['resume'], ['execute', '--dispatch'], ['policy-resolve']])
def test_refused_pin_leaves_the_rest_to_python(launcher, refused_pin, monkeypatch, argv):
    cli = SimpleNamespace(main=lambda arguments: (arguments, 'python'))
    monkeypatch.setitem(sys.modules, 'tools.mir_executor.cli', cli)
    assert launcher['main'](argv) == (argv, 'python')


def test_global_terminator_preserves_optional_dispatch(launcher, monkeypatch):
    calls = []
    monkeypatch.setitem(launcher, '_native_query', lambda argv: None)
    monkeypatch.setitem(launcher, '_native_command',
                        lambda argv, **kwargs: calls.append(kwargs) or 19)
    assert launcher['main'](['--', 'execute', '--dispatch']) == 19
    assert calls == [{}]
