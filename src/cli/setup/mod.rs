//! `setup` subcommand — prints required hooks and ready-to-paste config
//! snippets for Claude Code, Codex, Cursor, and agy as JSON on stdout. Pure
//! generator: reads only the adapter `HOOK_REGISTRATIONS` tables, never the
//! user's config files.

use std::path::PathBuf;

use crate::adapter::HookRegistration;
use crate::adapter::agy::AgyAdapter;
use crate::adapter::claude::ClaudeAdapter;
use crate::adapter::codex::CodexAdapter;
use crate::adapter::cursor::CursorAdapter;

#[allow(dead_code)]
const _CLAUDE_TABLE_REACHABLE: &[HookRegistration] = ClaudeAdapter::HOOK_REGISTRATIONS;
#[allow(dead_code)]
const _CODEX_TABLE_REACHABLE: &[HookRegistration] = CodexAdapter::HOOK_REGISTRATIONS;
#[allow(dead_code)]
const _CURSOR_TABLE_REACHABLE: &[HookRegistration] = CursorAdapter::HOOK_REGISTRATIONS;
#[allow(dead_code)]
const _AGY_TABLE_REACHABLE: &[HookRegistration] = AgyAdapter::HOOK_REGISTRATIONS;

/// POSIX-quote a string for safe use as a single shell argument.
///
/// Fast path: when the string consists only of characters that bash does
/// not interpret specially, it is returned as-is. This matters for the
/// common case (`/Users/alice/.../hook.sh`) because aggressive quoting
/// would suppress tilde expansion on the fallback path
/// `~/.tmux/plugins/tmux-agent-sidebar/hook.sh` and break the emitted
/// hook commands. This mirrors Python's `shlex.quote` behaviour.
///
/// Slow path: wrap the value in single quotes and escape any internal
/// single quotes as `'\''`. Safe for paths containing spaces, `$`, `;`,
/// backticks, and other shell metacharacters.
pub(crate) fn shell_quote(s: &str) -> String {
    fn is_safe(c: char) -> bool {
        c.is_ascii_alphanumeric()
            || matches!(c, '/' | '-' | '_' | '.' | '~' | '+' | '=' | ',' | '@' | ':')
    }
    if !s.is_empty() && s.chars().all(is_safe) {
        return s.to_string();
    }

    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Build the `bash <hook_script> <agent> <event>` command string with
/// proper POSIX quoting so arbitrary installation paths are safe.
fn format_hook_command(hook_script: &str, agent: &str, event: &str) -> String {
    format!("bash {} {} {}", shell_quote(hook_script), agent, event)
}

/// Build the ready-to-paste JSON block for a single agent. Returns `None`
/// for unknown agent names.
///
/// Claude and Codex share the `settings.json` shape
/// (`{ "hooks": { Trigger: [ { matcher, hooks: [ { type, command } ] } ] } }`);
/// Cursor uses its own `hooks.json` shape
/// (`{ "version": 1, "hooks": { trigger: [ { command } ] } }`);
/// agy groups handlers under a hook name
/// (`{ "tmux-agent-sidebar": { Trigger: [...] } }`).
///
/// Reads **only** from the adapter's `HOOK_REGISTRATIONS` table and
/// `AgentEventKind::external_name()` — no hook identity is duplicated here.
pub(crate) fn build_agent_snippet(agent: &str, hook_script: &str) -> Option<serde_json::Value> {
    match agent {
        "claude" => Some(build_settings_snippet(
            agent,
            ClaudeAdapter::HOOK_REGISTRATIONS,
            hook_script,
        )),
        "codex" => Some(build_settings_snippet(
            agent,
            CodexAdapter::HOOK_REGISTRATIONS,
            hook_script,
        )),
        "cursor" => Some(build_cursor_snippet(
            agent,
            CursorAdapter::HOOK_REGISTRATIONS,
            hook_script,
        )),
        "agy" => Some(build_agy_snippet(
            agent,
            AgyAdapter::HOOK_REGISTRATIONS,
            hook_script,
        )),
        _ => None,
    }
}

/// Claude / Codex `settings.json` shape. When `HookRegistration.matcher` is
/// `None`, the snippet uses the empty string `""` (matching Claude/Codex's
/// "any tool" convention).
fn build_settings_snippet(
    agent: &str,
    table: &[HookRegistration],
    hook_script: &str,
) -> serde_json::Value {
    let mut hooks = serde_json::Map::new();
    for reg in table {
        let matcher = reg.matcher.unwrap_or("");
        let command = format_hook_command(hook_script, agent, reg.kind.external_name());
        let entry = serde_json::json!({
            "matcher": matcher,
            "hooks": [
                { "type": "command", "command": command }
            ],
        });
        let arr = hooks
            .entry(reg.trigger.to_string())
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            .as_array_mut()
            .expect("trigger entry must be an array");
        arr.push(entry);
    }

    serde_json::json!({ "hooks": serde_json::Value::Object(hooks) })
}

/// Cursor `~/.cursor/hooks.json` shape: a required `"version": 1` and a
/// `hooks` object keyed by camelCase event name whose entries carry the
/// `command` directly (Cursor defaults `type` to `command`). A matcher is
/// only emitted when the registration declares one.
fn build_cursor_snippet(
    agent: &str,
    table: &[HookRegistration],
    hook_script: &str,
) -> serde_json::Value {
    let mut hooks = serde_json::Map::new();
    for reg in table {
        let command = format_hook_command(hook_script, agent, reg.kind.external_name());
        let mut entry = serde_json::Map::new();
        entry.insert("command".to_string(), serde_json::Value::String(command));
        if let Some(matcher) = reg.matcher {
            entry.insert(
                "matcher".to_string(),
                serde_json::Value::String(matcher.to_string()),
            );
        }
        let arr = hooks
            .entry(reg.trigger.to_string())
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            .as_array_mut()
            .expect("trigger entry must be an array");
        arr.push(serde_json::Value::Object(entry));
    }

    serde_json::json!({
        "version": 1,
        "hooks": serde_json::Value::Object(hooks),
    })
}

/// Timeout (seconds) for agy hook handlers. agy runs hooks synchronously
/// and blocks the agent loop on them; the sidebar's handlers return in
/// milliseconds, so a short ceiling keeps a wedged tmux from stalling it.
const AGY_HOOK_TIMEOUT_SECS: u64 = 10;

/// agy `~/.gemini/config/hooks.json` shape: top-level keys are hook
/// *names*, each holding per-trigger handler lists. Lifecycle triggers
/// take a flat list of handlers; tool triggers wrap handlers in a
/// `{ matcher, hooks }` group.
fn build_agy_snippet(
    agent: &str,
    table: &[HookRegistration],
    hook_script: &str,
) -> serde_json::Value {
    let mut triggers = serde_json::Map::new();
    for reg in table {
        let handler = serde_json::json!({
            "type": "command",
            "command": format_hook_command(hook_script, agent, reg.kind.external_name()),
            "timeout": AGY_HOOK_TIMEOUT_SECS,
        });
        let entry = if AgyAdapter::is_flat_trigger(reg.trigger) {
            handler
        } else {
            serde_json::json!({
                "matcher": reg.matcher.unwrap_or("*"),
                "hooks": [handler],
            })
        };
        triggers
            .entry(reg.trigger.to_string())
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            .as_array_mut()
            .expect("trigger entry must be an array")
            .push(entry);
    }
    serde_json::json!({ AgyAdapter::HOOK_NAME: serde_json::Value::Object(triggers) })
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct HookSpec {
    trigger: String,
    matcher: String,
    command: String,
}

#[allow(dead_code)]
fn normalize_matcher(value: Option<&serde_json::Value>) -> String {
    value.and_then(|v| v.as_str()).unwrap_or("").to_string()
}

#[allow(dead_code)]
fn collect_hook_specs(config: &serde_json::Value) -> Vec<HookSpec> {
    let Some(hooks) = config.get("hooks").and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };

    let mut specs = Vec::new();
    for (trigger, entries) in hooks {
        let Some(entries) = entries.as_array() else {
            continue;
        };
        for entry in entries {
            let matcher = normalize_matcher(entry.get("matcher"));
            // Cursor `hooks.json` entries carry the command inline
            // (`{ "command": "...", "type"?: "command" }`) instead of a
            // nested `hooks` array.
            if let Some(command) = entry.get("command").and_then(serde_json::Value::as_str) {
                let is_command = entry
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|t| t == "command");
                if is_command {
                    specs.push(HookSpec {
                        trigger: trigger.clone(),
                        matcher,
                        command: command.to_string(),
                    });
                }
                continue;
            }
            let Some(actions) = entry.get("hooks").and_then(serde_json::Value::as_array) else {
                continue;
            };
            for action in actions {
                if action.get("type").and_then(serde_json::Value::as_str) != Some("command") {
                    continue;
                }
                let command = action
                    .get("command")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                specs.push(HookSpec {
                    trigger: trigger.clone(),
                    matcher: matcher.clone(),
                    command,
                });
            }
        }
    }

    specs
}

