"""`install.sh --replace`: a release takes the place of a Mir Yoke 0.15.0, and gives it back.

The earlier installation is made by the code of 0.15.0 itself, see support_earlier_install.py.
"""

from __future__ import annotations

import os
import signal
import subprocess
import time
from pathlib import Path

import pytest
from support_earlier_install import (
    COMMIT,
    PACKAGES,
    STALE,
    Earlier,
    archive,
    client,
    pointer,
    registered,
    replace,
)
from support_install_account import BASH, WINDOWS, Person, forget_the_trial, publish
from support_install_account import person as person
from support_install_account import release as release

unix = pytest.mark.skipif(WINDOWS, reason="signals and links of macOS and Linux")


@pytest.fixture(scope="module")
def tree(tmp_path_factory):
    return archive(COMMIT, tmp_path_factory.mktemp("earlier") / "tree")


@pytest.fixture
def earlier(person, tree):
    """What the computer of a person had: one enrolled project, and what an update left behind."""
    earlier = Earlier(person, tree)
    earlier.enroll(person.home / "Work/One Project")
    earlier.leave_behind()
    return earlier


def share(person: Person) -> Path:
    return person.home / ".local/share/mir-yoke"


def is_as_before(person: Person, before: tuple) -> None:
    """Both clients, the earlier folder, the projects and the pointer: nothing is new or missing."""
    said, files = before
    assert registered(person) == said
    now = person.files()
    # The stand-in writes its own state again, in the order of the last commands.
    own = ("plugins/state.json", ".codex/config.toml", "hold", "held", "go")
    changed = {name for name in files.keys() | now.keys() if files.get(name) != now.get(name)}
    assert not [name for name in changed if not name.endswith(own)]


def state(person: Person) -> tuple:
    return registered(person), person.files()


def versions(person: Person, tool: str) -> dict[str, set]:
    rows = client(person, tool, "plugin", "list")
    rows = rows if tool == "claude" else rows["installed"]
    return {row["id"].split("@")[0]: row["version"] for row in rows if row["scope"] == "user"}


@pytest.mark.parametrize("pointed", [False, True])
def test_a_release_takes_the_place_of_0_15_0_and_gives_it_back(person, release, earlier, pointed):
    one, two = person.home / "Work/One Project", person.home / "Work/two"
    earlier.enroll(two)
    earlier.leave_behind()  # the second enrollment cleared it away
    program = person.tools / ("claude.cmd" if WINDOWS else "claude")
    subprocess.run(
        [program, "plugin", "install", "mir-core@mir-yoke", "--scope", "project"],
        cwd=two, env=person.environment, check=True, capture_output=True,
    )  # fmt: skip
    if pointed:
        pointer(person).parent.mkdir(parents=True)
        pointer(person).write_text(f"{earlier.home}\n", newline="\n")
    before = state(person)

    refused = person.run(release, "--from", release)
    assert refused.returncode == 1 and "--replace shows the plan" in refused.stderr
    assert state(person) == before

    shown = person.run(release, "--from", release, "--replace")
    assert shown.returncode == 3, shown.stderr
    said = shown.stdout.replace("\\", "/").lower()
    for text in (
        "mir-core 0.15.0", "mir-mcp 0.15.0", COMMIT, earlier.home.as_posix(), one.as_posix(),
        two.as_posix(), f"mir-core 0.15.0 (only in {two.as_posix()})",
    ):  # fmt: skip
        assert text.lower() in said, shown.stdout
    assert state(person) == before

    done = replace(person, release)
    assert done.returncode == 0, done.stderr
    assert "usage: mir" in person.console("--help")
    for tool in ("claude", "codex"):
        now = versions(person, tool)
        assert set(now) == {*PACKAGES, "mir-content"} and "0.15.0" not in now.values()
    now = person.files()
    root = earlier.home.relative_to(person.home).as_posix()
    kept = [name for name in before[1] if name.startswith((f"{root}/", "Work/"))]
    assert f"{root}/{STALE}/left" in kept and f"{root}/consumers.json" in kept
    assert [name for name in kept if now.get(name) != before[1][name]] == []
    assert not [name for name in now if name.startswith((f"{root}/", "Work/")) and name not in kept]
    if WINDOWS:  # elsewhere a throwaway home gets no pointer
        assert pointer(person).read_text().strip() == str(share(person) / "capabilities")
    else:
        assert not pointer(person).exists()

    words = ("sync", "--profile", "code_app", "--mcp", "--apply", "--project-root", one)
    refused = earlier.run(*words)  # its manager stays out
    assert refused.returncode and "enrollment is invalid" in refused.stderr, refused
    assert {name: person.files().get(name) for name in kept} == {n: before[1][n] for n in kept}

    # The next release renews it like any other installation, and the way back stays.
    newer = publish(release.parent, "v9.2.0")
    again = person.install(newer)
    assert again.returncode == 0 and "gives back what stood there" in again.stdout, again.stderr

    asked = person.run(release, "back")
    assert "What comes back in its place" in asked.stdout and COMMIT in asked.stdout
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    assert "What stood there before is in force again" in gone.stdout
    is_as_before(person, before)
    assert pointer(person).exists() == pointed
    # The earlier manager finds everything as it left it.
    checked = earlier.mir("status", "--project-root", one)
    assert checked["active_integrity"] is True, checked
    assert replace(person, release).returncode == 0


