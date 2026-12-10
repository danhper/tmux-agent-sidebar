//! `setup <agent> --install`: merge the sidebar's hooks into the agent's
//! config file in place, instead of printing a snippet for the user to
//! paste.
//!
//! The merge is additive and idempotent: only hooks that `missing_hooks`
//! reports as absent are added, every other key and hook is left as is,
//! and a second run is a no-op. The previous file is kept next to it as
//! `<file>.bak` and the new one is written atomically.

use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    build_agent_snippet, collect_specs_for_agent, config_path_for_agent, missing_hooks,
    normalize_hook_spec,
};
use crate::adapter::agy::AgyAdapter;

/// Return `config` with the sidebar's hooks for `agent` merged in, plus
/// the number of hook entries that were added (0 when already installed).
///
/// `Value::Null` (missing file) is treated as an empty document.
pub(crate) fn merge_hooks(
    agent: &str,
    config: Value,
    hook_script: &str,
) -> Result<(Value, usize), String> {
    let snippet = build_agent_snippet(agent, hook_script)
        .ok_or_else(|| format!("unknown agent '{agent}'"))?;
    let mut config = match config {
        Value::Null => Value::Object(serde_json::Map::new()),
        Value::Object(_) => config,
        _ => return Err("config file must contain a JSON object".to_string()),
    };
    if missing_hooks(agent, &config, hook_script).is_empty() {
        return Ok((config, 0));
    }
    let root = config.as_object_mut().expect("checked above");

    if agent == "agy" {
        // agy keys handlers by hook name; the sidebar owns its group, so
        // (re)writing it repairs stale hook.sh paths or disabled groups.
        // Skip any trigger already satisfied in another enabled hook group
        // so we never register duplicate firings.
        let mut others = root.clone();
        others.remove(AgyAdapter::HOOK_NAME);
        let present_elsewhere: std::collections::HashSet<_> =
            collect_specs_for_agent(agent, &Value::Object(others))
                .into_iter()
                .map(normalize_hook_spec)
                .collect();
        let wanted = snippet[AgyAdapter::HOOK_NAME]
            .as_object()
            .expect("agy snippet has hook group");
        let mut group = serde_json::Map::new();
        let mut added = 0;
        for (trigger, entries) in wanted {
            let mut kept = Vec::new();
            for entry in entries.as_array().into_iter().flatten() {
                let probe = serde_json::json!({
                    AgyAdapter::HOOK_NAME: { trigger: [entry] }
                });
                let already_elsewhere = collect_specs_for_agent(agent, &probe)
                    .into_iter()
                    .map(normalize_hook_spec)
                    .all(|spec| present_elsewhere.contains(&spec));
                if !already_elsewhere {
                    kept.push(entry.clone());
                    added += 1;
                }
            }
            if !kept.is_empty() {
                group.insert(trigger.clone(), Value::Array(kept));
            }
        }
        root.insert(AgyAdapter::HOOK_NAME.to_string(), Value::Object(group));
        return Ok((config, added));
    }

    if root.get("hooks").is_some_and(|h| !h.is_object()) {
        return Err("\"hooks\" must be a JSON object".to_string());
    }
    if let Some(version) = snippet.get("version") {
        root.entry("version").or_insert_with(|| version.clone());
    }

    let present: std::collections::HashSet<_> =
        collect_specs_for_agent(agent, &Value::Object(root.clone()))
            .into_iter()
            .map(normalize_hook_spec)
            .collect();
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .expect("checked above");

    let mut added = 0;
    let wanted = snippet["hooks"].as_object().expect("snippet has hooks");
    for (trigger, entries) in wanted {
        for entry in entries.as_array().into_iter().flatten() {
            let probe = serde_json::json!({ "hooks": { trigger: [entry] } });
            let already = collect_specs_for_agent(agent, &probe)
                .into_iter()
                .map(normalize_hook_spec)
                .all(|spec| present.contains(&spec));
            if already {
                continue;
            }
            let list = hooks
                .entry(trigger.clone())
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(list) = list.as_array_mut() else {
                return Err(format!("\"hooks.{trigger}\" must be a JSON array"));
            };
            list.push(entry.clone());
            added += 1;
        }
    }
    Ok((config, added))
}

