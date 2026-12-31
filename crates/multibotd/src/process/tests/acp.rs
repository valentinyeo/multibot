use super::*;

#[cfg(unix)]
const ACP_CONV: &str = "aaaabbbb-0000-1111-2222-333344445555";

/// A fake `agy acp` JSON-RPC server. Every line it reads is logged as `IN <line>`.
///
/// Recorded behaviour of `agy acp` 1.5.20 with a background command:
/// - A prompt mentioning `background` starts a tool call and answers `started`, but its turn
///   stays open until the work finishes, which happens once `release` exists.
/// - Another prompt while that turn is open ends it with `end_turn` at once and is answered
///   `live reply`; the new turn then stays open for the background work instead.
/// - A prompt mentioning `hold` stays open until `session/cancel` answers it `cancelled`.
/// - A prompt mentioning `stubborn` is never answered, not even after `session/cancel`.
/// - A prompt mentioning `reject` is answered with a JSON-RPC error.
/// - Any other prompt is answered `live reply` and ends its turn.
/// - While `<log>.slow` exists, `session/new` takes 2 s, like a cold boot.
/// - While `<log>.closed` exists, `session/new` is answered with a JSON-RPC error.
#[cfg(unix)]
struct FakeAcp {
    bin: PathBuf,
    log: PathBuf,
    release: PathBuf,
}

#[cfg(unix)]
fn fake_acp_agy(home: &Path) -> FakeAcp {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("fake-agy-acp");
    let log = home.join("fake-agy-acp.log");
    let release = home.join("fake-acp-release");
    let script = r#"#!/bin/sh
log='@LOG@'
release='@RELEASE@'
conv='@CONV@'
bgheld="$log.bgheld"
printf 'ARGV %s\n' "$*" >> "$log"
update() {
  printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":%s}}\n' "$conv" "$1"
}
say() {
  update "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}"
  update '{"sessionUpdate":"usage_update","used":1,"size":2}'
}
end_turn() {
  printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$1"
}
held=
while IFS= read -r line; do
  printf 'IN %s\n' "$line" >> "$log"
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      [ -f "$log.slow" ] && sleep 2
      update '{"sessionUpdate":"available_commands_update","availableCommands":[]}'
      if [ -f "$log.closed" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"cannot open"}}\n' "$id"
        continue
      fi
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s"}}\n' "$id" "$conv" ;;
    *'"method":"session/resume"'*|*'"method":"session/set_model"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    *'"method":"session/cancel"'*)
      if [ -n "$held" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"cancelled"}}\n' "$held"
        held=
      fi ;;
    *'"method":"session/prompt"'*hold*)
      held=$id ;;
    *'"method":"session/prompt"'*reject*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"prompt rejected"}}\n' "$id" ;;
    *'"method":"session/prompt"'*stubborn*)
      ;;
    *'"method":"session/prompt"'*background*)
      update '{"sessionUpdate":"tool_call","toolCallId":"call_bg","name":"run_command","status":"in_progress","rawInput":{"CommandLine":"sleep 25"}}'
      say started
      printf '%s' "$id" > "$bgheld"
      (
        while [ ! -f "$release" ]; do sleep 0.02; done
        update '{"sessionUpdate":"tool_call_update","toolCallId":"call_bg","status":"completed","rawOutput":{"output":"bgdone"}}'
        say 'background finished'
        end_turn "$(cat "$bgheld")"
        rm -f "$bgheld"
      ) & ;;
    *'"method":"session/prompt"'*)
      if [ -f "$bgheld" ]; then
        end_turn "$(cat "$bgheld")"
        printf '%s' "$id" > "$bgheld"
        say 'live reply'
      else
        update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"live "}}'
        say reply
        end_turn "$id"
      fi ;;
  esac
done
"#
    .replace("@LOG@", &log.to_string_lossy())
    .replace("@RELEASE@", &release.to_string_lossy())
    .replace("@CONV@", ACP_CONV);
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    FakeAcp { bin, log, release }
}

#[cfg(unix)]
fn acp_manager(
    home: &Path,
    bin: &Path,
) -> (Arc<ProcessManager>, mpsc::UnboundedReceiver<ServerEvent>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.to_path_buf(), tx);
    mgr.set_test_bin_override(Some(bin.to_path_buf()));
    mgr.set_test_agy_acp(Some(true));
    (mgr, rx)
}

