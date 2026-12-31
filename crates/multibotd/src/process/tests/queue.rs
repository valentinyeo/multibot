use super::*;

/// Reconnecting clients rebuild the queued tray from the replay, so each row must carry the
/// real prompt text as one short line, not the generic queue detail.
#[tokio::test]
async fn replayed_queued_prompts_carry_clean_single_line_previews() {
    let home = temp_home("queued-preview-replay");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let long = format!("Please review\n\n   {}", "the tray ".repeat(40));
    {
        let mut guard = mgr.state.lock().unwrap();
        let q = guard.queues.entry("sess-preview".to_string()).or_default();
        for (id, text) in [
            ("q-plain", "  Fix the\n  queued   tray  ".to_string()),
            ("q-long", long),
            (
                "q-cross",
                crate::sessions::cross_session_envelope(
                    "Postbox (abc-123)",
                    "ping\nback",
                    1,
                    "abc-123",
                ),
            ),
        ] {
            q.push_back(QueuedPrompt {
                forcing: false,
                acp_retried: false,
                room: None,
                message_id: id.into(),
                agent: AgentKind::Claude,
                cwd: None,
                text,
                options: None,
            });
        }
    }

    mgr.replay_queued_prompts("sess-preview");

    let mut previews = Vec::new();
    while let Ok(event) = rx.try_recv() {
        let ServerEvent::PromptStatus {
            message_id,
            status,
            detail,
            preview,
            ..
        } = event
        else {
            panic!("expected only queued statuses, got {event:?}");
        };
        assert_eq!(status, "queued");
        assert_eq!(detail, "queued behind active turn");
        previews.push((
            message_id,
            preview.expect("queued replay carries a preview"),
        ));
    }
    assert_eq!(previews.len(), 3);
    assert_eq!(
        previews[0],
        ("q-plain".into(), "Fix the queued tray".into())
    );
    let (id, long_preview) = &previews[1];
    assert_eq!(id, "q-long");
    assert!(long_preview.starts_with("Please review the tray the tray"));
    assert!(long_preview.ends_with('…'));
    assert!(long_preview.chars().count() <= multibot_proto::QUEUED_PREVIEW_MAX_CHARS);
    assert!(!long_preview.contains('\n'));
    assert_eq!(
        previews[2],
        ("q-cross".into(), "From Postbox: ping back".into())
    );
    for (_, preview) in &previews {
        assert_ne!(preview, "Waiting for the agent to finish");
    }
    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
async fn assert_force_interrupts_and_dispatches_first(existing_id: Option<&str>) {
    let home = temp_home("force-front");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.enable_queue_snapshots();
    mgr.set_test_bin_override(Some("/bin/true".into()));
    let child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = child.id().unwrap();
    let sid = "force-session";
    {
        let mut state = mgr.state.lock().unwrap();
        state
            .active
            .insert(sid.into(), ActiveSlot::Starting { token: 1 });
        for id in ["q-old", "q-middle", "q-back"] {
            state
                .queues
                .entry(sid.into())
                .or_default()
                .push_back(QueuedPrompt {
                    forcing: false,
                    acp_retried: false,
                    room: None,
                    message_id: id.into(),
                    agent: AgentKind::Claude,
                    cwd: None,
                    text: id.into(),
                    options: None,
                });
        }
    }
    mgr.register_one_shot_child(
        sid.into(),
        AgentKind::Claude,
        None,
        home.join("history.jsonl"),
        child,
        1,
    )
    .unwrap();
    let reply = if let Some(id) = existing_id {
        mgr.force_send_queued_prompt(sid.into(), id.into()).await
    } else {
        mgr.steer_session(
            sid.into(),
            AgentKind::Claude,
            None,
            "Urgent\n  change".into(),
            None,
        )
        .await
    };
    let ServerEvent::PromptStatus {
        message_id,
        status,
        preview,
        ..
    } = reply
    else {
        panic!("expected prompt status");
    };
    assert_eq!(status, "forcing");
    if let Some(id) = existing_id {
        assert_eq!(message_id, id, "promotion keeps the existing ID");
    } else {
        assert_eq!(preview.as_deref(), Some("Urgent change"));
    }
    let mut saw_front = false;
    let mut sent = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            match event {
                ServerEvent::PromptQueueSnapshot { items, .. }
                    if !items.is_empty() && !saw_front =>
                {
                    assert!(items.iter().all(|item| item.message_id != message_id));
                    assert_eq!(items[0].message_id, "q-old");
                    assert_eq!(items.len(), if existing_id.is_some() { 2 } else { 3 });
                    saw_front = true;
                }
                ServerEvent::PromptStatus {
                    message_id, status, ..
                } if status == "sent" => {
                    sent.push(message_id);
                    if sent.len() == if existing_id.is_some() { 3 } else { 4 } {
                        break;
                    }
                }
                ServerEvent::PromptStatus { status, detail, .. } if status == "failed" => {
                    panic!("dispatch failed: {detail}");
                }
                ServerEvent::SessionInterrupted { .. } => panic!("Force Send must not announce Stop"),
                _ => {}
            }
        }
    })
    .await
    .expect("Force Send must dispatch without waiting for the 30-second turn");
    assert!(saw_front);
    assert_eq!(sent.first(), Some(&message_id));
    assert_eq!(
        unsafe { libc::kill(pid as libc::pid_t, 0) },
        -1,
        "old turn must be gone"
    );
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn steer_session_interrupts_busy_turn_and_dispatches_ahead_of_older_prompts() {
    assert_force_interrupts_and_dispatches_first(None).await;
}

