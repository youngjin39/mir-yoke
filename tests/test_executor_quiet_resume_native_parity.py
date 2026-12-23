"""Pinned owner hooks compose with native admission through initial/resume CLI."""
from __future__ import annotations

import json
import runpy
import sqlite3
from pathlib import Path

import pytest

HUB = runpy.run_path(str(Path(__file__).with_name('support_executor_policy.py')))
P1, DISPATCH, SUPPORT = HUB, HUB['DISPATCH'], HUB['SUPPORT']
binary = HUB['binary']
GOLDEN = json.loads((Path(__file__).parent / 'fixtures/executor_quiet_resume.json').read_text())


def seed(root, bridge):
    launcher, environment, args = DISPATCH['seed'](root, SUPPORT)
    config_path = root / 'config/mir-executor.local.json'
    config = json.loads(config_path.read_text())
    config['verifiers']['alias-last'] = config['verifiers']['offline']
    if bridge:
        (root / 'tools/mir_executor/local.py').write_text(GOLDEN['oracle_source'])
    else:
        config['native_policy'] = {
            'version': 1, 'brief_profile': {'name': 'base_v1'},
            'brief_controls': {'mode': 'resume_fill'},
            'verifier_aliases': {'configuration_root': 'initial'},
        }
    config_path.write_text(json.dumps(config))
    (root / 'brief.json').write_text(json.dumps(HUB['GENERATOR']['brief_payload']()))
    definition = root / '.claude/agents/offline-agent.md'
    definition.parent.mkdir(parents=True, exist_ok=True)
    definition.write_text('---\nexecution_backend: codex\n---\nOffline profile.\n')
    return launcher, environment, args


CLI_CASES = [case for case in GOLDEN['cases'] if case['name'].endswith('absent-resume')]
CLI_CASES += [case for case in GOLDEN['cases'] if case['name'].startswith('concrete-')]


@pytest.mark.parametrize('case', CLI_CASES, ids=lambda case: case['name'])
def test_resume_cli_matches_owner(binary, tmp_path, case):
    values = []
    for bridge in (True, False):
        root = tmp_path / ('bridge' if bridge else 'native')
        launcher, environment, args = seed(root, bridge)
        (root / 'brief.json').write_text(case['raw'])
        if case['name'].endswith('resume'):
            args = DISPATCH['resume'](root)
            with sqlite3.connect(root / 'tasks/jobs.db') as connection:
                options = json.loads(connection.execute(
                    'SELECT dispatch_options_json FROM jobs').fetchone()[0])
                for key in ('allow_paths', 'verify_cmds'):
                    if key in case['args']:
                        options[key] = case['args'][key]
                    else:
                        options.pop(key, None)
                connection.execute('UPDATE jobs SET dispatch_options_json=?',
                                   (json.dumps(options),))
        else:
            for flag, key in (('--allow-path', 'allow_paths'), ('--verify-cmd', 'verify_cmds')):
                index = args.index(flag)
                del args[index:index + 2]
                for value in case['args'].get(key, []):
                    args += [flag, value]
        if case['missing']:
            (root / 'brief.json').unlink()
        result = P1['invoke'](binary, root, environment, args)
        values.append(HUB['snapshot'](root, launcher, result, True))
    assert values[0] == values[1], values
