# Stalls and repeated failure

Inspired by Q00/ouroboros at 5520a3e. Content re-checked at 7783d9f on 2026-10-24.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).

This gives a report. The Main decides about any retry, restart, cancellation, model change or new dispatch.

1. State the window: which attempts, and what counts as measurable progress, for example newly passing cases.
2. Name what the evidence shows, from real error signatures and measurements, not from elapsed time or a
   changing story; Mir Yoke's executor records a signature as `error_sig`. Without them, report insufficient evidence.
   - **Spinning:** the same failure signature, or no progress, in the whole window. Equal signatures can
     still have different causes.
   - **Oscillation:** attempts switch between two alternatives. Look for the boundary or requirement on which
     they conflict.
   - **No drift:** attempts change, the gap to the goal does not. Look for missing evidence.
   - **Diminishing returns:** each gain is smaller. Ask whether the goal is already met well enough.
3. When two fixes that rest on one assumption have failed the same check, write that assumption as one
   sentence. Make an observation that would come out differently if it were false, before a third fix.
4. Name the kind of failure: invalid input or precondition, failed operation, resource or transport, or a result
   that misses the intent. "Transient" does not prove that a retry is safe: name the side effects and the
   completed work first.
5. A pipe can hide the failure of its producer. Use `set -o pipefail`, or inspect the stages one by one.

Report the run, the window, signatures and output locations, start and present measurement, what is unknown, and
one bounded proposal.
