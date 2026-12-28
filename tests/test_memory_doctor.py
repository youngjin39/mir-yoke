from __future__ import annotations

import json
import os
import sqlite3
from pathlib import Path
from unittest.mock import patch

from installed_mir import installed_mir as installed_mir
from installed_mir import run_installed_mir

from mir.cli import context as context_cli
from mir.cli import memory as memory_cli
from mir.core.engine.memory import distill, store
from mir.core.engine.memory.external_store import ExternalStore, ScanResult


def _write_memory_config(root: Path) -> None:
    (root / "docs").mkdir(parents=True)
    (root / "docs" / "memory.md").write_text(
        "portable memory archive doctorprobecontent\n", encoding="utf-8"
    )
    (root / "harness_a.toml").write_text(
        """[memory]
enabled = true
required = true
backend = "sqlite_fts5"
db_path = ".mir/memory.db"
vector_mode = "off"

[memory.embedding]
enabled = false
required = false

[[memory.external_archives]]
slug = "test-docs"
root = "docs"
mode = "indexed"
glob_include = ["**/*.md"]
""",
        encoding="utf-8",
    )


def _ready_project(root: Path) -> Path:
    _write_memory_config(root)
    db_path = root / ".mir" / "memory.db"
    connection = store.connect(db_path)
    try:
        store.apply_migrations(connection.conn)
    finally:
        connection.conn.close()
    assert context_cli.main(["sync", "--db", str(db_path)]) == 0
    return db_path


def test_doctor_reports_ready_fts_baseline(tmp_path, capsys):
    _ready_project(tmp_path)
    capsys.readouterr()

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 0
    report = json.loads(capsys.readouterr().out)

    assert report["status"] == "ready"
    assert report["memory"]["integrity"] == "ok"
    assert report["memory"]["round_trip"] == "ok"
    assert report["memory"]["archive_fts_probe"] == "ok"
    assert report["memory"]["documents_indexed"] >= 1
    assert report["memory"]["chunks_indexed"] >= 1
    assert report["vector"]["mode"] == "off"
    assert not (tmp_path / ".mir" / "bootstrap-receipt.json").exists()


def test_doctor_accepts_a_store_that_is_still_at_018(tmp_path, capsys):
    db_path = _ready_project(tmp_path)
    capsys.readouterr()
    with sqlite3.connect(db_path) as conn:
        conn.executescript(
            "DROP TABLE vec_index_meta; DELETE FROM schema_migrations WHERE version='019'"
        )
    conn.close()

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 0
    report = json.loads(capsys.readouterr().out)
    assert (report["status"], report["memory"]["schema_version"]) == ("ready", "018")


def test_doctor_does_not_create_a_missing_database(tmp_path, capsys):
    _write_memory_config(tmp_path)
    db_path = tmp_path / ".mir" / "memory.db"

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 1
    report = json.loads(capsys.readouterr().out)

    assert report["status"] == "not_ready"
    assert not db_path.exists()


def test_doctor_returns_two_for_malformed_config(tmp_path, capsys):
    (tmp_path / "harness_a.toml").write_text("[memory\nenabled = true\n", encoding="utf-8")

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 2
    report = json.loads(capsys.readouterr().out)
    assert "harness_a.toml" in report["errors"][0]


def test_doctor_rejects_non_1024_embedding_dimension(tmp_path, capsys):
    (tmp_path / "harness_a.toml").write_text(
        """[memory]
enabled = true
required = true
vector_mode = "optional"

[memory.embedding]
enabled = true
required = false
dim = 768
""",
        encoding="utf-8",
    )

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 2
    report = json.loads(capsys.readouterr().out)
    assert "1024" in report["errors"][0]


def test_doctor_requires_encoder_fingerprint_when_embedding_is_enabled(
    tmp_path, capsys
):
    (tmp_path / "harness_a.toml").write_text(
        """[memory]
enabled = true
required = true
vector_mode = "optional"

[memory.embedding]
enabled = true
required = false
dim = 1024
""",
        encoding="utf-8",
    )

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 2
    report = json.loads(capsys.readouterr().out)
    assert "fingerprint" in report["errors"][0]


def test_doctor_rejects_invalid_historical_glob(tmp_path, capsys):
    (tmp_path / "harness_a.toml").write_text(
        """[memory]
enabled = true
required = true
vector_mode = "off"

[[memory.external_archives]]
slug = "docs"
root = "docs"
historical_glob = ["["]
""",
        encoding="utf-8",
    )

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 2
    report = json.loads(capsys.readouterr().out)
    assert "invalid glob" in report["errors"][0]


