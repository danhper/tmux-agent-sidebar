---
title: OpenCode setup
description: Link the bundled OpenCode plugin bridge with one command.
---

OpenCode uses the bundled plugin bridge. Once you make the plugin visible to
OpenCode, the sidebar can receive its events automatically.

## Quick install

```sh
~/.tmux/plugins/tmux-agent-sidebar/target/release/tmux-agent-sidebar setup opencode --install
```

This symlinks the plugin **file** (not the directory) into OpenCode's global
plugin directory, `~/.config/opencode/plugins/` (or
`$XDG_CONFIG_HOME/opencode/plugins/` when set), creating it if needed. Linking
the single file lets the bridge coexist with any other plugins you have
installed. Running it again is a no-op; a stale link to an old checkout is
repointed, and a copied plugin file is saved as `tmux-agent-sidebar.js.bak`
before being replaced.

Restart OpenCode afterwards so it discovers the new bridge.

## Manual setup

Create OpenCode's global plugin directory if it does not already exist, then
symlink the plugin file into it:

```sh
mkdir -p ~/.config/opencode/plugins
ln -sf ~/.tmux/plugins/tmux-agent-sidebar/.opencode/plugins/tmux-agent-sidebar.js \
  ~/.config/opencode/plugins/tmux-agent-sidebar.js
```

If you keep `tmux-agent-sidebar` in a different path, point the symlink at
that copy instead. Restart OpenCode after adding the plugin.
