"""The registry's own rule for a stale job."""
from __future__ import annotations

import datetime
import pathlib

from tools.mir_executor.jobs import JobRecord, JobRegistry


def test_find_stale_uses_strict_timeout_boundary(tmp_path: pathlib.Path) -> None:
    started = datetime.datetime(2026, 7, 11, tzinfo=datetime.UTC)
    registry = JobRegistry(tmp_path / "jobs.db")
    try:
        registry.insert(JobRecord(
            job_id="boundary", change_id="sweep-test", category="unit", family=None,
            repo_root=str(tmp_path), codex_args=[], timeout_seconds=60,
            status="running", started_at=started.isoformat(),
        ))
        assert registry.find_stale(started + datetime.timedelta(seconds=179), 120) == []
        assert [job.job_id for job in registry.find_stale(
            started + datetime.timedelta(seconds=181), 120
        )] == ["boundary"]
    finally:
        registry.close()