STEPS = {
    "a client keeps a package": ("codex plugin remove", "codex plugin marketplace remove"),
    "the first client takes no new one": ("claude plugin install mir-content",),
    "the second client takes no new one": ("codex plugin add mir-content",),
}


@pytest.mark.parametrize("step", STEPS)
def test_a_failure_gives_the_earlier_one_back(person, release, earlier, step):
    before = state(person)
    person.refuse(*STEPS[step])
    failed = replace(person, release)
    person.refuse()
    assert failed.returncode == 1, failed
    assert "The installation that stood there before is in force again" in failed.stderr
    is_as_before(person, before)
    assert not (share(person) / "unfinished").exists() and not (share(person) / "account").exists()
    done = replace(person, release)
    assert done.returncode == 0, done.stderr


@pytest.mark.parametrize("then", ["back", "again"])
def test_what_does_not_come_back_is_named_and_can_be_tried_again(person, release, earlier, then):
    before = state(person)
    person.refuse("codex plugin add mir-co", "codex plugin add mir-mcp")
    failed = replace(person, release)
    person.refuse()
    assert failed.returncode == 1, failed
    missing = failed.stderr.split("this is missing:")[1]
    assert "codex: mir-core 0.15.0" in missing and "codex: mir-mcp 0.15.0" in missing
    assert "claude:" not in missing and "lifecycle" not in missing and " back" in missing
    if then == "again":
        done = person.install(release)
        assert done.returncode == 0, done.stderr
        assert set(versions(person, "codex")) == {*PACKAGES, "mir-content"}
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    is_as_before(person, before)


@pytest.mark.parametrize("then", ["back", "again"])
@pytest.mark.parametrize("held", ["plugin marketplace remove", "plugin add mir-content"])
def test_after_a_kill_the_earlier_one_is_not_forgotten(person, release, earlier, held, then):
    """While the packages of before leave, and while the new ones come."""
    before = state(person)
    words = ["--from", release, "--replace"]
    value = person.run(release, *words).stdout.split()[-1]
    (person.home / "hold").write_text(held)
    told = person.home.parent / "told"
    options = {} if WINDOWS else {"start_new_session": True}
    with told.open("wb") as out:
        running = subprocess.Popen(
            person.command(release, *words, "--agreed", value), env=person.environment,
            stdin=subprocess.DEVNULL, stdout=out, stderr=out, **options,
        )  # fmt: skip
        while not (person.home / "held").exists():
            assert running.poll() is None, told.read_text(encoding="utf-8")
            time.sleep(0.02)
        if WINDOWS:
            end = ["taskkill", "/f", "/t", "/pid", str(running.pid)]
            subprocess.run(end, check=True, capture_output=True)
        else:
            os.killpg(running.pid, signal.SIGKILL)
        (person.home / "go").touch()
        running.wait(timeout=60)
    lock = share(person) / "capabilities/.apply.lock"
    if lock.exists():
        os.utime(lock, (time.time() - 900,) * 2)
    assert (share(person) / "unfinished").exists()
    if then == "again":  # the yes to the replacement was given
        done = person.install(release)
        assert done.returncode == 0, done.stderr
        assert set(versions(person, "codex")) == {*PACKAGES, "mir-content"}
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    is_as_before(person, before)


