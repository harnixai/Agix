//! 会话帧投影的测试。golden 冻结每种 `AgentEvent` 样本、以及池自己合成的会话事件，
//! 在 turn 内和两轮之间各发出什么帧（`testdata/session_events.golden.json`，
//! `AGIX_UPDATE_GOLDEN=1` 时重写）。

use super::*;
use crate::session_pool::api::emitted_outside_turns;
use serde_json::{json, Value};
use std::sync::Arc;

const SID: &str = "s1";
const TURN: &str = "t1";

fn golden_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/session_events.golden.json")
}

fn agent_samples() -> Vec<(&'static str, Value)> {
    let usage = json!({"input_tokens": 10, "output_tokens": 5,
                       "cache_creation_input_tokens": 2, "cache_read_input_tokens": 1});
    let inner = |event: Value| {
        json!({"kind": "subagent_progress", "agent_label": "explore#1a2b3c4d",
               "agent_session_id": "child", "agent_type": "explore", "parent_session_id": SID,
               "parent_turn": 2, "parent_tool_use_id": "toolu_agent", "task_id": "a1",
               "event": event})
    };
    let text = json!({"kind": "text_delta", "text": "hello", "turn_id": "inner"});
    vec![
        ("text_delta", text.clone()),
        (
            "thinking_delta",
            json!({"kind": "thinking_delta", "text": "hmm", "turn_id": "inner"}),
        ),
        (
            "tool_use_start",
            json!({"kind": "tool_use_start", "id": "toolu_1", "name": "Bash", "turn_id": "inner"}),
        ),
        (
            "tool_args_delta",
            json!({"kind": "tool_args_delta", "id": "toolu_1", "partial_json": "{\"comm", "turn_id": "inner"}),
        ),
        (
            "tool_use",
            json!({"kind": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}, "turn_id": "inner"}),
        ),
        (
            "tool_progress",
            json!({"kind": "tool_progress", "tool_use_id": "toolu_1", "name": "Bash", "message": "step 2", "progress": 2.0, "total": 10.0, "dropped": 3, "turn_id": "inner"}),
        ),
        (
            "tool_progress_fraction",
            json!({"kind": "tool_progress", "tool_use_id": "toolu_1", "name": "Bash", "message": "a quarter", "progress": 0.25, "dropped": 0, "turn_id": "inner"}),
        ),
        (
            "tool_progress_bare",
            json!({"kind": "tool_progress", "tool_use_id": "toolu_1", "name": "Bash", "message": "working", "dropped": 0, "turn_id": "inner"}),
        ),
        (
            "tool_result",
            json!({"kind": "tool_result", "id": "toolu_1", "name": "Bash", "content": "a\nb", "is_error": false, "turn_id": "inner"}),
        ),
        (
            "tool_result_unflagged",
            json!({"kind": "tool_result", "id": "toolu_1", "name": "Bash", "content": "a", "is_error": null, "turn_id": "inner"}),
        ),
        (
            "permission_prompt",
            json!({"kind": "permission_prompt", "prompt_id": "p1", "tool_name": "Bash", "message": "run ls?", "paths": ["/tmp/x"], "turn_id": "inner", "tool_use_id": "toolu_1", "task_id": "a1"}),
        ),
        (
            "permission_prompt_bare",
            json!({"kind": "permission_prompt", "prompt_id": "p2", "tool_name": "Write", "message": "write?", "paths": [], "turn_id": "inner"}),
        ),
        (
            "permission_prompt_from_a_command",
            json!({"kind": "permission_prompt", "prompt_id": "p3", "tool_name": "Write", "message": "write?", "paths": ["/p/notes/a.md"], "turn_id": "inner", "tool_use_id": "toolu_x.1", "origin": {"via": "RunExt:notes", "tool_use_id": "toolu_x", "command": "notes add a"}, "permit_always": false}),
        ),
        (
            "question_prompt",
            json!({"kind": "question_prompt", "prompt_id": "toolu_q", "question": "which?", "header": "Pick", "options": [{"key": "a", "label": "A"}], "turn_id": "inner", "tool_use_id": "toolu_q", "task_id": "a1"}),
        ),
        (
            "question_prompt_bare",
            json!({"kind": "question_prompt", "prompt_id": "q2", "question": "why?", "turn_id": "inner"}),
        ),
        (
            "prompt_resolved",
            json!({"kind": "prompt_resolved", "prompt_id": "p1", "resolution": "answered"}),
        ),
        (
            "prompt_withdrawn",
            json!({"kind": "prompt_resolved", "prompt_id": "q2", "resolution": "withdrawn"}),
        ),
        (
            "prompt_timed_out",
            json!({"kind": "prompt_resolved", "prompt_id": "p3", "resolution": "withdrawn", "reason": "timed_out"}),
        ),
        (
            "tool_result_with_file_changes",
            json!({"kind": "tool_result", "id": "toolu_2", "name": "Edit", "content": "Applied", "is_error": false, "turn_id": "inner",
                   "file_changes": [{"path": "/repo/a.txt", "op": "modify", "before_hash": "sha256:00", "after_hash": "sha256:11",
                                     "before_bytes": 2, "after_bytes": 3, "added": 1, "removed": 1,
                                     "unified_diff": "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+ab\n", "truncated": false, "omitted": null}]}),
        ),
        (
            "host_tool_call",
            json!({"kind": "host_tool_call", "call_id": "hc_1", "tool_use_id": "toolu_3", "name": "HostEcho", "input": {"text": "ping"},
                   "timeout_ms": 120000, "task_id": "a1", "agent_session_id": "sub-1",
                   "cwd": "/repo/.wkts/probe", "depth": 1}),
        ),
        (
            "host_tool_call_bare",
            json!({"kind": "host_tool_call", "call_id": "hc_2", "tool_use_id": "toolu_4", "name": "HostEcho", "input": {}, "timeout_ms": 1000}),
        ),
        (
            "host_tool_call_resolved",
            json!({"kind": "host_tool_call_resolved", "call_id": "hc_1", "resolution": "answered"}),
        ),
        (
            "host_tool_call_no_host",
            json!({"kind": "host_tool_call_resolved", "call_id": "hc_2", "resolution": "withdrawn", "reason": "no_host"}),
        ),
        (
            "host_hook_call",
            json!({"kind": "host_hook_call", "call_id": "hk_1", "hook_event": "PreToolUse",
                   "input": {"hook_event_name": "PreToolUse", "tool_name": "Bash"}, "timeout_ms": 10000,
                   "agent_session_id": "child", "cwd": "/repo", "depth": 2}),
        ),
        (
            "host_hook_call_resolved",
            json!({"kind": "host_hook_call_resolved", "call_id": "hk_1", "resolution": "withdrawn", "reason": "cancelled"}),
        ),
        (
            "turn_start",
            json!({"kind": "turn_start", "turn_id": "inner"}),
        ),
        (
            "step_start",
            json!({"kind": "step_start", "step": 0, "turn_id": "inner"}),
        ),
        (
            "model_retry",
            json!({"kind": "model_retry", "step": 0, "attempt": 1, "delay_ms": 2000, "reason": "stream_interrupted: reset", "turn_id": "inner"}),
        ),
        (
            "step_end",
            json!({"kind": "step_end", "step": 0, "stop_reason": "tool_use", "usage": usage, "tool_calls": 1, "turn_id": "inner", "seq": 4}),
        ),
        (
            "turn_complete",
            json!({"kind": "turn_complete", "stop_reason": "end_turn", "api_calls": 2, "tool_calls": 1, "usage": usage, "usage_breakdown": {"own": usage, "side": {"input_tokens": 0, "output_tokens": 0}, "delegates": {"input_tokens": 0, "output_tokens": 0}}, "turn_id": "inner", "message": "stopped by hook", "last_call_usage": usage, "context": {"tokens": 100, "compact_threshold": 800, "window": 1000}, "structured_output": {"ok": true}, "seq": 6, "truncated": true, "persisted": false}),
        ),
        (
            "turn_complete_bare",
            json!({"kind": "turn_complete", "stop_reason": "end_turn", "api_calls": 1, "tool_calls": 0, "usage": usage, "turn_id": "inner", "seq": 2}),
        ),
        (
            "user_message_delivered",
            json!({"kind": "user_message_delivered", "message_id": "m1", "content": "also this", "turn_id": "inner"}),
        ),
        (
            "user_message_refused",
            json!({"kind": "user_message_refused", "message_id": "m1", "content": "no", "message": "not now", "turn_id": "inner"}),
        ),
        (
            "user_message_refused_bare",
            json!({"kind": "user_message_refused", "message_id": "m1", "content": "no", "turn_id": "inner"}),
        ),
        (
            "user_messages_returned",
            json!({"kind": "user_messages_returned", "messages": [{"message_id": "m1", "content": "late"}], "turn_id": "inner"}),
        ),
        (
            "system_init",
            json!({"kind": "system_init", "scene": "code", "tools": [{"name": "Bash", "description": "run"}], "mcp_servers": []}),
        ),
        ("system", json!({"kind": "system", "message": "note"})),
        (
            "compact_action",
            json!({"kind": "compact_action", "strategy": "Snip", "messages_before": 40, "messages_after": 12, "turn_id": "inner", "dropped_rounds": 3, "dropped_messages": 28, "estimated_tokens_saved": 9000, "tokens_before": 12000, "tokens_after": 3000}),
        ),
        (
            "compact_action_bare",
            json!({"kind": "compact_action", "strategy": "Summary", "messages_before": 40, "messages_after": 2, "turn_id": "inner", "dropped_rounds": null, "dropped_messages": null, "estimated_tokens_saved": null}),
        ),
        (
            "compact_started",
            json!({"kind": "compact_started", "turn_id": "inner", "trigger": "overflow", "tokens_before": 52000, "strategy": "FullCompact"}),
        ),
        (
            "compact_started_bare",
            json!({"kind": "compact_started", "turn_id": "inner", "trigger": "threshold", "tokens_before": 52000}),
        ),
        (
            "compact_ended",
            json!({"kind": "compact_ended", "turn_id": "inner", "outcome": "failed", "reason": "summarization failed: overloaded"}),
        ),
        (
            "compact_ended_bare",
            json!({"kind": "compact_ended", "turn_id": "inner", "outcome": "nothing_to_compact"}),
        ),
        (
            "session_changed",
            json!({"kind": "session_changed", "session_id": "s2"}),
        ),
        (
            "session_persisted",
            json!({"kind": "session_persisted", "session_id": SID}),
        ),
        (
            "skills_changed",
            json!({"kind": "skills_changed", "added": ["deploy"], "removed": ["old"], "turn_id": "inner"}),
        ),
        (
            "memory_extracted",
            json!({"kind": "memory_extracted", "turn_id": "t-1", "outcome": "empty", "saved": 0,
                   "usage": {"input_tokens": 321, "output_tokens": 4},
                   "served": {"provider": "anthropic", "model": "m"}}),
        ),
        (
            "notification",
            json!({"kind": "notification", "message": "deploy ready", "status": "proactive", "turn_id": "inner"}),
        ),
        (
            "notification_bare",
            json!({"kind": "notification", "message": "look", "status": null, "turn_id": "inner"}),
        ),
        (
            "provider_switched",
            json!({"kind": "provider_switched", "from": "ds", "to": "claude",
                   "reason": "`ds`: day quota of 100 tokens used up (120 since 2026-11-19)",
                   "task": "main"}),
        ),
        (
            "agent_spawned",
            json!({"kind": "agent_spawned", "agent_id": "a1", "parent_turn": 2, "turn_id": "inner"}),
        ),
        (
            "agent_completed",
            json!({"kind": "agent_completed", "agent_id": "a1", "outcome": "done", "turn_id": "inner"}),
        ),
        (
            "team_progress",
            json!({"kind": "team_progress", "team": "review", "team_id": "tm1", "stage": "read", "stage_index": 0, "stage_count": 2, "status": "completed", "members": ["r1", "r2"], "failed": ["r2"]}),
        ),
        (
            "error",
            json!({"kind": "error", "failure": {"kind": "rate_limited", "retryable": true, "retry_after_ms": 30000, "side_effects": true, "message": "try later"}, "turn_id": "inner"}),
        ),
        ("subagent_text_delta", inner(text)),
        (
            "subagent_tool_progress",
            inner(
                json!({"kind": "tool_progress", "tool_use_id": "toolu_in", "name": "Read", "message": "m", "progress": 42.0, "dropped": 1, "turn_id": "inner"}),
            ),
        ),
        (
            "subagent_permission_prompt",
            inner(
                json!({"kind": "permission_prompt", "prompt_id": "p3", "tool_name": "Bash", "message": "ok?", "paths": [], "turn_id": "inner"}),
            ),
        ),
        (
            "subagent_compact_action",
            inner(
                json!({"kind": "compact_action", "strategy": "Snip", "messages_before": 9, "messages_after": 3, "turn_id": "inner", "dropped_rounds": 1, "dropped_messages": 6, "estimated_tokens_saved": null}),
            ),
        ),
        (
            "subagent_compact_started",
            inner(
                json!({"kind": "compact_started", "turn_id": "inner", "trigger": "manual", "tokens_before": 900}),
            ),
        ),
        (
            "subagent_compact_ended",
            inner(json!({"kind": "compact_ended", "turn_id": "inner", "outcome": "cancelled"})),
        ),
        (
            "subagent_system_init",
            inner(json!({"kind": "system_init", "scene": "code", "tools": [], "mcp_servers": []})),
        ),
        (
            "subagent_turn_complete",
            inner(
                json!({"kind": "turn_complete", "stop_reason": "end_turn", "api_calls": 1, "tool_calls": 0, "usage": usage, "turn_id": "inner", "seq": 2}),
            ),
        ),
        (
            "subagent_nested",
            inner(inner(
                json!({"kind": "text_delta", "text": "deep", "turn_id": "inner"}),
            )),
        ),
        (
            "subagent_bare",
            json!({"kind": "subagent_progress", "agent_label": "general#00", "agent_session_id": "child", "agent_type": null, "parent_session_id": "", "parent_turn": 0, "event": {"kind": "text_delta", "text": "x", "turn_id": "inner"}}),
        ),
    ]
}

