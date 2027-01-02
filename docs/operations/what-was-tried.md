---
title: What Was Tried on Each System
keywords: [evidence, macos, linux, wsl, windows, release, trial]
created: 2027-01-02
---

# What was tried on each system

The one list of what was seen and what was not. Other pages link here and repeat nothing. A new row or a changed one comes with the
release or the run that shows it.

| System | In short |
|---|---|
| macOS | It comes first: releases are built, installed and proven here. |
| Linux | The published release was installed and taken back on x86-64 and arm64, with both real clients, not signed in. |
| WSL | Nothing. What the guide says about it follows from the code. |
| Windows | One real PC: the published release 0.19.0 took the place of an earlier one, and the hooks of both clients ran there by hand. No session of a signed-in client was looked at. Beside it tests on machines of GitHub. |

## In detail

On macOS: a release in a folder (`--from <folder>`), throwaway homes and stand-ins for both clients. On Ubuntu 24.04
(arm64): the same, and a release built there with the real Claude Code 2.1.358 and Codex 0.180.0, without a sign-in: plan,
installation, update and `back`, with what `plugin list` of both says after each. The programs started with the glibc of
Ubuntu 22.04. On x86-64 the tests with stand-ins ran, on a machine of GitHub; the release build checks which glibc
its programs need. Not tried on Linux: WSL, and a session of a signed-in client.

The published release 0.19.0 was downloaded, installed for the account and taken back with the lines of the README on machines of GitHub: macOS
on both processors, Ubuntu 22.04 (x86-64), Ubuntu 24.04 (arm64) and Windows, with the real clients, not signed in.

On Windows (x64) these tests ran on a machine of GitHub, with throwaway homes, stand-ins for both clients and `--trial`,
which leaves the PATH of the account alone and needs a USERPROFILE of its own there: plan, installation, update, `back`,
Ctrl-C, and a program that runs meanwhile. In the run of 2026-12-30 (commit `9ae667c8`) 33 tests passed, 16 for the other systems were skipped
and none failed. Among the 33 is the one that compares the whole home before and after. Some of the 16 have no twin for Windows, so nobody has seen
these there: an update that is stopped (a first installation was), a stop or a full disk while the five commands are written, a failed installation
whose way back fails, too, a `cmp` that is missing or fails, and programs that do not start. The tests for two runs at once, for what a failed installation
leaves and for a `back` that cannot remove everything are younger than that run.
The replacement of an earlier installation ran there on 2027-01-01 (commit `27753a65`) with the real Claude Code 2.1.358 and Codex 0.180.0. The
manager of 0.15.0 had put its packages into both. The plan, a failure in the middle with the way back, the replacement, the hooks of both versions as the
clients start them, and `back` passed. Of a checkout as the marketplace only the replacement and `back` were tried. It was a throwaway home
with `--trial` and a release in a folder.
On one real PC the published release 0.19.0 took the place of an earlier installation for the account itself on 2027-01-02, and projects of an earlier
Mir were converted with `mir init`. The hooks of both clients ran there by hand, as the clients start them. Not seen: a session of a signed-in client, and
what Windows says to a downloaded program without a signature when a person starts it from the desktop.
The MCP server itself answered there in tests; a test that also installs it as a program had not run there when this was written.
