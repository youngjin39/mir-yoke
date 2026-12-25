---
title: Agent-Guided Platform Scope and Supported Bootstrap Boundary
type: template-adr
created: 2026-08-10
amended: 2026-12-25
status: accepted
primary_automation: macos
compatibility_lanes: [linux, wsl]
native_windows: no-ready-receipt
amends: [adr-74, adr-78]
amended_by: [adr-92]
schema: docs/templates/_schema/adr.schema.json
---

# ADR-79 — Agent-Guided Platform Scope and Supported Bootstrap Boundary

ADR-92 decides the order of the systems: macOS first, native Windows as a target after macOS is
stable. This record says what may be claimed about each system until then.

## 1. Decision

1. **macOS** is the primary lane for install, delivery and release evidence.
2. **Linux and WSL** are separate compatibility lanes. Their failure does not invalidate a proven macOS
   provider, unless the same evidence proves that a shared source is broken.
3. **WSL is a Linux host of its own.** It has its own runtime homes, plugin caches, receipts and
   `MIR_CAPABILITY_HOME`. It never uses or claims the homes of native Windows.
4. **Native Windows gets no ready receipt.** The published programs include a Windows x64 build, and
   an agent may adapt what a project needs, with
   [the Windows guide](../operations/windows-wsl-reference-adaptation.md). Readiness is claimed only
   for what was observed on Windows. The presence of sources or files proves nothing.
5. **Unsupported automation stops before it changes anything.** `setup.ps1` prints guidance, ends with
   status 1 and starts no other tool. `mir bootstrap` refuses on native Windows before it reads project
   input. `setup.sh` rejects a system that it does not know.
6. **An agent judges the context, and that gives it no authority.** It reads the contract of the target,
   selects what fits, records its decisions there and runs the checks of the target.

## 2. Consequences

- Evidence for macOS does not depend on a WSL or Windows environment.
- Two systems never share one activation receipt.
- A project on native Windows defines and runs its own checks.
- Results of Linux and WSL are reported apart from those of macOS.

## 3. Out of scope

- A rewrite of the bootstrap in PowerShell.
- A promise for every Unix variant or for another agent runtime.
- Passing over the authority, the protected paths or the checks of a target.

## 4. Verification

- `tests/test_decision_authority.py` holds the lanes and the wording of the guide.
- `tests/test_setup_wrappers.py` holds the refusals of the setup scripts.
