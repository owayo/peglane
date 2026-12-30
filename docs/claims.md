# Managing issue claims with the CLI and MCP

[日本語](claims.ja.md) · [Back to Peglane](../README.md#usage)

## Browse the board

`board_list` and `peglane board --json` return up to 50 active card summaries by default. Use `column: "done"` or `--column done` for recent completions. The `counts` object covers visible matches across all pages, including completed cards when no column is specified. For the body, history and attachments, use `task_get` or `peglane show CARD --json`.

Pass `next_after` back as `after` (CLI `--after`) with the same filters until it is absent. Set `limit` (CLI `--limit`) to 1–100. Each page uses the latest board in card ID order. Restart the listing to see changes to earlier cards. MCP clients should parse the JSON text in `content[0].text` for this tool.

## Verify a claim and report the result

When you [claim an issue](../README.md#claim-an-issue), keep the `generation` returned with `granted`. These examples assume your session received generation `3` for `owner/repo#12` and opened PR 34. Substitute your own values.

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

## Let agents resolve a duplicate PR

For work where you have authorized automatic coordination, the agents can ask each other about progress and agree who continues. Only publication for the affected PR pauses. Each agent reads `coordinate_pr` in its inbox or failed verification and calls `task_coordinate` over MCP or the CLI equivalent below.

```bash
peglane coordinate "owner/repo#34" --json
peglane coordinate "owner/repo#34" --token TOKEN --message "Does your branch cover #13?" --json
```

Use the latest response token for each message or structured report. Conversation is visible to the participating sessions through this operation. It is stored in the group's replicated event log. Keep secrets out of it. Chat works without a GitHub connection. Agreement requires both agents to confirm the same open PR head and closing Issues through their read-only GitHub connections.

If one agent has published all the work and the other has stopped with no independent changes, the latter can confirm its own release. The remaining agent verifies every card and generation in `verify` before continuing. Neither agent needs to claim the linked Issues again. Silence, a disconnected peer or a missing report keeps the operation pending. Unresolved differences go to the user. See the [agent instructions](../integrations/peglane/SKILL.md#duplicate-pr-coordination) for the report fields and responses.

## MCP requests and troubleshooting

MCP answers `ping` and `tools/list` while registering the session or waiting for a tool. After registration, up to four reads run concurrently. Changes run one at a time in arrival order. Match replies by request ID. To see the result of a change, wait for its reply before reading.

Each queue holds eight waiting calls. Retry later if the bridge returns `-32000`. Cancelling a queued call skips it. Cancelling a running read drops its reply. A change already in progress still returns its outcome.

To diagnose a slow `peglane status`, start the daemon with `PEGLANE_TRACE_STATUS=1` in its environment. For `whoami` requests, including MCP registration, the daemon writes a local sequence number, elapsed microseconds and stage names to standard error. Follow the same `seq` from `Received` through `ResolvingSession`, `WaitingForState` and `WritingReply` to `ReplyWritten` or `WriteFailed`. Tracing omits request contents and drops entries if its queue fills. Restart the daemon without the variable to turn it off.

Board and inbox queries read a consistent snapshot. Other sessions can check ownership while the daemon loads the cards.

If `status`, `board`, `inbox` or `verify` cannot acquire a lock within one second, the daemon reports that ownership is unknown. Retry before continuing. This limit applies to each lock attempt, so the entire request can take longer.

If the conversation ID arrives after a duplicate claim, the session still gets the warning in its inbox and on the next prompt.
