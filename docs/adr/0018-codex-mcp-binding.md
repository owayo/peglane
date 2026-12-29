# 0018. Bind a Codex MCP process to a local run

**Accepted · 2026-12-27**

[ADR 0030](0030-concurrent-mcp-reads.md) describes how calls share this binding after registration.

## Context

Codex can host multiple conversations in one process. Each MCP tool call opens a new IPC connection. The parent process, working directory and branch do not identify a conversation. Choosing the first matching run can change the caller when another conversation starts or ends.

## Decision

Use an explicit conversation ID supplied by the host when available. Otherwise the daemon remembers the run associated with the MCP process ID and start time. The first bridge can adopt a sole unnamed run created by a CLI status check only if it was never used for another operation. Restored runs do not qualify. A hook can supply the final conversation ID without changing the run. Once a bridge serves more than one run, it needs an explicit ID. Ending a run does not let its bridge silently move to another one.

## Alternatives and consequences

Looking up a single remaining conversation would let a newly connected bridge act for an unrelated run. Persisting the mapping would extend process identity beyond its useful lifetime. Keep the mapping local to the daemon and discard it when the process exits. An ambiguous call fails before a card is changed, including after a restart if the host supplies no identifying information.

Reconsider this approach when the host provides a stable, verified conversation identifier on every call.
