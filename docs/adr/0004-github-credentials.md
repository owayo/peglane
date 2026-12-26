# 0004. Connect a GitHub account per Peglane home

**Accepted · 2026-12-26**

## Context

[0003](0003-authored-issues.md) used the active GitHub CLI account to find issues. Switching accounts in a terminal could change the board's next refresh. A user with only the desktop app had no way to see or select the account. The daemon also checks GitHub for watched repositories, claims and completion. All of these operations need the same read access.

## Decision

The desktop app offers GitHub CLI and personal access tokens in GitHub settings. In CLI mode, the daemon calls `gh api graphql` for GitHub.com. In token mode it sends HTTPS requests directly and recommends a fine-grained token with read access to Issues and Pull requests on selected repositories. Both paths use the same read queries and pagination checks. The daemon verifies the viewer login before saving a connection and checks it on each page. The rules for manual and automatic imports in [0003](0003-authored-issues.md) still apply.

Use Windows Credential Manager or macOS Keychain with one entry per Peglane home. The entry holds the method and verified login, plus a token only in PAT mode. A successful method switch replaces the entire entry. Only the desktop can request connection changes. Return the method, login and credential store status to the desktop. Keep tokens out of settings, command arguments, snapshots and peer traffic.

## Alternatives

Using the CLI as an automatic fallback could silently select another account after a disconnect. A browser flow would require an application registration. Storing the token in the settings file would expose it to anyone who copies that file.

## Consequences

Users upgrading from implicit CLI authentication must choose a method on each computer that reads GitHub. Changing the active CLI account requires reconnecting in Peglane. Repository access can still fail on a later query. Disconnecting deletes Peglane's entry and leaves the CLI login intact. Users can revoke tokens on GitHub. Imported cards remain in group history.

Revisit the decision if Peglane gains a registered GitHub App, needs managed token rotation or supports GitHub Enterprise Server.

[Credential handling](../../crates/cli/src/github/account.rs) · [Read queries](../../crates/cli/src/github.rs)
