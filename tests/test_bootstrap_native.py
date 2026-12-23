"""B1 evaluator differential proof with its original isolated test dispatcher."""
from __future__ import annotations

import hashlib
import json
import shutil
import subprocess
from pathlib import Path

import pytest
from support_bootstrap import CASES, HELPER, _fixture, _hash, _signature
from support_bootstrap import native as native

FALLBACK = {
    'malformed_receipt', 'malformed_manifest', 'exotic_path', 'control_path',
    'unsupported_mode', 'missing_receipt', 'missing_manifest', 'duplicate_json_keys',
    'missing_hash', 'missing_path', 'evidence_nonarray', 'greenfield_ready',
}


def _shell(project: Path) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ['bash', '-c', 'source "$1"; mir_bootstrap_gate_state "$2"',
         'b1-baseline', str(HELPER), str(project)], capture_output=True, check=False,
    )


def _dispatch(project: Path) -> subprocess.CompletedProcess[bytes]:
    """Legacy B1 shim isolating the evaluator from the production caller."""
    return subprocess.run(
        ['bash', '-c', '''
source "$1"
native="$2/.mir/bin/bootstrap-gate"
if [ "${MIR_NATIVE_HOOKS:-1}" != 0 ] && [ -f "$native" ] &&
   [ -x "$native" ] && [ ! -L "$native" ] &&
   [ "$("$native" --version)" = 'bootstrap-gate 0.1.0' ]; then
  result="$("$native" "$2")"
  code=$?
  if [ "$code" != 64 ]; then printf '%s\\n' "$result"; exit "$code"; fi
fi
mir_bootstrap_gate_state "$2"
''', 'b1-dispatch', str(HELPER), str(project)], capture_output=True, check=False,
    )


def _compare(left: subprocess.CompletedProcess[bytes],
             right: subprocess.CompletedProcess[bytes]) -> None:
    assert _signature(left) == _signature(right)


@pytest.mark.parametrize('case', CASES)
def test_adoption_native_differential(tmp_path: Path, native: Path, case: str) -> None:
    _fixture(tmp_path, case)
    baseline = _shell(tmp_path)
    _compare(baseline, _dispatch(tmp_path))
    shutil.copy2(native, tmp_path / '.mir/bin/bootstrap-gate')
    evaluated = subprocess.run([str(native), str(tmp_path)], capture_output=True, check=False)
    if case not in FALLBACK:
        assert evaluated.returncode != 64, case
        _compare(baseline, evaluated)
    else:
        assert evaluated.returncode == 64, case
        assert evaluated.stdout == evaluated.stderr == b''
    _compare(baseline, _dispatch(tmp_path))


@pytest.mark.parametrize('case', CASES)
def test_each_family_rejects_mutated_native_verdict(tmp_path: Path, case: str) -> None:
    _fixture(tmp_path, case)
    baseline = _shell(tmp_path)
    # An actual executable mutation, routed through the same dispatcher.
    wrong = 'invalid' if baseline.stdout == b'ready\n' else 'ready'
    code = 1 if wrong == 'invalid' else 0
    executable = tmp_path / '.mir/bin/bootstrap-gate'
    executable.write_text(
        '#!/bin/sh\nif [ "$1" = --version ]; then '
        'printf "bootstrap-gate 0.1.0\\n"; exit 0; fi\n'
        f'printf "{wrong}\\n"\nexit {code}\n'
    )
    executable.chmod(0o755)
    with pytest.raises(AssertionError):
        _compare(baseline, _dispatch(tmp_path))


def test_native_version(native: Path) -> None:
    result = subprocess.run([str(native), '--version'], capture_output=True, check=False)
    assert _signature(result) == (0, b'bootstrap-gate 0.1.0\n', b'')


@pytest.mark.parametrize('probe', ('rollback', 'wrong_version', 'symlink', 'nonexecutable'))
def test_prospective_dispatch_rejects_unusable_binary(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, probe: str,
) -> None:
    _fixture(tmp_path, 'ready')
    executable = tmp_path / '.mir/bin/bootstrap-gate'
    version = 'wrong' if probe == 'wrong_version' else 'bootstrap-gate 0.1.0'
    executable.write_text(
        '#!/bin/sh\nif [ "$1" = --version ]; then '
        f'printf "{version}\\n"; exit 0; fi\n'
        'printf "invalid\\n"\nexit 1\n'
    )
    executable.chmod(0o644 if probe == 'nonexecutable' else 0o755)
    if probe == 'symlink':
        target = executable.with_suffix('.real')
        executable.rename(target)
        executable.symlink_to(target)
    if probe == 'rollback':
        monkeypatch.setenv('MIR_NATIVE_HOOKS', '0')
    _compare(_shell(tmp_path), _dispatch(tmp_path))


