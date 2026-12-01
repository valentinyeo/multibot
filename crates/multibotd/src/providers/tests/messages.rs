use super::*;

#[test]
fn explicit_escalation_is_stripped_before_preview_formatting_and_capping() {
    for (marker, signal) in [
        ("[notify]", EscalationSignal::Notify),
        ("[NOTIFY-VALENTIN]", EscalationSignal::Notify),
        ("<!-- MuLtIbOt:NoTiFy -->", EscalationSignal::Notify),
        ("[silent]", EscalationSignal::Silent),
        ("[NO-NOTIFY]", EscalationSignal::Silent),
        ("<!-- multibot:silent -->", EscalationSignal::Silent),
    ] {
        for text in [
            format!("  {marker}\n# **Shipped.**  "),
            format!("# **Shipped.**\n{marker}"),
            format!("{marker} # **Shipped.** {marker}"),
        ] {
            let mut parsed = ParsedSlice {
                messages: vec![ChatMessage {
                    id: "reply".into(),
                    role: MessageRole::Assistant,
                    text,
                    ..Default::default()
                }],
                ..Default::default()
            };
            populate_last_assistant_fields(&mut parsed);
            assert_eq!(parsed.escalation, Some(signal), "{marker}");
            assert_eq!(
                parsed.last_assistant_preview.as_deref(),
                Some("Shipped."),
                "{marker}"
            );
        }
        let payload = format!(
            "{}\n",
            json!({"type":"assistant", "uuid":"reply", "message":{"content": format!("{} {marker}", "Long reply ".repeat(MAX_PREVIEW_CHARS))}})
        );
        let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);
        assert_eq!(parsed.escalation, Some(signal));
        assert!(!parsed.last_assistant_preview.unwrap().contains('['));
    }
    for text in [
        "The marker [notify] is documented here.",
        "`[silent]`",
        "```\n[notify]\n```",
        "é[notify]é",
    ] {
        let payload = format!(
            "{}\n",
            json!({"type":"assistant", "message":{"content":text}})
        );
        assert_eq!(
            ClaudeProvider.parse_slice(payload.as_bytes(), 0).escalation,
            None,
            "{text}"
        );
    }
    let payload = format!(
        "{}\n",
        json!({"type":"assistant", "message":{"content":"[notify] Shipped. [silent]"}})
    );
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.escalation, Some(EscalationSignal::Silent));
    assert_eq!(parsed.last_assistant_preview.as_deref(), Some("Shipped."));
}

#[test]
fn explicit_signal_survives_when_the_final_reply_has_no_preview_prose() {
    for text in [
        "[silent]",
        "Ran tests. [silent]",
        "<!-- status only --> [silent]",
        "```sh\necho done\n``` [silent]",
    ] {
        let payload = format!(
            "{}\n{}\n",
            json!({"type":"assistant", "uuid":"old", "message":{"content":"[notify] Previous notification."}}),
            json!({"type":"assistant", "uuid":"final", "message":{"content":text}})
        );
        let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);
        assert_eq!(parsed.last_assistant_id.as_deref(), Some("final"));
        assert_eq!(parsed.escalation, Some(EscalationSignal::Silent));
        assert_eq!(parsed.last_assistant_preview.as_deref(), Some(""));
    }
}

#[test]
fn escalation_tracks_latest_final_reply_not_tools_or_previous_replies() {
    let payload = format!(
        "{}\n{}\n",
        json!({"type":"assistant", "uuid":"notify", "message":{"content":"[notify] Please approve."}}),
        json!({"type":"assistant", "uuid":"tool", "message":{"content":[{"type":"tool_use", "id":"call", "name":"bash", "input":{"command":"echo [silent]"}}]}})
    );
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.escalation, Some(EscalationSignal::Notify));
    let payload = format!(
        "{payload}{}\n",
        json!({"type":"assistant", "uuid":"routine", "message":{"content":"Routine progress."}})
    );
    let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);
    assert_eq!(parsed.escalation, None);
    assert_eq!(
        parsed.last_assistant_preview.as_deref(),
        Some("Routine progress.")
    );
}

