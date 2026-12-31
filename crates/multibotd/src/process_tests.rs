use super::*;
use crate::providers::read_history_page;
use std::fs;
use std::sync::atomic::AtomicU64;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_home(tag: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("multibotd-proc-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
fn fake_agy(home: &Path) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("fake-agy");
    let log = home.join("fake-agy.log");
    let mut script = String::from("#!/bin/sh\n");
    script.push_str(&format!(
        "printf 'ARGV %s\\n' \"$*\" >> {}\n",
        log.display()
    ));
    // Echo the conversation the CLI was resumed on, like the real `agy` init event does.
    script.push_str("conv=fake-conv\n");
    script.push_str("while [ $# -gt 0 ]; do\n");
    script.push_str("  if [ \"$1\" = \"--conversation\" ]; then conv=\"$2\"; fi\n");
    script.push_str("  shift\n");
    script.push_str("done\n");
    script.push_str("printf '{\"event\":\"init\",\"conversation_id\":\"%s\"}\\n' \"$conv\"\n");
    script.push_str("while IFS= read -r line; do\n");
    script.push_str(&format!(
        "  printf 'STDIN %s\\n' \"$line\" >> {}\n",
        log.display()
    ));
    script.push_str(
            "  printf '{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"agent_response\",\"step_index\":1,\"state\":\"DONE\",\"text_delta\":\"reply\"}}\\n'\n",
        );
    script.push_str("  printf '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\"}}\\n'\n");
    script.push_str("done\n");
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

#[cfg(unix)]
struct GatedAgy {
    bin: PathBuf,
    log: PathBuf,
    release: PathBuf,
}

/// Fake `agy` that keeps its first turn open until `release` exists, the way the real CLI keeps
/// running background tasks before it emits `result`. Every stdin frame it actually reads is
/// logged, so a test can prove nothing was written early.
#[cfg(unix)]
fn fake_agy_gated(home: &Path) -> GatedAgy {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("fake-agy-gated");
    let log = home.join("fake-agy-gated.log");
    let release = home.join("fake-agy-release");
    let mut script = String::from("#!/bin/sh\n");
    script.push_str(&format!("log='{}'\n", log.display()));
    script.push_str(&format!("release='{}'\n", release.display()));
    script.push_str("printf 'ARGV %s\\n' \"$*\" >> \"$log\"\n");
    script.push_str("first=1\n");
    script.push_str("printf '{\"event\":\"init\",\"conversation_id\":\"fake-conv\"}\\n'\n");
    script.push_str("while IFS= read -r line; do\n");
    script.push_str("  printf 'STDIN %s\\n' \"$line\" >> \"$log\"\n");
    script.push_str("  printf '{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"agent_response\",\"step_index\":1,\"state\":\"DONE\",\"text_delta\":\"reply\"}}\\n'\n");
    script.push_str("  if [ \"$first\" = 1 ]; then\n");
    script.push_str("    first=0\n");
    script.push_str("    while [ ! -f \"$release\" ]; do sleep 0.02; done\n");
    script.push_str("  fi\n");
    script.push_str("  printf '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\"}}\\n'\n");
    script.push_str("done\n");
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    GatedAgy { bin, log, release }
}

/// Waits for the process that owns the log to write `needle`.
///
/// The child runs on its own process and its stdin writer is a task on this runtime, so the
/// wait has to yield. A busy machine can take a few seconds to schedule either one.
#[cfg(unix)]
async fn wait_for_log_line(log: &Path, needle: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let body = fs::read_to_string(log).unwrap_or_default();
        if let Some(line) = body.lines().find(|l| l.contains(needle)) {
            return line.to_string();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "never saw {needle:?} in {}: {:?}",
        log.display(),
        fs::read_to_string(log).unwrap_or_default()
    );
}

/// Deletes the test home once nothing can write to it any more.
///
/// The reaper frees the session slot and reports `working: false` before it saves the queue, so
/// an idle session can still recreate `.multibot/queues` under a running `remove_dir_all`. Every
/// task that writes to the home owns an `Arc` of the manager until it is done, so the last write
/// has landed once the test holds the only one.
#[cfg(unix)]
async fn remove_home_when_idle(mgr: Arc<ProcessManager>, home: PathBuf) {
    mgr.shutdown().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while Arc::strong_count(&mgr) > 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "{} references to the manager are still held; not removing {}",
            Arc::strong_count(&mgr) - 1,
            home.display()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fs::remove_dir_all(home).unwrap();
}

/// Waits until the `agy` host reports the reply landed with (`want_awaiting`)
/// or without (`!want_awaiting`) the turn still open for background work.
#[cfg(unix)]
async fn wait_for_running_flag(mgr: &Arc<ProcessManager>, session_id: &str, want_awaiting: bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let seen = {
            let guard = mgr.state.lock().unwrap();
            guard
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .map(|p| (p.busy, p.awaiting_result))
        };
        if let Some((busy, awaiting)) = seen
            && !busy
            && awaiting == want_awaiting
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{session_id} never reached awaiting_result == {want_awaiting}");
}

#[test]
fn live_work_excludes_idle_hosts_but_includes_turns_dispatches_and_queues() {
    let home = temp_home("live-work");
    let (out, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    assert!(!mgr.has_live_work());
    let (stdin_tx, _stdin_rx) = mpsc::unbounded_channel();
    mgr.state.lock().unwrap().active.insert(
        "persistent".into(),
        ActiveSlot::Running(ActiveProcess {
            options: SessionOptions::default(),
            pid: 0,
            cwd: None,
            source_path: home.join("persistent.jsonl"),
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
    assert!(
        !mgr.has_live_work(),
        "an idle persistent host is not a turn"
    );
    for (busy, awaiting_result, interrupted) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        {
            let mut state = mgr.state.lock().unwrap();
            let process = state
                .active
                .get_mut("persistent")
                .unwrap()
                .running_mut()
                .unwrap();
            process.busy = busy;
            process.awaiting_result = awaiting_result;
            process.interrupted = interrupted;
        }
        assert!(mgr.has_live_work());
    }
    {
        let mut state = mgr.state.lock().unwrap();
        state
            .active
            .get_mut("persistent")
            .unwrap()
            .running_mut()
            .unwrap()
            .interrupted = false;
        state
            .active
            .insert("starting".into(), ActiveSlot::Starting { token: 1 });
    }
    assert!(mgr.has_live_work(), "starting a turn prevents replacement");
    mgr.state.lock().unwrap().active.remove("starting");
    assert!(!mgr.has_live_work());

    let prompt = QueuedPrompt {
        forcing: false,
        acp_retried: false,
        message_id: "pending".into(),
        agent: AgentKind::Claude,
        cwd: None,
        text: "next turn".into(),
        options: None,
        room: None,
    };
    mgr.state
        .lock()
        .unwrap()
        .dispatching
        .insert("dispatch".into(), prompt.clone());
    assert!(mgr.has_live_work(), "a popped prompt is still live work");
    mgr.state.lock().unwrap().dispatching.clear();
    assert!(!mgr.has_live_work());
    mgr.state
        .lock()
        .unwrap()
        .queues
        .insert("queue".into(), VecDeque::new());
    assert!(!mgr.has_live_work(), "an empty queue is not live work");
    mgr.state
        .lock()
        .unwrap()
        .queues
        .get_mut("queue")
        .unwrap()
        .push_back(prompt);
    assert!(mgr.has_live_work(), "queued prompts prevent replacement");
    mgr.state.lock().unwrap().queues.clear();
    assert!(!mgr.has_live_work());
    fs::remove_dir_all(home).unwrap();
}

/// A turn that ends only when the test calls `on_process_exit` with pid 0.
fn running_turn(home: &Path) -> ActiveSlot {
    ActiveSlot::Running(ActiveProcess {
        options: SessionOptions::default(),
        pid: 0,
        cwd: None,
        source_path: home.join("running.jsonl"),
        stdin_tx: None,
        busy: true,
        awaiting_result: false,
        interrupted: false,
        acp: false,
        cancelling: None,
        idle_since: None,
        prompt_delivered: true,
    })
}

fn waiting_on_disk(home: &Path, session_id: &str) -> Vec<(String, bool)> {
    queue_store::load_all(home)
        .remove(session_id)
        .into_iter()
        .flatten()
        .map(|prompt| (prompt.text, prompt.forcing))
        .collect()
}

#[tokio::test]
async fn an_idle_retiring_hub_saves_prompts_for_the_next_one() {
    let home = temp_home("retire-idle");
    let (out, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    assert!(mgr.is_free_for_background_turn("idle"));
    mgr.begin_retiring();
    assert!(mgr.is_retiring());
    assert!(!mgr.is_free_for_background_turn("idle"));

    let (detail, queued) = mgr
        .send_prompt("idle", AgentKind::Claude, None, "normal", None, None)
        .await
        .unwrap();
    assert_eq!(detail, "hub upgrading; queued for new daemon");
    assert!(queued.is_some());
    for text in ["first force", "second force"] {
        let event = mgr
            .steer_session("idle".into(), AgentKind::Claude, None, text.into(), None)
            .await;
        assert!(
            matches!(&event, ServerEvent::PromptStatus { status, detail, .. }
                if status == "forcing" && detail == "hub upgrading; queued for new daemon"),
            "{event:?}"
        );
    }
    mgr.drain_next_queued("idle");

    assert!(mgr.state.lock().unwrap().active.is_empty());
    assert!(!mgr.has_active_turns(), "waiting prompts must not pin it");
    assert!(mgr.has_live_work(), "an idle shutdown must still wait");
    assert_eq!(
        waiting_on_disk(&home, "idle"),
        [
            ("first force".to_string(), true),
            ("second force".to_string(), true),
            ("normal".to_string(), false),
        ]
    );
    let _ = fs::remove_dir_all(home);
}

#[tokio::test]
async fn a_retiring_hub_finishes_its_turn_and_leaves_the_queue_on_disk() {
    let home = temp_home("retire-busy");
    let (out, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    mgr.state
        .lock()
        .unwrap()
        .active
        .insert("busy".into(), running_turn(&home));
    mgr.begin_retiring();
    assert!(mgr.has_active_turns());
    for session in ["busy", "other"] {
        let (_, queued) = mgr
            .send_prompt(session, AgentKind::Claude, None, "next", None, None)
            .await
            .unwrap();
        assert!(queued.is_some());
    }
    assert!(mgr.has_active_turns());
    assert!(!mgr.is_session_busy("other"));

    mgr.on_process_exit("busy", 0);
    assert!(!mgr.has_active_turns());
    for session in ["busy", "other"] {
        assert_eq!(
            waiting_on_disk(&home, session),
            [("next".to_string(), false)]
        );
    }
    let _ = fs::remove_dir_all(home);
}

#[tokio::test]
async fn a_retiring_hub_refuses_a_prompt_it_cannot_save() {
    let home = temp_home("retire-unsaved");
    let (out, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), out);
    mgr.begin_retiring();
    // This id cannot name a queue file, so the prompt would die with the hub.
    let sent = mgr
        .send_prompt("a/b", AgentKind::Claude, None, "lost", None, None)
        .await;
    assert!(sent.is_err());
    let forced = mgr
        .steer_session("a/b".into(), AgentKind::Claude, None, "lost".into(), None)
        .await;
    assert!(
        matches!(&forced, ServerEvent::PromptStatus { status, .. } if status == "failed"),
        "{forced:?}"
    );
    assert!(!mgr.has_live_work());
    let _ = fs::remove_dir_all(home);
}

#[cfg(unix)]
#[tokio::test]
async fn consecutive_force_sends_preserve_fifo_and_wait_for_each_turn() {
    for promote_queued in [false, true] {
        let home = temp_home("force-fifo");
        let fake = fake_agy_gated(&home);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(fake.bin));
        let sid = "force-fifo";
        // Hold the old turn in cancellation until both force sends have arrived.
        mgr.state.lock().unwrap().active.insert(
            sid.into(),
            ActiveSlot::Running(ActiveProcess {
                options: SessionOptions::default(),
                pid: 0,
                cwd: None,
                source_path: hosted_history_path(&home, sid),
                stdin_tx: None,
                busy: true,
                awaiting_result: false,
                interrupted: true,
                acp: false,
                cancelling: None,
                idle_since: None,
                prompt_delivered: true,
            }),
        );
        let (_, normal_id) = mgr
            .send_prompt(sid, AgentKind::Antigravity, None, "normal Q1", None, None)
            .await
            .unwrap();
        let normal_id = normal_id.unwrap();
        let queued_id = if promote_queued {
            mgr.send_prompt(sid, AgentKind::Antigravity, None, "second M2", None, None)
                .await
                .unwrap()
                .1
        } else {
            None
        };
        let first = mgr
            .steer_session(
                sid.into(),
                AgentKind::Antigravity,
                None,
                "first M1".into(),
                None,
            )
            .await;
        let second = if let Some(id) = queued_id {
            mgr.force_send_queued_prompt(sid.into(), id).await
        } else {
            mgr.steer_session(
                sid.into(),
                AgentKind::Antigravity,
                None,
                "second M2".into(),
                None,
            )
            .await
        };
        let forcing_ids: Vec<_> = [first, second]
            .into_iter()
            .map(|event| match event {
                ServerEvent::PromptStatus {
                    message_id, status, ..
                } => {
                    assert_eq!(status, "forcing");
                    message_id
                }
                other => panic!("expected forcing status, got {other:?}"),
            })
            .collect();
        {
            let state = mgr.state.lock().unwrap();
            let queue = &state.queues[sid];
            assert_eq!(
                queue
                    .iter()
                    .map(|p| (p.text.as_str(), p.forcing))
                    .collect::<Vec<_>>(),
                [
                    ("first M1", true),
                    ("second M2", true),
                    ("normal Q1", false)
                ]
            );
        }
        mgr.on_process_exit(sid, 0);
        wait_for_log_line(&fake.log, "first M1").await;
        wait_for_running_flag(&mgr, sid, true).await;
        mgr.drain_next_queued(sid);
        assert!(!fs::read_to_string(&fake.log).unwrap().contains("second M2"));
        {
            let state = mgr.state.lock().unwrap();
            assert!(!state.active[sid].running().unwrap().interrupted);
            assert_eq!(
                state.queues[sid].front().unwrap().message_id,
                forcing_ids[1]
            );
        }
        fs::write(&fake.release, "finish M1").unwrap();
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
                    ServerEvent::SessionInterrupted { .. } => panic!("force send announced Stop"),
                    _ => {}
                }
            }
        })
        .await
        .expect("all three prompts dispatch");
        assert_eq!(
            sent,
            [forcing_ids[0].clone(), forcing_ids[1].clone(), normal_id]
        );
        wait_for_log_line(&fake.log, "normal Q1").await;
        let log = fs::read_to_string(&fake.log).unwrap();
        assert!(log.find("first M1").unwrap() < log.find("second M2").unwrap());
        assert!(log.find("second M2").unwrap() < log.find("normal Q1").unwrap());
        mgr.stop_session(sid).await;
        let _ = fs::remove_dir_all(home);
    }
}

#[path = "process/tests/acp.rs"]
mod acp;
#[path = "process/tests/antigravity.rs"]
mod antigravity;
#[path = "process/tests/archive.rs"]
mod archive;
#[path = "process/tests/fork.rs"]
mod fork;
#[path = "process/tests/harness.rs"]
mod harness;
#[path = "process/tests/lifecycle.rs"]
mod lifecycle;
#[path = "process/tests/model_upgrade.rs"]
mod model_upgrade;
#[path = "process/tests/options.rs"]
mod options;
#[path = "process/tests/queue.rs"]
mod queue;
#[path = "process/tests/shell.rs"]
mod shell;
#[cfg(unix)]
#[path = "process/tests/slots.rs"]
mod slots;
#[path = "process/tests/stream.rs"]
mod stream;

#[path = "process/tests/permissions.rs"]
mod permissions;

#[cfg(unix)]
#[path = "process/tests/interrupt.rs"]
mod interrupt;

#[path = "process/tests/watchdog.rs"]
mod watchdog;

#[cfg(unix)]
#[path = "process/tests/codex_app_server.rs"]
mod codex_app_server;
