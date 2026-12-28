use super::*;
use crate::providers::{discover_all_sessions, read_messages_from_file};
use serde_json::json;

#[test]
fn subagent_transcript_paths_match_names_and_complete_directory_components() {
    for path in [
        "agent-a31059bfa34e80125.jsonl",
        "repo/agent-a57773fb1ff941ac0.jsonl",
        "repo/session/subagents/normal.jsonl",
        "subagents/session/nested.jsonl",
    ] {
        assert!(is_subagent_transcript_path(Path::new(path)), "{path}");
    }
    for path in [
        "repo/session.jsonl",
        "repo/my-agent-session.jsonl",
        "repo/subagents-project/session.jsonl",
        "repo/agent-project/session.jsonl",
    ] {
        assert!(!is_subagent_transcript_path(Path::new(path)), "{path}");
    }
}

#[test]
fn discovery_skips_subagent_names_and_subagent_directories() {
    let home =
        std::env::temp_dir().join(format!("multibotd-claude-subagents-{}", std::process::id()));
    let root = home.join(".claude/projects/repo");
    let normal = root.join("12345678-1234-1234-1234-123456789abc.jsonl");
    for path in [
        normal.clone(),
        root.join("agent-aaa761564f448a3d2.jsonl"),
        root.join("subagents/normal-uuid.jsonl"),
        root.join("subagents/agent-nested.jsonl"),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "{}\n").unwrap();
    }
    let paths = ClaudeProvider.discover_paths(&home, 10, &|_, _| true);
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].0, normal);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn claude_filters_sidechain_meta_compact_and_cleans_user_tags() {
    let lines = vec![
        json!({"type":"user","isSidechain":true,"uuid":"skip1","message":{"content":"side"}}),
        json!({"type":"user","isMeta":true,"uuid":"skip2","message":{"content":"meta"}}),
        json!({"type":"user","isCompactSummary":true,"uuid":"skip3","message":{"content":"compact"}}),
        json!({"type":"user","isVisibleInTranscriptOnly":true,"uuid":"skip4","message":{"content":"vis"}}),
        json!({"type":"user","uuid":"u1","timestamp":"2026-11-26T10:00:00Z","message":{"content":"<system-reminder>hidden</system-reminder>\n<pasted_content>hello world</pasted_content><local-command-stdout>noise</local-command-stdout><local-command-stderr>err</local-command-stderr><local-command-caveat>cav</local-command-caveat>\n[mp:0123456789abcdef]"}}),
        json!({"type":"user","uuid":"u2","timestamp":"2026-11-26T10:00:01Z","message":{"content":"<command-name>review</command-name><command-args>> quoted line\n\ncheck this</command-args>"}}),
        json!({"type":"user","uuid":"u3","message":{"content":"<task-notification>bg done</task-notification>"}}),
        json!({"type":"attachment","uuid":"u4","attachment":{"type":"queued_command","prompt":"follow up"}}),
        json!({"type":"user","uuid":"u5","message":{"content":"[Request interrupted by user]"}}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);

    assert_eq!(parsed.messages.len(), 3);
    assert_eq!(parsed.messages[0].id, "u1");
    assert_eq!(parsed.messages[0].text, "hello world");
    assert_eq!(
        parsed.messages[0].quoted_message_id.as_deref(),
        Some("0123456789abcdef")
    );
    assert_eq!(parsed.messages[1].id, "u2");
    assert_eq!(
        parsed.messages[1].text,
        "> quoted line\n\n/review check this"
    );
    assert_eq!(parsed.messages[2].id, "u4");
    assert_eq!(parsed.messages[2].text, "follow up");
    // Final line was interrupt marker -> tail_activity must be Idle!
    assert_eq!(parsed.tail_activity, TailActivity::Idle);
}

#[test]
fn claude_force_send_hides_synthetic_placeholder_and_preserves_usage() {
    let lines = [
        json!({"type":"user","uuid":"u1","message":{"content":"Start"}}),
        json!({"type":"assistant","uuid":"a1","message":{
            "model":"claude-opus-4-5","content":[{"type":"text","text":"First reply"}],
            "usage":{"input_tokens":12000,"context_window":200000}
        }}),
        json!({"type":"assistant","uuid":"synthetic","isApiErrorMessage":false,"message":{
            "model":"<synthetic>","stop_reason":"stop_sequence",
            "content":[{"type":"text","text":"No response requested."}],
            "usage":{"input_tokens":0,"output_tokens":0,"context_window":1}
        }}),
        json!({"type":"user","uuid":"u2","message":{"content":"Do this instead"}}),
        json!({"type":"assistant","uuid":"a2","message":{
            "content":[{"type":"text","text":"Follow-up reply"}]
        }}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);

    assert_eq!(
        parsed
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["Start", "First reply", "Do this instead", "Follow-up reply"]
    );
    assert_eq!(parsed.model.as_deref(), Some("Opus 4.5"));
    assert_eq!(parsed.context_tokens, Some(12000));
    assert_eq!(parsed.context_limit, Some(200000));
    assert_eq!(
        parsed.last_assistant_preview.as_deref(),
        Some("Follow-up reply")
    );
}

#[test]
fn claude_trailing_synthetic_placeholder_ends_turn_without_replacing_preview() {
    let lines = [
        json!({"type":"assistant","uuid":"a1","timestamp":"2026-11-26T10:00:02Z","message":{
            "model":"claude-opus-4-5","content":[{"type":"text","text":"Prior reply"}],
            "usage":{"input_tokens":12000,"context_window":200000}
        }}),
        json!({"type":"user","uuid":"u1","message":{"content":"Continue"}}),
    ];
    let base: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let prior = ClaudeProvider.parse_slice(base.as_bytes(), 0);
    let ask = json!({"type":"assistant","uuid":"ask","message":{"content":[{
        "type":"tool_use","id":"q1","name":"AskUserQuestion","input":{"questions":[{
            "question":"Which option?","header":"Option","options":[{"label":"A","description":"Alpha"}]
        }]}
    }]}});
    let with_question = format!("{base}{ask}\n");
    assert!(
        ClaudeProvider
            .parse_slice(with_question.as_bytes(), 0)
            .has_pending_question
    );

    for prefix in [&base, &with_question] {
        for content in [
            json!([{"type":"text","text":"No response requested."}]),
            json!("  no RESPONSE requested.  "),
            json!([]),
        ] {
            let placeholder = json!({
                "type":"assistant","uuid":"synthetic","isApiErrorMessage":false,
                "timestamp":"2026-11-26T10:00:05Z","message":{
                    "model":" <SyNtHeTiC> ","content":content,"stop_reason":"stop_sequence",
                    "usage":{"input_tokens":0,"output_tokens":0,"context_window":1}
                }
            });
            let payload = format!("{prefix}{placeholder}\n");
            let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);

            assert!(!parsed.messages.iter().any(|m| m.id == "synthetic"));
            assert_eq!(parsed.tail_activity, TailActivity::Idle);
            assert!(!parsed.has_pending_question);
            assert!(!parsed.messages.iter().any(|m| {
                m.blocks
                    .iter()
                    .any(|b| matches!(b, MessageBlock::QuestionPrompt { .. }))
            }));
            assert_eq!(parsed.last_assistant_id, prior.last_assistant_id);
            assert_eq!(parsed.last_assistant_ms, prior.last_assistant_ms);
            assert_eq!(
                parsed.last_assistant_preview.as_deref(),
                Some("Prior reply")
            );
            assert_eq!(parsed.model.as_deref(), Some("Opus 4.5"));
            assert_eq!(parsed.context_tokens, Some(12000));
            assert_eq!(parsed.context_limit, Some(200000));
        }
    }
}

#[test]
fn claude_synthetic_api_errors_remain_visible_without_replacing_usage() {
    for error in [
        "Failed to authenticate: OAuth session expired",
        "No response requested.",
    ] {
        let lines = [
            json!({"type":"assistant","uuid":"a1","message":{
                "model":"claude-opus-4-5","content":[{"type":"text","text":"Prior reply"}],
                "usage":{"input_tokens":12000,"context_window":200000}
            }}),
            json!({"type":"assistant","uuid":"error","isApiErrorMessage":true,"message":{
                "model":"<synthetic>","content":[{"type":"text","text":error}],
                "usage":{"input_tokens":0,"output_tokens":0,"context_window":1}
            }}),
        ];
        let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
        let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);

        assert_eq!(parsed.messages.len(), 2);
        assert_eq!(parsed.messages[1].text, error);
        assert_eq!(parsed.model.as_deref(), Some("Opus 4.5"));
        assert_eq!(parsed.context_tokens, Some(12000));
        assert_eq!(parsed.context_limit, Some(200000));
    }
}

