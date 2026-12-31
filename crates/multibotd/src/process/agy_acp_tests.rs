use super::*;

#[test]
fn requests_and_notifications_are_one_json_rpc_line() {
    let line = rpc_request(7, "session/prompt", prompt_params("conv", "hi"));
    assert!(line.ends_with('\n') && !line.trim_end().contains('\n'));
    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["jsonrpc"], "2.0");
    assert_eq!(value["id"], 7);
    assert_eq!(value["method"], "session/prompt");
    assert_eq!(value["params"]["sessionId"], "conv");
    assert_eq!(value["params"]["prompt"][0]["type"], "text");
    assert_eq!(value["params"]["prompt"][0]["text"], "hi");

    let cancel: Value =
        serde_json::from_str(&rpc_notification("session/cancel", json!({"sessionId": "conv"})))
            .unwrap();
    assert_eq!(cancel["method"], "session/cancel");
    assert!(cancel.get("id").is_none(), "a notification carries no id");
}

#[test]
fn incoming_messages_are_told_apart() {
    let parse = |line: &str| parse_incoming(&serde_json::from_str(line).unwrap());
    // Recorded from `agy acp` 1.5.20.
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","result":{"stopReason":"end_turn","usage":{"inputTokens":1}},"id":4}"#),
        Incoming::Response {
            id: 4,
            result: Ok(json!({"stopReason":"end_turn","usage":{"inputTokens":1}})),
        }
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","error":{"code":-32602,"message":"session not found"},"id":2}"#),
        Incoming::Response {
            id: 2,
            result: Err("session not found".into()),
        }
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"c","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}"#),
        Incoming::Update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}))
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"options":[]}}"#),
        Incoming::Request {
            id: json!("p1"),
            method: "session/request_permission".into(),
            params: json!({"options":[]}),
        }
    );
    assert_eq!(parse(r#"{"jsonrpc":"2.0","method":"other/notice"}"#), Incoming::Ignored);
}

#[test]
fn permission_requests_get_the_full_access_answer() {
    let params = json!({"options": [
        {"optionId": "reject", "kind": "reject_once"},
        {"optionId": "once", "kind": "allow_once"},
        {"optionId": "always", "kind": "allow_always"},
    ]});
    assert_eq!(
        permission_outcome(&params),
        json!({"outcome": {"outcome": "selected", "optionId": "always"}})
    );
    assert_eq!(
        permission_outcome(&json!({"options": [{"optionId": "no", "kind": "reject_once"}]})),
        json!({"outcome": {"outcome": "cancelled"}})
    );
    let answer: Value = serde_json::from_str(&rpc_error(&json!(3), METHOD_NOT_FOUND, "nope")).unwrap();
    assert_eq!(answer["id"], 3);
    assert_eq!(answer["error"]["code"], METHOD_NOT_FOUND);
}

#[test]
fn daemon_frames_become_prompts_or_cancels() {
    use super::super::rpc::reply_frame;
    let user = serde_json::to_string(
        &json!({"event":"user", "message":{"role":"user", "content":"next step"}}),
    )
    .unwrap();
    assert_eq!(parse_host_frame(&user), HostFrame::Prompt("next step".into()));
    assert_eq!(parse_host_frame(CANCEL_TURN_FRAME), HostFrame::CancelTurn);
    assert_eq!(parse_host_frame(INTERRUPT_FRAME), HostFrame::Interrupt);
    assert_eq!(parse_host_frame("not json"), HostFrame::Ignored);
    assert_eq!(
        parse_host_frame(r#"{"event":"user","message":{}}"#),
        HostFrame::Ignored
    );
    // An approval answer the daemon composed goes to the host as a bare JSON-RPC line.
    let answer = json!({"jsonrpc":"2.0","id":7,"result":{"decision":"accept"}});
    assert_eq!(
        parse_host_frame(&reply_frame(answer.clone())),
        HostFrame::Reply(answer)
    );
}

/// Test stubs and wrapper scripts must never be started to probe them: they would take the
/// probe for a prompt and write receipts.
#[cfg(unix)]
#[test]
fn capability_probe_never_runs_scripts() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("multibotd-acp-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("ran");
    let script = dir.join("agy");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ntouch '{}'\necho 'Start the Agent Client Protocol (ACP) stdio server'\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!probe_acp_help(&script));
    assert!(!marker.exists(), "the probe executed a script");
    assert!(!probe_acp_help(&dir.join("missing")));
    // A native binary without an `acp` subcommand prints no ACP help.
    if Path::new("/bin/true").is_file() {
        assert!(!probe_acp_help(Path::new("/bin/true")));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fallback_stays_forcing_in_persisted_queue_and_reconnect_snapshots() {
    let home = std::env::temp_dir().join(format!("multibotd-acp-fallback-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.enable_queue_snapshots();
    let sid = "fallback";
    let launch = AcpLaunch {
        session_id: sid.into(),
        pid: 999_999,
        bin: home.join("agy"),
        cwd: None,
        acp_cwd: home.clone(),
        conversation: None,
        model: None,
        options: SessionOptions::default(),
        history_path: hosted_history_path(&home, sid),
        text: "already handed over".into(),
        retried: false,
    };
    {
        let mut state = mgr.state.lock().unwrap();
        state.active.insert(
            sid.into(),
            ActiveSlot::Running(ActiveProcess {
                options: launch.options.clone(),
                pid: launch.pid,
                cwd: None,
                source_path: launch.history_path.clone(),
                stdin_tx: None,
                busy: true,
                awaiting_result: false,
                interrupted: false,
                acp: true,
                cancelling: None,
                idle_since: None,
                prompt_delivered: true,
            }),
        );
        // Hold the drain so persistence and reconnect replay see the fallback awaiting launch.
        state
            .watchdogs
            .entry(sid.into())
            .or_default()
            .blocked_reason = Some("paused".into());
        state
            .queues
            .entry(sid.into())
            .or_default()
            .push_back(QueuedPrompt {
                forcing: false,
                acp_retried: false,
                message_id: "waiting".into(),
                agent: AgentKind::Antigravity,
                cwd: None,
                text: "still queued".into(),
                options: None,
                room: None,
            });
    }
    mgr.fall_back_to_stream_json(&launch, "handshake failed");
    let saved = queue_store::load_all(&home);
    assert_eq!(saved[sid].len(), 2);
    assert!(saved[sid][0].forcing);
    assert_eq!(saved[sid][0].text, "already handed over");
    let restarted = ProcessManager::new(home.clone(), mgr.out_tx.clone());
    restarted.enable_queue_snapshots();
    restarted.replay_queued_prompts(sid);
    let snapshots: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|event| match event {
            ServerEvent::PromptQueueSnapshot { items, .. } => Some(items),
            _ => None,
        })
        .collect();
    assert!(!snapshots.is_empty());
    assert!(
        snapshots.iter().all(|items| {
            items.len() == 1
                && items[0].message_id == "waiting"
                && items[0].preview == "still queued"
        }),
        "fallback must never return to the tray: {snapshots:?}"
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_failed_chat_keeps_stream_json_without_disabling_the_binary() {
    let bin = std::env::temp_dir().join(format!("multibotd-acp-known-{}", std::process::id()));
    acp_support().failed_sessions.insert("broken-chat".into());
    assert!(known_unsupported(&bin, "broken-chat"));
    assert!(!known_unsupported(&bin, "healthy-chat"));
    acp_support().binaries.insert(binary_key(&bin), false);
    assert!(known_unsupported(&bin, "healthy-chat"));
}

#[test]
fn rpc_errors_keep_the_reason_from_their_data() {
    let detail = |line: &str| match parse_incoming(&serde_json::from_str(line).unwrap()) {
        Incoming::Response { result, .. } => result.unwrap_err(),
        other => panic!("expected a response, got {other:?}"),
    };
    let stale = "unknown model key MODEL_PLACEHOLDER_M532: model not found";
    for data in [
        format!(r#"{{"details":"{stale}"}}"#),
        format!(r#"{{"message":"{stale}"}}"#),
        format!(r#""{stale}""#),
    ] {
        assert_eq!(
            detail(&format!(
                r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32603,"message":"Internal error","data":{data}}}}}"#
            )),
            format!("Internal error: {stale}")
        );
    }
    assert_eq!(
        detail(r#"{"id":1,"error":{"code":1,"message":"Internal error","data":{"code":7}}}"#),
        r#"Internal error: {"code":7}"#
    );
    assert_eq!(
        detail(r#"{"id":1,"error":{"message":"not logged in","data":"not logged in"}}"#),
        "not logged in"
    );
}

#[test]
fn only_an_unanswered_turn_without_work_is_worth_a_fresh_host() {
    let relaunch = |result: std::result::Result<Value, String>, replied, worked| {
        turn_failure(&result, replied, worked).map(|failure| failure.relaunch)
    };
    let ended = |reason: &str| Ok(json!({"stopReason": reason}));
    for detail in [
        "Unknown model key MODEL_X: model not found",
        "invalid model",
        "UNAUTHENTICATED",
        "401 Unauthorized",
        "oauth2: invalid_grant",
        "token expired",
        "You are not logged in",
        "Login required",
    ] {
        assert_eq!(relaunch(Err(detail.into()), false, false), Some(true), "{detail}");
        assert_eq!(
            relaunch(Err(detail.into()), false, true),
            Some(false),
            "a resend would repeat work: {detail}"
        );
    }
    assert_eq!(relaunch(Err("prompt rejected".into()), false, false), Some(false));
    // What the stale hosts of 30 Dec 2026 answered: a normal end with nothing in it.
    assert_eq!(relaunch(ended("end_turn"), false, false), Some(true));
    assert_eq!(relaunch(ended("end_turn"), false, true), Some(false));
    assert_eq!(relaunch(ended("refusal"), false, false), Some(false));
    assert_eq!(relaunch(ended("end_turn"), true, true), None);
    assert_eq!(relaunch(ended("cancelled"), false, false), None);
}

#[test]
fn idle_ttl_defaults_to_half_an_hour_and_zero_turns_it_off() {
    let default = Some(Duration::from_secs(1800));
    for unset in [None, Some(""), Some("soon"), Some("-5")] {
        assert_eq!(parse_idle_ttl(unset), default, "{unset:?}");
    }
    assert_eq!(parse_idle_ttl(Some("0")), None);
    assert_eq!(parse_idle_ttl(Some(" 1 ")), Some(Duration::from_secs(1)));
}

#[cfg(unix)]
mod stale_host {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    const CONV: &str = "aaaabbbb-0000-1111-2222-333344445555";
    const STALE: &str = "unknown model key MODEL_PLACEHOLDER_M532: model not found";
    const TOKEN: &str = ".gemini/antigravity-cli/antigravity-oauth-token-unified";

    struct Fixture {
        home: PathBuf,
        log: PathBuf,
        mgr: Arc<ProcessManager>,
        rx: mpsc::UnboundedReceiver<ServerEvent>,
    }

    /// A fake `agy acp` whose first `stale_launches` processes answer every prompt with `answer`,
    /// the rest of the JSON-RPC line after its id. Later ones reply `recovered!`.
    fn fixture(tag: &str, stale_launches: u32, answer: &str) -> Fixture {
        let home = std::env::temp_dir().join(format!("multibotd-stale-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let bin = home.join("fake-agy");
        let log = home.join("fake-agy.log");
        let script = r#"#!/bin/sh
log='@LOG@'
printf 'LAUNCH %s\n' "$$" >> "$log"
launch=$(grep -c '^LAUNCH ' "$log")
while IFS= read -r line; do
  printf 'IN %s\n' "$line" >> "$log"
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"@CONV@"}}\n' "$id" ;;
    *'"method":"session/prompt"'*)
      if [ "$launch" -le @STALE@ ]; then
        printf '{"jsonrpc":"2.0","id":%s,%s}\n' "$id" '@ANSWER@'
      else
        printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"@CONV@","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"recovered!"}}}}'
        printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      fi ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#
        .replace("@LOG@", &log.to_string_lossy())
        .replace("@CONV@", CONV)
        .replace("@STALE@", &stale_launches.to_string())
        .replace("@ANSWER@", answer);
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(bin));
        mgr.set_test_agy_acp(Some(true));
        Fixture { home, log, mgr, rx }
    }

    fn stale_error() -> String {
        format!(r#""error":{{"code":-32603,"message":"Internal error","data":{{"details":"{STALE}"}}}}"#)
    }

    impl Fixture {
        async fn send(&self, sid: &str, text: &str) {
            self.mgr
                .send_prompt(sid, AgentKind::Antigravity, self.home.to_str(), text, None, None)
                .await
                .unwrap();
        }

        async fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
            for _ in 0..3000 {
                if done(self) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("never happened: {what}; log: {}", self.log_text());
        }

        fn log_text(&self) -> String {
            fs::read_to_string(&self.log).unwrap_or_default()
        }

        fn launches(&self) -> Vec<u32> {
            self.log_text()
                .lines()
                .filter_map(|line| line.strip_prefix("LAUNCH ")?.parse().ok())
                .collect()
        }

        fn prompts_received(&self) -> usize {
            self.log_text().matches("\"method\":\"session/prompt\"").count()
        }

        fn page(&self, sid: &str) -> Vec<ChatMessage> {
            crate::continuity::read_page(
                &self.home,
                sid,
                AgentKind::Antigravity,
                &hosted_history_path(&self.home, sid),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .messages
        }

        fn shows(&self, sid: &str, text: &str) -> usize {
            self.page(sid).iter().filter(|m| m.text == text).count()
        }

        fn idle_acp_pid(&self, sid: &str) -> Option<u32> {
            let state = self.mgr.state.lock().unwrap();
            let host = state.active.get(sid)?.running()?;
            (host.acp && !host.busy).then_some(host.pid)
        }

        fn failed_statuses(events: &[ServerEvent]) -> Vec<&str> {
            events
                .iter()
                .filter_map(|event| match event {
                    ServerEvent::PromptStatus { status, detail, .. } if status == "failed" => {
                        Some(detail.as_str())
                    }
                    _ => None,
                })
                .collect()
        }

        fn live_errors(events: &[ServerEvent]) -> Vec<&str> {
            events
                .iter()
                .filter_map(|event| match event {
                    ServerEvent::HistoryAppend { messages, working: Some(false), .. } => {
                        Some(messages)
                    }
                    _ => None,
                })
                .flatten()
                .filter(|m| m.role == MessageRole::Assistant)
                .map(|m| m.text.as_str())
                .filter(|text| text.starts_with("Antigravity error: "))
                .collect()
        }

        fn events(&mut self) -> Vec<ServerEvent> {
            std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
        }

        fn sign_in(&self, email: &str, refresh_token: &str, access_token: &str) {
            let path = self.home.join(TOKEN);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let login = json!({
                "token": {"access_token": access_token, "refresh_token": refresh_token},
                "id_token_email": email,
            });
            fs::write(path, login.to_string()).unwrap();
        }

        async fn finish(self, sid: &str) {
            self.mgr.stop_session(sid).await;
            let _ = fs::remove_dir_all(&self.home);
        }
    }

    fn gone(pid: u32) -> bool {
        turn_ownership::process_start(pid).is_none()
    }

    /// A stale host is replaced once and the prompt is sent again, whether `agy` names the error
    /// or just ends the turn with nothing in it.
    #[tokio::test]
    async fn a_stale_host_is_replaced_and_the_prompt_resent_once() {
        for (tag, answer) in [
            ("error", stale_error()),
            ("silent", r#""result":{"stopReason":"end_turn"}"#.to_string()),
        ] {
            let mut fx = fixture(tag, 1, &answer);
            let sid = "acp-stale";
            fx.send(sid, "please answer").await;
            fx.until("the reply", |fx| fx.shows(sid, "recovered!") == 1).await;
            fx.until("an idle ACP host", |fx| fx.idle_acp_pid(sid).is_some()).await;
            let launches = fx.launches();
            assert_eq!(launches.len(), 2, "{tag}");
            fx.until("the stale host is gone", |_| gone(launches[0])).await;
            assert_eq!(fx.idle_acp_pid(sid), Some(launches[1]), "{tag}: stays on ACP");
            assert_eq!(fx.prompts_received(), 2, "{tag}");
            assert_eq!(fx.shows(sid, "please answer"), 1, "{tag}: one user row");
            assert!(!acp_support().failed_sessions.contains(sid));
            let events = fx.events();
            assert!(Fixture::failed_statuses(&events).is_empty(), "{tag}: {events:?}");
            assert!(Fixture::live_errors(&events).is_empty(), "{tag}: {events:?}");
            fx.finish(sid).await;
        }
    }

    /// The fresh host fails too: no third launch, one failed status and one visible error.
    #[tokio::test]
    async fn a_second_failure_stops_and_shows_the_error() {
        let mut fx = fixture("twice", 99, &stale_error());
        let sid = "acp-stale-twice";
        let shown = format!("Antigravity error: Internal error: {STALE}");
        fx.send(sid, "please answer").await;
        fx.until("the error", |fx| fx.shows(sid, &shown) == 1).await;
        fx.until("an idle host", |fx| fx.idle_acp_pid(sid).is_some()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(fx.launches().len(), 2);
        assert_eq!(fx.prompts_received(), 2);
        assert_eq!(fx.shows(sid, "please answer"), 1);
        let events = fx.events();
        let failed = Fixture::failed_statuses(&events);
        assert_eq!(failed.len(), 1, "{events:?}");
        assert!(failed[0].contains(STALE), "{failed:?}");
        assert_eq!(Fixture::live_errors(&events), [shown.as_str()]);
        fx.finish(sid).await;
    }

    /// An error a fresh host cannot fix is shown at once. This chat reads `agy`'s own transcript,
    /// which the daemon must not write to, so the error comes back from the daemon's record.
    #[tokio::test]
    async fn a_final_error_stays_in_a_native_chat_and_its_summary() {
        let mut fx = fixture("native", 99, r#""error":{"code":1,"message":"prompt rejected"}"#);
        let sid = "acp-native-error";
        let logs = fx
            .home
            .join(".gemini/antigravity-cli/brain")
            .join(CONV)
            .join(".system_generated/logs");
        let transcript = logs.join("transcript_full.jsonl");
        fs::create_dir_all(&logs).unwrap();
        let row = |kind: &str, content: &str, at: &str| {
            json!({"type": kind, "status": "DONE", "source": "MODEL", "created_at": at,
                "content": content})
            .to_string()
                + "\n"
        };
        let before = row("USER_INPUT", "<USER_REQUEST>\nhi\n</USER_REQUEST>", "2025-01-01T14:00:00Z")
            + &row("PLANNER_RESPONSE", "hello", "2025-01-01T14:00:05Z");
        fs::write(&transcript, &before).unwrap();

        let shown = "Antigravity error: prompt rejected";
        fx.send(sid, "please answer").await;
        fx.until("the error", |fx| fx.shows(sid, shown) == 1).await;
        fx.until("an idle host", |fx| fx.idle_acp_pid(sid).is_some()).await;
        assert_eq!(fx.page(sid).last().unwrap().text, shown);
        assert_eq!(fx.launches().len(), 1, "nothing to recover from");
        assert_eq!(fs::read_to_string(&transcript).unwrap(), before);
        let events = fx.events();
        assert_eq!(Fixture::failed_statuses(&events).len(), 1, "{events:?}");
        assert_eq!(Fixture::live_errors(&events), [shown]);
        let summary = events
            .iter()
            .rev()
            .find_map(|event| match event {
                ServerEvent::SessionUpdated { session } => Some(session),
                _ => None,
            })
            .expect("the session list was refreshed");
        assert_eq!(summary.last_assistant_preview.as_deref(), Some(shown));
        assert!(!summary.working);
        assert!(summary.needs_attention);

        // Once the chat moves on, the error keeps its place above the newer rows.
        let later = row("PLANNER_RESPONSE", "back again", "2099-01-01T00:00:00Z");
        fs::write(&transcript, before + &later).unwrap();
        let texts: Vec<_> = fx.page(sid).into_iter().map(|m| m.text).collect();
        assert_eq!(texts[texts.len() - 2..], [shown, "back again"]);
        fx.finish(sid).await;
    }

    /// Another account signs in while the chat is idle: the next prompt runs on a fresh host.
    /// `agy` rewriting the same account's access token every hour changes nothing.
    #[tokio::test]
    async fn a_new_login_replaces_the_idle_host_but_a_token_refresh_does_not() {
        let fx = fixture("login", 0, "");
        let sid = "acp-login";
        fx.sign_in("one@example.com", "refresh-1", "access-1");
        fx.send(sid, "turn one").await;
        fx.until("turn one", |fx| fx.idle_acp_pid(sid).is_some()).await;
        let first = fx.idle_acp_pid(sid).unwrap();

        fx.sign_in("one@example.com", "refresh-1", "a much longer refreshed access token");
        fx.mgr.recycle_stale_agy_acp_hosts();
        fx.send(sid, "turn two").await;
        fx.until("turn two", |fx| fx.shows(sid, "recovered!") == 2).await;
        fx.until("idle", |fx| fx.idle_acp_pid(sid).is_some()).await;
        assert_eq!(fx.idle_acp_pid(sid), Some(first), "a refresh must keep the host");

        fx.sign_in("two@example.com", "refresh-2", "access-2");
        fx.send(sid, "turn three").await;
        fx.until("turn three", |fx| fx.shows(sid, "recovered!") == 3).await;
        fx.until("idle", |fx| fx.idle_acp_pid(sid).is_some()).await;
        let second = fx.idle_acp_pid(sid).unwrap();
        assert_ne!(second, first);
        fx.until("the old host is gone", |_| gone(first)).await;
        assert!(fx.log_text().contains("session/resume"));

        // The refresh sweep retires an idle host too, but never one with background work.
        fx.sign_in("three@example.com", "refresh-3", "access-3");
        fx.mgr.state.lock().unwrap().background_turns.insert(second);
        fx.mgr.recycle_stale_agy_acp_hosts();
        assert_eq!(fx.idle_acp_pid(sid), Some(second));
        fx.mgr.state.lock().unwrap().background_turns.remove(&second);
        fx.mgr.recycle_stale_agy_acp_hosts();
        assert_eq!(fx.idle_acp_pid(sid), None);
        fx.until("the swept host is gone", |_| gone(second)).await;
        assert_eq!(fx.launches().len(), 2);
        fx.finish(sid).await;
    }

    /// The daemon handled the exit: it clears this record after it reported any failure.
    fn exit_handled(fx: &Fixture, sid: &str, pid: u32) -> bool {
        gone(pid)
            && !fx
                .home
                .join(format!(".multibot/active-turns/{sid}.json"))
                .exists()
    }

    fn assert_quiet(fx: &mut Fixture) {
        let events = fx.events();
        assert!(Fixture::failed_statuses(&events).is_empty(), "{events:?}");
        assert!(Fixture::live_errors(&events).is_empty(), "{events:?}");
    }

    /// The timer a finished turn arms unloads the host without an error, and the next prompt
    /// resumes the conversation on a fresh one with the same options.
    #[tokio::test]
    async fn an_idle_host_unloads_after_its_ttl_and_the_next_prompt_resumes() {
        let mut fx = fixture("idle-ttl", 0, "");
        let sid = "acp-idle-ttl";
        *fx.mgr.test_agy_acp_idle_ttl.lock().unwrap() = Some(Duration::from_millis(300));
        let picked = SessionOptions {
            permission: Some(PermissionLevel::FullAccess),
            ..Default::default()
        };
        fx.mgr
            .send_prompt(
                sid,
                AgentKind::Antigravity,
                fx.home.to_str(),
                "turn one",
                Some(picked.clone()),
                None,
            )
            .await
            .unwrap();
        fx.until("turn one", |fx| fx.shows(sid, "recovered!") == 1).await;
        fx.until("the host unloads", |fx| {
            !fx.mgr.state.lock().unwrap().active.contains_key(sid)
        })
        .await;
        let first = fx.launches()[0];
        fx.until("the exit", |fx| exit_handled(fx, sid, first)).await;
        assert!(!fx.mgr.is_session_busy(sid));
        assert!(MetadataStore::load(&fx.home).get(sid).is_some(), "the chat stays listed");
        assert_quiet(&mut fx);

        *fx.mgr.test_agy_acp_idle_ttl.lock().unwrap() = Some(Duration::from_secs(600));
        fx.send(sid, "turn two").await;
        fx.until("turn two", |fx| fx.shows(sid, "recovered!") == 2).await;
        fx.until("idle", |fx| fx.idle_acp_pid(sid).is_some()).await;
        assert_eq!(fx.launches().len(), 2);
        assert!(fx.log_text().contains("session/resume"));
        {
            let state = fx.mgr.state.lock().unwrap();
            assert_eq!(state.active[sid].running().unwrap().options, picked);
        }
        assert!(!fx.page(sid).iter().any(|m| m.text.starts_with("Antigravity error")));
        assert_quiet(&mut fx);
        fx.finish(sid).await;
    }

    /// An open turn, background work and a waiting prompt each keep the host loaded.
    #[tokio::test]
    async fn a_host_with_work_left_is_never_reaped() {
        let fx = fixture("idle-busy", 0, "");
        let sid = "acp-idle-busy";
        fx.send(sid, "turn one").await;
        fx.until("idle", |fx| fx.idle_acp_pid(sid).is_some()).await;
        let pid = fx.idle_acp_pid(sid).unwrap();
        let set_busy = |busy: bool| {
            let mut state = fx.mgr.state.lock().unwrap();
            state.active.get_mut(sid).unwrap().running_mut().unwrap().busy = busy;
        };
        let reap = || {
            fx.mgr.reap_idle_agy_acp_hosts(Duration::ZERO);
            fx.mgr.active_session_pids().get(sid).copied()
        };

        set_busy(true);
        assert_eq!(reap(), Some(pid), "open turn");
        set_busy(false);

        fx.mgr.finish_acp_turn(sid, pid, None, true);
        assert_eq!(reap(), Some(pid), "a tool call its turn left open");
        fx.mgr.unload_idle_agy_acp_host(sid);
        assert_eq!(fx.idle_acp_pid(sid), Some(pid), "Done spares it too");
        fx.mgr.finish_acp_turn(sid, pid, None, false);

        fx.mgr.state.lock().unwrap().background_turns.insert(pid);
        assert_eq!(reap(), Some(pid), "background work");
        fx.mgr.state.lock().unwrap().background_turns.remove(&pid);

        let waiting = QueuedPrompt {
            forcing: false,
            acp_retried: false,
            message_id: "waiting".into(),
            agent: AgentKind::Antigravity,
            cwd: None,
            text: "still queued".into(),
            options: None,
            room: None,
        };
        fx.mgr
            .state
            .lock()
            .unwrap()
            .queues
            .insert(sid.into(), VecDeque::from([waiting]));
        assert_eq!(reap(), Some(pid), "waiting prompt");
        fx.mgr.state.lock().unwrap().queues.remove(sid);

        fx.mgr.reap_idle_agy_acp_hosts(Duration::from_secs(600));
        assert_eq!(fx.idle_acp_pid(sid), Some(pid), "not due yet");
        assert_eq!(reap(), None);
        fx.until("the host is gone", |_| gone(pid)).await;
        fx.finish(sid).await;
    }

    /// Done unloads an idle `agy` host at once, but never an open turn or a Codex host.
    #[tokio::test]
    async fn done_unloads_only_an_idle_agy_host() {
        let mut fx = fixture("idle-done", 0, "");
        let done = |sid: &'static str| {
            let mgr = Arc::clone(&fx.mgr);
            async move {
                mgr.archive_session(
                    &mgr.out_tx,
                    sid.into(),
                    AgentKind::Antigravity,
                    String::new(),
                    false,
                )
                .await;
            }
        };
        for sid in ["done-idle", "done-busy", "done-codex"] {
            fx.send(sid, "turn one").await;
            fx.until("idle", |fx| fx.idle_acp_pid(sid).is_some()).await;
        }
        let pids = fx.mgr.active_session_pids();
        {
            let mut state = fx.mgr.state.lock().unwrap();
            let busy = state.active.get_mut("done-busy").unwrap();
            busy.running_mut().unwrap().busy = true;
            // A `codex app-server` slot looks the same but has no Antigravity login.
            state.agy_logins.remove(&pids["done-codex"]);
        }
        for sid in ["done-idle", "done-busy", "done-codex"] {
            done(sid).await;
        }
        let left = fx.mgr.active_session_pids();
        assert!(!left.contains_key("done-idle"));
        assert_eq!(left.get("done-busy"), pids.get("done-busy"));
        assert_eq!(left.get("done-codex"), pids.get("done-codex"));
        fx.until("the exit", |fx| exit_handled(fx, "done-idle", pids["done-idle"]))
            .await;
        assert!(!gone(pids["done-busy"]) && !gone(pids["done-codex"]));
        assert!(!ArchiveStore::load(&fx.home).archived["done-idle"].kill_process);
        assert_quiet(&mut fx);
        fx.mgr.stop_session("done-busy").await;
        fx.finish("done-codex").await;
    }
}
