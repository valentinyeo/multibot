use super::*;
use crate::providers::discover_all_sessions;
use serde_json::json;

#[test]
fn antigravity_discovers_all_roots_preferring_multibot_history() {
    let dir = std::env::temp_dir().join(format!("multibotd-agy-disc-{}", std::process::id()));
    let hosted = hosted_history_path(&dir, "agy-1");
    append_history_record(
        &hosted,
        &json!({"type":"multibot_meta","session_id":"agy-1","agent":"antigravity","cwd":"/repo","title":"Hosted Agy","model":"gemini-4"}),
    )
    .unwrap();
    append_history_record(
        &hosted,
        &json!({"type":"multibot_history","row":{"id":"u1","role":"user","timestamp_ms":1000,"text":"Fix tests"}}),
    )
    .unwrap();
    append_history_record(
        &hosted,
        &json!({"type":"multibot_history","row":{"id":"a1","role":"assistant","timestamp_ms":2000,"text":"Tests fixed"}}),
    )
    .unwrap();

    let brain_dir = dir.join(".gemini/antigravity/brain");
    fs::create_dir_all(&brain_dir).unwrap();
    fs::write(
        brain_dir.join("legacy-session.jsonl"),
        r#"{"role":"user","text":"Legacy brain prompt","timestamp_ms":500}"#.to_string() + "\n",
    )
    .unwrap();

    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 2);
    let hosted_s = sessions.iter().find(|s| s.id == "agy-1").unwrap();
    assert_eq!(hosted_s.title, "Hosted Agy");
    assert_eq!(hosted_s.model.as_deref(), Some("gemini-4"));
    assert_eq!(
        hosted_s.last_assistant_preview.as_deref(),
        Some("Tests fixed")
    );
    assert!(Path::new(&hosted_s.source_path).starts_with(dir.join(".multibot").join("history")));

    let legacy_s = sessions.iter().find(|s| s.id == "legacy-session").unwrap();
    assert_eq!(legacy_s.title, "Legacy brain prompt");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn antigravity_parses_stream_json_and_daemon_history_rows() {
    let stream_lines = vec![
        json!({"event":"init","conversation_id":"conv-42","model":"gemini-4-neon"}),
        json!({"event":"step_update","step_update":{"step_type":"user_input","step_index":0,"state":"DONE","text":"Refactor parser"}}),
        json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,"state":"RUNNING","tool_name":"edit_file","tool_info":{"parameters":{"file_path":"src/lib.rs","old_string":"a","new_string":"b"}}}}),
        json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,"state":"DONE","tool_name":"edit_file","tool_info":{"output":"updated"}}}),
        json!({"event":"step_update","step_update":{"step_type":"agent_response","step_index":2,"state":"RUNNING","text_delta":"Hello "}}),
        json!({"event":"step_update","step_update":{"step_type":"agent_response","step_index":2,"state":"DONE","text_delta":"world!"}}),
        json!({"event":"result","result":{"status":"SUCCESS","conversation_id":"conv-42","response":"fallback"}}),
    ];
    let payload: String = stream_lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);

    assert_eq!(parsed.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(parsed.tail_activity, TailActivity::Idle);
    // user + assistant(tool) + assistant(agent_response); fallback suppressed because text_delta was emitted
    assert_eq!(parsed.messages.len(), 3);
    assert_eq!(parsed.messages[0].text, "Refactor parser");
    assert_eq!(parsed.messages[2].text, "Hello world!");

    let tool_blk = parsed.messages[1]
        .blocks
        .iter()
        .find_map(|b| match b {
            MessageBlock::ToolUse {
                call_id,
                summary,
                status,
                diff,
                output,
                ..
            } => Some((call_id, summary, status, diff, output)),
            _ => None,
        })
        .unwrap();
    assert_eq!(tool_blk.0, "agy-tool-1");
    assert_eq!(tool_blk.1, "Edited lib.rs +1 -1");
    assert_eq!(*tool_blk.2, ToolStatus::Completed);
    assert_eq!(tool_blk.3.as_ref().unwrap().added, 1);
    assert_eq!(tool_blk.4.as_deref(), Some("updated"));

    // Also test fallback result.response when no text_delta was emitted
    let fallback_payload = format!(
        "{}\n",
        json!({"event":"result","result":{"status":"SUCCESS","response":"Final fallback answer"}})
    );
    let parsed_fb = AntigravityProvider.parse_slice(fallback_payload.as_bytes(), 0);
    assert_eq!(parsed_fb.messages.len(), 1);
    assert_eq!(parsed_fb.messages[0].text, "Final fallback answer");
}

