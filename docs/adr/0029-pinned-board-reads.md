# 0029. Pin a board read before releasing live state

**Accepted · 2026-12-29** · Extended by [0036](0036-board-indexes.md)

[ADR 0033](0033-github-refresh-reads.md) applies this approach to GitHub refreshes.

## Context

Checking whether work is claimed must remain possible while another client reads many cards. Filtering and pagination reduce typical costs, but a desktop refresh or counting visible cards can still need the whole board. An answer must combine the same revision of claims, feed selectors and session presence.

## Decision

Under the daemon lock, open a read-only connection to the WAL database and start a transaction. Read the cards table once to pin the snapshot. A deferred transaction by itself does not select a revision. Capture local and peer presence in the same critical section. Release the lock before selecting candidates, parsing JSON, applying visibility rules or formatting holders. Close the transaction as soon as the candidate rows have been decoded.

Use indexes to restrict candidate IDs. Resolve linked PR conflicts against the whole snapshot, restore feed selectors and still check the original visibility and destination rules. A run observation can be reused only for the same actor and card revision.

Keep the desktop cache validation from [ADR 0013](0013-board-revisions.md). Skip opening the reader for a cache hit and avoid publishing a stale revision on completion. Serialize inbox acknowledgements per run outside the board lock. An ended run drops its own history. Bound each inbox lock wait to one second, as for ownership checks. A busy board returns an error, never permission to claim work.

## Alternatives and consequences

A shared in-memory cache of parsed cards would need invalidation on replay, approval and retention changes. Raising timeouts would delay ownership checks. A separate reader adds connection setup and temporary memory per request. Readers can delay WAL checkpointing, so neither the network nor response delivery holds the transaction. Revisit pooling if connection setup dominates or if writer latency increases.