#[cfg(unix)]
#[tokio::test]
async fn force_send_queued_prompt_promotes_middle_or_back_and_interrupts_busy_turn() {
    for id in ["q-middle", "q-back"] {
        assert_force_interrupts_and_dispatches_first(Some(id)).await;
    }
}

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
            forcing: false,
            acp_retried: false,
            room: None,
            message_id: "q-bad".into(),
            agent: AgentKind::Claude,
            cwd: Some(home.join("does-not-exist").to_string_lossy().into()),
            text: "will fail".into(),
            options: None,
        });
        q.push_back(QueuedPrompt {
            forcing: false,
            acp_retried: false,
            room: None,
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
                awaiting_result: false,
                interrupted: false,
                acp: false,
                cancelling: None,
                idle_since: None,
                prompt_delivered: true,
            }),
        );
    }

    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        None,
        "single message",
        None,
        None,
    )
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

/// The real `agy` only reads stdin after it emits `event == "result"`. A prompt typed while
/// the turn is still open must wait in the queue, then land in the same live process.
#[cfg(unix)]
#[tokio::test]
async fn normal_send_while_agy_turn_is_open_queues_until_result() {
    let home = temp_home("agy-queue-mid-turn");
    let gated = fake_agy_gated(&home);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(gated.bin));

    mgr.send_prompt(
        "agy-1",
        AgentKind::Antigravity,
        None,
        "first message",
        None,
        None,
    )
    .await
    .unwrap();
    let pid = mgr.state.lock().unwrap().active["agy-1"]
        .running()
        .unwrap()
        .pid;
    assert!(mgr.is_session_busy("agy-1"));

    let (_, queue_id) = mgr
        .send_prompt(
            "agy-1",
            AgentKind::Antigravity,
            None,
            "follow-up while mid-turn",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(queue_id.is_some());
    mgr.replay_queued_prompts("agy-1");

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Some(ServerEvent::PromptStatus { status, detail, .. }) => {
                    assert_eq!(status, "queued", "follow-up must queue: {detail}");
                    break;
                }
                Some(_) => {}
                None => panic!("event stream closed before the queue status"),
            }
        }
    })
    .await
    .expect("no queue status for the follow-up");
    assert!(
        !fs::read_to_string(&gated.log)
            .unwrap_or_default()
            .contains("follow-up while mid-turn"),
        "queued prompt was written into agy's unread stdin"
    );
    assert_eq!(mgr.state.lock().unwrap().queues["agy-1"].len(), 1);

    fs::write(&gated.release, "").unwrap();
    wait_for_log_line(&gated.log, "follow-up while mid-turn").await;

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Some(ServerEvent::PromptStatus { status, .. }) if status == "sent" => break,
                Some(_) => {}
                None => panic!("event stream closed before the queued prompt was sent"),
            }
        }
    })
    .await
    .expect("queued prompt was never drained after result");

    assert_eq!(
        mgr.state.lock().unwrap().active["agy-1"]
            .running()
            .unwrap()
            .pid,
        pid,
        "the follow-up must reuse the live agy process"
    );
    assert!(
        !mgr.state.lock().unwrap().queues.contains_key("agy-1"),
        "queue must be empty once the prompt is delivered"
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
            awaiting_result: false,
            interrupted: false,
            acp: false,
            cancelling: None,
            idle_since: None,
            prompt_delivered: true,
        }),
    );
    for _ in 0..MAX_QUEUED_PROMPTS_PER_SESSION {
        assert_eq!(
            mgr.send_prompt(
                "busy",
                AgentKind::Claude,
                None,
                "Cross-session message",
                None,
                None
            )
            .await
            .unwrap()
            .0,
            "queued behind active turn"
        );
    }
    assert!(
        mgr.send_prompt("busy", AgentKind::Claude, None, "Overflow", None, None)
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

/// A reply that landed while a background task still runs is not the end of the turn:
/// `agy` has not emitted `result` yet and is not reading stdin yet.
#[cfg(unix)]
#[tokio::test]
async fn send_after_agent_response_but_before_result_queues_until_result() {
    let home = temp_home("agy-queue-before-result");
    let gated = fake_agy_gated(&home);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(gated.bin));

    mgr.send_prompt(
        "agy-2",
        AgentKind::Antigravity,
        None,
        "first message",
        None,
        None,
    )
    .await
    .unwrap();
    let pid = mgr.state.lock().unwrap().active["agy-2"]
        .running()
        .unwrap()
        .pid;
    wait_for_running_flag(&mgr, "agy-2", true).await;

    let (_, queued_id) = mgr
        .send_prompt(
            "agy-2",
            AgentKind::Antigravity,
            None,
            "follow-up during background task",
            None,
            None,
        )
        .await
        .unwrap();
    let queued_id = queued_id.expect("a prompt sent before result must queue");
    assert!(
        !fs::read_to_string(&gated.log)
            .unwrap_or_default()
            .contains("follow-up during background task"),
        "queued prompt was written into agy's unread stdin"
    );

    fs::write(&gated.release, "").unwrap();
    wait_for_log_line(&gated.log, "follow-up during background task").await;

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Some(ServerEvent::PromptStatus {
                    message_id, status, ..
                }) if status == "sent" => {
                    assert_eq!(message_id, queued_id);
                    break;
                }
                Some(_) => {}
                None => panic!("event stream closed before the queued prompt was sent"),
            }
        }
    })
    .await
    .expect("queued prompt was never drained after result");

    assert_eq!(
        mgr.state.lock().unwrap().active["agy-2"]
            .running()
            .unwrap()
            .pid,
        pid,
        "the follow-up must reuse the live agy process"
    );
    let _ = fs::remove_dir_all(&home);
}

