# 0017. Let PR holders negotiate a voluntary release

**Accepted · 2026-12-27**

## Context

[Offline claims](0002-offline-claims.md) let two sessions start different Issues that later turn out to share a PR. Both must pause publication. A session that only investigated can often step aside once it learns that the published head covers its Issue.

## Decision

Let agents opt in for a particular PR by exchanging structured reports through the existing replicated log. Keep questions and replies separate from those reports. Each participant writes to its first linked card in stable ID order. The daemon derives the sender from the IPC caller. Only the participants can query the discussion through the agent API. Like other board events, the log is replicated to every member of the trusted group.

Identify a discussion by PR and the full set of observed claims, including session, run, generation and owner stamp. Bind each round to the current GitHub head and complete set of closing Issues. Read GitHub outside the board lock and check ownership again after the read. Each sender's next token depends on its last entry, so simultaneous proposals are independent and retrying the same operation does not append it twice.

Require two live participants, one published implementation covering all Issues and one explicit offer to stop without separate work. Only the stopped agent may confirm the exact pair of reports. Its daemon releases only its own affected cards in one transaction. Retain the former claims with the agreement so both sides can recover the result after sync or restart. The continuing agent checks every remaining card and generation before publishing.

## Alternatives

Choosing by progress text would let arbitrary content trigger an operation. A timeout cannot establish that a disconnected agent has stopped. An approved handoff changes ownership and may transfer files, neither of which is needed here.

## Consequences

The agents must accurately report local work and check the implementation against the returned head. Peglane neither reads their diffs nor writes to their repositories. The GitHub read and local release cannot be atomic across services. An agent must check again before publishing. Chat remains available when GitHub cannot confirm the PR. Incomplete or cross-repository links, more than two holders and conflicting reports require further coordination.

Reconsider this design if groups need confidential point-to-point conversations, automated multi-party agreements or an authoritative publication lock across partitions.
