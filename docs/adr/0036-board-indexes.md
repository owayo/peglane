# 0036. Count visible board pages from a pinned snapshot

**Accepted · 2026-12-30**

## Context

[ADR 0028](0028-agent-board-pages.md) limits the size of a page. Counting visible matches still required decoding histories from every page and every expired completion. Replication and reopening need those records.

## Decision

Keep the single read transaction from [ADR 0029](0029-pinned-board-reads.md). Index unfinished IDs separately from completion times. Include the cutoff second and uncertain timestamps in the candidate set, then use the original time comparison. Recompute the cutoff on each read.

For an unfiltered page, count ordinary completions and active rows outside the requested page using index fields. Keep one extra active row to detect a following page. Read rows needing approval or account checks and include feed selectors. Apply the usual visibility rules before counting these rows or moving the cursor. Resolve PR conflicts against all holders, including those outside the page.

## Alternatives and consequences

Purging old rows complicates replay. Cached totals depend on the viewer, active account and current time. Indexes add write cost and take space, and exceptional cards still require individual checks. Revisit the query plan if these rows become common or the active board outgrows an index scan.
