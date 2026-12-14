use super::*;
use crate::providers::discover_all_sessions;
use serde_json::json;

#[test]
fn parses_codex_rollout_dedup_tools_patch_plan_and_prompt() {
    let patch = "*** Begin Patch\n*** Update File: src/app.rs\n@@ -1,2 +1,2 @@\n fn main() {\n-    println!(\"old\");\n+    println!(\"new\");\n }\n*** End Patch";
    let lines = vec![
        json!({"type":"session_meta","timestamp":"2026-11-26T10:00:00Z","payload":{"id":"codex-sess-1","cwd":"/repo/codex"}}),
        json!({"type":"turn_context","timestamp":"2026-11-26T10:00:00Z","payload":{"model":"gpt-5.3-codex","cwd":"/repo/codex"}}),
        // Duplicate user utterance emitted via event_msg + response_item
        json!({"type":"event_msg","timestamp":"2026-11-26T10:00:01Z","payload":{"type":"user_message","message":"Update app"}}),
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:01Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Update app"}]}}),
        // Developer message should be ignored
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:01Z","payload":{"type":"message","role":"developer","content":[{"type":"text","text":"internal system"}]}}),
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:02Z","payload":{"type":"custom_tool_call","call_id":"p1","name":"apply_patch","input":patch}}),
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:03Z","payload":{"type":"custom_tool_call_output","call_id":"p1","output":"Success"}}),
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:04Z","payload":{"type":"local_shell_call","call_id":"sh1","action":{"command":["cargo","test"]}}}),
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:05Z","payload":{"type":"local_shell_call_output","call_id":"sh1","output":"Exit code: 1\nError: test failed"}}),
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:06Z","payload":{"type":"function_call","call_id":"plan1","name":"update_plan","arguments":json!({"plan":[{"step":"Patch app","status":"completed"},{"step":"Verify","status":"in_progress"}]}).to_string()}}),
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:07Z","payload":{"type":"function_call_output","call_id":"plan1","output":"ok"}}),
        json!({"type":"response_item","timestamp":"2026-11-26T10:00:08Z","payload":{"type":"function_call","call_id":"ask1","name":"request_user_input","arguments":json!({"questions":[{"question":"Ship now?","header":"Ship","options":[{"label":"Yes","description":"Deploy"}]}]}).to_string()}}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = CodexProvider.parse_slice(payload.as_bytes(), 0);

    assert_eq!(parsed.session_id_hint.as_deref(), Some("codex-sess-1"));
    assert_eq!(parsed.cwd.as_deref(), Some("/repo/codex"));
    assert_eq!(parsed.model.as_deref(), Some("gpt-5.3-codex"));
    // Duplicate user message suppressed, developer message ignored -> 1 user + 1 assistant
    assert_eq!(parsed.messages.len(), 2);
    assert_eq!(parsed.messages[0].role, MessageRole::User);
    assert_eq!(parsed.messages[0].text, "Update app");

    let assistant = &parsed.messages[1];
    assert_eq!(assistant.role, MessageRole::Assistant);

    // apply_patch diff + Completed
    let patch_blk = assistant
        .blocks
        .iter()
        .find_map(|b| match b {
            MessageBlock::ToolUse {
                call_id,
                summary,
                status,
                diff,
                ..
            } if call_id == "p1" => Some((summary, status, diff)),
            _ => None,
        })
        .unwrap();
    assert_eq!(patch_blk.0, "Edited app.rs +1 -1");
    assert_eq!(*patch_blk.1, ToolStatus::Completed);
    assert_eq!(
        patch_blk.2.as_ref().unwrap().path.as_deref(),
        Some("src/app.rs")
    );

    // local_shell_call failed
    let shell_status = assistant
        .blocks
        .iter()
        .find_map(|b| match b {
            MessageBlock::ToolUse {
                call_id, status, ..
            } if call_id == "sh1" => Some(*status),
            _ => None,
        })
        .unwrap();
    assert_eq!(shell_status, ToolStatus::Error);

    // update_plan todos
    assert_eq!(parsed.todos.len(), 2);
    assert_eq!(parsed.todos[0].content, "Patch app");
    assert_eq!(parsed.todos[0].status, TodoStatus::Completed);

    // request_user_input -> QuestionPrompt
    assert!(parsed.has_pending_question);
    assert_eq!(parsed.tail_activity, TailActivity::AwaitingUserInput);
    assert!(assistant.blocks.iter().any(|b| matches!(
        b,
        MessageBlock::QuestionPrompt { prompt_id, provider, .. }
            if prompt_id == "ask1" && provider == "codex"
    )));
}

#[test]
fn codex_discovers_nested_rollout_and_session_meta() {
    let dir = std::env::temp_dir().join(format!("multibotd-codex-disc-{}", std::process::id()));
    let nested = dir.join(".codex/sessions/2026/11/26");
    fs::create_dir_all(&nested).unwrap();
    let path = nested.join("rollout-2026-11-26-11111111-2222-3333-4444-555555555555.jsonl");
    fs::write(
        &path,
        concat!(
            r#"{"type":"session_meta","payload":{"id":"11111111-2222-3333-4444-555555555555","cwd":"/work/api"}}"#,
            "\n",
            r#"{"type":"event_msg","timestamp":"2026-11-26T10:01:00Z","payload":{"type":"agent_message","message":"codex ready"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].agent, AgentKind::Codex);
    assert_eq!(sessions[0].id, "11111111-2222-3333-4444-555555555555");
    assert_eq!(sessions[0].cwd.as_deref(), Some("/work/api"));
    assert_eq!(
        sessions[0].last_assistant_preview.as_deref(),
        Some("codex ready")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn codex_header_meta_reports_the_latest_turn_context_model_not_the_first() {
    let dir =
        std::env::temp_dir().join(format!("multibotd-codex-turn-model-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let nested = dir.join(".multibot/codex");
    fs::create_dir_all(&nested).unwrap();
    let path = nested.join("chat.jsonl");
    fs::write(
        &path,
        concat!(
            r#"{"type":"session_meta","payload":{"id":"turn-model","cwd":"/repo"}}"#,
            "\n",
            r#"{"type":"turn_context","payload":{"model":"gpt-6.1-sol","effort":"medium"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"first turn"}]}}"#,
            "\n",
            r#"{"type":"turn_context","payload":{"model":"gpt-6.3-astra","effort":"high"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let header = super::parser::codex_header_meta(&path);
    assert_eq!(header.model.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(header.effort, Some(multibot_proto::EffortLevel::High));

    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].model.as_deref(), Some("gpt-6.3-astra"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn codex_scrubs_inline_60kb_base64_in_user_and_assistant_text() {
    let blob = "B".repeat(60_000);
    let lines = vec![
        json!({"type":"event_msg","timestamp":"2026-11-26T10:00:01Z","payload":{"type":"user_message","message":format!("User img data:image/png;base64,{blob} end")}}),
        json!({"type":"event_msg","timestamp":"2026-11-26T10:00:02Z","payload":{"type":"agent_message","message":format!("Agent img data:image/jpeg;base64,{blob} end")}}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = CodexProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.len(), 2);
    assert_eq!(parsed.messages[0].text, "User img [image omitted] end");
    assert_eq!(parsed.messages[1].text, "Agent img [image omitted] end");
}

#[test]
fn codex_interrupted_or_superseded_request_user_input_is_not_pending() {
    let req_line = json!({
        "type": "response_item",
        "timestamp": "2026-11-26T10:00:01Z",
        "payload": {
            "type": "function_call",
            "call_id": "rq_stale",
            "name": "request_user_input",
            "arguments": json!({"questions":[{"question":"Proceed?","header":"Go","options":[{"label":"Yes","description":"Run"}]}]}).to_string()
        }
    });

    // Case 1: Aborted right after request_user_input
    let aborted_payload = format!(
        "{req_line}\n{}\n",
        json!({"type":"event_msg","timestamp":"2026-11-26T10:00:02Z","payload":{"type":"turn_aborted"}})
    );
    let p_abort = CodexProvider.parse_slice(aborted_payload.as_bytes(), 0);
    assert!(!p_abort.has_pending_question);
    assert_eq!(p_abort.tail_activity, TailActivity::Idle);
    assert!(!p_abort.messages.iter().any(|m| {
        m.blocks
            .iter()
            .any(|b| matches!(b, MessageBlock::QuestionPrompt { .. }))
    }));

    // Case 2: Superseded by later user + assistant turn
    let superseded_payload = format!(
        "{aborted_payload}{}\n{}\n",
        json!({"type":"event_msg","timestamp":"2026-11-26T10:00:03Z","payload":{"type":"user_message","message":"Do something else"}}),
        json!({"type":"event_msg","timestamp":"2026-11-26T10:00:04Z","payload":{"type":"agent_message","message":"All finished"}})
    );
    let dir = std::env::temp_dir().join(format!("multibotd-codex-stale-q-{}", std::process::id()));
    let nested = dir.join(".codex/sessions/2026/11/26");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("rollout-stale.jsonl"), &superseded_payload).unwrap();

    let p_sup = CodexProvider.parse_slice(superseded_payload.as_bytes(), 0);
    assert!(!p_sup.has_pending_question);
    assert_eq!(p_sup.tail_activity, TailActivity::Idle);
    assert!(!p_sup.messages.iter().any(|m| {
        m.blocks
            .iter()
            .any(|b| matches!(b, MessageBlock::QuestionPrompt { .. }))
    }));

    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].needs_attention);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn codex_extract_header_meta_scrubs_base64_in_event_msg_and_response_item_titles() {
    let dir =
        std::env::temp_dir().join(format!("multibotd-codex-title-b64-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let nested = dir.join(".codex/sessions/2026/11/27");
    fs::create_dir_all(&nested).unwrap();

    let raw_b64 = "Q".repeat(300);
    // Fixture 1: event_msg / user_message with data URI and >=256-char raw base64
    let f1 = nested.join("rollout-2026-11-27-aaaa1111-2222-3333-4444-555555555555.jsonl");
    let f1_content = format!(
        "{}\n{}\n",
        json!({"type":"session_meta","payload":{"id":"codex-title-event","cwd":"/repo"}}),
        json!({"type":"event_msg","timestamp":"2026-11-27T10:00:00Z","payload":{"type":"user_message","message":format!("Look data:image/png;base64,iVBORw0KGgo= and {raw_b64} please")}})
    );
    fs::write(&f1, f1_content).unwrap();

    // Fixture 2: response_item / message (role == "user") with data:image/webp URI
    let f2 = nested.join("rollout-2026-11-27-bbbb1111-2222-3333-4444-555555555555.jsonl");
    let f2_content = format!(
        "{}\n{}\n",
        json!({"type":"session_meta","payload":{"id":"codex-title-resp","cwd":"/repo"}}),
        json!({"type":"response_item","timestamp":"2026-11-27T10:00:01Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"See data:image/webp;base64,UklGRh4AAABXRUJQ"}]}})
    );
    fs::write(&f2, f2_content).unwrap();

    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 2);

    let s1 = sessions
        .iter()
        .find(|s| s.id == "codex-title-event")
        .unwrap();
    assert_eq!(s1.title, "Look [image omitted] and [image omitted] please");
    assert!(!s1.title.contains("data:image"));
    assert!(!s1.title.contains("QQQQ"));

    let s2 = sessions
        .iter()
        .find(|s| s.id == "codex-title-resp")
        .unwrap();
    assert_eq!(s2.title, "See [image omitted]");
    assert!(!s2.title.contains("data:image"));
    assert!(!s2.title.contains("UklGR"));

    // Also verify bare >=256-char raw base64 in input_image url is omitted cleanly
    let bare_img_payload = format!(
        "{}\n",
        json!({"type":"response_item","timestamp":"2026-11-27T10:00:02Z","payload":{"type":"message","role":"user","content":[{"type":"input_image","image_url":raw_b64}]}})
    );
    let parsed_img = CodexProvider.parse_slice(bare_img_payload.as_bytes(), 0);
    assert_eq!(parsed_img.messages.len(), 1);
    assert_eq!(parsed_img.messages[0].text, "[image omitted]");
    assert!(
        !parsed_img.messages[0]
            .blocks
            .iter()
            .any(|b| matches!(b, MessageBlock::Image { .. }))
    );

    let _ = fs::remove_dir_all(&dir);
}
