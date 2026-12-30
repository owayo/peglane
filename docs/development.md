# Developing Peglane

[日本語](development.ja.md) · [Architecture decisions](adr/README.md) · [Report a vulnerability](../SECURITY.md#report-a-vulnerability-privately)

## Build and test

Install [mise](https://mise.jdx.dev/) and Git. On Windows x64, install Visual Studio Build Tools with **Desktop development with C++** and the Windows SDK. On an Apple Silicon Mac, install Xcode and its Command Line Tools.

Run these commands at the repository root in PowerShell or Terminal. [mise.toml](../mise.toml) pins the tools, including Rust and the Windows installer compiler.

```bash
mise install
mise exec -- make build
mise exec -- make ci
```

`make ci` checks formatting, treats Clippy warnings as errors and runs workspace tests. It also runs `make lint-workflows` (actionlint) and `make test-store-submit` against a local HTTP server with dummy credentials. To exercise [two daemons on loopback](../crates/cli/tests/coordination.rs) without signing in to GitHub or starting an agent, run `mise exec -- cargo test --locked -p peglane-cli --test coordination`. This covers concurrent claims, conflicts after disconnection and recovery after a restart.

## Try the board without installing

Use two terminals at the repository root. Set `PEGLANE_HOME` in **both** to the same fresh directory. This isolates the board and disables automatic daemon startup. The daemon still needs the default network port 43762. If an installed daemon already occupies the port, use the loopback test above.

In PowerShell, set `$env:PEGLANE_HOME = Join-Path $HOME ".peglane-demo"`. On macOS, use `export PEGLANE_HOME="$HOME/.peglane-demo"`.

| Platform | First terminal | Second terminal |
| --- | --- | --- |
| Windows | `.\target\debug\peglane.exe daemon` | `.\target\debug\peglane-desktop.exe` |
| macOS | `./target/debug/peglane daemon` | `./target/debug/peglane-desktop` |

Use the two executables from the same build directory. Check [how the daemon identifies the desktop](adr/0001-per-user-daemon.md) if desktop actions fail. Quit the app from the tray and stop the daemon with `Ctrl` + `C`.

**Agent setup and skill installation still write to your client directories.** Skip those actions during a trial. The OS credential store has a separate GitHub entry for each `PEGLANE_HOME`. To test issue import, open **Settings → GitHub**. Choose your existing GitHub CLI login or a temporary token that can read issues and pull requests in a test repository. Check the connected login, then refresh the board. Disconnect before removing the test directory and revoke any temporary token on GitHub. Automated tests use simulated credentials.

## Install and package

Run `mise exec -- make test-install` to build and inspect the installer and archive in `target/dist/`. On macOS this also tests local installation, upgrade, rollback and removal in a temporary home with a simulated LaunchAgent. These checks leave PATH and login settings unchanged.

On Windows, `mise exec -- cargo test --locked -p peglane-cli --test windows_launcher` runs a temporary console executable in place of the daemon. It checks the arguments, working directory, absence of a console and exit code. To check sign-in on a test PC, set Windows Terminal as the default terminal, install the EXE and sign out and back in. Confirm that no terminal appears and that one `peglane-launcher.exe` owns one `peglane.exe daemon` process. Run `peglane check-daemon` before opening the app or running `status`, since either can restart the task.

Save edits before upgrading. The EXE, PKG and `make install` stop the current user's desktop app, daemon and CLI processes at the destination, including MCP servers. Reconnect MCP after the upgrade. Before uninstalling, quit the app and close MCP sessions yourself.

On macOS, run this at the repository root.

```bash
make install
```

`make install` extracts the app from the PKG built by `make bundle`, marks the local copy and signs it again. It places the app in `/Applications/Peglane.app` and links `~/.local/bin/peglane` to the CLI without running the PKG installer or using `sudo`. If you cannot write there, use `make install INSTALL_DIR="$HOME/Applications"`. Add `~/.local/bin` to PATH if needed. Remove an existing [Homebrew or standalone PKG installation](../packaging/README.md#homebrew) first. To change folders, run `make uninstall` with the old `INSTALL_DIR` before reinstalling.

On Windows, run `mise exec -- make install`. The per-user installer adds `%LOCALAPPDATA%\Programs\Peglane` to PATH.

Both commands register the daemon at login. Open Peglane and check `peglane status --json` in a new terminal. Use `make run` to install and launch in one step, or `make uninstall` to remove the application and keep your board data. Repeat any `INSTALL_DIR` override.

Both installers are unsigned. The macOS app has an ad hoc signature and has not been notarized. See [packaging and removal](../packaging/README.md) for file locations and manual removal.

### Switching from a local build to the macOS PKG

Remove the copy installed with `make install` first. Both installations use the same LaunchAgent.

1. Save your work, quit Peglane from the menu bar and close Peglane’s MCP sessions.
2. From the root of the source repository, run `make uninstall` as the user who installed it. If you set `INSTALL_DIR`, use the same value. Your settings, cards and attachments stay in place.
3. Run the PKG directly or use `brew install --cask owayo/peglane/peglane`. Check `peglane status --json` in a new terminal and reconnect MCP after installation.

## CI and releases

[CI](../.github/workflows/ci.yml) checks the workspace and builds packages on Windows x64 and Apple Silicon macOS. The hosted runners test installation, restarting the stopped daemon from the CLI, upgrading during an MCP session and uninstalling. A separate portable copy must survive the upgrade.

CI and Release each use [one macOS runner](adr/0039-macos-package-checks.md) for tests, packaging and installation. `make test-install` compares the CLI and desktop binaries in the archive and PKG. The hosted Mac then runs the PKG twice and removes the app. An Ubuntu runner downloads both files and checks their SHA-256 digests against the Mac’s results. Windows uses a fresh runner with the uploaded ZIP and EXE.

On Windows, the runner uses the installed CLI's internal `check-daemon` command immediately after setup and again after the upgrade. This checks the executable that owns the named pipe before `status` can restart a stopped task. The installer uses `check-daemon --wait` to allow up to three minutes for startup.

Start [Release](../.github/workflows/release.yml) manually from the default branch. **The default run publishes.** Select `dry_run` to check artifacts without pushing a commit or tag or publishing a release.

For publication, `prepare-release` calculates `yy.m.counter` using Tokyo time, updates the workspace version and lockfile, and pushes the commit and annotated tag together. Packaging, installer checks and Store submission use that commit SHA. Check the release for both installers, both archives and `SHA256SUMS-<version>.txt`.

### Homebrew

After Release verifies the published assets, [Update Homebrew](../.github/workflows/homebrew.yml) downloads the Apple silicon PKG and checks it against the same tag’s `SHA256SUMS-<version>.txt`. It updates the version and SHA-256 in the [Cask](https://github.com/owayo/homebrew-peglane/blob/main/Casks/peglane.rb). The [tap’s CI](https://github.com/owayo/homebrew-peglane/actions/workflows/test.yml) then checks installation, daemon access and removal. A dry run skips publication.

Keep the tap’s write-enabled deploy key in the `Homebrew` environment, restricted to `main`. [Release](../.github/workflows/release.yml) must pass the key by name to [Update Homebrew](../.github/workflows/homebrew.yml), even though the called workflow selects the environment.

To retry the latest release without creating a new tag, run **Update Homebrew** on `main`. A matching version and checksum leave the Cask unchanged. A downgrade or a changed checksum for the same version fails the job. See [ADR 0022](adr/0022-homebrew-cask.md).

## Microsoft Store

1. In Partner Center, open Product identity. Copy the package name (`Package/Identity/Name`), publisher (`Package/Identity/Publisher`, including `CN=`), display name (`Package/Properties/PublisherDisplayName`) and Store ID into the repository variables used by the [pre-release configuration check](../.github/workflows/release.yml).
2. **First publication** — Leave `store` off. A production Release saves an unsigned x64 MSIX as the separate `store-msix` Actions artifact. Extract it and [create the first submission in Partner Center](https://learn.microsoft.com/en-us/windows/uwp/monetize/create-and-manage-submissions-using-windows-store-services). Complete age ratings, pricing, privacy information, certification notes for `runFullTrust`, and English and Japanese listings with screenshots. The app uses desktop processes for its CLI, local daemon and user-approved agent launches. Keep the MSIX out of GitHub Releases.
3. **Updates** — Restrict the GitHub environment `Microsoft Store` to the `main` branch. Store the submission app’s tenant ID, client ID and client secret in that environment. See the [Store job](../.github/workflows/release.yml) for the mapping. After the first version is live, check `store` when running Release on `main`. Once GitHub publication is verified, the job submits the newer MSIX and the [listing text](../packaging/store/listings.toml) for existing languages. GitHub Deployments links to the public product page. A successful job means Microsoft accepted the submission for processing. Check certification and publishing options in Partner Center.

The updater expects a free app with one x64 package. Manage pricing, markets, images and new languages in Partner Center. For manual changes, leave `store` off and use the artifact. If the job fails, check pending submissions before retrying the failed job. Avoid editing an API draft in the portal. A timeout after commit can mean Microsoft already accepted the update.

`dry_run` always skips publication and checks a disposable test identity, as does packaging without any Store variables. On Windows with the SDK, run `mise exec -- make store-check` to verify a temporary MSIX or export the three identity variables and run `mise exec -- make store` to write `target/dist/store/peglane-<version>-windows-x64.msix`. Neither command installs the app. With a signed Store build, check the Start menu, CLI alias, login, daemon recovery and a desktop-only action after an update.
