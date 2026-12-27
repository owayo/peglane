# 0020. Wait for network events and local updates

Accepted

## Context

The listener used to wake every 30 ms even with no peers. It serves incoming
votes as well as discovery and background replication. Sleeping longer would
delay requests, manual refresh, sync completion and shutdown.

## Decision

Wait on the TCP listener, the active discovery socket and a connected loopback
datagram socket with poll on macOS and WSAPoll on Windows. Local updates and
worker completions signal the loopback socket. Flags and the completion queue
hold the actual state, so several notifications can share one wake-up. Stop at
the next periodic deadline or after 500 ms in case a signal was lost.

When paused, stop watching discovery but keep accepting and dropping incoming
connections. A vote sent during a pause must not sit in the backlog until
sync resumes. Leave worker limits, retry policy and voting deadlines intact.

## Alternatives and consequences

A channel alone cannot wake on inbound traffic. A separate listener thread per
socket would add coordination during pause and shutdown. A short native poll
call keeps ownership in the listener, at the cost of platform-specific flags
and descriptor layouts. If the loopback socket or poll fails, fall back to
the previous short wait. Keep the desktop menu timer independent of these waits.

## Reconsideration

Revisit the native interface if a shared event loop becomes available, or if
measurements on either supported platform show missed deadlines or frequent
fallbacks.
