"""The routes, refusals and process cleanup of the lightweight native command caller."""
from __future__ import annotations

import hashlib
import io
import json
import signal
import subprocess
import sys
import types
from pathlib import Path

import pytest

from tools.mir_executor import entrypoint


@pytest.mark.parametrize('command', ['status', 'result', 'list-jobs'])
def test_cross_root_queries_use_home_pin(monkeypatch, tmp_path, command):
    home, target = tmp_path / 'home', tmp_path / 'target'
    home.mkdir()
    target.mkdir()
    monkeypatch.setattr(entrypoint, '_HOME_ROOT', home)
    for key in ('MIR_EXECUTOR_IMPL', 'MIR_EXECUTOR_QUERY_IMPL', 'MIR_NATIVE_HOOKS'):
        monkeypatch.delenv(key, raising=False)
    pin = home / 'pin.json'
    pin.write_text('{}', encoding='utf-8')
    roots = []
    monkeypatch.setattr(entrypoint, '_safe_path', lambda root, _: roots.append(root) or pin)
    monkeypatch.setattr(entrypoint, '_pinned_query', lambda root, _: home / 'executor-query')
    calls = []
    monkeypatch.setattr(entrypoint.subprocess, 'run', lambda argv, **_: calls.append(argv) or
                        types.SimpleNamespace(returncode=0, stdout=b'', stderr=b''))
    argv = [command, '--repo-root', str(target)]
    assert entrypoint._native_query(argv) == 0
    assert roots == [home]
    assert calls == [[str(home / 'executor-query'), '--home-root', str(home), *argv]]


SELECTORS = ('MIR_EXECUTOR_IMPL', 'MIR_EXECUTOR_QUERY_IMPL', 'MIR_EXECUTOR_STATUS_IMPL',
             'MIR_EXECUTOR_RESULT_IMPL', 'MIR_EXECUTOR_LIST_JOBS_IMPL', 'MIR_EXECUTOR_CANCEL_IMPL',
             'MIR_EXECUTOR_EXECUTE_IMPL', 'MIR_EXECUTOR_DISPATCH_IMPL', 'MIR_EXECUTOR_RESUME_IMPL',
             'MIR_EXECUTOR_SWEEP_IMPL', 'MIR_NATIVE_HOOKS')
DISPATCH, RESUME = ['execute', '--dispatch'], ['resume', '--job-id', 'fixture']


class Facade:
    """A home with a real pin. The launch is recorded instead of started, so every host runs it."""

    def __init__(self, monkeypatch, root):
        self.patch, self.root = monkeypatch, root
        self.exit, self.receipt, self.fault = 64, None, None
        self.launches, self.python = [], []
        monkeypatch.chdir(root)
        monkeypatch.setattr(entrypoint, '_HOME_ROOT', root)
        for name in SELECTORS:
            monkeypatch.delenv(name, raising=False)
        self.program = root / '.mir/bin/executor-query'
        self.program.parent.mkdir(parents=True)
        self.program.write_bytes(b'native program')
        self.pin = self.program.with_name('executor-query.json')
        self.write_pin()
        # pytest replaces the streams of the real module between a fixture and its test.
        self.sys = types.SimpleNamespace(argv=['/somewhere/caller.py'], executable=sys.executable)
        monkeypatch.setattr(entrypoint, 'sys', self.sys)
        self.streams()
        monkeypatch.setattr(entrypoint.subprocess, 'run', self.launch)
        monkeypatch.setattr(entrypoint.subprocess, 'Popen', self.launch)
        monkeypatch.setitem(sys.modules, 'tools.mir_executor.cli', types.SimpleNamespace(
            main=lambda argv: self.python.append(argv) or 7))

    def write_pin(self, **changes):
        self.pin.write_text(json.dumps({
            'path': '.mir/bin/executor-query',
            'sha256': hashlib.sha256(self.program.read_bytes()).hexdigest(), **changes}))

    def streams(self, encoding='utf-8', errors='strict'):
        self.out, self.err = (io.TextIOWrapper(io.BytesIO(), encoding=encoding, errors=errors)
                              for _ in range(2))
        self.sys.stdout, self.sys.stderr = self.out, self.err

    def select(self, *names):
        for name in names:
            self.patch.setenv(name, '0' if name == 'MIR_NATIVE_HOOKS' else 'python')

    def local(self, config=None, *, module=True):
        """Write the project's hook module and its executor configuration."""
        if module:
            (self.root / 'tools/mir_executor').mkdir(parents=True)
            (self.root / 'tools/mir_executor/local.py').write_text('raise AssertionError\n')
        if config is not None:
            (self.root / 'config').mkdir()
            (self.root / 'config/mir-executor.local.json').write_text(config)

    def launch(self, command, **kwargs):
        # What the parent printed must stand in the shared descriptor before the child writes.
        self.launches.append((command, kwargs, self.out.buffer.getvalue()))
        if self.fault:
            raise self.fault
        if self.receipt is not None:
            Path(kwargs['env']['MIR_EXECUTOR_OWNED_RECEIPT']).write_bytes(self.receipt)
        return types.SimpleNamespace(returncode=self.exit, stdout=b'must not leak',
                                     stderr=b'must not leak', wait=lambda: self.exit)

    def printed(self):
        for stream in (self.out, self.err):
            stream.flush()
        return self.out.buffer.getvalue(), self.err.buffer.getvalue().replace(b'\r\n', b'\n')

    def assert_refused(self, argv, command, launches):
        assert entrypoint.main(argv) == 2
        assert (len(self.launches), self.python) == (launches, [])
        assert self.printed() == (b'', (
            f'[mir_executor] pinned native {command} unavailable or incompatible; '
            f'Python {command} is retired\n').encode())


