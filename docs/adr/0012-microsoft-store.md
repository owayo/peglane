# 0012. Package the desktop and CLI together for Microsoft Store

**Accepted · 2026-12-27 · Partly superseded by [0014](0014-release-packages.md)**

[0014](0014-release-packages.md) changes the default for submitting updates. The packaging and credential boundaries still apply.

## Context

The [per-user daemon](0001-per-user-daemon.md) authenticates the desktop by its path next to the CLI. A Store update changes the installation directory. The MSIX cannot rely on the EXE installer's scheduled task or a versioned path in agent settings. Microsoft requires the first submission through Partner Center.

## Decision

Ship both binaries at the MSIX root. Register the console alias and a login task that starts the existing tray mode. On the first failed connection a packaged client starts the adjacent CLI as a hidden daemon. The existing lock handles concurrent starts. Keep explicit homes and the standalone installer on their current paths.

Use the release commit for both packaging and submission. Keep the unsigned MSIX separate from the four GitHub downloads. Make submission opt-in after publication and isolate the credentials in the main-only environment. Update an existing free x64 listing through the submission API. Preserve the operator's other settings and stop if another submission is pending.

## Alternatives and consequences

A separate installer would require a second installation and could put the CLI and GUI in different directories. Shipping just the GUI would leave MCP and hooks without a command. Users switching editions must remove the other installation to avoid competing daemons and aliases. Revisit this design if more architectures, paid packages or simultaneous installations become necessary.
