use super::*;

#[cfg(target_os = "linux")]
#[tokio::test]
async fn spawn_retries_executable_busy_until_writer_closes() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let home = temp_home("spawn-busy");
    let bin = home.join("fake-agent");
    let mut writer = fs::File::create(&bin).unwrap();
    writer.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = Command::new(&bin);
    assert_eq!(cmd.spawn().unwrap_err().raw_os_error(), Some(26));

    let closer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        drop(writer);
    });
    let mut child = spawn_with_retry(&mut cmd).unwrap();
    closer.join().unwrap();
    assert!(child.wait().await.unwrap().success());
    fs::remove_dir_all(home).unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn spawn_returns_executable_busy_after_retry_limit() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let home = temp_home("spawn-still-busy");
    let bin = home.join("fake-agent");
    let mut writer = fs::File::create(&bin).unwrap();
    writer.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let err = spawn_with_retry(&mut Command::new(&bin)).unwrap_err();
    assert_eq!(err.raw_os_error(), Some(26));
    drop(writer);
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn spawn_preserves_other_errors() {
    let home = temp_home("spawn-missing");
    let err = spawn_with_retry(&mut Command::new(home.join("missing"))).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn done_keeps_process_alive_and_dissolve_stops_it_without_touching_history() {
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let home = temp_home(&format!("dissolve-process-{agent:?}"));
        fs::create_dir_all(&home).unwrap();
        let transcript = home.join("saved.jsonl");
        let original = b"{\"role\":\"assistant\",\"text\":\"saved history\"}\n";
        fs::write(&transcript, original).unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        let mut child = Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        mgr.state.lock().unwrap().active.insert(
            "saved".into(),
            ActiveSlot::Running(ActiveProcess {
                options: SessionOptions::default(),
                pid,
                cwd: None,
                source_path: transcript.clone(),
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
        mgr.archive_session(
            &mgr.out_tx,
            "saved".into(),
            agent,
            transcript.to_string_lossy().into(),
            false,
        )
        .await;
        assert!(child.try_wait().unwrap().is_none());
        assert!(mgr.active_session_ids().contains("saved"));
        assert!(!ArchiveStore::load(&home).archived["saved"].kill_process);
        mgr.archive_session(
            &mgr.out_tx,
            "saved".into(),
            agent,
            transcript.to_string_lossy().into(),
            true,
        )
        .await;
        assert!(!mgr.active_session_ids().contains("saved"));
        assert!(!child.wait().await.unwrap().success());
        let saved = ArchiveStore::load(&home);
        assert!(saved.archived["saved"].kill_process);
        assert_eq!(
            saved.archived["saved"].source_path.as_deref(),
            transcript.to_str()
        );
        assert_eq!(fs::read(&transcript).unwrap(), original);
        mgr.unarchive_session(&mgr.out_tx, "saved".into());
        assert!(!ArchiveStore::load(&home).is_archived("saved"));
        assert_eq!(fs::read(&transcript).unwrap(), original);
        let _ = fs::remove_dir_all(&home);
    }
}

#[tokio::test]
async fn rename_archive_unarchive_preserves_jsonl_and_validates_title() {
    let home = temp_home("lifecycle");
    let transcript = home.join(".claude/projects/demo/s1.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let original_body =
        r#"{"type":"user","uuid":"u1","message":{"content":"hello"}}"#.to_string() + "\n";
    fs::write(&transcript, &original_body).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);

    // Blank title rejected
    mgr.rename_session(
        &mgr.out_tx,
        "s1".into(),
        AgentKind::Claude,
        transcript.to_string_lossy().into(),
        "   \n\t ".into(),
    );
    match rx.recv().await.unwrap() {
        ServerEvent::Error { code, .. } => assert_eq!(code, "invalid_title"),
        other => panic!("expected invalid_title error, got {other:?}"),
    }

    // >63 chars capped to 63 and persisted atomically
    let long_title = format!("  {}  ", "A".repeat(80));
    mgr.rename_session(
        &mgr.out_tx,
        "s1".into(),
        AgentKind::Claude,
        transcript.to_string_lossy().into(),
        long_title,
    );
    match rx.recv().await.unwrap() {
        ServerEvent::SessionUpdated { session } => {
            assert_eq!(session.title.chars().count(), MAX_SESSION_TITLE_CHARS);
            assert_eq!(session.title, "A".repeat(MAX_SESSION_TITLE_CHARS));
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }

    // The rename mirrors the capped title into the Claude transcript, so archive is
    // measured against what the rename left behind.
    let renamed_body = fs::read_to_string(&transcript).unwrap();
    assert!(
        renamed_body.starts_with(&original_body),
        "a rename appends and never rewrites: {renamed_body}"
    );
    assert!(
        renamed_body.contains("custom-title")
            && renamed_body.contains(&"A".repeat(MAX_SESSION_TITLE_CHARS)),
        "the capped title must be mirrored into the transcript: {renamed_body}"
    );

    // Archive preserves transcript untouched
    mgr.archive_session(
        &mgr.out_tx,
        "s1".into(),
        AgentKind::Claude,
        transcript.to_string_lossy().into(),
        false,
    )
    .await;
    match rx.recv().await.unwrap() {
        ServerEvent::SessionArchived {
            session_id,
            archived,
        } => {
            assert_eq!(session_id, "s1");
            assert!(archived);
        }
        other => panic!("expected SessionArchived, got {other:?}"),
    }
    assert_eq!(fs::read_to_string(&transcript).unwrap(), renamed_body);
    assert!(ArchiveStore::load(&home).is_archived("s1"));

    // Unarchive clears flag
    mgr.unarchive_session(&mgr.out_tx, "s1".into());
    match rx.recv().await.unwrap() {
        ServerEvent::SessionArchived {
            session_id,
            archived,
        } => {
            assert_eq!(session_id, "s1");
            assert!(!archived);
        }
        other => panic!("expected SessionArchived(false), got {other:?}"),
    }
    assert!(!ArchiveStore::load(&home).is_archived("s1"));
    assert_eq!(
        MetadataStore::load(&home).get("s1").unwrap().archived,
        Some(false)
    );

    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn spawn_session_validates_cwd_and_creates_agy_history() {
    let home = temp_home("spawn");
    let workdir = home.join("project");
    fs::create_dir_all(&workdir).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);

    // Reject '..' and nonexistent dir
    mgr.spawn_session(
        &mgr.out_tx,
        AgentKind::Antigravity,
        "/tmp/../etc".into(),
        None,
        None,
        None,
    )
    .await;
    match rx.recv().await.unwrap() {
        ServerEvent::Error { code, .. } => assert_eq!(code, "invalid_cwd"),
        other => panic!("expected invalid_cwd, got {other:?}"),
    }

    mgr.spawn_session(
        &mgr.out_tx,
        AgentKind::Antigravity,
        home.join("does-not-exist").to_string_lossy().into(),
        None,
        None,
        None,
    )
    .await;
    match rx.recv().await.unwrap() {
        ServerEvent::Error { code, .. } => assert_eq!(code, "invalid_cwd"),
        other => panic!("expected invalid_cwd, got {other:?}"),
    }

    // Valid spawn without initial_prompt creates daemon-owned history file
    mgr.spawn_session(
        &mgr.out_tx,
        AgentKind::Antigravity,
        workdir.to_string_lossy().into(),
        Some("My Agy Chat".into()),
        None,
        None,
    )
    .await;
    match rx.recv().await.unwrap() {
        ServerEvent::SessionSpawned { session } => {
            assert_eq!(session.agent, AgentKind::Antigravity);
            assert_eq!(session.title, "My Agy Chat");
            assert!(!session.working);
            assert!(Path::new(&session.source_path).is_file());
            assert!(
                Path::new(&session.source_path).starts_with(home.join(".multibot").join("history"))
            );
        }
        other => panic!("expected SessionSpawned, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn interrupt_unowned_returns_false_and_real_child_receives_sigint() {
    let home = temp_home("interrupt");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);

    // Unowned session returns ok: false cleanly
    mgr.interrupt_session("unowned-1".into(), AgentKind::Claude)
        .await;
    match rx.recv().await.unwrap() {
        ServerEvent::SessionInterrupted {
            session_id,
            ok,
            detail,
        } => {
            assert_eq!(session_id, "unowned-1");
            assert!(!ok);
            assert!(detail.contains("no active"));
        }
        other => panic!("expected SessionInterrupted, got {other:?}"),
    }

    // Track a real `/bin/sleep 30` child and verify real SIGINT interrupts it!
    let child = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let prepared = mgr
        .prepare_dispatch(
            &mut mgr.state.lock().unwrap(),
            "live-sleep",
            AgentKind::Claude,
            None,
        )
        .unwrap();
    let PreparedDispatch::Launch { token, .. } = prepared else {
        panic!("expected reservation")
    };
    mgr.register_one_shot_child(
        "live-sleep".into(),
        AgentKind::Claude,
        None,
        home.join("live.jsonl"),
        child,
        token,
    )
    .unwrap();
    assert!(mgr.is_session_busy("live-sleep"));

    // A normal send queues while busy; steering would interrupt the child immediately.
    let (_, q1_id) = mgr
        .send_prompt(
            "live-sleep",
            AgentKind::Claude,
            None,
            "first queued",
            None,
            None,
        )
        .await
        .unwrap();
    let q1_id = q1_id.expect("normal send must queue behind the active turn");

    mgr.cancel_queued_prompt("live-sleep".into(), q1_id.clone());
    match rx.recv().await.unwrap() {
        ServerEvent::PromptStatus {
            message_id, status, ..
        } => {
            assert_eq!(message_id, q1_id);
            assert_eq!(status, "cancelled");
        }
        other => panic!("expected PromptStatus(cancelled), got {other:?}"),
    }

    // Cancelling missing prompt yields not_found
    mgr.cancel_queued_prompt("live-sleep".into(), "missing-id".into());
    match rx.recv().await.unwrap() {
        ServerEvent::PromptStatus { status, .. } => assert_eq!(status, "not_found"),
        other => panic!("expected PromptStatus(not_found), got {other:?}"),
    }

    // Interrupt real child with SIGINT
    tokio::time::timeout(Duration::from_secs(2), async {
        mgr.interrupt_session("live-sleep".into(), AgentKind::Claude)
            .await;
        loop {
            match rx.recv().await.unwrap() {
                ServerEvent::SessionInterrupted {
                    session_id,
                    ok,
                    detail,
                } => {
                    assert_eq!(session_id, "live-sleep");
                    assert!(ok);
                    assert_eq!(detail, "Stopped chat");
                    break;
                }
                // The child reaper may publish completion before the interrupt reply.
                ServerEvent::SessionUpdated { .. }
                | ServerEvent::HistoryAppend { .. }
                | ServerEvent::PromptStatus { .. } => {}
                other => panic!("expected SessionInterrupted(ok), got {other:?}"),
            }
        }
    })
    .await
    .expect("SessionInterrupted(ok) did not arrive within 2s");

    tokio::time::timeout(Duration::from_secs(2), async {
        while mgr.is_session_busy("live-sleep") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("interrupted child was not reaped within 2s");
    assert!(!mgr.is_session_busy("live-sleep"));

    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn interrupted_process_closes_stdin_and_force_prompt_resumes_first() {
    for agent in [AgentKind::Antigravity, AgentKind::Claude] {
        let home = temp_home("force-after-interrupt");
        let (bin, log) = fake_agy(&home);
        let (tx, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(bin));
        // Keep reaping under test control, so SendPrompt always races the old child.
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id().unwrap();
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
        mgr.state.lock().unwrap().active.insert(
            "force-resume".into(),
            ActiveSlot::Running(ActiveProcess {
                options: SessionOptions::default(),
                pid,
                cwd: Some(home.to_string_lossy().into()),
                source_path: hosted_history_path(&home, "force-resume"),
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
        assert!(mgr.session_accepts_live_stdin("force-resume"));
        mgr.state
            .lock()
            .unwrap()
            .queues
            .entry("force-resume".into())
            .or_default()
            .push_back(QueuedPrompt {
                forcing: false,
                acp_retried: false,
                room: None,
                message_id: "older".into(),
                agent,
                cwd: None,
                text: "older queued prompt".into(),
                options: None,
            });
        mgr.interrupt_session("force-resume".into(), agent).await;
        assert!(!mgr.session_accepts_live_stdin("force-resume"));
        assert_eq!(stdin_rx.recv().await, None, "interrupted stdin must close");
        let result = mgr
            .send_prompt(
                "force-resume",
                agent,
                home.to_str(),
                "force this first",
                None,
                None,
            )
            .await
            .unwrap();
        {
            assert_eq!(result.0, "queued behind active turn");
            assert!(result.1.is_some());
            let mut state = mgr.state.lock().unwrap();
            assert_eq!(state.queues["force-resume"][0].text, "force this first");
            assert_eq!(state.queues["force-resume"][1].text, "older queued prompt");
            assert!(state.active["force-resume"].running().unwrap().interrupted);
            // Even a late turn-end must not permit queue draining before exit.
            state
                .active
                .get_mut("force-resume")
                .unwrap()
                .running_mut()
                .unwrap()
                .busy = false;
        }
        mgr.drain_next_queued("force-resume");
        assert_eq!(mgr.state.lock().unwrap().queues["force-resume"].len(), 2);
        tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .unwrap()
            .unwrap();
        mgr.on_process_exit("force-resume", pid);
        assert!(
            wait_for_log_line(&log, "STDIN ")
                .await
                .contains("force this first")
        );
        if let Some(active) = mgr
            .state
            .lock()
            .unwrap()
            .active
            .get("force-resume")
            .and_then(ActiveSlot::running)
        {
            assert_ne!(active.pid, pid);
            assert!(!active.interrupted);
        }
        mgr.archive_session(&mgr.out_tx, "force-resume".into(), agent, "".into(), true)
            .await;
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn spawn_session_antigravity_failure_cleans_up_orphaned_history_file() {
    let home = temp_home("agy-rollback");
    let workdir = home.join("project");
    fs::create_dir_all(&workdir).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(home.join("nonexistent-agy-binary")));

    mgr.spawn_session(
        &mgr.out_tx,
        AgentKind::Antigravity,
        workdir.to_string_lossy().into(),
        Some("ShouldRollback".into()),
        Some("hello".into()),
        None,
    )
    .await;

    match rx.recv().await.unwrap() {
        ServerEvent::Error { code, .. } => assert_eq!(code, "spawn_failed"),
        other => panic!("expected spawn_failed error, got {other:?}"),
    }

    // Verify ZERO orphaned .history.jsonl files and ZERO leaked sessions in ListSessions
    let hist_dir = home.join(".multibot/history");
    if hist_dir.is_dir() {
        let remaining: Vec<_> = fs::read_dir(&hist_dir).unwrap().flatten().collect();
        assert!(
            remaining.is_empty(),
            "failed Antigravity spawn leaked history files: {remaining:?}"
        );
    }
    assert!(MetadataStore::load(&home).sessions.is_empty());
    assert!(crate::providers::discover_all_sessions(&home, 10).is_empty());

    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn session_shutdown_terminates_only_owned_idle_hosts() {
    let home = temp_home("session-shutdown");
    let (out, _) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    let mut idle = Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut busy = Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut one_shot = Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (stdin_tx, _stdin_rx) = mpsc::unbounded_channel();
    for (id, child, is_busy, stdin) in [
        ("idle", &idle, false, Some(stdin_tx.clone())),
        ("busy", &busy, true, Some(stdin_tx)),
        ("one-shot", &one_shot, false, None),
    ] {
        mgr.state.lock().unwrap().active.insert(
            id.into(),
            ActiveSlot::Running(ActiveProcess {
                options: Default::default(),
                pid: child.id().unwrap(),
                cwd: None,
                source_path: home.join(id),
                stdin_tx: stdin,
                busy: is_busy,
                awaiting_result: false,
                interrupted: false,
                acp: false,
                cancelling: None,
                idle_since: None,
                prompt_delivered: true,
            }),
        );
    }
    mgr.shutdown_idle_hosts();
    let status = tokio::time::timeout(Duration::from_secs(5), idle.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success());
    assert!(busy.try_wait().unwrap().is_none());
    assert!(one_shot.try_wait().unwrap().is_none());
    assert!(!mgr.connected_session_ids().contains("idle"));
    assert_eq!(mgr.connected_session_ids().len(), 2);
    busy.kill().await.unwrap();
    one_shot.kill().await.unwrap();
    fs::remove_dir_all(home).unwrap();
}
