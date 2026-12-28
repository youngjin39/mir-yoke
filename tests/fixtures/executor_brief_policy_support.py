"""Offline homes with a declared brief policy for the entry tests in Rust."""
from __future__ import annotations

import json
import runpy
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
# The job registry of the former executor writes the rows.
sys.path.append(str(ROOT / 'docs/_archive/before-mir-central'))
SUPPORT = runpy.run_path(str(Path(__file__).with_name('executor_execute_support.py')))
DISPATCH = runpy.run_path(str(Path(__file__).with_name('executor_dispatch_cli_support.py')))


def brief_payload():
    return {
        'version': 2, 'task_id': 'sample-task', 'slice_id': 'sample-slice',
        'target_agent': 'offline-agent', 'user_intent': 'Update the owned file.',
        'expanded_goal': 'Update code.txt with the delegated change.',
        'owned_scope': ['code.txt'], 'verification_ids': ['python-tests'],
        'stop_conditions': ['Stop if scope changes.'],
        'resume_state_ref': 'tasks/dispatch/sample-task/sample-slice.json',
        'source_refs': {'task_spec': 'tasks/spec.json', 'phase': 'tasks/phase.json'},
    }


def seed(root):
    launcher, environment, args = DISPATCH['seed'](root, SUPPORT)
    for flag in ('--allow-path', '--verify-cmd'):
        index = args.index(flag)
        del args[index:index + 2]
    config_path = root / 'config/mir-executor.local.json'
    config = json.loads(config_path.read_text())
    config['verifiers']['python-tests'] = config['verifiers'].pop('offline')
    config['native_policy'] = {
        'version': 1, 'brief_profile': {'name': 'closed_verifier_v2'},
        'brief_controls': {'mode': 'brief_owned'},
        'result_policy': {'provider_output': 'sanitize_persisted_text',
                          'attempt_artifact': 'result_json'},
    }
    config_path.write_text(json.dumps(config))
    (root / 'brief.json').write_text(json.dumps(brief_payload()))
    definition = root / '.claude/agents/offline-agent.md'
    definition.parent.mkdir(parents=True, exist_ok=True)
    definition.write_text('---\nexecution_backend: codex\n---\nOffline profile.\n')
    return launcher, environment, args
