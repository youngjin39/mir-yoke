"""Owner-captured goal bounds and execution identity match through the CLI."""
from __future__ import annotations

import hashlib
import json
import shlex
from pathlib import Path

import pytest
from support_executor_policy import DISPATCH, GENERATOR, SUPPORT, invoke, jobs, snapshot
from support_executor_policy import binary as binary

GOLDEN = json.loads((Path(__file__).parent / 'fixtures/executor_hub_profile.json').read_text())


def configure(root, bridge, *, limit=4096, version='9.8.7+fixture', bound=True,
              identity=True):
    path = root / 'config/mir-executor.local.json'
    path.parent.mkdir(exist_ok=True)
    config = json.loads(path.read_text()) if path.exists() else {}
    if limit == 'missing':
        config.pop('input_limit_bytes', None)
    else:
        config['input_limit_bytes'] = limit
    if bridge:
        source = GOLDEN['oracle_source']
        if not identity:
            source = source.replace('def job_identity(', 'def unused_identity(')
        (root / 'tools/mir_executor/local.py').write_text(source)
    else:
        (root / 'tools/mir_executor/local.py').unlink(missing_ok=True)
        policy = {'version': 1}
        if bound:
            policy['brief_profile'] = {'name': 'base_v1', 'input_bound': 'expanded_goal'}
        if identity:
            policy['job_identity'] = {'name': 'codex_mcp_v1', 'package': 'mir-agent-hub'}
            if version is not None:
                policy['job_identity']['package_version'] = version
        if len(policy) > 1:
            config['native_policy'] = policy
    if version not in (None, 'unknown'):
        dist = root / 'mir_agent_hub-9.8.7.dist-info'
        dist.mkdir(exist_ok=True)
        (dist / 'METADATA').write_text(
            f'Metadata-Version: 2.1\nName: mir-agent-hub\nVersion: {version}\n')
    path.write_text(json.dumps(config))


def seed(root, bridge, *, dispatch=True, **config):
    if dispatch:
        launcher, environment, args = DISPATCH['seed'](root, SUPPORT)
        payload = GENERATOR['brief_payload']()
        (root / 'brief.json').write_text(json.dumps(payload))
        definition = root / '.claude/agents/offline-agent.md'
        definition.parent.mkdir(parents=True, exist_ok=True)
        definition.write_text('---\nexecution_backend: codex\n---\nOffline profile.\n')
    else:
        launcher = SUPPORT['seed'](root, 'success')
        environment = SUPPORT['environment'](root, 'success', launcher)
        source = launcher.read_text().replace(
            "assert request['params']['input'] == [{'type': 'text', 'text': 'offline fixture'}]",
            "assert request['params']['input'][0]['type'] == 'text'")
        launcher.write_text(source)
        args = SUPPORT['argv']('background_success')
    configure(root, bridge, **config)
    return launcher, environment, args


@pytest.mark.parametrize('case', GOLDEN['brief_cases'], ids=lambda case: case['name'])
def test_hub_brief_native_matches_owner(binary, tmp_path, case):
    values = []
    for bridge in (True, False):
        root = tmp_path / ('bridge' if bridge else 'native')
        launcher, environment, args = seed(root, bridge, limit=case['limit'], identity=False)
        if case['payload'] is not None:
            (root / 'brief.json').write_text(
                json.dumps(case['payload'], ensure_ascii=True, indent=2))
        else:
            index = args.index('--dispatch-brief')
            del args[index:index + 2]
            args += ['--codex-args', case['text']]
        result = invoke(binary, root, environment, args)
        values.append(snapshot(root, launcher, result, True))
        assert result.returncode == (1 if 'kind' in case else 0), values[-1]
        if 'kind' in case:
            if case['name'] == 'plain_above':
                assert b'Codex input exceeds configured input_limit_bytes' in result.stderr
            else:
                assert case['message'].encode() in result.stderr
            assert not (root / 'provider-methods').exists()
        assert bool(jobs(root)) == (case['payload'] is None and case['name'] != 'plain_above'
                                   or 'kind' not in case)
    assert values[0] == values[1], values


@pytest.mark.parametrize('dispatch', [True, False], ids=['dispatch', 'background'])
@pytest.mark.parametrize('model', [None, '', '模型-é'])
@pytest.mark.parametrize('version', ['9.8.7+fixture', '漢字-é', 'unknown'])
def test_hub_identity_native_matches_owner(binary, tmp_path, dispatch, model, version):
    values = []
    prompt = 'exact café 漢字 😀\nwith trailing space '
    for bridge in (True, False):
        root = tmp_path / ('bridge' if bridge else 'native')
        launcher, environment, args = seed(root, bridge, dispatch=dispatch, version=version,
                                           bound=False)
        for flag in (('--dispatch-brief', '--model') if dispatch else ('--codex-args',)):
            index = args.index(flag)
            del args[index:index + 2]
        args += ['--codex-args', shlex.join(['exec', prompt])]
        if model is not None:
            args += ['--model', model]
        result = invoke(binary, root, environment, args)
        values.append(snapshot(root, launcher, result, dispatch))
        assert result.returncode == (1 if dispatch and not model else 0), values[-1]
        identity = jobs(root)[0]['identity_json']
        expected = {
            'instruction_sha256': hashlib.sha256(prompt.encode()).hexdigest(),
            'package': f'mir-agent-hub {version}', 'tool_schema': 'codex-mcp:tools/codex',
            'model_alias': model if model is not None else (
                'codex-config-default' if dispatch else 'policy-or-config-default'),
            'ceiling': 'none-v1-usage-alerting-only',
        }
        assert identity == json.dumps(expected, sort_keys=True)
        assert identity.isascii()
    assert values[0] == values[1], values
