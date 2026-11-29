use super::*;

#[cfg(unix)]
#[tokio::test]
async fn drain_next_queued_continues_past_failed_prompt() {
    let home = temp_home("drain-continue");
    let valid_cwd = home.join("valid-cwd");
    fs::create_dir_all(&valid_cwd).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    // Use `/bin/true` (always present on Linux) so valid cwd succeeds while bad cwd fails spawn
    mgr.set_test_bin_override(Some(PathBuf::from("/bin/true")));

    // Seed two queued prompts: #1 has nonexistent cwd (dispatch fails), #2 has valid cwd (dispatch succeeds)
    {
        let mut guard = mgr.state.lock().unwrap();
        let q = guard.queues.entry("sess-drain".to_string()).or_default();
        q.push_back(QueuedPrompt {
            message_id: "q-bad".into(),
            agent: AgentKind::Claude,
            cwd: Some(home.join("does-not-exist").to_string_lossy().into()),
            text: "will fail".into(),
            options: None,
        });
        q.push_back(QueuedPrompt {
            message_id: "q-good".into(),
            agent: AgentKind::Claude,
            cwd: Some(valid_cwd.to_string_lossy().into()),
            text: "will succeed".into(),
            options: None,
        });
    }

    mgr.drain_next_queued("sess-drain");

    let ev1 = rx.recv().await.expect("first PromptStatus");
    match ev1 {
        ServerEvent::PromptStatus {
            message_id, status, ..
        } => {
            assert_eq!(message_id, "q-bad");
            assert_eq!(status, "failed");
        }
        other => panic!("expected failed status for q-bad, got {other:?}"),
    }

    assert!(matches!(rx.recv().await, Some(ServerEvent::HistoryAppend {
            working: Some(true), messages, ..
        }) if messages.is_empty()));
    let ev2 = rx.recv().await.expect("second PromptStatus");
    match ev2 {
        ServerEvent::PromptStatus {
            message_id, status, ..
        } => {
            assert_eq!(message_id, "q-good");
            assert_eq!(status, "sent");
        }
        other => panic!("expected sent status for q-good, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn agy_stale_stdin_fallback_does_not_duplicate_user_history_row() {
    let home = temp_home("agy-dedup");
    let sid = "agy-stale-1";
    let hp = hosted_history_path(&home, sid);
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(PathBuf::from("/bin/true")));

    let options = SessionOptions {
        model: Some("retained-model".into()),
        ..Default::default()
    };
    // Insert stale ActiveProcess whose stdin_rx is already dropped
    let (stale_tx, stale_rx) = mpsc::unbounded_channel::<String>();
    drop(stale_rx);
    {
        let mut guard = mgr.state.lock().unwrap();
        guard.active.insert(
            sid.to_string(),
            ActiveSlot::Running(ActiveProcess {
                options: options.clone(),
                pid: 999_999,
                cwd: None,
                source_path: hp.clone(),
                stdin_tx: Some(stale_tx),
                busy: false,
                interrupted: false,
            }),
        );
    }

    mgr.send_prompt(sid, AgentKind::Antigravity, None, "single message", None)
        .await
        .unwrap();

    assert_eq!(
        mgr.state.lock().unwrap().active[sid]
            .running()
            .unwrap()
            .options,
        options
    );
    let page = read_history_page(AgentKind::Antigravity, &hp, None, None, None, None).unwrap();
    assert_eq!(
        page.messages.len(),
        1,
        "stale stdin_tx fallback must write user row exactly once, got {:?}",
        page.messages
    );
    assert_eq!(page.messages[0].text, "single message");

    let _ = fs::remove_dir_all(&home);
}

/// Writes a stand-in `agy` that behaves like the real CLI in stream-json mode: it answers
/// every stdin frame with a turn and records each frame plus its own argv.
///
/// The real CLI keeps reading stdin after a turn ends and while background tools run, which
/// is exactly the state where a chat looks like it "cannot take new messages".
#[cfg(unix)]
#[tokio::test]
async fn steer_session_writes_to_live_agy_stdin_while_busy() {
    let home = temp_home("agy-steer-live");
    let (bin, log) = fake_agy(&home);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));

    mgr.send_prompt("agy-1", AgentKind::Antigravity, None, "first message", None)
        .await
        .unwrap();
    assert!(mgr.is_session_busy("agy-1"));
    wait_for_log_line(&log, "STDIN ").await;

    mgr.steer_session(
        "agy-1".into(),
        AgentKind::Antigravity,
        None,
        "follow-up while working".into(),
        None,
    )
    .await;

    loop {
        match rx.recv().await.unwrap() {
            ServerEvent::PromptStatus { status, detail, .. } => {
                assert_eq!(status, "sent", "follow-up must not be queued: {detail}");
                break;
            }
            ServerEvent::HistoryAppend {
                messages,
                working: Some(_),
                ..
            } if messages.is_empty() => {}
            other => panic!("expected PromptStatus(sent), got {other:?}"),
        }
    }

    let frame = wait_for_log_line(&log, "follow-up while working").await;
    let payload = frame
        .split_once("STDIN ")
        .map(|(_, rest)| rest)
        .expect("log line carries the stdin frame");
    let parsed: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(parsed["event"], "user");
    assert_eq!(parsed["message"]["role"], "user");
    assert_eq!(parsed["message"]["content"], "follow-up while working");
    assert!(
        !mgr.state.lock().unwrap().queues.contains_key("agy-1"),
        "the follow-up was trapped in the queue"
    );

    let _ = fs::remove_dir_all(&home);
}

