use super::*;
use serde_json::json;

const FAKE_HOOK: &str = "/fake/hook.sh";

fn merge(agent: &str, config: Value) -> (Value, usize) {
    merge_hooks(agent, config, FAKE_HOOK).unwrap()
}

#[test]
fn merge_into_missing_file_adds_every_hook_and_is_idempotent() {
    for agent in ["codex", "cursor", "agy"] {
        let expected = build_agent_snippet(agent, FAKE_HOOK).unwrap();
        let (merged, added) = merge(agent, Value::Null);
        assert!(added > 0, "{agent}");
        assert_eq!(merged, expected, "{agent}");
        assert!(
            missing_hooks(agent, &merged, FAKE_HOOK).is_empty(),
            "{agent}"
        );

        let (again, added_again) = merge(agent, merged.clone());
        assert_eq!(added_again, 0, "{agent}");
        assert_eq!(again, merged, "{agent}");
    }
}

#[test]
fn merge_codex_keeps_foreign_hooks_and_key_order() {
    let config = json!({
        "zeta": 1,
        "hooks": {
            "Stop": [
                { "matcher": "", "hooks": [{ "type": "command", "command": "notify-send done" }] }
            ]
        },
        "alpha": true
    });
    let (merged, added) = merge("codex", config);
    assert!(added > 0);

    let keys: Vec<&str> = merged
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["zeta", "hooks", "alpha"]);

    let stop = merged["hooks"]["Stop"].as_array().unwrap();
    assert_eq!(stop[0]["hooks"][0]["command"], "notify-send done");
    assert_eq!(
        stop[1]["hooks"][0]["command"],
        "bash /fake/hook.sh codex stop"
    );
    assert!(missing_hooks("codex", &merged, FAKE_HOOK).is_empty());
}

#[test]
fn merge_codex_only_adds_missing_entries() {
    let full = build_agent_snippet("codex", FAKE_HOOK).unwrap();
    let mut partial = full.clone();
    let hooks = partial["hooks"].as_object_mut().unwrap();
    let dropped = hooks.keys().next().unwrap().clone();
    hooks.remove(&dropped);

    let (merged, added) = merge("codex", partial);
    assert_eq!(added, full["hooks"][&dropped].as_array().unwrap().len());
    assert_eq!(merged["hooks"][&dropped], full["hooks"][&dropped]);
}

#[test]
fn merge_cursor_keeps_existing_version() {
    let (merged, _) = merge("cursor", json!({ "version": 2, "hooks": {} }));
    assert_eq!(merged["version"], 2);
    let (merged, _) = merge("cursor", json!({ "hooks": {} }));
    assert_eq!(merged["version"], 1);
}

#[test]
fn merge_agy_keeps_other_groups_and_replaces_stale_group() {
    let config = json!({
        "orca-status": { "Stop": [{ "type": "command", "command": "orca stop" }] },
        "tmux-agent-sidebar": {
            "Stop": [{ "type": "command", "command": "bash /old/hook.sh agy stop" }]
        }
    });
    let (merged, added) = merge("agy", config);
    assert!(added > 0);
    assert_eq!(merged["orca-status"]["Stop"][0]["command"], "orca stop");
    assert_eq!(
        merged["tmux-agent-sidebar"],
        build_agent_snippet("agy", FAKE_HOOK).unwrap()["tmux-agent-sidebar"]
    );
}

#[test]
fn merge_agy_does_not_duplicate_hooks_already_in_another_group() {
    let config = json!({
        "my-hooks": {
            "SessionStart": [{ "command": "bash /fake/hook.sh agy session-start" }],
            "PreInvocation": [{ "command": "bash /fake/hook.sh agy user-prompt-submit" }],
            "PostToolUse": [{
                "matcher": "*",
                "hooks": [{ "command": "bash /fake/hook.sh agy activity-log" }]
            }]
        }
    });
    let (merged, added) = merge("agy", config);
    assert_eq!(added, 1);
    let group = merged["tmux-agent-sidebar"].as_object().unwrap();
    assert_eq!(group.len(), 1);
    assert!(group.contains_key("Stop"));
    assert!(missing_hooks("agy", &merged, FAKE_HOOK).is_empty());

    let (again, added_again) = merge("agy", merged.clone());
    assert_eq!(added_again, 0);
    assert_eq!(again, merged);
}

#[test]
fn merge_rejects_unexpected_shapes() {
    assert!(merge_hooks("codex", json!([]), FAKE_HOOK).is_err());
    assert!(merge_hooks("codex", json!({ "hooks": [] }), FAKE_HOOK).is_err());
    assert!(merge_hooks("codex", json!({ "hooks": { "Stop": {} } }), FAKE_HOOK).is_err());
}