#[test]
fn claude_keeps_non_placeholder_assistant_content() {
    for (model, content) in [
        (
            "claude-opus-4-5",
            json!([{"type":"text","text":"No response requested."}]),
        ),
        (
            "<synthetic>",
            json!([{"type":"text","text":"Another synthetic message"}]),
        ),
        (
            "<synthetic>",
            json!([
                {"type":"text","text":"No response requested."},
                {"type":"tool_use","id":"tool1","name":"Bash","input":{"command":"pwd"}}
            ]),
        ),
        (
            "<synthetic>",
            json!([
                {"type":"text","text":"No response requested."},
                {"type":"image","source":{"type":"url","url":"https://example.com/image.png"}}
            ]),
        ),
    ] {
        let record = json!({"type":"assistant","uuid":"a1","message":{
            "model":model,"content":content
        }});
        let parsed = ClaudeProvider.parse_slice(format!("{record}\n").as_bytes(), 0);
        assert_eq!(parsed.messages.len(), 1, "{record}");
        assert_eq!(parsed.messages[0].id, "a1");
    }
}

#[test]
fn claude_header_ignores_synthetic_model_before_real_model() {
    let home = crate::providers::tests::unique_temp_dir("claude-synthetic-header");
    fs::create_dir_all(&home).unwrap();
    let path = home.join("session.jsonl");
    let synthetic = json!({"type":"assistant","message":{
        "model":" <SyNtHeTiC> ","content":[{"type":"text","text":"No response requested."}]
    }});
    fs::write(&path, format!("{synthetic}\n")).unwrap();
    assert!(ClaudeProvider.extract_header_meta(&path).model.is_none());

    let real = json!({"type":"assistant","message":{"model":"claude-opus-4-5"}});
    fs::write(&path, format!("{synthetic}\n{real}\n")).unwrap();
    assert_eq!(
        ClaudeProvider.extract_header_meta(&path).model.as_deref(),
        Some("Opus 4.5")
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn claude_interleaves_tools_pairs_results_diffs_todos_questions_and_model() {
    let long_output = "log line 0123456789\n".repeat(300);
    let long_b64 = "B".repeat(300);
    let lines = vec![
        json!({
            "type": "assistant",
            "uuid": "a1",
            "timestamp": "2026-11-26T10:00:02Z",
            "message": {
                "model": "claude-opus-4-6",
                "content": [
                    {"type": "thinking", "thinking": "secret chain of thought"},
                    {"type": "text", "text": "Inspecting file https://example.com/screen.png"},
                    {
                        "type": "tool_use",
                        "id": "call_edit",
                        "name": "Edit",
                        "input": {
                            "file_path": "/repo/src/main.rs",
                            "old_string": "fn old() {}",
                            "new_string": "fn new() {}\nfn extra() {}"
                        }
                    },
                    {
                        "type": "tool_use",
                        "id": "call_todo",
                        "name": "TodoWrite",
                        "input": {
                            "todos": [
                                {"content": "Build parser", "status": "completed"},
                                {"content": "Write tests", "status": "in_progress"}
                            ]
                        }
                    },
                    {
                        "type": "tool_use",
                        "id": "call_bash",
                        "name": "Bash",
                        "input": {"command": "cargo test", "description": "Run tests"}
                    },
                    {
                        "type": "tool_use",
                        "id": "call_q_done",
                        "name": "AskUserQuestion",
                        "input": {
                            "questions": [{
                                "question": "Old question?",
                                "header": "Old",
                                "options": [{"label": "Yes", "description": "Proceed"}]
                            }]
                        }
                    },
                    {
                        "type": "tool_use",
                        "id": "call_q_open",
                        "name": "AskUserQuestion",
                        "input": {
                            "questions": [{
                                "question": "Which mode?",
                                "header": "Mode",
                                "multiSelect": true,
                                "options": [
                                    {"label": "Fast", "description": "Quick"},
                                    {"label": "Thorough", "description": "Deep"}
                                ]
                            }]
                        }
                    }
                ]
            }
        }),
        json!({
            "type": "user",
            "uuid": "u_tr",
            "toolUseResult": {
                "filePath": "/repo/src/main.rs",
                "structuredPatch": [{"lines": ["-fn old() {}", "+fn new() {}", "+fn extra() {}"]}]
            },
            "message": {
                "content": [
                    {"type": "tool_result", "tool_use_id": "call_edit", "content": format!("ok data:image/png;base64,{long_b64}")},
                    {"type": "tool_result", "tool_use_id": "call_todo", "content": "saved"},
                    {"type": "tool_result", "tool_use_id": "call_bash", "is_error": true, "content": long_output},
                    {"type": "tool_result", "tool_use_id": "call_q_done", "content": "Yes"}
                ]
            }
        }),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);

    // Tool-result-only user entry must NOT produce an empty User message
    assert_eq!(parsed.messages.len(), 1);
    assert_eq!(parsed.model.as_deref(), Some("Opus 4.6"));
    assert_eq!(parsed.todos.len(), 2);
    assert_eq!(parsed.todos[0].status, TodoStatus::Completed);
    assert_eq!(parsed.todos[1].status, TodoStatus::InProgress);
    assert!(parsed.has_pending_question);
    assert_eq!(parsed.tail_activity, TailActivity::AwaitingUserInput);

    let msg = &parsed.messages[0];
    assert!(!msg.text.contains("secret chain"));
    assert!(msg.blocks.iter().any(|b| matches!(b, MessageBlock::Image { url: Some(u), .. } if u == "https://example.com/screen.png")));

    // Verify Edit tool_use paired with Completed, diff, summary +2 -1, base64 scrubbed
    let edit_blk = msg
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
            } if call_id == "call_edit" => Some((summary, status, diff, output)),
            _ => None,
        })
        .unwrap();
    assert_eq!(edit_blk.0, "Edited main.rs +2 -1");
    assert_eq!(*edit_blk.1, ToolStatus::Completed);
    assert_eq!(edit_blk.2.as_ref().unwrap().added, 2);
    assert_eq!(edit_blk.2.as_ref().unwrap().removed, 1);
    assert!(edit_blk.3.as_deref().unwrap().contains("[image omitted]"));

    // Verify Bash error & 4000-char cap
    let bash_blk = msg
        .blocks
        .iter()
        .find_map(|b| match b {
            MessageBlock::ToolUse {
                call_id,
                summary,
                status,
                detail,
                ..
            } if call_id == "call_bash" => Some((summary, status, detail)),
            _ => None,
        })
        .unwrap();
    assert_eq!(bash_blk.0, "Ran Run tests");
    assert_eq!(*bash_blk.1, ToolStatus::Error);
    assert_eq!(bash_blk.2.chars().count(), MAX_TOOL_DETAIL_CHARS);
    assert!(!bash_blk.2.contains("[image omitted]"));

    // Verify ONLY call_q_open emitted as QuestionPrompt (call_q_done was answered)
    let q_prompts: Vec<_> = msg
        .blocks
        .iter()
        .filter_map(|b| match b {
            MessageBlock::QuestionPrompt {
                prompt_id,
                provider,
                questions,
            } => Some((prompt_id, provider, questions)),
            _ => None,
        })
        .collect();
    assert_eq!(q_prompts.len(), 1);
    assert_eq!(q_prompts[0].0, "call_q_open");
    assert_eq!(q_prompts[0].1, "claude");
    assert!(q_prompts[0].2[0].multi_select);
}

