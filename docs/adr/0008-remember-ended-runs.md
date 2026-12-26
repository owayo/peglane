# 0008. Remember ended runs on the computer that observed them

**Accepted · 2026-12-26**

## Context

[The daemon](0001-per-user-daemon.md) restores live sessions from claims after a restart. A host process can outlive the conversation that claimed a card. Checking the process alone can make a session that sent `SessionEnd` appear active again and block another conversation from resuming the work.

## Decision

Record the node ID and run ID together in a local SQLite table when a run ends. On startup, skip that run when restoring sessions. Keep the claim and its generation intact. A resumed conversation can have a new run ID, so an end reported for the old ID must leave that run alone.

## Alternatives

Releasing the claim would let a different computer take it without an explicit release. Marking only the current cards would miss claims that become visible later through event replay or cancellation of a launch. Recording the conversation ID alone would also suppress later runs of that conversation.

## Consequences

Peers receive the usual presence updates. The end markers stay local and require one row per ended run. Repeated notifications reuse the same row. Existing databases start with an empty table, so they cannot recover notifications received before the upgrade.

Keep these rows while replay can bring back an old claim. Revisit retention if the event log gains a cutoff that rules out older runs, or if the table grows large enough to warrant compaction.

[Session restoration](../../crates/cli/src/sessions.rs) · [Storage](../../crates/core/src/store.rs)
