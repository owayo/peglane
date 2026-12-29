# 0027. Query the Windows caller and its ancestors directly

**Accepted · 2026-12-29**

## Context

[ADR 0018](0018-codex-mcp-binding.md) binds a bridge to a run. On Windows even a single-PID sysinfo refresh enumerates the process table. CLI and hook requests repeat this work for each ancestor. Caching a caller or desktop permission could grant a reused PID access to a different conversation.

## Decision

On Windows, open a short-lived process handle for each requested PID. Check the executable, creation time and exit state on each request. Follow current parent links from the OS peer, checking the reported PID and parent chronology. Only Node and Bun require a script argument. Discard the command line after identifying the provider. Keep Windows creation ticks for identity checks alongside Unix seconds for compatibility.

Use the SDK process information layout and check its size. If a query fails, batch the affected PIDs through sysinfo. Keep ancestor hints for this fallback and for macOS. The hints never identify the caller on their own.

## Alternatives and consequences

Holding ancestor handles across requests would require tracking process exits and bounding handle usage. Direct queries keep the common path proportional to the chain length. Unsupported process information classes and restricted processes can still require enumeration. Older records have only second precision. Revisit the fallback if Windows changes these queries or if sysinfo provides comparable per-PID lookups.
