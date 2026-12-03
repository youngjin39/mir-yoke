# Plugin pre-tool guard worker protocol

Version 1 starts with the two arguments in `argv`. Hold the stdin pipe open
and send zero bytes until stdout supplies the exact `handshake`, including
its single LF. The handshake comes first even for a project that has not
admitted the plugin. The capability listing ends with the same line.

After the handshake, send the event and close stdin. Collect the remaining
stdout, all stderr, and the process exit status. `verdict_statuses` lists all
completed verdict statuses. A status outside that list, or an end by signal,
is no verdict. A process that exits before a valid handshake has supplied no
worker verdict. `old_worker` records the rejection of these arguments by
the baseline binary while stdin was held open and empty. Set
`MIR_GUARD_WORKER_BASELINE` to an absolute path to that binary to repeat
the capture in the integration test.

For each case, create a fresh temporary directory and use it as the working
directory and `CLAUDE_PROJECT_DIR`. If `admitted` is true, create each file
in `admitted_setup` with its literal string bytes and create its parent
directories as needed. The synthetic runtime file prevents telemetry writes
in these standalone cases. Use an otherwise empty environment with a
temporary HOME, and send the literal bytes in `stdin`. Compare the exact
remaining streams and status with `verdict`. Each standalone case leaves its
project tree unchanged.

The Rust integration test also replays the existing frozen pre-tool and
delegation vectors through both entries. It compares the project trees,
including logs, with only newly generated timestamps and durations
normalized.
