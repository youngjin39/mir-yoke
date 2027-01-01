"""`install.sh --replace`: a release takes the place of a Mir Yoke 0.15.0, and gives it back.

The earlier installation is made by the code of 0.15.0 itself, see support_earlier_install.py.
"""

from __future__ import annotations

import json
import os
import re
import shutil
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
from support_install_account import BASH, ROOT, WINDOWS, Person, forget_the_trial, publish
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


def in_order(said: dict) -> dict:
    """The order of the rows is the one in which the packages came."""
    lists = {
        name: rows if isinstance(rows, list) else next(iter(rows.values()))
        for name, rows in said.items()
    }
    return {name: sorted(rows, key=json.dumps) for name, rows in lists.items()}


def is_as_before(person: Person, before: tuple, *aside: str) -> None:
    """Both clients, the earlier folder, the projects and the pointer: nothing is new or missing."""
    said, files = before
    assert in_order(registered(person)) == in_order(said)
    now = person.files()
    # The stand-in writes its own state again, in the order of the last commands.
    own = ("plugins/state.json", ".codex/config.toml", "hold", "held", "go")
    changed = {name for name in files.keys() | now.keys() if files.get(name) != now.get(name)}
    # After a kill: the number of that run, and a record that counts for nothing any more.
    left = (".local/share/mir-yoke/earlier/", ".local/share/mir-yoke/.run-", *aside)
    changed = {name for name in changed if not name.startswith(left)}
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
    assert "stood there before `--replace` is in force again" in failed.stderr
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


def scoped(person: Person, project: Path, *scopes: str) -> None:
    """A package that Claude Code holds for one project: for everybody in it, or for one person."""
    (project / ".claude").mkdir(parents=True, exist_ok=True)
    program = person.tools / ("claude.cmd" if WINDOWS else "claude")
    for scope in scopes:
        subprocess.run(
            [program, "plugin", "install", "mir-core@mir-yoke", "--scope", scope],
            cwd=project, env=person.environment, check=True, capture_output=True,
        )  # fmt: skip


def deny(file: Path) -> bytes:
    """What a person writes into the settings of a project."""
    data = json.loads(file.read_text()) | {"permissions": {"deny": ["Bash(git push *)"]}}
    file.write_text(json.dumps(data, indent=4) + "\n")
    return file.read_bytes()


@pytest.mark.parametrize("way", ["a failure", "back"])
def test_when_nothing_comes_back_all_of_it_is_missing(person, release, earlier, way):
    """The list of what the clients hold is empty then."""
    before = state(person)
    if way == "back":
        assert replace(person, release).returncode == 0
    person.refuse("plugin marketplace add")
    failed = person.back(release) if way == "back" else replace(person, release)
    person.refuse()
    assert failed.returncode == 1 and "in force again" not in failed.stdout + failed.stderr, failed
    missing = failed.stderr.split("this is missing:")[1]
    for tool in ("claude", "codex"):
        assert f"{tool}: the marketplace {earlier.home / 'active'}" in missing, missing
        assert all(f"{tool}: {name} 0.15.0" in missing for name in PACKAGES), missing
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    is_as_before(person, before)


def test_the_settings_of_a_project_are_those_of_the_person(person, release, earlier):
    two = person.home / "Work/two"
    scoped(person, two, "project", "local")
    files = [two / ".claude/settings.json", two / ".claude/settings.local.json"]
    words = ["--from", release, "--replace"]
    value = person.run(release, *words).stdout.split()[-1]
    first = deny(files[0])  # while the question stands open
    assert person.run(release, *words, "--agreed", value).returncode == 0
    assert files[0].read_bytes() == first
    second = deny(files[1])  # and since the replacement
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    assert [file.read_bytes() for file in files] == [first, second]
    rows = client(person, "claude", "plugin", "list")
    assert {row["scope"] for row in rows} == {"user", "project", "local"}