@pytest.fixture
def facade(monkeypatch, tmp_path):
    return Facade(monkeypatch, tmp_path)


@pytest.mark.parametrize('command,argv', [
    ('status', ['status']), ('result', ['result', '--help']), ('list-jobs', ['list-jobs']),
    ('cancel', ['cancel', '--job-id', 'fixture']), ('execute', ['execute', '--unknown']),
    # The command is found behind every spelling of an option that precedes it.
    ('cancel', ['--jobs-db', 'fixture.db', 'cancel']),
    ('status', ['--jobs-d', 'fixture.db', '--repo-root=.', 'status']),
    ('result', ['--unknown', 'result']), ('list-jobs', ['--', 'list-jobs']),
])
def test_an_owned_command_ignores_selectors_and_keeps_exit_64(facade, command, argv):
    facade.select(*SELECTORS)
    facade.assert_refused(argv, command, launches=1)


@pytest.mark.parametrize('command,fault', [
    *(('cancel', fault) for fault in (
        'missing', 'malformed', 'deep', 'array', 'extra-key', 'path', 'digest', 'linked-pin',
        'linked-program', 'spawn')),
    # Execute and sweep start the program through a second function.
    *((command, fault) for command in ('execute', 'sweep')
      for fault in ('missing', 'digest', 'spawn')),
    ('execute', 'deep'),
])
def test_a_faulty_pin_is_refused_without_python(facade, command, fault):
    if fault == 'missing':
        # The pin of older releases stood in the common manifest. It counts no longer.
        legacy = facade.root / 'tools/mir_executor/COMMON_MANIFEST.json'
        legacy.parent.mkdir(parents=True)
        legacy.write_text(json.dumps({'native_query': json.loads(facade.pin.read_text())}))
        facade.pin.unlink()
    elif fault in ('malformed', 'deep', 'array'):
        facade.pin.write_text({'malformed': '{', 'array': '[]',
                               'deep': '[' * 20000 + ']' * 20000}[fault])
    elif fault == 'extra-key':
        facade.write_pin(unexpected=True)
    elif fault == 'path':
        facade.program.rename(facade.root / 'executor-query')
        facade.pin.write_text(facade.pin.read_text().replace('.mir/bin/', ''))
    elif fault == 'digest':
        facade.write_pin(sha256='0' * 64)
    elif fault == 'spawn':
        facade.fault = OSError('synthetic spawn error')
    else:
        linked = facade.pin if fault == 'linked-pin' else facade.program
        linked.rename(linked.with_name('original'))
        try:
            linked.symlink_to('original')
        except OSError:
            pytest.skip('symlink unavailable')
    facade.assert_refused([command], command, launches=int(fault == 'spawn'))


@pytest.mark.parametrize('argv,selector,launches', [
    (['--jobs-db', 'fixture.db', 'sweep'], None, 1), (['--jobs-db=fixture.db', 'sweep'], None, 1),
    (['sweep'], 'MIR_EXECUTOR_SWEEP_IMPL', 0), (['sweep'], 'MIR_EXECUTOR_IMPL', 0),
    (['sweep'], 'MIR_NATIVE_HOOKS', 0), (['sweep'], 'encoding', 0),
])
def test_sweep_has_no_python_to_select(facade, argv, selector, launches):
    if selector == 'encoding':
        facade.streams('cp1252')
    elif selector:
        facade.select(selector)
    facade.assert_refused(argv, 'sweep', launches)


