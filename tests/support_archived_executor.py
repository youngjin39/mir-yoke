"""The former executor in Python, as a project with an older copy of it still holds it."""
from __future__ import annotations

import sys
from pathlib import Path

ARCHIVE = Path(__file__).resolve().parents[1] / "docs/_archive/before-mir-central"
PACKAGE = ARCHIVE / "tools/mir_executor"

# `tools` has no `__init__.py`, so `tools.mir_executor` is found behind this repository's own tools.
if str(ARCHIVE) not in sys.path:
    sys.path.append(str(ARCHIVE))
