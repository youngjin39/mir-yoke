"""A repository in which nothing happens by itself."""

from __future__ import annotations

from pathlib import Path


def quiet(repository: Path) -> None:
    """After a commit or a fetch Git tidies up in the background, and a test that compares the
    files of the Git folder sees its lock come and go. The settings lie in the repository, so
    they hold for each Git that works there, that of the tested program too."""
    with (repository / ".git/config").open("a", encoding="utf-8", newline="\n") as config:
        config.write("[maintenance]\n\tauto = false\n[gc]\n\tauto = 0\n")