def test_a_project_that_is_gone_does_not_stop_the_way_back(person, release, earlier):
    before = state(person)
    two = person.home / "Work/two"
    scoped(person, two, "project")
    assert replace(person, release).returncode == 0
    shutil.rmtree(two)
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    assert f"note: mir-core did not come back in {two}, because that folder is gone" in gone.stderr
    is_as_before(person, before)
    assert not (share(person) / "unfinished").exists()


def test_one_folder_that_is_gone_keeps_nothing_from_the_other_client(
    person, release, tree, tmp_path
):
    folders = {tool: archive(COMMIT, tmp_path / f"of {tool}") for tool in ("claude", "codex")}
    for tool, verb in (("claude", "install"), ("codex", "add")):
        client(person, tool, "plugin", "marketplace", "add", folders[tool])
        client(person, tool, "plugin", verb, "mir-core@mir-yoke")
    assert replace(person, release).returncode == 0
    folders["codex"].rename(tmp_path / "moved")
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    assert "But nothing comes back in codex, because its folder is gone." in gone.stdout
    assert versions(person, "claude") == {"mir-core": "0.15.0"}
    assert versions(person, "codex") == {}


def test_a_package_that_was_switched_off(person, release, earlier):
    client(person, "claude", "plugin", "disable", "mir-code@mir-yoke")
    file = person.home / ".codex/plugins/state.json"
    data = json.loads(file.read_text())
    data["plugins"]["mir-core"]["enabled"] = False
    file.write_text(json.dumps(data))
    before = registered(person)["claude packages"]
    shown = replace(person, release)
    assert shown.stdout.count("0.15.0 (switched off)") == 2, shown
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    assert registered(person)["claude packages"] == before
    assert "note: mir-core was switched off in codex; switch it off there again" in gone.stderr
    assert "mir-code was" not in gone.stderr


def test_commands_of_before_stay_when_they_are_those_of_the_release(person, release, earlier):
    """0.15.0 brought some of them with the same bytes, and an update can replace them."""
    folder = person.home / ".claude/commands"
    folder.mkdir()
    for name in ("review-code.md", "verify-against-spec.md"):
        text = (ROOT / ".claude/commands" / name).read_bytes().replace(b"\r\n", b"\n")
        (folder / name).write_bytes(text)
    (folder / "analyze-design.md").write_text("mine\n")
    before = state(person)
    assert replace(person, release).returncode == 0
    newer = publish(release.parent, "v9.2.0", command="\nOne more line.\n")
    assert person.install(newer).returncode == 0
    assert "One more line" in (folder / "review-code.md").read_text()
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    is_as_before(person, before)


def test_a_package_that_the_folder_of_before_has_no_more(person, release, tree, tmp_path):
    checkout = archive(COMMIT, tmp_path / "check out")
    for tool, verb in (("claude", "install"), ("codex", "add")):
        client(person, tool, "plugin", "marketplace", "add", checkout)
        for name in ("mir-core", "mir-mcp"):
            client(person, tool, "plugin", verb, f"{name}@mir-yoke")
    assert replace(person, release).returncode == 0
    shutil.rmtree(checkout / "plugins/mir-mcp")
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    for tool in ("claude", "codex"):
        assert versions(person, tool) == {"mir-core": "0.15.0"}
        assert f"note: mir-mcp did not come back in {tool}, because {checkout} " in gone.stderr
    assert not (share(person) / "unfinished").exists()


def test_a_record_without_its_program_is_named_and_not_dropped(person, release, earlier):
    assert replace(person, release).returncode == 0
    program = share(person) / f"earlier/mir{'.exe' if WINDOWS else ''}"
    was = program.read_bytes()
    program.unlink()
    done = person.install(publish(release.parent, "v9.2.0"))
    assert done.returncode == 0 and "is not whole" in done.stdout, done
    assert (share(person) / "earlier/rows").exists()
    program.write_bytes(was)
    program.chmod(0o755)
    assert "What comes back in its place" in person.run(release, "back").stdout


