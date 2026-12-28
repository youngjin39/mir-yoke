"""What the bootstrap in Python makes of the capabilities of the project in the working folder.

    python bootstrap.py capability activate PROFILE
    python bootstrap.py capability finalize STATUS   the status in the receipt of before
"""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

from mir.cli import _console, bootstrap

_console._program = lambda: None  # The installer in Python, whatever console the package pins.

step, word = sys.argv[2:]
root = Path.cwd()
if step == "activate":
    status, evidence = bootstrap._activate_capabilities(root, word)
else:
    status, evidence = bootstrap._finalize_capabilities(root, {"status": word})
if "lock_sha256" in evidence:  # The lock holds times and random numbers.
    lock = (root / evidence["lock_path"]).read_bytes()
    evidence["lock_sha256"] = evidence["lock_sha256"] == hashlib.sha256(lock).hexdigest()
print(json.dumps([status, evidence], sort_keys=True, separators=(",", ":")))