#[test]
fn antigravity_parses_multibot_history_and_legacy_multiprompt_history() {
    let lines = vec![
        json!({"type":"multibot_history","row":{"id":"t1","role":"tool","name":"Bash","summary":"Ran cargo check","detail":"cargo check","status":"running"}}),
        json!({"type":"multiprompt_history","row":{"id":"t1","role":"tool_result","status":"ok","output":"Finished"}}),
        json!({"type":"multibot_history","row":{"id":"a1","role":"assistant","text":"All green","todos":[{"content":"Check","status":"completed"}]}}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.len(), 2);
    assert_eq!(parsed.todos.len(), 1);
    assert_eq!(parsed.todos[0].status, TodoStatus::Completed);
    let status = parsed.messages[0].blocks.iter().find_map(|b| match b {
        MessageBlock::ToolUse { status, .. } => Some(*status),
        _ => None,
    });
    assert_eq!(status, Some(ToolStatus::Completed));
}

#[test]
fn antigravity_scrubs_inline_60kb_base64_and_extracts_raw_stream_meta() {
    let blob = "C".repeat(60_000);
    let stream_lines = vec![
        json!({"event":"init","conversation_id":"conv-stream-99","model":"gemini-4-pro"}),
        json!({"event":"step_update","step_update":{"step_type":"user_input","step_index":0,"state":"DONE","text":format!("Inspect data:image/png;base64,{blob} please")}}),
        json!({"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":format!("Result data:image/webp;base64,{blob} ok")}}),
    ];
    let payload: String = stream_lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.session_id_hint.as_deref(), Some("conv-stream-99"));
    assert_eq!(
        parsed.title_hint.as_deref(),
        Some("Inspect [image omitted] please")
    );
    assert_eq!(parsed.messages.len(), 2);
    assert_eq!(parsed.messages[0].text, "Inspect [image omitted] please");
    assert_eq!(parsed.messages[1].text, "Result [image omitted] ok");

    // Verify ListSessions / discover_all_sessions also picks up conversation_id & user_input title
    let dir = std::env::temp_dir().join(format!("multibotd-agy-raw-stream-{}", std::process::id()));
    let brain = dir.join(".gemini/antigravity/brain");
    fs::create_dir_all(&brain).unwrap();
    fs::write(brain.join("stream_file.jsonl"), &payload).unwrap();

    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "conv-stream-99");
    assert_eq!(sessions[0].title, "Inspect [image omitted] please");
    assert_eq!(sessions[0].model.as_deref(), Some("gemini-4-pro"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn antigravity_scrubs_base64_in_tool_summary_diff_todos_and_meta_title() {
    let dir = std::env::temp_dir().join(format!("multibotd-agy-b64-scrub-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let hosted = hosted_history_path(&dir, "agy-b64");
    let raw_b64 = "Z".repeat(300);

    append_history_record(
        &hosted,
        &json!({
            "type": "multibot_meta",
            "session_id": "agy-b64",
            "agent": "antigravity",
            "cwd": "/repo",
            "title": "Cap data:image/png;base64,iVBORw0KGgo= title"
        }),
    )
    .unwrap();
    append_history_record(
        &hosted,
        &json!({
            "type": "multibot_history",
            "row": {
                "id": "t-b64",
                "role": "tool",
                "name": "Bash",
                "summary": format!("Cap data:image/png;base64,iVBORw0KGgo=  extra\nspaces {raw_b64}"),
                "detail": "ok",
                "status": "completed",
                "diff": {
                    "path": "src/img.ts",
                    "added": 1,
                    "removed": 0,
                    "lines": ["+const img = \"data:image/png;base64,iVBORw0KGgo=\";"],
                    "truncated_lines": 0
                },
                "todos": [
                    {"content": format!("Check data:image/png;base64,iVBORw0KGgo= and {raw_b64}"), "status": "in_progress"}
                ]
            }
        }),
    )
    .unwrap();

    let bytes = fs::read(&hosted).unwrap();
    let parsed = AntigravityProvider.parse_slice(&bytes, 0);
    assert_eq!(parsed.messages.len(), 1);
    let tool_blk = parsed.messages[0]
        .blocks
        .iter()
        .find_map(|b| match b {
            MessageBlock::ToolUse { summary, diff, .. } => Some((summary, diff)),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        tool_blk.0,
        "Cap [image omitted] extra spaces [image omitted]"
    );
    assert!(tool_blk.0.chars().count() <= MAX_TOOL_SUMMARY_CHARS);
    assert!(!tool_blk.0.contains("data:image"));
    assert!(!tool_blk.0.contains("ZZZZ"));

    let diff = tool_blk.1.as_ref().unwrap();
    assert_eq!(diff.lines, vec!["+const img = \"[image omitted]\";"]);

    assert_eq!(parsed.todos.len(), 1);
    assert_eq!(
        parsed.todos[0].content,
        "Check [image omitted] and [image omitted]"
    );

    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, "Cap [image omitted] title");
    let preview = sessions[0].last_assistant_preview.as_deref().unwrap();
    assert_eq!(preview, "New chat");
    assert!(!preview.contains("data:image"));
    assert!(!preview.contains("iVBOR"));
    assert!(!preview.contains("ZZZZ"));

    let _ = fs::remove_dir_all(&dir);
}

/// A real `agy` brain transcript nests its rows under `<uuid>/.system_generated/logs/` and
/// stamps them with a different layout (`USER_INPUT` / `PLANNER_RESPONSE` + `created_at`).
fn seed_native_brain_transcript(home: &Path, conversation: &str) -> PathBuf {
    let path = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join(conversation)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines = [
        json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-27T16:24:09Z",
            "content": "<USER_REQUEST>\nkeep my chats responsive\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-11-27T17:24:09+01:00.\n</ADDITIONAL_METADATA>"
        }),
        json!({
            "step_index": 1,
            "source": "SYSTEM_SDK",
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "created_at": "2026-11-27T16:24:09Z",
            "content": "<SYSTEM_MESSAGE>\nreminder the agent must ignore\n</SYSTEM_MESSAGE>"
        }),
        json!({
            "step_index": 2,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-11-27T16:24:11Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 21,
            "content": "On it."
        }),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    fs::write(&path, payload).unwrap();
    path
}

#[test]
fn native_brain_transcript_parses_into_the_users_words() {
    let dir = std::env::temp_dir().join(format!("multibotd-agy-native-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let path = seed_native_brain_transcript(&dir, conversation);

    let parsed = AntigravityProvider.parse_slice(&fs::read(&path).unwrap(), 0);
    assert_eq!(
        parsed.title_hint.as_deref(),
        Some("keep my chats responsive")
    );
    assert_eq!(parsed.messages.len(), 3, "{:?}", parsed.messages);
    assert_eq!(parsed.messages[0].role, MessageRole::User);
    assert_eq!(parsed.messages[0].text, "keep my chats responsive");
    assert!(parsed.messages[1].text.is_empty());
    assert_eq!(parsed.messages[2].role, MessageRole::Assistant);
    assert_eq!(parsed.messages[2].text, "On it.");
    assert_eq!(parsed.tail_activity, TailActivity::Idle);
    assert_eq!(parsed.model.as_deref(), Some("gemini-4-neon-high"));
    assert!(parsed.messages[0].timestamp_ms.is_some());

    // One conversation, one entry: the daemon must not list it twice.
    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0].id, conversation);
    assert_eq!(sessions[0].title, "keep my chats responsive");
    assert_eq!(sessions[0].source_path, path.to_string_lossy());
    assert_eq!(
        native_brain_transcript(&dir, conversation),
        Some(path.clone())
    );
    assert_eq!(transcript_target(&dir, conversation, &path), path);
    assert_eq!(resolve_transcript(&dir, conversation, &path), path);
    let page = crate::continuity::read_page(
        &dir,
        conversation,
        AgentKind::Antigravity,
        &path,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(page.messages.last().unwrap().text, "On it.");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn native_full_transcript_discovery_returns_one_untruncated_session() {
    let dir = std::env::temp_dir().join(format!("multibotd-agy-full-{}", std::process::id()));
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let compact = seed_native_brain_transcript(&dir, conversation);
    let full = compact.with_file_name("transcript_full.jsonl");
    fs::copy(&compact, &full).unwrap();
    let text = "Read [Title](https://example.com/unbroken)\n\n**Still bold**";
    append_history_record(&full, &json!({"type":"PLANNER_RESPONSE", "content":text})).unwrap();
    append_history_record(
        &compact,
        &json!({"type":"PLANNER_RESPONSE", "content":"Read [Title](https://example.com/\n<truncated 129 bytes>\n**Still bold**", "truncated_fields":["content"]}),
    )
    .unwrap();

    for compact_exists in [true, false] {
        if !compact_exists {
            fs::remove_file(&compact).unwrap();
        }
        assert_eq!(
            native_brain_transcript(&dir, conversation),
            Some(full.clone())
        );
        assert_eq!(brain_conversation_id(&full).as_deref(), Some(conversation));
        let paths = AntigravityProvider.discover_paths(&dir, 10, &|_, _| true);
        assert_eq!(paths.len(), 1, "{paths:?}");
        assert_eq!(paths[0].0, full);
        let sessions = discover_all_sessions(&dir, 10);
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        assert_eq!(sessions[0].id, conversation);
        assert_eq!(sessions[0].source_path, full.to_string_lossy());
        let page = crate::continuity::read_page(
            &dir,
            conversation,
            AgentKind::Antigravity,
            Path::new(&sessions[0].source_path),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(page.messages.last().unwrap().text, text);
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cached_compact_source_reads_its_full_transcript_sibling() {
    let dir = std::env::temp_dir().join(format!("multibotd-agy-cached-{}", std::process::id()));
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let compact = dir.join("cached/.system_generated/logs/transcript.jsonl");
    append_history_record(
        &compact,
        &json!({"type":"PLANNER_RESPONSE", "content":"Older compact reply"}),
    )
    .unwrap();
    let full = compact.with_file_name("transcript_full.jsonl");
    let text = "[Full reply](https://example.com/full)\n\n**No cuts**";
    append_history_record(&full, &json!({"type":"PLANNER_RESPONSE", "content":text})).unwrap();

    assert_eq!(transcript_target(&dir, conversation, &compact), full);
    assert_eq!(resolve_transcript(&dir, conversation, &compact), full);
    let page = crate::continuity::read_page(
        &dir,
        conversation,
        AgentKind::Antigravity,
        &compact,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(page.messages.last().unwrap().text, text);
    assert_eq!(page.file_size, full.metadata().unwrap().len());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn native_activity_exposes_thinking_tools_and_paired_outputs() {
    let planner = json!({"type":"PLANNER_RESPONSE", "status":"DONE", "thinking":"\nInspecting files\nMore reasoning", "tool_calls":[{"name":"read_file", "args":{"Path":"/repo/src/main.rs"}}]});
    let mut payload = format!("{planner}\n");
    let inflight = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(inflight.messages.len(), 1);
    assert!(inflight.messages[0].text.is_empty());
    assert!(
        matches!(&inflight.messages[0].blocks[0], MessageBlock::ToolUse {name, summary, status: ToolStatus::Completed, ..} if name == "Thinking" && summary == "Inspecting files")
    );
    assert!(
        matches!(&inflight.messages[0].blocks[1], MessageBlock::ToolUse {name, summary, status: ToolStatus::Running, output: None, ..} if name == "read_file" && summary.contains("main.rs"))
    );
    assert_eq!(inflight.tail_activity, TailActivity::Working);
    assert!(inflight.last_assistant_preview.is_none());
    payload.push_str(&format!(
        "{}\n",
        json!({"type":"GENERIC", "status":"DONE", "content":"file contents"})
    ));
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.len(), 1);
    assert!(
        matches!(&parsed.messages[0].blocks[1], MessageBlock::ToolUse {status: ToolStatus::Completed, output: Some(output), ..} if output == "file contents")
    );
    assert_eq!(parsed.tail_activity, TailActivity::Working);
    payload.push_str(&format!(
        "{}\n",
        json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":"All done"})
    ));
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.last().unwrap().text, "All done");
    assert_eq!(parsed.last_assistant_preview.as_deref(), Some("All done"));
    assert_eq!(parsed.tail_activity, TailActivity::Idle);
}

#[test]
fn native_system_activity_stays_hidden_without_changing_preview_or_activity() {
    for working in [true, false] {
        let mut payload = if working {
            format!(
                "{}\n",
                json!({"type":"PLANNER_RESPONSE", "status":"RUNNING", "content":"Working answer"})
            )
        } else {
            format!(
                "{}\n",
                json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":"Clean answer"})
            )
        };
        for kind in ["SYSTEM_MESSAGE", "CHECKPOINT", "USER_INPUT"] {
            payload.push_str(&format!("{}\n", json!({"type":kind, "source":"SYSTEM_SDK", "title":"Not a title", "content":"\nBackground notice\nDetails"})));
        }
        let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
        assert_eq!(parsed.messages.len(), 4);
        assert_eq!(
            parsed.tail_activity,
            if working {
                TailActivity::Working
            } else {
                TailActivity::Idle
            }
        );
        assert_eq!(
            parsed.last_assistant_preview.as_deref(),
            if working { None } else { Some("Clean answer") }
        );
        assert!(parsed.title_hint.is_none());
        for message in &parsed.messages[1..] {
            assert!(message.text.is_empty());
            assert!(
                matches!(&message.blocks[0], MessageBlock::ToolUse {status: ToolStatus::Completed, summary, detail, ..} if summary == "Background notice" && detail.contains("Details"))
            );
        }
    }
}

#[test]
fn native_system_message_quoting_a_user_request_tag_is_a_collapsed_system_block() {
    // Real Antigravity shape: a background wake whose `<SYSTEM_MESSAGE>` quotes the stdout of
    // a command that printed a transcript containing `<USER_REQUEST>`.
    let system_content = "The following is a <SYSTEM_MESSAGE> not actually sent by the user. Reply with a brief acknowledgement.\n\n<SYSTEM_MESSAGE>\n[Message] from system:\nCommand output:\nNone USER_INPUT <USER_REQUEST> /poteto-mode fix the sidebar\n=== ALL PROD DEPLOYS ===\n</SYSTEM_MESSAGE>";
    let human_content = "<USER_REQUEST>\nkeep my chats responsive\n</USER_REQUEST>\n<SYSTEM_MESSAGE>\nreminder the agent must ignore\n</SYSTEM_MESSAGE>";
    let payload = format!(
        "{}\n{}\n",
        json!({"type":"SYSTEM_MESSAGE","source":"SYSTEM","content":system_content}),
        json!({"type":"USER_INPUT","source":"USER_EXPLICIT","content":human_content})
    );
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.len(), 2);

    let system = &parsed.messages[0];
    assert_ne!(system.role, MessageRole::User);
    assert!(
        system.text.is_empty(),
        "system row leaked user text: {:?}",
        system.text
    );
    assert!(
        matches!(&system.blocks[0], MessageBlock::ToolUse {name, detail, status: ToolStatus::Completed, ..} if name == "System" && detail.contains("=== ALL PROD DEPLOYS ===")),
        "expected a collapsed system block, got {:?}",
        system.blocks
    );

    let human = &parsed.messages[1];
    assert_eq!(human.role, MessageRole::User);
    assert_eq!(human.text, "keep my chats responsive");

    // A prompt that itself quotes a `<SYSTEM_MESSAGE>` block is still the user's own words.
    assert!(!has_top_level_user_request(system_content));
    assert!(has_top_level_user_request(human_content));
    let quoted = "<USER_REQUEST>quote <SYSTEM_MESSAGE>noise</SYSTEM_MESSAGE> please</USER_REQUEST>";
    assert!(has_top_level_user_request(quoted));
    assert_eq!(native_user_text(quoted), "quote  please");
    let unclassified = native_user_text(system_content);
    assert!(
        !unclassified.contains("ALL PROD DEPLOYS") && !unclassified.contains("USER_REQUEST"),
        "system row text must never carry command output: {unclassified:?}"
    );
}

#[test]
fn native_user_text_restores_collapsed_skill_quote() {
    let content = "<USER_REQUEST>\n/poteto-mode /correct > How to enforce it: Add a Vstack Stop hook blocking any reply or ticket that suggests paid minutes or higher limits, backed by a settled decision.\n\nhow would lauren tan do this?\n</USER_REQUEST>";
    assert_eq!(
        native_user_text(content),
        "/poteto-mode /correct\n\n> How to enforce it: Add a Vstack Stop hook blocking any reply or ticket that suggests paid minutes or higher limits, backed by a settled decision.\n\nhow would lauren tan do this?"
    );
}

#[test]
fn native_tools_pair_outputs_by_id_or_order_and_cap_hidden_details() {
    let long = "a long line 🚀 ".repeat(5000);
    let rows = [
        json!({"type":"PLANNER_RESPONSE", "status":"RUNNING", "thinking":"Reasoning", "content":"Checking", "tool_calls":[
            {"id":"read", "name":"read_file", "args":{"Path":"/repo/main.rs", "large":long}},
            {"id":"run", "name":"run_command", "args":"{\"CommandLine\":\"cargo test\"}"},
            {"name":"edit_file", "args":{"Path":"/repo/settings.rs"}},
            {"name":"write_file", "args":{"Path":"/repo/new.rs"}},
            {"name":"search_web", "args":{"query":"Rust docs"}},
            {"name":"invoke_subagent", "args":{"Role":"reviewer"}},
            {"name":"run_command", "args":"pwd"}
        ]}),
        json!({"type":"GENERIC", "call_id":"run", "status":"ERROR", "content":"command failed"}),
        json!({"type":"GENERIC", "content":long}),
    ];
    let mut payload: String = rows.iter().map(|row| format!("{row}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.len(), 1);
    assert_eq!(parsed.messages[0].text, "Checking");
    let blocks = &parsed.messages[0].blocks;
    for (index, expected) in [
        (1, "Read main.rs"),
        (2, "Ran cargo test"),
        (3, "Edited settings.rs"),
        (4, "Wrote new.rs"),
        (5, "Searched web Rust docs"),
        (6, "Agent reviewer"),
        (7, "Ran pwd"),
    ] {
        assert!(
            matches!(&blocks[index], MessageBlock::ToolUse {summary, detail, ..} if summary == expected && detail.chars().count() <= MAX_TOOL_DETAIL_CHARS),
            "{blocks:?}"
        );
    }
    assert!(matches!(
        &blocks[0],
        MessageBlock::ToolUse {
            status: ToolStatus::Running,
            ..
        }
    ));
    assert!(
        matches!(&blocks[1], MessageBlock::ToolUse {status:ToolStatus::Completed, output:Some(output), ..} if output.chars().count() <= MAX_TOOL_DETAIL_CHARS)
    );
    assert!(
        matches!(&blocks[2], MessageBlock::ToolUse {status:ToolStatus::Error, output:Some(output), ..} if output == "command failed")
    );
    assert_eq!(parsed.tail_activity, TailActivity::Working);
    payload.push_str(&format!(
        "{}\n",
        json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":"Finished"})
    ));
    payload.push_str(&format!(
        "{}\n",
        json!({"type":"GENERIC", "content":"Orphan output"})
    ));
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.len(), 3);
    assert!(parsed.messages[0].blocks.iter().all(|block| !matches!(
        block,
        MessageBlock::ToolUse {
            status: ToolStatus::Running,
            ..
        }
    )));
    assert!(parsed.messages[2].text.is_empty());
    assert!(
        matches!(&parsed.messages[2].blocks[0], MessageBlock::ToolUse {name, summary, output:Some(output), ..} if name == "Activity" && summary == "Orphan output" && output == "Orphan output")
    );
    assert_eq!(parsed.last_assistant_preview.as_deref(), Some("Finished"));
    assert_eq!(parsed.tail_activity, TailActivity::Idle);
}

#[test]
fn native_system_only_records_do_not_supply_titles_or_assistant_previews() {
    let rows = [
        json!({"type":"multibot_meta", "session_id":"native"}),
        json!({"type":"SYSTEM_MESSAGE", "title":"Internal title", "content":"<SYSTEM_MESSAGE>\nBackground task completed\n</SYSTEM_MESSAGE>"}),
        json!({"type":"CHECKPOINT", "title":"Internal checkpoint", "content":"Context compacted"}),
        json!({"type":"USER_INPUT", "source":"SYSTEM_TASK", "title":"Internal wakeup", "content":"Wake up"}),
    ];
    let payload: String = rows.iter().map(|row| format!("{row}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.len(), 3);
    assert_eq!(parsed.tail_activity, TailActivity::Idle);
    assert!(parsed.title_hint.is_none());
    assert!(parsed.last_assistant_id.is_none());
    assert!(parsed.last_assistant_preview.is_none());
    assert!(
        matches!(&parsed.messages[0].blocks[0], MessageBlock::ToolUse {summary, ..} if summary == "Background task completed")
    );
    let dir =
        std::env::temp_dir().join(format!("multibotd-agy-system-only-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("transcript.jsonl");
    fs::write(&path, payload).unwrap();
    assert!(
        AntigravityProvider
            .extract_header_meta(&path)
            .title_hint
            .is_none()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_transcript_hides_internal_records_and_cleans_unwrapped_prompts() {
    let rows = [
        json!({"type":"SYSTEM_MESSAGE","role":"user","title":"internal title","content":"system noise"}),
        json!({"type":"USER_INPUT","source":"SYSTEM_SDK","content":"injected prompt"}),
        json!({"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<ADDITIONAL_METADATA>private</ADDITIONAL_METADATA><SYSTEM_MESSAGE>hidden</SYSTEM_MESSAGE>\nFirst clean line\nsecond line"}),
        json!({"type":"PLANNER_RESPONSE","source":"MODEL","status":"DONE","model":"gemini-4-neon-high","thinking":"private reasoning","content":"Here is the answer"}),
        json!({"type":"GENERIC","role":"assistant","content":"raw tool noise"}),
    ];
    let payload: String = rows.iter().map(|r| format!("{r}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 100);
    assert_eq!(parsed.messages.len(), 5);
    assert_eq!(parsed.messages[2].text, "First clean line\nsecond line");
    assert_eq!(parsed.messages[3].text, "Here is the answer");
    assert_eq!(parsed.title_hint.as_deref(), Some("First clean line"));
    assert_eq!(parsed.tail_activity, TailActivity::Idle);
    assert_eq!(
        parsed.messages[2].source_byte_range.unwrap().0,
        100 + format!("{}\n{}\n", rows[0], rows[1]).len() as u64
    );
    let dir =
        std::env::temp_dir().join(format!("multibotd-agy-clean-header-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("transcript.jsonl");
    fs::write(&path, payload).unwrap();
    let header = AntigravityProvider.extract_header_meta(&path);
    assert_eq!(header.title_hint.as_deref(), Some("First clean line"));
    assert_eq!(header.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(
        native_user_text("<SYSTEM_MESSAGE>only noise</SYSTEM_MESSAGE>"),
        ""
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_transcript_activity_tracks_tools_thinking_and_completed_answers() {
    let rows = [
        (
            json!({"type":"USER_INPUT","source":"USER_EXPLICIT","content":"hello"}),
            TailActivity::Working,
            1,
        ),
        (
            json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Checking", "tool_calls":[{"name":"read_file"}]}),
            TailActivity::Working,
            2,
        ),
        (
            json!({"type":"GENERIC","content":"tool output"}),
            TailActivity::Working,
            2,
        ),
        (
            json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Done"}),
            TailActivity::Idle,
            3,
        ),
        (
            json!({"type":"SYSTEM_MESSAGE","content":"internal"}),
            TailActivity::Idle,
            4,
        ),
        (
            json!({"type":"PLANNER_RESPONSE","status":"DONE","thinking":"still thinking","content":""}),
            TailActivity::Working,
            5,
        ),
        (
            json!({"type":"PLANNER_RESPONSE","status":"RUNNING","content":"Partial"}),
            TailActivity::Working,
            6,
        ),
        (
            json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Finished"}),
            TailActivity::Idle,
            7,
        ),
    ];
    let mut payload = String::new();
    for (row, activity, count) in rows {
        payload.push_str(&format!("{row}\n"));
        let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
        assert_eq!(parsed.tail_activity, activity, "{row}");
        assert_eq!(parsed.messages.len(), count, "{row}");
    }
}

#[test]
fn native_history_page_and_live_delta_keep_messages_and_activity_coherent() {
    use crate::providers::{DeltaRead, read_history_delta, read_history_page, summarize_session};
    let dir =
        std::env::temp_dir().join(format!("multibotd-agy-native-delta-{}", std::process::id()));
    let path = seed_native_brain_transcript(&dir, "4d5d5535-249c-4f10-90d9-7ec49c2eeb53");
    let page = read_history_page(AgentKind::Antigravity, &path, None, None, None, None).unwrap();
    assert_eq!(page.messages.len(), 3);
    assert_eq!(page.tail_activity, TailActivity::Idle);
    let offset = page.latest_offset;
    append_history_record(&path, &json!({"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<USER_REQUEST>Next data:image/png;base64,iVBORw0KGgo=</USER_REQUEST><ADDITIONAL_METADATA>hidden</ADDITIONAL_METADATA>"})).unwrap();
    let DeltaRead::Appended {
        messages,
        latest_offset,
        probe_sha256,
        tail_activity,
        ..
    } = read_history_delta(
        AgentKind::Antigravity,
        &path,
        offset,
        Some(&page.probe_sha256),
    )
    .unwrap()
    else {
        panic!("native prompt must arrive as a live delta");
    };
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "Next [image omitted]");
    assert_eq!(tail_activity, TailActivity::Working);
    let metadata = crate::providers::MetadataStore::default();
    let archive = crate::providers::ArchiveStore::default();
    let live = crate::providers::LiveActivity::default();
    let empty = HashSet::new();
    let server_workspaces = crate::server_workspaces::ServerWorkspaceIndex::default();
    let ctx = crate::providers::DiscoveryContext {
        active_session_ids: &empty,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &empty,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        server_workspaces: &server_workspaces,
        include_archived: true,
    };
    assert!(
        summarize_session(
            &AntigravityProvider,
            &path,
            crate::providers::now_ms(),
            &ctx
        )
        .working
    );
    append_history_record(
        &path,
        &json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Finished"}),
    )
    .unwrap();
    append_history_record(&path, &json!({"type":"SYSTEM_MESSAGE","content":"hidden"})).unwrap();
    append_history_record(&path, &json!({"type":"GENERIC","content":"raw noise"})).unwrap();
    let DeltaRead::Appended {
        messages,
        tail_activity,
        ..
    } = read_history_delta(
        AgentKind::Antigravity,
        &path,
        latest_offset,
        Some(&probe_sha256),
    )
    .unwrap()
    else {
        panic!("native reply must arrive as a live delta");
    };
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].text, "Finished");
    assert!(messages[1..].iter().all(|m| m.text.is_empty()));
    assert_eq!(tail_activity, TailActivity::Idle);
    assert!(
        !summarize_session(
            &AntigravityProvider,
            &path,
            crate::providers::now_ms(),
            &ctx
        )
        .working
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_summary_recovers_reply_before_hidden_activity_after_a_large_image() {
    use crate::providers::{
        ArchiveStore, DiscoveryContext, LiveActivity, MetadataStore, now_ms, summarize_session,
    };
    let dir = std::env::temp_dir().join(format!(
        "multibotd-agy-summary-hidden-{}",
        std::process::id()
    ));
    let path = seed_native_brain_transcript(&dir, "4d5d5535-249c-4f10-90d9-7ec49c2eeb53");
    let payload = [
        json!({"type":"USER_INPUT", "source":"USER_EXPLICIT", "content":"Keep this title"}),
        json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":format!("Clean answer data:image/png;base64,{}", "A".repeat(100_000))}),
        json!({"type":"SYSTEM_MESSAGE", "title":"Not the title", "content":"Internal notice"}),
        json!({"type":"CHECKPOINT", "content":"Compacted context"}),
    ].iter().map(|row| format!("{row}\n")).collect::<String>();
    fs::write(&path, payload).unwrap();
    let metadata = MetadataStore::default();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let none = HashSet::new();
    let workspaces = crate::server_workspaces::ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &none,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &none,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    let summary = summarize_session(&AntigravityProvider, &path, now_ms(), &ctx);
    assert_eq!(summary.title, "Keep this title");
    assert_eq!(
        summary.last_assistant_preview.as_deref(),
        Some("Clean answer [image omitted]")
    );
    assert!(!summary.working);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_subagent_title_uses_assistant_text_not_system_text_or_uuid() {
    let dir = std::env::temp_dir().join(format!("multibotd-agy-subagent-{}", std::process::id()));
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let path = seed_native_brain_transcript(&dir, conversation);
    let payload = [
        json!({"type":"SYSTEM_MESSAGE","content":"secret instructions"}),
        json!({"type":"PLANNER_RESPONSE","thinking":"private","content":"","model":"gemini-4-neon-high"}),
        json!({"type":"PLANNER_RESPONSE","content":"Inspect the workspace\nDetails", "tool_calls":[{}]}),
    ].iter().map(|r| format!("{r}\n")).collect::<String>();
    fs::write(&path, &payload).unwrap();
    assert_eq!(
        AntigravityProvider
            .extract_header_meta(&path)
            .title_hint
            .as_deref(),
        Some("Inspect the workspace")
    );
    fs::write(&path, format!("{payload}{}\n", json!({"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<USER_REQUEST>Actual user title</USER_REQUEST>"}))).unwrap();
    assert_eq!(
        AntigravityProvider
            .extract_header_meta(&path)
            .title_hint
            .as_deref(),
        Some("Actual user title")
    );
    fs::write(
        &path,
        "{\"type\":\"SYSTEM_MESSAGE\",\"content\":\"internal\"}\n",
    )
    .unwrap();
    assert_eq!(
        AntigravityProvider
            .extract_header_meta(&path)
            .title_hint
            .as_deref(),
        Some("Antigravity conversation")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_brain_transcript_is_found_for_a_bare_conversation_id() {
    let dir = std::env::temp_dir().join(format!(
        "multibotd-agy-native-lookup-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";

    assert!(native_brain_transcript(&dir, conversation).is_none());
    let path = seed_native_brain_transcript(&dir, conversation);
    assert_eq!(native_brain_transcript(&dir, conversation), Some(path));

    assert!(is_conversation_id(conversation));
    for rejected in ["", "   ", "-4d5d5535", "my session", "../etc"] {
        assert!(
            !is_conversation_id(rejected),
            "{rejected:?} must be rejected"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

fn native_assistant_texts(messages: &[ChatMessage]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .map(|m| m.text.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

#[test]
fn native_stop_hook_block_drops_the_rejected_draft_reply() {
    let lines = [
        json!({"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-27T16:24:09Z","content":"<USER_REQUEST>\nkeep it short\n</USER_REQUEST>"}),
        json!({"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-27T16:24:10Z","content":"**First draft that rambles on for three paragraphs.**"}),
        json!({"step_index":2,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-11-27T16:24:11Z","content":"The following is a <SYSTEM_MESSAGE>\n\n<SYSTEM_MESSAGE>\nStop hook blocked termination: BLOCKED by reply_brevity_guard: reply too long\n</SYSTEM_MESSAGE>"}),
        json!({"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-27T16:24:12Z","content":"Short final reply."}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);

    assert_eq!(
        native_assistant_texts(&parsed.messages),
        vec!["Short final reply.".to_string()],
        "{:?}",
        parsed.messages
    );
    assert_eq!(parsed.messages[0].role, MessageRole::User);
    assert_eq!(
        parsed.last_assistant_preview.as_deref(),
        Some("Short final reply.")
    );
}

#[test]
fn native_multi_bubble_reply_without_a_stop_hook_keeps_every_bubble() {
    let lines = [
        json!({"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-27T16:24:09Z","content":"<USER_REQUEST>\ntwo bubbles please\n</USER_REQUEST>"}),
        json!({"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-27T16:24:10Z","content":"First bubble."}),
        json!({"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-27T16:24:11Z","content":"Second bubble."}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);

    assert_eq!(
        native_assistant_texts(&parsed.messages),
        vec!["First bubble.".to_string(), "Second bubble.".to_string()]
    );
}

#[test]
fn native_stop_hook_block_keeps_the_rejected_drafts_tool_calls() {
    let lines = [
        json!({"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-27T16:24:09Z","content":"<USER_REQUEST>\nfix the parser\n</USER_REQUEST>"}),
        json!({"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-27T16:24:10Z","content":"**Rewriting the parser now, and explaining every step in detail.**","tool_calls":[{"id":"call-1","name":"edit_file","args":{"file_path":"src/parser.rs"}}]}),
        json!({"step_index":2,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-11-27T16:24:11Z","content":"The following is a <SYSTEM_MESSAGE>\n\n<SYSTEM_MESSAGE>\nStop hook blocked termination: BLOCKED by reply_brevity_guard: reply too long\n</SYSTEM_MESSAGE>"}),
        json!({"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-27T16:24:12Z","content":"Parser fixed."}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);

    assert_eq!(
        native_assistant_texts(&parsed.messages),
        vec!["Parser fixed.".to_string()],
        "{:?}",
        parsed.messages
    );
    let tool_owner = parsed
        .messages
        .iter()
        .find(|m| {
            m.blocks
                .iter()
                .any(|b| matches!(b, MessageBlock::ToolUse { name, .. } if name == "edit_file"))
        })
        .expect("rejected draft keeps its tool call");
    assert!(tool_owner.text.is_empty());
    assert!(
        !tool_owner
            .blocks
            .iter()
            .any(|b| matches!(b, MessageBlock::Text { .. })),
        "{:?}",
        tool_owner.blocks
    );
}

#[test]
fn native_tool_work_after_a_stop_hook_keeps_the_answer_before_it() {
    let hook = json!({"type":"SYSTEM_MESSAGE","source":"SYSTEM","status":"DONE","content":"<SYSTEM_MESSAGE>\nStop hook blocked termination: BLOCKED by mission_loop_guard: keep going\n</SYSTEM_MESSAGE>"});
    let mut payload = String::new();
    for row in [
        json!({"type":"USER_INPUT","source":"USER_EXPLICIT","status":"DONE","content":"<USER_REQUEST>\nwhat is wrong with the ad?\n</USER_REQUEST>"}),
        json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"The headline is cut off."}),
        hook,
    ] {
        payload.push_str(&format!("{row}\n"));
    }
    let pending = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert!(pending.pending_stop_hook_block);
    assert_eq!(
        native_assistant_texts(&pending.messages),
        ["The headline is cut off."]
    );

    for row in [
        json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Taking the next two.","tool_calls":[{"id":"call-1","name":"run_command","args":{"command":"ls"}}]}),
        json!({"type":"GENERIC","status":"DONE","content":"ok"}),
        json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Both are done."}),
    ] {
        payload.push_str(&format!("{row}\n"));
    }
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(
        native_assistant_texts(&parsed.messages),
        [
            "The headline is cut off.",
            "Taking the next two.",
            "Both are done."
        ]
    );
    assert!(!parsed.suppressed_stop_hook_draft);
}

#[test]
fn native_rewrite_keeps_the_background_wake_before_the_new_reply() {
    let payload: String = [
        json!({"type":"USER_INPUT","source":"USER_EXPLICIT","status":"DONE","content":"<USER_REQUEST>\ngo\n</USER_REQUEST>"}),
        json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Draft."}),
        json!({"type":"SYSTEM_MESSAGE","source":"SYSTEM","status":"DONE","content":"<SYSTEM_MESSAGE>\nStop hook blocked termination: too long\n</SYSTEM_MESSAGE>"}),
        json!({"type":"PLANNER_RESPONSE","status":"DONE","thinking":"shorten it","content":"Rewrite."}),
    ]
    .iter()
    .map(|row| format!("{row}\n"))
    .collect();
    let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(native_assistant_texts(&parsed.messages), ["Rewrite."]);
    let reply = parsed
        .messages
        .iter()
        .position(|m| m.text == "Rewrite.")
        .unwrap();
    assert_eq!(parsed.last_background_trigger, Some(reply - 1));
}

#[test]
fn native_stop_hook_resync_waits_for_the_direct_rewrite() {
    use crate::providers::{DeltaRead, FirstTurnOutcome, read_history_delta, read_history_page};
    let dir = std::env::temp_dir().join(format!(
        "multibotd-agy-hook-delta-{}",
        std::process::id()
    ));
    let path = seed_native_brain_transcript(&dir, "4d5d5535-249c-4f10-90d9-7ec49c2eeb53");
    let page = read_history_page(AgentKind::Antigravity, &path, None, None, None, None).unwrap();
    let offset = page.latest_offset;

    append_history_record(
        &path,
        &json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Draft reply to hide"}),
    )
    .unwrap();
    let DeltaRead::Appended {
        latest_offset,
        probe_sha256,
        ..
    } = read_history_delta(AgentKind::Antigravity, &path, offset, Some(&page.probe_sha256))
        .unwrap()
    else {
        panic!("the rejected draft arrives as a live delta first");
    };

    append_history_record(
        &path,
        &json!({"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\nStop hook blocked termination: BLOCKED by reply_brevity_guard: reply too long\n</SYSTEM_MESSAGE>"}),
    )
    .unwrap();
    let hook = read_history_delta(
        AgentKind::Antigravity,
        &path,
        latest_offset,
        Some(&probe_sha256),
    )
    .unwrap();
    let DeltaRead::Appended {
        latest_offset: after_hook,
        probe_sha256: hook_probe,
        pending_stop_hook_block: true,
        first_turn_outcome: FirstTurnOutcome::None,
        ..
    } = hook
    else {
        panic!("the block alone must not retract the draft");
    };

    append_history_record(
        &path,
        &json!({"type":"PLANNER_RESPONSE","status":"DONE","content":"Accepted reply"}),
    )
    .unwrap();
    let rewrite = read_history_delta(
        AgentKind::Antigravity,
        &path,
        after_hook,
        Some(&hook_probe),
    )
    .unwrap();
    assert!(
        matches!(
            rewrite,
            DeltaRead::Appended {
                pending_stop_hook_block: false,
                first_turn_outcome: FirstTurnOutcome::FinalAssistantText,
                ..
            }
        ),
        "the watcher needs to see the direct rewrite: {rewrite:?}"
    );
    assert!(
        matches!(
            read_history_delta(
                AgentKind::Antigravity,
                &path,
                latest_offset,
                Some(&probe_sha256)
            )
            .unwrap(),
            DeltaRead::ResetRequired { .. }
        ),
        "a delta cannot retract the draft it already delivered, so the watcher must re-read"
    );
    let page = read_history_page(AgentKind::Antigravity, &path, None, None, None, None).unwrap();
    assert_eq!(
        native_assistant_texts(&page.messages),
        vec!["On it.".to_string(), "Accepted reply".to_string()]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn discover_paths_skips_system_generated_steps_chunks_and_media() {
    let dir = std::env::temp_dir().join(format!(
        "multibotd-agy-skip-steps-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let conv_root = dir
        .join(".gemini/antigravity-cli/brain")
        .join(conversation);
    let logs = conv_root.join(".system_generated/logs");
    let transcript = logs.join("transcript.jsonl");
    append_history_record(
        &transcript,
        &json!({"type":"PLANNER_RESPONSE","content":"compact reply"}),
    )
    .unwrap();
    let full = logs.join("transcript_full.jsonl");
    append_history_record(
        &full,
        &json!({"type":"PLANNER_RESPONSE","content":"full reply"}),
    )
    .unwrap();

    for i in 0..30 {
        let step = conv_root.join(format!(".system_generated/steps/{i}"));
        fs::create_dir_all(&step).unwrap();
        fs::write(step.join("output.jsonl"), "{}\n").unwrap();
    }
    fs::write(
        conv_root.join(".system_generated/steps/1/foo.jsonl"),
        "{}\n",
    )
    .unwrap();
    for dirname in ["chunks", "media", "scratch"] {
        let heavy = conv_root.join(dirname);
        fs::create_dir_all(&heavy).unwrap();
        fs::write(heavy.join("nested.jsonl"), "{}\n").unwrap();
    }

    let paths = AntigravityProvider.discover_paths(&dir, 10, &|_, _| true);
    assert_eq!(paths.len(), 1, "{paths:?}");
    assert_eq!(paths[0].0, full);
    let _ = fs::remove_dir_all(&dir);
}

const OMITTED_CONVERSATION: &str = "b2896a5e-d440-4435-9751-8ff03c7091f4";

/// A home whose native conversation lacks a prompt `agy` accepted.
struct OmittedPromptHome {
    dir: PathBuf,
    transcript: PathBuf,
}

impl OmittedPromptHome {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("multibotd-agy-omitted-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let logs = dir
            .join(".gemini/antigravity-cli/brain")
            .join(OMITTED_CONVERSATION)
            .join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        let transcript = logs.join("transcript_full.jsonl");
        Self { dir, transcript }
    }

    fn row(&self, step: u64, time: &str, user: bool, text: &str) {
        let (kind, content) = if user {
            ("USER_INPUT", format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>"))
        } else {
            ("PLANNER_RESPONSE", text.to_string())
        };
        append_history_record(
            &self.transcript,
            &json!({"step_index":step, "type":kind, "status":"DONE",
                "created_at":format!("2026-12-26T{time}Z"), "content":content}),
        )
        .unwrap();
    }

    fn delivered(&self, id: &str, time: &str, text: &str) {
        let ts = parse_iso_ms(&format!("2026-12-26T{time}Z")).unwrap();
        append_delivered_prompt(&self.dir, OMITTED_CONVERSATION, id, ts, text).unwrap();
    }

    fn page(&self, before: Option<u64>) -> crate::providers::HistoryPage {
        crate::continuity::read_page(
            &self.dir,
            OMITTED_CONVERSATION,
            AgentKind::Antigravity,
            &self.transcript,
            before,
            None,
            None,
            None,
        )
        .unwrap()
    }

    fn texts(&self) -> Vec<String> {
        texts(&self.page(None).messages)
    }
}

impl Drop for OmittedPromptHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn texts(messages: &[ChatMessage]) -> Vec<String> {
    messages.iter().map(|m| m.text.clone()).collect()
}

/// Conversation `b2896a5e`: step 669 committed in the same second as step 670 and never
/// reached `transcript_full.jsonl`.
#[test]
fn omitted_same_second_prompt_is_restored_above_the_one_that_overtook_it() {
    let home = OmittedPromptHome::new("same-second");
    home.row(668, "14:45:36", true, "judge my setup");
    home.delivered("d-668", "14:45:36.100", "judge my setup");
    home.delivered("d-669", "14:45:44.350", "have we closed ssh?");
    // Nothing newer proves the omission yet: the native row may still be on its way.
    assert_eq!(home.texts(), ["judge my setup"]);

    home.row(670, "14:45:44", true, "port 22h?");
    home.row(671, "14:45:44", false, "Checking");
    home.delivered("d-670", "14:45:44.800", "port 22h?");
    let page = home.page(None);
    assert_eq!(
        texts(&page.messages),
        ["judge my setup", "have we closed ssh?", "port 22h?", "Checking"]
    );
    let restored = &page.messages[1];
    assert_eq!(restored.id, "d-669");
    assert_eq!(restored.role, MessageRole::User);
    assert_eq!(restored.source_byte_range, None);
    assert_eq!(page.oldest_offset, 0);
    assert_eq!(page.latest_offset, home.transcript.metadata().unwrap().len());
}

#[test]
fn echoed_prompt_is_not_repeated() {
    let home = OmittedPromptHome::new("echoed");
    home.row(668, "14:45:36", true, "judge my setup");
    home.row(669, "14:45:44", true, "have we closed ssh?");
    home.row(670, "14:45:44", true, "port 22h?");
    home.delivered("d-669", "14:45:44.350", "have we closed ssh?");
    home.delivered("d-670", "14:45:44.800", "port 22h?");
    assert_eq!(
        home.texts(),
        ["judge my setup", "have we closed ssh?", "port 22h?"]
    );
}

/// Conversation `8fafc1cc`: `y` was sent twice and only the second one was written.
#[test]
fn one_echo_of_a_repeated_prompt_restores_the_missing_one() {
    let home = OmittedPromptHome::new("repeated");
    home.row(646, "22:08:53", false, "Shall I?");
    home.row(648, "22:09:03", true, "Does that mean 3%?");
    home.row(649, "22:09:04", true, "y");
    home.delivered("d-647", "22:09:03.100", "y");
    home.delivered("d-648", "22:09:03.600", "Does that mean 3%?");
    home.delivered("d-649", "22:09:04.200", "y");
    let page = home.page(None);
    assert_eq!(
        texts(&page.messages),
        ["Shall I?", "y", "Does that mean 3%?", "y"]
    );
    assert_eq!(page.messages[1].id, "d-647");
}

/// The page that holds the overtaking row shows the prompt, and no other page does.
#[test]
fn omitted_prompt_appears_on_exactly_one_page() {
    use crate::providers::read_history_page;
    let home = OmittedPromptHome::new("paged");
    home.row(667, "14:45:30", true, "first");
    home.row(668, "14:45:44", true, "judge my setup");
    let boundary = home.transcript.metadata().unwrap().len();
    home.row(670, "14:45:44", true, "port 22h?");
    home.delivered("d-667", "14:45:30.100", "first");
    home.delivered("d-668", "14:45:44.050", "judge my setup");
    home.delivered("d-669", "14:45:44.350", "have we closed ssh?");
    home.delivered("d-670", "14:45:44.800", "port 22h?");

    assert_eq!(
        texts(&home.page(Some(boundary)).messages),
        ["first", "judge my setup"]
    );
    let source = &home.transcript;
    let mut newer = read_history_page(AgentKind::Antigravity, source, None, None, Some(1), None)
        .unwrap();
    assert_eq!(newer.oldest_offset, boundary);
    merge_delivered_prompts(&home.dir, source, boundary, &mut newer.messages);
    assert_eq!(texts(&newer.messages), ["have we closed ssh?", "port 22h?"]);
}

#[test]
fn delivered_prompt_record_matches_what_the_chat_shows() {
    let home = OmittedPromptHome::new("record");
    let long = "word ".repeat(10_000);
    home.delivered(
        "d-1",
        "14:45:44.100",
        "[Multibot handover]\n{\"turns\":[]}\n[/Multibot handover]\n\ncarry on",
    );
    home.delivered("d-2", "14:45:45.100", &long);
    home.delivered("d-3", "14:45:46.100", "  ");
    let path = delivered_prompts_path(&home.dir, OMITTED_CONVERSATION);
    assert!(path.starts_with(home.dir.join(".multibot/history")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let prompts = read_delivered_prompts(&home.dir, OMITTED_CONVERSATION, i64::MIN..=i64::MAX);
    assert_eq!(prompts.len(), 2, "an empty prompt is not recorded");
    assert_eq!(prompts[0].text, "carry on");
    assert!(prompts[1].text.chars().count() < long.len());

    // A shortened record still recognises its full native row.
    home.row(1, "14:45:44", true, "carry on");
    home.row(2, "14:45:45", true, &long);
    home.row(3, "14:45:46", true, "next");
    assert_eq!(home.texts().len(), 3);
    assert!(read_delivered_prompts(&home.dir, "other", i64::MIN..=i64::MAX).is_empty());
}

#[test]
fn delivered_prompt_record_is_not_listed_as_a_chat() {
    let home = OmittedPromptHome::new("discovery");
    home.row(668, "14:45:36", true, "judge my setup");
    home.delivered("d-668", "14:45:36.100", "judge my setup");
    let sessions = discover_all_sessions(&home.dir, 10);
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0].id, OMITTED_CONVERSATION);
}
