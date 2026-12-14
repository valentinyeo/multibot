use super::super::permissions::{codex_approval_result, parse_codex_permission_request};
use super::*;
use crate::providers::{TailActivity, read_history_page};
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_home(tag: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("multibotd-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn parse(line: &str) -> Incoming {
    parse_incoming(&serde_json::from_str(line).unwrap())
}

#[test]
fn incoming_messages_are_told_apart() {
    // Recorded from `codex app-server` 0.172.0.
    assert_eq!(
        parse(r#"{"id":1,"result":{"codexHome":"/home/u/.codex","platformFamily":"unix"}}"#),
        Incoming::Response {
            id: 1,
            result: Ok(json!({"codexHome":"/home/u/.codex","platformFamily":"unix"})),
        }
    );
    assert_eq!(
        parse(r#"{"id":2,"error":{"code":-32602,"message":"thread not found"}}"#),
        Incoming::Response {
            id: 2,
            result: Err("thread not found".into()),
        }
    );
    assert_eq!(
        parse(r#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"completed","items":[]}}}"#),
        Incoming::Notification {
            method: "turn/completed".into(),
            params: json!({"threadId":"t","turn":{"id":"u","status":"completed","items":[]}}),
        }
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","id":"approval-cmd","method":"item/commandExecution/requestApproval","params":{"command":"ls"}}"#),
        Incoming::Request {
            id: json!("approval-cmd"),
            method: "item/commandExecution/requestApproval".into(),
            params: json!({"command":"ls"}),
        }
    );
    assert_eq!(parse(r#"{"id":"text-id"}"#), Incoming::Ignored);
    assert_eq!(parse(r#"{}"#), Incoming::Ignored);
}

#[test]
fn permission_levels_map_onto_codex_policy_and_sandbox() {
    assert_eq!(
        permission_mode(None),
        ("never", "danger-full-access"),
        "a chat with no choice keeps full access"
    );
    assert_eq!(
        permission_mode(Some(PermissionLevel::FullAccess)),
        ("never", "danger-full-access")
    );
    assert_eq!(
        permission_mode(Some(PermissionLevel::Auto)),
        ("on-request", "workspace-write")
    );
    assert_eq!(
        permission_mode(Some(PermissionLevel::Ask)),
        ("on-request", "read-only")
    );
    assert_eq!(
        sandbox_policy("read-only"),
        json!({"type": "readOnly"})
    );
    assert_eq!(
        sandbox_policy("workspace-write"),
        json!({"type": "workspaceWrite"})
    );
    assert_eq!(
        sandbox_policy("danger-full-access"),
        json!({"type": "dangerFullAccess"})
    );
}

fn launch(owned: bool, path: PathBuf) -> CodexLaunch {
    CodexLaunch {
        session_id: "session".into(),
        pid: 1,
        bin: PathBuf::from("/bin/true"),
        cwd: Some("/repo".into()),
        thread: None,
        model: Some("gpt-6.1-sol".into()),
        effort: Some("high".into()),
        approval: "on-request",
        sandbox: "read-only",
        options: SessionOptions::default(),
        history_path: path,
        owned,
        text: "hello".into(),
    }
}

#[test]
fn turn_start_carries_the_turn_options_and_omits_unset_ones() {
    let dir = temp_home("codex-turn-params");
    let mut codex_launch = launch(true, dir.join("session.jsonl"));
    codex_launch.model = None;
    codex_launch.effort = None;
    let params = turn_params(&codex_launch, "thread-1", "hello");
    assert_eq!(params["threadId"], "thread-1");
    assert_eq!(params["input"][0]["type"], "text");
    assert_eq!(params["input"][0]["text"], "hello");
    assert_eq!(params["cwd"], "/repo");
    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["sandboxPolicy"], json!({"type": "readOnly"}));
    assert!(params.get("model").is_none(), "{params}");
    assert!(params.get("effort").is_none(), "{params}");
    let with_model = turn_params(&launch(true, dir.join("session.jsonl")), "thread-1", "hello");
    assert_eq!(with_model["model"], "gpt-6.1-sol");
    assert_eq!(with_model["effort"], "high");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_file_change_becomes_a_patch_the_parser_reads() {
    let item = json!({
        "id": "patch-1",
        "type": "fileChange",
        "status": "completed",
        "changes": [
            {"path": "src/main.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-old\n+new\n"},
            {"path": "src/new.rs", "kind": "add", "diff": "+fresh\n"},
        ],
    });
    let patch = apply_patch_input(&item);
    assert!(patch.contains("*** Update File: src/main.rs"), "{patch}");
    assert!(patch.contains("*** Add File: src/new.rs"), "{patch}");
    assert!(patch.contains("+new"), "{patch}");
    // The parser finds its path and diff lines through these exact markers.
    assert!(patch.contains("*** Begin Patch"), "{patch}");
    assert!(patch.contains("*** End Patch"), "{patch}");
}

#[test]
fn a_failed_command_says_so_in_its_output() {
    assert_eq!(command_output(&json!({"aggregatedOutput": "hi\n", "exitCode": 0})), "hi\n");
    assert_eq!(
        command_output(&json!({"aggregatedOutput": "boom", "exitCode": 2})),
        "boom\nProcess exited with code 2"
    );
    assert_eq!(command_output(&json!({"aggregatedOutput": null})), "");
}

#[test]
fn reasoning_keeps_its_summary_and_falls_back_to_content() {
    assert_eq!(
        reasoning_summary(&json!({"summary": ["first", "second"], "content": ["ignored"]})),
        "first\nsecond"
    );
    assert_eq!(
        reasoning_summary(&json!({"summary": [], "content": ["kept"]})),
        "kept"
    );
    assert!(
        reasoning_summary(&json!({"summary": null})).is_empty()
    );
}

#[test]
fn mirrored_items_parse_back_into_the_cards_the_desktop_draws() {
    use multibot_proto::MessageBlock;
    let home = temp_home("codex-mirror-items");
    let sink = home.join(".multibot/codex/session.jsonl");
    assert_eq!(
        mirror_item(&sink, &json!({"item": {"id": "m", "type": "agentMessage", "text": "done"}}), false),
        Some("done".to_string())
    );
    let _ = mirror_item(
        &sink,
        &json!({"item": {"id": "r", "type": "reasoning", "summary": ["thought"]}}),
        false,
    );
    let _ = mirror_item(
        &sink,
        &json!({"item": {"id": "c", "type": "commandExecution", "command": "echo hi", "cwd": "/repo"}}),
        true,
    );
    let _ = mirror_item(
        &sink,
        &json!({"item": {"id": "c", "type": "commandExecution", "command": "echo hi",
            "cwd": "/repo", "aggregatedOutput": "hi\n", "exitCode": 0}}),
        false,
    );
    let _ = mirror_item(
        &sink,
        &json!({"item": {"id": "p", "type": "fileChange", "status": "completed",
            "changes": [{"path": "a.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-x\n+y\n"}]}}),
        false,
    );
    let _ = mirror_item(
        &sink,
        &json!({"item": {"id": "mcp", "type": "mcpToolCall", "server": "runpod",
            "tool": "list_pods", "arguments": {"limit": 1}}}),
        true,
    );
    let _ = mirror_item(
        &sink,
        &json!({"item": {"id": "mcp", "type": "mcpToolCall", "server": "runpod",
            "tool": "list_pods", "arguments": {"limit": 1},
            "result": {"pods": ["a"]}}}),
        false,
    );
    let _ = mirror_item(
        &sink,
        &json!({"item": {"id": "w", "type": "webSearch", "query": "rust 2024"}}),
        false,
    );
    mirror_plan(
        &sink,
        &json!({"plan": [{"step": "read code", "status": "completed"},
                          {"step": "write code", "status": "inProgress"}]}),
    );
    mirror_token_usage(
        &sink,
        &json!({"tokenUsage": {
            "total": {"inputTokens": 100, "cachedInputTokens": 10, "outputTokens": 20,
                      "reasoningOutputTokens": 5, "totalTokens": 120},
            "last": {"inputTokens": 4, "cachedInputTokens": 0, "outputTokens": 6,
                     "reasoningOutputTokens": 1, "totalTokens": 10},
            "modelContextWindow": 200000}}),
    );
    mirror_turn_end(&sink, "completed");
    // A native rollout stays Codex's own file: nothing is ever written there.
    let native = home.join(".codex/sessions/rollout.jsonl");
    assert!(matches!(
        apply_codex_notification(
            &launch(false, native.clone()),
            "item/completed",
            &json!({"item": {"id": "m", "type": "agentMessage", "text": "done"}}),
        ),
        CodexEffect::None
    ));
    assert!(!native.exists());

    let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
    let names: Vec<&str> = page
        .messages
        .iter()
        .flat_map(|message| message.blocks.iter())
        .filter_map(|block| match block {
            MessageBlock::ToolUse { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        names,
        ["Thinking", "exec_command", "apply_patch", "runpod.list_pods", "WebSearch", "update_plan"]
    );
    assert!(page.messages.iter().any(|message| message.text == "done"));
    assert_eq!(page.todos.len(), 2);
    assert_eq!(page.todos[0].status, multibot_proto::TodoStatus::Completed);
    assert_eq!(page.todos[1].status, multibot_proto::TodoStatus::InProgress);
    assert_eq!(page.tail_activity, TailActivity::Idle);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn messages_without_an_id_still_reach_the_transcript() {
    let home = temp_home("codex-mirror-without-id");
    let sink = home.join(".multibot/codex/session.jsonl");
    assert_eq!(
        mirror_item(
            &sink,
            &json!({"item": {"type": "agentMessage", "text": "Shared live reply"}}),
            false
        ),
        Some("Shared live reply".to_string())
    );
    let _ = mirror_item(
        &sink,
        &json!({"item": {"type": "reasoning", "summary": ["thought"]}}),
        false,
    );
    let written = fs::read_to_string(&sink).unwrap();
    assert_eq!(written.lines().count(), 2, "{written}");
    assert!(!written.contains("\"id\""), "{written}");
    // A tool call pairs its start row with its completion row by id, so an id-less one has no
    // row to write.
    assert!(
        mirror_item(
            &sink,
            &json!({"item": {"type": "commandExecution", "command": "echo hi"}}),
            true
        )
        .is_none()
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn approval_requests_become_the_same_card_claude_posts() {
    let command = json!({"command": "cargo test", "cwd": "/repo", "reason": "Runs the suite",
        "commandActions": [], "itemId": "cmd", "threadId": "t", "turnId": "u", "startedAtMs": 1});
    let pending = parse_codex_permission_request(
        "session",
        &json!("approval-1"),
        "item/commandExecution/requestApproval",
        &command,
        7,
    )
    .unwrap();
    assert_eq!(pending.prompt.agent, AgentKind::Codex);
    assert_eq!(pending.prompt.tool_name, "Bash");
    assert_eq!(pending.prompt.summary, "cargo test");
    assert_eq!(pending.prompt.reason.as_deref(), Some("Runs the suite"));
    assert_eq!(pending.prompt.request_id, "approval-1");
    assert_eq!(pending.prompt.created_at_ms, 7);
    assert!(pending.prompt.can_allow_for_session);
    let detail = pending.prompt.detail.unwrap();
    assert!(detail.contains("/repo"), "{detail}");

    let file = json!({"grantRoot": "/repo", "reason": "Writes", "itemId": "p",
        "threadId": "t", "turnId": "u", "startedAtMs": 1});
    let pending = parse_codex_permission_request(
        "session",
        &json!(4),
        "item/fileChange/requestApproval",
        &file,
        1,
    )
    .unwrap();
    assert_eq!(pending.prompt.tool_name, "FileChange");
    assert_eq!(pending.prompt.summary, "Apply file changes under /repo");

    let question = json!({"isBlocking": true, "itemId": "q", "threadId": "t", "turnId": "u",
        "questions": [{"id": "q1", "header": "Mode", "question": "Which mode?"}]});
    let pending = parse_codex_permission_request(
        "session",
        &json!("ask-1"),
        "item/tool/requestUserInput",
        &question,
        1,
    )
    .unwrap();
    assert_eq!(pending.prompt.tool_name, "AskUserQuestion");
    assert_eq!(pending.prompt.summary, "Which mode?");
    assert!(!pending.prompt.can_allow_for_session);

    assert!(
        parse_codex_permission_request("s", &json!(1), "thread/read", &json!({}), 1).is_none()
    );
}

#[test]
fn approval_decisions_use_each_methods_own_vocabulary() {
    use PermissionDecision::{AllowForSession, AllowOnce, Deny};
    let deny = Deny { message: None };
    let command = json!({"permissions": {"fileSystem": {"read": ["/tmp"], "write": null}}});
    for (method, once, session, denied) in [
        ("item/commandExecution/requestApproval", "accept", "acceptForSession", "decline"),
        ("item/fileChange/requestApproval", "accept", "acceptForSession", "decline"),
        ("execCommandApproval", "approved", "approved_for_session", "denied"),
        ("applyPatchApproval", "approved", "approved_for_session", "denied"),
    ] {
        assert_eq!(
            codex_approval_result(method, &AllowOnce, &command),
            json!({"decision": once}),
            "{method}"
        );
        assert_eq!(
            codex_approval_result(method, &AllowForSession, &command),
            json!({"decision": session}),
            "{method}"
        );
        assert_eq!(
            codex_approval_result(method, &deny, &command),
            json!({"decision": denied}),
            "{method}"
        );
    }
    // Granting permissions echoes the profile that was asked for; denying grants nothing.
    assert_eq!(
        codex_approval_result("item/permissions/requestApproval", &AllowOnce, &command),
        json!({"permissions": command["permissions"]})
    );
    assert_eq!(
        codex_approval_result("item/permissions/requestApproval", &deny, &command),
        json!({"permissions": {}})
    );
    // A question always gets a valid answer shape, so the tool never waits forever.
    assert_eq!(
        codex_approval_result("item/tool/requestUserInput", &AllowOnce, &json!({})),
        json!({"answers": {}})
    );
}

#[test]
fn a_turn_that_fails_reports_the_hosts_own_message() {
    let dir = temp_home("codex-turn-failed");
    let owned = launch(true, dir.join("session.jsonl"));
    match apply_codex_notification(
        &owned,
        "turn/completed",
        &json!({"turn": {"id": "u", "status": "completed", "items": []}}),
    ) {
        CodexEffect::TurnFinished { ok, detail } => {
            assert!(ok);
            assert!(detail.is_none());
        }
        _ => panic!("a completed turn must end the turn"),
    }
    match apply_codex_notification(
        &owned,
        "turn/completed",
        &json!({"turn": {"id": "u", "status": "failed", "items": [],
            "error": {"message": "model exploded"}}}),
    ) {
        CodexEffect::TurnFinished { ok, detail } => {
            assert!(!ok);
            assert_eq!(detail.as_deref(), Some("model exploded"));
        }
        _ => panic!("a failed turn must end the turn"),
    }
    match apply_codex_notification(
        &owned,
        "turn/completed",
        &json!({"turn": {"id": "u", "status": "interrupted", "items": []}}),
    ) {
        CodexEffect::TurnFinished { ok, detail } => {
            assert!(ok, "a cancel is not a failure");
            assert!(detail.is_none());
        }
        _ => panic!("an interrupted turn must end the turn"),
    }
    match apply_codex_notification(
        &owned,
        "error",
        &json!({"error": {"message": "rate limited"}, "willRetry": true}),
    ) {
        CodexEffect::Error(message) => assert_eq!(message, "rate limited"),
        _ => panic!("a host error must surface"),
    }
    let raw = fs::read_to_string(&owned.history_path).unwrap();
    assert!(raw.contains("\"turn_completed\""), "{raw}");
    assert!(raw.contains("\"turn_aborted\""), "{raw}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_binary_without_the_protocol_is_probed_once_and_never_again() {
    let dir = temp_home("codex-app-server-probe");
    let bin = dir.join("codex");
    fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
    // A script stub is never run, so it can never answer for the protocol.
    assert!(!binary_supports_app_server(&bin));
    assert!(known_unsupported(&bin, "any-chat"));
    // A chat whose own thread could not open stays on `codex exec` by itself.
    let other = dir.join("codex-other");
    fs::write(&other, "#!/bin/sh\n").unwrap();
    app_server_support()
        .failed_sessions
        .insert("broken-chat".into());
    assert!(known_unsupported(&other, "broken-chat"));
    assert!(!known_unsupported(&other, "healthy-chat"));
    fs::remove_dir_all(dir).unwrap();
}