/// Set `[features] codex_hooks = true` in a Codex `config.toml`, keeping
/// comments and formatting. Codex ignores `hooks.json` without it.
pub(crate) fn enable_codex_hooks(config: &str) -> Result<String, String> {
    let mut doc = config
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| e.to_string())?;
    if doc
        .get("features")
        .is_some_and(|t| t.as_table_like().is_none())
    {
        return Err("features must be a table".into());
    }
    if doc
        .get("features")
        .and_then(|t| t.get("codex_hooks"))
        .and_then(toml_edit::Item::as_bool)
        == Some(true)
    {
        return Ok(config.to_string());
    }
    if doc.get("features").is_none() {
        doc["features"] = toml_edit::table();
    }
    doc["features"]["codex_hooks"] = toml_edit::value(true);
    Ok(doc.to_string())
}

/// Atomically replace `path` with `updated`, keeping its permissions.
/// Fails without writing when the file changed since it was read as
/// `original` (`""` for a file that did not exist).
pub(crate) fn replace_file(path: &Path, original: &str, updated: &str) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("config path has no file name"))?
        .to_string_lossy();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_file_name(format!(".{name}.sidebar-{}.tmp", std::process::id()));
    let result = (|| -> io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)?;
        if let Ok(metadata) = std::fs::metadata(path) {
            file.set_permissions(metadata.permissions())?;
        }
        file.write_all(updated.as_bytes())?;
        file.sync_all()?;
        if std::fs::read_to_string(path).unwrap_or_default() != original {
            return Err(io::Error::other(format!(
                "{} changed during setup; retry",
                path.display()
            )));
        }
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn read_optional(path: &Path) -> io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// Write `updated` over `path`, first copying the current contents (if
/// any) to `<path>.bak`.
fn write_with_backup(path: &Path, original: &str, updated: &str) -> io::Result<()> {
    if !original.is_empty() {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".bak");
        std::fs::write(&backup, original)?;
    }
    replace_file(path, original, updated)
}

/// Merge the hooks for `agent` into the JSON config at `path`. Returns
/// the number of hook entries added.
pub(crate) fn install_into(agent: &str, path: &Path, hook_script: &str) -> Result<usize, String> {
    let original = read_optional(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let config = if original.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&original)
            .map_err(|e| format!("{} is not valid JSON ({e}); fix it first", path.display()))?
    };
    let (merged, added) =
        merge_hooks(agent, config, hook_script).map_err(|e| format!("{}: {e}", path.display()))?;
    if added > 0 {
        let mut text = serde_json::to_string_pretty(&merged).map_err(|e| e.to_string())?;
        text.push('\n');
        write_with_backup(path, &original, &text)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(added)
}

fn install_codex_feature_flag() -> Result<Option<std::path::PathBuf>, String> {
    let home = crate::codex_daemon::codex_home().ok_or("cannot find Codex home")?;
    let path = home.join("config.toml");
    let original = read_optional(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let updated = enable_codex_hooks(&original).map_err(|e| format!("{}: {e}", path.display()))?;
    if updated == original {
        return Ok(None);
    }
    write_with_backup(&path, &original, &updated)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(path))
}