#[test]
fn assistant_preview_preserves_scrubbing_whitespace_and_character_limit() {
    for text in [
        "A bounded prose segment. ".repeat(9000),
        " 🚀\t日本語\u{2003} ".repeat(100),
        "x".repeat(MAX_PREVIEW_CHARS),
        "x".repeat(MAX_PREVIEW_CHARS + 1),
        format!(
            " screenshot data:image/png;base64,{} done ",
            "A".repeat(4096)
        ),
        format!("\t{}\t answer ", "A".repeat(4096)),
        "  short\t\u{2003} reply  ".into(),
    ] {
        let expected = cap_chars(
            &strip_base64_cow(&collapse_whitespace(&text)),
            MAX_PREVIEW_CHARS,
        );
        let mut parsed = ParsedSlice {
            messages: vec![ChatMessage {
                id: "reply".into(),
                role: MessageRole::Assistant,
                text,
                ..Default::default()
            }],
            ..Default::default()
        };
        populate_last_assistant_fields(&mut parsed);
        assert_eq!(
            parsed.last_assistant_preview.as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(parsed.last_assistant_id.as_deref(), Some("reply"));
    }
}

#[test]
fn cap_chars_is_utf8_safe_for_emojis_and_cjk() {
    let s = "🚀日本語テスト🎉";
    assert_eq!(cap_chars(s, 4), "🚀日本…");
    assert_eq!(cap_chars(s, 20), s);
}

#[test]
fn unified_diff_and_40_line_cap() {
    let old = (1..=60)
        .map(|i| format!("old_{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let new = (1..=60)
        .map(|i| format!("new_{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let lines = compute_unified_diff_lines(&old, &new, 1);
    let diff = build_diff_block(Some("src/lib.rs".into()), lines).unwrap();
    assert_eq!(diff.added, 60);
    assert_eq!(diff.removed, 60);
    assert_eq!(diff.lines.len(), MAX_DIFF_LINES);
    assert_eq!(diff.truncated_lines, 80);
}

#[test]
fn extract_image_blocks_does_not_emit_bogus_local_path_for_http_urls() {
    let text = "See https://example.com/screen.png and https://cdn.example.io:8080/shot.png and /tmp/local.png";
    let blocks = extract_image_blocks(text);
    assert_eq!(
        blocks.len(),
        3,
        "expected 2 URL blocks + 1 local block, got {blocks:?}"
    );

    let urls: Vec<&str> = blocks
        .iter()
        .filter_map(|b| match b {
            MessageBlock::Image {
                url: Some(u),
                local_path: None,
                ..
            } => Some(u.as_str()),
            _ => None,
        })
        .collect();
    let locals: Vec<&str> = blocks
        .iter()
        .filter_map(|b| match b {
            MessageBlock::Image {
                url: None,
                local_path: Some(p),
                ..
            } => Some(p.as_str()),
            _ => None,
        })
        .collect();

    assert_eq!(
        urls,
        vec![
            "https://example.com/screen.png",
            "https://cdn.example.io:8080/shot.png"
        ]
    );
    assert_eq!(locals, vec!["/tmp/local.png"]);
    assert!(locals.iter().all(|p| !p.starts_with("//")));
}

#[test]
fn strip_system_reminders_preserves_text_between_multiple_tags() {
    let same_line = "<system-reminder>rem1</system-reminder> KEEP_SAME_LINE <system-reminder>rem2</system-reminder>\n";
    assert_eq!(strip_system_reminders(same_line).trim(), "KEEP_SAME_LINE");

    let multi_line = "<system-reminder>rem1</system-reminder> KEEP_LINE_1\nKEEP_LINE_2\n<system-reminder>rem2</system-reminder>\n";
    assert_eq!(
        strip_system_reminders(multi_line).trim(),
        "KEEP_LINE_1\nKEEP_LINE_2"
    );

    let standalone = "top\n  <system-reminder>\nhidden\n</system-reminder>  \r\nbottom";
    assert_eq!(strip_system_reminders(standalone), "top\nbottom");
}

#[test]
fn format_tool_summary_maps_apply_patch_delete_to_deleted() {
    let patch = "*** Begin Patch\n*** Delete File: src/old.rs\n*** End Patch";
    assert_eq!(
        format_tool_summary("apply_patch", &json!({ "input": patch })),
        "Deleted old.rs"
    );
}

#[test]
fn extract_image_blocks_preserves_uppercase_http_scheme_without_duplication() {
    let text = "Look at HTTPS://UPPER.IO/PIC.PNG and ![alt](HTTP://EXAMPLE.COM/A.JPG)";
    let blocks = extract_image_blocks(text);
    let urls: Vec<&str> = blocks
        .iter()
        .filter_map(|b| match b {
            MessageBlock::Image {
                url: Some(u),
                local_path: None,
                ..
            } => Some(u.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        urls,
        vec!["HTTP://EXAMPLE.COM/A.JPG", "HTTPS://UPPER.IO/PIC.PNG"]
    );
}

#[test]
fn format_tool_summary_diffs_todos_and_questions_scrub_base64_before_truncation() {
    let raw_b64 = "A".repeat(300);

    // 1. format_tool_summary scrubs base64 BEFORE 60-char truncation
    let summary = format_tool_summary(
        "Bash",
        &serde_json::json!({
            "command": format!("echo {raw_b64}")
        }),
    );
    assert_eq!(summary, "Ran echo [image omitted]");
    assert!(!summary.contains("AAAA"));

    // 2. build_diff_block scrubs base64 in kept diff lines
    let diff = build_diff_block(
        Some("src/a.ts".to_string()),
        vec![
            "+img=data:image/png;base64,iVBORw0KGgo=".to_string(),
            format!("-raw={raw_b64}"),
        ],
    )
    .unwrap();
    assert_eq!(
        diff.lines,
        vec!["+img=[image omitted]", "-raw=[image omitted]"]
    );

    // 3. sanitize_todo_content scrubs before MAX_TODO_CONTENT_CHARS (200)
    assert_eq!(
        sanitize_todo_content(&format!(
            "Verify data:image/png;base64,iVBORw0KGgo= {raw_b64}"
        )),
        "Verify [image omitted] [image omitted]"
    );

    // 4. parse_prompt_questions scrubs question, header, label, description
    let qs = parse_prompt_questions(&serde_json::json!([{
        "question": "Pick data:image/png;base64,iVBORw0KGgo= now?",
        "header": "Hdr data:image/png;base64,iVBORw0KGgo=",
        "options": [{
            "label": "Opt data:image/png;base64,iVBORw0KGgo=",
            "description": format!("Desc {raw_b64}")
        }]
    }]));
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].question, "Pick [image omitted] now?");
    assert_eq!(qs[0].header, "Hdr [image omitted]");
    assert_eq!(qs[0].options[0].label, "Opt [image omitted]");
    assert_eq!(qs[0].options[0].description, "Desc [image omitted]");

    // 5. Claude customTitle with data URI is scrubbed via truncate_title
    let dir = unique_temp_dir("claude-custom-title-b64");
    let p_ct = dir.join("custom_title.jsonl");
    fs::write(
        &p_ct,
        "{\"type\":\"custom-title\",\"customTitle\":\"Title data:image/png;base64,iVBORw0KGgo= end\"}\n",
    )
    .unwrap();
    let meta = MetadataStore::default();
    let archive = ArchiveStore::default();
    let active = HashSet::new();
    let live = LiveActivity::default();
    let server_workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &active,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &active,
        metadata: &meta,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &server_workspaces,
    };
    let s_ct = summarize_session(&ClaudeProvider, &p_ct, now_ms(), &ctx);
    assert_eq!(s_ct.title, "Title [image omitted] end");

    // 6. process::sanitize_title scrubs base64 before 63-char cap
    assert_eq!(
        crate::process::sanitize_title(&format!(
            "Note data:image/png;base64,iVBORw0KGgo= {raw_b64}"
        )),
        Some("Note [image omitted] [image omitted]".to_string())
    );

    // 7. StreamingBase64Scrubber::finish preserves byte order on trailing backslash
    assert_eq!(
        scrub_line_bytes(br#""abc\"#, 1024),
        Some(br#""abc\"#.to_vec())
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn verdict_preview_skips_tools_queues_wrappers_and_unfinished_prose() {
    let mut parsed = ParsedSlice {
        messages: vec![
            ChatMessage {
                id: "verdict".into(),
                text: "# **Shipped** [the fix](https://example.com).\nTests pass.".into(),
                timestamp_ms: Some(42),
                ..Default::default()
            },
            ChatMessage {
                id: "tool".into(),
                text: "Ran mkdir -p handoffs && cat > handoffs/result".into(),
                ..Default::default()
            },
            ChatMessage {
                id: "queue".into(),
                text: "Message queued".into(),
                ..Default::default()
            },
            ChatMessage {
                id: "wrapper".into(),
                text: "<system-reminder>Internal metadata</system-reminder>".into(),
                ..Default::default()
            },
            ChatMessage {
                id: "stream".into(),
                text: "Working on the next".into(),
                ..Default::default()
            },
        ],
        non_final_assistant_ids: HashSet::from(["stream".into()]),
        ..Default::default()
    };
    populate_last_assistant_fields(&mut parsed);
    assert_eq!(
        parsed.last_assistant_preview.as_deref(),
        Some("Shipped the fix.")
    );
    assert_eq!(parsed.last_assistant_id.as_deref(), Some("verdict"));
    assert_eq!(parsed.last_assistant_ms, Some(42));
}

#[test]
fn codex_commentary_and_antigravity_streaming_text_do_not_replace_a_verdict() {
    let codex = concat!(
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"phase\":\"final_answer\",\"content\":[{\"type\":\"output_text\",\"text\":\"Shipped.\"}]}}\n",
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"phase\":\"commentary\",\"content\":[{\"type\":\"output_text\",\"text\":\"Checking the next thing\"}]}}\n",
    );
    let parsed = CodexProvider.parse_slice(codex.as_bytes(), 0);
    assert_eq!(parsed.last_assistant_preview.as_deref(), Some("Shipped."));
    let agy = format!(
        "{}\n{}\n",
        json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":"Shipped."}),
        json!({"type":"PLANNER_RESPONSE", "status":"RUNNING", "content":"Checking the next thing"})
    );
    let parsed = AntigravityProvider.parse_slice(agy.as_bytes(), 0);
    assert_eq!(parsed.last_assistant_preview.as_deref(), Some("Shipped."));
}

#[test]
fn antigravity_history_and_stream_tools_cannot_mutate_a_completed_verdict() {
    for rows in [
        vec![
            json!({"type":"multibot_history", "row":{"role":"assistant", "text":"Shipped."}}),
            json!({"type":"multibot_history", "row":{"role":"tool", "call_id":"tool", "name":"bash", "input":{"command":"mkdir -p handoffs"}, "status":"completed"}}),
        ],
        vec![
            json!({"event":"step_update", "step_update":{"step_type":"agent_response", "step_index":1, "state":"DONE", "text_delta":"Shipped."}}),
            json!({"event":"result", "result":{"status":"SUCCESS"}}),
            json!({"event":"step_update", "step_update":{"step_type":"tool", "step_index":2, "state":"RUNNING", "tool_name":"bash", "tool_info":{"parameters":{"command":"mkdir -p handoffs"}}}}),
        ],
    ] {
        let payload: String = rows.iter().map(|row| format!("{row}\n")).collect();
        let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
        assert_eq!(parsed.last_assistant_preview.as_deref(), Some("Shipped."));
        assert_eq!(parsed.tail_activity, TailActivity::Working);
    }
}
