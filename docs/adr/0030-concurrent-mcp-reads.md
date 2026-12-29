# 0030. Run MCP reads concurrently after registration

**Accepted · 2026-12-29**

## Context

A single stdio connection carries unrelated requests. A slow attachment fetch or GitHub lookup can hold up tool discovery, pings and ownership checks. Calls share the session binding described in [ADR 0018](0018-codex-mcp-binding.md).

## Decision

Flush the initialization reply and register once. Continue serving local requests while registration runs. Once registration finishes, use four readers for independent observations and one FIFO worker for changes. Each queue holds up to eight waiting calls. Mark observations with the read-only hint. Serialize stdout one complete line at a time and correlate replies by ID.

Reject overflow before IPC. Cancel queued calls before dispatch. For a running read, discard the eventual reply. A running write still returns its outcome because IPC cannot roll it back.

## Alternatives and consequences

A thread per request would leave the bridge with unbounded work. One queue would keep discovery and observations behind long writes. Dependent reads must wait for the preceding write's reply. Cancellation cannot interrupt work already running in the daemon. Revisit queue sizes if normal clients frequently receive overload errors.