@pytest.mark.parametrize('body,change,verdict,fallback', [
    ('{"hooks":{"Z":["run"],"A":["check"]},"theme":"light"}',
     '{"theme":"dark","hooks":{"A":["check"],"Z":["run"]}}', 'ready', False),
    ('{"hooks":{"A":["run"]}}', '{"hooks":{"A":["edited"]}}', 'invalid', False),
    ('{"hooks":{"A":["\\u00e9\\ud83d\\ude00\\u007f\\n\\t\\\\\\\""]}}', None, 'ready', False),
    ('{"hooks":{"A":[1.5]}}', None, 'ready', True),
    ('{"hooks":{"A":[0,-1,9007199254740991,-9007199254740991]}}', None, 'ready', False),
    ('{"hooks":{"\\ue000":0,"\\ud83d\\ude00":1}}', None, 'ready', False),
    ('{"hooks":{"A":[9223372036854775808]}}', None, 'ready', True),
    ('{"hooks":{"A":[9007199254740993]}}', None, 'ready', True),
    ('{"hooks":{"A":[1],"A":[2]}}', None, 'ready', True),
    ('{"hooks":{"A":["\\ud800"]}}', None, 'invalid', True),
    ('{"hooks":{}}', None, 'invalid', False),
    ('{"hooks":[]}', None, 'invalid', False),
    ('[]', None, 'invalid', False),
    ('{}', None, 'invalid', False),
    ('INVALID_UTF8', None, 'ready', True),
    ('{', None, 'invalid', True),
    ('{"hooks":{"A":["ok"]}}', '{"hooks":{"A":[]}}\n{"hooks":{"A":["ok"]}}',
     'invalid', True),
])
def test_settings_hook_digest_native_parity(
    tmp_path: Path, native: Path, body: str, change: str | None,
    verdict: str, fallback: bool,
) -> None:
    _fixture(tmp_path, 'ready')
    settings = tmp_path / '.claude/settings.json'
    settings.parent.mkdir()
    if body == 'INVALID_UTF8':
        settings.write_bytes(b'{"hooks":{"A":["\xff"]}}')
    else:
        settings.write_text(body)
    canonical = subprocess.run(
        ['jq', '-S', '-c', '{hooks: .hooks}', str(settings)],
        capture_output=True, check=False,
    ).stdout
    receipt_path = tmp_path / '.mir/bootstrap-receipt.json'
    receipt = json.loads(receipt_path.read_bytes())
    receipt['evidence'] = [{'path': '.claude/settings.json',
                            'sha256': hashlib.sha256(canonical).hexdigest()}]
    manifest_path = tmp_path / 'config/bootstrap-adoption.json'
    manifest = json.loads(manifest_path.read_bytes())
    manifest['surfaces']['phase2_spec']['evidence_paths'] = ['.claude/settings.json']
    manifest_path.write_text(json.dumps(manifest))
    receipt['manifest']['sha256'] = _hash(manifest_path)
    receipt_path.write_text(json.dumps(receipt))
    if change:
        settings.write_text(change)
    baseline = _shell(tmp_path)
    assert baseline.stdout == (verdict + '\n').encode()
    evaluated = subprocess.run([str(native), str(tmp_path)], capture_output=True, check=False)
    if fallback:
        assert _signature(evaluated) == (64, b'', b'')
    else:
        _compare(baseline, evaluated)
    # Exercise the production receipt-pinned fallback, including unsupported numbers.
    shutil.copy2(native, tmp_path / '.mir/bin/bootstrap-gate')
    receipt['native_evaluator'] = {'path': '.mir/bin/bootstrap-gate', 'sha256': _hash(native)}
    receipt_path.write_text(json.dumps(receipt))
    _compare(baseline, _shell(tmp_path))


def test_settings_old_whole_file_receipt(tmp_path: Path, native: Path) -> None:
    _fixture(tmp_path, 'ready')
    settings = tmp_path / '.claude/settings.json'
    settings.parent.mkdir()
    settings.write_text('{"hooks":{"A":["run"]}}')
    manifest_path = tmp_path / 'config/bootstrap-adoption.json'
    manifest = json.loads(manifest_path.read_bytes())
    manifest['surfaces']['phase2_spec']['evidence_paths'] = ['.claude/settings.json']
    manifest_path.write_text(json.dumps(manifest))
    receipt_path = tmp_path / '.mir/bootstrap-receipt.json'
    receipt = json.loads(receipt_path.read_bytes())
    receipt['manifest']['sha256'] = _hash(manifest_path)
    receipt['evidence'] = [{'path': '.claude/settings.json', 'sha256': _hash(settings)}]
    receipt_path.write_text(json.dumps(receipt))
    baseline = _shell(tmp_path)
    assert baseline.stdout == b'ready\n'
    evaluated = subprocess.run([str(native), str(tmp_path)], capture_output=True, check=False)
    _compare(baseline, evaluated)
