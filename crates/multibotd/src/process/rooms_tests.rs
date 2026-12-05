#![cfg(unix)]

use super::*;
use multibot_proto::RoomSenderKind;
use std::fs;

fn home() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let path = std::env::temp_dir().join(format!(
        "room-process-{}-{}-{}",
        std::process::id(),
        now_ms(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn setup(home: &Path, agent: AgentKind) -> (RoomStore, String, RoomTurn, String) {
    let store = RoomStore::new(home);
    let session = SessionSummary {
        id: "member".into(),
        agent,
        title: "Member".into(),
        cwd: Some(home.to_string_lossy().into()),
        ..Default::default()
    };
    let room = store
        .edit(
            None,
            Some("Planning"),
            std::slice::from_ref(&session.id),
            std::slice::from_ref(&session),
        )
        .unwrap();
    let (_, mut turns) = store.post(&room.id, "human question", &[session]).unwrap();
    let (turn, prompt) = turns.remove(0);
    (store, room.id, turn, prompt)
}

#[cfg(unix)]
fn fake_agent(home: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let binary = home.join("fake-agent");
    fs::write(&binary, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    binary
}

#[cfg(unix)]
async fn next_room_reply(
    rx: &mut mpsc::UnboundedReceiver<ServerEvent>,
) -> multibot_proto::RoomMessage {
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            match event {
                ServerEvent::RoomMessageAppend { message, .. } => return message,
                ServerEvent::Error { code, message } => panic!("{code}: {message}"),
                _ => {}
            }
        }
        panic!("room event stream closed");
    })
    .await
    .expect("room reply timed out")
}

#[cfg(unix)]
#[tokio::test]
async fn every_harness_publishes_only_its_completed_final_reply() {
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
    ] {
        let home = home();
        let (store, room, turn, prompt) = setup(&home, agent);
        let source = home.join(".multibot/native/member.jsonl");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        MetadataStore::update(&home, |metadata| {
            metadata.sessions.insert(
                "member".into(),
                SessionMetaEntry {
                    agent: Some(agent),
                    source_path: Some(source.to_string_lossy().into()),
                    ..Default::default()
                },
            );
        })
        .unwrap();
        let script = match agent {
            AgentKind::Claude => r#"read -r frame
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"SECRET"},{"type":"tool_use","name":"bash"}]}}'
printf '%s\n' '{"type":"result","is_error":false,"result":"Final @other"}'"#.to_string(),
            AgentKind::Codex => r#"printf '%s\n' '{"type":"item.completed","item":{"type":"reasoning","text":"SECRET"}}'
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","phase":"commentary","text":"Working"}}'
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","phase":"final_answer","text":"Final @other"}}'
printf '%s\n' '{"type":"turn.completed"}'"#.to_string(),
            AgentKind::Cursor => r#"printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"bash"}]}}'
printf '%s\n' '{"type":"result","is_error":false,"result":"Final @other"}'"#.to_string(),
            AgentKind::Antigravity => r#"read -r frame
printf '%s\n' '{"event":"step_update","step_update":{"step_type":"tool","step_index":1,"state":"DONE","tool_name":"bash","tool_info":{"output":"SECRET"}}}'
printf '%s\n' '{"event":"step_update","step_update":{"step_type":"agent_response","step_index":2,"state":"DONE","text_delta":"Final @other"}}'
printf '%s\n' '{"event":"result","result":{"status":"SUCCESS"}}'"#.to_string(),
            AgentKind::Pi => format!("printf '%s\\n' '{{\"type\":\"message\",\"id\":\"reply\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"thinking\",\"thinking\":\"SECRET\"}},{{\"type\":\"text\",\"text\":\"Final @other\"}}],\"stopReason\":\"stop\"}}}}' >> '{}'", source.display()),
            AgentKind::Shell => unreachable!(),
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let manager = ProcessManager::new(home.clone(), tx);
        manager.set_test_bin_override(Some(fake_agent(&home, &script)));
        manager.set_test_agy_acp(Some(false));
        manager
            .send_room_prompt(turn, home.to_str(), &prompt)
            .await
            .unwrap();
        let reply = next_room_reply(&mut rx).await;
        assert_eq!(reply.text, "Final @other", "{agent:?}");
        assert_eq!(reply.sender_agent, Some(agent));
        assert_eq!(reply.sender_session_id.as_deref(), Some("member"));
        assert!(reply.targets.is_empty());
        let history = store.history(&room, None).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[1].sender_kind, RoomSenderKind::Agent);
        assert!(manager.state.lock().unwrap().queues.is_empty());
        let _ = fs::remove_dir_all(home);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn private_turn_before_queued_room_turn_is_not_copied_and_scope_survives_restart() {
    let home = home();
    let (store, room, turn, prompt) = setup(&home, AgentKind::Claude);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let manager = ProcessManager::new(home.clone(), tx.clone());
    manager.set_test_bin_override(Some(fake_agent(
        &home,
        r#"read -r frame
case "$frame" in
  *PRIVATE*) printf '%s\n' '{"type":"result","result":"Private reply","is_error":false}' ;;
  *) printf '%s\n' '{"type":"result","result":"Room reply @member","is_error":false}' ;;
esac"#,
    )));
    manager
        .send_prompt(
            "member",
            AgentKind::Claude,
            home.to_str(),
            "PRIVATE",
            None,
            None,
        )
        .await
        .unwrap();
    let (_, queued) = manager
        .send_room_prompt(turn.clone(), home.to_str(), &prompt)
        .await
        .unwrap();
    assert!(queued.is_some());
    let loaded = queue_store::load_all(&home);
    assert_eq!(
        loaded["member"][0].room.as_ref().unwrap().parent_id,
        turn.parent_id
    );
    let reply = next_room_reply(&mut rx).await;
    assert_eq!(reply.text, "Room reply @member");
    assert_eq!(store.history(&room, None).unwrap().len(), 2);
    assert!(manager.state.lock().unwrap().queues.is_empty());

    let (_, mut turns) = store
        .post(
            &room,
            "after restart",
            &[SessionSummary {
                id: "member".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            }],
        )
        .unwrap();
    let (turn, prompt) = turns.remove(0);
    manager
        .state
        .lock()
        .unwrap()
        .active
        .insert("member".into(), ActiveSlot::Starting { token: 999 });
    assert!(
        manager
            .send_room_prompt(turn, home.to_str(), &prompt)
            .await
            .unwrap()
            .1
            .is_some()
    );
    let restarted = ProcessManager::new(home.clone(), tx);
    restarted.set_test_bin_override(Some(home.join("fake-agent")));
    restarted.resume_persisted_queues();
    assert_eq!(next_room_reply(&mut rx).await.text, "Room reply @member");
    assert_eq!(store.history(&room, None).unwrap().len(), 4);
    let _ = fs::remove_dir_all(home);
}

