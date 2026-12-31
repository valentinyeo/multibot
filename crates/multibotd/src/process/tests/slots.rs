use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::Barrier;

fn pause_launch(mgr: &ProcessManager) -> (Arc<Barrier>, Arc<Barrier>) {
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let (e, r) = (entered.clone(), release.clone());
    *mgr.test_launch_hook.lock().unwrap() = Some(Box::new(move || {
        e.wait();
        r.wait();
    }));
    (entered, release)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_send_and_steer_reserve_one_launch_and_drain_sequentially() {
    for steer in [false, true] {
        let home = temp_home("atomic-slots");
        let marker = home.join("invocations");
        let release_child = home.join("release-child");
        let bin = home.join("agent");
        fs::write(&bin, format!(
            "#!/bin/sh\nprintf 'start %s\\n' \"$$\" >> '{}'\nwhile [ ! -f '{}' ]; do sleep 0.01; done\nprintf 'end %s\\n' \"$$\" >> '{}'\n",
            marker.display(), release_child.display(), marker.display()
        )).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let (out, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), out);
        mgr.set_test_bin_override(Some(bin));
        let (entered, release) = pause_launch(&mgr);
        let first_mgr = mgr.clone();
        let first = tokio::spawn(async move {
            if steer {
                let event = first_mgr
                    .steer_session("race".into(), AgentKind::Claude, None, "first".into(), None)
                    .await;
                assert!(
                    matches!(event, ServerEvent::PromptStatus { status, .. } if status == "sent")
                );
            } else {
                assert!(
                    first_mgr
                        .send_prompt("race", AgentKind::Claude, None, "first", None, None)
                        .await
                        .unwrap()
                        .1
                        .is_none()
                );
            }
        });
        entered.wait();
        assert!(mgr.active_session_ids().contains("race"));
        assert!(mgr.connected_session_ids().contains("race"));
        assert!(mgr.is_session_busy("race"));
        assert!(!mgr.session_accepts_live_stdin("race"));
        assert!(!mgr.active_session_pids().contains_key("race"));
        mgr.shutdown_idle_hosts();
        assert!(
            mgr.send_prompt("race", AgentKind::Claude, None, "second", None, None)
                .await
                .unwrap()
                .1
                .is_some()
        );
        assert_eq!(mgr.state.lock().unwrap().queues["race"].len(), 1);
        release.wait();
        first.await.unwrap();
        wait_for_log_line(&marker, "start").await;
        assert_eq!(fs::read_to_string(&marker).unwrap().lines().count(), 1);
        fs::write(release_child, "go").unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while mgr.connected_session_ids().contains("race") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let log = fs::read_to_string(marker).unwrap();
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 4, "{log}");
        assert!(lines[0].starts_with("start "));
        assert_eq!(lines[1], lines[0].replacen("start", "end", 1));
        assert!(lines[2].starts_with("start "));
        assert_eq!(lines[3], lines[2].replacen("start", "end", 1));
        remove_home_when_idle(mgr, home).await;
    }
}