/// Once `agy` emitted `result` it is back at its stdin reader, so a follow-up reuses the live
/// process instead of spawning a new one.
#[cfg(unix)]
#[tokio::test]
async fn idle_agy_reuses_live_stdin_without_respawning() {
    let home = temp_home("agy-idle-live");
    let gated = fake_agy_gated(&home);
    // Skip the background gate: the first turn completes immediately.
    fs::write(&gated.release, "").unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(gated.bin));

    mgr.send_prompt(
        "agy-3",
        AgentKind::Antigravity,
        None,
        "first message",
        None,
        None,
    )
    .await
    .unwrap();
    let pid = mgr.state.lock().unwrap().active["agy-3"]
        .running()
        .unwrap()
        .pid;
    wait_for_running_flag(&mgr, "agy-3", false).await;

    let (detail, queued) = mgr
        .send_prompt(
            "agy-3",
            AgentKind::Antigravity,
            None,
            "second message",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(
        queued.is_none(),
        "idle agy must take the prompt live: {detail}"
    );
    wait_for_log_line(&gated.log, "second message").await;

    assert_eq!(
        mgr.state.lock().unwrap().active["agy-3"]
            .running()
            .unwrap()
            .pid,
        pid,
        "an idle follow-up must not respawn agy"
    );
    let argv_lines = fs::read_to_string(&gated.log)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("ARGV "))
        .count();
    assert_eq!(argv_lines, 1, "agy was spawned more than once");
    let _ = fs::remove_dir_all(&home);
}