#[test]
fn claude_task_create_and_update_and_model_formatting() {
    assert_eq!(
        format_claude_model("claude-sonnet-4-5-20250929"),
        "Sonnet 4.5"
    );
    assert_eq!(format_claude_model("claude-haiku-3-5"), "Haiku 3.5");
    assert_eq!(
        sanitize_claude_project_dir("/home/user/my-app"),
        "-home-user-my-app"
    );

    let lines = vec![
        json!({
            "type": "assistant", "uuid": "a1",
            "message": {"content": [{"type":"tool_use","id":"tc1","name":"TaskCreate","input":{"subject":"Fix bug"}}]}
        }),
        json!({
            "type": "user", "uuid": "u1",
            "message": {"content": [{"type":"tool_result","tool_use_id":"tc1","content":"Created task #7"}]}
        }),
        json!({
            "type": "assistant", "uuid": "a2",
            "message": {"content": [{"type":"tool_use","id":"tu1","name":"TaskUpdate","input":{"taskId":"7","status":"completed"}}]}
        }),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.todos.len(), 1);
    assert_eq!(parsed.todos[0].content, "Fix bug");
    assert_eq!(parsed.todos[0].status, TodoStatus::Completed);
}

#[test]
fn parses_claude_jsonl_messages_slice1_compat() {
    let dir = std::env::temp_dir().join(format!("multibotd-claude-compat-{}", std::process::id()));
    let proj = dir.join(".claude").join("projects").join("demo");
    fs::create_dir_all(&proj).unwrap();
    let path = proj.join("abc123.jsonl");
    fs::write(
        &path,
        concat!(
            r#"{"type":"user","uuid":"u1","cwd":"/repo","timestamp":"2026-11-26T10:00:00Z","message":{"content":"hello claude"}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"a1","timestamp":"2026-11-26T10:00:02Z","message":{"content":[{"type":"text","text":"hi from rust daemon"}]}}"#,
            "\n"
        ),
    )
    .unwrap();

    let sessions = discover_all_sessions(&dir, 10);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].agent, AgentKind::Claude);
    assert_eq!(sessions[0].title, "hello claude");
    assert_eq!(sessions[0].cwd.as_deref(), Some("/repo"));
    assert!(!sessions[0].working);
    assert_eq!(sessions[0].last_assistant_id.as_deref(), Some("a1"));
    assert_eq!(
        sessions[0].last_assistant_preview.as_deref(),
        Some("hi from rust daemon")
    );

    let (msgs, offset) = read_messages_from_file(AgentKind::Claude, &path, 0, None).unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].role, MessageRole::User);
    assert_eq!(msgs[0].text, "hello claude");
    assert_eq!(msgs[1].role, MessageRole::Assistant);
    assert_eq!(msgs[1].text, "hi from rust daemon");
    assert!(offset > 0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn claude_preserves_long_access_url_in_user_message_for_pending_send_matching() {
    let token = "aB09+/Z".repeat(50);
    let text = format!(
        "https://triage.ancient-glitter-9ac9.workers.dev/cdn-cgi/access/authorized?nonce=abc&state=deadbeef.{token}%3D%3D https://screencast2.com/G3wBm.png"
    );
    for content in [json!(&text), json!([{"type": "text", "text": &text}])] {
        let line = json!({
            "type": "user",
            "uuid": "u_access_url",
            "message": {"content": content}
        });
        let payload = format!("{line}\n");
        let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);

        assert_eq!(parsed.messages.len(), 1);
        let message = &parsed.messages[0];
        assert_eq!(message.id, "u_access_url");
        assert_eq!(message.role, MessageRole::User);
        assert_eq!(message.text, text);
        assert!(message.blocks.iter().any(|block| matches!(
            block,
            MessageBlock::Text { text: block_text } if block_text == &text
        )));
    }
}