/// Entry point for `setup <agent> --install`. Prints progress to stderr
/// and returns the process exit code.
pub(crate) fn cmd_install(agent: &str, hook_script: &str) -> i32 {
    if agent == "claude" {
        eprintln!(
            "Claude Code gets its hooks from the tmux-agent-sidebar plugin, not settings.json. \
             Inside Claude Code run:\n  \
             /plugin marketplace add ~/.tmux/plugins/tmux-agent-sidebar\n  \
             /plugin install tmux-agent-sidebar@hiroppy"
        );
        return 2;
    }
    let Some(path) = config_path_for_agent(agent) else {
        eprintln!("error: cannot locate the {agent} config file (is $HOME set?)");
        return 1;
    };
    let result = install_into(agent, &path, hook_script).and_then(|added| {
        let flag = if agent == "codex" {
            install_codex_feature_flag()?
        } else {
            None
        };
        Ok((added, flag))
    });
    match result {
        Ok((added, flag)) => {
            if added == 0 {
                eprintln!("{agent} hooks already installed in {}", path.display());
            } else {
                eprintln!("Added {added} {agent} hook(s) to {}", path.display());
            }
            if let Some(flag) = &flag {
                eprintln!("Enabled [features] codex_hooks in {}", flag.display());
            }
            if added > 0 || flag.is_some() {
                eprintln!("Restart {agent} to pick up the change.");
            }
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// The OpenCode plugin bridge's folder, relative to the plugin root.
/// OpenCode's terminal UI loads the `tui.js` of each folder in its
/// `plugins/` directory, so the bridge is a folder holding `tui.js`. It is
/// kept out of `.opencode/plugins/` so OpenCode does not load it as a
/// project plugin when run inside this repo.
const OPENCODE_PLUGIN_DIR: &str = "opencode/tmux-agent-sidebar";

/// Name of the link in OpenCode's `plugins/` directory.
const OPENCODE_PLUGIN_LINK: &str = "tmux-agent-sidebar";

/// The server-plugin link or copy older installs put in OpenCode's
/// `plugins/` directory.
const OPENCODE_LEGACY_PLUGIN_FILE: &str = "tmux-agent-sidebar.js";

/// The bundled plugin folder, located next to `hook.sh`.
fn opencode_plugin_source(hook_script: &str) -> Option<PathBuf> {
    Some(Path::new(hook_script).parent()?.join(OPENCODE_PLUGIN_DIR))
}

/// OpenCode's config folder: `$XDG_CONFIG_HOME/opencode` (default
/// `~/.config/opencode`).
fn opencode_config_dir() -> Option<PathBuf> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config_home.join("opencode"))
}

/// Prefix an I/O error with the path it concerns.
fn io_err(path: &Path) -> impl Fn(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

/// What `install_opencode_into` did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct OpenCodeInstall {
    /// The plugin link was created or repointed.
    pub linked: bool,
    /// A server-plugin copy from an older install was removed (a symlink)
    /// or moved aside to `.bak` (a file).
    pub removed_legacy: Option<PathBuf>,
}

/// Link `<config_dir>/plugins/tmux-agent-sidebar` to the bundled plugin
/// folder `source`, and remove the server-plugin copy older installs left
/// in `plugins/`. Other plugins are not touched. The link is swapped in
/// atomically; a stale link (another checkout) is repointed.
pub(crate) fn install_opencode_into(
    config_dir: &Path,
    source: &Path,
) -> Result<OpenCodeInstall, String> {
    if !source.join("tui.js").is_file() {
        return Err(format!(
            "plugin not found at {}",
            source.join("tui.js").display()
        ));
    }
    let plugins = config_dir.join("plugins");
    let dest = plugins.join(OPENCODE_PLUGIN_LINK);

    let linked = match std::fs::symlink_metadata(&dest) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(e) => return Err(io_err(&dest)(e)),
        Ok(meta) if meta.file_type().is_symlink() => {
            let current = std::fs::canonicalize(&dest).ok();
            current.is_none() || current != std::fs::canonicalize(source).ok()
        }
        Ok(_) => {
            // A real folder or file here may be the user's own; a `.bak`
            // copy would itself be loaded as a plugin, so stop instead.
            return Err(format!(
                "{} exists and is not a link; remove it, then rerun",
                dest.display()
            ));
        }
    };
    if linked {
        std::fs::create_dir_all(&plugins).map_err(io_err(&plugins))?;
        let temporary = plugins.join(format!(
            ".{OPENCODE_PLUGIN_LINK}.sidebar-{}.tmp",
            std::process::id()
        ));
        let result = std::os::unix::fs::symlink(source, &temporary)
            .and_then(|()| std::fs::rename(&temporary, &dest));
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result.map_err(io_err(&dest))?;
    }

    let legacy = plugins.join(OPENCODE_LEGACY_PLUGIN_FILE);
    let removed_legacy = match std::fs::symlink_metadata(&legacy) {
        Ok(meta) if meta.file_type().is_symlink() => {
            std::fs::remove_file(&legacy).map_err(io_err(&legacy))?;
            Some(legacy)
        }
        Ok(meta) if meta.is_file() => {
            let mut backup = legacy.as_os_str().to_owned();
            backup.push(".bak");
            std::fs::rename(&legacy, &backup).map_err(io_err(&legacy))?;
            Some(legacy)
        }
        _ => None,
    };
    Ok(OpenCodeInstall {
        linked,
        removed_legacy,
    })
}

/// Entry point for `setup opencode --install`.
pub(crate) fn cmd_install_opencode(hook_script: &str) -> i32 {
    let (Some(source), Some(config_dir)) =
        (opencode_plugin_source(hook_script), opencode_config_dir())
    else {
        eprintln!("error: cannot locate the OpenCode config folder (is $HOME set?)");
        return 1;
    };
    match install_opencode_into(&config_dir, &source) {
        Ok(outcome) => {
            let dest = config_dir.join("plugins").join(OPENCODE_PLUGIN_LINK);
            if outcome.linked {
                eprintln!("Linked {} -> {}", dest.display(), source.display());
            } else {
                eprintln!("opencode plugin already linked at {}", dest.display());
            }
            if let Some(legacy) = &outcome.removed_legacy {
                eprintln!("Removed the old server plugin at {}", legacy.display());
            }
            if outcome.linked || outcome.removed_legacy.is_some() {
                eprintln!("Restart opencode to pick up the change. Requires OpenCode 2.5+.");
            }
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests;
