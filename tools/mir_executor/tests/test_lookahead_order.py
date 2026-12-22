"""Python CLI target refusal leaves ordinary errors at their original boundary."""
import contextlib
from types import SimpleNamespace

import pytest

from tools.mir_executor import cli


@pytest.mark.parametrize('contents', [
    None, '{', '[]', '{}', '{"expanded_goal":"x","target_agent":3}',
])
def test_dispatch_undecidable_brief_keeps_writer_and_pre_execute(tmp_path, monkeypatch, contents):
    brief = tmp_path / 'brief.json'
    if contents is not None:
        brief.write_text(contents)
    events = []

    @contextlib.contextmanager
    def writer(root):
        events.append('writer')
        try:
            yield
        finally:
            events.append('exit')

    def prepare(args):
        events.append('pre')
        return tmp_path

    def hook(root, name, *args):
        if name == 'validate_brief':
            events.append('validate')
        return None

    monkeypatch.setattr(cli, '_guard_python_command', lambda *a, **kw: None)
    monkeypatch.setattr(cli, 'authorize_target', lambda *a: None)
    monkeypatch.setattr(cli, 'writer_scope', writer)
    monkeypatch.setattr(cli, '_prepare_execute_root', prepare)
    monkeypatch.setattr(cli, 'invoke_hook', hook)
    with pytest.raises(SystemExit) as error:
        cli.main(['execute', '--dispatch', '--repo-root', str(tmp_path),
                  '--dispatch-brief', str(brief)])
    assert error.value.code == 1
    assert events == ['writer', 'pre', 'validate', 'exit']
    assert not (tmp_path / 'tasks/jobs.db').exists()


def test_resume_malformed_options_falls_through_without_migration(tmp_path):
    from tools.mir_executor.jobs import JobRecord, JobRegistry

    path = tmp_path / 'tasks/jobs.db'
    registry = JobRegistry(path)
    registry.insert(JobRecord(family=None, job_id='saved', change_id='fixture', category='unit',
                              repo_root=str(tmp_path), codex_args=[],
                              dispatch_brief_path='brief.json', allow_harness_self_modify=False,
                              timeout_seconds=600, status='failed', started_at='fixture',
                              dispatch_options_json='{'))
    registry.close()
    before = path.read_bytes()
    cli._guard_resume_target(tmp_path, SimpleNamespace(jobs_db=None, job_id='saved'))
    assert path.read_bytes() == before


def _dispatch_events(tmp_path, monkeypatch, brief, *, validator=None):
    """Run CLI dispatch with logging hooks; `validator` configures validate_brief."""
    from tools.mir_executor import dispatch

    log = tmp_path / 'events'

    def record(name):
        with log.open('a') as stream:
            stream.write(name + '\n')

    @contextlib.contextmanager
    def writer(root):
        record('writer')
        try:
            yield
        finally:
            record('exit')

    def prepare(args):
        record('pre')
        return tmp_path

    def hook(root, name, *args):
        if name == 'validate_brief':
            return validator(record) if validator else None
        record(name)
        return None

    def route(*args):
        record('route')
        raise ValueError('route refusal')

    monkeypatch.setattr(cli, '_guard_python_command', lambda *a, **kw: None)
    monkeypatch.setattr(cli, 'authorize_target', lambda *a: None)
    monkeypatch.setattr(cli, 'writer_scope', writer)
    monkeypatch.setattr(cli, '_prepare_execute_root', prepare)
    monkeypatch.setattr(cli, 'has_hook',
                        lambda root, name: name == 'validate_brief' and validator is not None)
    monkeypatch.setattr(cli, 'invoke_hook', hook)
    monkeypatch.setattr(dispatch, 'resolve_agent_route', route)
    with pytest.raises(SystemExit) as error:
        cli.main(['execute', '--dispatch', '--repo-root', str(tmp_path),
                  '--dispatch-brief', str(brief)])
    assert error.value.code == 1
    assert not (tmp_path / 'tasks').exists()
    return log.read_text() if log.exists() else ''


def test_python_raw_undefined_name_without_validator_refuses_after_pre_execute(
    tmp_path, monkeypatch, capsys,
):
    brief = tmp_path / 'brief.json'
    brief.write_text('{"expanded_goal":"fixture","target_agent":"retired-agent"}')
    assert _dispatch_events(tmp_path, monkeypatch, brief) == 'writer\npre\nexit\n'
    assert capsys.readouterr().err == (
        "[mir_executor] DispatchBrief error: no definition for target agent 'retired-agent'\n"
    )


def test_python_validated_undefined_target_refuses_after_validation(
    tmp_path, monkeypatch, capsys,
):
    brief = tmp_path / 'brief.json'
    brief.write_text('{"expanded_goal":"fixture"}')

    def validator(record):
        record('validate')
        return {'target_agent': 'retired-agent'}

    events = _dispatch_events(tmp_path, monkeypatch, brief, validator=validator)
    assert events == 'writer\npre\nvalidate\nexit\n'
    assert capsys.readouterr().err == (
        "[mir_executor] DispatchBrief error: no definition for target agent 'retired-agent'\n"
    )


