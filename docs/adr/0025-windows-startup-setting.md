# 0025. Let Windows manage the sign-in preference for each edition

**Accepted · 2026-12-28**

## Context

The [EXE launcher](0024-windows-logon-launcher.md) runs the daemon through Task Scheduler. The CLI also runs that task to recover a stopped daemon. The [Store package](0012-microsoft-store.md) declares a startup task that opens the tray app. Windows can override its state.

## Decision

Show a switch on This PC for installed Windows copies. Read the state from Windows when opening settings and when the window regains focus. Apply changes immediately and show the resulting state. Keep this preference out of group data and the board settings file.

For an EXE installation, validate the per-user task and launcher path before changing the logon trigger. Preserve that trigger's state through upgrades. For the Store edition, use the package's existing `PeglaneStartup` task. Respect user and policy restrictions and link to Windows Startup settings when the user must re-enable it there.

## Alternatives and consequences

Disabling the entire scheduled task would break on-demand startup. A second flag in Peglane could disagree with Windows and would still require a process to run at sign-in. The switch needs two implementations, and a portable copy has no task to manage. Revisit this if the Windows editions share a startup mechanism.
