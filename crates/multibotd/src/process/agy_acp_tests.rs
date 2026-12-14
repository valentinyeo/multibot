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