/// A prompt queued behind an open `agy` turn must survive a daemon upgrade and dispatch on the
/// next boot instead of disappearing with daemon memory.
#[cfg(unix)]
#[tokio::test]
async fn queued_prompts_survive_daemon_restart() {
    let home = temp_home("agy-durable-queue");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.state.lock().unwrap().active.insert(
        "agy-durable".into(),
        ActiveSlot::Running(ActiveProcess {
            options: SessionOptions::default(),
            pid: 999_998,
            cwd: None,
            source_path: hosted_history_path(&home, "agy-durable"),
            stdin_tx: None,
            busy: true,
            awaiting_result: true,
            interrupted: false,
            acp: false,
            cancelling: None,
            idle_since: None,
            prompt_delivered: true,
        }),
    );
    let (_, queued_id) = mgr
        .send_prompt(
            "agy-durable",
            AgentKind::Antigravity,
            None,
            "survive restart",
            None,
            None,
        )
        .await
        .unwrap();
    let queued_id = queued_id.expect("busy agy must queue the prompt");
    let queue_file = home.join(".multibot/queues/agy-durable.json");
    assert!(queue_file.is_file(), "queue was not persisted");

    // Simulate a daemon upgrade killing the old process and losing memory state.
    drop(mgr);

    let gated = fake_agy_gated(&home);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(gated.bin));
    assert_eq!(mgr.state.lock().unwrap().queues["agy-durable"].len(), 1);
    mgr.resume_persisted_queues();

    wait_for_log_line(&gated.log, "survive restart").await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while queue_file.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("queue file survived a dispatched prompt");

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Some(ServerEvent::PromptStatus {
                    message_id, status, ..
                }) if status == "sent" => {
                    assert_eq!(message_id, queued_id);
                    break;
                }
                Some(_) => {}
                None => panic!("event stream closed before resume sent the prompt"),
            }
        }
    })
    .await
    .expect("resumed queue never reported the prompt as sent");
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
            concat!(
                "#!/bin/sh\nIFS= read -r line\n",
                "printf '{{\"event\":\"step_update\",\"step_update\":{{\"step_type\":\"agent_response\",\"step_index\":1,\"state\":\"DONE\",\"text_delta\":\"reply\"}}}}\\n'\n",
                "printf '{{\"event\":\"result\",\"result\":{{\"status\":\"SUCCESS\"}}}}\\n'\n",
                "exec 0<&-\ntouch '{}'\nexec sleep 30\n",
            ),
            ready.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    mgr.send_prompt("broken", AgentKind::Antigravity, None, "first", None, None)
        .await
        .unwrap();
    let pid = mgr.state.lock().unwrap().active["broken"]
        .running()
        .unwrap()
        .pid;
    // The turn has to end before the daemon may write again; only then is the closed pipe
    // touched by the next live prompt.
    wait_for_running_flag(&mgr, "broken", false).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    mgr.set_test_bin_override(Some("/bin/true".into()));
    mgr.send_prompt(
        "broken",
        AgentKind::Antigravity,
        None,
        "must report failure",
        None,
        None,
    )
    .await
    .unwrap();
    // Queued behind the live turn that is now open, so it may only drain after the failure.
    mgr.state
        .lock()
        .unwrap()
        .queues
        .entry("broken".into())
        .or_default()
        .push_back(QueuedPrompt {
            forcing: false,
            acp_retried: false,
            room: None,
            message_id: "after-stdin-failure".into(),
            agent: AgentKind::Claude,
            cwd: None,
            text: "must drain".into(),
            options: None,
        });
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
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                }) => break,
                Some(_) => {}
                None => panic!("event stream closed before working stopped"),
            }
        }
    })
    .await
    .unwrap();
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
    remove_home_when_idle(mgr, home).await;
}

