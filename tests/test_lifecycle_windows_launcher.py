"""The Windows launcher of the lifecycle hooks: what it admits, starts and passes on.

The registered command strings are held by `plugin_hook_commands.rs`. What only Windows can
show, its four shells and a missing interpreter, stands at the end.
"""

import importlib.util
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

PLUGIN = Path(__file__).resolve().parents[1] / 'plugins/mir-lifecycle-hooks'
TAIL = [';', 'exit', '$LASTEXITCODE']
PAYLOAD = '\u00e9 \ud55c\n'.encode('utf-8')


def unavailable(name, event):
    # Only a check that the turn relies on says that it could not run; the line names it.
    diagnostic = (f'mir-lifecycle-hooks: native {name} unavailable for {event}\n'
                  .encode() if event in ('PreToolUse', 'Stop') else b'')
    return b'', diagnostic, 0


@pytest.fixture
def plugin(tmp_path, monkeypatch):
    root = tmp_path / 'plugin with spaces'
    shutil.copytree(PLUGIN, root)
    (root / 'bin').mkdir(exist_ok=True)
    # The handler that the program replaced; nothing may start it again.
    (root / 'hooks/runtime_continuity.py').write_text('raise SystemExit(2)\n', encoding='utf-8')
    monkeypatch.delenv('MIR_NATIVE_HOOKS', raising=False)
    return root


