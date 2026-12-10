use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Map, Value};

use crate::event::{AgentEvent, AgentEventKind, EventAdapter};
use crate::tmux::AGY_AGENT;
use crate::tool_name::CanonicalTool;

use super::{HookRegistration, json_str, json_value_or_null, optional_str};

pub struct AgyAdapter;

impl AgyAdapter {
    /// Single source of truth for Antigravity CLI (`agy`) hook wiring.
    /// Verified against the bundled `agy-customizations` hooks reference
    /// and against live payloads captured from `agy` 1.5.25 running inside
    /// tmux (`$TMUX_PANE` is inherited by hook processes). Hooks live in
    /// `~/.gemini/config/hooks.json`, keyed by a hook *name* whose value
    /// holds the per-event handler lists.
    ///
    /// Every agy hook must print a JSON object on stdout; `cmd_hook`
    /// answers `{}` for every agy invocation. `PreToolUse` is deliberately
    /// not registered: it requires a `decision` verdict, and answering
    /// without one would be logged as a hook failure on every tool call.
    ///
    /// Caveats:
    /// - There is no prompt-submit hook. `PreInvocation` fires before
    ///   *every* model call of a turn, so only `invocationNum == 0` (the
    ///   first call after the user's message) is treated as a prompt
    ///   submit; `lastUserInput` carries the prompt text.
    /// - `Stop` carries no assistant text. The `▷` preview is read from
    ///   the last `PLANNER_RESPONSE` step in `transcriptPath`.
    /// - No session-end or permission-prompt hook exists, so panes cannot
    ///   show `waiting` and are swept once they fall back to a shell.
    /// - Hooks also fire inside subagents (`conversationId` differs from
    ///   `rootConversationId`); those lifecycle events are dropped so a
    ///   finishing subagent does not flip the parent pane to idle. Their
    ///   tool calls are still logged.
    pub const HOOK_REGISTRATIONS: &'static [HookRegistration] = &[
        HookRegistration {
            trigger: "SessionStart",
            matcher: None,
            kind: AgentEventKind::SessionStart,
        },
        HookRegistration {
            trigger: "PreInvocation",
            matcher: None,
            kind: AgentEventKind::UserPromptSubmit,
        },
        HookRegistration {
            trigger: "Stop",
            matcher: None,
            kind: AgentEventKind::Stop,
        },
        HookRegistration {
            trigger: "PostToolUse",
            matcher: Some("*"),
            kind: AgentEventKind::ActivityLog,
        },
    ];

    /// Name under which the sidebar's handlers are grouped in agy's
    /// `hooks.json` (top-level keys are free-form hook names).
    pub const HOOK_NAME: &'static str = "tmux-agent-sidebar";

    /// agy triggers whose handler list is flat (`[{type, command}]`)
    /// rather than grouped behind a `matcher` (`[{matcher, hooks: [...]}]`).
    pub fn is_flat_trigger(trigger: &str) -> bool {
        !matches!(trigger, "PreToolUse" | "PostToolUse")
    }
}

