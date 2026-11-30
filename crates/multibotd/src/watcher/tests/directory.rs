use super::*;

#[tokio::test]
async fn codex_directory_watch_ignores_unheld_and_dissolved_rollouts() {
    use crate::providers::SessionMetaEntry;
    let home = temp_home("codex-lifecycle");
    let dir = home.join(".codex/sessions/2026/11/28");
    fs::create_dir_all(&dir).unwrap();
    let ids = [
        "11111111-2222-3333-4444-555555555555",
        "aaaaaaaa-2222-3333-4444-555555555555",
        "bbbbbbbb-2222-3333-4444-555555555555",
    ];
    let paths = ids.map(|id| dir.join(format!("rollout-{id}.jsonl")));
    let mut metadata = MetadataStore::default();
    for i in 0..2 {
        metadata.sessions.insert(
            ids[i].into(),
            SessionMetaEntry {
                agent: Some(AgentKind::Codex),
                source_path: Some(paths[i].to_string_lossy().into()),
                ..Default::default()
            },
        );
    }
    metadata.save(&home).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    pm.archive_session(
        &tx,
        ids[1].into(),
        AgentKind::Codex,
        paths[1].to_string_lossy().into(),
        true,
    )
    .await;
    while rx.try_recv().is_ok() {}
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_directory();
    for (id, path) in ids.iter().zip(&paths) {
        fs::write(
            path,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"/repo\"}}}}\n"
            ),
        )
        .unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    let mut seen = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let ServerEvent::SessionUpdated { session } = event {
            seen.push(session.id);
        }
    }
    assert!(!seen.is_empty(), "live Codex session must still appear");
    assert!(
        seen.iter().all(|id| id == ids[0]),
        "stray rollouts: {seen:?}"
    );
    wm.shutdown().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn watch_directory_emits_session_updated_and_skips_missing_roots() {
    let home = temp_home("dirwatch");
    let claude_proj = home.join(".claude/projects/demo");
    fs::create_dir_all(&claude_proj).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);

    // Codex & Antigravity roots do not exist; watch_directory must still succeed cleanly
    wm.watch_directory();
    tokio::time::sleep(Duration::from_millis(30)).await;

    let new_file = claude_proj.join("dir_sess.jsonl");
    fs::write(
        &new_file,
        r#"{"type":"user","uuid":"u1","cwd":"/demo","message":{"content":"from dir watch"}}"#
            .to_string()
            + "\n",
    )
    .unwrap();

    let ev = recv_matching(
        &mut rx,
        Duration::from_secs(2),
        |e| matches!(e, ServerEvent::SessionUpdated { session } if session.id == "dir_sess"),
    )
    .await
    .expect("SessionUpdated from WatchDirectory");
    if let ServerEvent::SessionUpdated { session } = ev {
        assert_eq!(session.title, "from dir watch");
        assert_eq!(session.agent, AgentKind::Claude);
    }

    wm.unwatch_directory();
    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn watch_directory_catches_late_created_claude_root_on_empty_home() {
    let home = temp_home("late-claude");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);

    // Call WatchDirectory on completely empty $HOME (no provider roots exist yet)
    wm.watch_directory();
    tokio::time::sleep(Duration::from_millis(30)).await;

    let late_dir = home.join(".claude/projects/p");
    fs::create_dir_all(&late_dir).unwrap();
    let late_file = late_dir.join("late.jsonl");
    fs::write(
        &late_file,
        r#"{"type":"user","uuid":"u1","cwd":"/demo","message":{"content":"late claude session"}}"#
            .to_string()
            + "\n",
    )
    .unwrap();

    let ev = recv_matching(
        &mut rx,
        Duration::from_secs(3),
        |e| matches!(e, ServerEvent::SessionUpdated { session } if session.id == "late"),
    )
    .await
    .expect("SessionUpdated for late-created Claude root");
    if let ServerEvent::SessionUpdated { session } = ev {
        assert_eq!(session.agent, AgentKind::Claude);
        assert_eq!(session.title, "late claude session");
    }

    wm.unwatch_directory();
    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn watch_directory_catches_late_created_multibot_history_root() {
    let home = temp_home("late-history");
    // Only .claude/projects exists initially; .multibot/history does NOT exist yet.
    fs::create_dir_all(home.join(".claude/projects/p")).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);

    wm.watch_directory();
    tokio::time::sleep(Duration::from_millis(30)).await;

    let hist_dir = home.join(".multibot/history");
    fs::create_dir_all(&hist_dir).unwrap();
    let late_file = hist_dir.join("late.history.jsonl");
    fs::write(
        &late_file,
        concat!(
            r#"{"type":"multibot_meta","session_id":"late-agy-1","agent":"antigravity","cwd":"/repo","title":"Late Agy"}"#,
            "\n",
            r#"{"type":"multibot_history","row":{"id":"u1","role":"user","text":"hello late agy"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let ev = recv_matching(
        &mut rx,
        Duration::from_secs(3),
        |e| matches!(e, ServerEvent::SessionUpdated { session } if session.id == "late-agy-1"),
    )
    .await
    .expect("SessionUpdated for late-created .multibot/history root");
    if let ServerEvent::SessionUpdated { session } = ev {
        assert_eq!(session.agent, AgentKind::Antigravity);
        assert_eq!(session.title, "Late Agy");
    }

    wm.unwatch_directory();
    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn watch_directory_discovers_managed_codex_replies() {
    let home = temp_home("managed-codex");
    let dir = home.join(".multibot/codex");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("managed.jsonl");
    fs::write(
        &path,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"managed\",\"cwd\":\"/repo\"}}\n",
    )
    .unwrap();
    crate::providers::MetadataStore::update(&home, |meta| {
        meta.sessions.insert(
            "managed".into(),
            crate::providers::SessionMetaEntry {
                agent: Some(AgentKind::Codex),
                source_path: Some(path.to_string_lossy().into()),
                ..Default::default()
            },
        );
    })
    .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_directory();
    use std::io::Write;
    writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{}", serde_json::json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Managed reply"}]}})).unwrap();
    let event = recv_matching(
        &mut rx,
        Duration::from_secs(3),
        |event| matches!(event, ServerEvent::SessionUpdated { session } if session.id == "managed"),
    )
    .await
    .expect("managed Codex directory update");
    assert!(
        matches!(event, ServerEvent::SessionUpdated { session } if session.agent == AgentKind::Codex)
    );
    wm.unwatch_directory();
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn watch_directory_picks_up_a_started_claude_session_record() {
    let home = temp_home("live-claude-start");
    let sid = "11111111-2222-3333-4444-555555555555";
    let cwd = "/work/inne";
    let project = home
        .join(".claude/projects")
        .join(crate::providers::claude::sanitize_claude_project_dir(cwd));
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(home.join(".claude/sessions")).unwrap();
    // The transcript already exists, so only the session record can raise the event.
    fs::write(
        project.join(format!("{sid}.jsonl")),
        concat!(
            r#"{"type":"user","uuid":"u1","cwd":"/work/inne","message":{"content":"first prompt"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_directory();
    tokio::time::sleep(Duration::from_millis(30)).await;

    fs::write(
        home.join(".claude/sessions")
            .join(format!("{}.json", std::process::id())),
        format!(
            r#"{{"pid":{},"sessionId":"{sid}","cwd":"{cwd}","kind":"interactive","name":"inne Design Lead"}}"#,
            std::process::id()
        ),
    )
    .unwrap();

    let ev = recv_matching(
        &mut rx,
        Duration::from_secs(3),
        |e| matches!(e, ServerEvent::SessionUpdated { session } if session.id == sid),
    )
    .await
    .expect("SessionUpdated from a started Claude session record");
    if let ServerEvent::SessionUpdated { session } = ev {
        assert_eq!(session.agent, AgentKind::Claude);
        assert_eq!(session.title, "inne Design Lead");
    }

    wm.unwatch_directory();
    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn watch_directory_refreshes_a_session_when_its_claude_record_disappears() {
    let home = temp_home("live-claude-stop");
    let sid = "22222222-3333-4444-5555-666666666666";
    let cwd = "/work/inne";
    let project = home
        .join(".claude/projects")
        .join(crate::providers::claude::sanitize_claude_project_dir(cwd));
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(home.join(".claude/sessions")).unwrap();
    fs::write(
        project.join(format!("{sid}.jsonl")),
        concat!(
            r#"{"type":"user","uuid":"u1","cwd":"/work/inne","message":{"content":"first prompt"}}"#,
            "\n"
        ),
    )
    .unwrap();
    let record = home
        .join(".claude/sessions")
        .join(format!("{}.json", std::process::id()));

    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_directory();
    tokio::time::sleep(Duration::from_millis(30)).await;

    fs::write(
        &record,
        format!(
            r#"{{"pid":{},"sessionId":"{sid}","cwd":"{cwd}","kind":"interactive"}}"#,
            std::process::id()
        ),
    )
    .unwrap();
    recv_matching(
        &mut rx,
        Duration::from_secs(3),
        |e| matches!(e, ServerEvent::SessionUpdated { session } if session.id == sid),
    )
    .await
    .expect("SessionUpdated from a started Claude session record");

    fs::remove_file(&record).unwrap();

    let ev = recv_matching(
        &mut rx,
        Duration::from_secs(3),
        |e| matches!(e, ServerEvent::SessionUpdated { session } if session.id == sid),
    )
    .await
    .expect("SessionUpdated after the Claude session record went away");
    if let ServerEvent::SessionUpdated { session } = ev {
        assert_eq!(session.agent, AgentKind::Claude);
    }

    wm.unwatch_directory();
    let _ = fs::remove_dir_all(&home);
}
