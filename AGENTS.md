# Working on Peglane

## Build and test

- Use the tool versions in [mise.toml](mise.toml). Run `mise install` from the repository root, then `mise exec -- make build`.
- Run `mise exec -- make ci` for formatting, Clippy, workspace tests, Store submission tests and actionlint. Use `mise exec -- make lint-workflows` to check workflows alone.
- For packaging changes, also run `mise exec -- make test-install` on Windows x64 and Apple Silicon macOS. Keep the [macOS checks](docs/adr/0039-macos-package-checks.md) on one runner per workflow. Reserve `verify-ci` for GitHub-hosted runners.
- For manual tests, use a fresh `PEGLANE_HOME` and start the daemon explicitly. The [development guide](docs/development.md) explains which agent settings are still shared.
- Exercise profile setup with temporary folders and stub executables. Use `mise exec -- cargo test --locked -p peglane-cli --lib profiles` to check individual and bulk operations.
- For changes to board filtering, compare `mise exec -- cargo test --release --locked -p peglane-desktop measure_card_filters -- --ignored --nocapture` before and after on the same machine. Keep timing thresholds out of CI.

## Changes to the board

- Put deterministic card transitions and voting rules in `crates/core`. Keep live session state in the daemon. Check replay after delayed, duplicated and reordered events.
- Keep GPUI in `crates/desktop`. All clients use the same local IPC. Preserve the daemon's checks on desktop-only actions.
- Treat card text and attachments as external input. Keep GitHub access read-only and require a user action to launch an agent.
- Test changes to IPC, login startup and installers on both supported platforms. Keep fixtures free of real credentials, group keys and session data.

## Documentation

Update both README files for user-visible changes. Keep build and test instructions in [English](docs/development.md) and [Japanese](docs/development.ja.md) aligned with the Makefile.

Record significant decisions in `docs/adr/NNNN-short-title.md` using the next unused number. Describe the constraints, decision, alternatives, consequences and conditions for reconsideration. Add the number, linked title and status to the [ADR index](docs/adr/README.md). When a decision changes, preserve the original record, link the two records in both directions and update their statuses in the index.
