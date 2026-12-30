# Peglane privacy policy

Updated December 30, 2026 · [日本語](privacy.ja.md)

Peglane helps you coordinate development work across your own computers. The developer, owayo, does not host your board. Peglane does not send board data or usage analytics to the developer.

## On your computer

Peglane stores cards, comments, attachments, display names, computer identifiers, sync group information and settings in `.peglane` in your home directory by default. If you set `PEGLANE_HOME`, it uses that directory instead. To identify the session working on a task and detect interruptions, the daemon checks running processes, agent session identifiers, working directories, Git repositories and branches.

You can view the board and settings in the app. Your data directory also contains your group key. Protect it with your operating system account and file permissions. Keep the directory private.

## Sync between computers

When you set up a sync group, Peglane discovers peers on your LAN or VPN. Group members exchange cards, comments, imported GitHub data, attachments, computer names, session identifiers and work status over encrypted connections. A Git bundle attached to a handoff can contain source code and commit history.

**Every computer in the group can read a card, even when you address it to a specific computer.** Only give the group key to computers you control. You can pause sync. Copies already delivered to other computers remain there.

## Optional integrations

- When you connect GitHub, Peglane makes read-only requests to GitHub for account, repository, issue and pull request information. Imported cards can share titles and assignee names from private repositories with your group. Peglane does not sync GitHub CLI credentials or personal access tokens. Tokens you enter in Peglane are stored in Windows Credential Manager or macOS Keychain.
- When you configure MCP or hooks, connected clients can read board data and update work status. Receiving a request never launches an agent on its own. Agents you launch may send task details or files to their providers. Review the settings and privacy policies of the services you use.

## Disconnecting and deleting data

Disconnect GitHub in Settings and revoke your token on GitHub if needed. Remove MCP, hook and skill registrations from each client’s configuration when you stop using them.

Uninstalling Peglane leaves board data in place. To remove it, back up any files you need, stop the app and daemon, then delete the data directory on each computer. Check each external service for instructions on deleting data sent to it.

[Report vulnerabilities privately](../SECURITY.md#report-a-vulnerability-privately).

For other questions, contact the developer through [GitHub Issues](https://github.com/owayo/peglane/issues). Posts are public. Omit personal information, group keys, tokens and confidential work.