@pytest.mark.parametrize('argv,setting,launches,result', [
    # Only the exact receipt makes an exit final; without it 64 means "not mine".
    (RESUME, None, 1, 'python'), (RESUME, b'owned\n', 1, 'python'),
    (RESUME, b'owned', 1, 64), (DISPATCH, (b'owned', 9), 1, 9),
    (DISPATCH, 'MIR_EXECUTOR_DISPATCH_IMPL', 0, 'python'),
    (DISPATCH, 'MIR_EXECUTOR_EXECUTE_IMPL', 0, 'python'),
    (DISPATCH, 'MIR_EXECUTOR_IMPL', 0, 'python'), (DISPATCH, 'MIR_NATIVE_HOOKS', 0, 'python'),
    (RESUME, 'MIR_EXECUTOR_RESUME_IMPL', 0, 'python'), (RESUME, 'encoding', 0, 'python'),
    (RESUME, 'digest', 0, 'python'), (RESUME, 'missing', 0, 'python'),
    (DISPATCH, 'spawn', 1, 'python'),
])
def test_dispatch_and_resume_fall_back_until_the_program_owns_them(
        facade, argv, setting, launches, result):
    if isinstance(setting, bytes):
        facade.receipt = setting
    elif isinstance(setting, tuple):
        facade.receipt, facade.exit = setting
    elif setting == 'encoding':
        facade.streams('ascii')
    elif setting == 'digest':
        facade.write_pin(sha256='0' * 64)
    elif setting == 'missing':
        facade.pin.unlink()
    elif setting == 'spawn':
        facade.fault = OSError('synthetic spawn error')
    elif setting:
        facade.select(setting)
    assert entrypoint.main(argv) == (7 if result == 'python' else result)
    assert len(facade.launches) == launches
    assert facade.python == ([argv] if result == 'python' else [])
    assert facade.printed() == (b'', b'')


@pytest.mark.parametrize('selector', [None, 'MIR_EXECUTOR_QUERY_IMPL', 'MIR_EXECUTOR_IMPL'])
def test_the_policy_query_obeys_the_selectors(facade, selector):
    argv = ['policy-resolve', '--category', 'unit']
    facade.exit = 0
    if selector:
        facade.select(selector)
    result = entrypoint._native_query(argv)
    launched = [command for command, *_ in facade.launches]
    assert (result, launched) == ((None, []) if selector else (
        0, [[str(facade.program), '--home-root', str(facade.root), *argv]]))


@pytest.mark.parametrize('argv,program_name,codecs', [
    (['cancel'], True, True), (['execute'], True, True), (RESUME, True, False),
    (['sweep'], False, False),
])
def test_the_program_learns_its_name_and_the_streams(facade, argv, program_name, codecs):
    if codecs:
        facade.streams('latin1', 'backslashreplace')
    facade.exit, facade.receipt = 0, None if argv == ['cancel'] else b'owned'
    facade.out.write('printed by the parent')
    assert entrypoint.main(argv) == 0
    (command, options, before), = facade.launches
    assert command == [str(facade.program), '--home-root', str(facade.root), *argv]
    passed = options.pop('env')
    assert passed['MIR_EXECUTOR_PYTHON'] == sys.executable
    assert passed.get('MIR_EXECUTOR_ARGPARSE_PROG') == ('caller.py' if program_name else None)
    for stream in ('STDOUT', 'STDERR'):
        assert passed.get(f'MIR_EXECUTOR_{stream}_ENCODING') == ('iso8859-1' if codecs else None)
        assert passed.get(f'MIR_EXECUTOR_{stream}_ERRORS') == (
            'backslashreplace' if codecs else None)
    if argv != ['cancel']:
        # The child inherits all three descriptors; what the parent wrote stands before it.
        assert set(options) == {'start_new_session', 'creationflags'}
        assert before == b'printed by the parent'


