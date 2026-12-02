# POSIX ERE fixtures

A subject matches when any LF-delimited record matches the ERE in the C locale.
The empty subject has no records. A terminal LF ends the last record. Empty
records between delimiters participate in matching. CR is an ordinary byte,
including when it immediately precedes LF. Matching uses bytes.

The frozen answers came from macOS /usr/bin/grep (BSD grep, GNU compatible,
2.6.0-FreeBSD). For each inventory and semantics subject, set LC_ALL=C, send
the exact bytes to grep -qE via stdin, and record exit 0 as true and exit 1 as
false. Any other exit is an oracle error. For a shell string this is equivalent
to sending it with printf '%s'. The live test repeats the same comparison
with the grep on PATH.

The inventory records both guards' effective EREs and the deny-list rows after
guard normalization. Each entry has a positive and a near miss. Plain text
subjects use printable ASCII. Hex subjects preserve control and non-ASCII
bytes. A repetition expands the specified text count times with no added LF.
Unsupported cases pin the translator's refusal categories independently of
grep extensions and of whether the supplied subject would match.

The shell oracle covers NUL-free subjects. Shell variables cannot preserve NUL,
and grep may apply binary-input rules to NULs supplied directly on stdin. The
matcher follows the LF-record contract for all bytes. Each pattern is a single
ERE; grep's option parsing and newline-separated pattern lists are outside that
grammar.
