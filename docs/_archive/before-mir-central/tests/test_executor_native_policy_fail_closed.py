"""The Python command must never bypass a declared native policy."""
from __future__ import annotations

import subprocess
from pathlib import Path

import pytest

from tools.mir_executor import cli, local_hooks
from tools.mir_executor.jobs import JobRecord, JobRegistry

DECLARED = '{"native_policy": {"version": 1, "agent_route": {}}}'
EXECUTE = ['execute', '--change-id', 'fixture', '--category', 'unit', '--codex-args', 'exec task']
IMPORTED = ("from pathlib import Path\n"
            "(Path(__file__).resolve().parents[2] / 'imported').touch()\n")
SELECTS_ROOT = ("from pathlib import Path\n"
                "def register_execute_options(parser):\n"
                "    parser.add_argument('--selected-root', dest='repo_root', type=Path)\n")


def snapshot(root):
    return {path.relative_to(root): (path.lstat().st_mode, path.read_bytes())
            for path in root.rglob('*') if path.is_file()
            and not {'.git', '__pycache__'} & set(path.parts)}


@pytest.fixture
def roots(tmp_path, monkeypatch):
    """The invoking home and another repository; each would leave a mark when its hooks load."""
    result = {name: tmp_path / name for name in ('home', 'target')}
    for root in result.values():
        for directory in ('config', 'tools/mir_executor', 'tasks'):
            (root / directory).mkdir(parents=True)
        (root / 'tools/mir_executor/local.py').write_text(IMPORTED)
        subprocess.run(['git', 'init', '-q', str(root)], check=True)
    for module in (cli, local_hooks):
        monkeypatch.setattr(module, '__file__',
                            str(result['home'] / 'tools/mir_executor/module.py'))
    monkeypatch.chdir(result['home'])
    return result


def declare(root, text=DECLARED):
    (root / 'config/mir-executor.local.json').write_bytes(
        text if isinstance(text, bytes) else text.encode())


def save_job(home, target):
    registry = JobRegistry(home / 'tasks/jobs.db')
    registry.insert(JobRecord(
        job_id='saved', change_id='fixture', category='unit', family=None, repo_root=str(target),
        codex_args=[], timeout_seconds=60, status='completed'))
    registry.close()


def run(argv):
    try:
        return cli.main(argv)
    except SystemExit as stopped:
        return stopped.code


@pytest.mark.parametrize('argv,declaring', [
    (EXECUTE, 'target'), ([*EXECUTE, '--background'], 'target'),
    (['execute', '--dispatch'], 'target'), (['resume', '--job-id', 'saved'], 'target'),
    # The invoking home admits the other repository, so its policy counts for queries as well.
    (EXECUTE, 'home'), (['list-jobs'], 'home'),
    # A saved job names the target that counts, and an option of the project may select it.
    (['resume', '--job-id', 'saved'], 'saved'), (EXECUTE, 'selected'),
])
def test_a_declared_policy_refuses_before_any_effect(roots, tmp_path, capsys, argv, declaring):
    home, target = roots['home'], roots['target']
    refused = home if declaring == 'home' else target
    declare(refused)
    argv = [*argv, '--repo-root', str(target)]
    if declaring == 'saved':
        save_job(home, target)
        (home / 'tasks/jobs.db').chmod(0o640)  # Opening the registry to write restores the mode.
        del argv[-2:]
    elif declaring == 'selected':
        (home / 'tools/mir_executor/local.py').write_text(SELECTS_ROOT)
        argv[-2] = '--selected-root'
    before = snapshot(tmp_path)
    assert run(argv) == 1
    assert capsys.readouterr() == (
        '', f'[mir_executor] {refused} declares native_policy; the native executor is required\n')
    assert snapshot(tmp_path) == before


@pytest.mark.parametrize('text,refused', [
    # The name of the section decides, not its value.
    ('{"native_policy": null}', True), ('{"native_policy": {}}', True), ('{"native_policy"', True),
    # A file that says nothing about it keeps its original place of failure.
    ('{"verifiers":', False), (b'\xff', False), ('[1, 2]', False),
])
def test_the_presence_of_the_section_decides(roots, capsys, text, refused):
    declare(roots['home'], text)
    save_job(roots['target'], roots['target'])
    (roots['home'] / 'tools/mir_executor/local.py').unlink()
    code = run(['status', '--job-id', 'saved', '--repo-root', str(roots['target'])])
    printed = capsys.readouterr()
    assert (code, printed.out == '') == (int(refused), refused)
    assert ('the native executor is required' in printed.err) is refused


@pytest.mark.parametrize('argv,code,stream,text', [
    (['status', '--job-id', 'saved'], 0, 'out', '[STATUS] job_id=saved'),
    (['--help'], 0, 'out', 'usage: '),
    # Malformed arguments are reported as such, before the refusal.
    (['execute', '--category', 'bogus'], 2, 'err', "argument --category: invalid choice: 'bogus'"),
])
def test_what_runs_nothing_stays_available(roots, capsys, argv, code, stream, text):
    declare(roots['home'])
    save_job(roots['home'], roots['home'])
    assert run(argv) == code
    printed = capsys.readouterr()
    assert text in getattr(printed, stream)
    assert 'native executor is required' not in printed.err
    assert not Path('imported').exists()