#[test]
fn enable_codex_hooks_sets_flag_and_keeps_comments() {
    assert_eq!(
        enable_codex_hooks("").unwrap(),
        "[features]\ncodex_hooks = true\n"
    );

    let config = "# my config\nmodel = \"o3\"\n\n[features]\nother = 1 # keep\n";
    let updated = enable_codex_hooks(config).unwrap();
    assert_eq!(
        updated,
        "# my config\nmodel = \"o3\"\n\n[features]\nother = 1 # keep\ncodex_hooks = true\n"
    );
    assert_eq!(enable_codex_hooks(&updated).unwrap(), updated);

    assert_eq!(
        enable_codex_hooks("[features]\ncodex_hooks = false\n").unwrap(),
        "[features]\ncodex_hooks = true\n"
    );
    assert!(enable_codex_hooks("features = 1\n").is_err());
}

#[test]
fn install_into_creates_file_then_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/hooks.json");

    let added = install_into("agy", &path, FAKE_HOOK).unwrap();
    assert!(added > 0);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written, build_agent_snippet("agy", FAKE_HOOK).unwrap());
    assert!(!path.with_file_name("hooks.json.bak").exists());

    assert_eq!(install_into("agy", &path, FAKE_HOOK).unwrap(), 0);
}

#[test]
fn install_into_backs_up_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hooks.json");
    let original = "{\"orca-status\": {}}";
    std::fs::write(&path, original).unwrap();

    install_into("agy", &path, FAKE_HOOK).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("hooks.json.bak")).unwrap(),
        original
    );
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(written.get("orca-status").is_some());
    assert!(written.get("tmux-agent-sidebar").is_some());
}

#[test]
fn install_into_refuses_invalid_json_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hooks.json");
    std::fs::write(&path, "{ not json").unwrap();

    let err = install_into("codex", &path, FAKE_HOOK).unwrap_err();
    assert!(err.contains("not valid JSON"), "{err}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
    assert!(!dir.path().join("hooks.json.bak").exists());
}

fn plugin_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("repo/opencode/tmux-agent-sidebar");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("tui.js"), "// plugin\n").unwrap();
    let config_dir = dir.path().join("config/opencode");
    (dir, source, config_dir)
}

#[test]
fn opencode_plugin_source_sits_next_to_hook_script() {
    assert_eq!(
        opencode_plugin_source("/plug/hook.sh").unwrap(),
        PathBuf::from("/plug/opencode/tmux-agent-sidebar")
    );
}

#[test]
fn install_opencode_links_plugin_folder_then_is_a_no_op() {
    let (_dir, source, config_dir) = plugin_fixture();
    std::fs::create_dir_all(config_dir.join("plugins")).unwrap();
    let other = config_dir.join("plugins/baum.js");
    std::fs::write(&other, "// keep\n").unwrap();

    let outcome = install_opencode_into(&config_dir, &source).unwrap();
    assert_eq!(
        outcome,
        OpenCodeInstall {
            linked: true,
            removed_legacy: None
        }
    );
    let dest = config_dir.join("plugins/tmux-agent-sidebar");
    assert_eq!(std::fs::read_link(&dest).unwrap(), source);
    assert!(dest.join("tui.js").is_file());

    let again = install_opencode_into(&config_dir, &source).unwrap();
    assert_eq!(again, OpenCodeInstall::default());
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "// keep\n");
}

#[test]
fn install_opencode_repoints_stale_link() {
    let (dir, source, config_dir) = plugin_fixture();
    let plugins = config_dir.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    let dest = plugins.join("tmux-agent-sidebar");
    std::os::unix::fs::symlink(dir.path().join("old-checkout"), &dest).unwrap();

    assert!(install_opencode_into(&config_dir, &source).unwrap().linked);
    assert_eq!(std::fs::read_link(&dest).unwrap(), source);
}

#[test]
fn install_opencode_removes_legacy_server_plugin() {
    let (dir, source, config_dir) = plugin_fixture();
    let plugins = config_dir.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    let legacy = plugins.join("tmux-agent-sidebar.js");
    std::os::unix::fs::symlink(dir.path().join("old.js"), &legacy).unwrap();

    let outcome = install_opencode_into(&config_dir, &source).unwrap();
    assert_eq!(outcome.removed_legacy, Some(legacy.clone()));
    assert!(std::fs::symlink_metadata(&legacy).is_err());

    std::fs::write(&legacy, "// old copy\n").unwrap();
    let outcome = install_opencode_into(&config_dir, &source).unwrap();
    assert_eq!(outcome.removed_legacy, Some(legacy.clone()));
    assert!(!legacy.exists());
    assert_eq!(
        std::fs::read_to_string(plugins.join("tmux-agent-sidebar.js.bak")).unwrap(),
        "// old copy\n"
    );
}

#[test]
fn install_opencode_refuses_real_folder_and_missing_source() {
    let (dir, source, config_dir) = plugin_fixture();
    assert!(install_opencode_into(&config_dir, &dir.path().join("nope")).is_err());

    let dest = config_dir.join("plugins/tmux-agent-sidebar");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("tui.js"), "// user's own\n").unwrap();
    let err = install_opencode_into(&config_dir, &source).unwrap_err();
    assert!(err.contains("not a link"), "{err}");
    assert_eq!(
        std::fs::read_to_string(dest.join("tui.js")).unwrap(),
        "// user's own\n"
    );
}
