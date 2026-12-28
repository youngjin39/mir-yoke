"""`mir` with the installer in Python, whatever console the package pins."""

from mir.cli import _console
from mir.cli.__main__ import main

_console._program = lambda: None
raise SystemExit(main())