@unix
def test_a_copy_that_cannot_be_deleted_is_not_used_again(person, release, earlier):
    two = person.home / "Work/two"
    scoped(person, two, "project")
    program = person.tools / "rm"
    program.write_text('#!/bin/bash\ncase "$*" in */held) exit 1 ;; esac\nexec /bin/rm "$@"\n')
    program.chmod(0o755)
    assert replace(person, release).returncode == 0
    wrote = deny(two / ".claude/settings.json")
    stopped = person.back(release)
    assert (two / ".claude/settings.json").read_bytes() == wrote
    assert stopped.returncode == 1 and "held cannot be removed" in stopped.stderr, stopped
    program.unlink()
    assert person.back(release).returncode == 0
    assert (two / ".claude/settings.json").read_bytes() == wrote


# What the script takes from its environment. Every other name in it is its own.
GIVEN = {
    "CLAUDE_CONFIG_DIR", "CODEX_HOME", "HOME", "IFS", "LC_ALL", "MIR_CAPABILITY_HOME", "PATH",
    "TMPDIR", "USERPROFILE", "WSL_DISTRO_NAME",
}  # fmt: skip


@unix
def test_no_variable_of_the_shell_gets_into_the_script(person, release, earlier):
    before = state(person)
    text = (ROOT / "scripts/install-account.sh").read_text()
    names = set(re.findall(r"\b([A-Za-z_]\w*)=", text)) | set(
        re.findall(r"\$\{?([A-Za-z_]\w*)", text)
    )
    assert {"ROWS", "GONE", "STUCK", "READER", "HOOKS", "begun"} <= names
    person.environment |= dict.fromkeys(names - GIVEN, "50")
    done = replace(person, release)
    assert done.returncode == 0 and "50" not in done.stderr, done
    assert set(versions(person, "codex")) == {*PACKAGES, "mir-content"}
    gone = person.back(release)
    assert gone.returncode == 0 and not gone.stderr, gone
    is_as_before(person, before)


def test_a_marketplace_that_stays_is_said(person, release):
    assert person.install(release).returncode == 0
    person.refuse("codex plugin marketplace remove")
    stopped = person.back(release)
    person.refuse()
    assert stopped.returncode == 1 and "still has the marketplace mir-yoke" in stopped.stderr
    assert person.back(release).returncode == 0


@unix
def test_an_answer_without_a_list_is_not_an_empty_list(person, release, earlier):
    before = state(person)
    program = person.tools / "codex"
    text = program.read_text()
    for answer in (":", 'echo \'{"error": "no network"}\''):
        other = f'case "$*" in *list*) {answer}; exit ;; esac\nexec'
        program.write_text(text.replace("exec", other))
        refused = person.run(release, "--from", release, "--replace")
        assert refused.returncode == 1 and "nothing was changed" in refused.stderr, refused
    program.write_text(text)
    assert state(person) == before
    assert replace(person, release).returncode == 0
    program.write_text(text.replace("exec", 'case "$*" in *list*) exit ;; esac\nexec'))
    stopped = person.back(release)
    assert stopped.returncode == 1 and "without a list of its plugins" in stopped.stderr, stopped
    program.write_text(text)
    assert person.back(release).returncode == 0
    is_as_before(person, before)


@unix
def test_a_typed_yes_replaces(person, release, earlier):
    for answer, code in (("y", 1), ("yes", 0)):
        ours, theirs = os.openpty()
        os.write(ours, f"{answer}\n".encode())
        done = subprocess.run(
            person.command(release, "--from", release, "--replace"), env=person.environment,
            stdin=theirs, capture_output=True, text=True,
        )  # fmt: skip
        os.close(ours)
        os.close(theirs)
        assert done.returncode == code, done
        assert (share(person) / "earlier").exists() == (code == 0)
    assert set(versions(person, "codex")) == {*PACKAGES, "mir-content"}


