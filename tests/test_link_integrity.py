"""Test that all markdown internal links resolve to existing files."""
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_all_links_resolve():
    """An archived text keeps its bytes, so its links name the tree of its time and are not checked.

    `mir check docs` skips the same folder. A link from a live document into the archive counts.
    """
    tracked_and_candidate = subprocess.check_output(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard"],
        cwd=ROOT,
        text=True,
    ).splitlines()
    md_files = [
        ROOT / relative
        for relative in tracked_and_candidate
        if relative.endswith(".md")
        and (
            not relative.startswith("docs/_archive/")
            or relative in ("docs/_archive/README.md", "docs/_archive/INDEX.md")
        )
    ]

    pattern = re.compile(r'\[.*?\]\(([^)]+)\)')
    broken = []
    for md in md_files:
        content = md.read_text(encoding="utf-8")
        for match in pattern.finditer(content):
            link = match.group(1).split("#")[0].strip()
            if not link:
                continue
            if link.startswith(("http://", "https://", "mailto:")):
                continue
            target = (md.parent / link).resolve()
            if not target.exists():
                broken.append((str(md.relative_to(ROOT)), link))
    assert not broken, f"Broken links: {broken[:10]}"


def test_context_paths_check_the_file_of_a_link_to_a_section(tmp_path):
    script = tmp_path / "scripts/verify_context_paths.py"
    script.parent.mkdir()
    shutil.copy(ROOT / "scripts/verify_context_paths.py", script)
    (tmp_path / "docs").mkdir()
    (tmp_path / "docs/page.md").write_text("# Part\n", encoding="utf-8")
    (tmp_path / "README.md").write_text(
        "[here](docs/page.md#part) [gone](docs/gone.md#part)\n", encoding="utf-8"
    )
    result = subprocess.run(
        [sys.executable, str(script), "README.md"], capture_output=True, text=True
    )
    assert result.stdout.splitlines() == [
        "FAIL: context path validation",
        "- README.md:1: missing path reference `docs/gone.md`",
    ]


def test_context_paths_know_the_files_of_a_project_of_its_own(tmp_path):
    """The settings page names files that a project makes. This checkout does not have them all."""
    catalog = json.loads(
        (
            ROOT / "plugins/mir-lifecycle-hooks/skills/runtime-continuity/references"
            "/settings-catalog.json"
        ).read_text(encoding="utf-8")
    )
    named = [name for name in catalog["files"].values() if not name.startswith(".")]
    assert "harness/project-policy.json" in named
    script = tmp_path / "scripts/verify_context_paths.py"
    script.parent.mkdir()
    shutil.copy(ROOT / "scripts/verify_context_paths.py", script)
    lines = [f"`{name}`" for name in [*named, "harness/project-kind.json", "harness/gone.json"]]
    (tmp_path / "README.md").write_text("\n".join(lines), encoding="utf-8")
    result = subprocess.run(
        [sys.executable, str(script), "README.md"], capture_output=True, text=True
    )
    assert result.stdout.splitlines() == [
        "FAIL: context path validation",
        f"- README.md:{len(lines)}: missing path reference `harness/gone.json`",
    ]


if __name__ == "__main__":
    test_all_links_resolve()
    print("test_link_integrity: PASS")