fn json_of<T: serde::Serialize>(frame: &T) -> Value {
    serde_json::to_value(frame).expect("a frame serializes")
}

fn frame(turn_id: Option<&str>, event: SessionEvent) -> SessionFrame {
    SessionFrame {
        session_id: Arc::from(SID),
        turn_id: turn_id.map(Arc::from),
        event,
    }
}

fn on_wire(frame: &SessionFrame) -> Value {
    SessionEventNotification::of(frame)
        .map(|n| json_of(&n))
        .unwrap_or(Value::Null)
}

fn in_turn(event: &AgentEvent) -> Value {
    on_wire(&frame(Some(TURN), SessionEvent::Agent(event.clone())))
}

fn between_turns(event: &AgentEvent) -> Value {
    if !emitted_outside_turns(event) {
        return Value::Null;
    }
    on_wire(&frame(None, SessionEvent::Agent(event.clone())))
}

fn daemon_frames() -> Vec<(&'static str, Value)> {
    let task = base::context::TaskInfo {
        task_id: "a1".into(),
        kind: base::context::TaskType::Agent,
        status: base::context::TaskStatus::Running,
        started_ms: 1,
        ended_ms: None,
        detail: json!({}),
        error: None,
        waiting_for: Vec::new(),
        usage: None,
        structured_output: None,
    };
    let task_event = |event: fn(base::context::TaskInfo) -> base::context::TaskEvent| {
        on_wire(&frame(None, SessionEvent::Task(event(task.clone()))))
    };
    let progress = base::context::TaskEvent::Progress {
        task_id: "a1".into(),
        appended: "out".into(),
        skipped_bytes: 0,
        from_byte: 0,
        next_byte: 3,
    };
    let goal = base::context::goal::GoalView {
        goal: base::context::goal::Goal {
            id: "g1".into(),
            revision: 1,
            objective: "ship".into(),
            phase: base::context::goal::GoalPhase::Active,
            max_rounds: 256,
            token_budget: None,
            rounds_started: 0,
            rounds_since_armed: 0,
            blocked_reason: None,
        },
        armed: true,
        tokens_used: 0,
    };
    vec![
        (
            "engine_stopped",
            on_wire(&frame(Some(TURN), SessionEvent::EngineStopped)),
        ),
        (
            "session_closed",
            on_wire(&frame(Some(TURN), SessionEvent::Closed)),
        ),
        (
            "task_started",
            task_event(|task| base::context::TaskEvent::Started { task }),
        ),
        (
            "task_updated",
            task_event(|task| base::context::TaskEvent::Updated { task }),
        ),
        (
            "task_finished",
            task_event(|task| base::context::TaskEvent::Finished { task }),
        ),
        (
            "task_progress",
            on_wire(&frame(None, SessionEvent::Task(progress))),
        ),
        (
            "goal_changed",
            on_wire(&frame(None, SessionEvent::GoalChanged(Some(goal)))),
        ),
        (
            "goal_cleared",
            on_wire(&frame(None, SessionEvent::GoalChanged(None))),
        ),
        (
            "extension_entry",
            on_wire(&frame(
                None,
                SessionEvent::ExtensionEntry(
                    json!({"ns": "host", "event": "note", "payload": {"a": 1}, "seq": 3}),
                ),
            )),
        ),
        (
            "rewound",
            on_wire(&frame(
                None,
                SessionEvent::Rewound(crate::session_pool::api::Rewound {
                    rewind_id: "r1".into(),
                    scope: crate::session_pool::api::RewindScope::Both,
                    cut: crate::session_pool::api::RewindCut {
                        to_turn: Some("t1".into()),
                        ..Default::default()
                    },
                    seq: 6,
                    files_restored: 3,
                    files_skipped: 0,
                    overwrote_external: vec!["a.txt".into()],
                }),
            )),
        ),
        (
            "permission_mode_changed",
            on_wire(&frame(
                None,
                SessionEvent::PermissionModeChanged(session_state::ModeChange {
                    mode: base::permission::PermissionMode::Plan,
                    source: session_state::ModeChangeSource::Host,
                }),
            )),
        ),
        (
            "subscription_dropped",
            json_of(&SessionEventNotification::subscription_dropped(SID)),
        ),
        (
            "plugin_call_hook_call",
            from_plugin_call(json!({"kind": "host_hook_call", "call_id": "hk_2",
                "hook_event": "PreToolUse", "input": {"tool_name": "Read"}, "timeout_ms": 10000,
                "cwd": "/repo", "depth": 0})),
        ),
        (
            "plugin_call_hook_call_resolved",
            from_plugin_call(json!({"kind": "host_hook_call_resolved", "call_id": "hk_2",
                "resolution": "answered"})),
        ),
        (
            "mcp_call_hook_call",
            from_mcp_call(json!({"kind": "host_hook_call", "call_id": "hk_3",
                "hook_event": "PreToolUse", "input": {"tool_name": "mcp__feishu__approval_create"},
                "timeout_ms": 10000, "cwd": "/repo", "depth": 0})),
        ),
    ]
}

