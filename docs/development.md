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

[CI](../.github/workflows/ci.yml) checks the workspace and builds packages on Windows x64 and Apple Silicon macOS. The hosted runners test installation, restarting the stopped daemon from the CLI, upgrading during an MCP session and uninstalling. A separate portable copy must survive the upgrade.

Start [Release](../.github/workflows/release.yml) manually from the default branch. **The default run publishes.** Select `dry_run` to check artifacts without pushing a commit or tag or publishing a release.

For publication, `prepare-release` calculates `yy.m.counter` using Tokyo time, updates the workspace version and lockfile, and pushes the commit and annotated tag together. The build uses that tag. Check the release for both installers, both archives and `SHA256SUMS-<version>.txt`.
