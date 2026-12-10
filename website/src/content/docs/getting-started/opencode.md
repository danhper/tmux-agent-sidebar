---
title: OpenCode setup
description: Link the bundled OpenCode plugin bridge with one command.
---

OpenCode uses the bundled plugin bridge, which needs OpenCode 2.5 or later.
It runs inside each OpenCode terminal UI, so every tmux pane reports its own
sessions, even though `opencode` instances share one background server by
default.

A pane reports the session it shows. If you switch to another session or tab
while one is still running, the pane keeps reporting the running one until it
finishes, then follows the session on screen. Sessions with no terminal UI
showing them (for example `opencode run` or the web UI) do not appear.

## Quick install

```sh
~/.tmux/plugins/tmux-agent-sidebar/target/release/tmux-agent-sidebar setup opencode --install
```

This symlinks the plugin folder, `opencode/tmux-agent-sidebar/`, into
OpenCode's global plugin directory, `~/.config/opencode/plugins/` (or
`$XDG_CONFIG_HOME/opencode/plugins/` when set), creating it if needed. Your
other plugins are left untouched. Running it again is a no-op; a link to
another checkout is repointed, and the `tmux-agent-sidebar.js` server plugin
older versions installed is removed.

Restart OpenCode afterwards so it loads the plugin.

## Manual setup

Symlink the plugin **folder** into OpenCode's global plugin directory:

```sh
mkdir -p ~/.config/opencode/plugins
ln -sfn ~/.tmux/plugins/tmux-agent-sidebar/opencode/tmux-agent-sidebar \
  ~/.config/opencode/plugins/tmux-agent-sidebar
```

If you keep `tmux-agent-sidebar` in a different path, point the symlink at
that copy instead, then restart OpenCode.
