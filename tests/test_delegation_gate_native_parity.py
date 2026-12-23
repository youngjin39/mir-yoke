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
# These need the account file itself, and a gate behind the shell launcher can be given only a
# named file. tests/delegation_gate.rs runs them with a fixture account home.
ACCOUNT_ONLY = {'overlay_missing', 'directory_account_file'}
CASES = [record['input'] for name, record in GOLDEN['cases'].items()
         if name not in {'without_jq', *ACCOUNT_ONLY}]


def policy_text(case):
    if 'overlay' in case:
        return json.dumps(case['overlay'])
    for key in ('raw_overlay', 'raw_policy'):
        if case.get(key) is not None:
            return case[key]
    if case['mode'] is None or case.get('no_policy') or case.get('broken_policy'):
        return '{}'  # An absent file sets nothing either, but the real account's would be read.
    mode = {'mode': case['mode']}
    return json.dumps(mode if case.get('source') == 'flat' else {'delegation': mode})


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
    # Neither file of the older contract decides anything any more.
    (config / 'model-routing.lock.json').write_text(json.dumps({'policy': {'delegation': {
        'mode': 'force_codex', 'claude_sub_agent_codex_launch': 'allowed'}}}))
    if 'local_mode' in case:
        (config / 'sub-agent-policy.json').write_text(json.dumps({'mode': case['local_mode']}))
    policy = tmp_path / 'policy.json'
    policy.write_text(policy_text(case))
    env = {**os.environ, 'CLAUDE_PROJECT_DIR': str(tmp_path),
           'MIR_CODEX_MAIN': '1' if case.get('main') else '0',
           'MIR_R3_FALLBACK': case.get('r3', '0'), 'MIR_SUB_AGENT_POLICY': str(policy)}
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
    stdout = expected['expected']['stdout'].replace(
        '${POLICY_FILE}', json.dumps(str(policy))[1:-1])
    stderr = expected['expected']['stderr'].replace('${POLICY_FILE}', str(policy))
    assert (native.returncode, native.stdout, native.stderr) == (
        expected['expected']['exit'], stdout.encode(), stderr.encode())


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