#[tokio::test]
async fn failed_interrupt_drains_queued_prompts_for_zero_and_dead_pids() {
    for pid in [0, u32::MAX / 2] {
        let home = temp_home("interrupt-drain");
        let (out, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), out);
        mgr.set_test_bin_override(Some("/bin/true".into()));
        mgr.state.lock().unwrap().active.insert(
            "dead".into(),
            ActiveSlot::Running(ActiveProcess {
                options: SessionOptions::default(),
                pid,
                cwd: None,
                source_path: home.join("dead.jsonl"),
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
            .send_prompt("dead", AgentKind::Claude, None, "queued", None, None)
            .await
            .unwrap();
        assert!(queued.is_some());
        assert!(matches!(
            mgr.interrupt_session("dead".into(), AgentKind::Claude)
                .await,
            ServerEvent::SessionInterrupted { ok: false, .. }
        ));
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = rx.recv().await {
                if matches!(event, ServerEvent::PromptStatus { message_id, status, .. } if Some(&message_id) == queued.as_ref() && status == "sent") {
                    return;
                }
            }
            panic!("queued prompt never dispatched");
        }).await.unwrap();
        assert!(!mgr.state.lock().unwrap().queues.contains_key("dead"));
        remove_home_when_idle(mgr, home).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_or_interrupting_starting_slot_kills_and_reaps_late_child() {
    for interrupt in [false, true] {
        let home = temp_home("cancel-launch");
        let (out, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), out);
        mgr.set_test_bin_override(Some("/bin/sleep".into()));
        let (entered, release) = pause_launch(&mgr);
        let first_mgr = mgr.clone();
        let first = tokio::spawn(async move {
            first_mgr
                .send_prompt("cancel", AgentKind::Claude, None, "first", None, None)
                .await
        });
        entered.wait();
        if interrupt {
            mgr.interrupt_session("cancel".into(), AgentKind::Claude)
                .await;
        } else {
            mgr.stop_session("cancel").await;
        }
        release.wait();
        assert_eq!(
            first.await.unwrap().unwrap_err().to_string(),
            "session stopped during launch"
        );
        assert!(!mgr.connected_session_ids().contains("cancel"));
        remove_home_when_idle(mgr, home).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_launch_releases_reservation_and_drains_next_prompt() {
    let home = temp_home("failed-launch-drain");
    let (out, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    mgr.set_test_bin_override(Some("/bin/true".into()));
    let (entered, release) = pause_launch(&mgr);
    let first_mgr = mgr.clone();
    let first = tokio::spawn(async move {
        first_mgr
            .send_prompt(
                "failure",
                AgentKind::Claude,
                Some("/nonexistent-multibot-w41"),
                "first",
                None,
                None,
            )
            .await
    });
    entered.wait();
    let (_, queued) = mgr
        .send_prompt("failure", AgentKind::Claude, None, "second", None, None)
        .await
        .unwrap();
    assert!(queued.is_some());
    release.wait();
    assert!(first.await.unwrap().is_err());
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, ServerEvent::PromptStatus { message_id, status, .. } if Some(&message_id) == queued.as_ref() && status == "sent") { return; }
        }
        panic!("queued prompt never dispatched");
    }).await.unwrap();
    remove_home_when_idle(mgr, home).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelled_promotion_reaps_child_without_removing_replacement_slot() {
    let home = temp_home("cancelled-promotion");
    let (out, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    let child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = child.id().unwrap();
    mgr.state
        .lock()
        .unwrap()
        .active
        .insert("cancel".into(), ActiveSlot::Starting { token: 2 });
    let result = mgr.promote_child(
        "cancel",
        AgentKind::Claude,
        1,
        ActiveProcess {
            options: SessionOptions::default(),
            pid,
            cwd: None,
            source_path: home.join("cancel.jsonl"),
            stdin_tx: None,
            busy: true,
            awaiting_result: false,
            interrupted: false,
            acp: false,
            cancelling: None,
            idle_since: None,
            prompt_delivered: true,
        },
        child,
    );
    assert_eq!(
        result.unwrap_err().to_string(),
        "session stopped during launch"
    );
    assert!(matches!(
        mgr.state.lock().unwrap().active.get("cancel"),
        Some(ActiveSlot::Starting { token: 2 })
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        while Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelled child must be killed and reaped");
    remove_home_when_idle(mgr, home).await;
}

/// Force Sends that land while the previous forced prompt is still launching wait for it: the
/// launch is never cancelled, and every prompt reaches the agent in the order it was sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consecutive_force_sends_during_starting_slot_never_drop_first_forced_prompt() {
    let home = temp_home("force-during-launch");
    let log = home.join("agy.log");
    let bin = home.join("agy");
    // `agy` stream-json: `init` at boot, then a `user_input` step once it read a prompt. A prompt
    // mentioning `hold` keeps its turn open until the process is stopped.
    fs::write(
        &bin,
        format!(
            r#"#!/bin/sh
printf 'ARGV\n' >> '{log}'
printf '{{"event":"init","conversation_id":"fake-conv"}}\n'
while IFS= read -r line; do
  printf 'STDIN %s\n' "$line" >> '{log}'
  printf '{{"event":"step_update","step_update":{{"step_type":"user_input","step_index":0,"state":"DONE","text":"ok"}}}}\n'
  case "$line" in *hold*) while :; do sleep 0.02; done ;; esac
  printf '{{"event":"step_update","step_update":{{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"reply"}}}}\n'
  printf '{{"event":"result","result":{{"status":"SUCCESS"}}}}\n'
done
"#,
            log = log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (out, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    mgr.set_test_bin_override(Some(bin));
    let sid = "force-during-launch";

    let (entered, release) = pause_launch(&mgr);
    let first_mgr = mgr.clone();
    let first = tokio::spawn(async move {
        first_mgr
            .steer_session(sid.into(), AgentKind::Antigravity, None, "hold alpha".into(), None)
            .await
    });
    entered.wait();
    let mut expected = Vec::new();
    for text in ["bravo", "charlie"] {
        match mgr
            .steer_session(sid.into(), AgentKind::Antigravity, None, text.into(), None)
            .await
        {
            ServerEvent::PromptStatus {
                message_id, status, ..
            } if status == "forcing" => expected.push(message_id),
            other => panic!("expected forcing, got {other:?}"),
        }
    }
    assert!(
        matches!(
            mgr.state.lock().unwrap().active.get(sid),
            Some(ActiveSlot::Starting { .. })
        ),
        "Force Send must not cancel the launch in flight"
    );
    release.wait();
    let ServerEvent::PromptStatus {
        message_id, status, detail, ..
    } = first.await.unwrap()
    else {
        panic!("expected prompt status");
    };
    assert_eq!(status, "sent", "{detail}");
    expected.insert(0, message_id);

    let mut sent = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        while sent.len() < 3 {
            match rx.recv().await.expect("prompt events") {
                ServerEvent::PromptStatus {
                    message_id,
                    status,
                    detail,
                    ..
                } => {
                    assert_ne!(status, "failed", "{detail}");
                    if status == "sent" {
                        sent.push(message_id);
                    }
                }
                ServerEvent::SessionInterrupted { .. } => panic!("Force Send announced Stop"),
                _ => {}
            }
        }
    })
    .await
    .expect("all three forced prompts dispatch");
    assert_eq!(sent, expected);
    wait_for_log_line(&log, "charlie").await;
    let body = fs::read_to_string(&log).unwrap();
    let at = |needle: &str| {
        body.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} missing from {body}"))
    };
    assert!(at("hold alpha") < at("bravo"), "{body}");
    assert!(at("bravo") < at("charlie"), "{body}");
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(home);
}
