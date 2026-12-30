# 0038. Use mimalloc in the Windows executables

**Accepted · 2026-12-30**

## Context

Large boards allocate many small JSON values. Replacing a snapshot releases the previous values on the UI thread. The daemon, CLI and desktop share this workload.

## Decision

Select mimalloc in the two Windows binary entry points. The CLI executable also hosts the daemon. Keep the platform allocator for macOS until there is comparable evidence for that platform.

## Alternatives and consequences

Reducing the snapshot size removes most history data from the desktop, but other requests and replay still handle complete cards. A different allocator adds a native dependency and can change when memory returns to the operating system. Compare the same input across builds and monitor private memory over sustained use. Revisit the choice if memory grows over time, packaging becomes unreliable or measurements no longer show a benefit.
