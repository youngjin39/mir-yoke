"""Run with .venv/bin/python -s -P and TMPDIR set to an isolated scratch directory.

The case directory is cwd. Only replace cwd and the checkout prefix in tracebacks,
and UTC timestamps generated in facts.valid_from / valid_to. Streams and files
are lossless UTF-8. Record logical table changes and the SQLite journal mode.
"""

import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from contextlib import closing
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
SEED = """
INSERT INTO entities(id,slug) VALUES (1,'fruit'),(2,'plant');
INSERT INTO content_items(id,source,metadata_json) VALUES
 (1,'self_ingest_md','{"path":"gone.md"}'),(2,'self_ingest_md','{"path":"kept.md"}');
INSERT INTO facts(subject_entity_id,predicate,object_literal,status,created_from,valid_to) VALUES
 (1,'lesson','apple café','active',1,'2001-01-01'),
 (1,'title','apple guide','active',1,NULL),
 (2,'lesson','pear','active',2,'2999-01-01'),
 (2,'tag','apple history','expired',2,NULL),
 (2,'tag','apple old','superseded',NULL,NULL);
"""
TABLES = ["entities", "facts", "audit_log", "content_items", "fact_links", "provenance"]
INSERT = "insert --subject fruit --predicate note --object banana"
OUT = "out.md"
MARKED = "before\r\n<!-- mir:generated:start -->\r\nold\n<!-- mir:generated:end -->\nafter"
DEFAULT = ".mir/memory.db"


def cases():
    def add(name, command, db=None, *, seed=True, files=None, mode="wal", code=0):
        argv = command.split() if isinstance(command, str) else command
        setup = {"files": files or {}}
        if db:
            setup.update(db=db, seed=seed, mode=mode)
        assert name not in records and (argv, setup) not in seen
        seen.append((argv, setup))
        records[name] = (argv, setup, code)

    records, seen = {}, []
    add("no-action", "", code=2)
    add("invalid-action", "made-up", code=2)
    add("help-value", "--help=yes", code=2)
    add("unknown-prefix", "--bad query apple", code=2)
    add("unknown-before-help", "--oops gc --help")
    add("unknown-before-required", "--oops insert", code=2)
    add("unknown-before-apply", "--apply gc", DEFAULT, code=2)
    add("unknown", "--unknown", code=2)
    for action in ["", "query", "insert", "render", "gc", "reconcile-missing"]:
        for flag in ["-h", "--help"]:
            add(f"{action or 'memory'}.{flag}", f"{action} {flag}")
        if not action:
            continue
        base = {"insert": INSERT, "query": "query apple"}.get(action, action)
        add(action + ".unknown", base + " --unknown", code=2)
        add(action + ".db-value", base + " --db", code=2)
        add(action + ".missing", base + " --db ./missing.db", code=2)
        add(action + ".directory", base + " --db .", code=2)
        add(action + ".invalid", base + " --db bad.db", files={"bad.db": "not SQLite"}, code=1)
        add(action + ".empty", base + " --db data.db", "data.db", seed=False)
        add(action + ".default", base, DEFAULT)
    for name, cmd in {
        "query.keyword": "query",
        "query.bad-int": "query x --limit nope",
        "query.no-limit": "query x --limit",
        "query.history-value": "query x --history=yes",
        "query.ambiguous": "query --h",
        "query.help-value": "query --help=yes",
        "query.ambiguous-value": "query apple --h=yes",
        "gc.abbrev-value": "gc --j=yes",
        "render.abbrev-missing": "render --out",
        "insert.separator": INSERT + " --",
        "query.trailing-separator": "query apple --limit 1 --",
        "query.extra": "query x y",
        "insert.required": "insert",
        "insert.partial": "insert --predicate p",
        "insert.choice": INSERT + " --consent bad",
        "insert.choice-first": "insert --consent bad",
        "render.choice": "render --target bad",
        "render.no-output": "render --output-path",
        "render.apply-value": "render --apply=no",
        "gc.apply-value": "gc --apply=no",
        "gc.json-value": "gc --json=no",
        "gc.separator": "gc --",
        "reconcile-missing.ambiguous": "reconcile-missing --d",
        "reconcile-missing.root-value": "reconcile-missing --project-root",
        "reconcile-missing.dry-value": "reconcile-missing --dry-run=yes",
    }.items():
        add(name, cmd, code=2)
    add("query.no-default", "query apple", code=2)
    add("query.overflow", "query apple --limit 9223372036854775808 --db data.db", "data.db", code=1)
    add("query.separator", "query --db data.db -- --apple", "data.db")
    add("query.parent-separator", "-- query apple --db data.db", "data.db")
    add("query.unicode-integer", "query apple --limit -٣ --db data.db", "data.db")
    add("query.short-help", "query apple -hfoo")
    add("gc.last-db", "gc --db absent.db --db data.db", "data.db")
    add(
        "reconcile-missing.root-default",
        "reconcile-missing --project-root project --dry-run",
        DEFAULT,
        files={"project/kept.md": "present"},
    )
    add("query.marker", "query apple", DEFAULT, files={"harness_a.toml": ""})
    add("query.no-schema", "query apple --db empty.db", files={"empty.db": ""}, code=1)
    for name, cmd in {
        "query.history": "query apple --history --limit -1",
        "query.limit": "query --limit 1 apple",
        "query.zero": "query apple --limit=0",
        "query.repeat": "query apple --lim=2 --limit=1 --hist",
        "query.underscore": "query apple --limit 1_0",
        "query.unicode": "query café",
        "query.quote": "query isn't",
        "insert.persistent": INSERT + " --consent persistent",
        "insert.ephemeral": INSERT + " --consent=ephemeral",
        "render.map": "render --target memory-map",
        "render.lessons": "render --target=lessons",
        "render.stdout": "render --apply",
        "render.create": "render --apply --output-path nested/out.md",
        "reconcile-missing.preview": "reconcile-missing --dry-run",
        "gc.json": "gc --json",
        "gc.write": "gc --apply",
        "gc.write-json": "gc --json --apply",
    }.items():
        add(name, cmd + " --db data.db", "data.db")
    for name, cmd in {
        "query": "query apple",
        "render": "render",
        "gc": "gc",
        "reconcile-missing": "reconcile-missing --dry-run",
        "insert": INSERT,
        "gc-write": "gc --apply",
        "render-write": "render --apply",
        "reconcile-write": "reconcile-missing",
    }.items():
        add(name + ".delete", cmd, DEFAULT, mode="delete")
    for name, old, args in [
        ("dry", MARKED, ""),
        ("replace", MARKED, "--apply --target all"),
        ("append", "preface", "--apply --target lessons"),
        ("newline", "preface\n", "--apply --target memory-map"),
    ]:
        add(
            "render." + name,
            f"render {args} --output-path ./{OUT} --db data.db",
            "data.db",
            files={OUT: old},
        )
    for name, flags in [("dry", "--dry-run"), ("apply", "")]:
        add(
            "reconcile-missing.root-" + name,
            f"reconcile-missing --project-root project {flags} --db data.db",
            "data.db",
            files={"project/kept.md": "present"},
        )
    return records


