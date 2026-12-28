# 0024. Start the Windows daemon without a console at sign-in

**Accepted · 2026-12-28**

## Context

Windows Terminal could open for the scheduled PowerShell process before it handled `-WindowStyle Hidden`. The script suppressed the child console but stayed alive to wait for the daemon. The CLI still needs its console for interactive use.

## Decision

The EXE installer registers a Windows GUI subsystem launcher in the existing per-user task. It runs the adjacent `peglane.exe daemon` with `CREATE_NO_WINDOW` and null standard streams. It waits for the daemon and returns its exit code so Task Scheduler can ignore duplicate starts while the daemon runs.

Setup recognizes the previous PowerShell action only for the same installation. It applies the [process checks](0007-stop-running-installation.md) to the launcher as well and keeps the [pipe readiness check](0023-windows-daemon-startup.md). The portable ZIP and Store package keep their existing startup paths.

## Alternatives and consequences

Starting the console CLI directly could still open a terminal. Starting it and immediately exiting would end the scheduled task early. The separate launcher adds one executable to the installer and one resident process in place of PowerShell. Revisit this choice if Task Scheduler can start a console application without creating a terminal and track its lifetime directly.
