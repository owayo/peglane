# Architecture decisions

| Number | Decision | Status |
| --- | --- | --- |
| 0001 | [Keep the board in a per-user daemon](0001-per-user-daemon.md) | Accepted |
| 0002 | [Allow claims when peers are offline](0002-offline-claims.md) | Accepted, extended by [0034](0034-forget-offline-peers.md) |
| 0003 | [Keep authored issue refresh separate from repository sync](0003-authored-issues.md) | Accepted, account source superseded by [0004](0004-github-credentials.md), assignment filter by [0009](0009-assigned-issues.md) |
| 0004 | [Connect a GitHub account per Peglane home](0004-github-credentials.md) | Accepted |
| 0005 | [Detect local agents independently of their configuration folders](0005-local-agent-folders.md) | Accepted, single-folder selection superseded by [0006](0006-multiple-agent-folders.md) |
| 0006 | [Select several configuration folders per agent](0006-multiple-agent-folders.md) | Accepted |
| 0007 | [Stop only the copy being upgraded](0007-stop-running-installation.md) | Accepted, extended to the Windows launcher by [0024](0024-windows-logon-launcher.md) |
| 0008 | [Remember ended runs on the computer that observed them](0008-remember-ended-runs.md) | Accepted |
| 0009 | [Show assigned issues without a Peglane claim](0009-assigned-issues.md) | Accepted |
| 0010 | [Reuse the desktop’s copy of unchanged cards](0010-version-desktop-snapshots.md) | Accepted, cursor check superseded by [0013](0013-board-revisions.md), extended by [0037](0037-desktop-summaries.md) |
| 0011 | [Wait for Windows pipe operations to complete](0011-wait-for-windows-pipe-io.md) | Accepted |
| 0012 | [Package the desktop and CLI together for Microsoft Store](0012-microsoft-store.md) | Accepted |
| 0013 | [Track changes to board data separately from replication](0013-board-revisions.md) | Accepted, extended by [0029](0029-pinned-board-reads.md), extended by [0037](0037-desktop-summaries.md) |
| 0014 | [Stream oversized local replies on one connection](0014-stream-local-replies.md) | Accepted, extended by [0028](0028-agent-board-pages.md), extended by [0037](0037-desktop-summaries.md) |
| 0015 | [Resolve the display language on each desktop](0015-desktop-language.md) | Accepted |
| 0016 | [Use GitHub closure times for the board summary](0016-issue-closure-times.md) | Accepted, extended by [0026](0026-missing-closure-times.md) |
| 0017 | [Let PR holders negotiate a voluntary release](0017-pr-coordination.md) | Accepted |
| 0018 | [Bind a Codex MCP process to a local run](0018-codex-mcp-binding.md) | Accepted, extended by [0030](0030-concurrent-mcp-reads.md) |
| 0019 | [Render board cards by visible row](0019-board-rows.md) | Accepted, shared rows superseded by [0021](0021-board-columns.md) |
| 0020 | [Wait for network events and local updates](0020-wait-for-network-events.md) | Accepted |
| 0021 | [Stack cards independently in each board column](0021-board-columns.md) | Accepted |
| 0022 | [Install the Apple silicon PKG with Homebrew Cask](0022-homebrew-cask.md) | Accepted |
| 0023 | [Wait for the installed Windows daemon before finishing setup](0023-windows-daemon-startup.md) | Accepted |
| 0024 | [Start the Windows daemon without a console at sign-in](0024-windows-logon-launcher.md) | Accepted |
| 0025 | [Let Windows manage the sign-in preference for each edition](0025-windows-startup-setting.md) | Accepted |
| 0026 | [Recover missing GitHub closure times on completed issues](0026-missing-closure-times.md) | Accepted, extended by [0033](0033-github-refresh-reads.md) |
| 0027 | [Query the Windows caller and its ancestors directly](0027-windows-process-lookups.md) | Accepted |
| 0028 | [Return visible board summaries in ID order](0028-agent-board-pages.md) | Accepted, extended by [0036](0036-board-indexes.md) |
| 0029 | [Pin a board read before releasing live state](0029-pinned-board-reads.md) | Accepted, extended by [0033](0033-github-refresh-reads.md), extended by [0036](0036-board-indexes.md) |
| 0030 | [Run MCP reads concurrently after registration](0030-concurrent-mcp-reads.md) | Accepted |
| 0031 | [Refresh the worktree asynchronously on Stop](0031-stop-worktree-refresh.md) | Accepted, extended by [0035](0035-session-worktrees.md) |
| 0032 | [Check replay order separately for each card in a batch](0032-batched-card-replay.md) | Accepted |
| 0033 | [Read GitHub refresh candidates outside the state lock](0033-github-refresh-reads.md) | Accepted |
| 0034 | [Remove retired computers from local votes](0034-forget-offline-peers.md) | Accepted |
| 0035 | [Prefer the worktree reported by the hook](0035-session-worktrees.md) | Accepted |
| 0036 | [Count visible board pages from a pinned snapshot](0036-board-indexes.md) | Accepted |
| 0037 | [Send compact cards and validate visible holder presence](0037-desktop-summaries.md) | Accepted |
| 0038 | [Use mimalloc in the Windows executables](0038-windows-allocator.md) | Accepted |
| 0039 | [Verify the macOS packages on the build runner](0039-macos-package-checks.md) | Accepted |

[Development guide](../development.md)
