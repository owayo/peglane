# 0016. Use GitHub closure times for the board summary

**Accepted · 2026-12-27** · [0026](0026-missing-closure-times.md) extends this decision to recover missing times.

## Context

One repository poll can discover issues that closed hours apart. A comment on a completed card can then change its last update time. People viewing the same board on different computers may also be in different time zones.

## Decision

Record GitHub’s `closedAt` as optional `closed_at` metadata when repository sync or a verified release completes an issue. Clear the time when the issue reopens. Keep the [authored issue refresh](0003-authored-issues.md) separate. An issue missing from that list may have become inaccessible.

Each desktop groups completed issue cards by minute and counts all closures on its local calendar day. Use the full board snapshot so search and column visibility do not change the result. Recompute at midnight even if the daemon reuses the same card revision.

## Alternatives

Using the card update time would group unrelated closures at the time of a poll or a later edit. Querying GitHub for a separate activity feed would add requests and could include issues outside the shared board.

## Consequences

The summary works offline. Older cards and completion reports without a known closure time stay out of the summary. Reopening and closing an issue again replaces its previous closure in the count. The summary describes the current board and cannot provide a history of every close event.

Revisit this choice if users need a historical activity log or a backfill for older cards.
