# 0007. Stop only the copy being upgraded

**Accepted · 2026-12-26**

[0024](0024-windows-logon-launcher.md) extends the same checks to the Windows logon launcher.

## Context

An open tray app or MCP server can keep Windows executables locked. On macOS an old process can keep running after its bundle is replaced. A user can also run a portable copy or a development build alongside an installed copy.

## Decision

Validate the destination and login service first. Stop that service, then stop the installing user's desktop and CLI processes whose executable paths match the two files being replaced. Recheck for restarted clients for a bounded time. Abort if the files remain busy. Leave other installations, AI clients and their process trees alone. Keep the existing removal checks.

Windows setup and `make install` share the installer script. The macOS PKG and local installer share a small native helper that checks executable paths via libproc. The PKG helper drops root privileges before enumerating processes. The local installer stages and verifies its replacement before stopping the current copy.

## Alternatives and consequences

Requiring a manual exit leaves hidden tray and MCP processes easy to miss. Killing by name can stop a different installation. Automatic shutdown can discard unsaved input and disconnect MCP. Warn users to save work before upgrading and reconnect afterwards. Revisit this decision if the app gains a coordinated shutdown protocol that can save drafts and pause client reconnections.
