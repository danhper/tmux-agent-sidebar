---
title: agy setup
description: Wire up the agy (Antigravity CLI) hooks from inside an agy pane.
---

agy registers hooks through the same one-command install as Codex and Cursor. The
hooks land in `~/.gemini/config/hooks.json`, agy's global config directory, as a
named hook group called `tmux-agent-sidebar`, so they sit alongside any other
hook groups you already have.

## Quick install

```sh
~/.tmux/plugins/tmux-agent-sidebar/target/release/tmux-agent-sidebar setup agy --install
```

This adds the `tmux-agent-sidebar` hook group to `~/.gemini/config/hooks.json`
(creating the file if needed), leaves your other hook groups untouched, and
keeps the previous file as `hooks.json.bak`. Running it again is a no-op.
Restart `agy` afterwards.

## From the sidebar

1. Open an `agy` pane in tmux and focus it.
2. Press `prefix + e` to toggle the sidebar. A yellow `ⓘ` badge appears in the top row when required hooks are missing. The check only runs when `agy` is on your `$PATH`.
3. Click `ⓘ`, then click `[copy]` next to `agy` in the Notices popup.
4. Switch back to the agy pane and paste. agy runs `tmux-agent-sidebar setup agy --install`, which merges the hooks into `~/.gemini/config/hooks.json`.
5. Restart `agy` so it picks up the new hooks.

## Manual setup

If you prefer to edit the file yourself, print the snippet without `--install` and merge it:

```sh
~/.tmux/plugins/tmux-agent-sidebar/target/release/tmux-agent-sidebar setup agy
```

The output is a document with a single top-level key, `"tmux-agent-sidebar"`,
which is a named hook group. Merge it into `~/.gemini/config/hooks.json`
alongside your other hook groups, then restart agy.