@unix
def test_the_command_to_type_runs_from_any_folder(person, release, tmp_path):
    folder = tmp_path / "it's a $folder"
    shutil.copytree(release, folder)
    shown = person.run(folder, "--from", folder)
    line = next(line for line in shown.stdout.splitlines() if line.startswith("Way back: "))
    typed = [BASH, "-c", f"{line.removeprefix('Way back: ')} --trial"]
    done = subprocess.run(typed, env=person.environment, capture_output=True, text=True)
    assert "no installation of this script" in done.stderr, done


def cut(person: Person, release: Path, words: tuple, program: str, when: str, match: str) -> None:
    """A run that is killed with all its programs, right before or after one of their calls."""
    value = person.run(release, *words).stdout.split()[-1]
    file, real = person.tools / program, person.tools / f"real-{program}"
    own = file.exists()
    if own:
        file.rename(real)
    call = f'"{real if own else shutil.which(program, path="/usr/bin:/bin")}" "$@"'
    first = f"{call}; " if when == "after" else ""
    file.write_text(f'#!/bin/bash\ncase "$*" in {match}) {first}kill -9 0 ;; esac\nexec {call}\n')
    file.chmod(0o755)
    done = subprocess.run(
        person.command(release, *words, "--agreed", value), env=person.environment,
        stdin=subprocess.DEVNULL, capture_output=True, text=True, start_new_session=True,
    )  # fmt: skip
    assert done.returncode == -signal.SIGKILL, done
    file.unlink()
    if own:
        real.rename(file)
    lock = share(person) / "capabilities/.apply.lock"
    if lock.exists():
        os.utime(lock, (time.time() - 900,) * 2)


# Between all steps of the table in the script: the record, the mark, both clients, our folder.
CUTS = {
    "--replace": [
        ("mv", "after", "*mir-yoke/.earlier*"),  # a record, and no mark yet
        ("claude", "before", "*uninstall*"),  # the mark, and nothing left yet
        ("claude", "after", "*marketplace\\ remove*"),  # with what a project had in its files
        ("codex", "after", "*marketplace\\ remove*"),
        ("codex", "after", "*add\\ mir-core*"),  # the console works
        ("rm", "before", "*mir-yoke/unfinished"),  # all is there, and the mark, too
        ("rm", "after", "*mir-yoke/unfinished"),
    ],
    "a failure": [
        ("claude", "after", "*marketplace\\ add*Caches*|*marketplace\\ add*.cache*"),
        ("claude", "after", "*scope\\ project*"),
        ("codex", "after", "*add\\ mir-mcp*"),
        ("rm", "after", "*mir-yoke/unfinished"),  # the record alone, once more
        ("mv", "after", "*mir-yoke/earlier\\ *"),  # the record left its place, and lies beside it
    ],
    "back": [
        ("claude", "before", "*uninstall*"),
        ("claude", "after", "*marketplace\\ remove*"),
        ("rm", "before", "*capabilities/active\\ *"),
        ("rm", "after", "*capabilities/active\\ *"),
        ("claude", "after", "*marketplace\\ add*"),
        ("claude", "after", "*scope\\ local*"),
        ("codex", "after", "*add\\ mir-mcp*"),
        ("rm", "before", "*mir-yoke/unfinished"),
        ("rm", "after", "*mir-yoke/unfinished"),
        ("mv", "after", "*mir-yoke/earlier\\ *"),  # the record left its place, and lies beside it
    ],
}


