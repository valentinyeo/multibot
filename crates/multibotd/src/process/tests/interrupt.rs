use super::*;
use std::os::unix::process::ExitStatusExt;

async fn stuck_chat(signals: &str, expected_signal: i32) {
    let home = temp_home("stop-escalation");
    let ready = home.join("ready");
    let mut child = Command::new("sh")
        .args([
            "-c",
            &format!(
                "trap '' {signals}; echo ready > '{}'; exec sleep 60",
                ready.display()
            ),
        ])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_log_line(&ready, "ready").await;
    let pid = child.id().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some("/bin/true".into()));
    mgr.state.lock().unwrap().active.insert(
        "stuck".into(),
        ActiveSlot::Running(ActiveProcess {
            options: SessionOptions::default(),
            pid,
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
    let (_, queued) = mgr
        .send_prompt("stuck", AgentKind::Claude, None, "next", None, None)
        .await
        .unwrap();
    assert!(queued.is_some());
    tokio::time::timeout(Duration::from_secs(2), async {
        let event = mgr
            .interrupt_session("stuck".into(), AgentKind::Claude)
            .await;
        assert!(matches!(
            event,
            ServerEvent::SessionInterrupted { ok: true, .. }
        ));
        let status = child.wait().await.unwrap();
        assert_eq!(status.signal(), Some(expected_signal));
        let mut idle = false;
        let mut sent = false;
        while !idle || !sent {
            match rx.recv().await.unwrap() {
                ServerEvent::HistoryAppend {
                    session_id,
                    working: Some(false),
                    ..
                } if session_id == "stuck" => idle = true,
                ServerEvent::PromptStatus {
                    message_id, status, ..
                } if Some(&message_id) == queued.as_ref() && status == "sent" => sent = true,
                _ => {}
            }
        }
        while mgr.is_session_busy("stuck") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Stop must kill the agent and drain the queue within two seconds");
    assert!(!mgr.state.lock().unwrap().active.contains_key("stuck"));
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn stop_escalates_ignored_sigint_to_sigterm_and_frees_session() {
    stuck_chat("INT", libc::SIGTERM).await;
}

#[tokio::test]
async fn stop_escalates_ignored_sigint_and_sigterm_to_sigkill_and_frees_session() {
    stuck_chat("INT TERM", libc::SIGKILL).await;
}

#[cfg(target_os = "linux")]
async fn detached_worker(home: &Path, session: &str, name: &str) -> Child {
    let ready = home.join(format!("{name}-ready"));
    // Keep argv[0] recognizable as a runtime after exec while avoiding any real agent.
    let mut cmd = Command::new("bash");
    cmd.args([
        "-c",
        &format!(
            "exec -a hax bash -c \"trap '' INT TERM; sleep 60 & echo ready \\$! > '{}'; wait\"",
            ready.display()
        ),
    ]);
    cmd.env("MULTIBOT_SESSION_ID", session).kill_on_drop(true);
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn().unwrap();
    wait_for_log_line(&ready, "ready").await;
    // The ready marker precedes exec, so wait for the actual runtime argv as well.
    tokio::time::timeout(Duration::from_secs(5), async {
        while !crate::subworkers::read_proc_snapshot()
            .iter()
            .any(|p| p.pid == child.id().unwrap() && p.cmdline.starts_with("hax\0"))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    child
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_idle_session_kills_only_its_workers_and_reports_count() {
    let home = temp_home("stop-workers-idle");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let mut worker = detached_worker(&home, "idle-owner", "worker").await;
    let mut other = detached_worker(&home, "other-owner", "other").await;
    let event = mgr
        .interrupt_session("idle-owner".into(), AgentKind::Antigravity)
        .await;
    assert!(
        matches!(event, ServerEvent::SessionInterrupted { ok: true, detail, .. } if detail == "Stopped 1 subworkers")
    );
    let status = tokio::time::timeout(Duration::from_secs(2), worker.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    let descendant: u32 = fs::read_to_string(home.join("worker-ready"))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        !crate::subworkers::read_proc_snapshot()
            .iter()
            .any(|p| p.pid == descendant)
    );
    assert!(other.try_wait().unwrap().is_none());
    unsafe {
        libc::kill(-(other.id().unwrap() as libc::pid_t), libc::SIGKILL);
    }
    other.wait().await.unwrap();
    fs::remove_dir_all(home).unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn first_stop_leaves_workers_and_repeat_stop_kills_them() {
    let home = temp_home("stop-workers-repeat");
    let ready = home.join("chat-ready");
    let mut chat = Command::new("sh")
        .args([
            "-c",
            &format!(
                "trap '' INT TERM; echo ready > '{}'; exec sleep 60",
                ready.display()
            ),
        ])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    wait_for_log_line(&ready, "ready").await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.state.lock().unwrap().active.insert(
        "owner".into(),
        ActiveSlot::Running(ActiveProcess {
            options: SessionOptions::default(),
            pid: chat.id().unwrap(),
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
    let mut worker = detached_worker(&home, "owner", "worker").await;
    let event = mgr
        .interrupt_session("owner".into(), AgentKind::Antigravity)
        .await;
    assert!(
        matches!(event, ServerEvent::SessionInterrupted { ok: true, detail, .. } if detail == "Stopped chat (press Stop again to stop 1 subworkers)")
    );
    assert!(worker.try_wait().unwrap().is_none());
    let event = mgr
        .interrupt_session("owner".into(), AgentKind::Antigravity)
        .await;
    assert!(
        matches!(event, ServerEvent::SessionInterrupted { ok: true, detail, .. } if detail == "Stopped chat and 1 subworkers")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        assert_eq!(worker.wait().await.unwrap().signal(), Some(libc::SIGKILL));
        assert_eq!(chat.wait().await.unwrap().signal(), Some(libc::SIGKILL));
        while mgr.is_session_busy("owner") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    fs::remove_dir_all(home).unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_recovers_orphaned_agy_by_conversation_or_environment() {
    for by_env in [false, true] {
        let home = temp_home("stop-orphan");
        let ready = home.join("ready");
        let flags = if by_env {
            "--input-format stream-json"
        } else {
            "--conversation orphan"
        };
        let code = format!(
            "import signal,time; signal.signal(signal.SIGINT,signal.SIG_IGN); signal.signal(signal.SIGTERM,signal.SIG_IGN); open('{}','w').write('ready'); time.sleep(60)",
            ready.display()
        );
        let mut child = Command::new("bash")
            .args(["-c", &format!("exec -a agy python3 -c \"{code}\" {flags}")])
            .env(
                "MULTIBOT_SESSION_ID",
                if by_env { "orphan" } else { "unrelated" },
            )
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        wait_for_log_line(&ready, "ready").await;
        let (tx, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        assert!(
            matches!(mgr.interrupt_session("orphan".into(), AgentKind::Antigravity).await, ServerEvent::SessionInterrupted { ok: true, detail, .. } if detail == "Stopped chat")
        );
        let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn stop_stream_json_dispatch_closes_stdin_and_releases_the_hosted_slot() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("stop-stream-dispatch");
    let bin = home.join("fake-agy");
    let ready = home.join("ready");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\ntrap '' INT TERM\nread -r prompt\necho ready > '{}'\nexec sleep 60\n",
            ready.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    mgr.set_test_agy_acp(Some(false));
    mgr.send_prompt(
        "stream-stop",
        AgentKind::Antigravity,
        home.to_str(),
        "hold",
        None,
        None,
    )
    .await
    .unwrap();
    wait_for_log_line(&ready, "ready").await;
    tokio::time::timeout(Duration::from_secs(2), async {
        assert!(matches!(
            mgr.interrupt_session("stream-stop".into(), AgentKind::Antigravity)
                .await,
            ServerEvent::SessionInterrupted { ok: true, .. }
        ));
        assert!(!mgr.session_accepts_live_stdin("stream-stop"));
        while mgr.is_session_busy("stream-stop") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!mgr.state.lock().unwrap().active.contains_key("stream-stop"));
    fs::remove_dir_all(home).unwrap();
}
