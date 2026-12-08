use super::*;

#[tokio::test]
async fn watch_session_drains_single_burst_exceeding_4mib_without_stranding() {
    let home = temp_home("burst-4mib");
    let dir = home.join(".claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("burst.jsonl");
    fs::write(
        &path,
        r#"{"type":"user","uuid":"u0","message":{"content":"start"}}"#.to_string() + "\n",
    )
    .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        "burst".into(),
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

    // Build a single >4.5 MiB append burst ending with FINAL_SENTINEL
    let filler = "word ".repeat(20_000); // ~100 KiB spaced text (not base64)
    let mut burst = String::with_capacity(4_800_000);
    for i in 0..46 {
        burst.push_str(&format!(
            r#"{{"type":"assistant","uuid":"big-{i}","message":{{"content":[{{"type":"text","text":"chunk {i} {filler}"}}]}}}}"#
        ));
        burst.push('\n');
    }
    burst.push_str(
        r#"{"type":"assistant","uuid":"sentinel","message":{"content":[{"type":"text","text":"FINAL_SENTINEL"}]}}"#,
    );
    burst.push('\n');
    assert!(burst.len() > 4_500_000);

    // Write entire >4.5 MiB burst in one go (no second write!)
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(burst.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    let mut saw_sentinel = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let ServerEvent::HistoryAppend { messages, .. } = ev
            && messages
                .iter()
                .any(|m| m.id == "sentinel" && m.text == "FINAL_SENTINEL")
        {
            saw_sentinel = true;
            break;
        }
    }
    assert!(
        saw_sentinel,
        "FINAL_SENTINEL at end of >4.5 MiB single burst must be emitted without a second write"
    );

    wm.unwatch_session(None);
    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn watch_session_does_not_wedge_on_single_line_exceeding_4mib() {
    let home = temp_home("giant-single-4mib");
    let dir = home.join(".claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("giant_single.jsonl");
    fs::write(
        &path,
        r#"{"type":"user","uuid":"u0","message":{"content":"start"}}"#.to_string() + "\n",
    )
    .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        "giant_single".into(),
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

    // Append a single ~4.6 MiB complete JSONL line followed immediately by a normal message
    let mut giant_line = String::with_capacity(4_650_000);
    giant_line.push_str(
        r#"{"type":"assistant","uuid":"giant1","message":{"content":[{"type":"text","text":""#,
    );
    for _ in 0..2_300_000 {
        giant_line.push_str("a ");
    }
    giant_line.push_str("\"}]}}\n");
    assert!(giant_line.len() > 4_500_000);

    let follow_up = r#"{"type":"assistant","uuid":"follow1","message":{"content":[{"type":"text","text":"FOLLOW_UP_AFTER_GIANT"}]}}"#
        .to_string()
        + "\n";
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(giant_line.as_bytes()).unwrap();
        f.write_all(follow_up.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    let ev1 = recv_matching(&mut rx, Duration::from_secs(5), |e| {
        matches!(
            e,
            ServerEvent::HistoryAppend { messages, .. }
                if messages.iter().any(|m| m.id == "follow1" && m.text == "FOLLOW_UP_AFTER_GIANT")
        )
    })
    .await;
    assert!(
        ev1.is_some(),
        "FOLLOW_UP_AFTER_GIANT must arrive via HistoryAppend after a single >4 MiB JSONL line"
    );

    // Append a second normal message to verify the watcher remains completely live
    let still_alive = r#"{"type":"assistant","uuid":"alive1","message":{"content":[{"type":"text","text":"STILL_ALIVE_CHECK"}]}}"#
        .to_string()
        + "\n";
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(still_alive.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    let ev2 = recv_matching(&mut rx, Duration::from_secs(5), |e| {
        matches!(
            e,
            ServerEvent::HistoryAppend { messages, .. }
                if messages.iter().any(|m| m.id == "alive1" && m.text == "STILL_ALIVE_CHECK")
        )
    })
    .await;
    assert!(
        ev2.is_some(),
        "STILL_ALIVE_CHECK must arrive via HistoryAppend on subsequent writes"
    );

    wm.unwatch_session(None);
    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn watch_session_streams_live_400kib_and_1_5mib_base64_image_lines() {
    let home = temp_home("live-b64-stream");
    let dir = home.join(".claude/projects/p");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("live_b64.jsonl");
    fs::write(
        &path,
        r#"{"type":"user","uuid":"u0","message":{"content":"start"}}"#.to_string() + "\n",
    )
    .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_session(
        wm.out_tx.clone(),
        "live_b64".into(),
        path.clone(),
        AgentKind::Claude,
        false,
    )
    .await
    .unwrap();
    let init_offset = match recv_matching(&mut rx, Duration::from_secs(2), |e| {
        matches!(e, ServerEvent::History { .. })
    })
    .await
    .expect("initial History")
    {
        ServerEvent::History { latest_offset, .. } => latest_offset.unwrap_or(0),
        _ => unreachable!(),
    };

    // 1. Append a 400 KiB inline data:image/png;base64,... line
    let b64_400k = "A".repeat(400 * 1024);
    let line_400k = format!(
        "{{\"type\":\"assistant\",\"uuid\":\"a-400k\",\"message\":{{\"content\":\"Shot data:image/png;base64,{b64_400k}==\"}}}}\n"
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(line_400k.as_bytes()).unwrap();
        f.flush().unwrap();
    }
    let off1 = match recv_matching(&mut rx, Duration::from_secs(5), |e| {
        matches!(
            e,
            ServerEvent::HistoryAppend { messages, .. }
                if messages.iter().any(|m| m.id == "a-400k")
        )
    })
    .await
    .expect("HistoryAppend for 400 KiB base64 line")
    {
        ServerEvent::HistoryAppend {
            messages,
            latest_offset,
            probe_sha256,
            ..
        } => {
            let m = messages.iter().find(|m| m.id == "a-400k").unwrap();
            assert_eq!(m.text, "Shot [image omitted]");
            assert!(!m.text.contains(&"A".repeat(64)));
            assert_eq!(probe_sha256.as_deref().map(str::len), Some(64));
            let off = latest_offset.unwrap_or(0);
            assert!(off > init_offset);
            off
        }
        _ => unreachable!(),
    };

    // 2. Append a 1.5 MiB Anthropic structured base64 image line + normal follow-up line
    let b64_1_5m = "B".repeat(1_536 * 1024);
    let line_1_5m = format!(
        "{{\"type\":\"user\",\"uuid\":\"u-1_5m\",\"message\":{{\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"{b64_1_5m}\"}}}}]}}}}\n"
    );
    let line_follow =
        "{\"type\":\"assistant\",\"uuid\":\"a-follow\",\"message\":{\"content\":\"AFTER_B64\"}}\n";
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(line_1_5m.as_bytes()).unwrap();
        f.write_all(line_follow.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    let mut saw_1_5m = false;
    let mut saw_follow = false;
    let mut last_off = off1;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while (!saw_1_5m || !saw_follow)
        && let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await
    {
        if let ServerEvent::HistoryAppend {
            messages,
            latest_offset,
            probe_sha256,
            ..
        } = ev
        {
            assert_eq!(probe_sha256.as_deref().map(str::len), Some(64));
            if let Some(off) = latest_offset {
                assert!(off >= last_off);
                last_off = off;
            }
            for m in messages {
                if m.id == "u-1_5m" {
                    assert_eq!(m.text, "[image omitted]");
                    assert!(!m.text.contains(&"B".repeat(64)));
                    saw_1_5m = true;
                } else if m.id == "a-follow" {
                    assert_eq!(m.text, "AFTER_B64");
                    saw_follow = true;
                }
            }
        }
    }
    assert!(
        saw_1_5m,
        "1.5 MiB Anthropic base64 line must stream via HistoryAppend"
    );
    assert!(
        saw_follow,
        "follow-up line after 1.5 MiB base64 must stream via HistoryAppend"
    );

    wm.unwatch_session(None);
    let _ = fs::remove_dir_all(&home);
}
