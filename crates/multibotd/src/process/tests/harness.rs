use super::*;

#[cfg(unix)]
#[tokio::test]
async fn switch_harness_delivers_handover_to_target_only_on_first_prompt() {
    use multibot_proto::{HandoverContext, HandoverTurn, HarnessChoice, MessageRole};
    use notify::Watcher;
    use std::os::unix::fs::PermissionsExt;
    for target in HarnessChoice::defaults() {
        let home = temp_home("switch-first-prompt");
        let original = home.join("original.jsonl");
        fs::write(&original, "").unwrap();
        let previous = SessionSummary {
            id: "original".into(),
            agent: AgentKind::Claude,
            title: "Keep this chat".into(),
            cwd: Some(home.to_string_lossy().into()),
            source_path: original.to_string_lossy().into(),
            ..Default::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.switch_harness(
            previous,
            target.clone(),
            HandoverContext {
                turns: vec![HandoverTurn {
                    role: MessageRole::User,
                    text: "Keep the GPU rule".into(),
                }],
            },
        )
        .unwrap();
        let ServerEvent::HarnessSwitched { session, .. } = rx.try_recv().unwrap() else {
            unreachable!()
        };
        for turn in 1..=2 {
            let captured = home.join(format!("arguments-{turn}"));
            let script = home.join(format!("fake-agent-{turn}"));
            fs::write(&script, format!(r#"#!/bin/sh
{{ printf '%s\n' "$@"; if [ "$1" = --input-format ]; then IFS= read -r input; printf '%s\n' "$input"; fi; }} > '{}.tmp'
mv '{}.tmp' '{}'
"#, captured.display(), captured.display(), captured.display())).unwrap();
            if target.agent == AgentKind::Antigravity && turn == 1 {
                let second = home.join("arguments-2");
                fs::write(
                    &script,
                    format!(
                        r#"#!/bin/sh
IFS= read -r input
printf '%s\n' "$input" > '{}.tmp'
mv '{}.tmp' '{}'
IFS= read -r input
printf '%s\n' "$input" > '{}.tmp'
mv '{}.tmp' '{}'
"#,
                        captured.display(),
                        captured.display(),
                        captured.display(),
                        second.display(),
                        second.display(),
                        second.display()
                    ),
                )
                .unwrap();
            }
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            mgr.set_test_bin_override(Some(script));
            let (event_tx, mut event_rx) = mpsc::unbounded_channel();
            let mut watcher =
                notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                    if let Ok(event) = event {
                        let _ = event_tx.send(event);
                    }
                })
                .unwrap();
            watcher
                .watch(&home, notify::RecursiveMode::NonRecursive)
                .unwrap();
            mgr.dispatch_prompt_internal(
                &session.id,
                session.agent,
                session.cwd.as_deref(),
                "Continue now",
                false,
                None,
            )
            .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(event) = event_rx.recv().await {
                    if event.paths.contains(&captured) {
                        return;
                    }
                }
                panic!("agent output watcher closed");
            })
            .await
            .unwrap();
            let args = fs::read_to_string(&captured).unwrap();
            assert!(args.contains("Continue now"), "{target:?}: {args}");
            assert_eq!(
                args.contains("Keep the GPU rule"),
                turn == 1,
                "{target:?}: {args}"
            );
            assert!(
                crate::continuity::load(&home, &session.id)
                    .unwrap()
                    .unwrap()
                    .started
            );
        }
        fs::remove_dir_all(home).unwrap();
    }
}