#[cfg(unix)]
async fn wait_for_history(path: &Path, needle: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if fs::read_to_string(path)
                .unwrap_or_default()
                .contains(needle)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "{needle:?} never reached {}: {:?}",
            path.display(),
            fs::read_to_string(path).unwrap_or_default()
        )
    });
}

#[cfg(unix)]
async fn wait_until_idle(mgr: &Arc<ProcessManager>, session_id: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while mgr.is_session_busy(session_id) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{session_id} never went idle"));
}

#[cfg(unix)]
fn acp_pid(mgr: &Arc<ProcessManager>, session_id: &str) -> u32 {
    let state = mgr.state.lock().unwrap();
    let process = state.active[session_id].running().unwrap();
    assert!(process.acp, "{session_id} is not hosted over ACP");
    process.pid
}

#[cfg(unix)]
fn spawn_count(log: &Path) -> usize {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("ARGV "))
        .count()
}

/// `initialize` -> `session/new` -> `session/prompt` streams the reply into the chat, records
/// the conversation, and a settings change resumes that conversation with its model.
#[cfg(unix)]
#[tokio::test]
async fn acp_handshake_creates_a_session_and_streams_the_reply() {
    let home = temp_home("acp-handshake");
    let fake = fake_acp_agy(&home);
    let (mgr, _rx) = acp_manager(&home, &fake.bin);
    let sid = "acp-new";
    let hosted = hosted_history_path(&home, sid);

    let (detail, queued) = mgr
        .send_prompt(
            sid,
            AgentKind::Antigravity,
            home.to_str(),
            "first message",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(queued.is_none());
    assert!(detail.contains("agy acp"), "{detail}");
    let argv = wait_for_log_line(&fake.log, "ARGV ").await;
    assert_eq!(argv, "ARGV acp --stdio --dangerously-skip-permissions");
    wait_for_history(&hosted, "live reply").await;
    wait_until_idle(&mgr, sid).await;

    let log = fs::read_to_string(&fake.log).unwrap();
    let methods: Vec<_> = log
        .lines()
        .filter_map(|l| l.split("\"method\":\"").nth(1))
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert_eq!(methods, ["initialize", "session/new", "session/prompt"]);
    assert!(
        log.contains(&format!("\"cwd\":\"{}\"", home.display())),
        "{log}"
    );
    let page = read_history_page(AgentKind::Antigravity, &hosted, None, None, None, None).unwrap();
    let texts: Vec<_> = page.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        texts.iter().filter(|t| **t == "first message").count(),
        1,
        "{texts:?}"
    );
    assert!(texts.contains(&"live reply"), "{texts:?}");
    assert_eq!(
        MetadataStore::load(&home)
            .get(sid)
            .unwrap()
            .native_session_id
            .as_deref(),
        Some(ACP_CONV)
    );

    // A new model relaunches the host, which resumes the same conversation and sets the model.
    let first_pid = acp_pid(&mgr, sid);
    let options = SessionOptions {
        model: Some("gemini-4-neon".into()),
        ..Default::default()
    };
    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "with a new model",
        Some(options),
        None,
    )
    .await
    .unwrap();
    let resume = wait_for_log_line(&fake.log, "session/resume").await;
    assert!(resume.contains(ACP_CONV), "{resume}");
    let model = wait_for_log_line(&fake.log, "session/set_model").await;
    assert!(
        model.contains("\"modelId\":\"gemini-4-neon-high\""),
        "{model}"
    );
    wait_for_log_line(&fake.log, "with a new model").await;
    assert_ne!(acp_pid(&mgr, sid), first_pid);
    assert_eq!(spawn_count(&fake.log), 2);
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// The reason for ACP: once the reply landed and only a background task keeps the turn open,
/// the next messages go out live and are answered while that task is still going.
#[cfg(unix)]
#[tokio::test]
async fn acp_follow_up_is_answered_live_while_a_background_task_runs() {
    let home = temp_home("acp-background");
    let fake = fake_acp_agy(&home);
    let (mgr, _rx) = acp_manager(&home, &fake.bin);
    let sid = "acp-bg";
    let hosted = hosted_history_path(&home, sid);

    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "start a background job",
        None,
        None,
    )
    .await
    .unwrap();
    wait_for_history(&hosted, "started").await;
    wait_until_idle(&mgr, sid).await;
    let pid = acp_pid(&mgr, sid);
    {
        let state = mgr.state.lock().unwrap();
        let process = state.active[sid].running().unwrap();
        assert!(
            !process.awaiting_result,
            "ACP never holds stdin for background work"
        );
    }

    let (detail, queued) = mgr
        .send_prompt(
            sid,
            AgentKind::Antigravity,
            home.to_str(),
            "second while the job runs",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(queued.is_none(), "follow-up was queued: {detail}");
    wait_for_log_line(&fake.log, "second while the job runs").await;
    wait_for_history(&hosted, "live reply").await;
    wait_until_idle(&mgr, sid).await;

    // The follow-up's turn is now the one held open by the job, and a third message still
    // goes out live.
    let (detail, queued) = mgr
        .send_prompt(
            sid,
            AgentKind::Antigravity,
            home.to_str(),
            "third while the job runs",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(queued.is_none(), "third message was queued: {detail}");
    wait_for_log_line(&fake.log, "third while the job runs").await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while fs::read_to_string(&hosted)
            .unwrap_or_default()
            .matches("live reply")
            .count()
            < 2
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the third message was not answered live");
    assert!(
        !fs::read_to_string(&hosted).unwrap().contains("bgdone"),
        "the background task finished before the follow-ups were answered"
    );
    assert!(!fake.release.exists());
    assert_eq!(
        acp_pid(&mgr, sid),
        pid,
        "the follow-ups must reuse the live host"
    );

    fs::write(&fake.release, "").unwrap();
    wait_for_history(&hosted, "background finished").await;
    wait_until_idle(&mgr, sid).await;
    let body = fs::read_to_string(&hosted).unwrap();
    assert!(body.contains("\"role\":\"tool_result\""), "{body}");
    assert!(body.contains("bgdone"), "{body}");
    assert_eq!(spawn_count(&fake.log), 1);
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn acp_interrupt_stops_the_host_and_relaunches_queued_prompts() {
    let home = temp_home("acp-cancel");
    let fake = fake_acp_agy(&home);
    let (mgr, _rx) = acp_manager(&home, &fake.bin);
    let sid = "acp-cancel";

    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "please hold",
        None,
        None,
    )
    .await
    .unwrap();
    wait_for_log_line(&fake.log, "please hold").await;
    let pid = acp_pid(&mgr, sid);
    let event = mgr
        .interrupt_session(sid.into(), AgentKind::Antigravity)
        .await;
    assert!(
        matches!(event, ServerEvent::SessionInterrupted { ok: true, detail, .. } if detail == "Stopped chat")
    );
    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "after cancel",
        None,
        None,
    )
    .await
    .unwrap();
    wait_for_log_line(&fake.log, "after cancel").await;
    wait_until_idle(&mgr, sid).await;
    assert_ne!(acp_pid(&mgr, sid), pid);
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(spawn_count(&fake.log), 2);
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

#[cfg(unix)]
async fn steer(mgr: &Arc<ProcessManager>, home: &Path, sid: &str, text: &str) {
    let event = mgr
        .steer_session(
            sid.into(),
            AgentKind::Antigravity,
            home.to_str().map(String::from),
            text.into(),
            None,
        )
        .await;
    assert!(
        matches!(&event, ServerEvent::PromptStatus { status, .. } if status == "forcing"),
        "{event:?}"
    );
}

#[cfg(unix)]
fn log_position(log: &str, needle: &str) -> usize {
    log.find(needle)
        .unwrap_or_else(|| panic!("{needle:?} missing from {log}"))
}

/// Force Send cancels the ACP turn in process and sends the forced prompt over the same warm
/// host, instead of killing it and paying a cold boot.
#[cfg(unix)]
#[tokio::test]
async fn acp_steer_cancels_turn_in_process_and_reuses_warm_host() {
    let home = temp_home("acp-steer");
    let fake = fake_acp_agy(&home);
    let (mgr, _rx) = acp_manager(&home, &fake.bin);
    let sid = "acp-steer";
    let hosted = hosted_history_path(&home, sid);

    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "please hold",
        None,
        None,
    )
    .await
    .unwrap();
    wait_for_log_line(&fake.log, "please hold").await;
    let pid = acp_pid(&mgr, sid);
    steer(&mgr, &home, sid, "urgent steer").await;
    wait_for_log_line(&fake.log, "urgent steer").await;
    wait_for_history(&hosted, "live reply").await;
    wait_until_idle(&mgr, sid).await;

    assert_eq!(acp_pid(&mgr, sid), pid, "the steer must reuse the warm host");
    assert_eq!(spawn_count(&fake.log), 1);
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    let log = fs::read_to_string(&fake.log).unwrap();
    assert_eq!(log.matches("session/cancel").count(), 1, "{log}");
    assert!(log_position(&log, "session/cancel") < log_position(&log, "urgent steer"));
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// A host that ignores `session/cancel` is stopped after the grace, and the forced prompt is
/// delivered on a fresh host without a failed status.
#[cfg(unix)]
#[tokio::test]
async fn acp_steer_falls_back_to_relaunch_when_host_ignores_cancel() {
    let home = temp_home("acp-steer-stubborn");
    let fake = fake_acp_agy(&home);
    let (mgr, mut rx) = acp_manager(&home, &fake.bin);
    *mgr.test_steer_cancel_grace.lock().unwrap() = Some(Duration::from_millis(200));
    let sid = "acp-steer-stubborn";

    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "stubborn task",
        None,
        None,
    )
    .await
    .unwrap();
    wait_for_log_line(&fake.log, "stubborn task").await;
    let pid = acp_pid(&mgr, sid);
    steer(&mgr, &home, sid, "urgent steer").await;
    wait_for_log_line(&fake.log, "urgent steer").await;
    wait_until_idle(&mgr, sid).await;

    assert_ne!(acp_pid(&mgr, sid), pid);
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(spawn_count(&fake.log), 2);
    let failed: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|event| {
            matches!(event, ServerEvent::PromptStatus { status, .. } if status == "failed")
        })
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// A second Force Send while the first cancel is in flight sends no second cancel: both forced
/// prompts go out in order over the same warm host.
#[cfg(unix)]
#[tokio::test]
async fn acp_rapid_double_steer_delivers_both_without_dropping_on_warm_host() {
    let home = temp_home("acp-steer-twice");
    let fake = fake_acp_agy(&home);
    let (mgr, _rx) = acp_manager(&home, &fake.bin);
    let sid = "acp-steer-twice";

    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "please hold",
        None,
        None,
    )
    .await
    .unwrap();
    wait_for_log_line(&fake.log, "please hold").await;
    let pid = acp_pid(&mgr, sid);
    steer(&mgr, &home, sid, "steer two").await;
    steer(&mgr, &home, sid, "steer three").await;
    wait_for_log_line(&fake.log, "steer three").await;
    wait_until_idle(&mgr, sid).await;

    assert_eq!(acp_pid(&mgr, sid), pid);
    assert_eq!(spawn_count(&fake.log), 1);
    let log = fs::read_to_string(&fake.log).unwrap();
    assert_eq!(log.matches("session/cancel").count(), 1, "{log}");
    assert!(log_position(&log, "steer two") < log_position(&log, "steer three"));
    assert!(!mgr.state.lock().unwrap().queues.contains_key(sid));
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// Force Sends during a slow handshake wait for the first prompt to go out instead of stopping
/// the host mid-boot, so none is dropped and all three arrive in order on the same host.
#[cfg(unix)]
#[tokio::test]
async fn consecutive_force_sends_on_acp_during_startup_deliver_all_in_order() {
    let home = temp_home("acp-steer-startup");
    let fake = fake_acp_agy(&home);
    fs::write(format!("{}.slow", fake.log.display()), "").unwrap();
    let (mgr, mut rx) = acp_manager(&home, &fake.bin);
    // Shorter than the handshake: a cancel sent during boot would stop the host mid-handshake.
    *mgr.test_steer_cancel_grace.lock().unwrap() = Some(Duration::from_secs(1));
    let sid = "acp-steer-startup";
    let hosted = hosted_history_path(&home, sid);

    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "please hold alpha",
        None,
        None,
    )
    .await
    .unwrap();
    wait_for_log_line(&fake.log, "session/new").await;
    steer(&mgr, &home, sid, "steer bravo").await;
    steer(&mgr, &home, sid, "steer charlie").await;
    wait_for_log_line(&fake.log, "steer charlie").await;
    wait_until_idle(&mgr, sid).await;

    let log = fs::read_to_string(&fake.log).unwrap();
    assert_eq!(spawn_count(&fake.log), 1, "{log}");
    assert_eq!(log.matches("session/cancel").count(), 1, "{log}");
    assert!(log_position(&log, "please hold alpha") < log_position(&log, "session/cancel"));
    assert!(log_position(&log, "session/cancel") < log_position(&log, "steer bravo"));
    assert!(log_position(&log, "steer bravo") < log_position(&log, "steer charlie"));
    assert!(
        fs::read_to_string(&hosted)
            .unwrap()
            .contains("please hold alpha"),
        "the first prompt must stay in the chat"
    );
    let failed: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|event| {
            matches!(event, ServerEvent::PromptStatus { status, .. } if status == "failed")
        })
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// The turn ended between Force Send's check and its cancel: the drain owns the forced prompt
/// now, so no cancel goes out and no fallback timer can kill the forced turn later.
#[tokio::test]
async fn acp_steer_after_turn_ended_sends_no_cancel() {
    let home = temp_home("acp-steer-ended");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
    let sid = "acp-steer-ended";
    let pid = 999_997;
    {
        let mut state = mgr.state.lock().unwrap();
        state.active.insert(
            sid.into(),
            ActiveSlot::Running(ActiveProcess {
                options: SessionOptions::default(),
                pid,
                cwd: None,
                source_path: hosted_history_path(&home, sid),
                stdin_tx: Some(stdin_tx),
                busy: false,
                awaiting_result: false,
                interrupted: false,
                acp: true,
                cancelling: None,
                idle_since: None,
                prompt_delivered: true,
            }),
        );
        state.queues.entry(sid.into()).or_default().push_back(QueuedPrompt {
            forcing: true,
            acp_retried: false,
            message_id: "forced".into(),
            agent: AgentKind::Antigravity,
            cwd: None,
            text: "urgent steer".into(),
            options: None,
            room: None,
        });
    }
    mgr.steer_turn(sid.into(), AgentKind::Antigravity, ActiveTurn::Running(pid))
        .await;
    assert!(stdin_rx.try_recv().is_err());
    let state = mgr.state.lock().unwrap();
    let process = state.active[sid].running().unwrap();
    assert!(process.cancelling.is_none());
    assert!(!process.interrupted);
    drop(state);
    fs::remove_dir_all(home).unwrap();
}