fn from_plugin_call(event: Value) -> Value {
    from_host_call(
        crate::session_pool::api::HostCallOrigin::Plugin(
            crate::session_pool::api::PluginCallOrigin {
                function: "xflow.check".into(),
                run_id: Some("gate-7".into()),
            },
        ),
        event,
    )
}

fn from_mcp_call(event: Value) -> Value {
    from_host_call(
        crate::session_pool::api::HostCallOrigin::Mcp(crate::session_pool::api::McpCallOrigin {
            server: "feishu".into(),
            tool: "approval_create".into(),
            run_id: None,
        }),
        event,
    )
}

fn from_host_call(origin: crate::session_pool::api::HostCallOrigin, event: Value) -> Value {
    let event: AgentEvent = serde_json::from_value(event).unwrap();
    on_wire(&frame(
        None,
        SessionEvent::FromHostCall(Arc::new(origin), event),
    ))
}

fn render() -> Value {
    let agent: Vec<Value> = agent_samples()
        .into_iter()
        .map(|(case, sample)| {
            let event: AgentEvent =
                serde_json::from_value(sample.clone()).unwrap_or_else(|e| panic!("{case}: {e}"));
            json!({
                "case": case,
                "event": sample,
                "in_turn": in_turn(&event),
                "between_turns": between_turns(&event),
            })
        })
        .collect();
    let daemon: Vec<Value> = daemon_frames()
        .into_iter()
        .map(|(case, frame)| json!({"case": case, "frame": frame}))
        .collect();
    json!({"agent": agent, "daemon": daemon})
}

