# 0010. Reuse the desktop’s copy of unchanged cards

**Accepted · 2026-12-27** · Extended by [0037](0037-desktop-summaries.md)

The event cursor check was replaced by [ADR 0013](0013-board-revisions.md).

## Context

The desktop polls every two seconds, including while it is in the tray. Most polls return the same cards. Reading all of them from SQLite, encoding the response and parsing it again made an idle board more expensive as it grew. A card's visible state can also change when a peer goes offline or a completed card reaches its retention limit.

## Decision

The daemon assigns an opaque version to the unfiltered desktop card list. It keeps one version with the event cursors, local node ID, visible sessions, online peer IDs and the time range for which the list is valid. A change to any of these inputs, including a clock adjustment outside the range, requires a full read. Restarting the daemon discards the version.

The desktop sends its last version with the next snapshot request. On a match the daemon omits the cards and continues to send settings, status, peers and sessions. The desktop keeps the previous array only when the response confirms the version it requested. An empty array clears the board. A poll error clears the requested version so the next poll fetches all cards.

Filtered requests and agent calls continue to read their own lists. Clients that omit a version receive full responses. A desktop connected to an older daemon can still consume full responses without a version.

## Alternatives and consequences

Hashing a complete response would still require a full read and serialization. A stream of individual card changes would require ordering, recovery and deletion rules in every client. A single version keeps that work in the daemon, at the cost of sending the full list after any relevant change.

Add any new inputs that affect card visibility or presence to the version check. Revisit incremental updates if large boards change often enough that most polls still need a full read.