#[tokio::test]
async fn cross_session_send_queues_on_busy_antigravity_host_and_keeps_options() {
    let home = temp_home("cross-session-agy-options");
    let (out, _rx) = mpsc::unbounded_channel();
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
            awaiting_result: false,
            interrupted: false,
            acp: false,
            cancelling: None,
            idle_since: None,
            prompt_delivered: true,
        }),
    );
    let (detail, queued) = mgr
        .send_prompt(
            "hosted",
            AgentKind::Antigravity,
            None,
            "Incoming message",
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(detail, "queued behind active turn");
    assert!(queued.is_some(), "a busy agy host must not take stdin");
    assert!(
        stdin_rx.try_recv().is_err(),
        "prompt was written into the busy host's stdin"
    );
    let state = mgr.state.lock().unwrap();
    assert_eq!(state.active["hosted"].running().unwrap().pid, 999_998);
    assert_eq!(state.active["hosted"].running().unwrap().options, options);
    assert_eq!(state.queues["hosted"].len(), 1);
    drop(state);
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
                forcing: false,
                acp_retried: false,
                room: None,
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

/// Prompts saved on disk before a restart still go first. A new prompt for the now idle chat
/// waits behind them instead of jumping ahead, and every prompt leaves disk only once sent.
#[cfg(unix)]
#[tokio::test]
async fn new_prompt_waits_behind_persisted_queue_on_idle_session() {
    let home = temp_home("fifo-after-restart");
    let sid = "agy-fifo";
    let saved: VecDeque<QueuedPrompt> = ["older one", "older two"]
        .into_iter()
        .enumerate()
        .map(|(i, text)| QueuedPrompt {
            forcing: false,
            acp_retried: false,
            room: None,
            message_id: format!("q-older-{i}"),
            agent: AgentKind::Antigravity,
            cwd: None,
            text: text.into(),
            options: None,
        })
        .collect();
    queue_store::save(&home, sid, &saved).unwrap();
    let gated = fake_agy_gated(&home);
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(gated.bin.clone()));
    assert_eq!(mgr.state.lock().unwrap().queues[sid].len(), 2);
    assert!(!mgr.state.lock().unwrap().active.contains_key(sid));

    let (detail, queued) = mgr
        .send_prompt(sid, AgentKind::Antigravity, None, "newest", None, None)
        .await
        .unwrap();
    assert_eq!(detail, "queued behind active turn");
    let queued = queued.expect("the new prompt must wait behind the saved queue");

    wait_for_log_line(&gated.log, "older one").await;
    let log = fs::read_to_string(&gated.log).unwrap();
    assert!(!log.contains("older two"), "{log}");
    assert!(!log.contains("newest"), "{log}");
    {
        let state = mgr.state.lock().unwrap();
        let waiting: Vec<_> = state.queues[sid].iter().map(|p| p.text.as_str()).collect();
        assert_eq!(waiting, ["older two", "newest"]);
        assert_eq!(state.queues[sid].back().unwrap().message_id, queued);
        assert!(!state.dispatching.contains_key(sid));
    }
    let on_disk: Vec<_> = queue_store::load_all(&home)[sid]
        .iter()
        .map(|p| p.text.clone())
        .collect();
    assert_eq!(on_disk, ["older two", "newest"]);

    fs::write(&gated.release, "").unwrap();
    wait_for_log_line(&gated.log, "newest").await;
    let log = fs::read_to_string(&gated.log).unwrap();
    let position = |needle: &str| {
        log.find(needle)
            .unwrap_or_else(|| panic!("{needle}: {log}"))
    };
    assert!(position("older one") < position("older two"), "{log}");
    assert!(position("older two") < position("newest"), "{log}");
    let queue_file = home.join(".multibot/queues").join(format!("{sid}.json"));
    tokio::time::timeout(Duration::from_secs(10), async {
        while queue_file.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("queue file outlived the delivered prompts");

    let pid = mgr.state.lock().unwrap().active[sid].running().unwrap().pid;
    Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .await
        .unwrap();
    let _ = fs::remove_dir_all(&home);
}

/// A restart must not replay a prompt that has already started dispatching.
#[test]
fn in_flight_prompt_is_not_persisted_as_waiting_work() {
    let home = temp_home("in-flight-persist");
    let sid = "in-flight";
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let prompt = |id: &str| QueuedPrompt {
        forcing: false,
        acp_retried: false,
        room: None,
        message_id: id.into(),
        agent: AgentKind::Claude,
        cwd: None,
        text: id.into(),
        options: None,
    };
    {
        let mut state = mgr.state.lock().unwrap();
        state.dispatching.insert(sid.into(), prompt("front"));
        state
            .queues
            .entry(sid.into())
            .or_default()
            .push_back(prompt("behind"));
        mgr.persist_queue(&state, sid);
    }
    let ids = |home: &Path| -> Vec<String> {
        queue_store::load_all(home)
            .remove(sid)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.message_id)
            .collect()
    };
    assert_eq!(ids(&home), ["behind"]);
    {
        let mut state = mgr.state.lock().unwrap();
        state.dispatching.remove(sid);
        mgr.persist_queue(&state, sid);
    }
    assert_eq!(ids(&home), ["behind"]);
    let _ = fs::remove_dir_all(&home);
}

/// Once a client opts in, every queue change and every replay sends the whole queue, so a
/// client that missed a `sent` or `cancelled` still lands on the truth. An empty queue says so.
#[tokio::test]
async fn opted_in_clients_get_authoritative_queue_snapshots() {
    let home = temp_home("queue-snapshots");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let snapshots = |rx: &mut mpsc::UnboundedReceiver<ServerEvent>| {
        let mut out = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let ServerEvent::PromptQueueSnapshot { session_id, items } = event {
                assert_eq!(session_id, "sess-snap");
                out.push(
                    items
                        .into_iter()
                        .map(|item| (item.message_id, item.preview))
                        .collect::<Vec<_>>(),
                );
            }
        }
        out
    };

    mgr.replay_queued_prompts("sess-snap");
    assert!(
        snapshots(&mut rx).is_empty(),
        "no snapshots before a client opts in"
    );

    mgr.enable_queue_snapshots();
    mgr.replay_queued_prompts("sess-snap");
    assert_eq!(snapshots(&mut rx), vec![Vec::new()]);

    {
        let mut guard = mgr.state.lock().unwrap();
        for (id, text) in [("q-1", "First\n  task"), ("q-2", "Second task")] {
            guard
                .queues
                .entry("sess-snap".to_string())
                .or_default()
                .push_back(QueuedPrompt {
                    forcing: false,
                    acp_retried: false,
                    room: None,
                    message_id: id.into(),
                    agent: AgentKind::Claude,
                    cwd: None,
                    text: text.into(),
                    options: None,
                });
        }
    }
    mgr.replay_queued_prompts("sess-snap");
    assert_eq!(
        snapshots(&mut rx),
        vec![vec![
            ("q-1".to_string(), "First task".to_string()),
            ("q-2".to_string(), "Second task".to_string()),
        ]]
    );

    mgr.cancel_queued_prompt("sess-snap".into(), "q-1".into());
    assert_eq!(
        snapshots(&mut rx),
        vec![vec![("q-2".to_string(), "Second task".to_string())]]
    );
    mgr.cancel_queued_prompt("sess-snap".into(), "q-2".into());
    assert_eq!(snapshots(&mut rx), vec![Vec::new()]);

    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn force_send_dispatches_idle_queue_and_waits_for_starting_launch() {
    for starting in [false, true] {
        let home = temp_home("force-idle-or-starting");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some("/bin/true".into()));
        {
            let mut state = mgr.state.lock().unwrap();
            if starting {
                state
                    .active
                    .insert("force".into(), ActiveSlot::Starting { token: 42 });
            }
            for id in ["older", "promoted"] {
                state
                    .queues
                    .entry("force".into())
                    .or_default()
                    .push_back(QueuedPrompt {
                        forcing: false,
                        acp_retried: false,
                        message_id: id.into(),
                        agent: AgentKind::Claude,
                        cwd: None,
                        text: id.into(),
                        options: None,
                        room: None,
                    });
            }
        }
        let event = mgr
            .force_send_queued_prompt("force".into(), "promoted".into())
            .await;
        assert!(matches!(event, ServerEvent::PromptStatus { status, .. }
            if status == if starting { "forcing" } else { "sent" }));
        if starting {
            // The launch in flight already took its prompt off the queue; cancelling it would
            // drop that prompt. The forced one waits until the launch is over.
            assert!(matches!(
                mgr.state.lock().unwrap().active.get("force"),
                Some(ActiveSlot::Starting { token: 42 })
            ));
            mgr.state.lock().unwrap().active.remove("force");
            mgr.drain_next_queued("force");
        }
        let first_sent = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = rx.recv().await {
                if let ServerEvent::PromptStatus {
                    message_id, status, ..
                } = event
                    && status == "sent"
                {
                    return message_id;
                }
            }
            panic!("no sent status");
        })
        .await
        .unwrap();
        assert_eq!(first_sent, "promoted");
        assert!(
            matches!(mgr.force_send_queued_prompt("force".into(), "missing".into()).await,
            ServerEvent::PromptStatus { status, .. } if status == "not_found")
        );
        mgr.stop_session("force").await;
        let _ = fs::remove_dir_all(home);
    }
}

