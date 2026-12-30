# 0031. Refresh the worktree asynchronously on Stop

**Accepted · 2026-12-29** · Extended by [0035](0035-session-worktrees.md)

## Context

The Stop hook updates presence and refreshes the branch and remote. Invoking Git can take much longer than updating the session. The agent needs to move on as soon as the session change is recorded.

## Decision

Keep the state transition and notification on the hook path. Run Git in the background with at most two workers and keep only the newest queued request for each run. Apply a result only if its run and worktree reservation still match. Notify peers again only when session data changes. Other lookups keep their existing order.

## Alternatives and consequences

Reading Git files directly would duplicate worktree, reference and configuration handling. An unbounded thread per hook could exhaust resources. Branch information can lag behind presence, especially if both workers are busy. A failed refresh cannot undo a Stop or restore an ended run. Revisit time limits if stuck Git commands routinely delay subsequent refreshes.
