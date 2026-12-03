# Guard planner entries

- `entries.json` supplies declarations, current Claude and Codex guard
  registrations, and a shipped Stop peer. Tests copy the current guard and
  the W1 reference guard as inert bytes into temporary projects.
- `absent.txt` and `absent.json` capture the complete plan for a directory
  with no declaration or guard.
- `invalid.txt` and `invalid.json` capture the complete plan for a Claude
  guard with an invalid declaration.
- `unselected.txt` and `unselected.json` capture the complete plan for a
  Claude guard with a declaration that omits the guard job.

The expected text and JSON are the exact stdout of `mir-init plan .` and
`mir-init plan . --json` built from detached revision `71149b38`.