/// Resuming a chat the daemon never spawned still hands its uuid to `agy`, and its replies
/// land in the transcript the desktop is watching instead of a parallel hosted file.
#[tokio::test]
async fn send_prompt_queues_behind_busy_chat_and_enforces_queue_limit() {
    let home = temp_home("cross-session-busy");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.state.lock().unwrap().active.insert(
        "busy".into(),
        ActiveSlot::Running(ActiveProcess {
            options: SessionOptions::default(),
            pid: 12345,
            cwd: None,
            source_path: home.join("chat.jsonl"),
            stdin_tx: None,
            busy: true,
            interrupted: false,
        }),
    );
    for _ in 0..MAX_QUEUED_PROMPTS_PER_SESSION {
        assert_eq!(
            mgr.send_prompt(
                "busy",
                AgentKind::Claude,
                None,
                "Cross-session message",
                None
            )
            .await
            .unwrap()
            .0,
            "queued behind active turn"
        );
    }
    assert!(
        mgr.send_prompt("busy", AgentKind::Claude, None, "Overflow", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("queue full")
    );
    assert_eq!(
        mgr.state.lock().unwrap().active["busy"]
            .running()
            .unwrap()
            .pid,
        12345
    );
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn send_and_steer_bypass_queue_on_busy_live_agy() {
    let home = temp_home("agy-busy-stdin");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.state.lock().unwrap().active.insert(
        "s1".into(),
        ActiveSlot::Running(ActiveProcess {
            options: SessionOptions::default(),
            pid: 999_998,
            cwd: None,
            source_path: hosted_history_path(&home, "s1"),
            stdin_tx: Some(stdin_tx),
            busy: true,
            interrupted: false,
        }),
    );
    mgr.send_prompt("s1", AgentKind::Antigravity, None, "send while busy", None)
        .await
        .unwrap();
    assert!(mgr.is_session_busy("s1"));
    mgr.steer_session(
        "s1".into(),
        AgentKind::Antigravity,
        None,
        "steer while busy".into(),
        None,
    )
    .await;
    for expected in ["send while busy", "steer while busy"] {
        let frame: serde_json::Value = serde_json::from_str(
            &stdin_rx
                .try_recv()
                .expect("prompt must reach live stdin immediately"),
        )
        .unwrap();
        assert_eq!(frame["message"]["content"], expected);
    }
    assert!(matches!(rx.try_recv(), Ok(ServerEvent::HistoryAppend {
            working: Some(true), messages, ..
        }) if messages.is_empty()));
    assert!(
        matches!(rx.try_recv().unwrap(), ServerEvent::PromptStatus { status, .. } if status == "sent")
    );
    assert!(!mgr.state.lock().unwrap().queues.contains_key("s1"));
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn steer_session_on_busy_claude_still_queues() {
    let home = temp_home("claude-queue");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    {
        let mut guard = mgr.state.lock().unwrap();
        guard.active.insert(
            "s1".into(),
            ActiveSlot::Running(ActiveProcess {
                options: SessionOptions::default(),
                pid: 999_998,
                cwd: None,
                source_path: home.join("s1.jsonl"),
                stdin_tx: None,
                busy: true,
                interrupted: false,
            }),
        );
    }
    mgr.steer_session("s1".into(), AgentKind::Claude, None, "later".into(), None)
        .await;
    match rx.recv().await.unwrap() {
        ServerEvent::PromptStatus { status, .. } => assert_eq!(status, "queued"),
        other => panic!("expected queued, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn agy_broken_stdin_reports_delivery_failure_and_evicts_stale_process() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("agy-broken-stdin");
    let bin = home.join("agy-close-stdin");
    let ready = home.join("stdin-closed");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nIFS= read -r line\nexec 0<&-\ntouch '{}'\nexec sleep 30\n",
            ready.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    mgr.send_prompt("broken", AgentKind::Antigravity, None, "first", None)
        .await
        .unwrap();
    let pid = mgr.state.lock().unwrap().active["broken"]
        .running()
        .unwrap()
        .pid;
    // Wait until the child has closed the pipe, without relying on process scheduling.
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    mgr.state
        .lock()
        .unwrap()
        .queues
        .entry("broken".into())
        .or_default()
        .push_back(QueuedPrompt {
            message_id: "after-stdin-failure".into(),
            agent: AgentKind::Claude,
            cwd: None,
            text: "must drain".into(),
            options: None,
        });
    mgr.set_test_bin_override(Some("/bin/true".into()));
    mgr.send_prompt(
        "broken",
        AgentKind::Antigravity,
        None,
        "must report failure",
        None,
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ServerEvent::PromptStatus { status, detail, .. }) = rx.recv().await {
                assert_eq!(status, "failed");
                assert_eq!(detail, "Antigravity stdin closed before delivery");
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        rx.recv().await,
        Some(ServerEvent::HistoryAppend {
            working: Some(false),
            ..
        })
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ServerEvent::PromptStatus {
                message_id, status, ..
            }) = rx.recv().await
            {
                assert_eq!(message_id, "after-stdin-failure");
                assert_eq!(status, "sent");
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(!mgr.state.lock().unwrap().queues.contains_key("broken"));
    Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .await
        .unwrap();
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn cross_session_send_preserves_busy_antigravity_host_options() {
    let home = temp_home("cross-session-agy-options");
    let (out, _) = mpsc::unbounded_channel();
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    let options = SessionOptions {
        model: Some("existing-model".into()),
        ..Default::default()
    };
    mgr.state.lock().unwrap().active.insert(
        "hosted".into(),
        ActiveSlot::Running(ActiveProcess {
            options: options.clone(),
            pid: 999_998,
            cwd: None,
            source_path: hosted_history_path(&home, "hosted"),
            stdin_tx: Some(stdin_tx),
            busy: true,
            interrupted: false,
        }),
    );
    mgr.send_prompt(
        "hosted",
        AgentKind::Antigravity,
        None,
        "Incoming message",
        None,
    )
    .await
    .unwrap();
    let frame: serde_json::Value = serde_json::from_str(&stdin_rx.try_recv().unwrap()).unwrap();
    assert_eq!(frame["message"]["content"], "Incoming message");
    let state = mgr.state.lock().unwrap();
    assert_eq!(state.active["hosted"].running().unwrap().pid, 999_998);
    assert_eq!(state.active["hosted"].running().unwrap().options, options);
    assert!(!state.queues.contains_key("hosted"));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn connected_sessions_include_nonempty_queues_without_active_child() {
    let home = temp_home("queue-owner");
    let (out, _) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    {
        let mut state = mgr.state.lock().unwrap();
        state.queues.entry("empty".into()).or_default();
        state
            .queues
            .entry("queued".into())
            .or_default()
            .push_back(QueuedPrompt {
                message_id: "q1".into(),
                agent: AgentKind::Claude,
                cwd: None,
                text: "waiting".into(),
                options: None,
            });
    }
    assert_eq!(
        mgr.connected_session_ids(),
        HashSet::from(["queued".into()])
    );
    fs::remove_dir_all(home).unwrap();
}
