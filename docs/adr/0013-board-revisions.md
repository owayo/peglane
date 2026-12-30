# 0013. Track changes to board data separately from replication

**Accepted · 2026-12-27** · Extended by [0037](0037-desktop-summaries.md)

[ADR 0029](0029-pinned-board-reads.md) describes how readers pin the revision while capturing live presence.

## Context

[ADR 0010](0010-version-desktop-snapshots.md) uses the event cursors to tell whether the desktop can reuse its cards. A successful repository refresh advances a cursor even when the only change is the last sync time. Polling then reloads every card. Attachment prefetch also repeats this work after changes to unrelated cards.

## Decision

Keep the per-node cursors for replication. After a transaction commits, update process-local revisions for the desktop and attachment prefetch. Inspect all cards made visible by filling a sequence gap, including events received in earlier packets. Skip desktop invalidation only for ordinary repository sync records that cannot affect the board. An account selector can change which authored issues are visible, so it still invalidates the desktop.

For prefetch, check both the previous and new presence of attachments. On a relevant write or a change of computer identity, read all rows with attachments through a partial index. Rebuild the set of eligible objects before retrying downloads. Two cards can refer to the same object.

The daemon recreates both caches on startup. The desktop version, presence checks and retention rules from ADR 0010 still apply.

## Alternatives and consequences

Comparing serialized boards requires reading them first. Filtering just the newest packet misses cards released by a gap fill. Tracking references incrementally would require handling shared objects and destination changes for each card. The index adds a small write cost and allows a complete eligibility check over a smaller set. Revisit incremental tracking if most cards contain attachments or if multiple writers begin sharing a database.
