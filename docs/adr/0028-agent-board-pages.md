# 0028. Return visible board summaries in ID order

**Accepted · 2026-12-29** · Extended by [0036](0036-board-indexes.md)

## Context

[ADR 0014](0014-stream-local-replies.md) lets large messages cross local IPC. Agent context limits become a problem much sooner. History and recent completions dominate list replies, and the MCP bridge previously included the same JSON twice.

## Decision

Apply approval, pending attachment, feed, retention and caller filters before counting or paging. Count visible matches by column before applying the cursor. Omit completed cards from the default page. Select them explicitly with the done column. Project the remaining rows onto fields needed to choose work, including holder, generation, conflicts and visible history and attachment counts. Fetch individual details with task_get.

Use 50 rows by default, up to 100. Pass the last returned ID as the exclusive cursor with the same filters. MCP returns this tool's JSON once in its text content. CLI uses the same representation. Desktop snapshots and inbox replies keep their existing fields.

## Alternatives and consequences

A full-list option would let a routine request exhaust the context again. A structured-only reply would hide the list from clients that read text. Consumers of structuredContent must parse the list text. Each page reads the live board. Unlike offsets, an ID cursor tolerates deletion of earlier rows, but earlier inserts require a fresh listing. A listing never grants ownership. Revisit snapshot tokens if consumers need an atomic export across pages, or byte limits if individual summaries grow substantially.
