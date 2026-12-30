use super::*;

#[tokio::test]
async fn archive_clears_waiting_and_dispatching_prompts_from_memory_and_disk() {
    for kill_process in [false, true] {
        let home = temp_home("archive-queue");
        let transcript = home.join("original.jsonl");
        fs::write(&transcript, "original transcript\n").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        let prompt = QueuedPrompt {
            forcing: false,
            acp_retried: false,
            message_id: "waiting".into(),
            agent: AgentKind::Claude,
            cwd: None,
            text: "must not run after archive".into(),
            options: None,
            room: None,
        };
        {
            let mut state = mgr.state.lock().unwrap();
            state
                .queues
                .insert("old".into(), VecDeque::from([prompt.clone()]));
            state.dispatching.insert(
                "old".into(),
                QueuedPrompt {
                    forcing: false,
                    acp_retried: false,
                    message_id: "dispatching".into(),
                    ..prompt.clone()
                },
            );
            mgr.persist_queue(&state, "old");
        }
        let queue_file = home.join(".multibot/queues/old.json");
        assert!(queue_file.is_file());
        mgr.archive_session(
            &mgr.out_tx,
            "old".into(),
            AgentKind::Claude,
            transcript.to_string_lossy().into(),
            kill_process,
        )
        .await;
        assert!(!queue_file.exists());
        assert!(!mgr.state.lock().unwrap().queues.contains_key("old"));
        assert!(!mgr.state.lock().unwrap().dispatching.contains_key("old"));
        assert_eq!(
            MetadataStore::load(&home).get("old").unwrap().archived,
            Some(true)
        );
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(events.iter().any(|e| matches!(e, ServerEvent::SessionArchived { session_id, archived: true } if session_id == "old")));
        for id in ["waiting", "dispatching"] {
            assert!(events.iter().any(|e| matches!(e, ServerEvent::PromptStatus { message_id, status, .. } if message_id == id && status == "cancelled")));
        }
        assert_eq!(
            fs::read_to_string(&transcript).unwrap(),
            "original transcript\n"
        );
        drop(mgr);
        // Even an archive interrupted before deleting its queue must never resume it.
        queue_store::save(&home, "old", &VecDeque::from([prompt])).unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let restarted = ProcessManager::new(home.clone(), tx);
        assert!(!restarted.state.lock().unwrap().queues.contains_key("old"));
        assert!(!queue_file.exists());
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn handover_archives_source_and_clears_stale_queue_only_after_target_is_created() {
    use multibot_proto::{HandoverContext, HarnessChoice};
    for failure in [Some("missing-cli"), Some("metadata"), Some("archive"), None] {
        let succeed = failure.is_none();
        let home = temp_home("handover-archive-queue");
        let source = home.join("original.jsonl");
        fs::write(&source, "").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(if failure == Some("missing-cli") {
            home.join("missing-cli")
        } else {
            std::env::current_exe().unwrap()
        }));
        if let Some(store) = failure.filter(|kind| *kind != "missing-cli") {
            fs::create_dir_all(home.join(".multibot")).unwrap();
            fs::write(home.join(format!(".multibot/{store}.json")), b"{invalid").unwrap();
        }
        // A stale disk copy is not an active queue, so it must not block the switch.
        queue_store::save(
            &home,
            "old",
            &VecDeque::from([QueuedPrompt {
                forcing: false,
                acp_retried: false,
                message_id: "stale".into(),
                agent: AgentKind::Claude,
                cwd: None,
                text: "do not revive the source".into(),
                options: None,
                room: None,
            }]),
        )
        .unwrap();
        let queue_file = home.join(".multibot/queues/old.json");
        let original_queue = fs::read(&queue_file).unwrap();
        #[cfg(target_os = "linux")]
        let mut source_process = {
            let mut cmd = Command::new("sleep");
            cmd.arg("30").kill_on_drop(true);
            std::os::unix::process::CommandExt::arg0(cmd.as_std_mut(), "claude");
            let child = cmd.spawn().unwrap();
            let pid = child.id().unwrap();
            let cmdline_path = format!("/proc/{pid}/cmdline");
            for _ in 0..200 {
                if fs::read(&cmdline_path)
                    .ok()
                    .is_some_and(|raw| raw.windows(b"claude".len()).any(|w| w == b"claude"))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let sessions = home.join(".claude/sessions");
            fs::create_dir_all(&sessions).unwrap();
            fs::write(
                sessions.join(format!("{pid}.json")),
                serde_json::json!({"sessionId": "old", "pid": pid}).to_string(),
            )
            .unwrap();
            child
        };
        let result = mgr
            .switch_harness(
                &mgr.out_tx,
                SessionSummary {
                    id: "old".into(),
                    agent: AgentKind::Claude,
                    title: "Triage LC".into(),
                    cwd: Some(home.to_string_lossy().into()),
                    source_path: source.to_string_lossy().into(),
                    ..Default::default()
                },
                HarnessChoice::defaults()
                    .into_iter()
                    .find(|h| h.agent == AgentKind::Codex)
                    .unwrap(),
                HandoverContext { turns: vec![] },
            )
            .await;
        assert_eq!(result.is_ok(), succeed);
        assert_eq!(ArchiveStore::load(&home).is_archived("old"), succeed);
        if succeed {
            assert!(!queue_file.exists());
            assert_eq!(
                MetadataStore::load(&home).get("old").unwrap().archived,
                Some(true)
            );
            let ServerEvent::HarnessSwitched { session, .. } = rx.try_recv().unwrap() else {
                panic!("missing target session");
            };
            assert_ne!(session.id, "old");
            assert!(MetadataStore::load(&home).get(&session.id).is_some());
            assert!(
                matches!(rx.try_recv().unwrap(), ServerEvent::SessionArchived { session_id, archived: true } if session_id == "old")
            );
        } else {
            assert_eq!(fs::read(&queue_file).unwrap(), original_queue);
            assert!(MetadataStore::load(&home).get("old").is_none());
            assert!(rx.try_recv().is_err());
        }
        #[cfg(target_os = "linux")]
        {
            if succeed {
                let status = tokio::time::timeout(Duration::from_secs(10), source_process.wait())
                    .await
                    .expect("handover must stop the source process")
                    .unwrap();
                assert!(!status.success());
            } else {
                assert!(
                    source_process.try_wait().unwrap().is_none(),
                    "failed handover stopped the source"
                );
                source_process.start_kill().unwrap();
                source_process.wait().await.unwrap();
            }
        }
        fs::remove_dir_all(home).unwrap();
    }
}
