---
title: agy
description: What the sidebar shows for agy (Google's Antigravity CLI) panes, and what is not available due to the agy hook schema.
---

agy (Google's Antigravity CLI) fires hooks from `~/.gemini/config/hooks.json`.
Only the observation hooks are wired. `PreToolUse` requires a decision verdict
on stdout, so it is deliberately not registered; every agy hook invocation
answers `{}` on stdout, as agy's protocol requires.

## What you get

### Status and prompts

- Live status from `SessionStart` / `PreInvocation` / `Stop`
- Persisted conversation titles read from `~/.gemini/antigravity-cli/conversation_summaries.db`
- Prompt text from `PreInvocation` (`lastUserInput`). Only the first model call of a turn (`invocationNum == 0`) is treated as a prompt submission
- Response preview (`▷ …`) read from the last `PLANNER_RESPONSE` step of agy's transcript (`transcriptPath`)
- Elapsed time since the last prompt

### Git

- Branch display from the pane's working directory
- PR number (needs `gh` CLI)

### Permission badges

Inferred from the `agy` process arguments:

- `!` — `--dangerously-skip-permissions`
- `plan` — `--mode plan`
- `auto` — `--mode auto`
- `edit` — `--mode accept-edits`

### Notifications

- `stop` — the assistant finished responding.
- `stop_failure` — `Stop` fired with `terminationReason: ERROR`; the sidebar shows the API error reason.

### Activity log

- Every `PostToolUse` event (matcher `*`). Tool names are normalised:
  `run_command` is shown as `Bash`, `read_file` / `view_file` as `Read`,
  `edit_file` / `replace_file_content` / `multi_replace_file_content` as `Edit`,
  `write_file` / `write_to_file` as `Write`, `grep_search` as `Grep`,
  `find_by_name` as `Glob`, `search_web` as `WebSearch`, `read_url_content` as
  `WebFetch`, `ask_question` as `AskUserQuestion`, `invoke_subagent` as `Agent`,
  `send_message` as `SendMessage`, and `call_mcp_tool` as
  `mcp__<server>__<tool>`. Other tools keep their name.

## What is not available

| Feature                      | Why                                                                                                                              |
| ---------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| Waiting status + wait reason | agy has no notification hook, so permission prompts are not visible to the sidebar                                               |
| Session-end cleanup          | agy has no session-end hook; stale pane state is swept once the pane falls back to a shell                                       |
| Sub-agent tree               | Hooks fired inside agy sub-agents (`conversationId != rootConversationId`) are ignored for status, though their tool calls are still logged |
| Task progress counter        | agy has no task-list hook                                                                                                        |
| Worktree lifecycle tracking  | agy does not emit worktree create / remove hooks                                                                                 |

## Known limitations

If a third-party `Stop` hook forces agy to continue after `Stop`, the pane shows
idle until the next turn, because later `PreInvocation` calls within a turn are
ignored.

## Setup

Wire the hooks from inside an agy pane — see [agy setup](/tmux-agent-sidebar/getting-started/agy/).
