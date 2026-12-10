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

/// File name of the OpenCode plugin bridge, both in
/// the repository's `opencode/` folder and in OpenCode's global plugin
/// directory. It is kept out of `.opencode/plugins/` so OpenCode does not
/// load it a second time as a project plugin when run inside this repo.
const OPENCODE_PLUGIN_FILE: &str = "tmux-agent-sidebar.js";

/// The bundled plugin bridge, located next to `hook.sh`.
fn opencode_plugin_source(hook_script: &str) -> Option<PathBuf> {
    Some(
        Path::new(hook_script)
            .parent()?
            .join("opencode")
            .join(OPENCODE_PLUGIN_FILE),
    )
}

/// Where OpenCode looks for global plugins:
/// `$XDG_CONFIG_HOME/opencode/plugins/` (default `~/.config`).
fn opencode_plugin_dest() -> Option<PathBuf> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(
        config_home
            .join("opencode/plugins")
            .join(OPENCODE_PLUGIN_FILE),
    )
}

/// OpenCode 2 runs plugins in a server shared by every pane unless started
/// with `--standalone`, and the bridge needs a server per pane.
const OPENCODE_STANDALONE_NOTE: &str = "Start opencode with `--standalone` (e.g. alias opencode='opencode --standalone') \
     so the sidebar can tell which pane each session runs in. Requires OpenCode 2.5+.";

/// What `link_opencode_plugin` did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PluginLink {
    /// `dest` already resolves to `source`; nothing was touched.
    AlreadyLinked,
    /// `dest` did not exist and a symlink was created.
    Linked,
    /// `dest` pointed elsewhere (a stale symlink, or a copied file that was
    /// moved to `<dest>.bak`) and was replaced with a symlink.
    Replaced,
}

/// Point `dest` at `source` with a symlink, so OpenCode loads the bundled
/// plugin and picks up updates to it. Only this one file is touched, so
/// other plugins in the directory stay as they are. The link is swapped in
/// atomically.
pub(crate) fn link_opencode_plugin(source: &Path, dest: &Path) -> Result<PluginLink, String> {
    if !source.is_file() {
        return Err(format!("plugin file not found at {}", source.display()));
    }
    let err = |e: io::Error| format!("{}: {e}", dest.display());
    let outcome = match std::fs::symlink_metadata(dest) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => PluginLink::Linked,
        Err(e) => return Err(err(e)),
        Ok(meta) if meta.is_dir() => {
            return Err(format!(
                "{} is a directory; remove it first",
                dest.display()
            ));
        }
        Ok(meta) => {
            let same = std::fs::canonicalize(dest)
                .ok()
                .is_some_and(|d| std::fs::canonicalize(source).ok() == Some(d));
            if same && meta.file_type().is_symlink() {
                return Ok(PluginLink::AlreadyLinked);
            }
            if !meta.file_type().is_symlink() {
                let mut backup = dest.as_os_str().to_owned();
                backup.push(".bak");
                std::fs::copy(dest, &backup).map_err(err)?;
            }
            PluginLink::Replaced
        }
    };
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(err)?;
    }
    let temporary = dest.with_file_name(format!(
        ".{OPENCODE_PLUGIN_FILE}.sidebar-{}.tmp",
        std::process::id()
    ));
    let result = std::os::unix::fs::symlink(source, &temporary)
        .and_then(|()| std::fs::rename(&temporary, dest));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(err)?;
    Ok(outcome)
}

/// Entry point for `setup opencode --install`.
pub(crate) fn cmd_install_opencode(hook_script: &str) -> i32 {
    let (Some(source), Some(dest)) = (opencode_plugin_source(hook_script), opencode_plugin_dest())
    else {
        eprintln!("error: cannot locate the OpenCode plugin directory (is $HOME set?)");
        return 1;
    };
    match link_opencode_plugin(&source, &dest) {
        Ok(PluginLink::AlreadyLinked) => {
            eprintln!("opencode plugin already linked at {}", dest.display());
            eprintln!("{OPENCODE_STANDALONE_NOTE}");
            0
        }
        Ok(outcome) => {
            let verb = if outcome == PluginLink::Linked {
                "Linked"
            } else {
                "Replaced"
            };
            eprintln!(
                "{verb} {} -> {}\nRestart opencode to pick up the change.",
                dest.display(),
                source.display()
            );
            eprintln!("{OPENCODE_STANDALONE_NOTE}");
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
