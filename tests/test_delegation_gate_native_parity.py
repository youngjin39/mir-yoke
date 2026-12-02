"""Native decision bytes against the Bash captures and ADR-85 expectations."""
import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / 'native/handoff-packet'
GOLDEN = json.loads((CRATE / 'tests/fixtures/g6/delegation.json').read_text())
CASES = [record['input'] for name, record in GOLDEN['cases'].items() if name != 'without_jq']


@pytest.fixture(scope='module')
def gate():
    if shutil.which('cargo') is None:
        pytest.skip('cargo unavailable')
    command = ['cargo', 'build', '--locked', '--bin', 'delegation-gate']
    if os.environ.get('MIR_HANDOFF_CARGO_OFFLINE') == '1':
        command.append('--offline')
    subprocess.run(command, cwd=CRATE, check=True)
    target = Path(os.environ.get('CARGO_TARGET_DIR', CRATE / 'target'))
    if not target.is_absolute():
        target = CRATE / target
    return target / 'debug' / ('delegation-gate.exe' if os.name == 'nt' else 'delegation-gate')


@pytest.mark.parametrize('case', CASES, ids=lambda case: case['name'])
def test_gate_parity(gate, tmp_path, case):
    config = tmp_path / 'config'
    config.mkdir()
    if case['mode'] is not None and not case.get('no_policy'):
        mode = case['mode']
        source = case.get('source', 'lock')
        path, data = (('model-routing.lock.json', {'policy': {'delegation': {'mode': mode}}})
                      if source == 'lock' else ('sub-agent-policy.json',
                          {'mode': mode} if source == 'flat' else {'delegation': {'mode': mode}}))
        (config / path).write_text(json.dumps(data))
    if 'local_mode' in case:
        (config / 'sub-agent-policy.json').write_text(json.dumps({'mode': case['local_mode']}))
    lock = config / 'model-routing.lock.json'
    if case.get('raw_policy') is not None:
        lock.write_text(case['raw_policy'])
    if case.get('broken_policy'):
        lock.unlink()
        lock.symlink_to(tmp_path / 'absent')
    if case.get('directory_lock'):
        lock.unlink()
        lock.mkdir()
    env = {**os.environ, 'CLAUDE_PROJECT_DIR': str(tmp_path),
           'MIR_CODEX_MAIN': '1' if case.get('main') else '0',
           'MIR_R3_FALLBACK': case.get('r3', '0')}
    env.pop('MIR_SUB_AGENT_POLICY', None)
    if any(k in case for k in ('overlay', 'raw_overlay', 'missing_overlay')):
        overlay = tmp_path / 'overlay.json'
        env['MIR_SUB_AGENT_POLICY'] = str(overlay)
        if 'overlay' in case:
            overlay.write_text(json.dumps(case['overlay']))
        elif 'raw_overlay' in case:
            overlay.write_text(case['raw_overlay'])
    payload = case.get('raw', json.dumps(case['payload']))
    # The raw Bash capture remains historical where ADR-85 changes the expected result.
    expected = GOLDEN['cases'][case['name']]
    assert payload == expected['stdin']
    binary = tmp_path / '.mir/bin' / gate.name
    binary.parent.mkdir(parents=True)
    shutil.copy2(gate, binary)
    command = ([str(binary)] if os.name == 'nt' else
               ['bash', str(ROOT / '.claude/hooks/sub-agent-policy-gate.sh')])
    native = subprocess.run(command,
                            input=payload.encode(), capture_output=True, env=env)
    assert (native.returncode, native.stdout, native.stderr) == (
        expected['expected']['exit'], expected['expected']['stdout'].encode(),
        expected['expected']['stderr'].encode())


@pytest.mark.skipif(os.name == 'nt', reason='POSIX wrapper')
@pytest.mark.parametrize('kind', [
    'executable', 'exe', 'missing', 'symlink', 'nonexecutable', 'directory'])
def test_wrapper_dispatch(tmp_path, kind):
    binary = tmp_path / '.mir/bin/delegation-gate'
    binary.parent.mkdir(parents=True)
    marker = b'#!/bin/sh\ncat >&2\nexit 0\n'
    if kind == 'missing':
        pass
    elif kind == 'directory':
        binary.mkdir()
    elif kind == 'symlink':
        target = tmp_path / 'marker'
        target.write_bytes(marker)
        target.chmod(0o755)
        binary.symlink_to(target)
    else:
        if kind == 'exe':
            binary = binary.with_suffix('.exe')
        binary.write_bytes(marker)
        binary.chmod(0o644 if kind == 'nonexecutable' else 0o755)
    payload = b' \x00{"tool_name":"Read"}\r\n\n'
    result = subprocess.run(['bash', str(ROOT / '.claude/hooks/sub-agent-policy-gate.sh')],
                            input=payload, capture_output=True,
                            env={**os.environ, 'CLAUDE_PROJECT_DIR': str(tmp_path)})
    if kind in ('executable', 'exe'):
        assert (result.returncode, result.stderr) == (0, payload)
    else:
        assert result.returncode == 2
        assert result.stdout == b''
        assert b'native delegation-gate' in result.stderr
        assert len(result.stderr) < 512


@pytest.mark.skipif(os.name == 'nt', reason='POSIX PATH setup')
def test_launcher_needs_no_jq_or_python(gate, tmp_path):
    bindir = tmp_path / 'path'
    bindir.mkdir()
    binary = tmp_path / '.mir/bin' / gate.name
    binary.parent.mkdir(parents=True)
    shutil.copy2(gate, binary)
    env = {**os.environ, 'PATH': str(bindir), 'CLAUDE_PROJECT_DIR': str(tmp_path),
           'MIR_R3_FALLBACK': '0'}
    payload = b'{"tool_name":"Read"}'
    native = subprocess.run(
        [shutil.which('bash'), str(ROOT / '.claude/hooks/sub-agent-policy-gate.sh')],
        input=payload, capture_output=True, env=env)
    assert (native.returncode, native.stdout, native.stderr) == (0, b'', b'')
