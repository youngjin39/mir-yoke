"""The policy command prints what the released program resolves."""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

from support_executor_query import binary as binary
from support_executor_query import install_pin

ROOT = Path(__file__).resolve().parents[1]


def test_the_policy_command_reaches_the_pinned_program(binary, tmp_path):
    home = tmp_path / 'provider home'
    package = home / 'tools/mir_executor'
    package.mkdir(parents=True)
    for name in ('__init__.py', 'entrypoint.py'):
        shutil.copy2(ROOT / 'tools/mir_executor' / name, package / name)
    (package / 'policy.py').write_text("raise RuntimeError('Python policy imported')\n")
    install_pin(binary, home)
    # A named file stands above the account file, so the account of this host stays out of it.
    (home / 'named.json').write_text('{"routing": {"default": {"model": "named-model"}}}')
    environment = {key: value for key, value in os.environ.items() if not key.startswith('MIR_')}
    environment.update(PYTHONUTF8='1', MIR_SUB_AGENT_POLICY='named.json',
                       PYTHONPATH=os.pathsep.join((str(home), str(ROOT / 'src'))))
    result = subprocess.run(
        [sys.executable, '-m', 'mir', 'policy', 'resolve', '--category', 'unit'],
        cwd=home, env=environment, capture_output=True, timeout=30, check=False)
    assert (result.stdout.splitlines(), result.stderr, result.returncode) == (
        [b'{"model": "named-model", "reasoning_effort": null}'], b'', 0)
