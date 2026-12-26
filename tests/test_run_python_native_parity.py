"""Pinned run-python command and hook launcher parity; no consumer is changed."""

from __future__ import annotations

import hashlib
import json
import os
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

import pytest
from e02a_binary import binary

ROOT = Path(__file__).resolve().parents[1]
PIN = "1324a3c"
SOURCE_REVISION = "4343aba88e811f14f6147a9a9b818b6fb346bec8"


@pytest.fixture(scope="module")
def programs():
    """Both references and one copy of each binary; a row links them and copies nothing."""
    folder = Path(tempfile.mkdtemp(prefix="run-python-programs-", dir=os.environ.get("TMPDIR")))
    for name, source in (
        ("reference.py", "src/mir/cli/run_python.py"),
        ("reference.sh", ".claude/hooks/_lib/run-python.sh"),
    ):
        contents = subprocess.check_output(["git", "show", f"{SOURCE_REVISION}:{source}"], cwd=ROOT)
        (folder / name).write_bytes(contents)
    shutil.copy2(binary("run-python", "MIR_RUN_PYTHON_BINARY"), folder / "run-python")
    shutil.copy2(
        binary("run-python-launcher", "MIR_RUN_PYTHON_LAUNCHER_BINARY"),
        folder / "run-python-launcher",
    )
    yield folder
    shutil.rmtree(folder)


def install(program, installed):
    installed.unlink(missing_ok=True)
    os.link(program, installed)


@contextmanager
def new_sandbox():
    root = Path(tempfile.mkdtemp(prefix="run-python-", dir=os.environ.get("TMPDIR"))).resolve()
    (root / "home").mkdir()
    project = root / "project space"
    project.mkdir()
    yield root, project
    shutil.rmtree(root)


def differences(programs, rows, prepare):
    """Run each row in a sandbox of its own; keep the rows that differ from the reference.

    A row also names the exit code of its reference, so that it cannot pass because both
    sides stopped early; None stands for a code that the version of Bash decides.
    """
    wrong = {}
    for row, status in rows.items():
        with new_sandbox() as sandbox:
            actual, expected = run_pair(programs, sandbox, row, **prepare(sandbox, row))
        if actual != expected or status not in (None, expected[0]):
            wrong[row] = {"binary": actual, "reference": expected, "exit code": status}
    return wrong


def executable(path, source):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        f'#!/bin/sh\nexec {shlex.quote(sys.executable)} -c {shlex.quote(source)} "$@"\n'
    )
    path.chmod(0o755)