/// Gives the fake's conversation the transcript a real `agy` would be writing.
#[cfg(unix)]
fn seed_native_transcript(home: &Path) {
    let logs = home
        .join(".gemini/antigravity-cli/brain")
        .join(ACP_CONV)
        .join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("transcript_full.jsonl"), "").unwrap();
}

#[cfg(unix)]
fn delivered_texts(home: &Path) -> Vec<String> {
    crate::providers::antigravity::read_delivered_prompts(home, ACP_CONV, i64::MIN..=i64::MAX)
        .into_iter()
        .map(|prompt| prompt.text)
        .collect()
}

#[cfg(unix)]
async fn send_acp(mgr: &Arc<ProcessManager>, home: &Path, sid: &str, text: &str) {
    mgr.send_prompt(sid, AgentKind::Antigravity, home.to_str(), text, None, None)
        .await
        .unwrap();
}

/// Force Send answers the open prompt `cancelled` after `agy` committed it, so it is recorded
/// just like the forced prompt whose turn ends normally.
#[cfg(unix)]
#[tokio::test]
async fn acp_records_cancelled_and_finished_prompts_as_delivered() {
    let home = temp_home("acp-delivered");
    let fake = fake_acp_agy(&home);
    seed_native_transcript(&home);
    let (mgr, _rx) = acp_manager(&home, &fake.bin);
    let sid = "acp-delivered";

    send_acp(&mgr, &home, sid, "please hold").await;
    wait_for_log_line(&fake.log, "please hold").await;
    assert!(
        delivered_texts(&home).is_empty(),
        "nothing shows agy accepted the prompt yet"
    );
    steer(&mgr, &home, sid, "urgent steer").await;
    wait_for_log_line(&fake.log, "urgent steer").await;
    wait_until_idle(&mgr, sid).await;
    assert_eq!(delivered_texts(&home), ["please hold", "urgent steer"]);
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// A reply proves delivery while background work still holds the turn open.
#[cfg(unix)]
#[tokio::test]
async fn acp_records_a_prompt_once_its_reply_starts() {
    let home = temp_home("acp-delivered-open");
    let fake = fake_acp_agy(&home);
    seed_native_transcript(&home);
    let (mgr, _rx) = acp_manager(&home, &fake.bin);
    let sid = "acp-delivered-open";

    send_acp(&mgr, &home, sid, "start a background job").await;
    wait_until_idle(&mgr, sid).await;
    assert!(!fake.release.exists());
    assert_eq!(delivered_texts(&home), ["start a background job"]);
    fs::write(&fake.release, "").unwrap();
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// A failed send must keep showing as failed, and a hosted history already has its user row.
#[cfg(unix)]
#[tokio::test]
async fn acp_never_records_failed_or_hosted_prompts() {
    let home = temp_home("acp-undelivered");
    let fake = fake_acp_agy(&home);
    let (mgr, _rx) = acp_manager(&home, &fake.bin);

    send_acp(&mgr, &home, "acp-hosted-only", "hello").await;
    wait_for_log_line(&fake.log, "hello").await;
    wait_until_idle(&mgr, "acp-hosted-only").await;
    assert!(delivered_texts(&home).is_empty(), "hosted prompt recorded");

    seed_native_transcript(&home);
    send_acp(&mgr, &home, "acp-rejected", "reject this").await;
    wait_for_log_line(&fake.log, "reject this").await;
    wait_until_idle(&mgr, "acp-rejected").await;
    assert!(delivered_texts(&home).is_empty(), "rejected prompt recorded");

    fs::write(home.join("fake-agy-acp.log.closed"), "").unwrap();
    send_acp(&mgr, &home, "acp-unopened", "never opened").await;
    // The handshake failed, so the prompt went out again over stream-json.
    wait_for_log_line(&fake.log, "never opened").await;
    assert!(delivered_texts(&home).is_empty(), "unopened prompt recorded");
    for sid in ["acp-hosted-only", "acp-rejected", "acp-unopened"] {
        mgr.stop_session(sid).await;
    }
    let _ = fs::remove_dir_all(&home);
}

/// An `agy` without a working `acp` subcommand falls back to stream-json for the same prompt,
/// and records the prompt once.
#[cfg(unix)]
#[tokio::test]
async fn failed_acp_handshake_falls_back_to_stream_json() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("acp-fallback");
    let bin = home.join("fake-agy-old");
    let log = home.join("fake-agy-old.log");
    let script = r#"#!/bin/sh
printf 'ARGV %s\n' "$*" >> '@LOG@'
if [ "$1" = acp ]; then
  echo 'unknown command "acp"' >&2
  exit 2
fi
printf '{"event":"init","conversation_id":"fake-conv"}\n'
while IFS= read -r line; do
  printf 'STDIN %s\n' "$line" >> '@LOG@'
  printf '{"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"reply"}}\n'
  printf '{"event":"result","result":{"status":"SUCCESS"}}\n'
done
"#
    .replace("@LOG@", &log.to_string_lossy());
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (mgr, mut rx) = acp_manager(&home, &bin);
    mgr.enable_queue_snapshots();
    let sid = "acp-fallback";
    let hosted = hosted_history_path(&home, sid);

    mgr.send_prompt(
        sid,
        AgentKind::Antigravity,
        home.to_str(),
        "first message",
        None,
        None,
    )
    .await
    .unwrap();
    let stdin = wait_for_log_line(&log, "STDIN ").await;
    assert!(stdin.contains("first message"), "{stdin}");
    wait_for_history(&hosted, "reply").await;
    let body = fs::read_to_string(&log).unwrap();
    let spawns: Vec<_> = body.lines().filter(|l| l.starts_with("ARGV ")).collect();
    assert_eq!(spawns.len(), 2, "{body}");
    assert!(spawns[0].starts_with("ARGV acp"), "{body}");
    assert!(spawns[1].contains("--input-format stream-json"), "{body}");
    let page = read_history_page(AgentKind::Antigravity, &hosted, None, None, None, None).unwrap();
    assert_eq!(
        page.messages
            .iter()
            .filter(|m| m.text == "first message")
            .count(),
        1
    );

    let snapshots: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|event| match event {
            ServerEvent::PromptQueueSnapshot { items, .. } => Some(items),
            _ => None,
        })
        .collect();
    assert!(
        !snapshots.is_empty(),
        "fallback must publish queue snapshots"
    );
    assert!(
        snapshots.iter().all(Vec::is_empty),
        "an already-dispatched prompt must never return to the tray: {snapshots:?}"
    );

    // The binary is now known not to speak ACP; later chats skip the attempt.
    assert!(!mgr.agy_acp_enabled(&bin, "another-chat", None));
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// Ask and Auto have no ACP equivalent in `agy acp`, so those chats stay on stream-json.
#[test]
fn acp_is_only_used_for_full_access() {
    let home = temp_home("acp-permissions");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_agy_acp(Some(true));
    let bin = home.join("agy");
    for (permission, want) in [
        (None, true),
        (Some(PermissionLevel::FullAccess), true),
        (Some(PermissionLevel::Auto), false),
        (Some(PermissionLevel::Ask), false),
    ] {
        let options = SessionOptions {
            permission,
            ..Default::default()
        };
        assert_eq!(mgr.agy_acp_enabled(&bin, "s", Some(&options)), want);
    }
    fs::remove_dir_all(home).unwrap();
}

/// A stream-json `agy` whose reply landed but whose background work keeps the turn open says
/// so, instead of the generic queue text.
#[tokio::test]
async fn stream_json_background_wait_explains_why_prompts_queue() {
    let home = temp_home("agy-background-detail");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
    mgr.state.lock().unwrap().active.insert(
        "agy-bg".into(),
        ActiveSlot::Running(ActiveProcess {
            options: SessionOptions::default(),
            pid: 999_998,
            cwd: None,
            source_path: hosted_history_path(&home, "agy-bg"),
            stdin_tx: Some(stdin_tx),
            busy: false,
            awaiting_result: true,
            interrupted: false,
            acp: false,
            cancelling: None,
            idle_since: None,
            prompt_delivered: true,
        }),
    );
    let (detail, queued) = mgr
        .send_prompt(
            "agy-bg",
            AgentKind::Antigravity,
            None,
            "follow-up",
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(detail, AGY_BACKGROUND_WAIT);
    let queued = queued.expect("stdin is closed until `result`");
    assert!(stdin_rx.try_recv().is_err());

    mgr.replay_queued_prompts("agy-bg");
    mgr.announce_background_wait("agy-bg");
    for _ in 0..2 {
        match rx.try_recv().unwrap() {
            ServerEvent::PromptStatus {
                message_id,
                status,
                detail,
                preview,
                ..
            } => {
                assert_eq!(message_id, queued);
                assert_eq!(status, "queued");
                assert_eq!(detail, AGY_BACKGROUND_WAIT);
                assert_eq!(preview.as_deref(), Some("follow-up"));
            }
            other => panic!("expected a queued status, got {other:?}"),
        }
    }

    mgr.state
        .lock()
        .unwrap()
        .active
        .get_mut("agy-bg")
        .unwrap()
        .running_mut()
        .unwrap()
        .busy = true;
    mgr.replay_queued_prompts("agy-bg");
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerEvent::PromptStatus { detail, .. } if detail == "queued behind active turn"
    ));
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn room_acp_turn_waits_for_completion_before_private_queue_drains() {
    let home = temp_home("room-acp");
    let fake = fake_acp_agy(&home);
    let (mgr, mut rx) = acp_manager(&home, &fake.bin);
    let store = crate::rooms::RoomStore::new(&home);
    let session = SessionSummary {
        id: "room-acp".into(),
        agent: AgentKind::Antigravity,
        title: "Agy".into(),
        ..Default::default()
    };
    let room = store
        .edit(
            None,
            Some("Planning"),
            std::slice::from_ref(&session.id),
            std::slice::from_ref(&session),
        )
        .unwrap();
    let (_, mut turns) = store.post(&room.id, "background", &[session]).unwrap();
    let (turn, prompt) = turns.remove(0);
    mgr.send_room_prompt(turn, home.to_str(), &prompt)
        .await
        .unwrap();
    wait_for_history(&hosted_history_path(&home, "room-acp"), "started").await;
    assert_eq!(store.history(&room.id, None).unwrap().len(), 1);
    assert!(
        mgr.send_prompt(
            "room-acp",
            AgentKind::Antigravity,
            home.to_str(),
            "private",
            None,
            None
        )
        .await
        .unwrap()
        .1
        .is_some()
    );
    fs::write(&fake.release, "done").unwrap();
    let message = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(event) = rx.recv().await {
            if let ServerEvent::RoomMessageAppend { message, .. } = event {
                return message;
            }
        }
        panic!("missing room reply");
    })
    .await
    .unwrap();
    assert!(
        message.text.contains("background finished"),
        "{}",
        message.text
    );
    wait_until_idle(&mgr, "room-acp").await;
    assert_eq!(store.history(&room.id, None).unwrap().len(), 2);
    mgr.shutdown_idle_hosts();
    let _ = fs::remove_dir_all(home);
}