#[test]
fn every_session_frame_keeps_its_wire_shape() {
    let rendered = render();
    if std::env::var_os("AGIX_UPDATE_GOLDEN").is_some() {
        let text = serde_json::to_string_pretty(&rendered).unwrap() + "\n";
        std::fs::write(golden_path(), text).unwrap();
        return;
    }
    let golden: Value =
        serde_json::from_str(&std::fs::read_to_string(golden_path()).unwrap()).unwrap();
    for section in ["agent", "daemon"] {
        let want = golden[section].as_array().unwrap();
        let got = rendered[section].as_array().unwrap();
        assert_eq!(want.len(), got.len(), "{section}: case count");
        for (want, got) in want.iter().zip(got) {
            assert_eq!(want, got, "{section}/{}", want["case"]);
        }
    }
}

#[test]
fn the_listed_kinds_are_exactly_the_ones_the_samples_produce() {
    let rendered = render();
    let mut produced: Vec<String> = Vec::new();
    let mut collect = |frame: &Value| {
        let mut event = &frame["params"]["event"];
        while !event.is_null() {
            produced.push(event["kind"].as_str().unwrap().to_string());
            event = &event["event"];
        }
    };
    for case in rendered["agent"].as_array().unwrap() {
        collect(&case["in_turn"]);
        collect(&case["between_turns"]);
    }
    for case in rendered["daemon"].as_array().unwrap() {
        collect(&case["frame"]);
    }
    produced.sort();
    produced.dedup();
    let mut listed: Vec<String> = SessionEventPayload::KINDS
        .iter()
        .map(|k| k.to_string())
        .collect();
    listed.sort();
    assert_eq!(produced, listed);
}