def run_pair(
    programs, sandbox, row, args, *, shell=False, stdin=b"", environment=None, cli_args=None,
    decline=False,
):
    """Return what the binary and what its reference gave: exit code, both streams, effect."""
    root, project = sandbox
    executable_binary = programs / "run-python"
    launcher = programs / "run-python-launcher"
    env = dict(
        os.environ,
        HOME=str(root / "home"),
        PYTHONDONTWRITEBYTECODE="1",
        CLAUDE_PROJECT_DIR=str(project),
        MIR_PROJECT_DIR=str(root / "ignored"),
    )
    env.pop("PYTHONPATH", None)
    env.update(environment or {})
    installed = root / ("provider/bin/run-python-launcher" if shell else "provider/bin/run-python")
    installed.parent.mkdir(parents=True, exist_ok=True)
    python = installed.with_name("python")
    python.symlink_to(sys.executable)
    install(programs / ("reference.sh" if shell else "reference.py"), installed)
    reference = ["/bin/bash", str(installed)] if shell else [str(python), str(installed)]
    argv = (
        args
        if shell
        else cli_args
        if cli_args is not None
        else ["--project-root", str(project), *args]
    )
    expected = subprocess.run(
        [*reference, *argv],
        cwd=root,
        env=env,
        input=stdin,
        capture_output=True,
        timeout=15,
        check=False,
    )
    effect = root / "tool-effect"
    expected_effect = effect.read_bytes() if effect.exists() else None
    effect.unlink(missing_ok=True)
    # The migration contract collapses uncaught tracebacks to their final line.
    if not shell and b"Traceback (most recent call last):" in expected.stderr:
        expected.stderr = expected.stderr.splitlines()[-1] + b"\n"
    destination = os.environ.get("MIR_RUN_PYTHON_RECORDS")
    if destination:
        cwd_spelling = subprocess.check_output(
            [sys.executable, "-c", "import os; print(os.getcwd())"], cwd=root
        ).rstrip(b"\n")

        def normalize(value):
            return (
                value.replace(str(root).encode(), b"${TMP}")
                .replace(cwd_spelling, b"${TMP}")
                .replace(str(executable_binary).encode(), b"${BINARY}")
            )

        record = {
            "pin": PIN,
            "case": row,
            "shell": shell,
            "argv": [normalize(arg.encode()).decode() for arg in argv],
            "stdin_hex": stdin.hex(),
            "stdout_hex": normalize(expected.stdout).hex(),
            "stderr_hex": normalize(expected.stderr).hex(),
            "exit": expected.returncode,
        }
        with Path(destination).open("a") as stream:
            stream.write(json.dumps(record) + "\n")
    install(launcher if shell else executable_binary, installed)
    actual = subprocess.run(
        [str(installed), *argv],
        cwd=root,
        env=env,
        input=stdin,
        capture_output=True,
        timeout=15,
        check=False,
    )
    if decline:
        assert (actual.returncode, actual.stdout, actual.stderr) == (64, b"", b""), row
        install(programs / "reference.sh", installed)
        actual = subprocess.run(
            ["/bin/bash", str(installed), *argv], cwd=root, env=env, input=stdin,
            capture_output=True, timeout=15, check=False,
        )
    actual_effect = effect.read_bytes() if effect.exists() else None
    return (
        (actual.returncode, actual.stdout, actual.stderr, actual_effect),
        (expected.returncode, expected.stdout, expected.stderr, expected_effect),
    )


FACTS = (
    "import __main__, atexit, json, os, sys\n"
    "def facts():\n"
    "    print(json.dumps([os.getcwd(), sys.argv, sys.path, sys.executable, sys.orig_argv,\n"
    "                      getattr(__main__, '__file__', None)], ensure_ascii=False))\n"
    "facts()\n"
    "atexit.register(facts)\n"
)
EXECUTIONS = {
    "inline": 0, "stdin": 0, "script": 0, "module": 0, "package": 0, "symlink": 0,
    "safe-path": 0, "shell-startup": 0,
    "exit-number": 7, "exit-text": 1, "exit-large": 255,
    "exception-separators": 1, "exception-cr": 1, "exception-lines": 1, "syntax": 1,
    "signal": -signal.SIGTERM, "signal-int": -signal.SIGINT,
}