/// Collect command hooks from an agy `hooks.json`. Every named hook group
/// is scanned (the user may have merged the sidebar's handlers into a
/// group of their own); groups with `"enabled": false` are skipped. The
/// "match everything" matchers `""` and `"*"` are treated as equal.
fn collect_agy_hook_specs(config: &serde_json::Value) -> Vec<HookSpec> {
    let Some(groups) = config.as_object() else {
        return Vec::new();
    };
    let is_command = |handler: &serde_json::Value| {
        handler
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|t| t == "command")
    };
    let command_of = |handler: &serde_json::Value| {
        handler
            .get("command")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };

    let mut specs = Vec::new();
    for group in groups.values() {
        let Some(group) = group.as_object() else {
            continue;
        };
        if group.get("enabled") == Some(&serde_json::Value::Bool(false)) {
            continue;
        }
        for (trigger, entries) in group {
            let Some(entries) = entries.as_array() else {
                continue;
            };
            for entry in entries {
                if let Some(handlers) = entry.get("hooks").and_then(serde_json::Value::as_array) {
                    let matcher = match normalize_matcher(entry.get("matcher")).as_str() {
                        "" => "*".to_string(),
                        m => m.to_string(),
                    };
                    for handler in handlers.iter().filter(|h| is_command(h)) {
                        if let Some(command) = command_of(handler) {
                            specs.push(HookSpec {
                                trigger: trigger.clone(),
                                matcher: matcher.clone(),
                                command,
                            });
                        }
                    }
                } else if is_command(entry)
                    && let Some(command) = command_of(entry)
                {
                    specs.push(HookSpec {
                        trigger: trigger.clone(),
                        matcher: String::new(),
                        command,
                    });
                }
            }
        }
    }
    specs
}

