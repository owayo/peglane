# 0003. Keep authored issue refresh separate from repository sync

**Accepted · 2026-12-26** · [0004](0004-github-credentials.md) supersedes the account source. [0009](0009-assigned-issues.md) supersedes the assignment filter.

## Context

A developer may open one issue in a repository without wanting every issue from that repository on the board. The active GitHub account can differ between computers. An issue can disappear from a user's list because someone took the work or the account lost access.

## Decision

On **Refresh issues**, fetch all pages of open issues for the active `gh` account. Check for assignments, linked branches, open PRs and Peglane claims before adding cards to **To do**. Commit the changes together after validating the response. Record the selected account per computer and reuse the existing card ID when repository sync also knows the issue.

Hide an unstarted card imported by this refresh if it falls out of the results. Preserve its history and leave watched repositories and work in progress alone.

## Alternatives

Adding every matching repository to the watch list would bring in other authors' issues on each automatic sync. Marking missing issues as done would make a change in permissions look like completed work.

## Consequences

Refreshing again can reveal a hidden card with its original ID. A failed or incomplete fetch preserves the last successful result. The account selection controls which cards appear on a computer. All computers in the group can still receive the underlying events.

Revisit this choice if users need automatic updates for authored issues or separate access controls for different GitHub accounts.

[GitHub queries](../../crates/cli/src/github.rs) · [Refresh logic](../../crates/cli/src/daemon/sync.rs) · [Regression tests](../../crates/cli/src/daemon/tests.rs)