def execution(sandbox, row):
    root, project = sandbox
    # The console is bound to its own interpreter, never to the one of the project.
    executable(project / ".venv/bin/python", "print('WRONG PROJECT INTERPRETER')")
    (project / "helper.py").write_text(FACTS)
    (project / "link.py").symlink_to("helper.py")
    (project / "pkg").mkdir()
    (project / "pkg/__init__.py").write_text("")
    (project / "pkg/__main__.py").write_text(FACTS)
    (root / "marker").mkdir()
    (root / "bash-env").write_text("exit 99\n")
    inline = ["-c", FACTS, "\ud55c\uae00", "space arg", "--flag"]
    args = {
        "stdin": ["-", "arg"],
        "script": ["helper.py", "arg"],
        "module": ["-m", "helper", "arg"],
        "package": ["-m", "pkg", "arg"],
        "symlink": ["link.py", "arg"],
        "exit-number": ["-c", "raise SystemExit(7)"],
        "exit-text": ["-c", "raise SystemExit('message')"],
        "exit-large": ["-c", "raise SystemExit(2**80)"],
        # Only these end a line for str.splitlines, not for the bytes of the reference.
        "exception-separators": ["-c", r"raise UnicodeError('a\vb\fc\u2028d')"],
        "exception-cr": ["-c", r"raise UnicodeError('a\rb')"],
        "exception-lines": ["-c", r"raise ValueError('first\nlast')"],
        "syntax": ["-c", "if :"],
        "signal": ["-c", "import os, signal; os.kill(os.getpid(), signal.SIGTERM)"],
        # A background job of a shell starts with SIGINT ignored; the row sets the handler back.
        # A background job of a shell starts with SIGINT ignored: the row sets the handler back.
        "signal-int": ["-c", "import os; from signal import *; "
                             "signal(SIGINT, default_int_handler); os.kill(os.getpid(), SIGINT)"],
    }.get(row, inline)
    environment = {
        "safe-path": {"PYTHONSAFEPATH": "1", "PYTHONPATH": str(root / "marker")},
        "shell-startup": {"BASH_ENV": str(root / "bash-env"), "SHELLOPTS": "noexec"},
    }.get(row)
    return {"args": ["--", *args], "stdin": FACTS.encode() if row == "stdin" else b"",
            "environment": environment}


def test_python_execution(programs):
    wrong = differences(programs, EXECUTIONS, execution)
    # The reference loses the text of `SystemExit`; the program prints it, as Python does.
    text = wrong.pop("exit-text")
    assert text["reference"] == (1, b"", b"", None)
    assert text["binary"] == (1, b"", b"message\n", None)
    assert wrong == {}


PARSES = {
    "help": 0, "empty": 2, "abbreviated": 0, "tilde": 0, "relative": 0, "missing-root": 1,
}


def parse(sandbox, row):
    _, project = sandbox
    code = ["--", "-c", "print('ok')"]
    return {"args": [], "cli_args": {
        "help": ["--help"],
        "empty": [],
        "abbreviated": [f"--project-r={project}", *code],
        "tilde": ["--project-root", "~/../project space", *code],
        "relative": ["--project-root", "project space", *code],
        "missing-root": ["--project-root", "absent", *code],
    }[row]}


def test_provider_parser(programs):
    assert differences(programs, PARSES, parse) == {}


REFUSALS = {
    "nothing": ["--"],
    "no-source": ["--", "-c"],
    "no-module-name": ["--", "-m"],
    "missing-module": ["--", "-m", "missing_helper"],
    "missing-script": ["--", "missing.py"],
    "directory": ["--", "."],
    "outside": ["--", "../outside.py"],
    "link-outside": ["--", "escape.py"],
    "unknown-option": ["--bad"],
}


def refused(sandbox, row):
    root, project = sandbox
    (root / "outside.py").write_text("print('outside')")
    (project / "escape.py").symlink_to(root / "outside.py")
    return {"args": REFUSALS[row]}


def test_refusals(programs):
    assert differences(programs, dict.fromkeys(REFUSALS, 2), refused) == {}


# The selected program prints its arguments and its input and exits with 7.
ROUTES = {
    "venv": 7, "windows-venv": 7, "uv": 7, "receipt": 7, "manifest": 7, "malformed": 7,
    "no-jq": 7, "manifest-jq-source-stderr": 7, "manifest-bash-env": 7,
    "signal": -signal.SIGTERM,
    "missing": 127, "adoption": 127, "invalid": 127, "receipt-awk-wrong": 127,
    "receipt-awk-missing": 127, "manifest-invalid": 127, "manifest-alias": 127,
    "manifest-linked-root": 127, "manifest-symlink": 127, "manifest-refused": 127,
    "manifest-cdpath": 127, "manifest-dirname-missing": 127, "manifest-dirname-empty-root": 127,
    "receipt-jq-executable-error": 7, "receipt-jq-sha-error": 7,
    "manifest-jq-error": 7, "manifest-jq-sha-error": 7,
    "bad-shebang": None, "directory": None, "binary-format": None,
}