def run(cwd, *args):
    return subprocess.run(
        [sys.executable, "-s", "-P", "-m", "mir.cli", *args],
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=30,
        env=dict(os.environ, COLUMNS="80", PYTHONDONTWRITEBYTECODE="1"),
    )


def rows(db):
    with closing(sqlite3.connect(db)) as conn:
        data = {t: conn.execute(f"SELECT * FROM {t} ORDER BY rowid").fetchall() for t in TABLES}
        data["mode"] = conn.execute("PRAGMA journal_mode").fetchone()[0]
        return data


def capture(cwd, argv, setup, code):
    for name, data in setup["files"].items():
        path = cwd / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data.encode())
    db = cwd / setup["db"] if "db" in setup else None
    if db:
        db.parent.mkdir(parents=True, exist_ok=True)
        run(cwd, "migrate", "up", "--db", str(db)).check_returncode()
        with closing(sqlite3.connect(db)) as conn:
            conn.execute("PRAGMA journal_mode=" + setup["mode"])
            if setup["seed"]:
                conn.executescript(SEED)
        before = rows(db)
    result = run(cwd, "memory", *argv)
    assert result.returncode == code, (argv, result)
    effects = {}
    if db:
        for key, value in rows(db).items():
            if before[key] != value:
                effects[key] = value
        for i, row in enumerate(effects.get("facts", [])):
            row = list(row)
            for col in (6, 7):
                if row[col] and row[col].endswith("+00:00"):
                    datetime.fromisoformat(row[col])
                    row[col] = "<UTC>"
            effects["facts"][i] = row
    for path in cwd.rglob("*"):
        if path.is_file() and path != db:
            name = path.relative_to(cwd).as_posix()
            data = path.read_bytes()
            if name == "empty.db":
                effects["empty.db"] = {"bytes": len(data), "header": data[:20].hex()}
            elif data.decode() != setup["files"].get(name):
                effects[name] = data.decode()
    return dict(
        argv=argv,
        setup=setup,
        stdout=result.stdout.decode().replace(str(cwd), "<cwd>"),
        stderr=result.stderr.decode().replace(str(ROOT), "<checkout>"),
        exit=code,
        effects=effects,
    )


if __name__ == "__main__":
    output = {"seed": SEED, "tables": TABLES, "cases": {}}
    for name, inputs in cases().items():
        with tempfile.TemporaryDirectory() as root:
            output["cases"][name] = capture(Path(root).resolve(), *inputs)
    # One JSON record per line, matching the other frozen library cases.
    records = ",\n".join(
        f"{json.dumps(name)}: {json.dumps(case, ensure_ascii=False)}"
        for name, case in output.pop("cases").items()
    )
    header = json.dumps(output, ensure_ascii=False)[:-1]
    Path(__file__).with_name("memory-console.json").write_text(
        header + ', "cases": {\n' + records + "\n}}\n", encoding="utf-8"
    )
