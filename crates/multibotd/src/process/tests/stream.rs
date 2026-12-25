use super::*;

#[cfg(unix)]
#[tokio::test]
async fn cursor_output_is_bounded_scrubbed_and_records_native_resume_id() {
    let home = temp_home("cursor-output");
    let sink = home.join(".multibot/cursor/session.jsonl");
    let mut metadata = MetadataStore::default();
    metadata.sessions.insert(
        "session".into(),
        SessionMetaEntry {
            agent: Some(AgentKind::Cursor),
            source_path: Some(sink.to_string_lossy().into()),
            ..Default::default()
        },
    );
    metadata.save(&home).unwrap();
    let mut child = Command::new("sh").arg("-c").arg(concat!(
            "printf '%s\\n' '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cursor-native\"}'; ",
            "head -c 300000 /dev/zero | tr '\\000' X; printf '\\n'; ",
            "printf '%s\\n' '{\"type\":\"assistant\",\"message\":{\"content\":\"done\"}}'"
        )).stdout(Stdio::piped()).spawn().unwrap();
    read_harness_output(
        child.stdout.take().unwrap(),
        &home,
        "session",
        &sink,
        true,
        AgentKind::Cursor,
    )
    .await;
    assert!(child.wait().await.unwrap().success());
    assert_eq!(
        MetadataStore::load(&home)
            .get("session")
            .unwrap()
            .native_session_id
            .as_deref(),
        Some("cursor-native")
    );
    let page = read_history_page(AgentKind::Cursor, &sink, None, None, None, None).unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].text, "done");
    assert!(fs::metadata(&sink).unwrap().len() < 1024);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn agy_stream_writer_persists_and_parses_back_rich_messages() {
    let home = temp_home("agy-writer");
    let sid = "agy-hosted-1";
    let hp = hosted_history_path(&home, sid);
    append_agy_user_row(&hp, sid, Some("/repo"), "Run build", 1).unwrap();

    let mut acc = AgyStreamAccumulator::new();
    let events = vec![
        json!({"event":"init","conversation_id":"conv-99","model":"gemini-4"}),
        json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,"state":"RUNNING","tool_name":"bash","tool_info":{"parameters":{"command":"cargo build"}}}}),
        json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,"state":"DONE","tool_name":"bash","tool_info":{"output":"Finished dev"}}}),
        json!({"event":"step_update","step_update":{"step_type":"agent_response","step_index":2,"state":"DONE","text_delta":"Build succeeded"}}),
        json!({"event":"result","result":{"status":"SUCCESS","conversation_id":"conv-99"}}),
    ];
    let mut seq = 2u64;
    let mut saw_end = false;
    for ev in events {
        for out in acc.feed_value(&ev, Some(1000), None) {
            if apply_agy_stream_output(&home, sid, &hp, out, seq).result_emitted {
                saw_end = true;
            }
            seq += 1;
        }
    }
    assert!(saw_end);
    assert_eq!(
        MetadataStore::load(&home)
            .get(sid)
            .and_then(|e| e.native_session_id.as_deref()),
        Some("conv-99")
    );

    let page = read_history_page(AgentKind::Antigravity, &hp, None, None, None, None).unwrap();
    assert_eq!(page.messages.len(), 3);
    assert_eq!(page.messages[0].text, "Run build");
    assert_eq!(page.messages[2].text, "Build succeeded");

    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn completed_agent_response_finishes_reply_without_ending_turn() {
    let home = temp_home("agy-early-end");
    let sid = "agy-early-1";
    let hp = hosted_history_path(&home, sid);
    let mut acc = AgyStreamAccumulator::new();

    let mut signal = AgyTurnSignal::default();
    for ev in [
        json!({"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"Done already"}}),
    ] {
        for out in acc.feed_value(&ev, Some(1000), None) {
            signal = apply_agy_stream_output(&home, sid, &hp, out, 1);
        }
    }
    assert!(
        signal.response_finished,
        "a completed agent_response must stop the desktop spinner"
    );
    assert!(
        !signal.result_emitted,
        "only event == \"result\" ends the turn and reopens agy's stdin"
    );
    let page = read_history_page(AgentKind::Antigravity, &hp, None, None, None, None).unwrap();
    assert_eq!(page.messages.last().unwrap().text, "Done already");
    assert_eq!(page.tail_activity, crate::providers::TailActivity::Idle);

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn hosted_stream_stops_mirroring_messages_as_soon_as_native_exists() {
    let home = temp_home("agy-stop-mirror");
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let mirror = hosted_history_path(&home, "hosted");
    append_agy_user_row(&mirror, "hosted", Some("/repo"), "Start", 1).unwrap();
    apply_agy_stream_output(
        &home,
        "hosted",
        &mirror,
        AgyStreamOutput::Init {
            conversation_id: Some(conversation.into()),
            model: Some("gemini".into()),
        },
        2,
    );
    let native = home
        .join(".gemini/antigravity-cli/brain")
        .join(conversation)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(native.parent().unwrap()).unwrap();
    fs::write(
        &native,
        "{\"type\":\"PLANNER_RESPONSE\",\"content\":\"Native reply\"}\n",
    )
    .unwrap();
    let mut acc = AgyStreamAccumulator::new();
    for event in [
        json!({"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"Native reply"}}),
        json!({"event":"result","result":{"status":"SUCCESS"}}),
    ] {
        for output in acc.feed_value(&event, None, None) {
            apply_agy_stream_output(&home, "hosted", &mirror, output, 3);
        }
    }
    assert!(
        !fs::read_to_string(&mirror)
            .unwrap()
            .contains("Native reply")
    );
    assert_eq!(
        MetadataStore::load(&home)
            .get("hosted")
            .unwrap()
            .source_path
            .as_deref()
            .map(Path::new),
        Some(native.as_path())
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn native_stream_events_never_duplicate_cli_transcript_rows() {
    let home = temp_home("agy-native-no-duplicates");
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let path = home
        .join(".gemini/antigravity-cli/brain")
        .join(conversation)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = "{\"type\":\"PLANNER_RESPONSE\",\"content\":\"native reply\"}\n";
    fs::write(&path, original).unwrap();
    let mut acc = AgyStreamAccumulator::new();
    for event in [
        json!({"event":"init","conversation_id":conversation}),
        json!({"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"native reply"}}),
        json!({"event":"result","result":{"status":"SUCCESS"}}),
    ] {
        for out in acc.feed_value(&event, Some(1000), None) {
            apply_agy_stream_output(&home, conversation, &path, out, 1);
        }
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(
        MetadataStore::load(&home)
            .get(conversation)
            .unwrap()
            .native_session_id
            .as_deref(),
        Some(conversation)
    );
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let hosted = hosted_history_path(&home, "hosted-session");
    fs::create_dir_all(hosted.parent().unwrap()).unwrap();
    fs::write(&hosted, "").unwrap();
    assert_eq!(
        mgr.agy_history_sink("hosted-session", Some(conversation)),
        path
    );
    fs::remove_dir_all(home).unwrap();
}

/// The `codex exec --json` fallback reports the same work the app-server host does; without
/// mirroring it, a fallback chat would show only the final reply.
#[cfg(unix)]
#[tokio::test]
async fn codex_exec_output_mirrors_tools_reasoning_and_usage() {
    use multibot_proto::{MessageBlock, TodoStatus};
    let home = temp_home("codex-exec-mirror");
    let sink = home.join(".multibot/codex/session.jsonl");
    let mut metadata = MetadataStore::default();
    metadata.sessions.insert(
        "session".into(),
        SessionMetaEntry {
            agent: Some(AgentKind::Codex),
            source_path: Some(sink.to_string_lossy().into()),
            ..Default::default()
        },
    );
    metadata.save(&home).unwrap();
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(concat!(
            "printf '%s\\n' '{\"type\":\"thread.started\",\"thread_id\":\"native-thread\"}'; ",
            "printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"id\":\"c1\",\"type\":\"command_execution\",\"command\":\"cargo test\",\"aggregated_output\":\"ok\",\"exit_code\":0,\"status\":\"completed\"}}'; ",
            "printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"id\":\"p1\",\"type\":\"file_change\",\"status\":\"completed\",\"changes\":[{\"path\":\"a.rs\",\"kind\":\"update\"}]}}'; ",
            "printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"id\":\"r1\",\"type\":\"reasoning\",\"text\":\"Thought about it\"}}'; ",
            "printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"id\":\"t1\",\"type\":\"todo_list\",\"items\":[{\"text\":\"ship it\",\"completed\":true}]}}'; ",
            "printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"all done\"}}'; ",
            "printf '%s\\n' '{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":7,\"output_tokens\":3}}'"
        ))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let summary = read_harness_output(
        child.stdout.take().unwrap(),
        &home,
        "session",
        &sink,
        true,
        AgentKind::Codex,
    )
    .await;
    assert!(child.wait().await.unwrap().success());
    assert!(summary.wrote_reply);
    assert_eq!(
        MetadataStore::load(&home)
            .get("session")
            .unwrap()
            .native_session_id
            .as_deref(),
        Some("native-thread")
    );

    let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
    assert!(page.messages.iter().any(|m| m.text == "all done"));
    let names: Vec<&str> = page
        .messages
        .iter()
        .flat_map(|m| m.blocks.iter())
        .filter_map(|block| match block {
            MessageBlock::ToolUse { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        names,
        ["exec_command", "apply_patch", "Thinking", "update_plan"],
        "{:?}",
        page.messages
    );
    assert_eq!(page.todos.len(), 1);
    assert_eq!(page.todos[0].content, "ship it");
    assert_eq!(page.todos[0].status, TodoStatus::Completed);
    let raw = fs::read_to_string(&sink).unwrap();
    assert!(raw.contains("\"total_tokens\":10"), "{raw}");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn codex_owned_rows_carry_posted_timestamps() {
    let home = temp_home("codex-timestamps");
    let sink = home.join(".multibot/codex/session.jsonl");
    append_codex_user_row(&sink, "hello there").unwrap();
    let _ = crate::process::codex_app_server::mirror_item(
        &sink,
        &json!({"item": {"id": "m1", "type": "agentMessage", "text": "hi back"}}),
        false,
    );
    let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
    let user = page
        .messages
        .iter()
        .find(|message| message.text == "hello there")
        .unwrap();
    let assistant = page
        .messages
        .iter()
        .find(|message| message.text == "hi back")
        .unwrap();
    assert!(user.timestamp_ms.is_some(), "{user:?}");
    assert!(assistant.timestamp_ms.is_some(), "{assistant:?}");
    fs::remove_dir_all(home).unwrap();
}
