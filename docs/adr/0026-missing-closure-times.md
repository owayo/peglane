# 0026. Recover missing GitHub closure times on completed issues

**Accepted · 2026-12-29** · Extends [0016](0016-issue-closure-times.md).

[ADR 0033](0033-github-refresh-reads.md) covers repeated searches while retries are deferred.

## Context

A completion report can confirm that an issue closed without supplying GitHub’s `closedAt`. Once the card reached **Done**, both refresh paths skipped it. Every computer received the completion, but the board summary could remain hours behind.

## Decision

A connected daemon checks completed issues with no closure time within the board’s 30-day retention window. This includes cards from peers and unwatched repositories. Each background pass looks up one batch from one repository, starting with the most recently updated card. Unresolved numbers wait at least 30 minutes before an automatic retry. **Refresh issues** checks all outstanding batches on demand.

Only a matching closed GitHub issue with a valid timestamp can supply the time. Replicate a patch containing just `closed_at`, the observed generation and the original card update time. Existing clients can read the patch. On replay, apply it only to the same completed card while the time is still missing. Preserve the original update time so that retention and reopening still work.

## Alternatives

Requiring a timestamp on every release would block clients that can verify closure without a time. A synchronous lookup on release would delay the agent and miss older cards. Using the release time would give incorrect counts around midnight.

## Consequences

The summary can lag completion until a connected computer retrieves the time. Filling it in leaves the number of newly completed cards unchanged. Computers can make redundant requests before they receive each other’s patches. Revisit the polling schedule if large boards or groups approach GitHub’s request limits.
