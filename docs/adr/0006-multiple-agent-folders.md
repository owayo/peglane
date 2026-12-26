# 0006. Select several configuration folders per agent

**Accepted · 2026-12-26**

## Context

One executable can serve separate personal and work profiles. Under [0005](0005-local-agent-folders.md), changing the destination each time made it hard to tell which profiles an action would affect. Existing terminal commands must keep their original scope.

## Decision

Keep an ordered list per agent on this computer. A single path retains its original representation. In a list, a null entry stands for the daemon's default. Only the desktop can change the list over IPC. Adding or removing an entry leaves the agent's files untouched.

The desktop sends the displayed paths for one folder or all folders of one agent. The daemon checks the selection against local settings and resolves the executable and folders before writing. A stale list cannot redirect an operation to a different profile. A missing folder blocks bulk setup but leaves other rows usable.

Terminal setup uses the first entry unless the caller overrides it with an environment variable. Launch settings and peer synchronization stay independent of these lists.

## Alternatives

Discovering profiles by scanning the home directory would pick up abandoned configurations and miss custom locations. Always applying setup to every profile would change existing scripts and remove the option to update a single profile.

## Consequences

Users maintain the lists explicitly. Each MCP registration can invoke an external CLI, so a later failure can leave earlier profiles configured. The error identifies the failing folder. Skill installation checks for local edits before copying files and respects shared skill directories.

Revisit this choice if terminal users need named profiles or agent launches need to select a profile.