def test_the_codec_family_of_the_native_commands(monkeypatch):
    native = {'utf-8', 'utf-8-sig', 'ascii', 'latin1', 'cp1252', 'utf-16', 'utf-16-le', 'utf-16-be',
              'utf-32', 'utf-32-le', 'utf-32-be'}
    handled = {'strict', 'ignore', 'replace', 'backslashreplace', 'xmlcharrefreplace',
               'surrogateescape', 'surrogatepass'}
    rows = [(codec, 'strict', codec not in native) for codec in (
        *native, 'cp932', 'cp437', 'iso8859-15', 'koi8-r', 'utf-7', 'unicode_escape',
        'raw_unicode_escape')]
    rows += [('utf-8', handler, handler not in handled) for handler in (
        *handled, 'namereplace', 'custom')]
    for stream in ('stdout', 'stderr'):
        for codec, handler, declined in rows:
            with monkeypatch.context() as patch:
                patch.setattr(sys, stream, types.SimpleNamespace(encoding=codec, errors=handler))
                assert entrypoint._status_codec_decline() is declined, (stream, codec, handler)


BOOLEAN = 'python_local_hooks must be a boolean'
NO_MODULE = 'python_local_hooks requires tools/mir_executor/local.py'
OFF = '{"python_local_hooks":false}'


@pytest.mark.parametrize('command', ['status', 'execute'])
@pytest.mark.parametrize('config,module,outcome', [
    (None, True, 'python'), (OFF, True, 'native'),
    ('{"python_local_hooks":0}', True, BOOLEAN), (OFF, False, NO_MODULE),
])
def test_project_hooks_decide_the_route(facade, command, config, module, outcome):
    assert_route(facade, [command], config, module, outcome)


@pytest.mark.parametrize('config,module,outcome', [
    # Only an exact false turns the module off, however deep the rest of the file is.
    ('{}', True, 'python'), ('{"python_local_hooks":true}', True, 'python'),
    ('[]', True, 'python'), ('{', True, 'python'),
    (OFF[:-1] + ',"ignored":' + '[' * 130 + '0' + ']' * 130 + '}', True, 'native'),
    ('{"python_local_hooks":null}', True, BOOLEAN),
    ('{"python_local_hooks":"false"}', False, BOOLEAN),
    ('{"python_local_hooks":true}', False, NO_MODULE),
    # A file that cannot be read keeps its original place of failure.
    ('{"ignored":' + '[' * 10001 + '0' + ']' * 10001 + '}', False, 'native'),
    ('{"ignored":"python_local_hooks",?}', False, 'native'),
])
def test_the_hook_switch_is_an_exact_boolean(facade, config, module, outcome):
    assert_route(facade, ['status', '--unknown'], config, module, outcome)


@pytest.mark.parametrize('command,encoding,errors', [
    ('cancel', 'cp932', 'strict'), ('execute', 'utf-8', 'namereplace')])
def test_streams_outside_the_family_take_the_python_route(facade, command, encoding, errors):
    facade.streams(encoding, errors)
    assert_route(facade, [command], None, False, 'python')


def assert_route(facade, argv, config, module, outcome):
    facade.local(config, module=module)
    facade.exit = 9
    expected = {'native': (9, 1, []), 'python': (7, 0, [argv])}.get(outcome, (1, 0, []))
    assert (entrypoint.main(argv), len(facade.launches), facade.python) == expected
    if outcome not in ('native', 'python'):
        assert facade.printed() == (b'', (
            f'[mir_executor] native local policy configuration error: {outcome}\n').encode())


@pytest.mark.parametrize('number', [signal.SIGINT, signal.SIGTERM])
def test_windows_signal_failure_and_timeout_still_kill_and_reap(monkeypatch, number):
    # Use an actual portable child. Simulate a missing Windows console and a
    # process that outlives the first wait, including on a POSIX test host.
    child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
    wait = child.wait
    send_signal = child.send_signal
    waits = []

    def failed_signal(_number):
        raise OSError('no console')

    def delayed_wait(timeout=None):
        waits.append(timeout)
        if len(waits) == 1:
            monkeypatch.setattr(child, 'send_signal', send_signal)
            raise subprocess.TimeoutExpired(child.args, timeout)
        return wait(timeout=10)

    monkeypatch.setattr(entrypoint, 'os', types.SimpleNamespace(name='nt'))
    monkeypatch.setattr(entrypoint, 'signal', types.SimpleNamespace(
        SIGINT=signal.SIGINT, CTRL_BREAK_EVENT=1))
    monkeypatch.setattr(child, 'send_signal', failed_signal)
    monkeypatch.setattr(child, 'terminate', lambda: None)
    monkeypatch.setattr(child, 'wait', delayed_wait)
    try:
        entrypoint._stop_native(child, number)
        assert waits == [5, None]
        assert child.poll() is not None
    finally:
        if child.poll() is None:
            child.kill()
        wait(timeout=10)
