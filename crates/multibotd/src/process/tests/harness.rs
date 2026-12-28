use super::*;

#[tokio::test]
async fn switch_harness_rejects_missing_cli_without_changing_the_chat() {
    use multibot_proto::{HandoverContext, HarnessChoice};
    for target in HarnessChoice::defaults() {
        let home = temp_home("switch-missing-cli");
        let source = home.join("original.jsonl");
        let history = b"{\"type\":\"user\",\"message\":{\"content\":\"Keep this chat\"}}\n";
        fs::write(&source, history).unwrap();
        let previous = SessionSummary {
            id: "original".into(),
            agent: AgentKind::Claude,
            title: "Keep this chat".into(),
            cwd: Some(home.to_string_lossy().into()),
            source_path: source.to_string_lossy().into(),
            ..Default::default()
        };
        MetadataStore::update(&home, |metadata| {
            metadata.sessions.insert(
                previous.id.clone(),
                SessionMetaEntry {
                    title: Some(previous.title.clone()),
                    agent: Some(previous.agent),
                    source_path: Some(previous.source_path.clone()),
                    ..Default::default()
                },
            );
        })
        .unwrap();
        let metadata = fs::read(MetadataStore::path(&home)).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(home.join("missing-agent")));
        let err = mgr
            .switch_harness(
                &mgr.out_tx,
                previous.clone(),
                target.clone(),
                HandoverContext { turns: Vec::new() },
            )
            .await
            .unwrap_err();
        let bin = match target.agent {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Antigravity => "agy",
            AgentKind::Pi => "pi",
            AgentKind::Cursor => "cursor-agent",
            AgentKind::Shell => unreachable!(),
        };
        assert_eq!(
            err.to_string(),
            format!(
                "{} ({bin}) is not installed on this server",
                target.agent.label()
            )
        );
        assert!(!ArchiveStore::load(&home).is_archived(&previous.id));
        assert!(!ArchiveStore::path(&home).exists());
        assert_eq!(fs::read(MetadataStore::path(&home)).unwrap(), metadata);
        assert_eq!(fs::read(&source).unwrap(), history);
        assert!(!home.join(".multibot/handovers").exists());
        assert!(rx.try_recv().is_err());
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn send_prompt_explains_missing_cli_and_working_folder() {
    for (agent, bin) in [
        (AgentKind::Claude, "claude"),
        (AgentKind::Codex, "codex"),
        (AgentKind::Antigravity, "agy"),
        (AgentKind::Pi, "pi"),
        (AgentKind::Cursor, "cursor-agent"),
    ] {
        let home = temp_home("send-missing-launch-input");
        let (tx, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        let binary = home.join("agent");
        mgr.set_test_bin_override(Some(binary.clone()));
        let err = mgr
            .send_prompt(
                "original",
                agent,
                Some(home.to_str().unwrap()),
                "hello",
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("{} ({bin}) is not installed on this server", agent.label())
        );
        fs::write(&binary, "fake agent").unwrap();
        let missing_cwd = home.join("missing-folder");
        let err = mgr
            .send_prompt(
                "original",
                agent,
                Some(missing_cwd.to_str().unwrap()),
                "hello",
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("Working folder does not exist: {}", missing_cwd.display())
        );
        assert!(mgr.active_session_ids().is_empty());
        assert!(!home.join(".multibot/pi").exists());
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn send_prompt_keeps_unexpected_spawn_error_causes() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("send-spawn-error-cause");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let binary = home.join("agent");
    mgr.set_test_bin_override(Some(binary.clone()));
    for (script, mode, kind) in [
        ("#!/bin/sh\n", 0o644, std::io::ErrorKind::PermissionDenied),
        (
            "#!/missing-multibot-interpreter\n",
            0o755,
            std::io::ErrorKind::NotFound,
        ),
    ] {
        fs::write(&binary, script).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(mode)).unwrap();
        let err = mgr
            .send_prompt(
                "original",
                AgentKind::Claude,
                Some(home.to_str().unwrap()),
                "hello",
                None,
                None,
            )
            .await
            .unwrap_err();
        let cause = err.downcast_ref::<std::io::Error>().unwrap();
        assert_eq!(cause.kind(), kind);
        let message = format!("{err:#}");
        assert!(message.contains("spawning"), "{message}");
        assert!(message.contains(&cause.to_string()), "{message}");
        assert!(!message.contains("is not installed"), "{message}");
        assert!(
            !message.contains("Working folder does not exist"),
            "{message}"
        );
    }
    fs::remove_dir_all(home).unwrap();
}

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
        mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
        mgr.switch_harness(
            &mgr.out_tx,
            previous,
            target.clone(),
            HandoverContext {
                turns: vec![HandoverTurn {
                    role: MessageRole::User,
                    text: "Keep the GPU rule".into(),
                }],
            },
        )
        .await
        .unwrap();
        let ServerEvent::HarnessSwitched { session, .. } = rx.try_recv().unwrap() else {
            unreachable!()
        };
        for turn in 1..=2 {
            let captured = home.join(format!("arguments-{turn}"));
            let script = home.join(format!("fake-agent-{turn}"));
            fs::write(&script, format!(r#"#!/bin/sh
{{ printf '%s\n' "$@"; for arg in "$@"; do if [ "$arg" = --input-format ]; then IFS= read -r input; printf '%s\n' "$input"; break; fi; done; }} > '{}.tmp'
mv '{}.tmp' '{}'
"#, captured.display(), captured.display(), captured.display())).unwrap();
            if target.agent == AgentKind::Codex {
                use std::io::Write;
                writeln!(fs::OpenOptions::new().append(true).open(&script).unwrap(),
                    "printf '%s\\n' '{{\"type\":\"thread.started\",\"thread_id\":\"native-thread\"}}'").unwrap();
            }
            if target.agent == AgentKind::Antigravity && turn == 1 {
                let second = home.join("arguments-2");
                fs::write(
                    &script,
                    format!(
                        r#"#!/bin/sh
IFS= read -r input
printf '%s\n' "$input" > '{}.tmp'
mv '{}.tmp' '{}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"reply"}}}}'
printf '%s\n' '{{"event":"result","result":{{"status":"SUCCESS"}}}}'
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
            mgr.submit_prompt(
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
            if target.agent == AgentKind::Codex {
                tokio::time::timeout(Duration::from_secs(3), async {
                    while let Some(event) = rx.recv().await {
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
            }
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
        remove_home_when_idle(mgr, home).await;
    }
}

#[tokio::test]
async fn switch_harness_preserves_metadata_history_and_rejects_busy_sessions() {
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
        mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
        let mut busy = previous.clone();
        busy.working = true;
        assert!(
            mgr.switch_harness(&mgr.out_tx, busy, target.clone(), context.clone())
                .await
                .is_err()
        );
        assert!(!ArchiveStore::load(&home).is_archived(&previous.id));
        mgr.switch_harness(
            &mgr.out_tx,
            previous.clone(),
            target.clone(),
            context.clone(),
        )
        .await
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
        if target.agent == previous.agent {
            assert_eq!(session.id, previous.id);
            assert_ne!(session.source_path, previous.source_path);
            assert!(!ArchiveStore::load(&home).is_archived(&previous.id));
            assert_eq!(
                MetadataStore::load(&home).get(&session.id).unwrap().archived,
                None
            );
        } else {
            assert_ne!(session.id, previous.id);
            assert!(ArchiveStore::load(&home).is_archived(&previous.id));
        }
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
        assert_eq!(fs::read(&source).unwrap(), original);
        mgr.set_test_bin_override(Some(home.join("missing-agent")));
        assert!(
            mgr.submit_prompt(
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

#[cfg(unix)]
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

#[cfg(unix)]
#[tokio::test]
async fn owned_codex_recovers_failed_handover_then_resumes_native_thread() {
    use multibot_proto::{HandoverContext, HandoverTurn, HarnessChoice, MessageRole};
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("codex-recover");
    let original = home.join("original.jsonl");
    fs::write(&original, "").unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
    mgr.switch_harness(
        &mgr.out_tx,
        SessionSummary {
            id: "original".into(),
            agent: AgentKind::Claude,
            cwd: Some(home.to_string_lossy().into()),
            source_path: original.to_string_lossy().into(),
            ..Default::default()
        },
        HarnessChoice::defaults()
            .into_iter()
            .find(|h| h.agent == AgentKind::Codex)
            .unwrap(),
        HandoverContext {
            turns: vec![HandoverTurn {
                role: MessageRole::User,
                text: "Keep the GPU rule".into(),
            }],
        },
    )
    .await
    .unwrap();
    let ServerEvent::HarnessSwitched { session, .. } = rx.try_recv().unwrap() else {
        unreachable!()
    };
    let mut handover = crate::continuity::load(&home, &session.id)
        .unwrap()
        .unwrap();
    handover.started = true;
    crate::continuity::save(&home, &session.id, &handover).unwrap();
    let sink = Path::new(&session.source_path);
    append_history_record(
        sink,
        &json!({"type":"session_meta", "payload":{"id":session.id}}),
    )
    .unwrap();
    for turn in 1..=2 {
        let captured = home.join(format!("args-{turn}"));
        let script = home.join(format!("codex-{turn}"));
        fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nprintf '%s\\n' '{{\"type\":\"thread.started\",\"thread_id\":\"native-thread\"}}'\n", captured.display())).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        mgr.set_test_bin_override(Some(script));
        mgr.submit_prompt(
            &session.id,
            AgentKind::Codex,
            session.cwd.as_deref(),
            "Continue",
            false,
            None,
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = rx.recv().await {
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
        let args = fs::read_to_string(captured).unwrap();
        assert_eq!(args.lines().any(|s| s == "resume"), turn == 2, "{args}");
        assert_eq!(args.contains("[Multibot handover]"), turn == 1, "{args}");
        assert_eq!(args.contains("Keep the GPU rule"), turn == 1, "{args}");
        if turn == 2 {
            assert!(args.contains("native-thread"), "{args}");
        }
        assert_eq!(
            MetadataStore::load(&home)
                .get(&session.id)
                .unwrap()
                .native_session_id
                .as_deref(),
            Some("native-thread")
        );
    }
    let rows: Vec<serde_json::Value> = fs::read_to_string(sink)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(
        rows.iter().filter(|r| r["type"] == "session_meta").count(),
        1
    );
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn owned_codex_failures_are_visible_and_replies_are_not_duplicated() {
    use std::os::unix::fs::PermissionsExt;
    for (output, expected) in [
        (
            "printf '%s\\n' '{\"type\":\"error\",\"message\":\"early error\"}' '{\"type\":\"turn.failed\",\"error\":{\"message\":\"Quota exhausted\"}}' '{\"type\":\"error\",\"message\":\"late error\"}'; exit 1",
            Some("Quota exhausted"),
        ),
        (
            "printf '%s\\n' 'Not inside a trusted directory' 'Reading additional input from stdin...' >&2; exit 1",
            Some("Not inside a trusted directory"),
        ),
        (
            "printf '%s\\n' '{\"type\":\"error\",\"message\":\"Authentication failed\"}'; exit 1",
            Some("Authentication failed"),
        ),
        ("exit 7", Some("Codex exited with status 7")),
        (
            "head -c 65536 /dev/zero | tr '\\000' x >&2; printf '\\nÉchec authentification\\n' >&2; exit 1",
            Some("Échec authentification"),
        ),
        (
            "printf '%s\\n' '2026-01-01 ERROR trace only' >&2; exit 1",
            Some("2026-01-01 ERROR trace only"),
        ),
        (
            "printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"id\":\"reply\",\"text\":\"A real reply\"}}'; exit 1",
            None,
        ),
        ("exit 0", None),
    ] {
        let home = temp_home("codex-errors");
        let sink = home.join(".multibot/codex/session.jsonl");
        let mut meta = MetadataStore::default();
        meta.sessions.insert(
            "session".into(),
            SessionMetaEntry {
                agent: Some(AgentKind::Codex),
                source_path: Some(sink.to_string_lossy().into()),
                ..Default::default()
            },
        );
        meta.save(&home).unwrap();
        let script = home.join("fake-codex");
        fs::write(&script, format!("#!/bin/sh\n{output}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(script));
        mgr.submit_prompt(
            "session",
            AgentKind::Codex,
            Some(home.to_str().unwrap()),
            "Hello",
            false,
            None,
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = rx.recv().await {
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
        let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
        let replies: Vec<_> = page
            .messages
            .iter()
            .filter(|m| m.role == multibot_proto::MessageRole::Assistant)
            .collect();
        if let Some(detail) = expected {
            assert_eq!(replies.len(), 1, "{output}: {replies:?}");
            assert_eq!(replies[0].text, format!("Codex error: {detail}"));
        } else {
            assert!(replies.iter().all(|m| !m.text.starts_with("Codex error:")));
            if output.contains("A real reply") {
                assert_eq!(replies.len(), 1);
            }
        }
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn owned_codex_interrupted_exit_does_not_write_an_error() {
    let home = temp_home("codex-interrupted");
    let sink = home.join(".multibot/codex/session.jsonl");
    let mut meta = MetadataStore::default();
    meta.sessions.insert(
        "session".into(),
        SessionMetaEntry {
            agent: Some(AgentKind::Codex),
            source_path: Some(sink.to_string_lossy().into()),
            ..Default::default()
        },
    );
    meta.save(&home).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(PathBuf::from("/bin/false")));
    mgr.submit_prompt(
        "session",
        AgentKind::Codex,
        Some(home.to_str().unwrap()),
        "Hello",
        false,
        None,
    )
    .unwrap();
    mgr.state
        .lock()
        .unwrap()
        .active
        .get_mut("session")
        .unwrap()
        .running_mut()
        .unwrap()
        .interrupted = true;
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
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
    let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
    assert!(
        page.messages
            .iter()
            .all(|m| m.role != multibot_proto::MessageRole::Assistant)
    );
    fs::remove_dir_all(home).unwrap();
}

/// One timer, board pulse and proactive schedule owned by `id`, plus a timer of another chat.
fn seed_automation(home: &Path, id: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let state = home.join(".local/state");
    let files = [
        (
            state.join("agent-loop/mine.json"),
            json!({"name": "mine", "session": id, "every": "5m", "check": "true",
                "armed_at": 1_766_900_000.25, "once": false}),
        ),
        (
            state.join("agent-loop/other.json"),
            json!({"name": "other", "session": "someone-else", "every": "1h"}),
        ),
        (
            state.join(format!("board-pulse/session-{id}.json")),
            json!({"board": "15", "session": id, "open": 4, "updated_at": 1_766_900_000.5,
                "filters": {"view": {"slug": "ops-view"}},
                "loop": {"armed": true, "name": "mine"}}),
        ),
        (
            home.join(format!(".multibot/proactive/{id}.json")),
            json!({"enabled": true, "interval_mins": 60, "goal": "Watch CI",
                "last_run_ms": 42, "next_run_ms": 4_000_000_000_000_i64}),
        ),
    ];
    files
        .into_iter()
        .map(|(path, value)| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let body = value.to_string().into_bytes();
            fs::write(&path, &body).unwrap();
            (path, body)
        })
        .collect()
}

#[tokio::test]
async fn switch_harness_moves_timers_board_pulse_and_schedule_to_the_new_chat() {
    use multibot_proto::{HandoverContext, HarnessChoice};
    use serde_json::Value;
    for target in HarnessChoice::defaults() {
        let home = temp_home("switch-automation");
        let source = home.join("original.jsonl");
        fs::write(&source, "").unwrap();
        let previous = SessionSummary {
            id: "original".into(),
            agent: AgentKind::Claude,
            cwd: Some(home.to_string_lossy().into()),
            source_path: source.to_string_lossy().into(),
            ..Default::default()
        };
        let seeded = seed_automation(&home, "original");
        let schedule = crate::proactive::load(&home, "original").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
        let id = mgr
            .switch_harness(
                &mgr.out_tx,
                previous,
                target.clone(),
                HandoverContext { turns: Vec::new() },
            )
            .await
            .unwrap();
        let ServerEvent::HarnessSwitched { session, .. } = rx.try_recv().unwrap() else {
            panic!("missing switch acknowledgement")
        };
        assert_eq!(session.id, id);
        if target.agent == AgentKind::Claude {
            // The same provider keeps the chat id, so every file stays as it was.
            assert_eq!(id, "original");
            for (path, body) in &seeded {
                assert_eq!(&fs::read(path).unwrap(), body, "{}", path.display());
            }
            fs::remove_dir_all(home).unwrap();
            continue;
        }

        let read = |path: &Path| -> Value {
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
        };
        let moved = |body: &[u8]| -> Value {
            let mut value: Value = serde_json::from_slice(body).unwrap();
            value["session"] = json!(id);
            value
        };
        let [mine, other, pulse, proactive] = seeded.as_slice() else {
            unreachable!()
        };
        assert_eq!(read(&mine.0), moved(&mine.1));
        assert_eq!(fs::read(&other.0).unwrap(), other.1);
        assert!(!pulse.0.exists());
        assert_eq!(
            read(&pulse.0.with_file_name(format!("session-{id}.json"))),
            moved(&pulse.1)
        );
        assert!(!proactive.0.exists());
        assert_eq!(crate::proactive::load(&home, &id), Some(schedule.clone()));
        assert_eq!(session.proactive, Some(schedule));

        let handover = crate::continuity::load(&home, &id).unwrap().unwrap();
        let prompt =
            crate::continuity::prompt_for_session(&home, &id, &handover, "Next step").unwrap();
        assert!(prompt.contains(r#""agent_loops":["mine"]"#), "{prompt}");
        assert!(prompt.contains(r#""board_pulse":{"#), "{prompt}");
        assert!(prompt.contains(r#""view":"ops-view""#), "{prompt}");
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn switch_harness_rolls_back_handover_on_storage_failure() {
    use multibot_proto::{HandoverContext, HarnessChoice};
    for corrupt_metadata in [true, false] {
        let home = temp_home("switch-storage-failure");
        let source = home.join("original.jsonl");
        fs::write(&source, "").unwrap();
        let previous = SessionSummary {
            id: "original".into(),
            agent: AgentKind::Claude,
            cwd: Some(home.to_string_lossy().into()),
            source_path: source.to_string_lossy().into(),
            ..Default::default()
        };
        let corrupt_path = if corrupt_metadata {
            MetadataStore::path(&home)
        } else {
            ArchiveStore::path(&home)
        };
        fs::create_dir_all(corrupt_path.parent().unwrap()).unwrap();
        fs::write(&corrupt_path, b"{invalid").unwrap();
        let seeded = seed_automation(&home, "original");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
        assert!(
            mgr.switch_harness(
                &mgr.out_tx,
                previous,
                HarnessChoice::defaults()
                    .into_iter()
                    .find(|h| h.agent == AgentKind::Codex)
                    .unwrap(),
                HandoverContext { turns: Vec::new() }
            )
            .await
            .is_err()
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(fs::read(corrupt_path).unwrap(), b"{invalid");
        for (path, body) in &seeded {
            assert_eq!(&fs::read(path).unwrap(), body, "{}", path.display());
        }
        for (dir, files) in [
            (".local/state/agent-loop", 2),
            (".local/state/board-pulse", 1),
            (".multibot/proactive", 1),
        ] {
            assert_eq!(fs::read_dir(home.join(dir)).unwrap().count(), files, "{dir}");
        }
        assert_eq!(
            fs::read_dir(home.join(".multibot/handovers"))
                .unwrap()
                .count(),
            0
        );
        if !corrupt_metadata {
            assert!(MetadataStore::load(&home).sessions.is_empty());
        }
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn switch_harness_stops_idle_antigravity_host() {
    use multibot_proto::{HandoverContext, HarnessChoice};
    for agent in [AgentKind::Claude, AgentKind::Codex, AgentKind::Pi] {
        let home = temp_home("switch-idle-agy");
        let (bin, _) = fake_agy(&home);
        let (tx, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(bin));
        mgr.send_prompt(
            "old",
            AgentKind::Antigravity,
            Some(home.to_str().unwrap()),
            "hello",
            None,
            None,
        )
        .await
        .unwrap();
        wait_for_running_flag(&mgr, "old", false).await;
        assert!(!mgr.is_session_busy("old"));
        let pid = mgr.active_session_pids()["old"];
        assert!(
            mgr.state.lock().unwrap().active["old"]
                .running()
                .unwrap()
                .stdin_tx
                .is_some()
        );
        mgr.switch_harness(
            &mgr.out_tx,
            SessionSummary {
                id: "old".into(),
                agent: AgentKind::Antigravity,
                cwd: Some(home.to_string_lossy().into()),
                source_path: hosted_history_path(&home, "old").to_string_lossy().into(),
                ..Default::default()
            },
            HarnessChoice::defaults()
                .into_iter()
                .find(|h| h.agent == agent)
                .unwrap(),
            HandoverContext { turns: vec![] },
        )
        .await
        .unwrap();
        assert!(!mgr.connected_session_ids().contains("old"));
        assert!(!mgr.active_session_pids().contains_key("old"));
        assert!(
            !Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .await
                .unwrap()
                .success()
        );
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn archived_sessions_reject_send_and_steer_for_every_harness() {
    for agent in [
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Claude,
        AgentKind::Codex,
    ] {
        let home = temp_home("archived-prompt");
        let (tx, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.archive_session(
            &mgr.out_tx,
            "archived".into(),
            agent,
            "unused".into(),
            false,
        )
        .await;
        let err = mgr
            .send_prompt(
                "archived",
                agent,
                Some(home.to_str().unwrap()),
                "no",
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Session is archived"));
        let event = mgr
            .steer_session(
                "archived".into(),
                agent,
                Some(home.to_string_lossy().into()),
                "no".into(),
                None,
            )
            .await;
        assert!(
            matches!(event, ServerEvent::PromptStatus { status, detail, .. } if status == "failed" && detail.contains("Session is archived"))
        );
        let state = mgr.state.lock().unwrap();
        assert!(state.active.is_empty());
        assert!(state.queues.is_empty());
        drop(state);
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn blank_chats_start_then_resume_existing_transcripts() {
    use std::os::unix::fs::PermissionsExt;
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let home = temp_home("blank-first-turn");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.spawn_session(
            &mgr.out_tx,
            agent,
            home.to_string_lossy().into(),
            None,
            None,
            None,
        )
        .await;
        let ServerEvent::SessionSpawned { session } = rx.try_recv().unwrap() else {
            panic!("missing session")
        };
        let sink = PathBuf::from(&session.source_path);
        if agent == AgentKind::Codex {
            assert_eq!(
                sink,
                home.join(".multibot/codex")
                    .join(format!("{}.jsonl", session.id))
            );
        }
        for turn in 1..=2 {
            let args_path = home.join(format!("args-{turn}"));
            let script = home.join("agent");
            fs::write(&script, format!(r#"#!/bin/sh
printf '%s\n' "$@" > '{}'
printf '%s\n' '{{"type":"thread.started","thread_id":"native-thread"}}' '{{"type":"item.completed","item":{{"type":"agent_message","id":"reply-{turn}","text":"Visible reply"}}}}'
"#, args_path.display())).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            mgr.set_test_bin_override(Some(script));
            mgr.send_prompt(
                &session.id,
                agent,
                session.cwd.as_deref(),
                &format!("prompt-{turn}"),
                None,
                None,
            )
            .await
            .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(event) = rx.recv().await {
                    assert!(!matches!(&event, ServerEvent::PromptStatus { status, .. } if status == "failed"), "{event:?}");
                    if matches!(event, ServerEvent::HistoryAppend { working: Some(false), .. }) { break; }
                }
            }).await.unwrap();
            let args = fs::read_to_string(args_path).unwrap();
            if agent == AgentKind::Claude {
                assert!(
                    args.contains(if turn == 1 {
                        "--session-id\n"
                    } else {
                        "--resume\n"
                    }),
                    "{args}"
                );
                if turn == 1 {
                    assert!(!args.contains("--resume"));
                    fs::create_dir_all(sink.parent().unwrap()).unwrap();
                    fs::write(&sink, "{\"type\":\"user\"}\n").unwrap();
                }
            } else {
                assert!(args.starts_with("exec\n--json\n"), "{args}");
                assert_eq!(
                    args.contains("resume\nnative-thread\n"),
                    turn == 2,
                    "{args}"
                );
                assert_eq!(
                    MetadataStore::load(&home)
                        .get(&session.id)
                        .unwrap()
                        .native_session_id
                        .as_deref(),
                    Some("native-thread")
                );
                let page = read_history_page(agent, &sink, None, None, None, None).unwrap();
                assert!(
                    page.messages
                        .iter()
                        .any(|m| m.text == format!("prompt-{turn}"))
                );
                assert!(page.messages.iter().any(|m| m.text == "Visible reply"));
                assert_eq!(
                    fs::read_to_string(&sink)
                        .unwrap()
                        .matches("session_meta")
                        .count(),
                    1
                );
                assert!(!home.join(".codex").exists());
                use crate::providers::{AgentProvider, codex::CodexProvider};
                assert!(
                    CodexProvider
                        .discover_paths(&home, 50, &|_, _| true)
                        .iter()
                        .any(|(p, _)| p == &sink)
                );
            }
        }
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn all_harness_failures_preserve_real_bounded_errors() {
    use std::os::unix::fs::PermissionsExt;
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
    ] {
        for stdout_error in [false, true] {
            let home = temp_home("harness-failure");
            let (tx, mut rx) = mpsc::unbounded_channel();
            let mgr = ProcessManager::new(home.clone(), tx);
            let script = home.join("agent");
            let error = if stdout_error {
                "printf '%s\\n' '{\"type\":\"result\",\"is_error\":true,\"result\":\"Credit balance is too low\"}'"
            } else {
                "head -c 100000 /dev/zero | tr '\\000' X >&2; printf '\\nCLI ERROR Authentication failed\\n' >&2"
            };
            fs::write(&script, format!("#!/bin/sh\n{error}\nexit 1\n")).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            mgr.set_test_bin_override(Some(script));
            mgr.spawn_session(
                &mgr.out_tx,
                agent,
                home.to_string_lossy().into(),
                None,
                Some("hello".into()),
                None,
            )
            .await;
            let detail = tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(event) = rx.recv().await {
                    if let ServerEvent::PromptStatus { status, detail, .. } = event
                        && status == "failed"
                    {
                        return detail;
                    }
                }
                panic!("no failure event")
            })
            .await
            .unwrap();
            assert!(
                detail.contains(if stdout_error {
                    "Credit balance is too low"
                } else {
                    "CLI ERROR Authentication failed"
                }),
                "{agent:?}: {detail}"
            );
            assert!(detail.len() <= 16 * 1024);
            fs::remove_dir_all(home).unwrap();
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn native_codex_only_resumes_when_a_transcript_or_native_id_exists() {
    use std::os::unix::fs::PermissionsExt;
    for (transcript, native_id, resume) in [
        (None, None, false),
        (Some(""), None, false),
        (Some("existing transcript\n"), None, true),
        (None, Some("native-id"), true),
    ] {
        let home = temp_home("native-codex-first-turn");
        let sink = home.join(".codex/sessions/existing.jsonl");
        if let Some(text) = transcript {
            fs::create_dir_all(sink.parent().unwrap()).unwrap();
            fs::write(&sink, text).unwrap();
        }
        MetadataStore::update(&home, |meta| {
            meta.sessions.insert(
                "existing".into(),
                SessionMetaEntry {
                    agent: Some(AgentKind::Codex),
                    source_path: Some(sink.to_string_lossy().into()),
                    native_session_id: native_id.map(str::to_string),
                    ..Default::default()
                },
            );
        })
        .unwrap();
        let script = home.join("agent");
        let args = home.join("args");
        fs::write(
            &script,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", args.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(script));
        mgr.send_prompt(
            "existing",
            AgentKind::Codex,
            Some(home.to_str().unwrap()),
            "hello",
            None,
            None,
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = rx.recv().await {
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
        let args = fs::read_to_string(args).unwrap();
        assert_eq!(args.contains("resume\n"), resume, "{args}");
        if let Some(id) = native_id {
            assert!(args.contains(id));
        }
        assert_eq!(fs::read_to_string(&sink).ok().as_deref(), transcript);
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn codex_spawn_failure_rolls_back_managed_history_and_metadata() {
    let home = temp_home("codex-rollback");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(home.join("missing-binary")));
    mgr.spawn_session(
        &mgr.out_tx,
        AgentKind::Codex,
        home.to_string_lossy().into(),
        None,
        Some("hello".into()),
        None,
    )
    .await;
    assert!(
        matches!(rx.recv().await, Some(ServerEvent::Error { code, .. }) if code == "spawn_failed")
    );
    assert!(MetadataStore::load(&home).sessions.is_empty());
    assert_eq!(
        fs::read_dir(home.join(".multibot/codex")).unwrap().count(),
        0
    );
    assert!(!home.join(".codex").exists());
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn switch_claude_harness_normalizes_legacy_display_models_before_storing() {
    use multibot_proto::{HandoverContext, HarnessChoice};
    for (raw, expected) in [
        ("Opus 5.5", Some("opus")),
        ("System default", None),
        ("  ", None),
        ("claude-opus-4-6", Some("claude-opus-4-6")),
    ] {
        let home = temp_home("restart-legacy-model");
        let source = home.join("original.jsonl");
        fs::write(&source, "").unwrap();
        let previous = SessionSummary {
            id: "restart-old".into(),
            agent: AgentKind::Claude,
            cwd: Some(home.to_string_lossy().into()),
            source_path: source.to_string_lossy().into(),
            ..Default::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
        mgr.switch_harness(
            &mgr.out_tx,
            previous,
            HarnessChoice {
                agent: AgentKind::Claude,
                model: Some(raw.into()),
                label: AgentKind::Claude.label().into(),
            },
            HandoverContext { turns: Vec::new() },
        )
        .await
        .unwrap();
        let ServerEvent::HarnessSwitched { session, .. } = rx.try_recv().unwrap() else {
            panic!("missing switch acknowledgement")
        };
        assert_eq!(session.model.as_deref(), expected, "model {raw:?}");
        let handover = crate::continuity::load(&home, &session.id)
            .unwrap()
            .unwrap();
        assert_eq!(handover.target.model.as_deref(), expected, "model {raw:?}");
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn switch_harness_to_the_same_agent_restarts_in_place_with_a_fresh_thread() {
    use multibot_proto::{HandoverContext, HandoverTurn, HarnessChoice, MessageRole};
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("restart-same-harness");
    let source = home.join("original.jsonl");
    fs::write(&source, "").unwrap();
    let previous = SessionSummary {
        id: "restart-old".into(),
        agent: AgentKind::Claude,
        title: "Release planning".into(),
        cwd: Some(home.to_string_lossy().into()),
        source_path: source.to_string_lossy().into(),
        model: Some("sonnet".into()),
        context_limit: Some(200_000),
        workspace: Some("Build".into()),
        ..Default::default()
    };
    let context = HandoverContext {
        turns: vec![HandoverTurn {
            role: MessageRole::User,
            text: "Keep the GPU rule".into(),
        }],
    };
    let target = HarnessChoice {
        agent: AgentKind::Claude,
        model: Some("sonnet".into()),
        label: AgentKind::Claude.label().into(),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
    mgr.switch_harness(
        &mgr.out_tx,
        previous.clone(),
        target.clone(),
        context.clone(),
    )
    .await
    .unwrap();
    let ServerEvent::HarnessSwitched {
        previous: old,
        session,
    } = rx.try_recv().unwrap()
    else {
        panic!("missing switch acknowledgement")
    };
    assert!(rx.try_recv().is_err(), "in-place restart must not emit SessionArchived");
    assert_eq!(old, previous);
    assert_eq!(session.id, previous.id);
    assert_eq!(session.agent, AgentKind::Claude);
    assert_eq!(session.model, target.model);
    assert_eq!(session.title, previous.title);
    assert_eq!(session.workspace, previous.workspace);
    assert_eq!(session.context_tokens, Some(0));
    assert_eq!(session.context_limit, Some(200_000));
    assert!(!session.archived);
    assert_ne!(session.source_path, previous.source_path);
    assert!(!ArchiveStore::load(&home).is_archived(&previous.id));
    let metadata = MetadataStore::load(&home);
    let entry = metadata.get(&session.id).unwrap();
    assert_ne!(entry.archived, Some(true));
    assert_eq!(entry.source_path.as_deref(), Some(session.source_path.as_str()));
    assert_eq!(entry.workspace.as_deref(), Some("Build"));
    let native = entry
        .native_session_id
        .clone()
        .expect("restart must mint a fresh Claude native id");
    assert_ne!(native, session.id);
    assert_ne!(native, previous.id);
    // The fresh thread is not on disk yet, so there is nothing for the CLI to resume.
    assert_eq!(session.native_session_id, None);
    assert!(session.source_path.ends_with(&format!("{native}.jsonl")));
    assert_eq!(
        mgr.resolve_session_source_path(&session.id, AgentKind::Claude, session.cwd.as_deref()),
        PathBuf::from(&session.source_path)
    );
    assert!(!mgr.active_session_pids().contains_key(&previous.id));

    // The first turn on the fresh thread must start it new and carry the handover once.
    let captured = home.join("restart-arguments");
    let script = home.join("fake-claude");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
{{ printf '%s\n' "$MULTIBOT_SESSION_ID"; printf '%s\n' "$@"; IFS= read -r input; printf '%s\n' "$input"; }} > '{}.tmp'
mv '{}.tmp' '{}'
"#,
            captured.display(),
            captured.display(),
            captured.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    mgr.set_test_bin_override(Some(script));
    mgr.submit_prompt(
        &session.id,
        session.agent,
        session.cwd.as_deref(),
        "Continue now",
        false,
        None,
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !captured.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let args = fs::read_to_string(&captured).unwrap();
    assert_eq!(args.lines().next(), Some(session.id.as_str()), "{args}");
    assert!(args.contains("--session-id"), "{args}");
    assert!(args.contains(native.as_str()), "{args}");
    assert!(!args.contains("--resume"), "{args}");
    assert!(args.contains("Continue now"), "{args}");
    assert!(args.contains("Keep the GPU rule"), "{args}");
    assert!(
        crate::continuity::load(&home, &session.id)
            .unwrap()
            .unwrap()
            .started
    );
    remove_home_when_idle(mgr, home).await;
}

#[cfg(unix)]
#[tokio::test]
async fn chained_in_place_resets_preserve_full_scrollback_without_ghost_chats() {
    use multibot_proto::{HandoverContext, HarnessChoice};
    let home = temp_home("restart-chained");
    let source = home.join("original.jsonl");
    fs::write(
        &source,
        "{\"type\":\"user\",\"uuid\":\"u0\",\"message\":{\"content\":\"Turn 0\"}}\n",
    )
    .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
    let mut previous = SessionSummary {
        id: "chain".into(),
        agent: AgentKind::Claude,
        title: "Chain".into(),
        cwd: Some(home.to_string_lossy().into()),
        source_path: source.to_string_lossy().into(),
        ..Default::default()
    };
    let target = HarnessChoice {
        agent: AgentKind::Claude,
        model: None,
        label: AgentKind::Claude.label().into(),
    };
    let mut session = previous.clone();
    for turn in 1..=3 {
        mgr.switch_harness(
            &mgr.out_tx,
            previous.clone(),
            target.clone(),
            HandoverContext { turns: Vec::new() },
        )
        .await
        .unwrap();
        let ServerEvent::HarnessSwitched { session: next, .. } = rx.try_recv().unwrap() else {
            panic!("missing switch acknowledgement");
        };
        let row = serde_json::json!({
            "type": "assistant",
            "uuid": format!("a{turn}"),
            "message": {"content": format!("Turn {turn}")},
        });
        fs::write(&next.source_path, format!("{row}\n")).unwrap();
        session = next;
        previous = session.clone();
    }
    let handover = crate::continuity::load(&home, &session.id).unwrap().unwrap();
    assert_eq!(session.id, "chain");
    assert_eq!(handover.previous_segments.len(), 3);
    let mut page = crate::continuity::read_page(
        &home,
        &session.id,
        session.agent,
        Path::new(&session.source_path),
        None,
        Some(256),
        None,
        None,
    )
    .unwrap();
    let total_size = page.file_size;
    let mut messages = page.messages.clone();
    let mut last_offset = page.oldest_offset;
    while page.has_more {
        let before = page.oldest_offset;
        assert!(before <= last_offset);
        page = crate::continuity::read_page(
            &home,
            &session.id,
            session.agent,
            Path::new(&session.source_path),
            Some(before),
            Some(256),
            None,
            None,
        )
        .unwrap();
        assert_eq!(page.latest_offset, before);
        assert_eq!(page.file_size, total_size);
        assert!(page.oldest_offset < before);
        let mut earlier = page.messages.clone();
        earlier.append(&mut messages);
        messages = earlier;
        last_offset = before;
    }
    let texts: Vec<&str> = messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["Turn 0", "Turn 1", "Turn 2", "Turn 3"]);
    let discovered = crate::providers::discover_all_sessions_owned(&home, 50, false);
    assert_eq!(
        discovered.iter().filter(|s| s.id == "chain").count(),
        1,
        "old epoch files must not become ghost chats: {discovered:?}"
    );
    assert_eq!(discovered.len(), 1, "unexpected ghost chats: {discovered:?}");
    assert_eq!(discovered[0].source_path, session.source_path);
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn claude_in_place_restart_rotates_native_id_twice_and_keeps_permanent_env() {
    use multibot_proto::{HandoverContext, HarnessChoice};
    let home = temp_home("restart-claude-native");
    let source = home.join("original.jsonl");
    fs::write(&source, "").unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
    let previous = SessionSummary {
        id: "permanent-id".into(),
        agent: AgentKind::Claude,
        title: "Claude restart".into(),
        cwd: Some(home.to_string_lossy().into()),
        source_path: source.to_string_lossy().into(),
        ..Default::default()
    };
    let target = HarnessChoice {
        agent: AgentKind::Claude,
        model: Some("sonnet".into()),
        label: AgentKind::Claude.label().into(),
    };
    mgr.switch_harness(
        &mgr.out_tx,
        previous.clone(),
        target.clone(),
        HandoverContext { turns: Vec::new() },
    )
    .await
    .unwrap();
    let first = MetadataStore::load(&home)
        .get("permanent-id")
        .unwrap()
        .native_session_id
        .clone()
        .unwrap();
    let first_source = MetadataStore::load(&home)
        .get("permanent-id")
        .unwrap()
        .source_path
        .clone()
        .unwrap();
    mgr.switch_harness(
        &mgr.out_tx,
        SessionSummary {
            id: "permanent-id".into(),
            agent: AgentKind::Claude,
            title: previous.title.clone(),
            cwd: previous.cwd.clone(),
            source_path: first_source.clone(),
            ..Default::default()
        },
        target,
        HandoverContext { turns: Vec::new() },
    )
    .await
    .unwrap();
    let metadata = MetadataStore::load(&home);
    let entry = metadata.get("permanent-id").unwrap();
    let second = entry.native_session_id.clone().unwrap();
    assert_ne!(first, second);
    assert_ne!(second, "permanent-id");
    assert_ne!(entry.source_path.as_deref(), Some(first_source.as_str()));
    assert_eq!(
        mgr.resolve_session_source_path(
            "permanent-id",
            AgentKind::Claude,
            previous.cwd.as_deref()
        )
        .to_string_lossy(),
        entry.source_path.as_deref().unwrap()
    );
    assert_eq!(
        crate::continuity::load(&home, "permanent-id")
            .unwrap()
            .unwrap()
            .previous_segments
            .len(),
        2
    );
    fs::remove_dir_all(home).unwrap();
}