def hook_route(sandbox, route):
    """Build the project, its receipt and the tools of one route; return the call."""
    root, project = sandbox
    path = root / "path"
    path.mkdir()
    # Use only synthetic programs; the selected extension can still run Python.
    printer = (
        "import json,sys; print(json.dumps(sys.argv[1:], ensure_ascii=False), flush=True); "
        "sys.stdout.buffer.write(sys.stdin.buffer.read()); sys.stdout.flush(); sys.exit(7)\n"
    )
    if route == "signal":
        printer = "import os,signal; os.kill(os.getpid(), signal.SIGTERM)"
    if route not in ("missing", "adoption", "uv"):
        executable(
            project
            / (".venv/Scripts/python.exe" if route == "windows-venv" else ".venv/bin/python"),
            printer,
        )
    if route in ("bad-shebang", "directory", "binary-format"):
        python = project / ".venv/bin/python"
        if route == "bad-shebang":
            python.write_text("#!/nonexistent-run-python-interpreter\n")
        elif route == "directory":
            python.unlink()
            python.mkdir()
        else:
            python.write_bytes(b"\x7fELF\x00\x00\x00\x00")
    if route == "uv":
        executable(path / "uv", printer)
    if route == "adoption":
        (project / "config").mkdir()
        (project / "config/bootstrap-adoption.json").write_text("{}")
    if route in ("receipt", "invalid", "malformed", "no-jq") or route.startswith(
        ("manifest", "receipt-")
    ):
        if route != "no-jq":
            jq = shutil.which("jq")
            assert jq, "Pinned launcher parity requires its declared jq dependency"
            (path / "jq").symlink_to(jq)
        executable(
            path / "sha256sum",
            "import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())",
        )
        (path / "awk").symlink_to("/usr/bin/awk")
        (path / "dirname").symlink_to("/usr/bin/dirname")
        external = root / "runtime/bin/mir"
        runtime = external.parent.parent
        verify_args = [
            "runtime-manifest",
            "verify",
            "--runtime-root",
            str(runtime),
            "--manifest",
            str(runtime / "runtime-manifest.json"),
            "--source-url",
            "source",
            "--source-commit",
            "commit",
            "--constraints-sha256",
            "constraints",
        ]
        if route == "manifest-dirname-empty-root":
            verify_args[3] = ""
            verify_args[5] = "runtime-manifest.json"
        if route == "manifest-alias":
            verify_args[5] = str(runtime) + "/./runtime-manifest.json"
        if route == "manifest-linked-root":
            verify_args[3] = str(root / "linked")
            verify_args[5] = str(root / "linked/runtime-manifest.json")
        executable(
            external,
            "import sys\nif sys.argv[1] == 'runtime-manifest': "
            f"sys.exit(0 if sys.argv[1:] == {verify_args!r} "
            f"and {route != 'manifest-refused'!r} else 1)\n" + printer,
        )
        cli = {
            "executable": str(external),
            "sha256": hashlib.sha256(external.read_bytes()).hexdigest(),
        }
        if route == "invalid":
            cli["sha256"] = "bad"
        if route.startswith("manifest"):
            manifest = external.parent.parent / "runtime-manifest.json"
            manifest.write_text("{}")
            cli.update(
                runtime_manifest=str(manifest),
                runtime_manifest_sha256=hashlib.sha256(manifest.read_bytes()).hexdigest(),
                source_url="source",
                source_commit="commit",
                constraints_sha256="constraints",
            )
            if route == "manifest-dirname-empty-root":
                (root / "runtime-manifest.json").write_bytes(manifest.read_bytes())
                cli["runtime_manifest"] = "runtime-manifest.json"
            if route == "manifest-invalid":
                cli["runtime_manifest_sha256"] = "bad"
            elif route == "manifest-alias":
                cli["runtime_manifest"] = str(runtime) + "/./runtime-manifest.json"
            elif route == "manifest-linked-root":
                # Bash resolves the runtime root, so a manifest named through a link differs.
                (root / "linked").symlink_to("runtime")
                cli["executable"] = str(root / "linked/bin/mir")
                cli["runtime_manifest"] = str(root / "linked/runtime-manifest.json")
            elif route == "manifest-symlink":
                target = runtime / "target.json"
                manifest.rename(target)
                manifest.symlink_to(target.name)
        (project / ".mir").mkdir()
        (project / ".mir/bootstrap-receipt.json").write_text(
            "{" if route == "malformed" else json.dumps({"cli": cli})
        )
    if "jq-" in route:
        selected = {
            "receipt-jq-executable-error": ".cli.executable // empty",
            "receipt-jq-sha-error": ".cli.sha256 // empty",
            "manifest-jq-error": ".cli.runtime_manifest // empty",
            "manifest-jq-sha-error": ".cli.runtime_manifest_sha256 // empty",
            "manifest-jq-source-stderr": ".cli.source_url // empty",
        }[route]
        (path / "jq").unlink()
        executable(
            path / "jq",
            "import subprocess,sys; "
            f"p=subprocess.run([{jq!r}, *sys.argv[1:]], capture_output=True); "
            "sys.stdout.buffer.write(p.stdout); sys.stderr.buffer.write(p.stderr); "
            f"selected=sys.argv[2] == {selected!r}; "
            + ("sys.stderr.write('jq diagnostic\\n' if selected else ''); "
               if route.endswith("stderr") else "")
            + ("sys.exit(p.returncode)" if route.endswith("stderr") else
               "sys.exit(7 if selected else p.returncode)"),
        )
    if route == "receipt-awk-wrong":
        (path / "awk").unlink()
        executable(path / "awk", "import sys; sys.stdin.read(); print('wrong')")
    environment = {"PATH": str(path)}
    if route == "manifest-cdpath":
        receipt = project / ".mir/bootstrap-receipt.json"
        document = json.loads(receipt.read_text())
        document["cli"]["executable"] = "runtime/bin/mir"
        receipt.write_text(json.dumps(document))
        environment["CDPATH"] = "."
    if route == "manifest-dirname-missing":
        (path / "dirname").unlink()
    if route == "manifest-dirname-empty-root":
        (path / "dirname").unlink()
        executable(path / "dirname", "print('absent')")
    if route == "receipt-awk-missing":
        (path / "awk").unlink()
        executable(
            path / "sha256sum",
            "from pathlib import Path; Path('tool-effect').write_bytes(b'hash'); "
            "import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())",
        )

    if route == "manifest-bash-env":
        startup = root / "bash-env"
        startup.write_text("printf 'BASH ENV\\n'\n")
        environment["BASH_ENV"] = str(startup)
    return {
        "args": ["-c", "space arg", "\ud55c\uae00"],
        "shell": True,
        "stdin": b"\x00stdin\xff\n",
        "environment": environment,
        "decline": route == "manifest-bash-env",
    }


def test_hook_selection(programs):
    assert differences(programs, ROUTES, hook_route) == {}


def test_hook_environment_precedes_selection(programs):
    with new_sandbox() as (root, project):
        alternate = root / "alternate"
        for directory, marker in ((project, "ORIGINAL"), (alternate, "SELECTED_BY_BASH_ENV")):
            executable(directory / ".venv/bin/python", f"print({marker!r})")
        startup = root / "bash-env"
        startup.write_text(f"export CLAUDE_PROJECT_DIR={shlex.quote(str(alternate))}\n")
        actual, expected = run_pair(
            programs,
            (root, project),
            "bash-env",
            ["-c", "unused"],
            shell=True,
            environment={"PATH": str(root / "empty-path"), "BASH_ENV": str(startup)},
            decline=True,
        )
    assert actual == expected == (0, b"SELECTED_BY_BASH_ENV\n", b"", None)
