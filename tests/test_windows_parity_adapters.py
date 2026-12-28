"""The Windows jobs of the workflow and their Python versions."""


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
                   if 'tests/test_windows_parity_adapters.py' in s.get('run', ''))
    assert '--python 3.14' in current['run'] and 'Python 3.14' in current['name']
    assert '!cancelled()' in current['if']
    for job in ('native_handoff', 'windows_native'):
        assert any('tests/test_windows_parity_adapters.py' in step.get('run', '')
                   for step in workflow['jobs'][job]['steps'])