#[test]
fn switch_harness_preserves_metadata_history_and_rejects_busy_sessions() {
    use multibot_proto::{ChatMessage, HandoverContext, HarnessChoice};
    for target in HarnessChoice::defaults() {
        let home = temp_home("switch-harness");
        let source = home.join("original.jsonl");
        fs::write(&source, concat!(
                "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"Keep the GPU rule\"}}\n",
                "{\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"content\":\"Understood\"}}\n"
            )).unwrap();
        let original = fs::read(&source).unwrap();
        let previous = SessionSummary {
            id: "original".into(),
            agent: AgentKind::Claude,
            title: "Release planning".into(),
            cwd: Some(home.to_string_lossy().into()),
            source_path: source.to_string_lossy().into(),
            workspace: Some("Build".into()),
            ..Default::default()
        };
        let context = HandoverContext::from_messages(&[ChatMessage {
            text: "Keep the GPU rule".into(),
            ..Default::default()
        }]);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        let mut busy = previous.clone();
        busy.working = true;
        assert!(
            mgr.switch_harness(busy, target.clone(), context.clone())
                .is_err()
        );
        assert!(!ArchiveStore::load(&home).is_archived(&previous.id));
        mgr.switch_harness(previous.clone(), target.clone(), context.clone())
            .unwrap();
        let ServerEvent::HarnessSwitched {
            previous: old,
            session,
        } = rx.try_recv().unwrap()
        else {
            panic!("missing switch acknowledgement")
        };
        assert_eq!(old, previous);
        assert_eq!(session.title, previous.title);
        assert_eq!(session.cwd, previous.cwd);
        assert_eq!(session.workspace, previous.workspace);
        assert_eq!(session.agent, target.agent);
        assert_ne!(session.id, previous.id);
        let saved = crate::continuity::load(&home, &session.id)
            .unwrap()
            .unwrap();
        assert_eq!(saved.context, context);
        assert!(!saved.started);
        assert_eq!(
            MetadataStore::load(&home)
                .get(&session.id)
                .unwrap()
                .workspace,
            previous.workspace
        );
        let page = crate::continuity::read_page(
            &home,
            &session.id,
            session.agent,
            Path::new(&session.source_path),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            page.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["Keep the GPU rule", "Understood"]
        );
        assert_eq!(page.file_size, original.len() as u64);
        assert!(ArchiveStore::load(&home).is_archived(&previous.id));
        assert_eq!(fs::read(&source).unwrap(), original);
        mgr.set_test_bin_override(Some(home.join("missing-agent")));
        assert!(
            mgr.dispatch_prompt_internal(
                &session.id,
                session.agent,
                session.cwd.as_deref(),
                "Continue",
                false,
                None
            )
            .is_err()
        );
        assert!(
            !crate::continuity::load(&home, &session.id)
                .unwrap()
                .unwrap()
                .started
        );
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn switch_harness_codex_records_native_id_and_visible_reply() {
    let home = temp_home("switch-codex-output");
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
    append_history_record(
        &sink,
        &json!({"type":"session_meta", "payload":{"id":"session", "cwd":home}}),
    )
    .unwrap();
    let mut child = Command::new("sh").arg("-c").arg(concat!(
            "printf '%s\n' '{\"type\":\"thread.started\",\"thread_id\":\"native-thread\"}'; ",
            "printf '%s\n' '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"id\":\"reply\",\"text\":\"Continuing the same chat\"}}'"
        )).stdout(Stdio::piped()).spawn().unwrap();
    read_harness_output(
        child.stdout.take().unwrap(),
        &home,
        "session",
        &sink,
        true,
        AgentKind::Codex,
    )
    .await;
    assert!(child.wait().await.unwrap().success());
    assert_eq!(
        MetadataStore::load(&home)
            .get("session")
            .unwrap()
            .native_session_id
            .as_deref(),
        Some("native-thread")
    );
    let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
    assert_eq!(page.messages[0].text, "Continuing the same chat");
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn every_chat_client_reports_exit_without_a_transcript_write() {
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
    ] {
        let home = temp_home("exit-activity");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(PathBuf::from("/bin/true")));
        mgr.send_prompt(
            "exit-session",
            agent,
            Some(home.to_str().unwrap()),
            "prompt",
            None,
        )
        .await
        .unwrap();
        let events = tokio::time::timeout(Duration::from_secs(5), async {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                if let ServerEvent::HistoryAppend {
                    session_id,
                    messages,
                    working: Some(working),
                    ..
                } = event
                {
                    assert_eq!(session_id, "exit-session");
                    assert!(messages.is_empty());
                    events.push(working);
                    if !working {
                        break;
                    }
                }
            }
            events
        })
        .await
        .unwrap();
        assert_eq!(events, [true, false], "{agent:?}");
        fs::remove_dir_all(home).unwrap();
    }
}
