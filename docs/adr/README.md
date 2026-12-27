# Architecture decisions

| Number | Decision | Status |
| --- | --- | --- |
| 0001 | [Keep the board in a per-user daemon](0001-per-user-daemon.md) | Accepted |
| 0002 | [Allow claims when peers are offline](0002-offline-claims.md) | Accepted |
| 0003 | [Keep authored issue refresh separate from repository sync](0003-authored-issues.md) | Accepted, account source superseded by [0004](0004-github-credentials.md), assignment filter by [0009](0009-assigned-issues.md) |
| 0004 | [Connect a GitHub account per Peglane home](0004-github-credentials.md) | Accepted |
| 0005 | [Detect local agents independently of their configuration folders](0005-local-agent-folders.md) | Accepted, single-folder selection superseded by [0006](0006-multiple-agent-folders.md) |
| 0006 | [Select several configuration folders per agent](0006-multiple-agent-folders.md) | Accepted |
| 0007 | [Stop only the copy being upgraded](0007-stop-running-installation.md) | Accepted |
| 0008 | [Remember ended runs on the computer that observed them](0008-remember-ended-runs.md) | Accepted |
| 0009 | [Show assigned issues without a Peglane claim](0009-assigned-issues.md) | Accepted |
| 0010 | [Reuse the desktop’s copy of unchanged cards](0010-version-desktop-snapshots.md) | Accepted |
| 0011 | [Wait for Windows pipe operations to complete](0011-wait-for-windows-pipe-io.md) | Accepted |
| 0012 | [Package the desktop and CLI together for Microsoft Store](0012-microsoft-store.md) | Partly superseded by [0014](0014-release-packages.md) |
| 0014 | [Verify packages per platform and submit Store updates by default](0014-release-packages.md) | Accepted |

[Development guide](../development.md)
