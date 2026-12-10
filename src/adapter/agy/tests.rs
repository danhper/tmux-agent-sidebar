use super::*;
use serde_json::json;

const CONV: &str = "72f6693f-a150-4556-b0de-02ad364723a8";

/// Common envelope captured from `agy` 1.5.25 hook payloads.
fn envelope(extra: Value) -> Value {
    let mut base = json!({
        "artifactDirectoryPath": format!("/home/user/.gemini/antigravity-cli/brain/{CONV}"),
        "conversationId": CONV,
        "rootConversationId": CONV,
        "cwd": "/home/user/project",
        "lastUserInput": "Fix the failing test",
        "modelName": "gemini-4-neon-high",
        "transcriptPath": "",
        "workspacePaths": ["/home/user/project"],
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    base
}

#[test]
fn hook_registrations_match_parse_arms() {
    super::super::assert_table_drift_free("agy", AgyAdapter::HOOK_REGISTRATIONS);
}

#[test]
fn flat_and_grouped_triggers() {
    assert!(AgyAdapter::is_flat_trigger("SessionStart"));
    assert!(AgyAdapter::is_flat_trigger("PreInvocation"));
    assert!(AgyAdapter::is_flat_trigger("Stop"));
    assert!(!AgyAdapter::is_flat_trigger("PostToolUse"));
    assert!(!AgyAdapter::is_flat_trigger("PreToolUse"));
}

#[test]
fn session_start_uses_cwd_and_conversation_id() {
    let input = envelope(json!({"hookEventName": "SessionStart"}));
    assert_eq!(
        AgyAdapter.parse("session-start", &input).unwrap(),
        AgentEvent::SessionStart {
            agent: AGY_AGENT.into(),
            cwd: "/home/user/project".into(),
            permission_mode: "".into(),
            source: "".into(),
            worktree: None,
            agent_id: None,
            session_id: Some(CONV.into()),
        }
    );
}

#[test]
fn cwd_falls_back_to_first_workspace_path() {
    let input = json!({"workspacePaths": ["/a", "/b"], "hookEventName": "SessionStart"});
    match AgyAdapter.parse("session-start", &input).unwrap() {
        AgentEvent::SessionStart { cwd, .. } => assert_eq!(cwd, "/a"),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn first_pre_invocation_is_a_prompt_submit() {
    let input = envelope(json!({
        "hookEventName": "PreInvocation",
        "invocationNum": 0,
        "initialNumSteps": 1,
    }));
    assert_eq!(
        AgyAdapter.parse("user-prompt-submit", &input).unwrap(),
        AgentEvent::UserPromptSubmit {
            agent: AGY_AGENT.into(),
            cwd: "/home/user/project".into(),
            permission_mode: "".into(),
            prompt: "Fix the failing test".into(),
            worktree: None,
            agent_id: None,
            session_id: Some(CONV.into()),
        }
    );
}

#[test]
fn later_pre_invocations_in_the_same_turn_are_ignored() {
    let input = envelope(json!({"hookEventName": "PreInvocation", "invocationNum": 2}));
    assert_eq!(AgyAdapter.parse("user-prompt-submit", &input), None);
}

#[test]
fn subagent_lifecycle_events_are_dropped_but_tools_are_logged() {
    let sub = |extra: Value| {
        let mut v = envelope(extra);
        v["conversationId"] = json!("sub-conversation");
        v
    };
    assert_eq!(
        AgyAdapter.parse("stop", &sub(json!({"terminationReason": "NO_TOOL_CALL"}))),
        None
    );
    assert_eq!(
        AgyAdapter.parse("user-prompt-submit", &sub(json!({"invocationNum": 0}))),
        None
    );
    assert_eq!(AgyAdapter.parse("session-start", &sub(json!({}))), None);
    match AgyAdapter.parse(
        "activity-log",
        &sub(json!({"toolCall": {"name": "read_file", "args": {"Path": "/a.rs"}}})),
    ) {
        Some(AgentEvent::ActivityLog { from_subagent, .. }) => assert!(from_subagent),
        other => panic!("expected subagent ActivityLog, got {other:?}"),
    }
}

#[test]
fn stop_reads_last_response_from_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript_full.jsonl");
    std::fs::write(
        &path,
        [
            json!({"step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>hi</USER_REQUEST>"}),
            json!({"step_index": 1, "type": "PLANNER_RESPONSE", "content": "First answer"}),
            json!({"step_index": 2, "type": "PLANNER_RESPONSE", "tool_calls": [{"name": "run_command"}]}),
            json!({"step_index": 3, "type": "GENERIC", "content": "Command output"}),
            json!({"step_index": 4, "type": "PLANNER_RESPONSE", "content": "Ran `echo done`."}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n"),
    )
    .unwrap();
    let input = envelope(json!({
        "hookEventName": "Stop",
        "terminationReason": "NO_TOOL_CALL",
        "error": "",
        "transcriptPath": path.to_string_lossy(),
    }));
    assert_eq!(
        AgyAdapter.parse("stop", &input).unwrap(),
        AgentEvent::Stop {
            agent: AGY_AGENT.into(),
            cwd: "/home/user/project".into(),
            permission_mode: "".into(),
            last_message: "Ran `echo done`.".into(),
            response: None,
            worktree: None,
            agent_id: None,
            session_id: Some(CONV.into()),
        }
    );
}

#[test]
fn stop_without_transcript_has_empty_message() {
    let input = envelope(
        json!({"terminationReason": "USER_CANCELED", "transcriptPath": "/nonexistent/x.jsonl"}),
    );
    match AgyAdapter.parse("stop", &input).unwrap() {
        AgentEvent::Stop { last_message, .. } => assert_eq!(last_message, ""),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn last_response_skips_partial_leading_line() {
    let tail = "ial\", \"type\": \"PLANNER_RESPONSE\"}\n{\"type\":\"PLANNER_RESPONSE\",\"content\":\"ok\"}\n";
    assert_eq!(last_response_in(tail), "ok");
    assert_eq!(last_response_in(""), "");
}

#[test]
fn last_response_does_not_leak_across_user_turn_boundary() {
    let jsonl = [
        json!({"step_index": 0, "type": "USER_INPUT", "content": "turn 1"}),
        json!({"step_index": 1, "type": "PLANNER_RESPONSE", "content": "Turn 1 answer"}),
        json!({"step_index": 2, "type": "USER_INPUT", "content": "turn 2"}),
        json!({"step_index": 3, "type": "PLANNER_RESPONSE", "tool_calls": [{"name": "run_command"}]}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    assert_eq!(last_response_in(&jsonl), "");
}

#[test]
fn stop_user_canceled_does_not_read_transcript_preview() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    std::fs::write(
        &path,
        [
            json!({"step_index": 0, "type": "USER_INPUT", "content": "turn 1"}),
            json!({"step_index": 1, "type": "PLANNER_RESPONSE", "content": "Mid-turn text"}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n"),
    )
    .unwrap();
    let input = envelope(json!({
        "hookEventName": "Stop",
        "terminationReason": "USER_CANCELED",
        "transcriptPath": path.to_string_lossy(),
    }));
    match AgyAdapter.parse("stop", &input).unwrap() {
        AgentEvent::Stop { last_message, .. } => assert_eq!(last_message, ""),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn stop_error_becomes_stop_failure() {
    let input = envelope(json!({"terminationReason": "ERROR", "error": "quota exceeded"}));
    match AgyAdapter.parse("stop", &input).unwrap() {
        AgentEvent::StopFailure { error, agent, .. } => {
            assert_eq!(agent, AGY_AGENT);
            assert_eq!(error, "quota exceeded");
        }
        other => panic!("unexpected {other:?}"),
    }
    let input = envelope(json!({"terminationReason": "ERROR"}));
    match AgyAdapter.parse("stop", &input).unwrap() {
        AgentEvent::StopFailure { error, .. } => assert_eq!(error, "error"),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn activity_log_normalizes_run_command() {
    let input = envelope(json!({
        "hookEventName": "PostToolUse",
        "stepIdx": 4,
        "error": "",
        "result": "Command exited with code 0.\n\nCommand output:\ndone\r\n",
        "toolCall": {
            "id": "call_1",
            "name": "run_command",
            "args": {"CommandLine": "echo done", "WaitMsBeforeAsync": 5000},
        },
    }));
    match AgyAdapter.parse("activity-log", &input).unwrap() {
        AgentEvent::ActivityLog {
            tool_name,
            tool_input,
            tool_response,
            from_subagent,
        } => {
            assert_eq!(tool_name, "Bash");
            assert!(!from_subagent);
            assert_eq!(tool_input["command"], "echo done");
            assert_eq!(tool_input["CommandLine"], "echo done");
            assert_eq!(
                tool_response,
                json!({"result": "Command exited with code 0.\n\nCommand output:\ndone\r\n"})
            );
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn activity_log_normalizes_file_tools_and_keeps_errors() {
    for (raw, canonical) in [
        ("read_file", "Read"),
        ("edit_file", "Edit"),
        ("write_file", "Write"),
    ] {
        let input = envelope(json!({
            "error": "exit status 1",
            "toolCall": {"name": raw, "args": {"Path": "/home/user/project/src/main.rs"}},
        }));
        match AgyAdapter.parse("activity-log", &input).unwrap() {
            AgentEvent::ActivityLog {
                tool_name,
                tool_input,
                tool_response,
                ..
            } => {
                assert_eq!(tool_name, canonical);
                assert_eq!(tool_input["file_path"], "/home/user/project/src/main.rs");
                assert_eq!(tool_response["error"], "exit status 1");
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn activity_log_normalizes_subagent_messaging_and_mcp_tools() {
    let subagent = envelope(json!({
        "toolCall": {
            "name": "invoke_subagent",
            "args": {"Role": "Codebase Researcher", "TypeName": "research"},
        }
    }));
    match AgyAdapter.parse("activity-log", &subagent).unwrap() {
        AgentEvent::ActivityLog {
            tool_name,
            tool_input,
            ..
        } => {
            assert_eq!(tool_name, "Agent");
            assert_eq!(tool_input["description"], "Codebase Researcher");
        }
        other => panic!("unexpected {other:?}"),
    }

    let msg = envelope(json!({
        "toolCall": {
            "name": "send_message",
            "args": {"Recipient": "conv-123", "Message": "done"},
        }
    }));
    match AgyAdapter.parse("activity-log", &msg).unwrap() {
        AgentEvent::ActivityLog {
            tool_name,
            tool_input,
            ..
        } => {
            assert_eq!(tool_name, "SendMessage");
            assert_eq!(tool_input["to"], "conv-123");
        }
        other => panic!("unexpected {other:?}"),
    }

    let mcp = envelope(json!({
        "toolCall": {
            "name": "call_mcp_tool",
            "args": {"ServerName": "linear", "ToolName": "get_issue", "Arguments": {}},
        }
    }));
    match AgyAdapter.parse("activity-log", &mcp).unwrap() {
        AgentEvent::ActivityLog { tool_name, .. } => {
            assert_eq!(tool_name, "mcp__linear__get_issue");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn activity_log_unknown_tool_passes_through() {
    let input =
        envelope(json!({"toolCall": {"name": "call_mcp_tool", "args": {"ServerName": "x"}}}));
    match AgyAdapter.parse("activity-log", &input).unwrap() {
        AgentEvent::ActivityLog { tool_name, .. } => assert_eq!(tool_name, "call_mcp_tool"),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn activity_log_without_tool_name_is_dropped() {
    assert_eq!(AgyAdapter.parse("activity-log", &envelope(json!({}))), None);
}
