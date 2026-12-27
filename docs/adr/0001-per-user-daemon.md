# 0001. Keep the board in a per-user daemon

**Accepted · 2026-12-26**

## Context

A user can close the board or update the desktop app during an agent session. A hook or MCP call still needs the current claim owner, even when the desktop process has exited.

## Decision

Run `peglane daemon` at login. It owns the SQLite database, process checks and peer connections. The CLI, MCP server, hooks and `peglane-desktop` send JSON-RPC requests over a Windows named pipe or a Unix domain socket on macOS. The daemon checks the connecting process before accepting desktop-only actions such as approvals.

See [0012](0012-microsoft-store.md) for startup and recovery in the Microsoft Store package.

## Alternatives

Keeping the database and network in the GUI would simplify installation, but restarting the GUI would interrupt peer votes. Starting a daemon as a child of each agent would tie its lifetime to the agent and require competing processes to agree on who owns the database.

## Consequences

The CLI can run without GPUI. Each installer must register the daemon with the OS and keep the CLI and desktop executables together. If the daemon is unavailable, the client asks the OS to start it once. A claim fails with exit code 3 if the connection still fails. With `PEGLANE_HOME` set, callers start the daemon themselves.

Revisit this decision if the supported platforms no longer allow per-user login services or if agent sessions and peer sync only need to run while the board is open.

[Daemon](../../crates/cli/src/daemon.rs) · [Local IPC](../../crates/cli/src/ipc.rs) · [Packaging](../../packaging/README.md)