/// `cwd` is the agent's working directory; fall back to the first
/// workspace path for forward compatibility.
fn agy_cwd(input: &Value) -> String {
    let cwd = json_str(input, "cwd");
    if !cwd.is_empty() {
        return cwd.to_string();
    }
    input
        .get("workspacePaths")
        .and_then(Value::as_array)
        .and_then(|paths| paths.first())
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn session_id(input: &Value) -> Option<String> {
    optional_str(input, "rootConversationId").or_else(|| optional_str(input, "conversationId"))
}

/// Whether the payload comes from a subagent conversation rather than the
/// top-level one the pane is showing.
fn is_subagent(input: &Value) -> bool {
    let root = json_str(input, "rootConversationId");
    let conversation = json_str(input, "conversationId");
    !root.is_empty() && !conversation.is_empty() && root != conversation
}

/// agy tool names are snake_case step types (`run_command`, `read_file`,
/// …). Map the known ones onto the shared [`CanonicalTool`] vocabulary so
/// the activity-log label extractor and colour table apply, and format
/// `call_mcp_tool` invocations as `mcp__<server>__<tool>` when both names
/// are present. Everything else (`update_steps`, …) passes through verbatim.
fn normalize_tool_name(raw: &str, args: &Value) -> String {
    if raw == "call_mcp_tool" {
        let server = json_str(args, "ServerName");
        let tool = json_str(args, "ToolName");
        if !server.is_empty() && !tool.is_empty() {
            return format!("mcp__{server}__{tool}");
        }
        return raw.to_string();
    }
    let canonical = match raw {
        "run_command" => CanonicalTool::Bash,
        "read_file" | "view_file" => CanonicalTool::Read,
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => CanonicalTool::Edit,
        "write_file" | "write_to_file" => CanonicalTool::Write,
        "grep_search" => CanonicalTool::Grep,
        "find_by_name" => CanonicalTool::Glob,
        "search_web" => CanonicalTool::WebSearch,
        "read_url_content" => CanonicalTool::WebFetch,
        "ask_question" => CanonicalTool::AskUserQuestion,
        "invoke_subagent" => CanonicalTool::Agent,
        "send_message" => CanonicalTool::SendMessage,
        other => return other.to_string(),
    };
    canonical.as_str().to_string()
}

/// Copy agy's PascalCase tool arguments onto the snake_case keys the
/// Claude-style label extractor reads. Originals are kept.
fn normalize_tool_input(tool_name: &str, input: Value) -> Value {
    let Value::Object(mut map) = input else {
        return input;
    };
    let rewrites: &[(&str, &str)] = match tool_name {
        "Bash" => &[("CommandLine", "command")],
        "Read" | "Edit" | "Write" => &[
            ("Path", "file_path"),
            ("AbsolutePath", "file_path"),
            ("TargetFile", "file_path"),
        ],
        "Grep" => &[("Query", "pattern"), ("Pattern", "pattern")],
        "Glob" => &[("Pattern", "pattern")],
        "WebSearch" => &[("Query", "query")],
        "WebFetch" => &[("Url", "url")],
        "Agent" => &[("Role", "description"), ("TypeName", "description")],
        "SendMessage" => &[("Recipient", "to")],
        _ => &[],
    };
    for (src, dst) in rewrites {
        if map.contains_key(*dst) {
            continue;
        }
        if let Some(value) = map.get(*src).cloned() {
            map.insert((*dst).to_string(), value);
        }
    }
    Value::Object(map)
}

/// Bytes read from the end of the transcript when looking for the final
/// assistant message. The last step is the response, so a modest tail is
/// enough even for long conversations.
const TRANSCRIPT_TAIL_BYTES: u64 = 256 * 1024;

/// Final assistant text of the turn: the `content` of the last
/// `PLANNER_RESPONSE` step in agy's JSONL transcript. Returns an empty
/// string when the transcript is missing or holds no such step.
fn last_response(transcript_path: &str) -> String {
    if transcript_path.is_empty() {
        return String::new();
    }
    read_tail(Path::new(transcript_path))
        .map(|tail| last_response_in(&tail))
        .unwrap_or_default()
}

fn read_tail(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TRANSCRIPT_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn last_response_in(jsonl: &str) -> String {
    // A partial first line (from seeking mid-file) simply fails to parse.
    // Stop at the latest `USER_INPUT` boundary so an interrupted or canceled
    // turn never leaks the previous turn's response.
    jsonl
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .take_while(|step| json_str(step, "type") != "USER_INPUT")
        .find(|step| {
            json_str(step, "type") == "PLANNER_RESPONSE" && !json_str(step, "content").is_empty()
        })
        .map(|step| json_str(&step, "content").to_string())
        .unwrap_or_default()
}

impl EventAdapter for AgyAdapter {
    fn parse(&self, event_name: &str, input: &Value) -> Option<AgentEvent> {
        if event_name != "activity-log" && is_subagent(input) {
            return None;
        }
        match event_name {
            "session-start" => Some(AgentEvent::SessionStart {
                agent: AGY_AGENT.into(),
                cwd: agy_cwd(input),
                permission_mode: String::new(),
                source: String::new(),
                worktree: None,
                agent_id: None,
                session_id: session_id(input),
            }),
            "user-prompt-submit" => {
                let invocation = input.get("invocationNum").and_then(Value::as_u64);
                if invocation.is_some_and(|n| n > 0) {
                    return None;
                }
                Some(AgentEvent::UserPromptSubmit {
                    agent: AGY_AGENT.into(),
                    cwd: agy_cwd(input),
                    permission_mode: String::new(),
                    prompt: json_str(input, "lastUserInput").into(),
                    worktree: None,
                    agent_id: None,
                    session_id: session_id(input),
                })
            }
            "stop" => {
                let reason = json_str(input, "terminationReason");
                if reason == "ERROR" {
                    let error = json_str(input, "error");
                    return Some(AgentEvent::StopFailure {
                        agent: AGY_AGENT.into(),
                        cwd: agy_cwd(input),
                        permission_mode: String::new(),
                        error: if error.is_empty() { "error" } else { error }.into(),
                        worktree: None,
                        agent_id: None,
                        session_id: session_id(input),
                    });
                }
                let last_message = if reason == "USER_CANCELED" {
                    String::new()
                } else {
                    last_response(json_str(input, "transcriptPath"))
                };
                Some(AgentEvent::Stop {
                    agent: AGY_AGENT.into(),
                    cwd: agy_cwd(input),
                    permission_mode: String::new(),
                    last_message,
                    response: None,
                    worktree: None,
                    agent_id: None,
                    session_id: session_id(input),
                })
            }
            "activity-log" => {
                let call = input.get("toolCall").unwrap_or(&Value::Null);
                let raw_name = match json_str(call, "name") {
                    "" => json_str(input, "tool_name"),
                    name => name,
                };
                if raw_name.is_empty() {
                    return None;
                }
                let raw_args = json_value_or_null(call, "args");
                let tool_name = normalize_tool_name(raw_name, &raw_args);
                let tool_input = normalize_tool_input(&tool_name, raw_args);
                let mut response = Map::new();
                response.insert("result".into(), json_value_or_null(input, "result"));
                let error = json_str(input, "error");
                if !error.is_empty() {
                    response.insert("error".into(), Value::String(error.into()));
                }
                Some(AgentEvent::ActivityLog {
                    tool_name,
                    tool_input,
                    tool_response: Value::Object(response),
                    from_subagent: is_subagent(input),
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