@unix
@pytest.mark.parametrize("then", ["back", "again"])
@pytest.mark.parametrize(
    ("way", "program", "when", "match"),
    [(way, *point) for way, points in CUTS.items() for point in points],
)
def test_after_a_cut_anywhere_both_ways_are_open(
    person, release, earlier, way, program, when, match, then
):
    two = person.home / "Work/two"
    scoped(person, two, "project", "local")
    before = state(person)
    words = ("--from", release, "--replace")
    if way == "back":
        assert replace(person, release).returncode == 0
        words = ("back",)
    if way == "a failure":
        person.refuse("codex plugin add mir-content")
    cut(person, release, words, program, when, match)
    aside = [f".local/share/mir-yoke/{one.name}/" for one in share(person).glob(".earlier-*")]
    if match == "*mir-yoke/earlier\\ *":
        assert aside and not (share(person) / "earlier").exists()
    person.refuse()
    if then == "again":
        done = replace(person, release)
        assert done.returncode == 0, done.stderr
        for tool in ("claude", "codex"):
            assert set(versions(person, tool)) == {*PACKAGES, "mir-content"}
            assert "0.15.0" not in versions(person, tool).values()
    asked = person.run(release, "back")
    if asked.returncode == 1:  # nothing of this script is there, so the one of before has to be
        assert "no installation of this script" in asked.stderr and then == "back"
    else:
        gone = person.back(release)
        assert gone.returncode == 0 and "note:" not in gone.stderr, gone.stderr
        aside = []
    is_as_before(person, before, *aside)  # the next `--replace` sweeps what lies aside


@unix
def test_a_failure_after_a_way_back_that_was_cut_off_claims_nothing(person, release, earlier):
    """`back` had emptied a client, and the files of the release still stood there."""
    before = state(person)
    assert replace(person, release).returncode == 0
    cut(person, release, ("back",), "claude", "after", "*marketplace\\ remove*")
    person.refuse("codex plugin add mir-content")
    failed = person.install(release)
    person.refuse()
    assert failed.returncode == 1 and "is in force" not in failed.stderr, failed
    assert "was cut off before" in failed.stderr
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    is_as_before(person, before)


@unix
def test_what_a_person_wrote_after_a_cut_stays(person, release, earlier):
    """The client took an entry out of the file of a project, and no run put it back."""
    two = person.home / "Work/two"
    scoped(person, two, "project")
    file = two / ".claude/settings.json"
    was = file.read_bytes()
    words = ("--from", release, "--replace")
    cut(person, release, words, "claude", "after", "*marketplace\\ remove*")
    assert file.read_bytes() != was
    wrote = deny(file)
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    assert file.read_bytes() == wrote
    note = next(line for line in gone.stderr.splitlines() if "stays as it is" in line)
    assert Path(note.split("before that run: ")[1]).read_bytes() == was


@unix
def test_a_record_that_is_left_over_promises_nothing(person, release, earlier):
    words = ("--from", release, "--replace")
    cut(person, release, words, "mv", "after", "*mir-yoke/.earlier*")
    for tool, verb in (("claude", "uninstall"), ("codex", "remove")):  # by hand
        for name in PACKAGES:
            client(person, tool, "plugin", verb, f"{name}@mir-yoke")
        client(person, tool, "plugin", "marketplace", "remove", "mir-yoke")
    done = person.install(release)
    assert done.returncode == 0 and "gives back" not in done.stdout, done
    gone = person.back(release)
    assert gone.returncode == 0 and "stood there before" not in gone.stdout, gone


@unix
def test_an_update_that_was_cut_off_and_fails_again(person, release, earlier):
    """What comes back is named: not the release of before the update."""
    before = state(person)
    assert replace(person, release).returncode == 0
    newer = publish(release.parent, "v9.2.0")
    cut(person, newer, ("--from", newer), "codex", "before", "*add\\ mir-content*")
    person.refuse("codex plugin add mir-content")
    failed = person.install(newer)
    person.refuse()
    assert failed.returncode == 1 and "before `--replace` is in force again" in failed.stderr
    is_as_before(person, before)


def test_a_record_that_is_not_whole_keeps_nobody_from_taking_it_away(person, release, earlier):
    assert replace(person, release).returncode == 0
    (share(person) / "earlier/rows").unlink()
    gone = person.back(release)
    assert gone.returncode == 0 and "is not whole" in gone.stdout, gone
    assert versions(person, "claude") == {} == versions(person, "codex")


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
