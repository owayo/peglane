# 0014. Verify packages per platform and submit Store updates by default

**Accepted · 2026-12-27**

## Context

The previous workflow waited for both platforms before starting two more runners to test the installers. A queue on one platform delayed tests on the other. Dry runs skipped the final release asset checks. [0012](0012-microsoft-store.md) made Store updates opt-in while the initial listing was being prepared.

## Decision

Use the same release stages and controls as Hayatty. Each platform builds and tests its own installer and portable archive before uploading them. Check the complete set of downloads and generate checksums even on dry runs. Keep the MSIX separate.

Enable Store updates by default on production releases with a configured identity. Submit only after verifying the GitHub release, using the same commit and the protected `microsoft-store` environment on `main`. A dry run always skips both destinations.

## Alternatives and consequences

Separate test runners gave us a fresh machine for installation checks. On a shared build and test runner, guard against existing installations and compare the installer payload with the portable archive. This keeps each platform independent until the release job.

Keeping Store submission opt-in would allow the two channels to fall out of sync when the operator forgets to select it. Clear `store` until the first submission is live, for manual submissions or for a GitHub-only release. A failed Store update leaves the verified GitHub release available.

Revisit this decision if build tools mask installation failures or the two distribution channels need independent release schedules.