fn collect_specs_for_agent(agent: &str, config: &serde_json::Value) -> Vec<HookSpec> {
    match agent {
        "agy" => collect_agy_hook_specs(config),
        _ => collect_hook_specs(config),
    }
}

/// Return the trigger names that are required by `agent` but missing from
/// `current_config`.
///
/// Comparison uses `trigger`, `matcher`, and the canonicalized hook command.
/// The command path is resolved through `std::fs::canonicalize` so a
/// symlinked plugin directory (`~/.tmux/plugins/tmux-agent-sidebar/hook.sh`
/// → `~/Programming/tmux-agent-sidebar/hook.sh`) still compares equal, while
/// configs pointing at a stale or renamed checkout canonicalize to a
/// different real path (or fail to canonicalize at all) and are flagged as
/// missing.
#[allow(dead_code)]
pub(crate) fn missing_hooks(
    agent: &str,
    current_config: &serde_json::Value,
    hook_script: &str,
) -> Vec<String> {
    let Some(expected) = build_agent_snippet(agent, hook_script) else {
        return Vec::new();
    };

    let expected = collect_specs_for_agent(agent, &expected);
    let actual: std::collections::HashSet<HookSpec> =
        collect_specs_for_agent(agent, current_config)
            .into_iter()
            .map(normalize_hook_spec)
            .collect();

    let mut missing = Vec::new();
    let mut seen_triggers = std::collections::BTreeSet::new();
    for spec in expected {
        let key = normalize_hook_spec(spec.clone());
        if actual.contains(&key) || !seen_triggers.insert(spec.trigger.clone()) {
            continue;
        }
        missing.push(spec.trigger);
    }
    missing
}

