# 0023. Wait for the installed Windows daemon before finishing setup

**Accepted · 2026-12-28**

## Context

[Stopping the previous copy](0007-stop-running-installation.md) makes the binaries replaceable. Task Scheduler can accept the request to start the replacement minutes before the daemon opens its named pipe. A user who opens the board at this point can exhaust the usual four-second connection retry window.

## Decision

After starting the task, Windows EXE setup runs the installed CLI's internal `check-daemon --wait` command. It opens the same local pipe as the desktop, verifies the account and compares the server executable with its own path. The daemon creates its listener after initialization. The check never starts the service or reads board data.

Setup and the first Windows desktop snapshot each allow up to three minutes for the pipe to appear. Both show progress while waiting. Subsequent desktop requests, CLI and MCP keep their usual connection deadline. No request is retried after writing to the pipe.

## Alternatives and consequences

A fixed sleep would slow down fast starts. Checking task state alone can succeed while the launcher is still initializing. Running `status` can restart the task and hide an installation failure.

If the check fails, setup reports the error and leaves the new files installed without opening the desktop. A separate copy using the same home can prevent completion. Setup leaves that copy running. Revisit the check if the listener starts accepting connections before initialization finishes or the launcher gains its own readiness notification.
