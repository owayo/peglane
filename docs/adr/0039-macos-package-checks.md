# 0039. Verify the macOS packages on the build runner

**Accepted · 2026-12-30**

## Context

CI used three Apple Silicon runners for workspace checks, packaging and installation. A [CI run](https://github.com/owayo/peglane/actions/runs/52695962746) failed when the checks could not acquire a runner, even though both builds and both installer tests passed. Release also needed a second Mac to test the PKG.

## Decision

Run the native checks, build and installer tests on one hosted Mac per workflow. Before uploading, extract the tar archive and PKG into a temporary directory. Compare both executables byte for byte and verify both app signatures. Test local installation and rollback in a temporary home, then run the real PKG install, upgrade and removal on the hosted Mac. An Ubuntu runner downloads both files and compares their SHA-256 digests with those from the Mac. A failed check stops publication.

Use the verified PKG payload and its process helper for local installation too. Mark and re-sign only the extracted copy and remove the PKG uninstaller from it. This keeps local uninstall separate from the [Homebrew and PKG lifecycle](0022-homebrew-cask.md).

## Alternatives and consequences

Serializing separate jobs would still require multiple runner allocations. A Linux job cannot exercise the native app, LaunchAgent or PKG. Sharing a Mac gives up a fresh machine for the installer test. The test checks for an existing installation and LaunchAgent before it starts. Windows still verifies downloads on a separate runner.

Revisit the split if the build starts changing login settings, if the Mac needs a clean environment to reproduce a failure, or if the combined job approaches its time limit.