#[tokio::test]
async fn force_interrupt_never_cancels_a_replacement_turn() {
    let home = temp_home("force-stale-interrupt");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.state
        .lock()
        .unwrap()
        .active
        .insert("race".into(), ActiveSlot::Starting { token: 2 });
    let event = mgr
        .interrupt_turn(
            "race".into(),
            AgentKind::Claude,
            Some(ActiveTurn::Starting(1)),
            false,
        )
        .await;
    assert!(matches!(
        event,
        ServerEvent::SessionInterrupted { ok: false, .. }
    ));
    assert!(matches!(
        mgr.state.lock().unwrap().active.get("race"),
        Some(ActiveSlot::Starting { token: 2 })
    ));
    assert!(rx.try_recv().is_err(), "a stale internal interrupt must stay silent");
    let _ = fs::remove_dir_all(home);
}

#[cfg(unix)]
#[tokio::test]
async fn busy_force_send_is_not_queued_or_stopped_and_drains_after_pending_interrupt() {
    for already_interrupted in [false, true] {
        let home = temp_home("force-instant");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.enable_queue_snapshots();
        mgr.set_test_bin_override(Some("/bin/true".into()));
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id().unwrap();
        {
            let mut state = mgr.state.lock().unwrap();
            state.active.insert(
                "force".into(),
                ActiveSlot::Running(ActiveProcess {
                    options: SessionOptions::default(),
                    pid,
                    cwd: None,
                    source_path: hosted_history_path(&home, "force"),
                    stdin_tx: None,
                    busy: true,
                    awaiting_result: false,
                    interrupted: already_interrupted,
                    acp: false,
                    cancelling: None,
                    idle_since: None,
                    prompt_delivered: true,
                }),
            );
            for id in ["older", "urgent"] {
                state
                    .queues
                    .entry("force".into())
                    .or_default()
                    .push_back(QueuedPrompt {
                        forcing: false,
                        acp_retried: false,
                        message_id: id.into(),
                        agent: AgentKind::Claude,
                        cwd: None,
                        text: id.into(),
                        options: None,
                        room: None,
                    });
            }
        }
        let event = mgr
            .force_send_queued_prompt("force".into(), "urgent".into())
            .await;
        assert!(
            matches!(event, ServerEvent::PromptStatus { status, detail, .. }
            if status == "forcing" && detail == "interrupting active turn")
        );
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert!(events.iter().any(|event| matches!(event,
            ServerEvent::PromptQueueSnapshot { items, .. } if items.len() == 1 && items[0].message_id == "older")));
        if already_interrupted {
            assert!(!events.iter().any(|event| matches!(event,
                ServerEvent::PromptStatus { status, .. } if status == "sent")));
            // Replays during a pending interrupt must not put the forcing prompt back in a tray.
            mgr.replay_queued_prompts("force");
            let saved = queue_store::load_all(&home);
            assert!(
                saved["force"][0].forcing,
                "force-send state survives persistence"
            );
            let (_, normal_id) = mgr
                .send_prompt(
                    "force",
                    AgentKind::Claude,
                    None,
                    "normal arrival",
                    None,
                    None,
                )
                .await
                .unwrap();
            let saved = queue_store::load_all(&home);
            assert_eq!(
                saved["force"]
                    .iter()
                    .map(|prompt| prompt.message_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["urgent", normal_id.as_deref().unwrap(), "older"],
                "a normal arrival during interrupt must stay behind force-sent work"
            );
            child.kill().await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .unwrap()
            .unwrap();
        mgr.on_process_exit("force", pid);
        let already_sent = events.iter().find_map(|event| match event {
            ServerEvent::PromptStatus {
                message_id, status, ..
            } if status == "sent" => Some(message_id.clone()),
            _ => None,
        });
        let first_sent = if let Some(id) = already_sent {
            id
        } else {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let event = rx.recv().await.expect("forced prompt dispatch");
                    let sent = match &event {
                        ServerEvent::PromptStatus {
                            message_id, status, ..
                        } if status == "sent" => Some(message_id.clone()),
                        _ => None,
                    };
                    events.push(event);
                    if let Some(id) = sent {
                        return id;
                    }
                }
            })
            .await
            .unwrap()
        };
        assert_eq!(first_sent, "urgent");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ServerEvent::SessionInterrupted { .. })),
            "internal force-send interrupts must never announce Stop"
        );
        assert!(!events.iter().any(|event| matches!(event,
            ServerEvent::PromptStatus { message_id, status, .. } if message_id == "urgent" && status == "queued")));
        assert!(
            events
                .iter()
                .filter_map(|event| match event {
                    ServerEvent::PromptQueueSnapshot { items, .. } => Some(items),
                    _ => None,
                })
                .all(|items| items.iter().all(|item| item.message_id != "urgent"))
        );
        mgr.stop_session("force").await;
        let _ = fs::remove_dir_all(home);
    }
}

