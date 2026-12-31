use super::*;

#[cfg(unix)]
fn write_claude_catalog(home: &Path) {
    let dir = home.join(".claude/cache/model-catalog");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("live-cc.json"),
        json!({"fetchedAt": 1, "catalog": {"config": {"models": [
            {"id": "claude-opus-5-6", "name": "Opus 5.6", "section": "main"},
            {"id": "claude-sonnet-5-6", "name": "Sonnet 5.6", "section": "main"},
            {"id": "claude-opus-5-5", "name": "Opus 5.5", "section": "overflow"}
        ]}}})
        .to_string(),
    )
    .unwrap();
}

fn configure_agy(home: &Path, model: &str) {
    let dir = home.join(".gemini/antigravity-cli");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("settings.json"),
        json!({ "model": model }).to_string(),
    )
    .unwrap();
}

fn picked(model: &str) -> SessionOptions {
    SessionOptions {
        model: Some(model.into()),
        ..Default::default()
    }
}

/// Runs one Claude turn and returns the arguments the CLI was started with.
#[cfg(unix)]
async fn claude_turn(
    home: &Path,
    transcript_model: Option<&str>,
    stored: Option<&str>,
    options: Option<SessionOptions>,
) -> Vec<String> {
    let transcript = home.join("chat.jsonl");
    let mut rows = json!({"type":"user", "message":{"content":"prior"}}).to_string() + "\n";
    if let Some(model) = transcript_model {
        rows += &json!({"type":"assistant", "uuid":"a1", "message":{
            "role":"assistant", "model":model, "content":[{"type":"text", "text":"done"}]
        }})
        .to_string();
        rows.push('\n');
    }
    fs::write(&transcript, rows).unwrap();
    MetadataStore::update(home, |meta| {
        meta.sessions.insert(
            "chat".into(),
            SessionMetaEntry {
                agent: Some(AgentKind::Claude),
                source_path: Some(transcript.to_string_lossy().into()),
                model: stored.map(String::from),
                ..Default::default()
            },
        );
    })
    .unwrap();
    let (script, log) = options::fake_claude_args_recorder(home);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.to_path_buf(), tx);
    mgr.set_test_bin_override(Some(script));
    mgr.submit_prompt(
        "chat",
        AgentKind::Claude,
        home.to_str(),
        "Hello",
        false,
        options.as_ref(),
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(event) = rx.recv().await {
            if matches!(
                event,
                ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                }
            ) {
                return;
            }
        }
        panic!("missing exit event");
    })
    .await
    .unwrap();
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn claude_turns_on_an_older_opus_launch_and_save_the_newest_one() {
    for (name, transcript, stored, options) in [
        ("picked", None, None, Some(picked("claude-opus-5-5"))),
        ("alias", None, None, Some(picked("opus"))),
        ("saved", None, Some("claude-opus-5-5"), None),
        (
            "stale-client",
            Some("claude-opus-5-6"),
            Some("claude-opus-5-6"),
            Some(picked("claude-opus-5-5")),
        ),
        ("transcript", Some("claude-opus-5-5"), None, None),
    ] {
        let home = temp_home(&format!("claude-upgrade-{name}"));
        write_claude_catalog(&home);
        let args = claude_turn(&home, transcript, stored, options).await;
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--model", "claude-opus-5-6"]),
            "{name}: {args:?}"
        );
        assert!(args.iter().any(|arg| arg == "--resume"), "{name}");
        assert_eq!(
            MetadataStore::load(&home)
                .get("chat")
                .unwrap()
                .model
                .as_deref(),
            Some("claude-opus-5-6"),
            "{name}"
        );
        let _ = fs::remove_dir_all(&home);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn claude_turns_with_nothing_to_upgrade_keep_their_model() {
    for (name, transcript, stored, model) in [
        ("current", Some("claude-opus-5-6"), None, None),
        (
            "custom",
            Some("claude-opus-5-5"),
            Some("my-proxy"),
            Some("my-proxy"),
        ),
        (
            "ahead",
            None,
            Some("claude-opus-5-7"),
            Some("claude-opus-5-7"),
        ),
    ] {
        let home = temp_home(&format!("claude-keep-{name}"));
        write_claude_catalog(&home);
        let args = claude_turn(&home, transcript, stored, None).await;
        let launched = args
            .iter()
            .position(|arg| arg == "--model")
            .map(|at| args[at + 1].as_str());
        assert_eq!(launched, model, "{name}");
        assert_eq!(
            MetadataStore::load(&home)
                .get("chat")
                .unwrap()
                .model
                .as_deref(),
            model,
            "{name}"
        );
        let _ = fs::remove_dir_all(&home);
    }
}

#[test]
fn an_antigravity_upgrade_keeps_the_effort_the_old_id_carried() {
    let home = temp_home("agy-upgrade-effort");
    configure_agy(&home, "gemini-5-neon-high");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    for (old, effort, arg) in [
        (
            "gemini-4-neon-xhigh",
            Some(EffortLevel::Max),
            "gemini-5-neon-xhigh",
        ),
        ("gemini-4-neon", None, "gemini-5-neon-high"),
        (
            "Gemini 4 Neon (Low)",
            Some(EffortLevel::Low),
            "gemini-5-neon-low",
        ),
    ] {
        let sid = format!("chat {old}");
        let launched = mgr.launch_options(
            &sid,
            AgentKind::Antigravity,
            None,
            false,
            Some(&picked(old)),
        );
        assert_eq!(launched.model.as_deref(), Some("gemini-5-neon"));
        assert_eq!(launched.effort, effort);
        let args = build_antigravity_args(None, Some(&launched));
        assert!(args.windows(2).any(|pair| pair == ["--model", arg]));
        let stored = MetadataStore::load(&home).get(&sid).cloned().unwrap();
        assert_eq!(stored.model.as_deref(), Some("gemini-5-neon"));
        assert_eq!(stored.effort, effort);
    }
    fs::remove_dir_all(home).unwrap();
}

/// A release that lands mid-turn waits for that turn. The next one starts on it, and a client
/// that keeps sending the old id then stays on the same process.
#[cfg(unix)]
#[tokio::test]
async fn a_new_neon_release_replaces_a_warm_host_only_between_turns() {
    let home = temp_home("agy-upgrade-warm");
    let gated = fake_agy_gated(&home);
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(gated.bin));
    mgr.set_test_agy_acp(Some(false));
    let sid = "agy-upgrade";
    let send = |text: &'static str| {
        mgr.send_prompt(
            sid,
            AgentKind::Antigravity,
            None,
            text,
            Some(picked("gemini-4-neon")),
            None,
        )
    };
    let pid = || mgr.state.lock().unwrap().active[sid].running().unwrap().pid;

    send("first message").await.unwrap();
    wait_for_log_line(&gated.log, "--model gemini-4-neon-high").await;
    wait_for_running_flag(&mgr, sid, true).await;
    let old_pid = pid();

    configure_agy(&home, "Gemini 5 Neon (High)");
    let (_, queued) = send("second message").await.unwrap();
    assert!(queued.is_some(), "an open turn must not be cut off");
    assert_eq!(pid(), old_pid);

    fs::write(&gated.release, "").unwrap();
    wait_for_log_line(&gated.log, "--model gemini-5-neon-high").await;
    wait_for_log_line(&gated.log, "second message").await;
    wait_for_running_flag(&mgr, sid, false).await;
    let new_pid = pid();
    assert_ne!(new_pid, old_pid);
    assert_eq!(
        MetadataStore::load(&home)
            .get(sid)
            .unwrap()
            .model
            .as_deref(),
        Some("gemini-5-neon")
    );

    let (_, queued) = send("third message").await.unwrap();
    assert!(queued.is_none());
    wait_for_log_line(&gated.log, "third message").await;
    assert_eq!(pid(), new_pid);
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// Most Antigravity chats never picked a model, so the transcript says which one they run.
#[test]
fn a_warm_host_without_a_picked_model_upgrades_by_its_transcript_when_idle() {
    let home = temp_home("agy-upgrade-transcript");
    let sid = "agy-default";
    append_history_record(
        &hosted_history_path(&home, sid),
        &json!({"type":"multibot_meta", "session_id":sid, "model":"gemini-4-neon-high"}),
    )
    .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let running = SessionOptions::default();
    let check = |options: Option<&SessionOptions>, idle| {
        mgr.live_antigravity_options(sid, &running, options, idle)
    };
    assert_eq!(check(None, true), LiveOptions::Same);

    configure_agy(&home, "gemini-5-neon-high");
    assert_eq!(check(None, true), LiveOptions::UpgradeDue);
    assert_eq!(check(Some(&running), true), LiveOptions::UpgradeDue);
    assert_eq!(check(None, false), LiveOptions::Same);
    assert_eq!(check(Some(&running), false), LiveOptions::Same);
    assert_eq!(
        check(Some(&picked("gemini-4-carbon")), false),
        LiveOptions::Changed
    );

    let launched = mgr.launch_options(sid, AgentKind::Antigravity, None, false, None);
    assert_eq!(launched.model.as_deref(), Some("gemini-5-neon"));
    assert_eq!(launched.effort, Some(EffortLevel::High));
    assert_eq!(
        mgr.live_antigravity_options(sid, &launched, None, true),
        LiveOptions::Same
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn an_upgrade_waits_for_background_work_on_an_acp_host() {
    let home = temp_home("agy-upgrade-background");
    configure_agy(&home, "gemini-5-neon-high");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let (stdin_tx, _stdin_rx) = mpsc::unbounded_channel();
    let pid = 999_998;
    let sid = "agy-bg";
    let mut state = mgr.state.lock().unwrap();
    state.active.insert(
        sid.into(),
        ActiveSlot::Running(ActiveProcess {
            options: picked("gemini-4-neon"),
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
    state.background_turns.insert(pid);
    assert!(matches!(
        mgr.prepare_dispatch(&mut state, sid, AgentKind::Antigravity, None),
        Some(PreparedDispatch::Live { .. })
    ));
    state
        .active
        .get_mut(sid)
        .unwrap()
        .running_mut()
        .unwrap()
        .busy = false;
    state.background_turns.remove(&pid);
    assert!(matches!(
        mgr.prepare_dispatch(&mut state, sid, AgentKind::Antigravity, None),
        Some(PreparedDispatch::Launch { .. })
    ));
    drop(state);
    let _ = fs::remove_dir_all(home);
}
