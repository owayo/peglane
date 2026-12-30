# 0014. Stream oversized local replies on one connection

**Accepted · 2026-12-27** · Extended by [0037](0037-desktop-summaries.md)

[ADR 0028](0028-agent-board-pages.md) changes the agent list representation. The local framing rules still apply.

## Context

A board or a single card with a long history can exceed the 32 MiB local JSON frame limit. Approval and visibility decisions must remain consistent across the response. Retrying a request can repeat a side effect.

## Decision

A client can advertise `accept_chunks` on a local request. The daemon dispatches it once. Replies that fit still use a newline-terminated JSON frame. For larger replies the daemon sends a JSON header with the request ID and the exact byte count in `chunks_v1`, followed by the bytes of that same JSON-RPC reply in chunks of up to 1 MiB. Each chunk starts with a pair of big-endian 32-bit integers giving the offset and length. A zero-length record at the declared total ends the transfer.

The receiver validates both IDs, all record boundaries, the total and the terminator before returning a result. The total is capped at 256 MiB. An incomplete transfer fails the call. A client that did not opt in receives a normal JSON-RPC error for oversized replies. The existing request limit, peer checks and MCP response formats are unchanged.

## Alternatives and consequences

Raising the frame limit would require buffering a larger contiguous message. Paging a live query could skip or duplicate updates and would not address an oversized single card. The daemon retains one result and serializes it twice only on overflow. The client still needs memory for the parsed result. Consider a separate list projection if initial display time or memory becomes a constraint below the limit.
