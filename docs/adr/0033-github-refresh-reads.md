# 0033. Read GitHub refresh candidates outside the state lock

**Accepted · 2026-12-30** · Extends [0026](0026-missing-closure-times.md) and [0029](0029-pinned-board-reads.md).

## Context

Completed issues can reopen while GitHub requests are in flight. A refresh needs the previous card values for comparison. Decoding them under the daemon lock delays ownership checks, and retrying missing closure times can repeatedly read the same deferred candidates.

## Decision

Pin a read transaction while holding the state lock and release the lock before decoding refresh candidates. Drop the reader before contacting GitHub. Compare the response with the current card under the lock before writing.

After a background search finds no eligible closure times, remember the card revision, retention cutoff and earliest retry deadline. Skip further searches until the revision changes, a retry is due or the cutoff moves backwards. Disconnecting clears this state. Manual refresh always checks all eligible issues.

## Alternatives and consequences

Discarding completed cards would lose the comparison needed to reopen issues. Delaying every lookup until the first retry would also delay newly completed issues. A separate reader adds connection setup and can briefly delay WAL checkpoints. Revisit this choice if setup dominates small refreshes or long reads cause the WAL to grow.