#[test]
fn claude_scrubs_inline_60kb_base64_in_user_and_assistant_text() {
    let blob = "A".repeat(60_000);
    let lines = vec![
        json!({
            "type": "user",
            "uuid": "u_b64",
            "message": {"content": format!("Check screenshot: data:image/png;base64,{blob} done")}
        }),
        json!({
            "type": "assistant",
            "uuid": "a_b64",
            "message": {"content": [{"type": "text", "text": format!("Here is image: data:image/png;base64,{blob} done")}]}
        }),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.messages.len(), 2);

    assert_eq!(
        parsed.messages[0].text,
        "Check screenshot: [image omitted] done"
    );
    assert!(parsed.messages[0].blocks.iter().any(|b| matches!(
        b,
        MessageBlock::Text { text } if text == "Check screenshot: [image omitted] done"
    )));
    assert_eq!(
        parsed.messages[1].text,
        "Here is image: [image omitted] done"
    );
    assert!(parsed.messages[1].blocks.iter().any(|b| matches!(
        b,
        MessageBlock::Text { text } if text == "Here is image: [image omitted] done"
    )));
}

#[test]
fn claude_interrupted_or_superseded_ask_user_question_is_not_pending() {
    let ask_line = json!({
        "type": "assistant",
        "uuid": "a1",
        "message": {
            "content": [{
                "type": "tool_use",
                "id": "q_stale",
                "name": "AskUserQuestion",
                "input": {
                    "questions": [{
                        "question": "Pick option?",
                        "header": "Opt",
                        "options": [{"label": "A", "description": "Alpha"}]
                    }]
                }
            }]
        }
    });

    // Case 1: Immediately interrupted by user (no subsequent messages yet)
    let interrupted_payload = format!(
        "{ask_line}\n{}\n",
        json!({"type": "user", "uuid": "u_int", "message": {"content": "[Request interrupted by user]"}})
    );
    let p_int = ClaudeProvider.parse_slice(interrupted_payload.as_bytes(), 0);
    assert!(!p_int.has_pending_question);
    assert_eq!(p_int.tail_activity, TailActivity::Idle);
    assert!(!p_int.messages.iter().any(|m| {
        m.blocks
            .iter()
            .any(|b| matches!(b, MessageBlock::QuestionPrompt { .. }))
    }));

    // Case 2: Interrupted and superseded by subsequent user + assistant turn
    let superseded_payload = format!(
        "{interrupted_payload}{}\n{}\n",
        json!({"type": "user", "uuid": "u2", "message": {"content": "Never mind, do X instead"}}),
        json!({"type": "assistant", "uuid": "a2", "message": {"content": [{"type": "text", "text": "Done with X!"}]}})
    );
    let dir = std::env::temp_dir().join(format!("multibotd-claude-stale-q-{}", std::process::id()));
    let proj = dir.join(".claude/projects/demo");
    fs::create_dir_all(&proj).unwrap();
    fs::write(proj.join("stale_q.jsonl"), &superseded_payload).unwrap();

    let p_sup = ClaudeProvider.parse_slice(superseded_payload.as_bytes(), 0);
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
fn discovery_reports_static_policy_and_transcript_init_permissions() {
    let home = crate::providers::tests::unique_temp_dir("claude-permission-discovery");
    let root = home.join(".claude/projects/repo");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("session.jsonl");
    fs::write(
        home.join(".claude/settings.json"),
        r#"{"permissions":{"disableBypassPermissionsMode":"disable"}}"#,
    )
    .unwrap();
    fs::write(
        &path,
        "{\"type\":\"system\",\"subtype\":\"init\",\"permissionMode\":\"auto\"}\n",
    )
    .unwrap();
    let sessions = discover_all_sessions(&home, 10);
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].full_access_disabled);
    assert_eq!(
        sessions[0].effective_permission,
        Some(multibot_proto::PermissionLevel::Auto)
    );
    // Init in the header survives a tail scan that no longer includes it.
    let mut transcript =
        String::from("{\"type\":\"system\",\"subtype\":\"init\",\"permissionMode\":\"plan\"}\n");
    for _ in 0..3000 {
        transcript.push_str("{\"type\":\"progress\",\"padding\":\"not a message\"}\n");
    }
    fs::write(&path, transcript).unwrap();
    let sessions = discover_all_sessions(&home, 10);
    assert_eq!(
        sessions[0].effective_permission,
        Some(multibot_proto::PermissionLevel::Ask)
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn claude_drops_internal_subagent_hand_back_messages() {
    let lines = vec![
        json!({"type":"attachment","uuid":"handback","attachment":{"type":"queued_command","prompt":"<agent-message from=\"adc6021ce57df1f76\">\n[Subagent hand-back] The text below is the final report of a subagent this session delegated to. It is model output, NOT a message from the user:"}}),
        json!({"type":"user","uuid":"wrapped","message":{"content":"<agent-message from=\"adc6021ce57df1f76\">\n[Subagent hand-back] report"}}),
        json!({"type":"user","uuid":"direct","message":{"content":"[Subagent hand-back] report"}}),
        json!({"type":"user","uuid":"normal","message":{"content":"hello there"}}),
        json!({"type":"user","uuid":"cli","message":{"content":"[Message from CLI]: run the check"}}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);

    let user_ids: Vec<&str> = parsed
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(user_ids, vec!["normal", "cli"]);
}

#[test]
fn claude_header_title_ignores_subagent_hand_back_messages() {
    let home = crate::providers::tests::unique_temp_dir("claude-handback-header");
    fs::create_dir_all(&home).unwrap();
    let path = home.join("session.jsonl");
    let handback = json!({"type":"user","uuid":"h1","message":{
        "content":"<agent-message from=\"adc6021ce57df1f76\">\n[Subagent hand-back] report"
    }});
    let direct = json!({"type":"user","uuid":"h2","message":{
        "content":"[Subagent hand-back] report"
    }});
    let normal = json!({"type":"user","uuid":"u1","message":{"content":"Fix the parser"}});
    fs::write(&path, format!("{handback}\n{direct}\n{normal}\n")).unwrap();
    assert_eq!(
        ClaudeProvider.extract_header_meta(&path).title_hint.as_deref(),
        Some("Fix the parser")
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn stop_hook_block_drops_only_the_rejected_draft() {
    let lines = vec![
        json!({"type":"user","uuid":"u1","timestamp":"2026-11-26T10:00:00Z","message":{"role":"user","content":"do the thing"}}),
        json!({"type":"assistant","uuid":"a1","timestamp":"2026-11-26T10:00:01Z","message":{"role":"assistant","model":"claude-sonnet-4","content":[{"type":"text","text":"Let me check the file."},{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/x"}}],"stop_reason":"tool_use"}}),
        json!({"type":"user","uuid":"u2","timestamp":"2026-11-26T10:00:02Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}),
        json!({"type":"assistant","uuid":"a2","timestamp":"2026-11-26T10:00:03Z","message":{"role":"assistant","model":"claude-sonnet-4","content":[{"type":"text","text":"**First draft that rambles on for three paragraphs.**"}],"stop_reason":"end_turn"}}),
        json!({"type":"user","isMeta":true,"isSidechain":false,"uuid":"m1","message":{"role":"user","content":"Stop hook feedback:\nYour reply asks Valentin something below the first paragraph."}}),
        json!({"type":"attachment","uuid":"m2","attachment":{"type":"hook_blocking_error","hookName":"Stop","hookEvent":"Stop","blockingError":{"blockingError":"reply too long"}}}),
        json!({"type":"assistant","uuid":"a3","timestamp":"2026-11-26T10:00:04Z","message":{"role":"assistant","model":"claude-sonnet-4","content":[{"type":"text","text":"Short final reply."}],"stop_reason":"end_turn"}}),
    ];
    let payload: String = lines.into_iter().map(|v| format!("{v}\n")).collect();
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);

    let assistant: Vec<(&str, &str)> = parsed
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .map(|m| (m.id.as_str(), m.text.as_str()))
        .collect();
    assert_eq!(
        assistant,
        vec![("a1", "Let me check the file."), ("a3", "Short final reply.")],
        "{:?}",
        parsed.messages
    );
    assert!(
        !parsed.messages.iter().any(|m| m.id == "a2"),
        "the rejected draft reply must not survive"
    );
    assert_eq!(
        parsed.last_assistant_preview.as_deref(),
        Some("Short final reply.")
    );
}

fn stop_hook_rows(tag: &str) -> Vec<Value> {
    vec![
        json!({"type":"user","isMeta":true,"uuid":format!("fb-{tag}"),"message":{"role":"user","content":"Stop hook feedback:\nkeep going"}}),
        json!({"type":"attachment","uuid":format!("att-{tag}"),"attachment":{"type":"hook_blocking_error","hookName":"Stop","hookEvent":"Stop","blockingError":{"blockingError":"keep going"}}}),
    ]
}

fn claude_user(id: &str, text: &str) -> Value {
    json!({"type":"user","uuid":id,"message":{"role":"user","content":text}})
}

fn claude_text(id: &str, text: &str, stop_reason: &str) -> Value {
    json!({"type":"assistant","uuid":id,"message":{"role":"assistant","model":"claude-opus-5-6","content":[{"type":"text","text":text}],"stop_reason":stop_reason}})
}

fn claude_tool(id: &str, call: &str) -> Value {
    json!({"type":"assistant","uuid":id,"message":{"role":"assistant","model":"claude-opus-5-6","content":[{"type":"tool_use","id":call,"name":"Bash","input":{"command":"ls"}}],"stop_reason":"tool_use"}})
}

fn claude_tool_result(id: &str, call: &str) -> Value {
    json!({"type":"user","uuid":id,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":call,"content":"ok"}]}})
}

fn parse_claude_rows(rows: &[Value]) -> crate::providers::ParsedSlice {
    let payload: String = rows.iter().map(|v| format!("{v}\n")).collect();
    ClaudeProvider.parse_slice(payload.as_bytes(), 0)
}

fn message_ids(parsed: &crate::providers::ParsedSlice) -> Vec<&str> {
    parsed.messages.iter().map(|m| m.id.as_str()).collect()
}

#[test]
fn stop_hook_continuation_keeps_the_answer_before_it() {
    let mut rows = vec![
        claude_user("u1", "what si wrong with the ad?"),
        claude_text("m1", "The headline is cut off.", "end_turn"),
    ];
    rows.extend(stop_hook_rows("1"));
    rows.extend([
        claude_text("next", "Taking the next two in the view.", "tool_use"),
        claude_tool("bash", "t1"),
        claude_tool_result("r1", "t1"),
        claude_text("m3", "Both are done.", "end_turn"),
    ]);
    let parsed = parse_claude_rows(&rows);
    assert_eq!(message_ids(&parsed), ["u1", "m1", "next", "bash", "m3"]);
    assert_eq!(parsed.messages[1].text, "The headline is cut off.");
    assert!(!parsed.suppressed_stop_hook_draft);
    assert!(!parsed.pending_stop_hook_block);
}

#[test]
fn a_second_stop_hook_cannot_reach_an_answer_that_already_survived_one() {
    let mut rows = vec![
        claude_user("u1", "explain it"),
        claude_text("m1", "The real answer.", "end_turn"),
    ];
    rows.extend(stop_hook_rows("1"));
    rows.extend([claude_tool("bash", "t1"), claude_tool_result("r1", "t1")]);
    rows.extend(stop_hook_rows("2"));
    rows.push(claude_text("m3", "Work finished.", "end_turn"));
    assert_eq!(
        message_ids(&parse_claude_rows(&rows)),
        ["u1", "m1", "bash", "m3"]
    );
}

#[test]
fn stop_hook_without_a_follow_up_keeps_the_reply_visible() {
    use crate::providers::{DeltaRead, FirstTurnOutcome, read_history_delta, read_history_page};
    let mut rows = vec![
        claude_user("u1", "explain it"),
        claude_text("m1", "The answer.", "end_turn"),
    ];
    let before: String = rows.iter().map(|v| format!("{v}\n")).collect();
    let hook: String = stop_hook_rows("1")
        .iter()
        .map(|v| format!("{v}\n"))
        .collect();
    rows.extend(stop_hook_rows("1"));
    let parsed = parse_claude_rows(&rows);
    assert_eq!(message_ids(&parsed), ["u1", "m1"]);
    assert!(parsed.pending_stop_hook_block);
    assert!(!parsed.suppressed_stop_hook_draft);
    assert_eq!(parsed.tail_activity, TailActivity::Working);

    let home = crate::providers::tests::unique_temp_dir("claude-stop-hook-pending");
    fs::create_dir_all(&home).unwrap();
    let path = home.join("session.jsonl");
    fs::write(&path, format!("{before}{hook}")).unwrap();
    let delta = read_history_delta(AgentKind::Claude, &path, before.len() as u64, None).unwrap();
    assert!(
        matches!(
            delta,
            DeltaRead::Appended {
                pending_stop_hook_block: true,
                first_turn_outcome: FirstTurnOutcome::None,
                ..
            }
        ),
        "{delta:?}"
    );
    let page = read_history_page(AgentKind::Claude, &path, None, None, None, None).unwrap();
    assert!(page.pending_stop_hook_block);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_user_message_or_interrupt_after_a_stop_hook_keeps_the_reply() {
    for interruption in ["never mind, look at this", "[Request interrupted by user]"] {
        let mut rows = vec![
            claude_user("u1", "explain it"),
            claude_text("m1", "The answer.", "end_turn"),
        ];
        rows.extend(stop_hook_rows("1"));
        rows.push(claude_user("u2", interruption));
        let parsed = parse_claude_rows(&rows);
        assert!(!parsed.pending_stop_hook_block, "{interruption}");
        let interrupted = interruption.starts_with('[');
        assert_eq!(
            parsed.tail_activity,
            if interrupted {
                TailActivity::Idle
            } else {
                TailActivity::Working
            },
            "{interruption}"
        );
        rows.push(claude_text("m2", "New answer.", "end_turn"));
        let parsed = parse_claude_rows(&rows);
        assert!(message_ids(&parsed).contains(&"m1"), "{interruption}");
        assert!(message_ids(&parsed).contains(&"m2"), "{interruption}");
    }
}

#[test]
fn an_api_error_after_a_stop_hook_does_not_replace_the_reply() {
    let mut rows = vec![
        claude_user("u1", "explain it"),
        claude_text("m1", "The answer.", "end_turn"),
    ];
    rows.extend(stop_hook_rows("1"));
    rows.push(json!({"type":"assistant","uuid":"err","isApiErrorMessage":true,"message":{"role":"assistant","model":"<synthetic>","content":[{"type":"text","text":"API Error: Overloaded"}],"stop_reason":"stop_sequence"}}));
    assert_eq!(message_ids(&parse_claude_rows(&rows)), ["u1", "m1", "err"]);
}
