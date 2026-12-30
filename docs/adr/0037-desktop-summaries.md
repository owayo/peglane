# 0037. Send compact cards and validate visible holder presence

**Accepted · 2026-12-30**

## Context

The desktop needs a fresh session list for the tray and agent view on every poll. Only some sessions affect the board. History and body text dominate the reply even though the board only shows a history count.

## Decision

Narrow the presence check from [ADR 0010](0010-version-desktop-snapshots.md) to the display fields of each distinct holder. Use the same local and peer lookup order when checking a version and decorating a card. Track offline peers separately from online peers with no matching session. Retain the revision and expiry checks from [ADR 0013](0013-board-revisions.md).

Allow the desktop to request compact cards. In that format SQLite returns the thread count and omits the body and thread. Include the format in version validation. Keep the framing from [ADR 0014](0014-stream-local-replies.md). A client that omits the flag still receives full cards.

Fetch the selected card separately. Refresh the detail on a new board version, even if late events left the update timestamp unchanged. Discard superseded replies. Only use detail text for the same card and approval hash. The summary supplies live presence and actions.

## Alternatives and consequences

Sending incremental events would require ordering and recovery in the desktop. Fetching details separately adds a round trip and can refresh one open card when a different card changes. Revisit per-card versions if repeated detail reads become expensive.