#[test]
fn a_sub_agents_event_is_projected_like_the_parents_and_dropped_when_the_parent_would_drop_it() {
    let sample = |inner: Value| -> AgentEvent {
        serde_json::from_value(json!({
            "kind": "subagent_progress", "agent_label": "explore#1", "agent_session_id": "child",
            "agent_type": null, "parent_session_id": SID, "parent_turn": 1, "event": inner,
        }))
        .unwrap()
    };
    let wrapped = in_turn(&sample(json!({
        "kind": "compact_action", "strategy": "Snip", "messages_before": 9, "messages_after": 3,
        "turn_id": "inner", "dropped_rounds": null, "dropped_messages": null,
        "estimated_tokens_saved": null,
    })));
    let inner = &wrapped["params"]["event"]["event"];
    assert_eq!(inner["kind"], "compact", "{wrapped}");
    assert!(inner.get("turn_id").is_none(), "{wrapped}");

    let dropped = in_turn(&sample(json!({"kind": "system", "message": "x"})));
    assert!(dropped.is_null(), "{dropped}");
}

#[test]
fn a_whole_progress_figure_is_an_integer_and_a_fractional_one_keeps_its_fraction() {
    let progress = |value: f64| -> AgentEvent {
        serde_json::from_value(json!({
            "kind": "tool_progress", "tool_use_id": "toolu_1", "name": "Bash", "message": "m",
            "progress": value, "dropped": 0, "turn_id": "inner",
        }))
        .unwrap()
    };
    let whole = in_turn(&progress(2.0));
    assert!(whole["params"]["event"]["progress"].is_u64(), "{whole}");
    let fraction = in_turn(&progress(0.25));
    assert_eq!(fraction["params"]["event"]["progress"].as_f64(), Some(0.25));
}
