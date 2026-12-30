# 0002. Allow claims when peers are offline

**Accepted · 2026-12-26** · Extended by [0034](0034-forget-offline-peers.md)

## Context

Two computers can use the same GitHub account. An issue's assignee cannot distinguish their agent sessions. A sleeping computer may also hold unpushed changes, so losing contact gives no evidence that the work is available.

## Decision

Keep existing claims until an explicit release, transfer or completion. For a new claim, ask known peers to vote under a shared two-second deadline. A refusal blocks the claim. The result lists peers that did not answer in `unconfirmed`.

Order simultaneous proposals by hybrid logical clock and node ID. Store the proposal timestamp with the claim so that a delayed commit keeps its original priority. On reconnect, replay the events, flag conflicting claims and keep the earlier owner. Updates and releases carry the observed generation and owner stamp. This distinguishes competing claims even if both sides independently assigned the same generation.

## Alternatives

Requiring all peers to reply would block new work whenever a laptop sleeps. A central coordinator could enforce exclusivity during a network split, but every claim would depend on reaching that service. Expiring an existing claim on a timer risks assigning the same work twice while the first agent is paused.

## Consequences

During a network split, both computers can receive a grant. Agents should check `unconfirmed`, verify ownership before publishing and stop when a duplicate appears. Verification can only report what the local daemon has learned so far.

Revisit this decision if duplicate work during a partition becomes unacceptable and the user can provide an always-reachable coordinator.

[Voting](../../crates/core/src/claims.rs) · [Replay tests](../../crates/core/tests/replay.rs) · [Two-daemon tests](../../crates/cli/tests/coordination.rs)
