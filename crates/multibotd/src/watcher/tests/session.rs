use super::*;

#[tokio::test]
async fn antigravity_watch_follows_first_native_transcript_without_polling() {
    use crate::providers::antigravity::{append_history_record, hosted_history_path};
    use serde_json::json;
    for filename in ["transcript.jsonl", "transcript_full.jsonl"] {
        let home = temp_home("agy-source-switch");
        let cid = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
        let mirror = hosted_history_path(&home, "new-chat");
        append_history_record(
            &mirror,
            &json!({"type":"multibot_meta", "session_id":"new-chat"}),
        )
        .unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let pm = ProcessManager::new(home.clone(), tx.clone());
        let mut wm = WatchManager::new(home.clone(), tx, pm);
        wm.watch_session(
            wm.out_tx.clone(),
            "new-chat".into(),
            mirror.clone(),
            AgentKind::Antigravity,
            false,
        )
        .await
        .unwrap();
        assert!(matches!(rx.recv().await, Some(ServerEvent::History { .. })));
        append_history_record(
            &mirror,
            &json!({"type":"multibot_meta", "session_id":"new-chat", "conversation_id":cid}),
        )
        .unwrap();
        // A ping through the watcher is not available, so wait for the metadata update.
        assert!(
            recv_matching(&mut rx, Duration::from_secs(3), |ev| matches!(
                ev,
                ServerEvent::SessionUpdated { .. }
            ))
            .await
            .is_some()
        );
        let native = home
            .join(".gemini/antigravity-cli/brain")
            .join(cid)
            .join(".system_generated/logs")
            .join(filename);
        fs::create_dir_all(native.parent().unwrap()).unwrap();
        append_history_record(
            &native,
            &json!({"type":"PLANNER_RESPONSE", "content":"First native reply"}),
        )
        .unwrap();
        assert!(recv_matching(&mut rx, Duration::from_secs(3), |ev| matches!(ev, ServerEvent::History { session_id, messages, .. } if session_id == "new-chat" && messages.iter().any(|m| m.text == "First native reply"))).await.is_some());
        append_history_record(
            &native,
            &json!({"type":"PLANNER_RESPONSE", "content":"Next native reply"}),
        )
        .unwrap();
        assert!(recv_matching(&mut rx, Duration::from_secs(3), |ev| matches!(ev, ServerEvent::HistoryAppend { messages, .. } if messages.iter().any(|m| m.text == "Next native reply"))).await.is_some());
        wm.shutdown().await;
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn antigravity_cached_compact_watch_upgrades_when_full_transcript_appears() {
    use crate::providers::antigravity::append_history_record;
    use serde_json::json;
    for full_exists in [false, true] {
        let home = temp_home("agy-full-upgrade");
        let cid = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
        let compact = home
            .join(".gemini/antigravity-cli/brain")
            .join(cid)
            .join(".system_generated/logs/transcript.jsonl");
        let full = compact.with_file_name("transcript_full.jsonl");
        let truncated = "[Title](https://example.com/\n<truncated 129 bytes>\n**After**";
        let text = "[Title](https://example.com/unbroken)\n\n**After**";
        append_history_record(
            &compact,
            &json!({"type":"PLANNER_RESPONSE", "content":truncated}),
        )
        .unwrap();
        let payload = format!("{}\n", json!({"type":"PLANNER_RESPONSE", "content":text}));
        if full_exists {
            fs::write(&full, &payload).unwrap();
        }
        let (tx, mut rx) = mpsc::unbounded_channel();
        let pm = ProcessManager::new(home.clone(), tx.clone());
        let mut wm = WatchManager::new(home.clone(), tx, pm);
        wm.watch_session(
            wm.out_tx.clone(),
            cid.into(),
            compact,
            AgentKind::Antigravity,
            false,
        )
        .await
        .unwrap();
        let expected = if full_exists { text } else { truncated };
        assert!(
            matches!(rx.recv().await, Some(ServerEvent::History { messages, .. }) if messages.last().is_some_and(|m| m.text == expected))
        );
        if !full_exists {
            fs::write(&full, payload).unwrap();
            assert!(recv_matching(&mut rx, Duration::from_secs(3), |ev| matches!(ev, ServerEvent::History { messages, .. } if messages.last().is_some_and(|m| m.text == text))).await.is_some());
        }
        append_history_record(
            &full,
            &json!({"type":"PLANNER_RESPONSE", "content":"Next full reply"}),
        )
        .unwrap();
        assert!(recv_matching(&mut rx, Duration::from_secs(3), |ev| matches!(ev, ServerEvent::HistoryAppend { messages, .. } if messages.iter().any(|m| m.text == "Next full reply"))).await.is_some());
        wm.shutdown().await;
        fs::remove_dir_all(home).unwrap();
    }
}

/// `agy` answers two prompts sent in the same second but writes only the newer one. The live
/// append carries both, and the record itself never looks like a chat to the directory watcher.
#[tokio::test]
async fn antigravity_live_append_restores_an_omitted_prompt_once() {
    use crate::providers::antigravity::{
        append_delivered_prompt, append_history_record, delivered_prompts_path,
    };
    use serde_json::json;
    let home = temp_home("agy-omitted-live");
    let cid = "b2896a5e-d440-4435-9751-8ff03c7091f4";
    let full = home
        .join(".gemini/antigravity-cli/brain")
        .join(cid)
        .join(".system_generated/logs/transcript_full.jsonl");
    let row = |kind: &str, time: &str, content: &str| {
        append_history_record(
            &full,
            &json!({"type":kind, "status":"DONE", "content":content,
                "created_at":format!("2026-12-26T{time}Z")}),
        )
        .unwrap();
    };
    let sent = |id: &str, time: &str, text: &str| {
        let ts = crate::providers::parse_iso_ms(&format!("2026-12-26T{time}Z")).unwrap();
        append_delivered_prompt(&home, cid, id, ts, text).unwrap();
    };
    row("USER_INPUT", "14:45:36", "judge my setup");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        cid.into(),
        full.clone(),
        AgentKind::Antigravity,
        false,
    )
    .await
    .unwrap();
    assert!(
        matches!(rx.recv().await, Some(ServerEvent::History { messages, .. }) if messages.len() == 1)
    );

    let mut appended = Vec::new();
    sent("d-669", "14:45:44.350", "have we closed ssh?");
    for (kind, time, content) in [
        ("USER_INPUT", "14:45:44", "port 22h?"),
        ("PLANNER_RESPONSE", "14:45:44", "Checking"),
        ("USER_INPUT", "14:45:50", "thanks"),
    ] {
        row(kind, time, content);
        let event = recv_matching(&mut rx, Duration::from_secs(3), |ev| {
            matches!(ev, ServerEvent::HistoryAppend { messages, .. }
                if messages.iter().any(|m| m.text == content))
        })
        .await;
        let Some(ServerEvent::HistoryAppend { messages, .. }) = event else {
            panic!("{content} was never appended");
        };
        appended.extend(messages.into_iter().map(|m| m.text));
    }
    assert_eq!(
        appended,
        ["have we closed ssh?", "port 22h?", "Checking", "thanks"]
    );

    let roots = [(
        fs::canonicalize(home.join(".multibot/history")).unwrap(),
        AgentKind::Antigravity,
    )];
    assert_eq!(
        classify_agent_for_path(&delivered_prompts_path(&home, cid), &roots),
        None
    );
    wm.shutdown().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn antigravity_mirror_recovers_native_replies_and_watches_native_appends() {
    use crate::providers::antigravity::{append_history_record, hosted_history_path};
    use serde_json::json;
    let home = temp_home("agy-authoritative");
    let cid = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let mirror = hosted_history_path(&home, "hosted");
    append_history_record(
        &mirror,
        &json!({"type":"multibot_meta", "session_id":"hosted", "conversation_id":cid}),
    )
    .unwrap();
    append_history_record(&mirror, &json!({"type":"multibot_history", "row":{"id":"old", "role":"assistant", "text":"Before restart"}})).unwrap();
    let native = home
        .join(".gemini/antigravity-cli/brain")
        .join(cid)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(native.parent().unwrap()).unwrap();
    append_history_record(
        &native,
        &json!({"type":"PLANNER_RESPONSE", "content":"Before restart"}),
    )
    .unwrap();
    append_history_record(
        &native,
        &json!({"type":"PLANNER_RESPONSE", "content":"Saved while daemon stopped"}),
    )
    .unwrap();
    let page = crate::continuity::read_page(
        &home,
        "hosted",
        AgentKind::Antigravity,
        &mirror,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        vec!["Before restart", "Saved while daemon stopped"]
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        "hosted".into(),
        mirror,
        AgentKind::Antigravity,
        false,
    )
    .await
    .unwrap();
    assert!(
        matches!(rx.recv().await, Some(ServerEvent::History { messages, .. }) if messages.len() == 2)
    );
    append_history_record(
        &native,
        &json!({"type":"PLANNER_RESPONSE", "content":"Native live reply"}),
    )
    .unwrap();
    let event = recv_matching(&mut rx, Duration::from_secs(3), |ev| matches!(ev, ServerEvent::HistoryAppend { messages, session_id, .. } if session_id == "hosted" && messages.iter().any(|m| m.text == "Native live reply"))).await;
    assert!(event.is_some(), "must tail native transcript, not mirror");
    wm.shutdown().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn switched_chat_watcher_preserves_history_and_translates_live_offsets() {
    use multibot_proto::{HandoverContext, HarnessChoice, SessionSummary};
    let home = temp_home("switch-watch");
    let original = home.join("original.jsonl");
    fs::write(
        &original,
        "{\"type\":\"assistant\",\"uuid\":\"old\",\"message\":{\"content\":\"Old reply\"}}\n",
    )
    .unwrap();
    let base = original.metadata().unwrap().len();
    crate::continuity::save(
        &home,
        "new",
        &crate::continuity::Handover {
            previous: SessionSummary {
                id: "original".into(),
                agent: AgentKind::Claude,
                source_path: original.to_string_lossy().into(),
                ..Default::default()
            },
            previous_end: base,
            target: HarnessChoice::defaults()[4].clone(),
            context: HandoverContext { turns: vec![] },
            started: true,
            previous_segments: Vec::new(),
            handover_note: None,
        },
    )
    .unwrap();
    let current = home.join("new.jsonl");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        "new".into(),
        current.clone(),
        AgentKind::Cursor,
        false,
    )
    .await
    .unwrap();
    let initial = recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::History { .. })
    })
    .await
    .unwrap();
    let ServerEvent::History {
        messages,
        latest_offset,
        ..
    } = initial
    else {
        unreachable!()
    };
    assert_eq!(messages[0].text, "Old reply");
    assert_eq!(latest_offset, Some(base));
    fs::write(
        &current,
        "{\"type\":\"assistant\",\"uuid\":\"new-reply\",\"message\":{\"content\":\"New reply\"}}\n",
    )
    .unwrap();
    let event = recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::HistoryAppend { .. })
    })
    .await
    .unwrap();
    let ServerEvent::HistoryAppend {
        messages,
        latest_offset,
        ..
    } = event
    else {
        unreachable!()
    };
    assert_eq!(messages[0].text, "New reply");
    assert_eq!(
        latest_offset,
        Some(base + current.metadata().unwrap().len())
    );
    wm.unwatch_session(Some("new"));
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn multi_session_concurrent_watch_and_selective_unwatch() {
    let home = temp_home("multi");
    let dir = home.join(".claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let path_a = dir.join("sessA.jsonl");
    let path_b = dir.join("sessB.jsonl");
    fs::write(
        &path_a,
        r#"{"type":"user","uuid":"a0","message":{"content":"init A"}}"#.to_string() + "\n",
    )
    .unwrap();
    fs::write(
        &path_b,
        r#"{"type":"user","uuid":"b0","message":{"content":"init B"}}"#.to_string() + "\n",
    )
    .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);

    wm.watch_session(
        wm.out_tx.clone(),
        "sessA".into(),
        path_a.clone(),
        AgentKind::Claude,
        false,
    )
    .await
    .unwrap();
    wm.watch_session(
        wm.out_tx.clone(),
        "sessB".into(),
        path_b.clone(),
        AgentKind::Claude,
        false,
    )
    .await
    .unwrap();

    // Drain initial History events
    let _ = recv_matching(
        &mut rx,
        Duration::from_secs(2),
        |e| matches!(e, ServerEvent::History { session_id, .. } if session_id == "sessA"),
    )
    .await
    .expect("initial History A");
    let _ = recv_matching(
        &mut rx,
        Duration::from_secs(2),
        |e| matches!(e, ServerEvent::History { session_id, .. } if session_id == "sessB"),
    )
    .await
    .expect("initial History B");

    // Append to A -> HistoryAppend for A
    let mut fa = OpenOptions::new().append(true).open(&path_a).unwrap();
    writeln!(
        fa,
        r#"{{"type":"assistant","uuid":"a1","message":{{"content":"reply A"}}}}"#
    )
    .unwrap();
    fa.flush().unwrap();
    drop(fa);

    let ev_a = recv_matching(
        &mut rx,
        Duration::from_secs(2),
        |e| matches!(e, ServerEvent::HistoryAppend { session_id, .. } if session_id == "sessA"),
    )
    .await
    .expect("HistoryAppend A");
    if let ServerEvent::HistoryAppend { messages, .. } = ev_a {
        assert_eq!(messages[0].text, "reply A");
    }

    // Unwatch A only -> B stays live!
    wm.unwatch_session(Some("sessA"));

    let mut fb = OpenOptions::new().append(true).open(&path_b).unwrap();
    writeln!(
        fb,
        r#"{{"type":"assistant","uuid":"b1","message":{{"content":"reply B"}}}}"#
    )
    .unwrap();
    fb.flush().unwrap();
    drop(fb);

    let ev_b = recv_matching(
        &mut rx,
        Duration::from_secs(2),
        |e| matches!(e, ServerEvent::HistoryAppend { session_id, .. } if session_id == "sessB"),
    )
    .await
    .expect("HistoryAppend B while A unwatched");
    if let ServerEvent::HistoryAppend { messages, .. } = ev_b {
        assert_eq!(messages[0].text, "reply B");
    }

    // Unwatch all (`None`) stops B
    wm.unwatch_session(None);
    tokio::time::sleep(Duration::from_millis(30)).await;
    while rx.try_recv().is_ok() {}

    let mut fb = OpenOptions::new().append(true).open(&path_b).unwrap();
    writeln!(
        fb,
        r#"{{"type":"assistant","uuid":"b2","message":{{"content":"after unwatch"}}}}"#
    )
    .unwrap();
    fb.flush().unwrap();
    drop(fb);

    let after = recv_matching(&mut rx, Duration::from_millis(120), |e| {
        matches!(e, ServerEvent::HistoryAppend { .. })
    })
    .await;
    assert!(after.is_none());

    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn watcher_handles_partial_line_and_atomic_rename_rotation() {
    let home = temp_home("partial-rot");
    let dir = home.join(".claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("stream.jsonl");
    fs::write(
        &path,
        r#"{"type":"user","uuid":"u1","message":{"content":"start"}}"#.to_string() + "\n",
    )
    .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        "stream".into(),
        path.clone(),
        AgentKind::Claude,
        false,
    )
    .await
    .unwrap();
    let _ = recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::History { .. })
    })
    .await
    .expect("initial History");

    // Write partial line WITHOUT '\n' -> must NOT emit HistoryAppend
    let mut f = OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(br#"{"type":"assistant","uuid":"a1","message":{"content":"half"#)
        .unwrap();
    f.flush().unwrap();

    let no_emit = recv_matching(&mut rx, Duration::from_millis(120), |e| {
        matches!(e, ServerEvent::HistoryAppend { .. })
    })
    .await;
    assert!(no_emit.is_none(), "partial line must not emit");

    // Finish line with '\n' -> emits cleanly
    f.write_all(b" complete\"}}\n").unwrap();
    f.flush().unwrap();
    drop(f);

    let ev = recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::HistoryAppend { .. })
    })
    .await
    .expect("completed line HistoryAppend");
    if let ServerEvent::HistoryAppend {
        messages,
        probe_sha256,
        ..
    } = ev
    {
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "half complete");
        assert_eq!(probe_sha256.as_deref().map(str::len), Some(64));
    }

    // Atomic rename replacement with different content (larger size) -> probe mismatch -> fresh History!
    let tmp = dir.join("stream.jsonl.tmp");
    fs::write(
        &tmp,
        concat!(
            r#"{"type":"user","uuid":"rot1","message":{"content":"completely replaced transcript line one"}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"rot2","message":{"content":"completely replaced transcript line two"}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"rot3","message":{"content":"completely replaced transcript line three"}}"#,
            "\n"
        ),
    )
    .unwrap();
    fs::rename(&tmp, &path).unwrap();

    let reset_ev = recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::History { .. })
    })
    .await
    .expect("rotation reset History");
    if let ServerEvent::History { messages, .. } = reset_ev {
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].id, "rot1");
    }

    wm.unwatch_session(None);
    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn new_chat_watches_missing_transcript_and_parent_until_first_message() {
    let home = temp_home("missing-parent");
    let path = home.join(".claude/projects/new/chat.jsonl");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        "chat".into(),
        path.clone(),
        AgentKind::Claude,
        false,
    )
    .await
    .unwrap();
    assert!(
        matches!(rx.try_recv(), Ok(ServerEvent::History { messages, has_more: false, .. }) if messages.is_empty())
    );
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        "{\"type\":\"user\",\"uuid\":\"first\",\"message\":{\"content\":\"Hello\"}}\n",
    )
    .unwrap();
    let event = recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::HistoryAppend { .. })
    })
    .await;
    assert!(
        matches!(event, Some(ServerEvent::HistoryAppend { messages, .. }) if messages[0].text == "Hello")
    );
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(
        file,
        "{{\"type\":\"assistant\",\"uuid\":\"reply\",\"message\":{{\"content\":\"Reply\"}}}}"
    )
    .unwrap();
    file.flush().unwrap();
    drop(file);
    let event = recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::HistoryAppend { .. })
    })
    .await;
    assert!(
        matches!(event, Some(ServerEvent::HistoryAppend { messages, .. }) if messages[0].text == "Reply")
    );
    wm.shutdown().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn watch_session_skip_initial_history_streams_only_new_appends() {
    let home = temp_home("skip-initial-history");
    let dir = home.join(".claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("skip.jsonl");
    fs::write(
        &path,
        "{\"type\":\"user\",\"uuid\":\"old\",\"message\":{\"content\":\"Already on screen\"}}\n",
    )
    .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        "skip".into(),
        path.clone(),
        AgentKind::Claude,
        true,
    )
    .await
    .unwrap();

    // The client asked for this page itself, so no snapshot comes back a second time.
    let snapshot = recv_matching(&mut rx, Duration::from_millis(300), |e| {
        matches!(e, ServerEvent::History { .. })
    })
    .await;
    assert!(
        snapshot.is_none(),
        "duplicate History snapshot: {snapshot:?}"
    );

    // `consumed_offset` still tracks the whole file, so the next append is exactly the new line.
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(
        file,
        "{{\"type\":\"assistant\",\"uuid\":\"new\",\"message\":{{\"content\":\"Fresh reply\"}}}}"
    )
    .unwrap();
    file.flush().unwrap();
    drop(file);
    let event = recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::HistoryAppend { .. })
    })
    .await;
    assert!(
        matches!(event.as_ref(), Some(ServerEvent::HistoryAppend { messages, .. }) if messages.len() == 1 && messages[0].text == "Fresh reply"),
        "expected only the new line, got {event:?}"
    );

    wm.shutdown().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn blocked_background_lane_does_not_delay_watched_replies() {
    let home = temp_home("blocked-background");
    let dir = home.join(".claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fast.jsonl");
    fs::write(
        &path,
        "{\"type\":\"user\",\"uuid\":\"old\",\"message\":{\"content\":\"Question\"}}\n",
    )
    .unwrap();

    let (disk_tx, disk) = spawn_disk_lane(std::thread::Builder::new()).unwrap();
    let (interactive_tx, interactive) = spawn_disk_lane(std::thread::Builder::new()).unwrap();
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let (started_tx, started) = tokio::sync::oneshot::channel();
    disk_tx
        .send(Box::new(move || {
            let _ = started_tx.send(());
            let _ = blocked.recv();
        }))
        .unwrap();
    started.await.unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::with_disk_lanes(home.clone(), tx, pm, disk_tx, interactive_tx);
    tokio::time::timeout(
        Duration::from_millis(500),
        wm.watch_session(
            wm.out_tx.clone(),
            "fast".into(),
            path.clone(),
            AgentKind::Claude,
            false,
        ),
    )
    .await
    .expect("opening a chat waited for the background lane")
    .unwrap();
    assert!(matches!(rx.try_recv(), Ok(ServerEvent::History { .. })));

    // Two appends, so a summary stuck behind the barrier cannot hold back the next reply either.
    for text in ["First reply", "Second reply"] {
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(
            file,
            "{{\"type\":\"assistant\",\"uuid\":\"{text}\",\"message\":{{\"content\":\"{text}\"}}}}"
        )
        .unwrap();
        drop(file);
        let mut early_summary = false;
        let reply = recv_matching(&mut rx, Duration::from_millis(500), |event| {
            early_summary |= matches!(event, ServerEvent::SessionUpdated { .. });
            matches!(event, ServerEvent::HistoryAppend { messages, .. } if messages.iter().any(|m| m.text == text))
        })
        .await;
        assert!(reply.is_some(), "{text} waited for the background lane");
        assert!(!early_summary, "the sidebar summary ran on the chat lane");
    }

    release.send(()).unwrap();
    assert!(
        recv_matching(&mut rx, Duration::from_secs(3), |event| matches!(
            event,
            ServerEvent::SessionUpdated { session } if session.id == "fast"
        ))
        .await
        .is_some(),
        "the sidebar summary must follow once the background lane is free"
    );

    wm.shutdown().await;
    drop(wm);
    disk.join().unwrap();
    interactive.join().unwrap();
    fs::remove_dir_all(home).unwrap();
}
