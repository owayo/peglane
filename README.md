<p align="center">
  <img src="docs/images/peglane.png" width="128" alt="Peglane">
</p>

<h1 align="center">Peglane</h1>

<p align="center">
  Shared Kanban board for Claude Code and Codex to track GitHub issues and hand off work between Windows and macOS
</p>

<!-- standard:badges:start -->
<h3 align="center">Supported Platforms</h3>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-000000?logo=apple&amp;logoColor=white" alt="macOS">
  <img src="https://img.shields.io/badge/Windows-0078D6" alt="Windows">
</p>

<p align="center">
  <a href="https://github.com/owayo/peglane/actions/workflows/ci.yml"><img src="https://github.com/owayo/peglane/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/owayo/peglane/releases/latest"><img src="https://img.shields.io/github/v/release/owayo/peglane" alt="Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/owayo/peglane" alt="License"></a>
</p>

<p align="center">
  <a href="README.md">English</a> |
  <a href="README.ja.md">日本語</a>
</p>
<!-- standard:badges:end -->

---

When two agents use the same GitHub account, the assignee on an issue can't tell you which one is working on it. Peglane shows the computer, agent and session that claimed each card.

While Codex implements search on Windows, ask Claude Code on a Mac to check the build and Codex on a second Windows PC to run regression tests. All three computers show who is working on each task and how far it has progressed.

<p align="center"><img src="docs/images/three-computers.svg" width="900" alt="Desk implements search, Mac checks the build and Lab runs tests. Every computer displays the same three tasks, owners and statuses."></p>

Computers sync directly over a LAN or VPN. Requests and handoffs require approval. The recipient chooses which agent to start and when.

<p align="center"><img src="docs/images/board-windows.jpg" width="800" alt="Peglane on Windows with search, filters and three columns for To do, In progress and In review"></p>

## Features

| Task | How Peglane helps |
|---|---|
| Find issues you opened | Select **Refresh issues** to bring unclaimed issues into **To do** across repositories, including ones you don't watch. |
| Check who is working on an issue | See open issues, linked pull requests and active sessions on one board. Filter by repository, computer, agent or destination. |
| Avoid duplicate work | Each new claim checks with connected computers. The board flags conflicting claims when disconnected computers reconnect. |
| Request a test on another computer | Send a separate card with a destination and attachments. Your original claim stays in place. |
| Continue work elsewhere | Hand off a claim with notes and a Git bundle of unpushed commits. |
| Control when work starts | Review requests in the inbox and choose which agent to launch. Receiving a card never starts an agent automatically. |

The tray shows the board's status even when its window is closed. From left to right, the icons show normal operation, notifications, and a conflict or error.

The tray lists counts for approvals, incoming work, results and agents waiting for input on other computers. Select **Review approvals in inbox** to see requests and handoffs awaiting approval first. Open a card to check its destination, text and attachments. Interrupted work needs no approval. Select **Show agents waiting for input** to find the computer and conversation to return to.

| Windows | macOS menu bar (preview) |
|---|---|
| ![Windows tray icons on light and dark backgrounds](docs/images/tray-windows.png) | ![macOS menu bar icons on light and dark backgrounds](docs/images/tray-macos.png) |

## Requirements

- Windows x64 or macOS on Apple Silicon, with a LAN or VPN connection between computers.
- Git for matching local clones and transferring commits. To read GitHub issues and pull requests, select GitHub CLI or a personal access token in **Settings → GitHub** on each computer, including when upgrading from an earlier version.
- The Claude Code or Codex CLI on each computer where you want to run that agent.

## Installation