/// Normalize a hook spec so path drift that still points at the same file
/// (e.g. via a plugin-dir symlink) compares equal, while a broken or stale
/// path stays distinct.
fn normalize_hook_spec(mut spec: HookSpec) -> HookSpec {
    spec.command = normalize_hook_command(&spec.command);
    spec
}

/// Canonicalize the script path inside a `bash <path> <args...>` command.
/// Paths that fail to canonicalize (missing file, unresolved `~`) are
/// returned with tilde expansion only, so a stale config does not collapse
/// onto the expected command by accident.
///
/// `format_hook_command` POSIX-quotes paths that contain spaces or other
/// shell metacharacters (e.g. `bash '/path with spaces/hook.sh' …`), so
/// the parser must understand single-quoted scripts — splitting on raw
/// spaces would treat `'/path` as the script and break canonicalization
/// for exactly the installs that need quoting.
fn normalize_hook_command(cmd: &str) -> String {
    let Some((head, rest)) = cmd.split_once(' ') else {
        return cmd.to_string();
    };
    let rest = rest.trim_start_matches(' ');

    let (script, tail) = if let Some(after) = rest.strip_prefix('\'') {
        // POSIX single-quoted: the next `'` ends the script. We do not
        // try to honour the `'\''` escape sequence — paths containing a
        // literal single quote are vanishingly rare and not worth the
        // complexity here.
        match after.find('\'') {
            Some(end) => (
                after[..end].to_string(),
                after[end + 1..].trim_start_matches(' ').to_string(),
            ),
            None => return cmd.to_string(),
        }
    } else if let Some(after) = rest.strip_prefix('"') {
        match after.find('"') {
            Some(end) => (
                after[..end].to_string(),
                after[end + 1..].trim_start_matches(' ').to_string(),
            ),
            None => return cmd.to_string(),
        }
    } else {
        match rest.split_once(' ') {
            Some((s, t)) => (s.to_string(), t.to_string()),
            None => (rest.to_string(), String::new()),
        }
    };

    let expanded = expand_home_tilde(&script);
    let resolved = std::fs::canonicalize(&expanded)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or(expanded);
    // Re-quote with the same rules `format_hook_command` uses so the
    // expected and actual specs compare equal byte-for-byte.
    let quoted = shell_quote(&resolved);
    if tail.is_empty() {
        format!("{} {}", head, quoted)
    } else {
        format!("{} {} {}", head, quoted, tail)
    }
}

/// Minimal `~/`-to-`$HOME` expansion so we can normalize config commands
/// without pulling in a shellexpand dep.
fn expand_home_tilde(path: &str) -> String {
    let Some(rest) = path.strip_prefix("~/") else {
        return path.to_string();
    };
    let Some(home) = std::env::var_os("HOME") else {
        return path.to_string();
    };
    let mut p = std::path::PathBuf::from(home);
    p.push(rest);
    p.to_string_lossy().into_owned()
}

#[allow(dead_code)]
pub(crate) fn has_missing_hooks(
    agent: &str,
    current_config: &serde_json::Value,
    hook_script: &str,
) -> bool {
    !missing_hooks(agent, current_config, hook_script).is_empty()
}

