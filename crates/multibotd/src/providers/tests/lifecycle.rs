use super::*;

#[test]
fn lifecycle_discovery_keeps_saved_archives_past_limit_without_importing_dead_history() {
    let home = unique_temp_dir("lifecycle-discovery");
    let mut metadata = MetadataStore::default();
    let mut archive = ArchiveStore::default();
    for (sid, keep, killed) in [
        ("active", false, false),
        ("done", true, false),
        ("dissolved", true, true),
        ("unrelated-history", false, false),
    ] {
        let path = antigravity::hosted_history_path(&home, sid);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{{\"type\":\"multibot_meta\",\"session_id\":\"{sid}\",\"agent\":\"antigravity\",\"title\":\"{sid}\"}}\n")).unwrap();
        if sid == "active" {
            metadata.sessions.insert(
                sid.into(),
                SessionMetaEntry {
                    agent: Some(AgentKind::Antigravity),
                    source_path: Some(path.to_string_lossy().into()),
                    ..Default::default()
                },
            );
        }
        if keep {
            archive.archived.insert(
                sid.into(),
                ArchivedEntry {
                    archived_at_ms: 1,
                    kill_process: killed,
                    agent: Some(AgentKind::Antigravity),
                    source_path: Some(path.to_string_lossy().into()),
                },
            );
        }
    }
    archive.archived.insert(
        "dissolved-shell".into(),
        ArchivedEntry {
            kill_process: true,
            archived_at_ms: 1,
            agent: Some(AgentKind::Shell),
            source_path: Some("tmux:dissolved-shell".into()),
        },
    );
    archive.save(&home).unwrap();
    let archive = ArchiveStore::load(&home);
    let active = HashSet::new();
    let live = LiveActivity::default();
    let workspaces = crate::server_workspaces::ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &active,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &active,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    let mut saved = Vec::new();
    append_archived_sessions(&ctx, &mut saved);
    let shell = saved.iter().find(|s| s.id == "dissolved-shell").unwrap();
    assert!(shell.archived && shell.archive_kill_process);
    assert_eq!(shell.source_path, "tmux:dissolved-shell");
    let archived = discover_live_sessions_with_ctx(&home, 50, &ctx);
    let killed_shell = archived
        .iter()
        .find(|shell| shell.id == "dissolved-shell")
        .unwrap();
    assert!(killed_shell.archived && killed_shell.shell_attached.is_none());
    append_archived_sessions(&ctx, &mut saved);
    assert_eq!(
        saved.iter().filter(|s| s.id == "dissolved-shell").count(),
        1
    );
    let sessions: Vec<_> = discover_lifecycle_sessions_with_ctx(&home, 1, &ctx)
        .into_iter()
        .filter(|session| session.agent != AgentKind::Shell)
        .collect();
    assert_eq!(sessions.len(), 3);
    assert!(!sessions.iter().any(|s| s.id == "unrelated-history"));
    let dissolved = sessions.iter().find(|s| s.id == "dissolved").unwrap();
    assert!(dissolved.archived && dissolved.archive_kill_process);
    let done = sessions.iter().find(|s| s.id == "done").unwrap();
    assert!(done.archived && !done.archive_kill_process);
    assert!(!sessions.iter().find(|s| s.id == "active").unwrap().archived);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn archived_multibot_hosted_antigravity_chat_leaves_the_default_list() {
    let dir = unique_temp_dir("agy-archived");
    let sid = "7a1c9e2d-1111-4222-8333-944455556666";
    let live = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";

    // Two Multibot-hosted chats: one stays open, one gets archived.
    for (id, title) in [(sid, "Archived agy"), (live, "Open agy")] {
        let path = antigravity::hosted_history_path(&dir, id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            format!(
                "{{\"type\":\"multibot_meta\",\"session_id\":\"{id}\",\"agent\":\"antigravity\",\"cwd\":\"/repo\",\"title\":\"{title}\"}}\n"
            ),
        )
        .unwrap();
    }

    let mut meta = MetadataStore::default();
    for id in [sid, live] {
        meta.sessions.insert(
            id.to_string(),
            SessionMetaEntry {
                title: None,
                cwd: Some("/repo".into()),
                agent: Some(AgentKind::Antigravity),
                source_path: Some(
                    antigravity::hosted_history_path(&dir, id)
                        .to_string_lossy()
                        .to_string(),
                ),
                native_session_id: None,
                workspace: None,
                archived: None,
                last_human_input_ms: None,
                model: None,
                effort: None,
                model: None,
                effort: None,
                updated_at_ms: 1,
            },
        );
    }
    meta.save(&dir).unwrap();

    // Before archiving, both chats are listed.
    let before = discover_all_sessions_owned(&dir, 50, false);
    let ids: HashSet<&str> = before.iter().map(|s| s.id.as_str()).collect();
    assert!(
        ids.contains(sid) && ids.contains(live),
        "both chats should list: {ids:?}"
    );

    // Archiving keeps `metadata.json`, so the id stays held open. It must still leave
    // the default list, and stay reachable only with `include_archived`.
    let mut archive = ArchiveStore::default();
    archive.archived.insert(
        sid.to_string(),
        ArchivedEntry {
            kill_process: true,
            archived_at_ms: 2,
            agent: Some(AgentKind::Antigravity),
            source_path: Some(
                antigravity::hosted_history_path(&dir, sid)
                    .to_string_lossy()
                    .to_string(),
            ),
        },
    );
    archive.save(&dir).unwrap();

    let after = discover_all_sessions_owned(&dir, 50, false);
    let ids: HashSet<&str> = after.iter().map(|s| s.id.as_str()).collect();
    assert!(
        !ids.contains(sid),
        "an archived Multibot-hosted Antigravity chat leaked into the default list: {ids:?}"
    );
    assert!(
        ids.contains(live),
        "the open chat must stay listed: {ids:?}"
    );

    let all = discover_all_sessions_owned(&dir, 50, true);
    let ids: HashSet<&str> = all.iter().map(|s| s.id.as_str()).collect();
    assert!(
        ids.contains(sid),
        "an archived chat must stay reachable with include_archived: {ids:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn legacy_custom_chat_names_win_over_the_transcript_title_but_lose_to_a_manual_rename() {
    let dir = unique_temp_dir("legacy-names");
    let state_root = dir.join(".local").join("state").join("multiprompt");
    // One live chat per provider, each named in the legacy app.
    let claude = "6f353a80-d3df-4e44-88aa-edcc6c2b8999";
    let agy = "cfcfd749-fda1-40bb-b70b-0b3db1c69b2f";
    let codex_sid = "9738e6e1-a533-4db7-823d-3e04af268ccb";
    let codex_rollout = "01a213db-1d2a-7783-8245-01b6e818b48a";
    seed_claude_transcript_named(&dir, claude, "first prompt of the claude chat", 60);
    write_live_chat(&dir, claude, "live-8bc7bac", 60);
    seed_antigravity_transcript(&dir, agy, "first prompt of the agy chat", 60);
    write_live_antigravity_chat(&dir, agy);
    let rollout = dir
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("11")
        .join("26")
        .join(format!("rollout-2026-11-26-{codex_rollout}.jsonl"));
    fs::create_dir_all(rollout.parent().unwrap()).unwrap();
    fs::write(
        &rollout,
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{codex_rollout}\"}}}}\n"),
    )
    .unwrap();
    set_age(&rollout, 60);
    let host = state_root.join("agent-host");
    fs::create_dir_all(&host).unwrap();
    let stem = &sha256_hex(format!("codex:{codex_sid}").as_bytes())[..32];
    fs::write(
        host.join(format!("{stem}.config.json")),
        format!(
            r#"{{"enabled":true,"provider":"codex","sid":"{codex_sid}","tmux":"live-4b135e3"}}"#
        ),
    )
    .unwrap();
    fs::write(
        host.join(format!("{stem}.state.json")),
        format!(
            r#"{{"pid":{},"sid":"{codex_sid}","provider":"codex","native_session":"{codex_rollout}","tmux":"live-4b135e3"}}"#,
            std::process::id()
        ),
    )
    .unwrap();
    // Antigravity's own helper already wrote a `chat-names.json`, so rewrite it once with
    // every chat this test needs. Both legacy files stay read-only from here on.
    let chat_names = state_root.join("chat-names.json");
    fs::write(
        &chat_names,
        format!(
            concat!(
                r#"{{"live-8bc7bac":{{"name":"Poteto","sid":"{claude}"}},"#,
                r#""live-agy":{{"name":"HT AGY Lead","conversation":"{agy}"}},"#,
                r#""live-4b135e3":{{"name":"HT Features","sid":"{codex_sid}"}}}}"#,
            ),
            claude = claude,
            agy = agy,
            codex_sid = codex_sid,
        ),
    )
    .unwrap();
    let names_before = fs::read(&chat_names).unwrap();

    let sessions = discover_all_sessions_owned(&dir, 50, false);
    let title_of = |id: &str| {
        sessions
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.title.clone())
            .unwrap_or_else(|| panic!("session {id} missing: {sessions:?}"))
    };
    assert_eq!(title_of(claude), "Poteto", "Claude sid");
    assert_eq!(title_of(agy), "HT AGY Lead", "Antigravity conversation");
    assert_eq!(
        title_of(codex_rollout),
        "HT Features",
        "Codex native_session rollout id"
    );

    // A rename saved in Multibot's own metadata outranks the legacy name.
    let mut metadata = MetadataStore::load(&dir);
    metadata.sessions.insert(
        claude.to_string(),
        SessionMetaEntry {
            title: Some("Renamed In Multibot".to_string()),
            agent: Some(AgentKind::Claude),
            updated_at_ms: now_ms(),
            ..Default::default()
        },
    );
    metadata.save(&dir).unwrap();
    let sessions = discover_all_sessions_owned(&dir, 50, false);
    assert_eq!(
        sessions
            .iter()
            .find(|s| s.id == claude)
            .map(|s| s.title.as_str()),
        Some("Renamed In Multibot")
    );

    // Invariant #2: reading the legacy state never writes to it.
    assert_eq!(fs::read(&chat_names).unwrap(), names_before);
    assert!(!dir.join(".config/ZigShell").exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn archiving_and_new_sessions_update_the_default_list_immediately() {
    let dir = unique_temp_dir("archive-flip");
    let sid = "ddddddd1-1111-2222-3333-444444444444";
    seed_claude_transcript_named(&dir, sid, "archive me", 120);
    write_live_chat(&dir, sid, "live-archive-me", 120);

    let sessions = discover_all_sessions_owned(&dir, 50, false);
    assert_eq!(
        sessions.len(),
        1,
        "live session must be listed: {sessions:?}"
    );

    // Archiving through the daemon's own store drops it from the default list.
    let mut archive = ArchiveStore::default();
    archive.archived.insert(
        sid.to_string(),
        ArchivedEntry {
            kill_process: true,
            archived_at_ms: now_ms(),
            agent: Some(AgentKind::Claude),
            source_path: None,
        },
    );
    archive.save(&dir).unwrap();
    assert!(
        discover_all_sessions_owned(&dir, 50, false).is_empty(),
        "archived session must leave the default list"
    );
    assert_eq!(
        discover_all_sessions_owned(&dir, 50, true).len(),
        1,
        "archived session must stay reachable when explicitly requested"
    );

    // Unarchiving restores it.
    ArchiveStore::default().save(&dir).unwrap();
    assert_eq!(discover_all_sessions_owned(&dir, 50, false).len(), 1);

    // A chat spawned through Multibot is live through its metadata record, even before the
    // agent CLI wrote a first transcript byte.
    let fresh = "eeeeeee2-1111-2222-3333-444444444444";
    let mut meta = MetadataStore::load(&dir);
    meta.sessions.insert(
        fresh.to_string(),
        SessionMetaEntry {
            title: Some("New chat".into()),
            cwd: Some("/repo".into()),
            agent: Some(AgentKind::Claude),
            source_path: Some(
                dir.join(".claude/projects/-repo")
                    .join(format!("{fresh}.jsonl"))
                    .to_string_lossy()
                    .to_string(),
            ),
            native_session_id: None,
            workspace: None,
            archived: None,
            last_human_input_ms: None,
            model: None,
            effort: None,
            updated_at_ms: now_ms(),
        },
    );
    meta.save(&dir).unwrap();
    let sessions = discover_all_sessions_owned(&dir, 50, false);
    assert!(
        sessions.iter().any(|s| s.id == fresh),
        "a chat this daemon spawned must appear at once: {sessions:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn connected_sessions_stay_visible_with_no_live_legacy_record() {
    let dir = unique_temp_dir("connected-idle");
    let sid = "abababa4-1111-2222-3333-444444444444";
    seed_claude_transcript_named(&dir, sid, "idle connected", 45 * 86_400);

    // Nothing points at it: history, so it stays out.
    assert!(discover_all_sessions_owned(&dir, 50, false).is_empty());

    // The daemon holds it open and idle: it must be listed, but not as `working`.
    let metadata = MetadataStore::load(&dir);
    let archive = ArchiveStore::load(&dir);
    let live = LiveActivity::load(&dir);
    let busy = HashSet::new();
    let connected: HashSet<String> = [sid.to_string()].into_iter().collect();
    let server_workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &busy,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &connected,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: false,
        server_workspaces: &server_workspaces,
    };
    let sessions = discover_all_sessions_with_ctx(&dir, 50, &ctx);
    assert_eq!(sessions.len(), 1, "idle connected chat must be listed");
    assert!(!sessions[0].working, "idle chat must not report working");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn legacy_zigshell_archive_hides_chats_without_touching_its_file() {
    let dir = unique_temp_dir("legacy-archive");
    let sid = "fffffff3-1111-2222-3333-444444444444";
    seed_claude_transcript_named(&dir, sid, "legacy archived", 60);
    let legacy = dir.join(".config").join("ZigShell").join("archive.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let body = format!(
        r#"[{{"name":"Old","tmux_session":"live-legacy","csid":"{sid}","host":0,"ai_agent":1}}]"#
    );
    fs::write(&legacy, &body).unwrap();

    let sessions = discover_all_sessions_owned(&dir, 50, false);
    assert!(
        sessions.is_empty(),
        "legacy-archived chat must stay out of the default list: {sessions:?}"
    );
    assert_eq!(
        fs::read_to_string(&legacy).unwrap(),
        body,
        "the legacy archive must be read-only"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn metadata_and_archive_stores_persist_atomically() {
    let dir = unique_temp_dir("stores");
    let mut meta = MetadataStore::default();
    meta.sessions.insert(
        "s1".into(),
        SessionMetaEntry {
            title: Some("Custom Name".into()),
            cwd: Some("/repo".into()),
            agent: Some(AgentKind::Claude),
            source_path: Some("/tmp/s1.jsonl".into()),
            native_session_id: None,
            workspace: None,
            archived: None,
            last_human_input_ms: None,
            model: None,
            effort: None,
            updated_at_ms: 1234,
        },
    );
    meta.save(&dir).unwrap();
    let loaded_meta = MetadataStore::load(&dir);
    assert_eq!(
        loaded_meta.get("s1").and_then(|e| e.title.as_deref()),
        Some("Custom Name")
    );

    let mut arch = ArchiveStore::default();
    arch.archived.insert(
        "s1".into(),
        ArchivedEntry {
            kill_process: true,
            archived_at_ms: 5678,
            agent: Some(AgentKind::Claude),
            source_path: Some("/tmp/s1.jsonl".into()),
        },
    );
    arch.save(&dir).unwrap();
    let loaded_arch = ArchiveStore::load(&dir);
    assert!(loaded_arch.is_archived("s1"));
    assert!(!loaded_arch.is_archived("s2"));

    let _ = fs::remove_dir_all(&dir);
}