#[tokio::test]
async fn draining_publishes_waiting_snapshot_before_dispatch_status_or_turn_end() {
    let home = temp_home("dispatch-snapshot");
    let sid = "dispatch-snapshot";
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.enable_queue_snapshots();
    {
        let mut state = mgr.state.lock().unwrap();
        state.active.insert(
            sid.into(),
            ActiveSlot::Running(ActiveProcess {
                options: SessionOptions::default(),
                pid: 999_999,
                cwd: None,
                source_path: hosted_history_path(&home, sid),
                stdin_tx: Some(stdin_tx),
                busy: false,
                awaiting_result: false,
                interrupted: false,
                acp: false,
                cancelling: None,
                idle_since: None,
                prompt_delivered: true,
            }),
        );
        for (id, text) in [("q-1000-1", "dispatch now"), ("q-2000-2", "still waiting")] {
            state
                .queues
                .entry(sid.into())
                .or_default()
                .push_back(QueuedPrompt {
                    forcing: false,
                    acp_retried: false,
                    room: None,
                    message_id: id.into(),
                    agent: AgentKind::Antigravity,
                    cwd: None,
                    text: text.into(),
                    options: None,
                });
        }
        mgr.persist_queue(&state, sid);
    }
    while rx.try_recv().is_ok() {}
    mgr.drain_next_queued(sid);
    assert!(
        matches!(rx.try_recv(), Ok(ServerEvent::PromptQueueSnapshot { session_id, items })
        if session_id == sid && items.len() == 1 && items[0].message_id == "q-2000-2")
    );
    assert!(stdin_rx.try_recv().unwrap().contains("dispatch now"));
    assert!(
        mgr.is_session_busy(sid),
        "snapshot must not wait for turn completion"
    );
    let saved = queue_store::load_all(&home);
    assert_eq!(saved[sid].len(), 1);
    assert_eq!(saved[sid][0].message_id, "q-2000-2");
    let _ = fs::remove_dir_all(home);
}