/// Build the full setup output: version, resolved hook script path,
/// and a per-agent object containing `config_path`, the normalized
/// `hooks[]` array, and the ready-to-paste `snippet`.
///
/// Pure function. `hook_script` is passed in so tests can pin it.
pub(crate) fn build_setup_output(hook_script: &str) -> serde_json::Value {
    let claude = build_agent_entry(
        "claude",
        "~/.claude/settings.json",
        ClaudeAdapter::HOOK_REGISTRATIONS,
        hook_script,
    );
    let codex = build_agent_entry(
        "codex",
        "~/.codex/hooks.json",
        CodexAdapter::HOOK_REGISTRATIONS,
        hook_script,
    );
    let cursor = build_agent_entry(
        "cursor",
        "~/.cursor/hooks.json",
        CursorAdapter::HOOK_REGISTRATIONS,
        hook_script,
    );

    let agy = build_agent_entry(
        "agy",
        "~/.gemini/config/hooks.json",
        AgyAdapter::HOOK_REGISTRATIONS,
        hook_script,
    );

    serde_json::json!({
        "version": crate::VERSION,
        "hook_script": hook_script,
        "agents": {
            "claude": claude,
            "codex": codex,
            "cursor": cursor,
            "agy": agy,
        },
    })
}

fn build_agent_entry(
    agent: &str,
    config_path: &str,
    table: &[HookRegistration],
    hook_script: &str,
) -> serde_json::Value {
    let hooks: Vec<serde_json::Value> = table
        .iter()
        .map(|reg| {
            let command = format_hook_command(hook_script, agent, reg.kind.external_name());
            serde_json::json!({
                "trigger": reg.trigger,
                "matcher": match reg.matcher {
                    Some(m) => serde_json::Value::String(m.to_string()),
                    None => serde_json::Value::Null,
                },
                "event": reg.kind.external_name(),
                "command": command,
            })
        })
        .collect();

    let snippet = build_agent_snippet(agent, hook_script)
        .expect("agent name hardcoded above, must match build_agent_snippet");

    serde_json::json!({
        "config_path": config_path,
        "hooks": hooks,
        "snippet": snippet,
    })
}

/// Result of attempting to locate `hook.sh` relative to the running binary.
/// The `detected` flag is `false` when the resolver could not find an
/// actual file on disk and had to return the README fallback — callers
/// should warn the user in that case because the emitted commands will be
/// wrong for non-default installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedHookScript {
    pub path: String,
    pub detected: bool,
}

const FALLBACK_HOOK_SCRIPT: &str = "~/.tmux/plugins/tmux-agent-sidebar/hook.sh";

/// Resolve the absolute path of `hook.sh` to embed in the generated
/// commands. Strategy:
///
/// 1. `std::env::current_exe()` → get the running binary path.
/// 2. Walk up at most 3 directories from its parent, checking for a
///    sibling `hook.sh` at each level. Matches the two layouts the
///    project already supports:
///      - `<plugin>/bin/tmux-agent-sidebar` → `<plugin>/hook.sh`
///      - `<plugin>/target/release/tmux-agent-sidebar` → `<plugin>/hook.sh`
/// 3. Fallback: the literal string `~/.tmux/plugins/tmux-agent-sidebar/hook.sh`
///    (tilde intentionally not expanded, matches README).
///
/// When step 1 or 2 succeeds, `detected = true`. When step 3 kicks in,
/// `detected = false` and `cmd_setup` surfaces a stderr warning. Never
/// panics.
pub(crate) fn resolve_hook_script() -> ResolvedHookScript {
    walk_up_from_exe(3, |dir| {
        let candidate = dir.join("hook.sh");
        candidate
            .is_file()
            .then(|| candidate.to_string_lossy().into_owned())
    })
    .map(|path| ResolvedHookScript {
        path,
        detected: true,
    })
    .unwrap_or_else(|| ResolvedHookScript {
        path: FALLBACK_HOOK_SCRIPT.to_string(),
        detected: false,
    })
}

