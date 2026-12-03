# Guard supply record fixtures

Each case in `records.json` runs independently. Create a synthetic account-owned
state root and use the shared host ID, account ID, scope key and expected pins.
Supply the root's owner UID and a lock wait suitable for an uncontended test.
When `starting` is a string, install its literal decoded UTF-8 bytes at
`pre-tool-guard/<host_id>.json` with a 0700 parent and a 0600 file. A null means
the file starts absent. Run the named operation and compare the result code and
literal file bytes with `result` and `ending`. A null `ending` requires file
absence. On success compare the decoded read value with `snapshot` or the
returned mutation revision with `revision`. Times are UTC milliseconds since
the Unix epoch.

The snapshot is two-space-indented JSON with lexically sorted object keys and
one final LF. Sort scopes by account ID, CLI, entry class and release ID, and
rows by class name. A host ID is constant within its file. Scope pins are
immutable. Rows store failure observations, and probes store their own observed
evidence. The row revision identifies its most recent failure observation. A
receipt binds its host, account, scope key, expected pins, class, and the
row revision it cites. Latest evidence is ordered by UTC time, then receipt
digest at equal times. Replaying a receipt leaves the file intact. The
`apply_reprobe` fixture input describes synthetic verified host-check facts.
Only a passing host check with evidence matching the expected pins can close
an open row. Closure replaces `latest_reprobe` with the proof in `closure`,
even if the previous evidence was newer. Cleared rows keep the proof until
they reopen. A reader refuses an open row with a qualifying host pass and a
cleared row with an absent or mismatched proof. Writers reserve enough capacity
for the largest closure proof of every open row before admitting growth.

Staging and fresh directory cleanup rely on the advisory lock. A same-user
process that ignores the lock and swaps the staging entry between validation
and unlink, or swaps the fresh directory during cleanup, is outside the
contract.

`overflow` is latched once a scope cannot fit. `evicted_revision` starts at
zero and tracks the highest revision removed by eviction. A new scope starts
one revision above that floor so an old receipt cannot clear a new failure.

Fixed labels use enums. Token and lowercase-hex digest validation checks syntax
only. An encoded path can pass validation. Callers must construct tokens and
digests from verified identity and evidence inputs.
