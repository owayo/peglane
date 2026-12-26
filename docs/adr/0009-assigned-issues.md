# 0009. Show assigned issues without a Peglane claim

**Accepted · 2026-12-26** · Supersedes the assignment filter in [0003](0003-authored-issues.md).

## Context

A GitHub assignee can own the follow-up on an issue before any agent has started work. Filtering out every assigned issue hid some of the author's open issues even when there was no agent, branch or pull request working on them.

## Decision

When refreshing issues created by the connected account, keep the GitHub assignees on the card and allow assigned issues into **To do**. Continue to exclude linked branches and open linked pull requests. Check the latest Peglane claim and card state after the GitHub request, including claims from other computers. An interrupted session still holds its claim.

## Alternatives and consequences

Showing only issues assigned to the author would still hide delegated work that has yet to start. Importing all open issues would mix active branches and pending reviews into the queue. Keeping the other filters means the count can still differ from GitHub's open issue count.

Visibility alone grants no permission to start work. Claim checks and GitHub assignments stay unchanged. Revisit this rule if GitHub offers a reliable signal that an agent has started work outside Peglane.
