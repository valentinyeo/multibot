use super::*;

fn hold_session(home: &Path, id: &str, agent: AgentKind, path: &Path) {
    MetadataStore::update(home, |metadata| {
        metadata.sessions.insert(
            id.into(),
            crate::providers::SessionMetaEntry {
                agent: Some(agent),
                source_path: Some(path.to_string_lossy().into()),
                ..Default::default()
            },
        );
    })
    .unwrap();
}

#[test]
fn live_claude_changes_skip_subagents_and_emit_exit_only_once() {
    let home = temp_home("live-record-filter");
    let cwd = "/repo";
    let project = home
        .join(".claude/projects")
        .join(crate::providers::claude::sanitize_claude_project_dir(cwd));
    fs::create_dir_all(&project).unwrap();
    let record = home.join("record.json");
    let mut known = HashMap::new();
    let changed = HashSet::from([record.clone()]);
    for id in ["agent-hidden", "normal"] {
        let transcript = project.join(format!("{id}.jsonl"));
        fs::write(&transcript, "{}\n").unwrap();
        fs::write(
            &record,
            serde_json::json!({
                "pid":i64::MAX, "sessionId":id, "cwd":cwd, "kind":"interactive"
            })
            .to_string(),
        )
        .unwrap();
        let targets = changed_live_claude_transcripts(&home, &changed, &mut known);
        if id == "agent-hidden" {
            assert!(targets.is_empty());
            assert!(known.is_empty());
        } else {
            assert_eq!(targets, vec![transcript.clone()]);
            fs::remove_file(&record).unwrap();
            assert_eq!(
                changed_live_claude_transcripts(&home, &changed, &mut known),
                vec![transcript]
            );
            assert!(changed_live_claude_transcripts(&home, &changed, &mut known).is_empty());
        }
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn directory_root_scan_and_session_emitter_skip_claude_subagents() {
    let home = temp_home("subagent-scan");
    let root = home.join(".claude/projects/demo");
    let normal = root.join("normal.jsonl");
    let hidden = [
        root.join("agent-one.jsonl"),
        root.join("parent/subagents/normal.jsonl"),
    ];
    for path in std::iter::once(&normal).chain(&hidden) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "{}\n").unwrap();
    }
    let mut watcher = notify::recommended_watcher(|_: notify::Result<Event>| {}).unwrap();
    let discovered = sync_dir_watches(
        &mut watcher,
        &[(home.join(".claude/projects"), AgentKind::Claude)],
        &mut Vec::new(),
        &mut HashSet::new(),
        &mut HashSet::new(),
        true,
    );
    assert_eq!(discovered, vec![fs::canonicalize(&normal).unwrap()]);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    for path in hidden {
        emit_session_updated(&home, &path, AgentKind::Claude, &pm, &tx);
    }
    assert!(rx.try_recv().is_err());
    drop(watcher);
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn directory_watch_only_shows_held_top_level_chats() {
    let home = temp_home("sidebar-filter");
    let root = home.join(".claude/projects/demo");
    fs::create_dir_all(&root).unwrap();
    let history = home.join(".multibot/history");
    fs::create_dir_all(&history).unwrap();
    let normal = root.join("managed.jsonl");
    hold_session(&home, "managed", AgentKind::Claude, &normal);
    let subagents = [
        (
            "agent-a31059bfa34e80125",
            root.join("agent-a31059bfa34e80125.jsonl"),
        ),
        ("nested", root.join("parent/subagents/nested.jsonl")),
    ];
    // Even stale metadata must not promote a subagent into a top-level chat.
    for (id, path) in &subagents {
        hold_session(&home, id, AgentKind::Claude, path);
    }
    let archived = root.join("archived.jsonl");
    hold_session(&home, "archived", AgentKind::Claude, &archived);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    pm.archive_session(
        &tx,
        "archived".into(),
        AgentKind::Claude,
        archived.to_string_lossy().into(),
        false,
    )
    .await;
    while rx.try_recv().is_ok() {}
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_directory();
    for path in [
        normal,
        archived,
        root.join("tmp-85.jsonl"),
        root.join("work-31.jsonl"),
    ]
    .into_iter()
    .chain(subagents.into_iter().map(|(_, path)| path))
    {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"hello\"}}\n",
        )
        .unwrap();
    }
    fs::write(history.join("untracked.history.jsonl"),
        "{\"type\":\"multibot_meta\",\"session_id\":\"stray-agy\",\"agent\":\"antigravity\",\"title\":\"Stray\"}\n").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    let mut seen = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let ServerEvent::SessionUpdated { session } = event {
            seen.push(session.id);
        }
    }
    wm.shutdown().await;
    fs::remove_dir_all(home).unwrap();
    assert!(!seen.is_empty(), "managed Claude chat must still appear");
    assert!(
        seen.iter().all(|id| id == "managed"),
        "sidebar leaks: {seen:?}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn directory_watch_filters_worker_records_but_keeps_interactive_and_hosted_chats() {
    use std::process::{Command, Stdio};
    let home = temp_home("worker-records");
    let cwd = "/work/inne";
    let project = home
        .join(".claude/projects")
        .join(crate::providers::claude::sanitize_claude_project_dir(cwd));
    fs::create_dir_all(&project).unwrap();
    let sessions = home.join(".claude/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_directory();
    let mut children = Vec::new();
    for (id, args, env) in [
        ("interactive", vec![], None),
        (
            "hosted",
            vec!["--print", "--input-format=stream-json"],
            None,
        ),
        ("tmp-85", vec!["-p", "one-shot relay"], None),
        ("work-31", vec!["--print", "research"], None),
        (
            "plan-pick",
            vec!["--print", "--input-format", "stream-json"],
            Some("PLAN_PICK_AUTHOR_MODEL"),
        ),
        ("subworker", vec![], Some("MULTIBOT_SESSION_ID")),
        ("ephemeral", vec!["--no-session-persistence"], None),
    ] {
        let mut command = Command::new("sh");
        command
            .args(["-c", "read ignored", "claude"])
            .args(args)
            .env_remove("PLAN_PICK_AUTHOR_MODEL")
            .env_remove("MULTIBOT_SESSION_ID")
            .stdin(Stdio::piped());
        if let Some(key) = env {
            command.env(key, "parent");
        }
        let child = command.spawn().unwrap();
        fs::write(
            project.join(format!("{id}.jsonl")),
            "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"hello\"}}\n",
        )
        .unwrap();
        fs::write(
            sessions.join(format!("{}.json", child.id())),
            serde_json::json!({"pid":child.id(),"sessionId":id,"cwd":cwd,"kind":"interactive"})
                .to_string(),
        )
        .unwrap();
        children.push(child);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    let mut seen = HashSet::new();
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let ServerEvent::SessionUpdated { session } = event {
            seen.insert(session.id);
        }
    }
    for mut child in children {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    wm.shutdown().await;
    fs::remove_dir_all(home).unwrap();
    assert_eq!(seen, HashSet::from(["interactive".into(), "hosted".into()]));
}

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
    hold_session(
        &home,
        "dir_sess",
        AgentKind::Claude,
        &claude_proj.join("dir_sess.jsonl"),
    );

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
    hold_session(
        &home,
        "late",
        AgentKind::Claude,
        &home.join(".claude/projects/p/late.jsonl"),
    );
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
    hold_session(
        &home,
        "late-agy-1",
        AgentKind::Antigravity,
        &home.join(".multibot/history/late.history.jsonl"),
    );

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
async fn watch_directory_does_not_revive_an_archived_live_claude_chat_on_exit() {
    let home = temp_home("archived-claude-stop");
    let cwd = "/repo";
    let project = home
        .join(".claude/projects")
        .join(crate::providers::claude::sanitize_claude_project_dir(cwd));
    fs::create_dir_all(&project).unwrap();
    let transcript = project.join("archived-live.jsonl");
    fs::write(&transcript, "{}\n").unwrap();
    let record = home.join(".claude/sessions/record.json");
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx.clone(), Arc::clone(&pm));
    wm.watch_directory();
    fs::write(
        &record,
        serde_json::json!({
            "pid": std::process::id(), "sessionId":"archived-live", "cwd":cwd, "kind":"interactive"
        })
        .to_string(),
    )
    .unwrap();
    recv_matching(&mut rx, Duration::from_secs(3),
        |event| matches!(event, ServerEvent::SessionUpdated { session } if session.id == "archived-live"))
        .await.expect("live chat must appear before being archived");
    pm.archive_session(
        &tx,
        "archived-live".into(),
        AgentKind::Claude,
        transcript.to_string_lossy().into(),
        false,
    )
    .await;
    while rx.try_recv().is_ok() {}
    fs::remove_file(&record).unwrap();
    let revived = recv_matching(&mut rx, Duration::from_millis(300), |event| {
        matches!(event, ServerEvent::SessionUpdated { .. })
    })
    .await;
    wm.shutdown().await;
    fs::remove_dir_all(home).unwrap();
    assert!(revived.is_none(), "archived chat was revived: {revived:?}");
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
        assert!(
            !session.working,
            "an exited Claude process must stop working"
        );
    }

    wm.unwatch_directory();
    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn directory_watch_ignores_non_jsonl_noise_but_keeps_new_jsonl_and_dirs() {
    let home = temp_home("no-noise");
    let project = home.join(".claude/projects/demo");
    fs::create_dir_all(&project).unwrap();
    let transcript = project.join("noisy.jsonl");
    hold_session(&home, "noisy", AgentKind::Claude, &transcript);
    let fresh = project.join("fresh-chat/fresh.jsonl");
    hold_session(&home, "fresh", AgentKind::Claude, &fresh);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let pm = ProcessManager::new(home.clone(), tx.clone());
    let mut wm = WatchManager::new(home.clone(), tx, pm);
    wm.watch_directory();
    tokio::time::sleep(Duration::from_millis(30)).await;

    fs::write(
        &transcript,
        r#"{"type":"user","uuid":"u1","message":{"content":"hello"}}"#.to_string()
            + "\n",
    )
    .unwrap();
    assert!(
        recv_matching(&mut rx, Duration::from_secs(2), |e| matches!(
            e,
            ServerEvent::SessionUpdated { session } if session.id == "noisy"
        ))
        .await
        .is_some(),
        "baseline transcript write must emit SessionUpdated"
    );
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Non-`.jsonl` files and ignored subdirectories must not produce SessionUpdated storms.
    let tool_results = project.join("tool-results");
    fs::create_dir_all(&tool_results).unwrap();
    let subagents = project.join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::write(subagents.join("nested.jsonl"), "{}\n").unwrap();
    for i in 0..20 {
        fs::write(tool_results.join(format!("out-{i}.txt")), "noise").unwrap();
        fs::write(project.join(format!(".tmp-{i}")), "noise").unwrap();
    }
    let noise = recv_matching(&mut rx, Duration::from_millis(250), |e| {
        matches!(e, ServerEvent::SessionUpdated { .. })
    })
    .await;
    assert!(
        noise.is_none(),
        "non-jsonl noise must not emit SessionUpdated: {noise:?}"
    );

    fs::create_dir_all(fresh.parent().unwrap()).unwrap();
    fs::write(
        &fresh,
        r#"{"type":"user","uuid":"u2","cwd":"/demo","message":{"content":"fresh dir chat"}}"#
            .to_string()
            + "\n",
    )
    .unwrap();
    assert!(
        recv_matching(&mut rx, Duration::from_secs(2), |e| matches!(
            e,
            ServerEvent::SessionUpdated { session } if session.id == "fresh"
        ))
        .await
        .is_some(),
        "transcript in a newly created subdirectory must still emit"
    );

    wm.unwatch_directory();
    let _ = fs::remove_dir_all(&home);
}
