# 0005. Detect local agents independently of their configuration folders

**Accepted · 2026-12-26 · Single-folder selection superseded by [0006](0006-multiple-agent-folders.md)**

## Context

An agent may leave its configuration folder behind after removal. One installation can also serve several profiles, each with its own MCP servers, hooks and skills. A remote computer can run an agent that the local computer lacks.

## Decision

Look for each CLI on the local PATH without running it. The daemon reports availability to the desktop and checks again when the user requests setup or skill installation. Keep remote destinations available.

Save one configuration folder per agent in local Peglane settings. A folder selection changes the destination for future writes. Only the desktop can change the saved selection over IPC. A terminal invocation of `peglane setup` can override it with `CLAUDE_CONFIG_DIR` or `CODEX_HOME`.

## Alternatives

Checking for `.claude` or `.codex` would count leftover settings as an installation. Running each CLI during every board refresh would start external programs without a user action.

## Consequences

A missing custom folder blocks installation until the user selects another folder or restores the default. Previous profiles keep their files. Choosing a destination leaves agent launch settings and active sessions alone.

Revisit this decision if a single action needs to update several profiles or if users need to select executables outside PATH.
