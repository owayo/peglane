# Developing Peglane

[日本語](development.ja.md) · [Architecture decisions](adr/README.md)

## Build and test

Install [mise](https://mise.jdx.dev/) and Git. On Windows x64, install Visual Studio Build Tools with **Desktop development with C++** and the Windows SDK. On an Apple Silicon Mac, install Xcode and its Command Line Tools.

Run these commands at the repository root in PowerShell or Terminal. [mise.toml](../mise.toml) pins the tools, including Rust and the Windows installer compiler.

```bash
mise install
mise exec -- make build
mise exec -- make ci
```

`make ci` checks formatting, treats Clippy warnings as errors and runs the workspace tests. To exercise [two daemons on loopback](../crates/cli/tests/coordination.rs) without signing in to GitHub or starting an agent, run `mise exec -- cargo test --locked -p peglane-cli --test coordination`. This covers concurrent claims, conflicts after disconnection and recovery after a restart.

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

Save edits before upgrading. The EXE, PKG and `make install` stop the current user's desktop app, daemon and CLI processes at the destination, including MCP servers. Reconnect MCP after the upgrade. Before uninstalling, quit the app and close MCP sessions yourself.

On macOS, run this at the repository root.

```bash
make install
```

This installs the signed release build directly in `/Applications` without `sudo`. If you cannot write there, use `make install INSTALL_DIR="$HOME/Applications"`. Add `~/.local/bin` to PATH if needed. Remove an existing [PKG installation](../packaging/README.md) first. To change folders, run `make uninstall` with the old `INSTALL_DIR` before reinstalling.

On Windows, run `mise exec -- make install`. The per-user installer adds `%LOCALAPPDATA%\Programs\Peglane` to PATH.

Both commands register the daemon at login. Open Peglane and check `peglane status --json` in a new terminal. Use `make run` to install and launch in one step, or `make uninstall` to remove the application and keep your board data. Repeat any `INSTALL_DIR` override.

Both installers are unsigned. The macOS app has an ad hoc signature and has not been notarized. See [packaging and removal](../packaging/README.md) for file locations and manual removal.

## CI and releases

[CI](../.github/workflows/ci.yml) checks the workspace and builds packages on Windows x64 and Apple Silicon macOS. On each GitHub-hosted runner, `make verify-ci` first runs `make test-install` to check the packages in a temporary folder. It then tests installation, restarting the stopped daemon from the CLI, upgrading during an MCP session and uninstalling. A separate portable copy must survive the upgrade.

Run [Release](../.github/workflows/release.yml) manually on `main`. **The default run publishes to GitHub and submits the configured Microsoft Store update.** Clear `store` for a GitHub-only release or while the first Store submission is pending. Select `dry_run` on any branch to test the entire packaging process without pushing a commit or tag, publishing a release or submitting an update. This takes precedence over `store`.

1. `prepare-release` chooses the next `yy.m.counter` from the tags for the current month in Tokyo, starting at 100. It checks the workspace version and lockfile. A production run pushes the commit and annotated tag together. A dry run shares the updated Cargo files as an artifact.
2. The Windows and macOS `Package` jobs run `make ci` and `make verify-ci` independently at the selected commit. Windows also checks or builds the MSIX.
3. `release` checks both installers and both archives and writes `SHA256SUMS-<version>.txt`, including in a dry run. On publication it verifies the uploaded GitHub assets before the Store job can run.
4. `Submit to Microsoft Store` uses the same commit and the separate MSIX artifact. Only this job can access the Store environment.

## Microsoft Store

1. Copy the values from Partner Center → Product identity into GitHub Actions repository variables. Set `STORE_IDENTITY_NAME` from `Package/Identity/Name`, `STORE_PUBLISHER` from `Package/Identity/Publisher` (including `CN=`), `STORE_PUBLISHER_DISPLAY_NAME` from `Package/Properties/PublisherDisplayName` and `STORE_PRODUCT_ID` from the Store ID.
2. **First publication** — Clear `store` until the first version is live. A production Release saves an unsigned x64 MSIX as the separate `store-msix` Actions artifact. Extract it and [create the first submission in Partner Center](https://learn.microsoft.com/en-us/windows/uwp/monetize/create-and-manage-submissions-using-windows-store-services). Complete age ratings, pricing, privacy information, certification notes for `runFullTrust`, and English and Japanese listings with screenshots. The app uses desktop processes for its CLI, local daemon and user-approved agent launches. Keep the MSIX out of GitHub Releases.
3. **Updates** — Restrict the GitHub environment `microsoft-store` to the `main` branch. Set its secrets `AZURE_AD_TENANT_ID`, `AZURE_AD_APPLICATION_CLIENT_ID` and `AZURE_AD_APPLICATION_SECRET` for the Partner Center submission app. After the first version is live, leave `store` selected on `main`. Once GitHub publication is verified, the job submits the newer MSIX and the [listing text](../packaging/store/listings.toml) for existing languages. It finishes when Microsoft takes over processing. Check certification and publishing options in Partner Center.

The updater expects a free app with one x64 package. Manage pricing, markets, images and new languages in Partner Center. For manual changes, clear `store` and use the artifact. If the job fails, check pending submissions before retrying the failed job. Avoid editing an API draft in the portal. A timeout after commit can mean Microsoft already accepted the update.

`dry_run` always skips publication and checks a disposable test identity, as does packaging without any Store variables. On Windows with the SDK, run `mise exec -- make store-check` to verify a temporary MSIX or export the three identity variables and run `mise exec -- make store` to write `target/dist/store/peglane-<version>-windows-x64.msix`. Neither command installs the app. With a signed Store build, check the Start menu, CLI alias, login, daemon recovery and a desktop-only action after an update. `mise exec -- make ci` includes actionlint and `make test-store-submit`, which uses a local HTTP server and dummy credentials.