#[test]
fn replay_prunes_delivered_cross_session_rows_but_keeps_new_repeated_prompts() {
    for (queued_ms, body, depth, expected_rows) in [
        (1000, "hold on...", 1, 0),
        (90000, "yes", 1, 1),
        (1000, "hold on...", 3, 1),
    ] {
        let home = temp_home("reconcile-queue-history");
        let sid = "reconcile";
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.enable_queue_snapshots();
        let path = mgr.resolve_session_source_path(sid, AgentKind::Claude, None);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = format!(
            "[Message from AB Test Manager (uuid)]: {body}\n[Multibot cross-session depth 1/4; no reply.]"
        );
        fs::write(&path, format!("{}\n{}\n",
            json!({"type":"user", "uuid":"delivered", "timestamp":"1970-01-01T00:00:01.005Z", "message":{"content":text}}),
            json!({"type":"assistant", "uuid":"reply", "message":{"content":"Done"}}),
        )).unwrap();
        {
            let mut state = mgr.state.lock().unwrap();
            state
                .queues
                .entry(sid.into())
                .or_default()
                .push_back(QueuedPrompt {
                    forcing: false,
                    acp_retried: false,
                    room: None,
                    message_id: format!("q-{queued_ms}-1"),
                    agent: AgentKind::Claude,
                    cwd: None,
                    text: text.replace("depth 1/4", &format!("depth {depth}/4")),
                    options: None,
                });
            mgr.persist_queue(&state, sid);
        }
        while rx.try_recv().is_ok() {}
        mgr.replay_queued_prompts(sid);
        let snapshots: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|event| match event {
                ServerEvent::PromptQueueSnapshot { items, .. } => Some(items),
                _ => None,
            })
            .collect();
        assert!(!snapshots.is_empty());
        assert!(snapshots.iter().all(|items| items.len() == expected_rows));
        let saved = queue_store::load_all(&home);
        assert_eq!(saved.get(sid).map_or(0, VecDeque::len), expected_rows);
        let _ = fs::remove_dir_all(home);
    }
}