/// Walk up from the running binary (`current_exe()`) and invoke `probe`
/// at each ancestor directory, stopping at the first non-`None` result
/// or after `max_depth` steps. Returns `None` when the executable path
/// cannot be resolved (e.g. exotic platforms) — callers must be prepared
/// to fall back gracefully. Used by `resolve_hook_script` and by
/// `notices::plugin_root_from_exe` so the upward-walk loop lives in one
/// place.
pub(crate) fn walk_up_from_exe<F, T>(max_depth: usize, mut probe: F) -> Option<T>
where
    F: FnMut(&std::path::Path) -> Option<T>,
{
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..=max_depth {
        if let Some(value) = probe(&dir) {
            return Some(value);
        }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

/// Return the default config path for `agent` under the current user's home.
#[allow(dead_code)]
pub(crate) fn config_path_for_agent(agent: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let home = PathBuf::from(home);
    match agent {
        "claude" => Some(home.join(".claude/settings.json")),
        "codex" => Some(
            crate::codex_daemon::codex_home()
                .unwrap_or_else(|| home.join(".codex"))
                .join("hooks.json"),
        ),
        "cursor" => Some(home.join(".cursor/hooks.json")),
        "agy" => Some(home.join(".gemini/config/hooks.json")),
        _ => None,
    }
}

/// Load the current config for `agent`.
///
/// Missing files, unreadable files, or invalid JSON all map to `Value::Null`
/// so callers can still use `missing_hooks()` and surface the full expected
/// hook set.
#[allow(dead_code)]
pub(crate) fn load_current_config(agent: &str) -> serde_json::Value {
    let Some(path) = config_path_for_agent(agent) else {
        return serde_json::Value::Null;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return serde_json::Value::Null;
    };
    serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
}

/// Pure dispatch core. Returns the exit code and the JSON to print
/// (or `None` if nothing should be printed, e.g. on error). Splitting
/// this out keeps `cmd_setup` a thin I/O wrapper.
fn run_setup(args: &[String], hook_script: &str) -> (i32, Option<serde_json::Value>) {
    match args.len() {
        0 => (0, Some(build_setup_output(hook_script))),
        1 => match build_agent_snippet(&args[0], hook_script) {
            Some(snippet) => (0, Some(snippet)),
            None => {
                eprintln!(
                    "error: unknown agent '{}' (expected 'claude', 'codex', 'cursor', or 'agy')",
                    args[0]
                );
                (2, None)
            }
        },
        _ => {
            eprintln!("{SETUP_USAGE}");
            (2, None)
        }
    }
}

const SETUP_USAGE: &str = "usage: tmux-agent-sidebar setup [claude|codex|cursor|agy] [--install]\n       \
     tmux-agent-sidebar setup opencode --install";

pub(crate) fn cmd_setup(args: &[String]) -> i32 {
    let install = args.iter().any(|a| a == "--install");
    let args: Vec<String> = args.iter().filter(|a| *a != "--install").cloned().collect();
    let resolved = resolve_hook_script();
    if install {
        let [agent] = args.as_slice() else {
            eprintln!("{SETUP_USAGE}");
            return 2;
        };
        let is_opencode = agent == "opencode";
        if !is_opencode && build_agent_snippet(agent, &resolved.path).is_none() {
            eprintln!(
                "error: unknown agent '{agent}' \
                 (expected 'claude', 'codex', 'cursor', 'agy', or 'opencode')"
            );
            return 2;
        }
        if !resolved.detected {
            eprintln!(
                "error: could not locate hook.sh relative to the running binary; \
                 run the tmux-agent-sidebar binary from the plugin directory"
            );
            return 1;
        }
        if is_opencode {
            return install::cmd_install_opencode(&resolved.path);
        }
        return install::cmd_install(agent, &resolved.path);
    }
    let args = args.as_slice();
    if args == ["opencode"] {
        eprintln!(
            "OpenCode uses a plugin file instead of hook config. \
             Run `tmux-agent-sidebar setup opencode --install` to link it."
        );
        return 2;
    }
    if !resolved.detected {
        eprintln!(
            "warning: could not locate hook.sh relative to the running \
             binary; using fallback path {:?}. If your installation lives \
             elsewhere, hand-edit the 'command' values before pasting.",
            resolved.path
        );
    }
    let (code, json) = run_setup(args, &resolved.path);
    if let Some(v) = json {
        match serde_json::to_string_pretty(&v) {
            Ok(s) => println!("{}", s),
            Err(e) => {
                eprintln!("error: failed to serialize setup output: {}", e);
                return 1;
            }
        }
    }
    code
}

pub(crate) mod install;

#[cfg(test)]
mod tests;