def test_doctor_rejects_overlapping_archives(tmp_path, capsys):
    (tmp_path / "harness_a.toml").write_text(
        """[memory]
enabled = true
required = true
backend = "sqlite_fts5"
vector_mode = "off"

[[memory.external_archives]]
slug = "all-docs"
root = "docs"

[[memory.external_archives]]
slug = "nested-docs"
root = "docs/decisions"
""",
        encoding="utf-8",
    )

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 2
    report = json.loads(capsys.readouterr().out)
    assert "must not overlap" in report["errors"][0]


def test_memory_gc_is_dry_run_unless_apply_is_explicit(tmp_path, capsys):
    db_path = _ready_project(tmp_path)
    capsys.readouterr()
    connection = store.connect(db_path)
    try:
        fact_id = distill.insert_triple(
            connection.conn,
            distill.Triple(
                subject_slug="expired-fact",
                predicate="lesson",
                object_literal="old memory",
            ),
        )
        connection.conn.execute("UPDATE facts SET valid_to = '2000-01-01' WHERE id = ?", (fact_id,))
        connection.conn.commit()
    finally:
        connection.conn.close()

    assert memory_cli.main(["gc", "--db", str(db_path), "--json"]) == 0
    dry_run = json.loads(capsys.readouterr().out)
    assert dry_run == {"applied": False, "expired": 1, "kept_active": 1}

    assert memory_cli.main(["gc", "--apply", "--db", str(db_path), "--json"]) == 0
    applied = json.loads(capsys.readouterr().out)
    assert applied["applied"] is True
    assert applied["expired"] == 1


def test_db_path_must_remain_inside_project_mir_directory(tmp_path, capsys):
    outside = tmp_path.parent / "outside-memory.db"
    (tmp_path / "harness_a.toml").write_text(
        f'''[memory]
enabled = true
required = true
backend = "sqlite_fts5"
db_path = "{outside}"
vector_mode = "off"
''',
        encoding="utf-8",
    )

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 2
    report = json.loads(capsys.readouterr().out)
    assert "project-relative" in report["errors"][0]
    assert not outside.exists()


def test_archive_symlink_escape_is_not_indexed(tmp_path, installed_mir):
    _write_memory_config(tmp_path)
    outside = tmp_path.parent / f"{tmp_path.name}-outside.md"
    outside.write_text("secret symlink content", encoding="utf-8")
    os.symlink(outside, tmp_path / "docs" / "escape.md")
    db_path = tmp_path / "memory.db"
    connection = store.connect(db_path)
    try:
        store.apply_migrations(connection.conn)
    finally:
        connection.conn.close()

    result = run_installed_mir(installed_mir, tmp_path, "context", "sync", "--db", str(db_path))
    # The sync names the link and goes on; what it points to never gets into the index.
    assert result.returncode == 0, (result.stdout, result.stderr)
    assert b"escape.md" in result.stdout + result.stderr, (result.stdout, result.stderr)
    connection = store.connect(db_path)
    try:
        rows = connection.conn.execute("SELECT relative_path FROM external_documents")
        paths = [row[0] for row in rows]
    finally:
        connection.conn.close()
    assert paths and not any("escape" in path for path in paths), paths


def test_required_vector_mode_blocks_fts_only_index(tmp_path, capsys):
    with patch.object(
        store, "_load_sqlite_vec", return_value=(False, "test extension unavailable")
    ):
        _ready_project(tmp_path)
        capsys.readouterr()
        config_path = tmp_path / "harness_a.toml"
        config = config_path.read_text(encoding="utf-8")
        config = config.replace('vector_mode = "off"', 'vector_mode = "required"')
        config = config.replace(
            "enabled = false\nrequired = false",
            'enabled = true\nrequired = true\nfingerprint = "test-encoder-v1"',
        )
        config_path.write_text(config, encoding="utf-8")

        with patch(
            "mir.core.engine.memory.backends.omlx_http.from_config",
            side_effect=RuntimeError("embedding endpoint unavailable"),
        ):
            assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 1
    report = json.loads(capsys.readouterr().out)
    assert report["vector"]["documents_missing_vectors"] >= 1
    assert any("no vector index evidence" in error for error in report["errors"])