@unix
def test_ctrl_c_gives_the_earlier_one_back(person, release, earlier):
    before = state(person)
    words = ["--from", release, "--replace"]
    value = person.run(release, *words).stdout.split()[-1]
    (person.home / "hold").write_text("plugin add mir-content")
    running = subprocess.Popen(
        person.command(release, *words, "--agreed", value), env=person.environment,
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        start_new_session=True, text=True,
    )  # fmt: skip
    while not (person.home / "held").exists():
        assert running.poll() is None
        time.sleep(0.02)
    os.killpg(running.pid, signal.SIGINT)
    (person.home / "go").touch()
    told = running.communicate(timeout=60)[0]
    assert running.returncode != 0 and "is in force again" in told, told
    is_as_before(person, before)


def test_a_checkout_in_place_of_a_manager(person, release, tree, tmp_path):
    """`marketplace add <checkout>` and no manager. The folder moves on meanwhile."""
    checkout = archive(COMMIT, tmp_path / "check out")
    for tool, verb in (("claude", "install"), ("codex", "add")):
        client(person, tool, "plugin", "marketplace", "add", checkout)
        client(person, tool, "plugin", verb, "mir-core@mir-yoke")
    before = state(person)
    done = replace(person, release)
    assert done.returncode == 0, done.stderr
    assert str(checkout) in done.stdout and "enrolled" not in done.stdout
    gone = person.back(release)
    assert gone.returncode == 0 and "note:" not in gone.stderr, gone.stderr
    is_as_before(person, before)

    assert replace(person, release).returncode == 0
    for tool in ("claude", "codex"):
        manifest = checkout / f"plugins/mir-core/.{tool}-plugin/plugin.json"
        manifest.write_text(manifest.read_text(encoding="utf-8").replace("0.15.0", "0.16.0"))
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    assert "note: claude has mir-core 0.16.0 now" in gone.stderr
    assert versions(person, "codex") == {"mir-core": "0.16.0"}


def test_a_folder_that_is_gone_is_said_before_anything_happens(person, release, earlier):
    aside = earlier.home.with_name("aside")
    earlier.home.rename(aside)
    before = state(person)
    refused = person.run(release, "--from", release, "--replace")
    assert refused.returncode == 1 and "that folder is gone" in refused.stderr
    assert state(person) == before
    aside.rename(earlier.home)
    assert replace(person, release).returncode == 0
    earlier.home.rename(aside)
    asked = person.run(release, "back")
    assert "cannot come back, because its folder is gone" in asked.stdout, asked.stderr
    assert person.back(release).returncode == 0
    assert versions(person, "claude") == {} == versions(person, "codex")
    assert not (share(person) / "earlier").exists()


def test_an_unfinished_run_of_the_earlier_manager_comes_first(person, release, earlier):
    (earlier.home / ".apply.lock").mkdir()
    before = state(person)
    refused = person.run(release, "--from", release, "--replace")
    assert refused.returncode == 1 and "End that first" in refused.stderr
    assert state(person) == before


