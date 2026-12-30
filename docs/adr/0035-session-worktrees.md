# 0035. Prefer the worktree reported by the hook

**Accepted · 2026-12-30**

## Context

A bridge can outlive a change of directory. Its startup folder is useful before a hook runs. Reapplying it after every hook makes the displayed branch alternate and makes the next MCP request wait for Git.

## Decision

Remember which live runs have received a nonempty directory from a hook. For those runs, accept subsequent directory changes from hooks alone. Keep the reservation checks and background Stop reads from [ADR 0031](0031-stop-worktree-refresh.md). Discard this preference when the run ends.

Use the calling directory for Git bundle operations and for claims, including the same-directory check on resume. These operations need the location of the request even when the board shows another branch.

## Alternatives and consequences

Ignoring all bridge directories loses branch information in sessions without hooks. Taking the latest report lets stale bridge information win. A missed hook now leaves the previous branch visible until the next hook. Revisit this choice if bridges start reporting the current conversation directory.
