use super::*;

#[test]
fn discovery_keeps_named_hosted_agy_session_over_raw_duplicates() {
    for native_link in [true, false] {
        let home = unique_temp_dir("agy-native-dedup");
        let native = "de860fa4-0000-0000-0000-000000000000";
        let hosted = "8ad9c3d6-0000-0000-0000-000000000000";
        let path = home.join(format!(
            ".gemini/antigravity-cli/brain/{native}/.system_generated/logs/transcript.jsonl"
        ));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"content\":\"Finished\"}\n",
        )
        .unwrap();
        let mut metadata = MetadataStore::default();
        for id in [hosted, native] {
            metadata.sessions.insert(
                id.into(),
                SessionMetaEntry {
                    title: (id == hosted).then(|| "Postbox Rust 2".into()),
                    agent: Some(AgentKind::Antigravity),
                    source_path: Some(path.to_string_lossy().into()),
                    native_session_id: native_link.then(|| native.into()),
                    workspace: (id == hosted).then(|| "Postbox".into()),
                    ..Default::default()
                },
            );
        }
        let active = HashSet::from([native.to_string()]);
        let none = HashSet::new();
        let archive = ArchiveStore::default();
        let live = LiveActivity::default();
        let workspaces = ServerWorkspaceIndex::default();
        let ctx = DiscoveryContext {
            active_session_ids: &active,
            active_session_pids: &std::collections::HashMap::new(),
            connected_session_ids: &none,
            metadata: &metadata,
            archive: &archive,
            live: &live,
            include_archived: false,
            server_workspaces: &workspaces,
        };
        let sessions = discover_all_sessions_with_ctx(&home, 10, &ctx);
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        assert_eq!(sessions[0].id, hosted);
        assert_eq!(sessions[0].native_session_id.as_deref(), Some(native));
        assert_eq!(sessions[0].title, "Postbox Rust 2");
        assert!(sessions[0].working);
        fs::remove_dir_all(home).unwrap();
    }
}