def test_optional_embedding_failure_retries_fts_only_sync(tmp_path, capsys):
    _write_memory_config(tmp_path)
    config_path = tmp_path / "harness_a.toml"
    config = config_path.read_text(encoding="utf-8")
    config = config.replace('vector_mode = "off"', 'vector_mode = "optional"')
    config = config.replace(
        "enabled = false\nrequired = false",
        'enabled = true\nrequired = false\nfingerprint = "test-encoder-v1"',
    )
    config_path.write_text(config, encoding="utf-8")
    db_path = tmp_path / ".mir" / "memory.db"
    connection = store.connect(db_path)
    try:
        store.apply_migrations(connection.conn)
    finally:
        connection.conn.close()

    def unavailable(_texts):
        raise RuntimeError("optional endpoint unavailable")

    original_scan = ExternalStore.scan

    def fail_vector_scan(
        self,
        archive_id,
        *,
        embed_fn=None,
        encoder_fingerprint=None,
        embed_batch_size=None,
    ):
        if embed_fn is not None:
            return ScanResult(
                inserted=0,
                deleted=0,
                reindexed=0,
                unchanged=0,
                failed=(("memory.md", "embedding unavailable"),),
            )
        return original_scan(
            self,
            archive_id,
            embed_fn=None,
            embed_batch_size=embed_batch_size,
        )

    with (
        patch.object(context_cli, "_build_embed_fn", return_value=unavailable),
        patch.object(ExternalStore, "scan", new=fail_vector_scan),
    ):
        assert context_cli.main(["sync", "--db", str(db_path)]) == 0
    output = capsys.readouterr().out
    assert "retrying FTS-only" in output
    with sqlite3.connect(db_path) as raw:
        assert raw.execute("SELECT COUNT(*) FROM external_chunks").fetchone()[0] >= 1


def test_context_sync_missing_vector_backfill_requires_embedding_and_vec(tmp_path, installed_mir):
    _write_memory_config(tmp_path)
    db_path = tmp_path / "memory.db"
    connection = store.connect(db_path)
    try:
        store.apply_migrations(connection.conn)
    finally:
        connection.conn.close()
    seeded = run_installed_mir(installed_mir, tmp_path, "context", "sync", "--db", str(db_path))
    assert seeded.returncode == 0, (seeded.stdout, seeded.stderr)
    assert seeded.stderr == b""

    result = run_installed_mir(
        installed_mir, tmp_path, "context", "sync", "--reindex-missing-vectors",
        "--db", str(db_path),
    )
    assert result.returncode == 2, (result.stdout, result.stderr)
    assert result.stderr == b""
    assert b"embedding" in result.stdout.lower()


def test_doctor_probes_past_a_first_chunk_without_a_stable_token(tmp_path, capsys):
    _write_memory_config(tmp_path)
    # The first indexed chunk holds only short Hangul words; a later one holds a probe token.
    (tmp_path / "docs" / "memory.md").write_text(
        "\ud55c\uae00 \ubb38\uc11c \uba54\ubaa8\n", encoding="utf-8"
    )
    db_path = tmp_path / ".mir" / "memory.db"
    connection = store.connect(db_path)
    try:
        store.apply_migrations(connection.conn)
    finally:
        connection.conn.close()
    assert context_cli.main(["sync", "--db", str(db_path)]) == 0
    (tmp_path / "docs" / "next.md").write_text("portable doctorprobecontent\n", encoding="utf-8")
    assert context_cli.main(["sync", "--db", str(db_path)]) == 0
    capsys.readouterr()

    assert memory_cli.main(["doctor", "--project-root", str(tmp_path), "--json"]) == 0
    report = json.loads(capsys.readouterr().out)

    assert report["memory"]["archive_fts_probe"] == "ok"
    assert report["status"] == "ready"


def test_archive_scan_indexes_documents_in_sorted_path_order(tmp_path, monkeypatch):
    _write_memory_config(tmp_path)
    for index in range(40):
        (tmp_path / "docs" / f"note-{index:02d}.md").write_text(
            f"note {index}\n", encoding="utf-8"
        )
    db_path = tmp_path / ".mir" / "memory.db"
    connection = store.connect(db_path)
    try:
        store.apply_migrations(connection.conn)
    finally:
        connection.conn.close()
    indexed: list[str] = []
    original = ExternalStore._index_file

    def record(self, archive, rel, **kwargs):
        indexed.append(rel)
        return original(self, archive, rel, **kwargs)

    monkeypatch.setattr(ExternalStore, "_index_file", record)
    assert context_cli.main(["sync", "--db", str(db_path)]) == 0

    assert len(indexed) == 41
    assert indexed == sorted(indexed)
