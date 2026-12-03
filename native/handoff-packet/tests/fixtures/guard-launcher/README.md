# Guard launcher outcomes

The integration test pins this fixture and replays every version 1 worker
case. Tests use disposable executables and synthetic project and state
roots. The launcher remains unwired.

The supervisor polls the leader while relaying the pipes. For status 0 or 2,
the verdict consists of captured bytes plus the bytes buffered when the
supervisor observes the leader's exit. It does not wait for descendants to
close their pipes. The CLI delivers stdout and stderr independently, keeping
the verdict status if a sink stalls. Exact delivery requires the caller to
drain both sinks through the deadline.
Bytes a surviving descendant writes between leader exit and the snapshot count as worker output, as they do for longer in the direct CLI, which reads until every writer closes.

The worker cutoff reserves one quarter of the caller's budget, up to 500 ms.
The 1,600 ms test budget reserves 400 ms. The supervisor signals the original
group and the leader PID, retries cleanup within the remaining budget and
reaps the leader when signaling or the exit status allows. An unsignaled
live leader that still cannot be signaled after a final retry is left to the
OS when the supervisor exits. The cleanup guard runs on return and unwind.
Descendants can escape cleanup by leaving the group, starting their own
session, or changing credentials so the supervisor can no longer signal
them. Panic-abort builds and a supervisor that is itself killed are outside
the cleanup contract. The final kernel wait to reap a signaled leader can
pass the cutoff. OS launch is synchronous and cannot be interrupted. The
calling CLI's hook deadline bounds a stalled launch. The timeout fixture checks
the inner budget and reaping. Both the reaping and input cutoff tests use a
12-second outer watchdog for hangs.

Recording is synchronous. If less than the reserve remains, the supervisor
skips the record. Otherwise the lock wait is at most the remaining time
minus the reserve. A filesystem call already in flight can pass the cutoff.
Recording is reachable only through the library call with facts. The slice that wires the facts will add an absolute storage deadline.
The fixture's spawn phase uses the account schema's `launch` stage.

The supervisor resolves its executable path before choosing the sibling.
The installer places regular files. Exec follows a link at the worker path.

The supervisor admits the project before polling stdin. It buffers one event,
up to 16 MiB, and drops the source before launching the worker. An unreadable or
oversized event gets the shared entry refusal. A read that reaches the deadline
returns silently. The worker receives the buffered event through its own pipe.
A stalled filesystem can hold a regular-file stdin read past the budget in either entry. Both CLIs supply a pipe and enforce the hook deadline.
On supply failure the shared delegation policy preserves strict denials and
other events pass silently. The version 1 worker fixtures cover healthy
delegation denial.
A supervisor refusal gets one write after the output cutoff only when stderr
is a pipe or socket; a regular file keeps the ordinary deadline.
