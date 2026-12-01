use super::*;

#[test]
fn resumed_agy_session_updates_the_existing_native_or_source_owner() {
    for by_native_id in [true, false] {
        let home = temp_home("agy-resume-owner");
        let source = home.join("transcript.jsonl");
        fs::write(&source, "").unwrap();
        let mut meta = MetadataStore::default();
        meta.sessions.insert(
            "hosted".into(),
            SessionMetaEntry {
                title: Some("Postbox Rust 2".into()),
                agent: Some(AgentKind::Antigravity),
                source_path: Some(source.to_string_lossy().into()),
                native_session_id: by_native_id.then(|| "native".into()),
                workspace: Some("Postbox".into()),
                ..Default::default()
            },
        );
        meta.save(&home).unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let manager = ProcessManager::new(home.clone(), tx);
        let resumed_source = if by_native_id {
            home.join("new-transcript.jsonl")
        } else {
            home.join("./transcript.jsonl")
        };
        manager.record_resumed_agy_session("native", Some("/repo"), &resumed_source);
        manager.record_resumed_agy_session("native", Some("/other"), &resumed_source);
        let meta = MetadataStore::load(&home);
        assert_eq!(meta.sessions.len(), 1);
        let entry = meta.get("hosted").unwrap();
        assert_eq!(entry.title.as_deref(), Some("Postbox Rust 2"));
        assert_eq!(entry.workspace.as_deref(), Some("Postbox"));
        assert_eq!(entry.cwd.as_deref(), Some("/repo"));
        assert_eq!(entry.source_path.as_deref(), resumed_source.to_str());
        assert_eq!(entry.native_session_id.as_deref(), Some("native"));
        assert!(entry.updated_at_ms > 0);
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn new_agy_session_first_prompt_uses_hosted_path_and_records_conversation() {
    for initial in [false, true] {
        let home = temp_home("agy-first-prompt");
        let (bin, log) = fake_agy(&home);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(bin));
        mgr.spawn_session(
            &mgr.out_tx,
            AgentKind::Antigravity,
            home.to_string_lossy().into(),
            Some("New AGY".into()),
            initial.then(|| "first message".into()),
            None,
        )
        .await;
        let ServerEvent::SessionSpawned { session } = rx.recv().await.unwrap() else {
            panic!("new AGY session must spawn")
        };
        let path = Path::new(&session.source_path);
        assert_eq!(path, hosted_history_path(&home, &session.id));
        if !initial {
            assert!(
                read_history_page(AgentKind::Antigravity, path, None, None, None, None)
                    .unwrap()
                    .messages
                    .is_empty()
            );
            mgr.send_prompt(
                &session.id,
                AgentKind::Antigravity,
                session.cwd.as_deref(),
                "first message",
                None,
                None,
            )
            .await
            .unwrap();
        }
        let argv = wait_for_log_line(&log, "ARGV ").await;
        assert!(
            !argv.contains("--conversation"),
            "first prompt must create a conversation"
        );
        assert!(
            wait_for_log_line(&log, "STDIN ")
                .await
                .contains("first message")
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let page = read_history_page(AgentKind::Antigravity, path, None, None, None, None)
                    .unwrap();
                if page.messages.iter().any(|m| m.text == "reply") {
                    assert_eq!(
                        page.messages
                            .iter()
                            .filter(|m| m.text == "first message")
                            .count(),
                        1
                    );
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            MetadataStore::load(&home)
                .get(&session.id)
                .unwrap()
                .native_session_id
                .as_deref(),
            Some("fake-conv")
        );
        mgr.archive_session(
            &mgr.out_tx,
            session.id,
            AgentKind::Antigravity,
            session.source_path,
            true,
        )
        .await;
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn hosted_agy_reports_turn_complete_while_the_process_stays_connected() {
    let home = temp_home("agy-turn-activity");
    let (bin, _) = fake_agy(&home);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    mgr.send_prompt(
        "turn-session",
        AgentKind::Antigravity,
        None,
        "prompt",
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
    // The spinner stops when the reply lands; the turn is only done once `agy` emits `result`.
    wait_for_running_flag(&mgr, "turn-session", false).await;
    assert!(mgr.connected_session_ids().contains("turn-session"));
    assert!(!mgr.is_session_busy("turn-session"));
    mgr.archive_session(
        &mgr.out_tx,
        "turn-session".into(),
        AgentKind::Antigravity,
        hosted_history_path(&home, "turn-session")
            .to_string_lossy()
            .into(),
        true,
    )
    .await;
    fs::remove_dir_all(home).unwrap();
}

/// A follow-up typed while the turn is still running must reach the live `agy` stdin.
/// Queueing it behind the turn is what makes an Antigravity chat look stuck.
#[cfg(unix)]
#[tokio::test]
async fn resumed_brain_conversation_passes_conversation_flag_and_writes_watched_transcript() {
    let home = temp_home("agy-resume");
    let (bin, log) = fake_agy(&home);
    let conversation = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let transcript = home
        .join(".gemini/antigravity-cli/brain")
        .join(conversation)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, "").unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));

    mgr.send_prompt(
        conversation,
        AgentKind::Antigravity,
        None,
        "resume me",
        None,
        None,
    )
    .await
    .unwrap();

    let argv = wait_for_log_line(&log, "ARGV ").await;
    assert!(
        argv.contains(&format!("--conversation {conversation}")),
        "agy was not resumed on the existing conversation: {argv}"
    );

    let reply = wait_for_log_line(&log, "STDIN ").await;
    assert!(reply.contains("resume me"));

    // The daemon must not create a second, unwatched hosted history for this chat.
    let hosted = hosted_history_path(&home, conversation);
    assert!(
        !hosted.exists(),
        "resumed native conversation also wrote {}",
        hosted.display()
    );
    assert!(transcript.is_file());

    // The resumed chat stays in the sidebar after its process exits.
    let recorded = MetadataStore::load(&home);
    assert_eq!(
        recorded
            .get(conversation)
            .and_then(|e| e.native_session_id.as_deref()),
        Some(conversation)
    );
    let connected = mgr.connected_session_ids();
    let archive = ArchiveStore::load(&home);
    let live = crate::providers::LiveActivity::load(&home);
    let server_workspaces = crate::server_workspaces::ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &connected,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &connected,
        metadata: &recorded,
        archive: &archive,
        live: &live,
        server_workspaces: &server_workspaces,
        include_archived: false,
    };
    let listed = crate::providers::discover_all_sessions_with_ctx(&home, 50, &ctx);
    assert_eq!(
        listed.iter().filter(|s| s.id == conversation).count(),
        1,
        "resumed conversation must list exactly once: {listed:?}"
    );

    let _ = fs::remove_dir_all(&home);
}

/// A finished reply must clear `working` before `event == "result"`, which can wait on
/// background tasks for minutes.
#[cfg(unix)]
#[tokio::test]
async fn persistent_agy_restarts_on_each_option_change_and_resumes_conversation() {
    let home = temp_home("agy-option-switch");
    let (bin, log) = fake_agy(&home);
    let conversation = "12345678-abcd-4321-abcd-123456789abc";
    let script = fs::read_to_string(&bin)
        .unwrap()
        .replace("fake-conv", conversation);
    fs::write(&bin, script).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    let sid = "agy-switch";
    let mut options = SessionOptions::default();
    let mut previous_pid = None;
    for step in 0..5 {
        match step {
            1 => options.model = Some("gemini-4-neon".into()),
            2 => options.effort = Some(EffortLevel::Max),
            3 => options.permission = Some(PermissionLevel::Ask),
            4 => options = SessionOptions::default(),
            _ => {}
        }
        mgr.send_prompt(
            sid,
            AgentKind::Antigravity,
            None,
            "switch",
            Some(options.clone()),
            None,
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(
                    rx.recv().await,
                    Some(ServerEvent::HistoryAppend {
                        working: Some(false),
                        ..
                    })
                ) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        let pid = mgr
            .state
            .lock()
            .unwrap()
            .active
            .get(sid)
            .unwrap()
            .running()
            .unwrap()
            .pid;
        assert_ne!(Some(pid), previous_pid);
        if let Some(old_pid) = previous_pid {
            tokio::time::timeout(Duration::from_secs(5), async {
                while Path::new(&format!("/proc/{old_pid}")).exists() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
        previous_pid = Some(pid);
        let body = fs::read_to_string(&log).unwrap();
        let spawns: Vec<_> = body.lines().filter(|l| l.starts_with("ARGV ")).collect();
        assert_eq!(spawns.len(), step + 1);
        let args = spawns.last().unwrap();
        if step > 0 {
            assert!(
                args.contains(&format!("--conversation {conversation}")),
                "{args}"
            );
        }
        if let Some(model) = resolve_antigravity_model(options.model.as_deref(), options.effort) {
            assert!(args.contains(&format!("--model {model}")), "{args}");
        } else {
            assert!(!args.contains("--model"));
        }
        assert_eq!(args.contains("--mode accept-edits"), step == 3);
        // Identical settings must keep using this same process.
        mgr.send_prompt(
            sid,
            AgentKind::Antigravity,
            None,
            "reuse",
            Some(options.clone()),
            None,
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(
                    rx.recv().await,
                    Some(ServerEvent::HistoryAppend {
                        working: Some(false),
                        ..
                    })
                ) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            mgr.state
                .lock()
                .unwrap()
                .active
                .get(sid)
                .unwrap()
                .running()
                .unwrap()
                .pid,
            pid
        );
    }
    mgr.archive_session(
        &mgr.out_tx,
        sid.into(),
        AgentKind::Antigravity,
        hosted_history_path(&home, sid).to_string_lossy().into(),
        true,
    )
    .await;
    fs::remove_dir_all(home).unwrap();
}