@pytest.fixture
def launcher(plugin):
    spec = importlib.util.spec_from_file_location('windows_hook', plugin / 'hooks/windows_hook.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def launch(plugin, name, event, *tail):
    result = subprocess.run([sys.executable, str(plugin / 'hooks/windows_hook.py'), name, event,
                             *tail], input=PAYLOAD, capture_output=True, timeout=15)
    return result.stdout, result.stderr, result.returncode


def test_every_registered_windows_command_is_admitted(launcher):
    hooks = json.loads((PLUGIN / 'hooks/hooks.json').read_text())['hooks']
    registered = {tuple(hook['commandWindows'].split()[2:4])
                  for groups in hooks.values() for group in groups for hook in group['hooks']}
    admitted = {(name, event) for name, events in launcher.EVENTS.items() for event in events}
    assert admitted == registered


def test_launcher_refuses_other_arguments(plugin, launcher, monkeypatch):
    stop = ['handoff-packet', 'Stop']
    rows = {
        'no words': [],
        'an unknown program': ['unknown', 'Stop'],
        'the event of another program': ['handoff-packet', 'SessionStart'],
        'an event in place of a job': ['project-hooks', 'PreToolUse'],
        'a third word': [*stop, 'extra'],
        'a sixth word': [*stop, *TAIL, 'extra'],
        'another tail': [*stop, ';', 'exit', '$?'],
        'a tail in capitals': [*stop, ';', 'EXIT', '$LASTEXITCODE'],
    }
    for name in launcher.EVENTS:
        (plugin / 'bin' / (name + '.exe')).write_bytes(b'fixture')
        (plugin / 'bin' / (name + '.exe')).chmod(0o755)
    started = []
    monkeypatch.setattr(launcher.subprocess, 'run', lambda argv, **_: started.append(argv))
    answers = {}
    for label, words in rows.items():
        monkeypatch.setattr(sys, 'argv', ['windows_hook.py', *words])
        answers[label] = launcher.main()
    assert answers == dict.fromkeys(rows, 1)
    assert started == []


def test_launcher_absent_uses_event_class(plugin):
    pairs = [('runtime-continuity', 'SessionStart'), ('handoff-packet', 'PreToolUse'),
             ('handoff-packet', 'Stop'), ('guard-launcher', 'PreToolUse'),
             ('project-hooks', 'pre-merge-gate'), ('project-hooks', 'closing-check')]
    assert [launch(plugin, *pair) for pair in pairs] == [unavailable(*pair) for pair in pairs]


# What stands at the program's place, the ends of its warm-up and of its call, and the answer.
STATES = {
    'no program': (None, 0, 0, 'not asked'),
    'a folder': ('folder', 0, 0, 'not asked'),
    'a link': ('link', 0, 0, 'not asked'),
    'not executable': ('file 644', 0, 0, 'relayed' if os.name == 'nt' else 'not asked'),
    'switched off': ('file', 0, 0, 'not asked'),
    'the warm-up fails': ('file', 2, 0, 'warm-up only'),
    'the warm-up does not start': ('file', OSError('fixture'), 0, 'warm-up only'),
    'the call does not start': ('file', 0, OSError('fixture'), 'discarded'),
    'status 64': ('file', 0, 64, 'discarded'),
    'status 126': ('file', 0, 126, 'discarded'),
    'status 127': ('file', 0, 127, 'discarded'),
    'status 0': ('file', 0, 0, 'relayed'),
    'status 2 denies': ('file', 0, 2, 'relayed'),
    'status 37': ('file', 0, 37, 'relayed'),
}


@pytest.mark.parametrize('name,event,tail,words', [
    ('handoff-packet', 'Stop', [], []),
    ('project-hooks', 'pre-compact', TAIL, ['plugin', 'pre-compact']),
], ids=['event', 'job'])
def test_launcher_relays_its_program_or_steps_aside(plugin, launcher, monkeypatch, capfdbinary,
                                                    name, event, tail, words):
    binary = plugin / 'bin' / (name + '.exe')
    stdout, stderr = b'partial\xff\r\n', b'error\xfe\r\n'
    monkeypatch.setenv('CLAUDE_PLUGIN_ROOT', str(plugin / 'wrong root'))
    monkeypatch.setattr(sys, 'argv', ['windows_hook.py', name, event, *tail])
    warm_up = ([str(binary), '--mir-warmup'], {'stdin': subprocess.DEVNULL, 'capture_output': True})
    call = ([str(binary), *words], {'capture_output': True})
    wrong = {}
    for state, (place, probe, status, answer) in STATES.items():
        shutil.rmtree(plugin / 'bin')
        (plugin / 'bin').mkdir()
        if place == 'folder':
            binary.mkdir()
        elif place == 'link':
            (plugin / 'bin/target.exe').write_bytes(b'fixture')
            (plugin / 'bin/target.exe').chmod(0o755)
            try:
                binary.symlink_to(plugin / 'bin/target.exe')
            except OSError:
                continue  # Windows without the privilege to link
        elif place:
            binary.write_bytes(b'fixture')
            binary.chmod(0o644 if place == 'file 644' else 0o755)
        monkeypatch.setenv('MIR_NATIVE_HOOKS', '0' if state == 'switched off' else '1')
        calls = []

        def run(argv, ends=(probe, status), calls=calls, **kwargs):
            calls.append((argv, kwargs))
            end = ends[len(calls) - 1]
            if isinstance(end, OSError):
                raise end
            return subprocess.CompletedProcess(argv, end, stdout, stderr)

        monkeypatch.setattr(launcher.subprocess, 'run', run)
        code = launcher.main()
        streams = capfdbinary.readouterr()
        started = {'not asked': [], 'warm-up only': [warm_up]}.get(answer, [warm_up, call])
        expected = (stdout, stderr, status) if answer == 'relayed' else unavailable(name, event)
        if ((streams.out, streams.err, code), calls) != (expected, started):
            wrong[state] = (streams.out, streams.err, code, calls)
    assert wrong == {}


@pytest.mark.skipif(os.name == 'nt', reason='POSIX executable fixture')
def test_launcher_real_child_preserves_or_discards_bytes(plugin):
    # A real program gets the event on stdin, the warm-up before it gets none.
    for name, event, words, status in [('project-hooks', 'post-edit-check',
                                        'plugin post-edit-check', 2),
                                       ('handoff-packet', 'PreToolUse', '', 126)]:
        binary = plugin / 'bin' / (name + '.exe')
        binary.write_text(
            '#!/bin/sh\n'
            'if [ "$*" = "--mir-warmup" ]; then [ -z "$(cat)" ]; exit $?; fi\n'
            f'[ "$*" = "{words}" ] || exit 99\n'
            f'cat; printf "fixture stderr\\n" >&2; exit {status}\n')
        binary.chmod(0o755)
        expected = ((PAYLOAD, b'fixture stderr\n', status) if status == 2
                    else unavailable(name, event))
        assert launch(plugin, name, event) == expected


def shell_argv(shell, command):
    if shell == 'cmd.exe':
        # Codex passes the command as one raw /C argument, without CRT escaping.
        return f'"{os.environ.get("COMSPEC", "cmd.exe")}" /C "{command}"'
    if shell == 'bash':
        # Select Git Bash explicitly; System32/bash.exe may launch WSL instead.
        git = shutil.which('git')
        executable = Path(git).parent.parent / 'bin/bash.exe' if git else None
        if executable is None or not executable.is_file():
            pytest.skip('Git Bash unavailable')
        return [str(executable), '-c', command]
    executable = shutil.which(shell)
    if executable is None:
        pytest.skip(f'{shell} unavailable')
    return [executable, '-NoProfile', '-Command', command]


def registered(plugin, event):
    hook = json.loads((plugin / 'hooks/hooks.json').read_text())['hooks'][event][0]['hooks'][0]
    return hook['commandWindows'].replace('${CLAUDE_PLUGIN_ROOT}', str(plugin))


@pytest.fixture
def windows_python_env(tmp_path):
    shim = tmp_path / 'shim'
    shim.mkdir()
    home = Path(sys.base_prefix)
    shutil.copyfile(home / 'python.exe', shim / 'python3.exe')
    for dll in home.glob('python*.dll'):
        shutil.copyfile(dll, shim / dll.name)
    return dict(os.environ, PYTHONHOME=str(home), PYTHONUTF8='1',
                PATH=str(shim) + os.pathsep + os.environ['PATH'])


@pytest.fixture(scope='module')
def windows_echo_exe(tmp_path_factory):
    root = tmp_path_factory.mktemp('windows-echo')
    source = root / 'echo.rs'
    source.write_text('use std::io::{self, Read, Write}; fn main() { '
                      'if std::env::args().nth(1).as_deref() == Some("--mir-warmup") { return; } '
                      'let mut b = Vec::new(); io::stdin().read_to_end(&mut b).unwrap(); '
                      'io::stdout().write_all(&b).unwrap(); '
                      'io::stderr().write_all(b"fixture stderr\\n").unwrap(); '
                      'let code = std::env::var("FIXTURE_EXIT").unwrap(); '
                      'std::process::exit(code.parse().unwrap()); }')
    binary = root / 'echo.exe'
    subprocess.run(['rustc', str(source), '-o', str(binary)], check=True, timeout=60)
    return binary


@pytest.mark.skipif(os.name != 'nt', reason='Windows shell execution required')
@pytest.mark.parametrize('shell', ['cmd.exe', 'powershell', 'pwsh', 'bash'])
def test_windows_command_streams_and_exact_exit(plugin, windows_python_env, windows_echo_exe,
                                                shell):
    # The announcing and the silent event, each without its program and with an exit of it.
    for name, event, status in [('handoff-packet', 'PreToolUse', None),
                                ('handoff-packet', 'PreToolUse', 2),
                                ('runtime-continuity', 'SessionStart', None),
                                ('runtime-continuity', 'SessionStart', 37)]:
        expected = unavailable(name, event)
        if status is not None:
            shutil.copyfile(windows_echo_exe, plugin / 'bin' / (name + '.exe'))
            expected = (PAYLOAD, b'fixture stderr\n', status)
        result = subprocess.run(shell_argv(shell, registered(plugin, event)), input=PAYLOAD,
                                capture_output=True, timeout=15,
                                env=dict(windows_python_env, FIXTURE_EXIT=str(status)))
        assert (result.stdout, result.stderr, result.returncode) == expected, (event, status)


@pytest.mark.skipif(os.name != 'nt', reason='Windows cmd.exe required')
def test_windows_missing_python_fails_closed(plugin):
    # Hide external commands without changing the shipped command.
    result = subprocess.run(shell_argv('cmd.exe', registered(plugin, 'SessionStart')), input=b'{}',
                            capture_output=True, env=dict(os.environ, PATH=''), timeout=15)
    # cmd.exe reports a missing command as 9009 or 1 depending on host and locale.
    assert result.returncode != 0
    assert result.stdout == b''
