# 0011. Wait for Windows pipe operations to complete

**Accepted · 2026-12-27**

## Context

The desktop, CLI and agent hooks share a local request and response protocol. A server can spend seconds waiting for a peer or an external process. Repeated reads of an empty Windows pipe during that time wake the waiting client and consume CPU. Retrying a request after a partial response could repeat a card action.

## Decision

Use overlapped I/O on both ends of the Windows named pipe. Each stream owns one event and issues one operation at a time. A pending operation waits for its event. An idle listener can wait indefinitely for a connection. Transfers keep the existing client and server timeouts and make progress in bounded writes.

On a timeout or wait failure, request cancellation and retrieve the final result before releasing the buffer or reusing the event. If completion won the race, count the transferred bytes. Keep the account, local connection and process identity checks and the existing framing. Never replay a sent request on a transport error.

## Alternatives and consequences

Longer polling intervals reduce wakeups but add delay to short calls. Blocking reads alone make it hard to enforce a deadline. A completion port could serve many simultaneous operations but would require a different dispatch model.

The event adds one handle per stream. Cancellation can take time to complete, so the timeout starts cancellation and does not guarantee immediate return. Revisit completion ports if the number of concurrent workers becomes a limit.
