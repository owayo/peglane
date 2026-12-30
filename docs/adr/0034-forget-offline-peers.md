# 0034. Remove retired computers from local votes

**Accepted · 2026-12-30**

## Context

[ADR 0002](0002-offline-claims.md) includes offline computers in votes because a sleeping computer may still hold work. The daemon also remembers computers discovered on the network. Deleting a manual address alone leaves a retired computer in every subsequent vote, even across restarts.

## Decision

Allow the user to remove an offline computer by its node ID from Settings or the local CLI. The daemon checks the last heartbeat while holding the peer registry lock and persists the change before reporting success. A failed save leaves the peer registered. A manually configured address participates in votes independently, so the user must remove that address from settings first.

Keep the change local to each computer. The next vote uses the updated registry. Existing votes, card owners and event history stay intact. A new connection with the same group key registers the computer again.

## Alternatives

A time limit would eventually remove computers on extended trips. A shared removal event would let one computer change every other computer's voting set. A permanent blocklist would need a separate process to admit returning computers.

## Consequences

Users repeat the operation on each remaining computer. Removing a computer does not revoke its group key or free its claims. Revisit this decision if the group needs membership revocation or centrally managed voting.
