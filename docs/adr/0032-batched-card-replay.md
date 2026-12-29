# 0032. Check replay order separately for each card in a batch

**Accepted · 2026-12-30**

## Context

A repository refresh writes a sync timestamp alongside any changed issues. A replication packet can also expose events buffered behind a missing sequence number. Replaying the entire history of every card keeps the writer busy even when each change simply extends the saved state.

## Decision

Retain the ordering and conflict rules in [ADR 0002](0002-offline-claims.md). Track newly visible events per card as the replication cursors advance. A single event can extend a valid saved row when it is the last event in clock order. Read the base row so that a conflict derived from a linked PR cannot become permanent.

For plain repository timestamps, also accept a consecutive sequence from one node up to the packet limit. Match the sequence against the end of the clock index in reverse, then apply it in forward order. Rebuild from visible history if any check fails. The transaction still advances all affected cards together.

## Alternatives and consequences

Splitting the batch into independent writes could expose a partial refresh. Storing a separate checkpoint per card would require migration and invalidation rules. Checking the index adds a small lookup cost and keeps the existing event log and database format. Revisit checkpoints if full replay of interleaved histories dominates synchronization, or if reducers start reading other cards.
