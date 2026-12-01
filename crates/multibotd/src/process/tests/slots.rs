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
        if steer {
            assert!(
                matches!(mgr.steer_session("race".into(), AgentKind::Claude, None, "second".into(), None).await,
                ServerEvent::PromptStatus { status, .. } if status == "queued")
            );
        } else {
            assert!(
                mgr.send_prompt("race", AgentKind::Claude, None, "second", None, None)
                    .await
                    .unwrap()
                    .1
                    .is_some()
            );
        }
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
        fs::remove_dir_all(home).unwrap();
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
        fs::remove_dir_all(home).unwrap();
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
        fs::remove_dir_all(home).unwrap();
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
    fs::remove_dir_all(home).unwrap();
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
    fs::remove_dir_all(home).unwrap();
}
