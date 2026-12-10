---
title: Agent support overview
description: What the sidebar shows for Claude Code, Codex, OpenCode, and Cursor, side by side.
---

Claude Code, Codex, OpenCode, Cursor (`cursor-agent`), and agy (the Antigravity CLI) work with the sidebar, but they expose different sets of hooks — so the sidebar's surface area is narrower for Codex, OpenCode, Cursor, and agy than it is for Claude Code.

## Feature support by agent

| Feature                                  | Claude Code | Codex        | OpenCode     | Cursor       | agy | Notes                                                                                                                           |
| ---------------------------------------- | ----------- | ------------ | ------------ | ------------ | ------------ | ------------------------------------------------------------------------------------------------------------------------------- |
| Base status tracking                    | ✓           | ✓            | ✓            | ✓            | ✓ | Covers `running`, `idle`, and `error`; `waiting` and `background` depend on agent-specific hooks                                |
| Prompt text display                      | ✓           | ✓            | ✓            | ✓            | ✓ | Saved from `UserPromptSubmit`                                                                                                   |
| Response text display (`▷ ...`)          | ✓           | ✓            | ✓            | ✓            | ✓ | Populated from the `Stop` payload; Cursor takes it from `afterAgentResponse`; agy reads it from the last `PLANNER_RESPONSE` step of its transcript |
| Background shell state                   | ✓           | —            | —            | —            | — | Claude Bash tools can report `run_in_background`; Codex, OpenCode, and Cursor do not currently document a background Bash flag             |
| Waiting status + wait reason             | ✓           | —            | ✓            | —            | — | OpenCode maps permission prompts to waiting notifications; Claude also has `Notification`, `PermissionDenied`, and `TeammateIdle` |
| API failure reason display               | ✓           | —            | ✓            | ✓ (generic)  | ✓ | `StopFailure` is wired for Claude and OpenCode; Cursor's `stop` only reports `status: error` with no detail; agy sends `Stop` with `terminationReason: ERROR` |
| Permission badge                         | ✓ (`plan` / `edit` / `auto` / `!`) | ✓ (`auto` / `!` only) | — | ✓ (`plan` / `auto` / `!`) | ✓ (`plan` / `edit` / `auto` / `!`) | Codex and Cursor badges are inferred from process arguments (`--force`, `--auto-review`, `--plan`); OpenCode does not expose permission modes; agy badges come from `--mode` / `--dangerously-skip-permissions` |
| Git branch display                       | ✓           | ✓            | ✓            | ✓            | ✓ | Uses the pane `cwd`; Claude updates dynamically via `CwdChanged`                                                                |
| Elapsed time                             | ✓           | ✓            | ✓            | ✓            | ✓ | Since the last prompt                                                                                                            |
| Task progress                            | ✓           | —            | —            | —            | — | Requires Claude's task tools; Codex fires `PostToolUse` only for `Bash`, and OpenCode / Cursor do not surface task progress                  |
| Task lifecycle notifications             | ✓           | ✓ (`Stop` only) | ✓            | ✓ (`Stop`, `StopFailure`) | ✓ (`Stop`, `StopFailure`) | `Stop` desktop notifications fire for all three. `Notification`, `TaskCompleted`, `StopFailure`, and `PermissionDenied` vary.   |
| Sub-agent display                        | ✓           | —            | —            | —            | — | Requires `SubagentStart` / `SubagentStop`; Cursor's `subagentStart` is a permission-gating hook, so it is not wired; agy hooks fired inside sub-agents are ignored for status |
| Activity log                             | ✓           | ✓ (Bash only) | ✓            | ✓            | ✓ | Codex's `PostToolUse` fires only for `Bash`; OpenCode records the tool events the plugin bridge receives; Cursor records every `postToolUse`; agy records every `PostToolUse` with normalised tool names |
| Worktree lifecycle tracking              | ✓           | —            | —            | —            | — | Requires `WorktreeCreate` / `WorktreeRemove`                                                                                     |