<!-- standard:install:start -->
Download the file for your system from **Assets** on the [latest GitHub release](https://github.com/owayo/peglane/releases/latest). Open the installer or extract the archive, then launch the app. Each release also includes `SHA256SUMS-<version>.txt` for checking the downloads.

| Platform | Download |
|---|---|
| macOS (Apple Silicon) | `peglane-<version>-aarch64-apple-darwin.tar.gz` |
| macOS (Apple Silicon) | `peglane-<version>-macos-arm64.pkg` |
| Windows (x86_64) | `peglane-<version>-x86_64-pc-windows-msvc.zip` |
| Windows (x86_64) | `peglane-<version>-windows-x64-setup.exe` |
<!-- standard:install:end -->

### Homebrew on Apple silicon

The [Peglane cask](https://github.com/owayo/homebrew-peglane) installs the macOS PKG, including the CLI and login agent. If you installed Peglane from source or ran the PKG yourself, [remove that installation first](packaging/README.md#homebrew).

Run `brew install --cask owayo/peglane/peglane`, then check the daemon with `peglane status --json`. Open Peglane from Applications. The PKG is unsigned and Apple has not notarized the app. See [Apple’s guidance on opening apps safely](https://support.apple.com/102445).

### Desktop and CLI

**Switching from `make install` to the macOS PKG?** Remove the local copy first. Both use the same LaunchAgent.

1. Save your work, quit Peglane from the menu bar and close Peglane’s MCP sessions.
2. From the root of the source repository, run `make uninstall` as the user who installed it. If you set `INSTALL_DIR`, use the same value. Your settings, cards and attachments stay in place.
3. Run the PKG and reconnect MCP after installation.

On Windows, run the setup EXE and open Peglane from the Start menu. On macOS, run the PKG and open Peglane from Applications. The title bar shows the version you're running, for example `Peglane v0.1.0`.

**Save your work before updating.** The EXE, PKG and `make install` close your running copy of Peglane at the destination, including the tray, daemon, CLI and MCP sessions. Unsaved edits can be lost. Claude Code, Codex and copies in other folders stay open. Reconnect MCP after the update.

If the macOS package cannot stop the previous installation, the update stops. The installer tries to restore the previous LaunchAgent if it was loaded before the update.

On Windows, the installer ignores differences in letter case when matching executable paths. Copies in separate folders whose names differ by a soft hyphen or by the Unicode representation of a character keep running.

The Windows EXE installer shows a progress bar until it can connect to the daemon in the installation folder. If you open the app early, it shows a spinner and “Waiting for the daemon to start…” during the same startup period. Each waits up to three minutes. If setup cannot connect, check the installer details and the `Peglane Daemon` task in Task Scheduler.

Each installer adds `peglane` to PATH and starts the daemon at login. On Windows, a scheduled task starts the daemon without opening a terminal. Upgrading the EXE installation replaces the old PowerShell task automatically. macOS uses a LaunchAgent. Open a new terminal and run `peglane status --json`.

On Windows, go to **Settings → This PC → Start Peglane when I sign in to Windows**. The switch takes effect immediately for the next sign-in. The EXE edition starts the background daemon and the Store edition starts Peglane in the tray. Turning it off leaves the current session running. Opening Peglane or using the CLI can still start the daemon on demand.

Both installers are unsigned. The macOS app is ad hoc signed and has not been notarized. The archives skip PATH and login setup. Keep the two executables together. Before opening the desktop app, start the daemon from the extracted folder with `.\peglane.exe daemon` in Windows PowerShell (ZIP) or `./Peglane.app/Contents/MacOS/peglane daemon` in macOS Terminal (tar.gz).

Large boards and card histories require an up-to-date desktop, CLI and daemon. They can transfer local replies up to 256 MiB. Older clients are limited to 32 MiB per reply.

### Microsoft Store package

The [Store build](docs/development.md#microsoft-store) for Windows 11 x64 registers `peglane.exe` as an app execution alias and starts Peglane in the tray at login. Open Peglane once, then run `peglane status --json` in a new terminal. Remove the EXE installation before switching editions. Both use the same board and daemon.

If you disabled Peglane in Windows Startup settings or Task Manager, select **Open Startup settings** in Peglane and turn it back on there. Administrator policies can lock the switch.

### Install from source

After [setting up the build tools](docs/development.md), run `make install` at the repository root. On macOS this installs `/Applications/Peglane.app`, links the CLI at `~/.local/bin/peglane` and starts the user’s LaunchAgent without `sudo`. For a personal app folder, use `make install INSTALL_DIR="$HOME/Applications"`. On Windows, run `mise exec -- make install` for the current user.

Use `make run` to install and open the app, or `make uninstall` to remove it while keeping board data. Use the same `INSTALL_DIR` for all three commands. See [packaging and removal](packaging/README.md) for Homebrew and standalone PKG removal.

## Quickstart

**Share the group key only with computers you control.** Anyone with the key can read the board and approve work, regardless of a card's destination.

1. On the first computer, open **Settings → Sync group**, select **Create group**, then **Copy group key**. On the other computer, paste it into **Group key** and select **Join with key**.
2. Check `peglane status --json` for the other computer. Discovery uses UDP 43762 and encrypted sync uses TCP 43762 by default. If your VPN blocks broadcasts, add the other computer's private IPv4 address under **Manual peers**.
3. In **This PC**, set the display name and language. Pick or paste one emoji to identify this computer across the group. Select **None** to remove it. List the absolute paths of folders containing your clones, one per line. Peglane checks same-named clones first, then other direct children. It verifies the GitHub `origin` on each launch, even for previously used clones. Select **Save settings**.
4. Open **Settings → Agent integration** and check the configuration folder for each agent you use. If the daemon cannot find `claude` or `codex` on PATH, the setup and skill buttons for that agent are disabled. After installing or removing a CLI on the daemon’s PATH, allow up to 30 seconds plus the next board refresh for the buttons to update. Peglane checks the executable again before setup or launch.
5. Select **Register MCP and hooks** and **Install skill** for that agent. Restart the client and review its hooks. In Codex, use `/hooks`. Peglane preserves local edits to the [Peglane skill](integrations/peglane/SKILL.md).

### Display language

In **Settings → This PC → Language**, choose **Auto**, **日本語** or **English**, then select **Save settings**. Updates preserve the language you already saved. New installations and older settings without a language use **Auto**.

At startup, **Auto** uses the first Japanese or English entry in the operating system’s preferred languages. If neither appears, Peglane uses English. To check again after changing your OS preferences, select **Auto** again. This setting applies to the desktop, tray and notifications on this PC. It leaves card text and agent sessions unchanged. Changing only the language keeps sync running and sessions on other PCs visible.

If a computer stays offline, Peglane waits 8 seconds before retrying a failed sync and doubles the delay up to 64 seconds. Rediscovery clears the delay. Claim votes still include offline computers. When a computer reconnects, Peglane can fetch up to eight extra batches of history per peer every four seconds. Regular updates take priority.

To stop waiting for a retired computer, open **Settings → Sync group → Registered PCs** on each remaining PC. If the address appears under **Manual peers**, delete it and save settings first. Select **Remove** beside the offline PC and confirm. From the CLI, find its `node_id` with `peglane peers` and run `peglane forget-peer <NODE_ID>`. Existing claims and history stay on the board. Reconnecting with the same group key registers the computer again.

### Use multiple configuration folders

In **Settings → Agent integration**, select **Add folders** for Claude Code or Codex. You can select several folders you use for `CLAUDE_CONFIG_DIR` or `CODEX_HOME`. On macOS, press ⌘⇧G in the picker to enter a hidden path such as `~/.claude-private`.

Adding a folder leaves its contents untouched. Use the buttons under a path to register MCP and hooks or install the skill just there. With two or more folders, you can also run either action for all folders of that agent. If a folder has moved, remove it from the list or use the other folders individually.

Peglane saves each list on this computer. **Remove from list** keeps the files and agent launch settings intact. **Default** uses the daemon’s environment variable, falling back to `~/.claude` or `~/.codex`. Select **Add default** or **Use default** to bring it back.

To register MCP and hooks from a terminal, run `peglane setup claude` or `peglane setup codex`. Running `peglane setup` configures each agent found on PATH. The CLI uses the first folder in each list unless you override it with `CLAUDE_CONFIG_DIR` or `CODEX_HOME` in the terminal.

Keep agent configuration folders separate from Peglane’s data folder (`PEGLANE_HOME`, normally `~/.peglane`). If any selected folder points to that data folder, setup stops before registering any agent.

If setup reports a concurrent edit, check the settings file and retry. Peglane leaves the other edit in place.

If Claude Code already has a `peglane` MCP server, setup keeps it and marks the affected folder in Settings. Set `CLAUDE_CONFIG_DIR` to each marked folder and run `claude mcp get peglane` before restarting Claude Code. The JSON reply lists those folders in `verify_claude_mcp`.

The `resolve-github-issues` skill checks claims automatically when `peglane` is on PATH. Use the [optional patch](integrations/README.md) only if your copy lacks that integration.

## Usage

### Find a card

The board starts with **To do**, **In progress** and **In review**. Turn on **Show done** to add a fourth column and search completed cards updated in the last 30 days. Switch between **Together**, **By PC** and **By repository**. Click a row heading to collapse or expand it.

Cards stack with even spacing in each column. All columns scroll together, and each PC or repository group starts below the tallest column in the previous group. Search and counts include cards outside the visible area.

**Recently closed issues** groups closures by minute and shows the three most recent groups, newest first, alongside today's total. Click a time to see which issues closed that minute. Click a repository and issue number to open the issue on GitHub.

Times and dates use this computer's local time. The summary counts closed issues across the whole board with a known GitHub closure time, regardless of search, filters or **Show done**. Reopened issues drop out of the count. The summary stays hidden when no issues qualify.

If an agent reports completion without a closure time, a computer connected to GitHub looks up the missing time in the background and shares it with the group. This includes completed issues still on the board from unwatched repositories. Select **Refresh issues** to retry immediately. Filling in a time leaves the card's last update unchanged and does not count as a new completion.

In rows with issues, the hint below each column heading explains how Peglane groups issues. Both **In progress** and **In review** correspond to open GitHub issues. The difference is whether the card has a linked PR.

| Column | GitHub issue | What Peglane tracks |
|---|---|---|
| To do | Open | No session has claimed the issue and no PR is linked. |
| In progress | Open | A session has claimed the issue and no PR is linked yet. |
| In review | Open | Peglane has synced a PR that would close the issue, or a session has linked a PR to the card. No review request is required. |
| Done | Closed | Peglane has confirmed that the issue is closed. |

Assigning an issue on GitHub alone doesn't move it to **In progress**. A request card moves to **In review** when the session reports its result.

Press `Ctrl+F` (`⌘F` on macOS) to search. Enter `studio #124` to find cards matching both terms. Search by title, repository, issue or PR number, computer name, emoji or agent. Combine the search with filters in the sidebar.

While an approved handoff is pending, the card, search results and filter counts use the handoff recipient. After acceptance, they use the original request destination again.

Use the destination filter to select one of several computers with the same name. The sidebar shows each computer’s emoji and keeps the selection when its name or emoji changes.

While Peglane loads card details or refreshes GitHub issues, it keeps checking the board for changes and notifications. If you select another card, Peglane ignores the previous selection’s pending reply.

### Connect GitHub

Select **Connect GitHub** on the board or open **Settings → GitHub**. Choose a method and select **Connect GitHub**. Peglane uses that account for read-only GitHub queries on this computer.

- **GitHub CLI (gh)** uses your GitHub.com login. Run [`gh auth login`](https://cli.github.com/manual/gh_auth_login) in a terminal if needed. If you change accounts in the CLI, select **Update connection** in Peglane to confirm the new account.
- **Personal access token (PAT)** works independently of the CLI. Select **Open token settings**. Create a [fine-grained token](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens) with **Read-only** access to **Issues** and **Pull requests** for the selected repositories. Paste it into Peglane. The app stores the PAT in Windows Credential Manager or macOS Keychain.

Check the account name and method. To sync all open issues for a repository, enter one `owner/repo` per line under **Watched repositories** and select **Save settings**. Imported cards are shared with the group. Peglane keeps credentials out of sync.

When an automatic refresh fails, the warning shows the earliest retry time in UTC. The wait starts at one minute and doubles up to 30 minutes for each affected repository. With a PAT, an authentication, permission or rate-limit error starts at five minutes. A longer wait requested by GitHub can extend this to 24 hours. Manual issue refresh remains available. Each GitHub CLI query has a 30-second timeout.

Choose another method and select **Switch connection** to verify it before replacing the previous connection. Switching to the CLI removes the saved PAT. **Disconnect** clears Peglane’s saved connection and leaves existing cards and CLI logins intact. You can revoke a PAT on GitHub.

<p align="center"><img src="docs/images/settings-windows.jpg" width="800" alt="GitHub settings with a choice of GitHub CLI or PAT and watched repositories"></p>

### Find issues you opened

On the board, select **Refresh issues**. Peglane checks the [issues you created](https://github.com/issues/created) under the account connected on this computer across repositories accessible through the selected method. Open issues without a Peglane claim appear in **To do** even if someone is assigned on GitHub. A linked branch or an open linked pull request still excludes an issue from this refresh. GitHub assignments and the checks when claiming work stay the same.

**Refresh issues** also checks unfinished issues on the board, including those in unwatched repositories. When GitHub confirms closure, Peglane moves the card to **Done** and keeps its history, even if it was in progress or in review. The result shows how many issues moved to **Done** and how many could not be verified. An inaccessible issue stays unfinished. A claim that changes during the check is left intact.

If you reopen an issue you previously imported this way, refresh with the same account. Once the issue meets the conditions above, its original card returns to **To do** with its history intact.

The result shows the account and the number of matches, including cards already on the board. If filters hide any matches, select **Clear filters**. Refreshing leaves the watch list and its automatic sync unchanged.

### Find a connected session

Open **Agents** to see sessions grouped by computer. Peglane registers the session on MCP connection, even before the first tool call. A session hook or a CLI call from the agent can also register it. The hook supplies the conversation ID so that a resumed conversation can recover its claims. You do not need to add each session by hand.

Each Codex conversation with its own ID appears separately, even when several conversations share a process. Ending one leaves the others connected.

If Codex omits the conversation ID, Peglane keeps the MCP connection tied to its original run. If that run ends or Peglane cannot tell which conversation is calling, it reports the problem before changing a card. Reconnect MCP from the intended conversation. After a daemon restart, the host may need to supply the conversation ID again.

MCP answers `ping` and `tools/list` while registering the session or waiting for a tool. After registration, up to four reads run concurrently. Changes run one at a time in arrival order. Match replies by request ID. To see the result of a change, wait for its reply before reading.

Each queue holds eight waiting calls. Retry later if the bridge returns `-32000`. Cancelling a queued call skips it. Cancelling a running read drops its reply. A change already in progress still returns its outcome.

To diagnose a slow `peglane status`, start the daemon with `PEGLANE_TRACE_STATUS=1` in its environment. For `whoami` requests, including MCP registration, the daemon writes a local sequence number, elapsed microseconds and stage names to standard error. Follow the same `seq` from `Received` through `ResolvingSession`, `WaitingForState` and `WritingReply` to `ReplyWritten` or `WriteFailed`. Tracing omits request contents and drops entries if its queue fills. Restart the daemon without the variable to turn it off.

Board and inbox queries read a consistent snapshot. Other sessions can check ownership while the daemon loads the cards.

If `status`, `board`, `inbox` or `verify` cannot acquire a lock within one second, the daemon reports that ownership is unknown. Retry before continuing. This limit applies to each lock attempt, so the entire request can take longer.

If the conversation ID arrives after a duplicate claim, the session still gets the warning in its inbox and on the next prompt.

### Browse the board

`board_list` and `peglane board --json` return up to 50 active card summaries by default. Use `column: "done"` or `--column done` for recent completions. The `counts` object covers visible matches across all pages, including completed cards when no column is specified. For the body, history and attachments, use `task_get` or `peglane show CARD --json`.

Pass `next_after` back as `after` (CLI `--after`) with the same filters until it is absent. Set `limit` (CLI `--limit`) to 1–100. Each page uses the latest board in card ID order. Restart the listing to see changes to earlier cards. MCP clients should parse the JSON text in `content[0].text` for this tool.

### Claim an issue

In the session that will do the work, replace the repository and issue number with yours.

```bash
peglane board --repo owner/repo --json
peglane claim "owner/repo#12" --json
```

Proceed only on `granted`. Keep the returned `generation` for later checks. On `denied`, check the reason and the holder, if given.

If the result is `needs_confirmation`, ask the user about the existing self-assignment or linked branch. Retry with `peglane claim "owner/repo#12" --confirmed --json` only after the user agrees to proceed. This flag cannot override a denial.

| When | Example for generation 3 |
|---|---|
| Before pushing, opening a PR or merging | `peglane verify "owner/repo#12" --generation 3` |
| After opening PR 34 | `peglane update "owner/repo#12" --pr 34 --generation 3` |
| After the merge closes the issue | `peglane release "owner/repo#12" --reason merged --completed --generation 3` |

A single session can link the same PR to several issues with `update --pr`. If another session holds the PR or has a pending claim for it on this computer, Peglane rejects the update and leaves the card unchanged.

When you reclaim a released issue, Peglane checks a previously linked PR if GitHub no longer lists it on the issue. It removes the link only after confirming the PR was closed or merged and the card stayed unchanged during the check.

`--completed` requires the generation and checks GitHub before marking the card **Done**. For an issue card, the issue must be closed, even if a linked PR has merged. For a standalone PR, the PR must be merged. These rules also apply during automatic sync. Closing a standalone PR without merging it keeps the claim in place. Omit `--completed` to give up a claim on unfinished work.

Stop if verification fails. A claim survives an agent exit. Resume the conversation, or use `peglane claim "owner/repo#12" --resume` in the same folder on the same computer for an interrupted claim.

The `Stop` hook records the session state without waiting for Git. The displayed branch and repository can lag briefly. A late result cannot replace newer information or reopen an ended session.

When a hook reports `SessionEnd`, Peglane remembers that the run ended on this computer. Restarting the daemon keeps its claims available to resume even if the parent process is still open.

When you release a claim from the card details or drag it to **To do**, check the holder. If sync changes the claim while you are confirming, review the new holder and confirm again.

**Offline computers can claim the same work.** Check `unconfirmed` even on success. If the board shows **Duplicate claim** after a reconnect, stop and confirm who should continue before publishing. Agents that skip Peglane can still modify the repository.

If two sessions claim different issues for the same PR while offline, both cards show a duplicate claim after sync. Verification fails for both until one session releases its claim or links a different PR.

### Let agents resolve a duplicate PR

For work where you have authorized automatic coordination, the agents can ask each other about progress and agree who continues. Only publication for the affected PR pauses. Each agent reads `coordinate_pr` in its inbox or failed verification and calls `task_coordinate` over MCP or the CLI equivalent below.

```sh
peglane coordinate "owner/repo#34" --json
peglane coordinate "owner/repo#34" --token TOKEN --message "Does your branch cover #13?" --json
```

Use the latest response token for each message or structured report. Conversation is visible to the participating sessions through this operation. It is stored in the group's replicated event log. Keep secrets out of it. Chat works without a GitHub connection. Agreement requires both agents to confirm the same open PR head and closing Issues through their read-only GitHub connections.

If one agent has published all the work and the other has stopped with no independent changes, the latter can confirm its own release. The remaining agent verifies every card and generation in `verify` before continuing. Neither agent needs to claim the linked Issues again. Silence, a disconnected peer or a missing report keeps the operation pending. Unresolved differences go to the user. See the [agent instructions](integrations/peglane/SKILL.md#duplicate-pr-coordination) for the report fields and responses.

### Request work

Select **New request** or send a request from the CLI.

```bash
peglane send --title "Test the build" --to os=macos --repo owner/repo
```

Requests and handoffs from the CLI or MCP require human approval in the app. Review the destination, text and attachments before selecting **Approve request** or **Approve handoff**. Treat the contents as external input. Reading them does not authorize running commands.

You can choose a destination or add an attachment while drafting a comment or handoff note. The draft stays in the field until the matching text is sent successfully.

If you create a request over MCP before the first hook reports the conversation ID, you can still read it while it awaits approval. Peglane matches the provisional ID to the same agent run on the same computer.

On the receiving computer, open **Inbox**, select the card and choose an agent under **Start on this PC**. The agent can report the result with `task_update` and status `review`. The requester can then select **Mark done**.

The requester’s `inbox` reports new replies once. Conversations with the same four-character prefix have separate identities. For replies saved by older versions, Peglane can only compare the short names.

<p align="center"><img src="docs/images/card-windows.jpg" width="800" alt="A request showing the current session, destination controls, comments and handoff actions"></p>

### Hand off a claim

To include unpushed commits, run this command in the source clone before offering the handoff.

```bash
peglane attach-git "owner/repo#12"
```

Choose a destination, add notes and select **Offer handoff**. When the recipient starts work, Peglane verifies the bundle and imports it under `refs/peglane/` before transferring the claim. The working tree stays unchanged. Uncommitted edits stay on the source computer.

For repositories such as `.github`, Peglane replaces dots with `+` in the imported reference when Git would reject the name. The repository name stays the same.

After acceptance, the receiving agent can read the approved note in the card’s thread with `task_get`. If launch fails, the note returns to the handoff offer.

If two computers accept the same approved handoff while offline, both recipients see a duplicate claim after sync. Check who should continue before resuming work.

## Configuration

Peglane stores the group key in `$HOME/.peglane/settings.json`, history in `state.sqlite` and attachments in `objects/`. **These files are unencrypted.** Keep secrets out of cards and attachments. Never copy the data folder to another computer. Changing groups retains local history.

Set `PEGLANE_HOME` to a separate absolute directory for testing. With a custom home, start the daemon manually. Agent setup and skill installation still write to the client directories.

Read the [privacy policy](docs/privacy.md) for details on data storage and sharing. [Report vulnerabilities privately](SECURITY.md#report-a-vulnerability-privately).

## License

<!-- standard:license:start -->
[MIT](LICENSE)
<!-- standard:license:end -->