def test_python_effectful_validator_keeps_baseline_hook_order(tmp_path, monkeypatch, capsys):
    definition = tmp_path / '.claude/agents/sample-agent.md'
    definition.parent.mkdir(parents=True)
    definition.write_text('---\nexecution_backend: codex\n---\nFixture instructions.\n')
    brief = tmp_path / 'brief.json'
    brief.write_text('{"expanded_goal":"fixture","target_agent":"sample-agent"}')

    def validator(record):
        record('validate')
        return {'target_agent': 'sample-agent'}

    events = _dispatch_events(tmp_path, monkeypatch, brief, validator=validator)
    assert events == 'writer\npre\nvalidate\nrender_brief\nroute\nexit\n'
    assert capsys.readouterr().err == '[mir_executor] DispatchBrief error: route refusal\n'


def test_python_failing_validator_runs_once_per_dispatch(tmp_path, monkeypatch, capsys):
    definition = tmp_path / '.claude/agents/sample-agent.md'
    definition.parent.mkdir(parents=True)
    definition.write_text('---\nexecution_backend: codex\n---\nFixture instructions.\n')
    brief = tmp_path / 'brief.json'
    brief.write_text('{"expanded_goal":"fixture","target_agent":"sample-agent"}')

    def validator(record):
        record('validate')
        raise ValueError('validator refusal')

    events = _dispatch_events(tmp_path, monkeypatch, brief, validator=validator)
    assert events == 'writer\npre\nvalidate\nexit\n'
    assert capsys.readouterr().err == '[mir_executor] DispatchBrief error: validator refusal\n'


def test_python_resume_unknown_schema_falls_through(tmp_path):
    import sqlite3

    db = tmp_path / 'tasks/jobs.db'
    db.parent.mkdir()
    with sqlite3.connect(db) as connection:
        connection.execute('CREATE TABLE jobs(job_id TEXT)')
        connection.execute("INSERT INTO jobs VALUES ('saved')")
    before = db.read_bytes()
    cli._guard_resume_target(tmp_path, SimpleNamespace(jobs_db=None, job_id='saved'))
    assert db.read_bytes() == before


def test_python_deferred_invalid_resume_target_never_routes(tmp_path, monkeypatch):
    from tools.mir_executor import dispatch

    definition = tmp_path / '.claude/agents/Sample_Agent.md'
    definition.parent.mkdir(parents=True)
    definition.write_text('---\nexecution_backend: codex\n---\nFixture instructions.\n')
    args = SimpleNamespace(resume_job_id='saved', target_agent='reviewer')
    # The name error is deferred past the identity check to its usual place ...
    assert cli._refuse_effective_target(tmp_path, args, 'Sample_Agent') is None
    route = dispatch.AgentRoute(
        'Sample_Agent', 'codex', None, None, str(definition), 'sha', 'body')
    monkeypatch.setattr(dispatch, 'guard_python_api', lambda *a: None)
    monkeypatch.setattr(dispatch, 'invoke_hook', lambda *a: route)
    # ... where the name is refused even when a route hook offers a route.
    with pytest.raises(ValueError, match=r"^invalid target_agent: 'Sample_Agent'$"):
        dispatch.resolve_agent_route(tmp_path, 'Sample_Agent')


def test_defined_route_refusal_renders_before_route_hook(tmp_path, monkeypatch, capsys):
    from tools.mir_executor import dispatch

    definition = tmp_path / '.claude/agents/sample-agent.md'
    definition.parent.mkdir(parents=True)
    definition.write_text('---\nexecution_backend: codex\n---\nFixture instructions.\n')
    brief = tmp_path / 'brief.json'
    brief.write_text('{"expanded_goal":"fixture","target_agent":"sample-agent"}')
    events = []

    def hook(root, name, *args):
        if name == 'validate_brief':
            return {'target_agent': 'sample-agent'}
        if name == 'render_brief':
            events.append('render')
        return None

    def route(*args):
        events.append('route')
        raise ValueError('route refusal')

    monkeypatch.setattr(cli, '_guard_python_command', lambda *a, **kw: None)
    monkeypatch.setattr(cli, 'authorize_target', lambda *a: None)
    monkeypatch.setattr(cli, 'writer_scope', lambda *a: contextlib.nullcontext())
    monkeypatch.setattr(cli, '_prepare_execute_root', lambda *a: tmp_path)
    monkeypatch.setattr(cli, 'invoke_hook', hook)
    monkeypatch.setattr(dispatch, 'resolve_agent_route', route)
    with pytest.raises(SystemExit) as error:
        cli.main(['execute', '--dispatch', '--repo-root', str(tmp_path),
                  '--dispatch-brief', str(brief)])
    assert error.value.code == 1
    assert capsys.readouterr().err == '[mir_executor] DispatchBrief error: route refusal\n'
    assert events == ['render', 'route']
    assert not (tmp_path / 'tasks/jobs.db').exists()