def test_the_new_packages_never_go_into_the_earlier_folder(person, release, earlier):
    before = state(person)
    person.environment["MIR_CAPABILITY_HOME"] = str(earlier.home)
    refused = person.run(release, "--from", release, "--replace")
    assert refused.returncode == 1 and "Take MIR_CAPABILITY_HOME out" in refused.stderr
    assert state(person) == before


def test_a_change_between_plan_and_yes_stops_it(person, release, earlier):
    words = ["--from", release, "--replace"]
    value = person.run(release, *words).stdout.split()[-1]
    (person.home / "leaves").write_text("mir-mcp")
    stopped = person.run(release, *words, "--agreed", value)
    assert stopped.returncode == 1 and "something else than this plan says" in stopped.stderr
    assert set(versions(person, "claude")) == set(PACKAGES)
    assert set(versions(person, "codex")) == {*PACKAGES} - {"mir-mcp"}
    assert not (share(person) / "earlier").exists() and not (share(person) / "unfinished").exists()


def test_the_record_is_what_stands_there_at_the_yes(person, release, earlier):
    words = ["--from", release, "--replace"]
    value = person.run(release, *words).stdout.split()[-1]
    client(person, "codex", "plugin", "remove", "mir-mcp@mir-yoke")
    before = state(person)
    done = person.run(release, *words, "--agreed", value)
    assert done.returncode == 0, done.stderr
    assert "codex   mir-code 0.15.0, mir-core 0.15.0, mir-lifecycle-hooks 0.15.0\n" in done.stdout
    assert person.back(release).returncode == 0
    is_as_before(person, before)


@unix
def test_the_link_to_the_earlier_console_leads_to_the_new_one(person, release, earlier):
    link = person.home / ".local/bin/mir"
    link.parent.mkdir(parents=True)
    console = earlier.home / "active/plugins/mir-lifecycle-hooks/bin/mir"
    link.symlink_to(console)
    assert replace(person, release).returncode == 0
    assert "usage: mir" in person.console("--help")
    assert person.back(release).returncode == 0
    assert link.readlink() == console


@pytest.mark.skipif(not WINDOWS, reason="Windows PowerShell")
@pytest.mark.parametrize("home", ["home", "\ud55c \uae00"])
def test_from_windows_powershell_with_a_korean_code_page_and_wsl_first(
    tmp_path, release, tree, home
):
    """The computer of a person: `bash` on the PATH is WSL, so Git Bash is named by its path."""
    forget_the_trial()
    person = Person(tmp_path, home)
    earlier = Earlier(person, tree)
    earlier.enroll(person.home / "Work/One Project")
    before = state(person)
    apps = tmp_path / "WindowsApps"
    apps.mkdir()
    system = Path(os.environ["SystemRoot"], "System32")
    (apps / "bash.exe").write_bytes((system / "find.exe").read_bytes())  # fails in its own way
    environment = person.environment | {"PATH": f"{apps};{person.environment['PATH']}"}

    def powershell(*words) -> tuple[int, str]:
        out = tmp_path / "said.txt"
        line = " ".join(f"'{word}'" for word in (BASH, release / "install.sh", *words, "--trial"))
        script = f"chcp 949 | Out-Null; & {line} *> '{out}'; exit $LASTEXITCODE"
        done = subprocess.run(
            ["powershell.exe", "-NoProfile", "-Command", script], env=environment,
            stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NEW_CONSOLE, check=False,
        )  # fmt: skip
        return done.returncode, out.read_text(encoding="utf-16", errors="replace")

    words = ("--from", release, "--replace")
    status, shown = powershell(*words)
    assert status == 3, shown
    assert r"\bin\bash.exe" in shown and "in PowerShell with & in front of it" in shown
    status, said = powershell(*words, "--agreed", shown.split()[-1])
    assert status == 0, said
    status, shown = powershell("back")
    assert status == 3, shown
    status, said = powershell("back", "--agreed", shown.split()[-1])
    assert status == 0, said
    is_as_before(person, before)
    forget_the_trial()
