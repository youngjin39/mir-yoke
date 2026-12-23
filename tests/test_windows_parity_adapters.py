"""Exercise Windows capture expansion without requiring a Windows host."""
import json

import pytest

from tests.lifecycle_golden import GOLDEN, expand, unpack

WINDOWS_ROOT = r'C:\Users\runner\AppData\Local\Temp\x'


def test_every_json_input_survives_windows_expansion():
    count = 0
    for records in GOLDEN['records'].values():
        for record in records:
            try:
                json.loads(unpack(record['input']))
            except (ValueError, UnicodeDecodeError):
                continue
            expanded = expand(record['input'], WINDOWS_ROOT)
            json.loads(expanded)
            count += 1
    assert count > 1600


def test_nested_json_python_and_plain_paths():
    blob = {'text': json.dumps({'payload': json.dumps({'root': '@TMP@'})})}
    result = json.loads(expand(blob, WINDOWS_ROOT, context='json'))
    assert json.loads(result['payload'])['root'] == WINDOWS_ROOT
    source = {'text': "value = '{\"root\": \"@TMP@\"}'"}
    namespace = {}
    exec(expand(source, WINDOWS_ROOT, context='python'), namespace)
    assert json.loads(namespace['value'])['root'] == WINDOWS_ROOT
    nested = {'text': 'code = "path = \'@TMP@/file\'"'}
    exec(expand(nested, WINDOWS_ROOT, context='python'), namespace)
    exec(namespace['code'], namespace)
    assert namespace['path'] == WINDOWS_ROOT + '/file'
    plain = expand({'text': '@TMP@/file'}, WINDOWS_ROOT, context='plain')
    assert plain == (WINDOWS_ROOT + '/file').encode()
    malformed = expand({'text': '{"root":"@TMP@", bad}'}, WINDOWS_ROOT, context='json')
    assert malformed.endswith(b', bad}')


def test_windows_workflow_uses_separate_locked_oracles():
    from pathlib import Path

    import yaml
    root = Path(__file__).resolve().parents[1]
    workflow = yaml.safe_load((root / '.github/workflows/validate.yml').read_text())
    steps = workflow['jobs']['windows_native']['steps']
    suite = next(s for s in steps
                 if 'tests/test_executor_query_native_parity.py' in s.get('run', ''))
    assert 'Python 3.12' in suite['name']
    assert suite['env']['UV_PROJECT_ENVIRONMENT'] == '.venv-312'
    assert '3.14' not in suite['run']
    assert suite['env']['PYTHONUTF8'] == '1'
    assert 'handoff-packet/target' in suite['env']['CARGO_TARGET_DIR']
    assert '!cancelled()' in suite['if']
    lock = next(s for s in steps if s.get('name') == 'Preflight uv lock (Python 3.12)')
    assert '--python 3.12' in lock['run'] and '--locked' in lock['run']
    assert lock['env']['UV_PROJECT_ENVIRONMENT'] == '.venv-312'
    current = next(s for s in steps
                   if 'tests/test_handoff_packet_native_parity.py' in s.get('run', ''))
    assert '--python 3.14' in current['run'] and 'Python 3.14' in current['name']
    assert '!cancelled()' in current['if']
    for job in ('native_handoff', 'windows_native'):
        assert any('tests/test_windows_parity_adapters.py' in step.get('run', '')
                   for step in workflow['jobs'][job]['steps'])


def test_windows_snapshot_expansion_preserves_serialization():
    from tests.lifecycle_golden import snapshot_context
    for records in GOLDEN['records'].values():
        for record in records:
            for name, blob in record['setup'].items():
                if 'directory' in blob or 'symlink' in blob:
                    continue
                context = snapshot_context(name)
                before = unpack(blob)
                after = expand(blob, WINDOWS_ROOT, context=context)
                if context == 'python':
                    compile(after, name, 'exec')
                elif context == 'json':
                    lines = zip(before.splitlines(), after.splitlines(), strict=True)
                    for original, expanded in lines:
                        try:
                            json.loads(original)
                        except (ValueError, UnicodeDecodeError):
                            with pytest.raises((ValueError, UnicodeDecodeError)):
                                json.loads(expanded)
                        else:
                            json.loads(expanded)
