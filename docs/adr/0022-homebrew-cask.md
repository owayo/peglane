# 0022. Install the Apple silicon PKG with Homebrew Cask

**Accepted · 2026-12-28**

## Context

The [per-user daemon](0001-per-user-daemon.md) expects the desktop and CLI to share a directory. The macOS PKG also creates a CLI symlink and registers a LaunchAgent for the logged-in user. Neither appears in the package payload.

## Decision

Publish an Apple silicon [Cask](https://github.com/owayo/homebrew-peglane) that pins the version and SHA-256 of a released PKG. Run the bundled `agent.sh uninstall` as the installing user. It checks ownership of the CLI link and LaunchAgent, removes the app and forgets the package receipt. Board data stays in place.

After GitHub publication, [Release](../../.github/workflows/release.yml) calls [Update Homebrew](../../.github/workflows/homebrew.yml) with the release tag. Verify the published PKG against its checksum before checking out the tap. Keep the deploy key scoped to that tap in a GitHub environment restricted to the main branch.

## Alternatives and consequences

Installing the app from the portable archive would require separate login setup. Removing only the files in the package receipt would leave the link and LaunchAgent behind. Reusing the PKG requires administrator privileges and a desktop login.

Manual Cask edits could leave Homebrew users on an older version. A failed update leaves the GitHub release available and can be [retried independently](../development.md#homebrew). Revisit this choice if the installer changes how it manages the daemon or several taps need shared publishing credentials.
