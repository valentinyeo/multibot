use super::*;
use crate::process::watchdog::classify_auth_or_quota_failure;
use multibot_proto::EscalationSignal;

#[test]
fn auth_quota_classifier_covers_provider_failures_without_matching_normal_output() {
    for text in [
        "OAuth token expired",
        "AUTH EXPIRED",
        "invalid token",
        "401 Unauthorized",
        "authentication_error",
        "invalid_grant",
        "Please login",
        "please log in",
        "Re-authenticate",
        "Weekly quota exhausted",
        "Usage limit reached",
        "rate limit",
        "rate_limit_exceeded",
        "HTTP 429",
        "You've hit your limit",
        "quota exceeded",
        "insufficient_quota",
        "Credit balance is too low",
        "Billing account disabled",
        "RESOURCE_EXHAUSTED",
    ] {
        assert!(classify_auth_or_quota_failure(text).is_some(), "{text}");
    }
    for text in [
        "Completed successfully",
        "connection refused",
        "1429 files",
        "1401 tokens",
    ] {
        assert_eq!(classify_auth_or_quota_failure(text), None, "{text}");
    }
}

fn running(mgr: &ProcessManager, pid: u32) {
    let mut state = mgr.state.lock().unwrap();
    state
        .watchdogs
        .entry("s".into())
        .or_default()
        .completed_turn = None;
    state.active.insert(
        "s".into(),
        ActiveSlot::Running(ActiveProcess {
            options: SessionOptions::default(),
            pid,
            cwd: None,
            source_path: PathBuf::new(),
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
}

fn summary(mgr: &ProcessManager) -> SessionSummary {
    let (tx, mut rx) = mpsc::unbounded_channel();
    mgr.send_sessions_with_permissions(
        &tx,
        vec![SessionSummary {
            id: "s".into(),
            ..Default::default()
        }],
    );
    let ServerEvent::Sessions { mut sessions } = rx.try_recv().unwrap() else {
        panic!("missing sessions")
    };
    sessions.remove(0)
}

#[test]
fn session_updated_preserves_cached_subworkers_and_board_pulse() {
    let home = temp_home("telemetry-cache");
    let (tx, _) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let subworker = multibot_proto::SubworkerInfo {
        pid: 42,
        label: "HTPR-10559".into(),
        ticket: Some("HTPR-10559".into()),
        ..Default::default()
    };
    let pulse = multibot_proto::BoardPulse {
        board: "board-1".into(),
        open: 3,
        ..Default::default()
    };
    let (reply, mut listed) = mpsc::unbounded_channel();
    mgr.send_sessions_with_permissions(
        &reply,
        vec![SessionSummary {
            id: "s".into(),
            subworkers: vec![subworker.clone()],
            board_pulse: Some(pulse.clone()),
            ..Default::default()
        }],
    );
    assert!(matches!(listed.try_recv().unwrap(), ServerEvent::Sessions { .. }));

    let (reply, mut updated) = mpsc::unbounded_channel();
    mgr.send_session_updated(
        &reply,
        SessionSummary {
            id: "s".into(),
            ..Default::default()
        },
    );
    match updated.try_recv().unwrap() {
        ServerEvent::SessionUpdated { session } => {
            assert_eq!(session.subworkers, vec![subworker]);
            assert_eq!(session.board_pulse, Some(pulse));
        }
        _ => panic!("expected session updated"),
    }

    // Pruning removed sessions keeps the telemetry cache bounded.
    let (reply, _) = mpsc::unbounded_channel();
    mgr.send_sessions_with_permissions(&reply, Vec::new());
    assert!(mgr.state.lock().unwrap().cached_telemetry.is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn two_distinct_turn_failures_latch_and_success_clears_without_double_counting_exit() {
    let home = temp_home("watchdog");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    running(&mgr, 11);
    mgr.record_turn_outcome("s", 11, false, "OAuth expired");
    mgr.record_turn_outcome("s", 11, false, "OAuth expired");
    assert_eq!(
        mgr.state.lock().unwrap().watchdogs["s"].consecutive_auth_quota_failures,
        1
    );
    assert!(summary(&mgr).blocked_reason.is_none());
    running(&mgr, 12);
    mgr.record_turn_outcome("s", 12, false, "insufficient_quota");
    let blocked = summary(&mgr);
    assert!(
        blocked
            .blocked_reason
            .as_deref()
            .unwrap()
            .starts_with("Paused after 2 auth/quota failures:")
    );
    assert!(blocked.needs_attention);
    assert_eq!(blocked.escalation, Some(EscalationSignal::Notify));
    assert_eq!(blocked.last_assistant_preview, blocked.blocked_reason);
    assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|event| matches!(event, ServerEvent::SessionUpdated { session } if session.blocked_reason.is_some() && session.needs_attention && session.escalation == Some(EscalationSignal::Notify))));
    // A delayed disk summary cannot clear the latch.
    let (tx, mut rx) = mpsc::unbounded_channel();
    mgr.send_session_updated(
        &tx,
        SessionSummary {
            id: "s".into(),
            ..Default::default()
        },
    );
    assert!(
        matches!(rx.try_recv().unwrap(), ServerEvent::SessionUpdated { session } if session.blocked_reason.is_some())
    );
    running(&mgr, 13);
    mgr.record_turn_outcome("s", 13, true, "");
    let cleared = summary(&mgr);
    assert!(cleared.blocked_reason.is_none());
    assert!(!cleared.needs_attention);
    assert_eq!(cleared.escalation, None);
    assert_eq!(
        mgr.state.lock().unwrap().watchdogs["s"].consecutive_auth_quota_failures,
        0
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn unrelated_failure_breaks_the_consecutive_streak_and_old_processes_are_ignored() {
    let home = temp_home("watchdog-streak");
    let (tx, _) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    for (pid, text) in [(1, "401"), (2, "connection refused"), (3, "429")] {
        running(&mgr, pid);
        mgr.record_turn_outcome("s", pid, false, text);
    }
    mgr.record_turn_outcome("s", 1, false, "401");
    assert_eq!(
        mgr.state.lock().unwrap().watchdogs["s"].consecutive_auth_quota_failures,
        1
    );
    assert!(summary(&mgr).blocked_reason.is_none());
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn blocked_background_prompts_stay_queued_and_a_human_send_resets_the_watchdog() {
    let home = temp_home("watchdog-pause");
    let (tx, _) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    for pid in [1, 2] {
        running(&mgr, pid);
        mgr.record_turn_outcome("s", pid, false, "invalid_grant");
    }
    mgr.state.lock().unwrap().active.remove("s");
    let queued = mgr
        .send_background_prompt("s", AgentKind::Claude, None, "automated retry", None, None)
        .await
        .unwrap();
    assert!(queued.1.is_some());
    mgr.drain_next_queued("s");
    assert!(summary(&mgr).blocked_reason.is_some());
    assert_eq!(mgr.state.lock().unwrap().queues["s"].len(), 1);
    assert!(!mgr.state.lock().unwrap().active.contains_key("s"));
    // Keep the queue behind a live turn so this test never launches a real CLI.
    running(&mgr, 3);
    mgr.send_prompt("s", AgentKind::Claude, None, "login fixed", None, None)
        .await
        .unwrap();
    assert!(summary(&mgr).blocked_reason.is_none());
    assert_eq!(
        mgr.state.lock().unwrap().watchdogs["s"].consecutive_auth_quota_failures,
        0
    );
    assert_eq!(mgr.state.lock().unwrap().queues["s"].len(), 2);
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn claude_error_results_and_nonzero_exits_pause_after_two_turns_not_one() {
    use std::os::unix::fs::PermissionsExt;
    for exit_code in [0, 1] {
        let home = temp_home("watchdog-claude");
        let bin = home.join("fake-claude");
        let release = home.join("release");
        let attempts = home.join("attempts");
        fs::write(
            &bin,
            format!(
                r##"#!/usr/bin/env python3
import json, pathlib, sys, time
json.loads(sys.stdin.readline())
with open({attempts:?}, 'a') as log:
    log.write('attempt\n')
while not pathlib.Path({release:?}).exists():
    time.sleep(0.01)
print('{{"type":"result","is_error":true,"result":"OAuth token expired"}}', flush=True)
sys.exit({exit_code})
"##,
                attempts = attempts.to_str().unwrap(),
                release = release.to_str().unwrap()
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(bin));
        mgr.send_prompt("s", AgentKind::Claude, home.to_str(), "start", None, None)
            .await
            .unwrap();
        for _ in 0..3 {
            mgr.send_background_prompt("s", AgentKind::Claude, home.to_str(), "retry", None, None)
                .await
                .unwrap();
        }
        fs::write(&release, "go").unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = rx.recv().await {
                if matches!(event, ServerEvent::SessionUpdated { session } if session.blocked_reason.is_some()) {
                    break;
                }
            }
            while mgr.is_session_busy("s") { tokio::task::yield_now().await; }
        }).await.expect("watchdog did not pause");
        assert_eq!(fs::read_to_string(attempts).unwrap().lines().count(), 2);
        assert_eq!(mgr.state.lock().unwrap().queues["s"].len(), 2);
        assert!(summary(&mgr).blocked_reason.is_some());
        mgr.stop_session("s").await;
        fs::remove_dir_all(home).unwrap();
    }
}