#[test]
fn discovery_merges_native_aliases_without_losing_freshness_or_other_agents() {
    let home = unique_temp_dir("agy-alias-dedup");
    let mut metadata = MetadataStore::default();
    for (id, agent, source, native, title, updated) in [
        (
            "hosted",
            AgentKind::Antigravity,
            "missing-hosted",
            Some("native"),
            Some("Postbox Rust 2"),
            10,
        ),
        (
            "native",
            AgentKind::Antigravity,
            "missing-native",
            None,
            None,
            30,
        ),
        (
            "other-agent",
            AgentKind::Codex,
            "missing-hosted",
            None,
            None,
            20,
        ),
    ] {
        metadata.sessions.insert(
            id.into(),
            SessionMetaEntry {
                title: title.map(String::from),
                agent: Some(agent),
                source_path: Some(home.join(source).to_string_lossy().into()),
                native_session_id: native.map(String::from),
                updated_at_ms: updated,
                ..Default::default()
            },
        );
    }
    let active = HashSet::from(["native".to_string()]);
    let none = HashSet::new();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &active,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &none,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: false,
        server_workspaces: &workspaces,
    };
    let sessions = discover_all_sessions_with_ctx(&home, 10, &ctx);
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    let agy = sessions
        .iter()
        .find(|s| s.agent == AgentKind::Antigravity)
        .unwrap();
    assert_eq!(agy.id, "hosted");
    assert_eq!(agy.title, "Postbox Rust 2");
    assert_eq!(agy.updated_at_ms, 30);
    assert!(agy.working);
    assert!(
        sessions
            .iter()
            .any(|s| s.id == "other-agent" && s.agent == AgentKind::Codex)
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn pi_cursor_metadata_and_connected_sessions_survive_active_pruning() {
    let home = unique_temp_dir("pi-cursor-held");
    let pi = home.join(".pi/agent/sessions/repo/date_pi-live.jsonl");
    let cursor = home.join(".cursor/projects/repo/agent-transcripts/cursor-live.jsonl");
    fs::create_dir_all(pi.parent().unwrap()).unwrap();
    fs::create_dir_all(cursor.parent().unwrap()).unwrap();
    fs::write(
        &pi,
        "{\"type\":\"session\",\"id\":\"pi-live\",\"cwd\":\"/repo\"}\n",
    )
    .unwrap();
    fs::write(
        &cursor,
        "{\"role\":\"user\",\"message\":{\"content\":\"hi\"}}\n",
    )
    .unwrap();
    let none = HashSet::new();
    let connected = HashSet::from(["pi-live".to_string(), "cursor-live".to_string()]);
    let mut metadata = MetadataStore::default();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &none,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &connected,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: false,
        server_workspaces: &workspaces,
    };
    assert_eq!(discover_all_sessions_with_ctx(&home, 10, &ctx).len(), 2);
    for (id, agent, source) in [
        ("pi-live", AgentKind::Pi, &pi),
        ("cursor-live", AgentKind::Cursor, &cursor),
    ] {
        metadata.sessions.insert(
            id.into(),
            SessionMetaEntry {
                agent: Some(agent),
                source_path: Some(source.to_string_lossy().into()),
                ..Default::default()
            },
        );
    }
    let ctx = DiscoveryContext {
        active_session_ids: &none,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &none,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: false,
        server_workspaces: &workspaces,
    };
    assert_eq!(discover_all_sessions_with_ctx(&home, 10, &ctx).len(), 2);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn default_discovery_hides_dead_history_even_with_1200_stale_transcripts() {
    let dir = unique_temp_dir("active-only");
    // 1,200 dead transcripts: months old and named by nothing.
    seed_claude_transcripts(&dir, "dead", 1200, 90 * 24 * 60);
    // 50 chats a person is working in, all with months-old transcripts, so recency can
    // not be what keeps them.
    let mut expected_live = Vec::new();
    let live_percent = |tag: &str, i: usize| format!("{tag}{i:07}-1111-2222-3333-444444444444");
    for i in 0..30 {
        let sid = live_percent("a", i);
        seed_claude_transcript_named(&dir, &sid, &format!("live-{i}"), 4 * 86_400);
        write_live_chat(&dir, &sid, &format!("live-claude-{i}"), 4 * 86_400);
        expected_live.push(sid);
    }
    for i in 0..20 {
        let sid = live_percent("b", i);
        seed_claude_transcript_named(&dir, &sid, &format!("live-old-{i}"), 2 * 86_400);
        write_live_chat(&dir, &sid, &format!("live-old-{i}"), 2 * 86_400);
        expected_live.push(sid);
    }

    let started = now_ms();
    let sessions = discover_all_sessions_owned(&dir, 100, false);
    let elapsed = now_ms() - started;

    assert_eq!(
        sessions.len(),
        50,
        "expected the 50 active sessions, got {}: {:?}",
        sessions.len(),
        sessions.iter().map(|s| &s.id).collect::<Vec<_>>()
    );
    let ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    for sid in &expected_live {
        assert!(
            ids.contains(sid.as_str()),
            "active session {sid} missing from default list"
        );
    }
    // A Claude chat is resumed by the id its transcript is named after.
    assert!(
        sessions
            .iter()
            .all(|s| s.native_session_id.as_deref() == Some(s.id.as_str()))
    );
    assert!(
        !sessions.iter().any(|s| s.title.starts_with("prompt")),
        "a stale transcript leaked into the default list"
    );
    assert!(
        elapsed < 2_000,
        "default discovery over 1,250 transcripts took {elapsed} ms"
    );

    // An explicit full listing still returns the history when asked for it.
    let everything = discover_all_sessions_owned(&dir, 2_000, true);
    assert_eq!(
        everything.len(),
        1_250,
        "include_archived should see every transcript, got {}",
        everything.len()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn antigravity_conversation_folder_matches_a_live_chat() {
    let dir = unique_temp_dir("agy-live-match");
    let live = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let dead = "0badc0de-249c-4f10-90d9-7ec49c2eeb53";
    seed_antigravity_transcript(&dir, live, "live agy", 30 * 86_400);
    seed_antigravity_transcript(&dir, dead, "dead agy", 30 * 86_400);
    for cid in [live, dead] {
        let compact = dir.join(format!(
            ".gemini/antigravity/brain/{cid}/.system_generated/logs/transcript.jsonl"
        ));
        let full = compact.with_file_name("transcript_full.jsonl");
        fs::copy(&compact, &full).unwrap();
        set_age(&full, 30 * 86_400);
    }
    write_live_antigravity_chat(&dir, live);

    let sessions = discover_all_sessions_owned(&dir, 50, false);
    let ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    assert!(
        ids.contains(live),
        "live Antigravity conversation missing: {ids:?}"
    );
    assert!(
        !ids.contains(dead),
        "an ended Antigravity conversation leaked: {ids:?}"
    );
    assert_eq!(sessions.len(), 1);
    assert!(Path::new(&sessions[0].source_path).ends_with("transcript_full.jsonl"));
    assert_eq!(sessions[0].native_session_id.as_deref(), Some(live));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn codex_rollout_name_matches_a_live_tupleid() {
    let dir = unique_temp_dir("codex-live-match");
    let live = "11111111-2222-3333-4444-555555555555";
    let dead = "99999999-2222-3333-4444-555555555555";
    for (sid, seconds_ago) in [(live, 40 * 86_400), (dead, 40 * 86_400)] {
        let path = dir
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("11")
            .join("26")
            .join(format!("rollout-2026-11-26-{sid}.jsonl"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\"}}}}\n"),
        )
        .unwrap();
        set_age(&path, seconds_ago);
    }
    write_live_chat(&dir, live, "live-codex", 40 * 86_400);

    let sessions = discover_all_sessions_owned(&dir, 50, false);
    let ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    assert!(ids.contains(live), "live Codex session missing: {ids:?}");
    assert_eq!(sessions[0].native_session_id.as_deref(), Some(live));
    assert!(
        !ids.contains(dead),
        "an ended Codex session leaked: {ids:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}