#[cfg(unix)]
#[tokio::test]
async fn failed_turns_do_not_publish_candidate_text() {
    for script in [
        "printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"Not final\"}}'; exit 1",
        "printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"Not final\"}}' '{\"type\":\"turn.failed\",\"error\":{\"message\":\"Failed\"}}'",
    ] {
        let home = home();
        let (store, room, turn, prompt) = setup(&home, AgentKind::Codex);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let manager = ProcessManager::new(home.clone(), tx);
        manager.set_test_bin_override(Some(fake_agent(&home, script)));
        manager
            .send_room_prompt(turn, home.to_str(), &prompt)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = rx.recv().await {
                assert!(!matches!(event, ServerEvent::RoomMessageAppend { .. }));
                if matches!(
                    event,
                    ServerEvent::HistoryAppend {
                        working: Some(false),
                        ..
                    }
                ) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(store.history(&room, None).unwrap().len(), 1);
        let _ = fs::remove_dir_all(home);
    }
}

#[test]
fn final_text_rejects_tool_thinking_and_commentary() {
    for value in [
        json!({"type":"assistant", "message":{"content":[{"type":"thinking", "thinking":"secret"}]}}),
        json!({"type":"item.completed", "item":{"type":"command_execution", "text":"tool"}}),
        json!({"type":"item.completed", "item":{"type":"agent_message", "phase":"commentary", "text":"working"}}),
        json!({"type":"result", "is_error":true, "result":"failed"}),
    ] {
        assert!(final_text(&value).is_none());
    }
}

#[test]
fn final_text_ignores_synthetic_no_response_result() {
    for text in ["No response requested.", "  no RESPONSE requested.\n"] {
        let value = json!({"type":"result", "is_error":false, "result":text});
        assert!(final_text(&value).is_none());
    }
    let value = json!({"type":"result", "is_error":false, "result":"Actual reply"});
    assert_eq!(final_text(&value), Some("Actual reply"));
}

#[tokio::test]
async fn queued_room_turn_is_cancelled_if_room_was_deleted_before_dispatch() {
    let home = home();
    let (store, room, turn, prompt) = setup(&home, AgentKind::Claude);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let manager = ProcessManager::new(home.clone(), tx);
    manager
        .state
        .lock()
        .unwrap()
        .active
        .insert("member".into(), ActiveSlot::Starting { token: 1 });
    assert!(
        manager
            .send_room_prompt(turn, home.to_str(), &prompt)
            .await
            .unwrap()
            .1
            .is_some()
    );
    store.delete(&room).unwrap();
    manager.state.lock().unwrap().active.remove("member");
    manager.drain_next_queued("member");
    assert!(
        matches!(rx.try_recv().unwrap(), ServerEvent::PromptStatus { status, .. } if status == "failed")
    );
    let state = manager.state.lock().unwrap();
    assert!(state.active.is_empty());
    assert!(state.room_turns.is_empty());
    assert!(state.queues.is_empty());
    drop(state);
    let _ = fs::remove_dir_all(home);
}
