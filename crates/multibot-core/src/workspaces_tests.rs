use super::*;

#[test]
fn own_browser_profile_defaults_toggles_and_persists_only_for_real_workspaces() {
    let old: Workspace = serde_json::from_str(r#"{"id":"inne","name":"inne"}"#).unwrap();
    assert!(!old.own_browser_profile);
    let mut store = WorkspaceStore::new();
    let workspace = store.create_workspace("inne", None).unwrap();
    assert!(!workspace.own_browser_profile);
    for id in [
        DEFAULT_WORKSPACE_ID,
        ALL_WORKSPACES_ID,
        STARRED_WORKSPACE_ID,
        "missing",
    ] {
        assert_eq!(store.set_workspace_own_browser_profile(id, true), None);
    }
    assert_eq!(
        store.set_workspace_own_browser_profile(&workspace.id, true),
        Some(true)
    );
    let dir = unique_temp_dir("own-browser-profile");
    let path = dir.join("workspaces.json");
    store.save_to(&path).unwrap();
    let mut loaded = WorkspaceStore::load_from(&path).unwrap();
    assert!(
        loaded
            .workspace_by_id(&workspace.id)
            .unwrap()
            .own_browser_profile
    );
    assert_eq!(
        loaded.set_workspace_own_browser_profile(&workspace.id, false),
        Some(false)
    );
    loaded.save_to(&path).unwrap();
    assert!(
        !WorkspaceStore::load_from(&path)
            .unwrap()
            .workspace_by_id(&workspace.id)
            .unwrap()
            .own_browser_profile
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn list_recency_uses_assistant_activity_and_falls_back_only_when_absent() {
    let store = WorkspaceStore::new();
    let mut older = make_session("older", AgentKind::Claude, "Older", 100, false, false);
    let newer = make_session("newer", AgentKind::Claude, "Newer", 200, false, false);
    older.updated_at_ms = 9_000;
    for scope in [ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID] {
        let inputs = [make_input("host", &older), make_input("host", &newer)];
        let layout = store.compute_sidebar_layout(scope, &inputs, false, 10_000);
        assert_eq!(
            layout
                .recents
                .iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            ["newer", "older"]
        );
        assert_eq!(layout.recents[1].used_ms, 100);
        let rows = store.query_lifecycle(
            SessionLifecycle::Active,
            &InboxSplit::All,
            &inputs,
            false,
            "",
            10_000,
        );
        assert_eq!(
            rows.iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            ["newer", "older"]
        );
        assert_eq!(rows[1].last_activity_ms, 100);
    }
    older.last_assistant_ms = None;
    let inputs = [make_input("host", &older), make_input("host", &newer)];
    let layout = store.compute_sidebar_layout(ALL_WORKSPACES_ID, &inputs, false, 10_000);
    assert_eq!(layout.recents[0].session_id, "older");
    assert_eq!(layout.recents[0].used_ms, 9_000);
    let rows = store.query_lifecycle(
        SessionLifecycle::Active,
        &InboxSplit::All,
        &inputs,
        false,
        "",
        10_000,
    );
    assert_eq!(rows[0].session_id, "older");
    older.last_assistant_ms = Some(0);
    let inputs = [make_input("host", &older), make_input("host", &newer)];
    assert_eq!(
        store
            .compute_sidebar_layout(ALL_WORKSPACES_ID, &inputs, false, 10_000)
            .recents[0]
            .session_id,
        "newer"
    );
}

#[test]
fn deep_work_attention_policy_truth_table() {
    use multibot_proto::{
        EscalationSignal::{Notify, Silent},
        TurnOrigin::{Background, CrossSession, Human},
    };
    for origin in [Human, Background, CrossSession] {
        for escalation in [None, Some(Notify), Some(Silent)] {
            for permission in [false, true] {
                for attention in [false, true] {
                    let mut store = WorkspaceStore::new();
                    let mut session =
                        make_session("policy", AgentKind::Claude, "Policy", 1000, false, false);
                    let key = canonical_session_key("h", session.agent, &session.id);
                    store.archive_to_waiting_session(&key, 1000, &session);
                    session.last_turn_origin = origin;
                    session.escalation = escalation;
                    session.waiting_for_permission = permission;
                    session.needs_attention = attention;
                    session.last_assistant_id = Some("new-reply".into());
                    session.last_assistant_ms = Some(2000);
                    session.updated_at_ms = 2000;
                    let unread = permission
                        || escalation == Some(Notify)
                        || (origin == Human && escalation.is_none() && attention);
                    let wakes = permission
                        || escalation == Some(Notify)
                        || (origin == Human && escalation.is_none());
                    let case = format!(
                        "{origin:?}/{escalation:?}/permission={permission}/attention={attention}"
                    );
                    assert_eq!(store.is_session_unread(&key, &session), unread, "{case}");
                    assert_eq!(
                        store.auto_unarchive_waiting_if_active(&key, &session),
                        wakes,
                        "{case}"
                    );
                    assert_eq!(store.waiting_sessions.contains_key(&key), !wakes, "{case}");
                    for unread in [false, true] {
                        assert_eq!(
                            session_needs_you(&session, unread),
                            permission
                                || escalation == Some(Notify)
                                || attention
                                || (unread && origin == Human && escalation != Some(Silent)),
                            "{case}"
                        );
                    }
                    store.mark_session_read(&key, &session);
                    assert_eq!(
                        store.is_session_unread(&key, &session),
                        permission,
                        "{case}"
                    );
                }
            }
        }
    }
}

#[test]
fn silent_reply_overrides_manual_unread_but_permission_overrides_silence() {
    let mut store = WorkspaceStore::new();
    let mut session = SessionSummary {
        escalation: Some(multibot_proto::EscalationSignal::Silent),
        needs_attention: true,
        ..Default::default()
    };
    store.mark_session_unread("session");
    assert!(!store.is_session_unread("session", &session));
    session.waiting_for_permission = true;
    assert!(store.is_session_unread("session", &session));
}

#[test]
fn dissolved_shell_survives_save_reload_and_fresh_discovery() {
    let dir = unique_temp_dir("dissolved-shell-reload");
    let path = dir.join("workspaces.json");
    let dissolved = make_session(
        "shell-dead",
        AgentKind::Shell,
        "Dissolved",
        10,
        false,
        false,
    );
    let active = make_session("shell-live", AgentKind::Shell, "Active", 20, false, true);
    let key = canonical_session_key("VPS", dissolved.agent, &dissolved.id);
    let active_key = canonical_session_key("VPS", active.agent, &active.id);
    let mut store = WorkspaceStore::new();
    store.dissolve_session(&key, 30);
    store.save_to(&path).unwrap();
    let mut restored = WorkspaceStore::load_from(&path).unwrap();
    restored.reconcile_live_sessions([("VPS", &dissolved), ("VPS", &active)]);
    assert!(!restored.auto_unarchive_waiting_if_active(&key, &dissolved));
    assert_eq!(
        restored.session_lifecycle(&key, &dissolved, 40),
        SessionLifecycle::Dissolved
    );
    assert_eq!(
        restored.session_lifecycle(&active_key, &active, 40),
        SessionLifecycle::Active
    );
    let inputs = [make_input("VPS", &dissolved), make_input("VPS", &active)];
    let layout = restored.compute_sidebar_layout(ALL_WORKSPACES_ID, &inputs, false, 40);
    assert!(!layout.flat_display_order.contains(&key));
    assert!(layout.flat_display_order.contains(&active_key));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pi_cursor_session_keys_remain_distinct() {
    assert_eq!(agent_slug(AgentKind::Pi), "pi");
    assert_eq!(agent_slug(AgentKind::Cursor), "cursor");
    assert_ne!(
        canonical_session_key("host", AgentKind::Pi, "same"),
        canonical_session_key("host", AgentKind::Cursor, "same")
    );
}

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_DIR_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("multibot-ws-{label}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_session(
    id: &str,
    agent: AgentKind,
    title: &str,
    updated_at_ms: i64,
    needs_attention: bool,
    working: bool,
) -> SessionSummary {
    SessionSummary {
        id: id.to_string(),
        agent,
        title: title.to_string(),
        cwd: Some(format!("/repo/{id}")),
        source_path: format!("/tmp/{id}.jsonl"),
        updated_at_ms,
        working,
        last_assistant_id: if needs_attention {
            Some(format!("asst-{id}-{updated_at_ms}"))
        } else {
            None
        },
        last_assistant_preview: Some(format!("Preview for {title}")),
        last_assistant_ms: Some(updated_at_ms),
        needs_attention,
        ..Default::default()
    }
}

fn make_input<'a>(host: &'a str, summary: &'a SessionSummary) -> SessionInput<'a> {
    SessionInput {
        key: canonical_session_key(host, summary.agent, &summary.id),
        host,
        summary,
    }
}

#[test]
fn dissolved_workspace_preserves_all_chats_and_its_named_split_after_reload() {
    let mut store = WorkspaceStore::new();
    let workspace = store.create_workspace("Project", None).unwrap();
    let sessions: Vec<_> = (0..3)
        .map(|i| {
            make_session(
                &format!("workspace-{i}"),
                AgentKind::Claude,
                "Chat",
                100,
                false,
                false,
            )
        })
        .collect();
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let keys: Vec<_> = inputs.iter().map(|i| i.key.clone()).collect();
    for key in &keys {
        store.assign_session_workspace(key, &workspace.id);
    }
    store.assign_session_workspace("offline-chat", &workspace.id);
    store.archive_to_waiting_session(&keys[1], 100, &sessions[1]);
    store.hibernate_session(&keys[2], &sessions[2], Some(5000), None, true);
    store
        .dissolve_workspace(&workspace.id, &keys, 1000)
        .unwrap();
    let store: WorkspaceStore =
        serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
    assert!(
        !store
            .visible_workspaces(1000)
            .iter()
            .any(|w| w.id == workspace.id)
    );
    assert!(store.session_meta["offline-chat"].dissolved_at_ms.is_some());
    for lifecycle in [
        SessionLifecycle::Active,
        SessionLifecycle::Done,
        SessionLifecycle::Hibernated,
    ] {
        assert!(
            store
                .query_lifecycle(lifecycle, &InboxSplit::All, &inputs, false, "", 1000)
                .is_empty()
        );
        assert!(
            !store
                .lifecycle_inbox_splits(lifecycle, 1000)
                .contains(&InboxSplit::Workspace(workspace.id.clone()))
        );
    }
    let split = InboxSplit::Workspace(workspace.id.clone());
    assert!(
        store
            .lifecycle_inbox_splits(SessionLifecycle::Dissolved, 1000)
            .contains(&split)
    );
    let rows = store.query_lifecycle(
        SessionLifecycle::Dissolved,
        &split,
        &inputs,
        false,
        "",
        1000,
    );
    assert_eq!(rows.len(), 3);
    for row in rows {
        assert_eq!(store.effective_workspace_id(&row.session_key), workspace.id);
    }
}

#[test]
fn dissolving_general_is_refused_because_it_is_the_catch_all_bucket() {
    let mut store = WorkspaceStore::new();
    let session = make_session("general-chat", AgentKind::Claude, "Chat", 100, false, false);
    let input = make_input("h", &session);
    assert!(
        store
            .dissolve_workspace(DEFAULT_WORKSPACE_ID, std::slice::from_ref(&input.key), 1000)
            .is_err()
    );
    assert!(
        !store
            .workspace_by_id(DEFAULT_WORKSPACE_ID)
            .unwrap()
            .archived
    );
    assert_eq!(store.default_workspace_id(), DEFAULT_WORKSPACE_ID);
    assert_eq!(
        store.effective_workspace_id(&input.key),
        DEFAULT_WORKSPACE_ID
    );
    assert_eq!(
        store
            .query_lifecycle(
                SessionLifecycle::Active,
                &InboxSplit::Workspace(DEFAULT_WORKSPACE_ID.into()),
                &[input],
                false,
                "",
                1000
            )
            .len(),
        1
    );
}

#[test]
fn lifecycle_views_share_workspace_splits_and_sidebar_only_shows_active() {
    let mut store = WorkspaceStore::new();
    let now = now_unix_ms();
    let workspace = store.create_workspace("Project", None).unwrap();
    let mut sessions: Vec<_> = (0..4)
        .map(|i| {
            make_session(
                &format!("life-{i}"),
                AgentKind::Claude,
                "Chat",
                100,
                false,
                false,
            )
        })
        .collect();
    let keys: Vec<_> = sessions
        .iter()
        .map(|s| canonical_session_key("h", s.agent, &s.id))
        .collect();
    for key in &keys {
        store.assign_session_workspace(key, &workspace.id);
    }
    store.archive_to_waiting_session(&keys[1], now, &sessions[1]);
    store.hibernate_session(&keys[2], &sessions[2], Some(now + 1000), None, true);
    store.dissolve_session(&keys[3], now);
    sessions[3].archived = true;
    sessions[3].archive_kill_process = true;
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    for (idx, lifecycle) in SessionLifecycle::ALL.into_iter().enumerate() {
        for split in [InboxSplit::All, InboxSplit::Workspace(workspace.id.clone())] {
            let rows = store.query_lifecycle(lifecycle, &split, &inputs, false, "", now);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].session_key, keys[idx]);
        }
    }
    let layout = store.compute_sidebar_layout(&workspace.id, &inputs, false, now);
    assert_eq!(layout.recents.len(), 1);
    assert_eq!(layout.recents[0].session_key, keys[0]);
}

#[test]
fn hibernate_modes_reply_timer_and_dissolved_precedence_survive_serde() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("life", AgentKind::Claude, "Chat", 100, false, false);
    session.last_assistant_id = Some("a1".into());
    let key = canonical_session_key("h", session.agent, &session.id);
    let now = now_unix_ms();
    assert!(!SessionMeta::default().hibernate_wake_on_reply);
    assert!(
        !serde_json::from_str::<SessionMeta>("{}")
            .unwrap()
            .hibernate_wake_on_reply
    );
    for wake_on_reply in [true, false] {
        store.hibernate_session(
            &key,
            &session,
            Some(now + 1000),
            Some("note"),
            wake_on_reply,
        );
        let saved = serde_json::to_string(&store).unwrap();
        store = serde_json::from_str(&saved).unwrap();
        let mut metadata_only = session.clone();
        metadata_only.updated_at_ms = 500;
        metadata_only.working = true;
        assert!(!store.auto_unarchive_waiting_if_active(&key, &metadata_only));
        let mut reply = session.clone();
        reply.last_assistant_id = Some("a2".into());
        reply.last_assistant_ms = Some(200);
        assert_eq!(
            store.auto_unarchive_waiting_if_active(&key, &reply),
            wake_on_reply
        );
        assert_eq!(
            store.session_lifecycle(&key, &reply, now),
            if wake_on_reply {
                SessionLifecycle::Active
            } else {
                SessionLifecycle::Hibernated
            }
        );
        store.wake_due_sessions(now + 1000);
        assert_eq!(
            store.session_lifecycle(&key, &reply, now + 1000),
            SessionLifecycle::Active
        );
    }
    store.hibernate_session(&key, &session, Some(now + 1000), None, false);
    store.record_session_input(&key, now);
    assert_eq!(
        store.session_lifecycle(&key, &session, now),
        SessionLifecycle::Active
    );
    store.dissolve_session(&key, now);
    store.set_reminder(&key, Some(now - 1), None);
    session.last_assistant_id = Some("a3".into());
    assert!(!store.auto_unarchive_waiting_if_active(&key, &session));
    assert!(!store.wake_due_sessions(now));
    assert_eq!(
        store.session_lifecycle(&key, &session, now),
        SessionLifecycle::Dissolved
    );
    store.move_to_inbox(&key);
    assert_eq!(
        store.session_lifecycle(&key, &session, now),
        SessionLifecycle::Active
    );
}

#[test]
fn legacy_server_archive_is_done_but_killed_archive_is_dissolved() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("legacy", AgentKind::Claude, "Legacy", 100, false, false);
    let key = canonical_session_key("h", session.agent, &session.id);
    session.archived = true;
    assert_eq!(
        store.session_lifecycle(&key, &session, 200),
        SessionLifecycle::Done
    );
    assert!(!store.auto_unarchive_waiting_if_active(&key, &session));
    session.last_assistant_id = Some("new-reply".into());
    assert!(store.auto_unarchive_waiting_if_active(&key, &session));
    session.archive_kill_process = true;
    assert_eq!(
        store.session_lifecycle(&key, &session, 200),
        SessionLifecycle::Dissolved
    );
    assert!(!store.auto_unarchive_waiting_if_active(&key, &session));
}

#[test]
fn workspace_directories_are_distinct_and_scoped_to_workspace_and_host() {
    let mut store = WorkspaceStore::new();
    let work = store.create_workspace("Work", None).unwrap();
    let other = store.create_workspace("Separate", None).unwrap();
    let sessions: Vec<_> = [
        (Some("/repo/b"), false),
        (Some("/repo/a"), false),
        (Some("/repo/a"), false),
        (Some("   "), false),
        (None, false),
        (Some("/archived"), true),
        (Some("/other-workspace"), false),
        (Some("/other-host"), false),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (cwd, archived))| SessionSummary {
        id: i.to_string(),
        cwd: cwd.map(str::to_string),
        archived,
        ..Default::default()
    })
    .collect();
    let inputs: Vec<_> = sessions
        .iter()
        .enumerate()
        .map(|(i, session)| make_input(if i == 7 { "remote" } else { "local" }, session))
        .collect();
    for (i, input) in inputs.iter().enumerate() {
        store.assign_session_workspace(&input.key, if i == 6 { &other.id } else { &work.id });
    }
    assert_eq!(
        store.workspace_directories(&work.id, "local", &inputs),
        ["/repo/a", "/repo/b"]
    );
    assert_eq!(
        store.workspace_directories(&work.id, "remote", &inputs),
        ["/other-host"]
    );
    assert!(
        store
            .workspace_directories(&work.id, "offline", &inputs)
            .is_empty()
    );
    store.favorites.insert(inputs[0].key.clone());
    assert_eq!(
        store.workspace_directories(STARRED_WORKSPACE_ID, "local", &inputs),
        ["/repo/b"]
    );
    assert_eq!(
        store.workspace_directories(ALL_WORKSPACES_ID, "local", &inputs),
        ["/other-workspace", "/repo/a", "/repo/b"]
    );
}

#[test]
fn workspace_directories_exclude_only_confirmed_missing_directories() {
    let mut store = WorkspaceStore::new();
    let sessions: Vec<_> = [
        ("/deleted", Some(false)),
        ("/exists", Some(true)),
        ("/unknown", None),
    ]
    .into_iter()
    .map(|(cwd, cwd_exists)| SessionSummary {
        id: cwd.into(),
        cwd: Some(cwd.into()),
        cwd_exists,
        ..Default::default()
    })
    .collect();
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("remote", s)).collect();
    for input in &inputs {
        store.favorites.insert(input.key.clone());
    }
    for workspace in [
        ALL_WORKSPACES_ID,
        STARRED_WORKSPACE_ID,
        &store.default_workspace_id(),
    ] {
        assert_eq!(
            store.workspace_directories(workspace, "remote", &inputs),
            ["/exists", "/unknown"]
        );
    }
}

#[test]
fn workspace_directories_with_zero_or_one_distinct_directory() {
    let store = WorkspaceStore::new();
    let workspace = store.default_workspace_id();
    assert!(
        store
            .workspace_directories(&workspace, "local", &[])
            .is_empty()
    );
    let session = SessionSummary {
        cwd: Some("/repo/only".into()),
        ..Default::default()
    };
    let inputs = [make_input("local", &session), make_input("local", &session)];
    assert_eq!(
        store.workspace_directories(&workspace, "local", &inputs),
        ["/repo/only"]
    );
}

#[test]
fn reminders_and_snooze_persist_atomically() {
    let dir = unique_temp_dir("reminders");
    let path = dir.join("workspaces.json");
    let mut store = WorkspaceStore::new();
    let ws = store.create_workspace("Quiet", None).unwrap();
    store.set_reminder("h:claude:s1", Some(5_000), Some("  Follow up  "));
    store.snooze_workspace(&ws.id, 9_000, 1_000).unwrap();
    store.save_to(&path).unwrap();
    store.save_to(&path).unwrap();
    let loaded = WorkspaceStore::load_from(&path).unwrap();
    assert_eq!(loaded, store);
    assert_eq!(
        loaded.session_meta["h:claude:s1"].reminder_note.as_deref(),
        Some("Follow up")
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn last_workspace_snooze_survives_restart() {
    let dir = unique_temp_dir("last-snooze");
    let path = dir.join("workspaces.json");
    let mut store = WorkspaceStore::new();
    store
        .snooze_workspace(DEFAULT_WORKSPACE_ID, 9_000, 1_000)
        .unwrap();
    store.save_to(&path).unwrap();
    let mut loaded = WorkspaceStore::load_from(&path).unwrap();
    assert!(loaded.visible_workspaces(1_000).is_empty());
    assert_eq!(loaded.snoozed_workspaces(1_000).len(), 1);
    loaded.wake_due_workspaces(9_000);
    assert_eq!(loaded.visible_workspaces(9_000).len(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

fn inbox_order(
    store: &WorkspaceStore,
    split: &InboxSplit,
    inputs: &[SessionInput<'_>],
    now_ms: i64,
) -> Vec<String> {
    store
        .query_inbox(split, inputs, false, "", now_ms)
        .into_iter()
        .map(|row| row.session_key)
        .collect()
}

#[test]
fn woken_chat_sorts_at_its_wake_time_then_drops_below_newer_activity() {
    let woken = make_session("woken", AgentKind::Claude, "Follow up", 100, false, false);
    let older = make_session("older", AgentKind::Claude, "Older", 500, false, false);
    let busy = make_session("busy", AgentKind::Claude, "Busy", 900, false, false);
    let inputs = [
        make_input("h", &woken),
        make_input("h", &older),
        make_input("h", &busy),
    ];
    let key = inputs[0].key.clone();
    let ws = InboxSplit::Workspace(DEFAULT_WORKSPACE_ID.to_string());
    let mut store = WorkspaceStore::new();
    store.hibernate_session(&key, &woken, Some(1_000), Some("Ask again"), false);

    assert_eq!(
        store.session_lifecycle(&key, &woken, 999),
        SessionLifecycle::Hibernated
    );
    assert!(!inbox_order(&store, &InboxSplit::All, &inputs, 999).contains(&key));

    // Woke while the app was closed: the reminder is still set at startup.
    assert_eq!(inbox_order(&store, &InboxSplit::All, &inputs, 1_000)[0], key);
    // Woke by the live timer, which clears the reminder, and after a restart.
    assert!(store.wake_due_sessions(1_000));
    store = serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
    for now in [1_000, 5_000] {
        assert_eq!(
            store.session_lifecycle(&key, &woken, now),
            SessionLifecycle::Active
        );
        assert_eq!(inbox_order(&store, &InboxSplit::All, &inputs, now)[0], key);
        assert_eq!(inbox_order(&store, &ws, &inputs, now)[0], key);
        assert_eq!(
            store.query_inbox(&InboxSplit::All, &inputs, false, "", now)[0].sort_ms,
            1_000
        );
    }
    // Waking alone is not an unread reply.
    assert_eq!(store.inbox_unread_count_at(&inputs, 1_000), 0);
    assert!(
        store
            .query_inbox(&InboxSplit::All, &inputs, true, "", 1_000)
            .is_empty()
    );

    // A newer reply or a newer visit anywhere else moves above the woken chat.
    let busy_reply = make_session("busy", AgentKind::Claude, "Busy", 1_001, false, false);
    let newer = [
        make_input("h", &woken),
        make_input("h", &older),
        make_input("h", &busy_reply),
    ];
    store.record_session_view(&newer[1].key, 1_002);
    let expected = vec![newer[1].key.clone(), newer[2].key.clone(), key.clone()];
    assert_eq!(inbox_order(&store, &InboxSplit::All, &newer, 1_002), expected);
    assert_eq!(inbox_order(&store, &ws, &newer, 1_002), expected);
}

#[test]
fn woken_chat_never_joins_or_tops_frequent_or_favorites() {
    let now = 10_000_000;
    let woken = make_session("woken", AgentKind::Claude, "Woken", 100, true, false);
    let desktop = make_session("mbd", AgentKind::Claude, "Multi Bot Desktop", 200, false, false);
    let gate = make_session("gate", AgentKind::Claude, "inne x gate", 300, false, false);
    let inputs = [
        make_input("h", &woken),
        make_input("h", &desktop),
        make_input("h", &gate),
    ];
    let mut store = WorkspaceStore::new();
    store.record_session_input(&inputs[1].key, now - 2_000);
    store.record_session_view(&inputs[2].key, now - 1_000);
    store.hibernate_session(&inputs[0].key, &woken, Some(now), None, false);
    for timer_fired in [false, true] {
        if timer_fired {
            assert!(store.wake_due_sessions(now));
        }
        assert_eq!(
            inbox_order(&store, &InboxSplit::Frequent, &inputs, now),
            // A message typed 2s ago outranks a passive open 1s ago, and the woken chat
            // never joins `Frequent` at all.
            vec![inputs[1].key.clone(), inputs[2].key.clone()]
        );
        assert!(inbox_order(&store, &InboxSplit::Favorites, &inputs, now).is_empty());
        assert_eq!(
            inbox_order(&store, &InboxSplit::All, &inputs, now)[0],
            inputs[0].key
        );
    }
}

#[test]
fn marking_a_woken_chat_done_moves_it_to_done() {
    let session = make_session("woken", AgentKind::Claude, "Woken", 100, true, false);
    let inputs = [make_input("h", &session)];
    let key = inputs[0].key.clone();
    for timer_fired in [false, true] {
        let mut store = WorkspaceStore::new();
        store.hibernate_session(&key, &session, Some(1_000), None, false);
        if timer_fired {
            assert!(store.wake_due_sessions(1_000));
        }
        assert_eq!(
            inbox_order(&store, &InboxSplit::All, &inputs, 1_200),
            vec![key.clone()]
        );
        store.archive_to_waiting_session(&key, 1_500, &session);
        assert_eq!(
            store.session_lifecycle(&key, &session, 2_000),
            SessionLifecycle::Done
        );
        assert!(inbox_order(&store, &InboxSplit::All, &inputs, 2_000).is_empty());
        let done = store.query_lifecycle(
            SessionLifecycle::Done,
            &InboxSplit::All,
            &inputs,
            false,
            "",
            2_000,
        );
        assert_eq!(done.len(), 1);
    }
}

#[test]
fn snooze_quiets_even_due_reminders_and_wakes_at_deadline() {
    let mut store = WorkspaceStore::new();
    let ws = store.create_workspace("Quiet", None).unwrap();
    let session = make_session("s", AgentKind::Claude, "Reminder", 100, true, false);
    let inputs = [make_input("h", &session)];
    let key = &inputs[0].key;
    store.assign_session_workspace(key, &ws.id);
    store.set_reminder(key, Some(2_000), None);
    store.snooze_workspace(&ws.id, 3_000, 1_000).unwrap();
    assert!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "", 2_999)
            .is_empty()
    );
    assert_eq!(store.inbox_unread_count_at(&inputs, 2_999), 0);
    assert!(
        !store
            .visible_workspaces(2_999)
            .iter()
            .any(|w| w.id == ws.id)
    );
    assert_eq!(
        store
            .compute_sidebar_layout(ALL_WORKSPACES_ID, &inputs, false, 2_999)
            .total_visible_sessions(),
        0
    );
    assert_eq!(
        store
            .compute_sidebar_layout(ALL_WORKSPACES_ID, &inputs, false, 3_000)
            .total_visible_sessions(),
        1
    );
    assert_eq!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "", 3_000)
            .len(),
        1
    );
    store.wake_due_workspaces(3_000);
    assert!(!store.workspace_by_id(&ws.id).unwrap().snoozed);
    store.snooze_workspace(&ws.id, 4_000, 3_000).unwrap();
    store.wake_workspace(&ws.id);
    assert_eq!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "", 3_000)
            .len(),
        1
    );
}

#[test]
fn next_timer_deadline_ignores_due_reminders_and_tracks_edits() {
    let mut store = WorkspaceStore::new();
    assert_eq!(store.next_deadline_ms(1_000), None);
    let ws = store.create_workspace("Quiet", None).unwrap();
    store.set_reminder("a", Some(2_000), None);
    store.set_reminder("b", Some(3_000), None);
    store.snooze_workspace(&ws.id, 4_000, 1_000).unwrap();
    assert_eq!(store.next_deadline_ms(1_000), Some(2_000));
    assert_eq!(store.next_deadline_ms(2_000), Some(3_000));
    store.set_reminder("b", Some(1_500), None);
    assert_eq!(store.next_deadline_ms(1_000), Some(1_500));
    store.set_reminder("b", None, None);
    assert_eq!(store.next_deadline_ms(3_000), Some(4_000));
    // An overdue snooze still needs its persisted flags cleared at startup.
    assert_eq!(store.next_deadline_ms(5_000), Some(4_000));
    store.wake_due_workspaces(5_000);
    assert_eq!(store.next_deadline_ms(5_000), None);
}

#[test]
fn all_workspaces_is_flat_recent_order_including_pinned_grouped_and_muted() {
    let mut store = WorkspaceStore::new();
    let work = store.create_workspace("Work", None).unwrap();
    let first = make_session("first", AgentKind::Claude, "First", 10, false, false);
    let second = make_session("second", AgentKind::Codex, "Second", 20, false, false);
    let archived = SessionSummary {
        archived: true,
        ..make_session("archived", AgentKind::Claude, "Archived", 30, false, false)
    };
    let inputs = vec![
        make_input("host", &first),
        make_input("host", &second),
        make_input("host", &archived),
    ];
    store.assign_session_workspace(&inputs[0].key, &work.id);
    store.toggle_pin(&inputs[0].key, PinScope::Workspace);
    store.toggle_favorite(&inputs[0].key);
    store.toggle_group_for_session(&inputs[1].key, DEFAULT_WORKSPACE_ID, None, "Group");
    store.session_meta.get_mut(&inputs[1].key).unwrap().muted = true;
    store.recents_section_collapsed = true;
    store.auto_sort = false;
    let all = store.compute_sidebar_layout(ALL_WORKSPACES_ID, &inputs, false, 100);
    assert!(all.pinned_tiles.is_empty());
    assert!(all.groups.is_empty());
    assert_eq!(
        all.recents
            .iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["second", "first"]
    );
    assert_eq!(
        all.ctrl_digit_order,
        vec![inputs[1].key.clone(), inputs[0].key.clone()]
    );
    let favorites = store.compute_sidebar_layout_with_options(
        ALL_WORKSPACES_ID,
        WorkspaceView::Favorites,
        &inputs,
        false,
        None,
        100,
    );
    assert_eq!(
        favorites
            .recents
            .iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["first"]
    );
    assert_eq!(
        store.cycle_workspace_id(ALL_WORKSPACES_ID, 1, 100),
        STARRED_WORKSPACE_ID
    );
    assert_eq!(
        store.cycle_workspace_id(STARRED_WORKSPACE_ID, -1, 100),
        ALL_WORKSPACES_ID
    );
}

#[test]
fn full_width_is_session_scoped_and_defaults_false_for_older_stores() {
    let dir = unique_temp_dir("full-width");
    let path = dir.join("workspace_store.json");
    let mut store = WorkspaceStore::new();
    store
        .session_meta
        .entry("host:shell:btop".into())
        .or_default()
        .full_width = true;
    store
        .session_meta
        .entry("host:claude:normal".into())
        .or_default();
    store.save_to(&path).unwrap();
    let loaded = WorkspaceStore::load_from(&path).unwrap();
    assert!(loaded.session_meta["host:shell:btop"].full_width);
    assert!(!loaded.session_meta["host:claude:normal"].full_width);
    assert!(
        !serde_json::from_str::<SessionMeta>("{}")
            .unwrap()
            .full_width
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn atomic_persistence_roundtrip_and_no_stray_tmp() {
    let dir = unique_temp_dir("atomic");
    let ws_path = dir.join("workspaces.json");
    let stats_path = dir.join("palette-stats.json");

    let mut store = WorkspaceStore::new();
    let work = store
        .create_workspace("Work", Some("#60A5FA".into()))
        .unwrap();
    let key = canonical_session_key("vps1", AgentKind::Claude, "s1");
    store.assign_session_workspace(&key, &work.id);
    store.toggle_favorite(&key);
    store.apply_session_rename(&key, "Custom Session");
    store.save_to(&ws_path).unwrap();
    // Overwrite existing file atomically
    store.save_to(&ws_path).unwrap();

    let loaded = WorkspaceStore::load_from(&ws_path).unwrap();
    assert_eq!(loaded, store);

    let mut stats = PaletteStats::default();
    stats.record_command_use("pal-cmd-inbox", 1_000_000);
    stats.record_command_use("pal-cmd-inbox", 2_000_000);
    stats.save_to(&stats_path).unwrap();
    let loaded_stats = PaletteStats::load_from(&stats_path).unwrap();
    assert_eq!(loaded_stats, stats);
    assert_eq!(loaded_stats.usage_for("pal-cmd-inbox").count, 2);

    // Zero stray .tmp files
    let stray_tmps: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        stray_tmps.is_empty(),
        "found stray tmp files: {stray_tmps:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_or_missing_json_falls_back_gracefully() {
    let dir = unique_temp_dir("corrupt");

    let missing = WorkspaceStore::load_or_default(&dir.join("missing.json"));
    assert_eq!(missing.workspaces.len(), 1);
    assert_eq!(missing.workspaces[0].name, DEFAULT_WORKSPACE_NAME);

    for (name, payload) in [
        ("empty.json", ""),
        ("truncated.json", r#"{"workspaces":["#),
        ("wrong_type.json", "[]"),
    ] {
        let p = dir.join(name);
        std::fs::write(&p, payload).unwrap();
        let ws = WorkspaceStore::load_or_default(&p);
        assert_eq!(ws.workspaces.len(), 1, "case {name}");
        assert_eq!(ws.workspaces[0].name, DEFAULT_WORKSPACE_NAME);
        assert!(ws.auto_sort);

        let ps = PaletteStats::load_or_default(&p);
        assert!(ps.usage.is_empty(), "stats case {name}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slice1_minimal_workspaces_json_backward_compat() {
    let legacy = r#"{"workspaces":[{"id":"w1","name":"Work"}],"favorites":["h:claude:s1"]}"#;
    let parsed: WorkspaceStore = serde_json::from_str(legacy).unwrap();
    assert_eq!(parsed.workspaces.len(), 1);
    assert_eq!(parsed.workspaces[0].id, "w1");
    assert!(parsed.auto_sort);
    assert!(parsed.inbox_settings.frequent);
    assert!(parsed.inbox_settings.all);
    assert!(parsed.inbox_settings.favorites);
    assert!(parsed.inbox_settings.frequent_first);
    assert!(parsed.inbox_settings.general);
    assert!(parsed.inbox_settings.split_order.is_empty());
    assert!(parsed.favorites.contains("h:claude:s1"));
}

#[test]
fn canonical_session_key_normalization() {
    assert_eq!(
        canonical_session_key("  VPS:1 ", AgentKind::Claude, " abc-123 "),
        "vps_1:claude:abc-123"
    );
    assert_eq!(
        canonical_session_key("", AgentKind::Codex, "s9"),
        "local:codex:s9"
    );
    assert_eq!(
        canonical_session_key_str("HostA", "  ", "s1"),
        "hosta:claude:s1"
    );
    assert_eq!(
        parse_session_key("vps_1:claude:abc:extra"),
        Some(("vps_1", "claude", "abc:extra"))
    );
    assert_eq!(parse_session_key("bad"), None);
    assert_eq!(parse_session_key(":claude:s1"), None);
}

#[test]
fn reconcile_live_keys_restores_imported_metadata_and_is_idempotent() {
    let sid = "c0a80101-1234-4567-89ab-0123456789ab";
    for host in ["vps0", "remote-1"] {
        let mut store = WorkspaceStore::new();
        let ws = store.create_workspace("Work", None).unwrap();
        let imported = format!("{host}:claude:{sid}");
        let live = format!("vps hetzner:codex:{sid}");
        store.session_meta.insert(
            imported.clone(),
            SessionMeta {
                workspace_id: Some(ws.id.clone()),
                pinned: true,
                starred_pinned: true,
                muted: true,
                ..Default::default()
            },
        );
        store.favorites.insert(imported.clone());
        store.inbox_excluded.insert(imported.clone());
        store
            .apply_session_rename(&imported, "Imported title")
            .unwrap();
        store.record_session_view(&live, 123);

        assert_eq!(store.reconcile_live_session_keys(std::slice::from_ref(&live)), 1);
        let meta = &store.session_meta[&live];
        assert_eq!(meta.workspace_id.as_deref(), Some(ws.id.as_str()));
        assert!(meta.pinned && meta.starred_pinned && meta.muted);
        assert_eq!(meta.last_used_ms, 123);
        assert!(store.is_favorite(&live));
        assert!(store.inbox_excluded.contains(&live));
        assert_eq!(store.effective_title(&live, "fallback"), "Imported title");
        let before = store.clone();
        assert_eq!(store.reconcile_live_session_keys(&[live.clone(), live]), 0);
        assert_eq!(store, before);
    }
}

#[test]
fn reconcile_live_keys_preserves_explicit_workspace_and_title() {
    let sid = "c0a80101-1234-4567-89ab-0123456789ab";
    let mut store = WorkspaceStore::new();
    let ws = store.create_workspace("Work", None).unwrap();
    let imported = format!("vps0:claude:{sid}");
    let live = format!("vps hetzner:codex:{sid}");
    store.assign_session_workspace(&imported, &ws.id);
    store.session_meta.get_mut(&imported).unwrap().pinned = true;
    store.assign_session_workspace(&live, DEFAULT_WORKSPACE_ID);
    store.apply_session_rename(&imported, "Imported").unwrap();
    store.apply_session_rename(&live, "Keep mine").unwrap();
    store.favorites.insert(imported);
    assert_eq!(store.reconcile_live_session_keys(std::slice::from_ref(&live)), 1);
    assert_eq!(
        store.session_meta[&live].workspace_id.as_deref(),
        Some(DEFAULT_WORKSPACE_ID)
    );
    assert!(!store.session_meta[&live].pinned);
    assert_eq!(store.effective_title(&live, "fallback"), "Keep mine");
    assert!(store.is_favorite(&live));
    assert_eq!(store.reconcile_live_session_keys(&[live]), 0);
}

#[test]
fn reconcile_live_keys_ignores_short_ids_and_missing_workspaces() {
    let mut store = WorkspaceStore::new();
    store.assign_session_workspace("old:claude:short", DEFAULT_WORKSPACE_ID);
    store.favorites.insert("old:claude:short".into());
    store.session_meta.insert(
        "old:claude:long-enough-id".into(),
        SessionMeta {
            workspace_id: Some("deleted".into()),
            ..Default::default()
        },
    );
    let before = store.clone();
    assert_eq!(
        store.reconcile_live_session_keys(&[
            "live:codex:short".into(),
            "live:codex:long-enough-id".into(),
            "bad".into(),
        ]),
        0
    );
    assert_eq!(store, before);
}

#[test]
fn reconcile_live_keys_prefers_agent_and_rejects_ambiguous_sources() {
    let mut store = WorkspaceStore::new();
    let ws = store.create_workspace("Work", None).unwrap();
    store.assign_session_workspace("old:claude:long-enough-id", DEFAULT_WORKSPACE_ID);
    store.assign_session_workspace("old:codex:long-enough-id", &ws.id);
    let live = "live:codex:long-enough-id".to_string();
    assert_eq!(store.reconcile_live_session_keys(std::slice::from_ref(&live)), 1);
    assert_eq!(
        store.session_meta[&live].workspace_id.as_deref(),
        Some(ws.id.as_str())
    );
    let before = store.clone();
    assert_eq!(
        store.reconcile_live_session_keys(&["live:pi:long-enough-id".into()]),
        0
    );
    assert_eq!(store, before);
}

#[test]
fn reconcile_live_keys_supports_favorites_without_metadata() {
    let mut store = WorkspaceStore::new();
    store.favorites.insert("old:claude:long-enough-id".into());
    let live = "live:codex:long-enough-id".to_string();
    assert_eq!(
        store.reconcile_live_session_keys(&[live.clone(), live.clone()]),
        1
    );
    assert!(store.is_favorite(&live));
    assert_eq!(store.reconcile_live_session_keys(&[live]), 0);
}

fn server_summary(id: &str, workspace: Option<&str>) -> SessionSummary {
    SessionSummary {
        id: id.to_string(),
        agent: AgentKind::Claude,
        title: format!("Live {id}"),
        source_path: format!("/tmp/{id}.jsonl"),
        updated_at_ms: 5,
        workspace: workspace.map(str::to_string),
        ..Default::default()
    }
}

#[test]
fn server_workspace_hint_reuses_only_an_existing_active_workspace() {
    let mut store = WorkspaceStore::new();
    let yeo = store.create_workspace("Yeo UX", None).unwrap().id;

    // An existing workspace matches by name, ASCII case-insensitively and past blanks.
    assert_eq!(
        store.apply_server_workspace_hints(&[
            ("vps:claude:sid-1".into(), "  yeo ux  "),
            ("vps:codex:sid-2".into(), "Yeo UX"),
        ]),
        2
    );
    for key in ["vps:claude:sid-1", "vps:codex:sid-2"] {
        assert_eq!(
            store.session_meta[key].workspace_id.as_deref(),
            Some(yeo.as_str())
        );
        assert_eq!(
            store.session_meta[key].workspace_source,
            WorkspaceAssignmentSource::ServerHint
        );
    }

    // A stale name the user never created - a deleted or outdated workspace - creates nothing
    // and leaves the session in General.
    assert_eq!(
        store.apply_server_workspace_hints(&[("vps:claude:sid-3".into(), "HT Product")]),
        0
    );
    let names: Vec<&str> = store.workspaces.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, vec!["General", "Yeo UX"]);
    assert_eq!(
        store.effective_workspace_id("vps:claude:sid-3"),
        DEFAULT_WORKSPACE_ID
    );

    // Idempotent on refresh.
    assert_eq!(
        store.apply_server_workspace_hints(&[("vps:claude:sid-1".into(), "Yeo UX")]),
        0
    );
}

#[test]
fn manual_workspace_move_beats_the_server_hint() {
    let mut store = WorkspaceStore::new();
    let mine = store.create_workspace("Mine", None).unwrap();
    store.create_workspace("Yeo UX", None).unwrap();
    store.assign_session_workspace("vps:claude:sid-1", &mine.id);
    assert_eq!(
        store.apply_server_workspace_hints(&[("vps:claude:sid-1".into(), "Yeo UX")]),
        0
    );
    assert_eq!(
        store.session_meta["vps:claude:sid-1"]
            .workspace_id
            .as_deref(),
        Some(mine.id.as_str())
    );
}

#[test]
fn server_hint_skips_blank_and_unknown_names_without_creating_workspaces() {
    let mut store = WorkspaceStore::new();
    let before = store.workspaces.len();
    assert_eq!(
        store.apply_server_workspace_hints(&[("a:claude:sid-2".into(), "   ")]),
        0
    );

    // `Other` is reserved for the user-facing create command, and a stale hint for it must
    // not bring the legacy workspace back.
    assert_eq!(
        store.apply_server_workspace_hints(&[("a:claude:sid-1".into(), "Other")]),
        0
    );
    assert!(store.workspaces.iter().all(|w| w.name != "Other"));
    assert_eq!(
        store.effective_workspace_id("a:claude:sid-1"),
        DEFAULT_WORKSPACE_ID
    );

    // A workspace the user deleted must not keep swallowing the session: a stale
    // `workspace_id` is not an explicit choice, so a hint naming an active workspace applies.
    store.create_workspace("Yeo UX", None).unwrap();
    store.session_meta.insert(
        "a:claude:sid-3".into(),
        SessionMeta {
            workspace_id: Some("deleted-workspace".into()),
            ..Default::default()
        },
    );
    assert_eq!(
        store.apply_server_workspace_hints(&[("a:claude:sid-3".into(), "Yeo UX")]),
        1
    );
    let yeo = store
        .workspaces
        .iter()
        .find(|w| w.name == "Yeo UX")
        .unwrap()
        .id
        .clone();
    assert_eq!(
        store.session_meta["a:claude:sid-3"].workspace_id.as_deref(),
        Some(yeo.as_str())
    );
    assert_eq!(store.workspaces.len(), before + 1);
}

#[test]
fn archived_workspace_is_not_reactivated_by_a_server_hint() {
    let mut store = WorkspaceStore::new();
    let yeo = store.create_workspace("Yeo UX", None).unwrap().id;
    store.archive_workspace(&yeo).unwrap();

    assert_eq!(
        store.apply_server_workspace_hints(&[("vps:claude:sid-1".into(), "Yeo UX")]),
        0
    );
    assert_eq!(
        store.effective_workspace_id("vps:claude:sid-1"),
        DEFAULT_WORKSPACE_ID
    );
    assert!(store.workspace_by_id(&yeo).unwrap().archived);

    // The single-session refresh follows the same rule.
    let summary = server_summary("sid-archived", Some("Yeo UX"));
    assert_eq!(store.reconcile_session("vps", &summary), 0);
    let key = canonical_session_key("vps", AgentKind::Claude, &summary.id);
    assert_eq!(store.effective_workspace_id(&key), DEFAULT_WORKSPACE_ID);
    assert!(store.workspace_by_id(&yeo).unwrap().archived);
    assert_eq!(store.workspaces.len(), 2);
}

#[test]
fn server_hint_assignment_follows_a_newer_hint_to_general_or_another_workspace() {
    let mut store = WorkspaceStore::new();
    let work = store.create_workspace("Work", None).unwrap().id;
    let keep = store.create_workspace("Keep", None).unwrap().id;
    assert_eq!(
        store.apply_server_workspace_hints(&[("vps:claude:sid-1".into(), "Work")]),
        1
    );
    assert_eq!(
        store.session_meta["vps:claude:sid-1"].workspace_id.as_deref(),
        Some(work.as_str())
    );

    // A newer hint keeps moving the session while the source is still the server.
    assert_eq!(
        store.apply_server_workspace_hints(&[("vps:claude:sid-1".into(), "Keep")]),
        1
    );
    assert_eq!(
        store.session_meta["vps:claude:sid-1"].workspace_id.as_deref(),
        Some(keep.as_str())
    );
    assert_eq!(
        store.apply_server_workspace_hints(&[("vps:claude:sid-1".into(), "general")]),
        1
    );
    assert_eq!(
        store.effective_workspace_id("vps:claude:sid-1"),
        DEFAULT_WORKSPACE_ID
    );
    assert_eq!(store.workspaces.len(), 3);
}

#[test]
fn reconcile_live_sessions_combines_legacy_import_with_server_hints() {
    let sid_imported = "c0a80101-1234-4567-89ab-0123456789ab";
    let sid_server_only = "d1b90202-2345-5678-9abc-1234567890cd";
    let mut store = WorkspaceStore::new();
    let legacy = store.create_workspace("Legacy", None).unwrap();
    let yeo_ux = store.create_workspace("Yeo UX", None).unwrap().id;
    store.assign_session_workspace(&format!("vps0:claude:{sid_imported}"), &legacy.id);

    let imported_live = server_summary(sid_imported, Some("Server Says"));
    let server_only = server_summary(sid_server_only, Some("Yeo UX"));
    assert_eq!(
        store.reconcile_live_sessions([
            ("VPS Hetzner", &imported_live),
            ("VPS Hetzner", &server_only),
        ]),
        2
    );

    let imported_key = canonical_session_key("VPS Hetzner", AgentKind::Claude, sid_imported);
    // The hand-curated legacy assignment wins over the server's name.
    assert_eq!(
        store.session_meta[&imported_key].workspace_id.as_deref(),
        Some(legacy.id.as_str())
    );
    let server_key = canonical_session_key("VPS Hetzner", AgentKind::Claude, sid_server_only);
    assert_eq!(
        store.session_meta[&server_key].workspace_id.as_deref(),
        Some(yeo_ux.as_str())
    );
    assert!(store.workspaces.iter().all(|w| w.name != "Server Says"));

    // Stable across refreshes and across a host alias change.
    assert_eq!(
        store.reconcile_live_sessions([
            ("VPS Hetzner", &imported_live),
            ("VPS Hetzner", &server_only),
        ]),
        0
    );
}

#[test]
fn one_session_refresh_places_a_spawned_chat_in_an_existing_workspace() {
    let mut store = WorkspaceStore::new();
    let vstack = store.create_workspace("Vstack", None).unwrap().id;
    let fresh = server_summary("51fe0c0d-2abc-4def-8abc-0123456789ab", Some("Vstack"));

    // A spawn/update event carries the resolved name, so the chat lands immediately.
    assert_eq!(store.reconcile_session("VPS Hetzner", &fresh), 1);
    let key = canonical_session_key("VPS Hetzner", AgentKind::Claude, &fresh.id);
    assert_eq!(
        store.session_meta[&key].workspace_id.as_deref(),
        Some(vstack.as_str())
    );

    // An outdated name the user never created stays in General and creates nothing.
    let stale = server_summary("62fe0d0d-3abc-4def-8abc-0123456789ab", Some("HT Product"));
    assert_eq!(store.reconcile_session("VPS Hetzner", &stale), 0);
    let stale_key = canonical_session_key("VPS Hetzner", AgentKind::Claude, &stale.id);
    assert_eq!(store.effective_workspace_id(&stale_key), DEFAULT_WORKSPACE_ID);

    // A plain chat with no recorded workspace stays put and creates nothing.
    let unplaced = server_summary("72fe0e0e-3abc-4def-8abc-0123456789ab", None);
    assert_eq!(store.reconcile_session("VPS Hetzner", &unplaced), 0);
    assert_eq!(store.workspaces.len(), 2);
}

#[test]
fn inbox_groups_sessions_under_the_workspace_the_server_recorded() {
    let now = 1_000_000;
    let mut store = WorkspaceStore::new();
    let yeo = server_summary("sid-yeo", Some("Yeo UX"));
    let product = server_summary("sid-product", Some("HT Product"));
    store.create_workspace("Yeo UX", None).unwrap();
    store.create_workspace("HT Product", None).unwrap();
    store.reconcile_live_sessions([("vps", &yeo), ("vps", &product)]);

    let inputs = vec![
        SessionInput {
            key: canonical_session_key("vps", AgentKind::Claude, "sid-yeo"),
            host: "vps",
            summary: &yeo,
        },
        SessionInput {
            key: canonical_session_key("vps", AgentKind::Claude, "sid-product"),
            host: "vps",
            summary: &product,
        },
    ];

    // Split order follows workspace position: General, Yeo UX, HT Product.
    let splits = store.inbox_splits_with_sessions(&inputs, false, "", now);
    let workspace_names: Vec<String> = splits
        .iter()
        .filter_map(|split| match split {
            InboxSplit::Workspace(id) => store.workspace_by_id(id).map(|w| w.name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(workspace_names, vec!["Yeo UX", "HT Product"]);

    let yeo_id = store
        .workspaces
        .iter()
        .find(|w| w.name == "Yeo UX")
        .unwrap()
        .id
        .clone();
    let yeo_rows = store.query_inbox(&InboxSplit::Workspace(yeo_id), &inputs, false, "", now);
    assert_eq!(yeo_rows.len(), 1);
    assert_eq!(yeo_rows[0].session_id, "sid-yeo");
    assert_eq!(yeo_rows[0].workspace_name, "Yeo UX");

    // The catch-all bucket holds neither session.
    let general_rows = store.query_inbox(
        &InboxSplit::Workspace(DEFAULT_WORKSPACE_ID.to_string()),
        &inputs,
        false,
        "",
        now,
    );
    assert!(general_rows.is_empty());
}

#[test]
fn alt_digit_mapping_all_and_visible_slots() {
    let mut store = WorkspaceStore::new();
    let w2 = store.create_workspace("Alpha", None).unwrap();
    let w3 = store.create_workspace("Archived", None).unwrap();
    let w4 = store.create_workspace("Snoozed", None).unwrap();
    let w5 = store.create_workspace("Beta", None).unwrap();
    let now = 10_000;
    store.archive_workspace(&w3.id).unwrap();
    store.snooze_workspace(&w4.id, now + 5_000, now).unwrap();

    assert_eq!(
        store.resolve_alt_digit(1, now).as_deref(),
        Some(ALL_WORKSPACES_ID)
    );
    assert_eq!(
        store.resolve_alt_digit(2, now).as_deref(),
        Some(DEFAULT_WORKSPACE_ID)
    );
    assert_eq!(
        store.resolve_alt_digit(3, now).as_deref(),
        Some(w2.id.as_str())
    );
    // Archived and snoozed skipped
    assert_eq!(
        store.resolve_alt_digit(4, now).as_deref(),
        Some(w5.id.as_str())
    );
    assert_eq!(store.resolve_alt_digit(5, now), None);
    assert_eq!(store.resolve_alt_digit(0, now), None);
    assert_eq!(store.resolve_alt_digit(10, now), None);
}

#[test]
fn workspace_rename_rejects_other_case_insensitively() {
    let mut store = WorkspaceStore::new();
    let ws = store.create_workspace("Alpha", None).unwrap();

    assert_eq!(
        store.create_workspace("Other", None),
        Err(WorkspaceError::ReservedName)
    );
    assert_eq!(
        store.create_workspace("  oThEr  ", None),
        Err(WorkspaceError::ReservedName)
    );

    assert_eq!(
        store.rename_workspace(&ws.id, "Other"),
        Err(WorkspaceError::ReservedName)
    );
    assert_eq!(
        store.rename_workspace(&ws.id, "  OTHER  "),
        Err(WorkspaceError::ReservedName)
    );
    assert_eq!(
        store.rename_workspace(&ws.id, "   "),
        Err(WorkspaceError::EmptyName)
    );

    // Existing "Other" workspace cannot be renamed to anything else
    store.workspaces.push(Workspace {
        id: "legacy-other".into(),
        name: "Other".into(),
        ..Default::default()
    });
    assert_eq!(
        store.rename_workspace("legacy-other", "ValidName"),
        Err(WorkspaceError::ReservedName)
    );

    // >63 Unicode char truncation
    let long_name = "🚀日Kraków".repeat(15);
    store.rename_workspace(&ws.id, &long_name).unwrap();
    let updated = store.workspace_by_id(&ws.id).unwrap();
    assert_eq!(updated.name.chars().count(), MAX_WORKSPACE_NAME_CHARS);
}

#[test]
fn workspace_delete_empty_nonempty_and_last_keeps_general() {
    let mut store = WorkspaceStore::new();
    let work = store.create_workspace("Work", None).unwrap();
    let empty = store.create_workspace("Empty", None).unwrap();

    // Starred cannot be deleted
    assert_eq!(
        store.delete_workspace(STARRED_WORKSPACE_ID, None),
        Err(WorkspaceError::CannotDeleteStarred)
    );

    // Empty deletes immediately
    let out = store.delete_workspace(&empty.id, None).unwrap();
    assert_eq!(out.moved_sessions, 0);
    assert!(!out.created_default_general);
    assert!(store.workspace_by_id(&empty.id).is_none());

    // Non-empty requires target
    let s1 = canonical_session_key("h", AgentKind::Claude, "s1");
    store.assign_session_workspace(&s1, &work.id);
    let grp = store.create_group(&work.id, "Backend", None);
    store.session_meta.get_mut(&s1).unwrap().group_id = Some(grp.id.clone());

    assert_eq!(
        store.delete_workspace(&work.id, None),
        Err(WorkspaceError::NonEmptyRequiresTarget { session_count: 1 })
    );
    // Self / starred / archived targets rejected
    assert!(matches!(
        store.delete_workspace(&work.id, Some(&work.id)),
        Err(WorkspaceError::InvalidMoveTarget(_))
    ));
    assert!(matches!(
        store.delete_workspace(&work.id, Some(STARRED_WORKSPACE_ID)),
        Err(WorkspaceError::InvalidMoveTarget(_))
    ));

    let archived = store.create_workspace("Arch", None).unwrap();
    store.archive_workspace(&archived.id).unwrap();
    assert!(matches!(
        store.delete_workspace(&work.id, Some(&archived.id)),
        Err(WorkspaceError::InvalidMoveTarget(_))
    ));

    // Valid target moves sessions and groups
    let out = store
        .delete_workspace(&work.id, Some(DEFAULT_WORKSPACE_ID))
        .unwrap();
    assert_eq!(out.moved_sessions, 1);
    assert_eq!(out.moved_to.as_deref(), Some(DEFAULT_WORKSPACE_ID));
    assert_eq!(
        store.session_meta[&s1].workspace_id.as_deref(),
        Some(DEFAULT_WORKSPACE_ID)
    );
    assert_eq!(
        store
            .groups
            .iter()
            .find(|g| g.id == grp.id)
            .unwrap()
            .workspace_id,
        DEFAULT_WORKSPACE_ID
    );

    // Deleting last empty workspace recreates default General
    let mut solo = WorkspaceStore::new();
    let only_real = solo.create_workspace("Solo", None).unwrap();
    solo.delete_workspace(&only_real.id, None).unwrap();
    assert_eq!(solo.workspaces.len(), 1);
    assert_eq!(solo.workspaces[0].id, DEFAULT_WORKSPACE_ID);
    assert_eq!(solo.workspaces[0].name, DEFAULT_WORKSPACE_NAME);
    // The catch-all bucket itself can never be deleted
    assert!(matches!(
        solo.delete_workspace(DEFAULT_WORKSPACE_ID, None),
        Err(WorkspaceError::CannotDeleteStarred)
    ));
}

#[test]
fn deleting_imported_workspaces_moves_all_lifecycles_to_general_and_survives_refresh() {
    for name in ["Other", "Project"] {
        let mut store = WorkspaceStore::new();
        // The ZigShell import pushes legacy workspaces as-is, so `Other` arrives even though
        // the user-facing create command rejects that reserved name.
        let imported = Workspace {
            id: format!("ws-{}", name.to_ascii_lowercase()),
            name: name.to_string(),
            position: store.workspaces.len(),
            ..Default::default()
        };
        store.workspaces.push(imported);
        let mut sessions: Vec<_> = ["active", "done", "hibernated", "dissolved"]
            .map(|id| server_summary(id, Some(name)))
            .into();
        sessions[1].archived = true;
        let hints: Vec<_> = sessions
            .iter()
            .map(|session| {
                (
                    canonical_session_key("vps", session.agent, &session.id),
                    name,
                )
            })
            .collect();
        assert_eq!(store.apply_server_workspace_hints(&hints), 4);
        let workspace_id = store.effective_workspace_id(&hints[0].0);
        assert!(store.is_real_workspace_id(&workspace_id));
        store
            .add_workspace_folder(&workspace_id, None, "/imported")
            .unwrap();
        sessions[0].cwd = Some("/imported".into());
        assert_eq!(store.reconcile_session("vps", &sessions[0]), 1);
        assert_eq!(
            store.session_meta[&hints[0].0].workspace_source,
            WorkspaceAssignmentSource::Folder
        );
        let group = store.create_group(&workspace_id, "Imported chats", None);
        for (key, _) in &hints {
            store.session_meta.get_mut(key).unwrap().group_id = Some(group.id.clone());
        }
        store.hibernate_session(&hints[2].0, &sessions[2], Some(10_000), None, false);
        store.dissolve_session(&hints[3].0, 1_000);

        // A surviving folder rule must not claim the moved chats either.
        let keep = store.create_workspace("Keep", None).unwrap();
        store.add_workspace_folder(&keep.id, None, "/repo").unwrap();
        sessions[0].cwd = Some("/repo/worktree".into());
        let outcome = store
            .delete_workspace(&workspace_id, Some(DEFAULT_WORKSPACE_ID))
            .unwrap();
        assert_eq!(outcome.moved_sessions, 4);
        assert_eq!(outcome.moved_to.as_deref(), Some(DEFAULT_WORKSPACE_ID));
        assert!(store.workspace_by_id(&workspace_id).is_none());

        let mut restored: WorkspaceStore =
            serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
        // Exercise each refresh entry point independently, then together.
        assert_eq!(store.apply_server_workspace_hints(&hints), 0);
        assert_eq!(
            restored.reconcile_live_sessions(sessions.iter().map(|s| ("vps", s))),
            0
        );
        assert_eq!(
            store.reconcile_live_sessions(sessions.iter().map(|s| ("vps", s))),
            0
        );
        assert_eq!(restored.apply_server_workspace_hints(&hints), 0);
        for refreshed in [&store, &restored] {
            assert!(refreshed.workspace_by_id(&workspace_id).is_none());
            assert!(refreshed.workspaces.iter().all(|w| w.name != name));
            for (((key, _), session), lifecycle) in
                hints.iter().zip(&sessions).zip(SessionLifecycle::ALL)
            {
                assert_eq!(refreshed.effective_workspace_id(key), DEFAULT_WORKSPACE_ID);
                assert_eq!(
                    refreshed.session_meta[key].workspace_source,
                    WorkspaceAssignmentSource::Manual
                );
                assert_eq!(refreshed.session_meta[key].group_id, Some(group.id.clone()));
                assert_eq!(refreshed.session_lifecycle(key, session, 1_000), lifecycle);
            }
            assert_eq!(
                refreshed
                    .groups
                    .iter()
                    .find(|g| g.id == group.id)
                    .unwrap()
                    .workspace_id,
                DEFAULT_WORKSPACE_ID
            );
        }
    }
}

#[test]
fn workspace_delete_ensures_general_despite_other_active_workspaces() {
    for general_state in ["missing", "archived", "snoozed", "awake"] {
        for session_count in [0, 1] {
            let mut store = WorkspaceStore::new();
            let work = store.create_workspace("Work", None).unwrap();
            let keep = store.create_workspace("Keep", None).unwrap();
            if general_state == "missing" {
                store.workspaces.retain(|w| w.id != DEFAULT_WORKSPACE_ID);
            } else {
                let general = store
                    .workspaces
                    .iter_mut()
                    .find(|w| w.id == DEFAULT_WORKSPACE_ID)
                    .unwrap();
                general.archived = general_state == "archived";
                general.snoozed = general_state != "awake";
                general.snoozed_until_ms = (general_state != "awake").then_some(10_000);
            }
            if session_count > 0 {
                store.apply_server_workspace_hints(&[("vps:claude:historical".into(), "Work")]);
                store.dissolve_session("vps:claude:historical", 1_000);
            }
            let before = store.clone();
            assert!(!store.ensure_default_workspace());
            assert_eq!(store, before);

            let outcome = store
                .delete_workspace(&work.id, Some(DEFAULT_WORKSPACE_ID))
                .unwrap();
            assert_eq!(outcome.moved_sessions, session_count);
            assert_eq!(outcome.created_default_general, general_state != "awake");
            assert!(store.workspace_by_id(&work.id).is_none());
            assert!(store.workspace_by_id(&keep.id).is_some());
            let general = store.workspace_by_id(DEFAULT_WORKSPACE_ID).unwrap();
            assert_eq!(general.name, DEFAULT_WORKSPACE_NAME);
            assert!(!general.archived);
            assert!(!general.snoozed);
            assert_eq!(general.snoozed_until_ms, None);
            assert!(!store.ensure_general_workspace());
            if session_count > 0 {
                let meta = &store.session_meta["vps:claude:historical"];
                assert_eq!(meta.workspace_id.as_deref(), Some(DEFAULT_WORKSPACE_ID));
                assert_eq!(meta.workspace_source, WorkspaceAssignmentSource::Manual);
                assert_eq!(meta.dissolved_at_ms, Some(1_000));
            }
        }
    }
}

#[test]
fn deleting_empty_workspace_clears_references_to_its_removed_groups() {
    let mut store = WorkspaceStore::new();
    let empty = store.create_workspace("Empty", None).unwrap();
    store.assign_session_workspace("vps:claude:session", DEFAULT_WORKSPACE_ID);
    let group = store.create_group(&empty.id, "Stale group", None);
    store
        .session_meta
        .get_mut("vps:claude:session")
        .unwrap()
        .group_id = Some(group.id.clone());

    let outcome = store
        .delete_workspace(&empty.id, Some(DEFAULT_WORKSPACE_ID))
        .unwrap();
    assert_eq!(outcome.moved_sessions, 0);
    assert!(store.groups.iter().all(|g| g.id != group.id));
    assert_eq!(store.session_meta["vps:claude:session"].group_id, None);
}

#[test]
fn built_in_workspaces_remain_protected() {
    let mut store = WorkspaceStore::new();
    for id in [
        DEFAULT_WORKSPACE_ID,
        ALL_WORKSPACES_ID,
        STARRED_WORKSPACE_ID,
    ] {
        assert!(!store.is_real_workspace_id(id));
        assert!(
            store
                .delete_workspace(id, Some(DEFAULT_WORKSPACE_ID))
                .is_err()
        );
        assert!(store.archive_workspace(id).is_err());
        assert!(store.rename_workspace(id, "Renamed").is_err());
    }
    assert_eq!(store.workspaces.len(), 1);
    assert_eq!(store.workspaces[0].name, DEFAULT_WORKSPACE_NAME);
}

#[test]
fn workspace_snooze_expiry_exact_boundary_and_wake() {
    let mut store = WorkspaceStore::new();
    let w2 = store.create_workspace("Focus", None).unwrap();
    let now = 50_000;
    let until = 60_000;

    assert!(store.can_snooze_workspace(&w2.id, now));
    let next = store.snooze_workspace(&w2.id, until, now).unwrap();
    assert_eq!(next.as_deref(), Some(DEFAULT_WORKSPACE_ID));

    // At until - 1: still snoozed
    assert!(
        store
            .workspace_by_id(&w2.id)
            .unwrap()
            .is_snoozed_at(until - 1)
    );
    assert_eq!(store.resolve_alt_digit(3, until - 1), None);

    // At exact boundary now == until: awake!
    assert!(!store.workspace_by_id(&w2.id).unwrap().is_snoozed_at(until));
    assert_eq!(
        store.resolve_alt_digit(3, until).as_deref(),
        Some(w2.id.as_str())
    );

    let woken = store.wake_due_workspaces(until);
    assert_eq!(woken, vec![w2.id.clone()]);
    assert!(!store.workspace_by_id(&w2.id).unwrap().snoozed);
    assert_eq!(
        store.workspace_by_id(&w2.id).unwrap().snoozed_until_ms,
        None
    );

    // Manual early wake
    store
        .snooze_workspace(&w2.id, until + 10_000, until)
        .unwrap();
    assert!(store.wake_workspace(&w2.id));
    assert!(!store.workspace_by_id(&w2.id).unwrap().is_snoozed_at(until));
}

#[test]
fn favorite_toggle_clears_starred_group_and_prunes_empty() {
    let mut store = WorkspaceStore::new();
    let s1 = canonical_session_key("h", AgentKind::Claude, "s1");
    let s2 = canonical_session_key("h", AgentKind::Claude, "s2");

    // Normal workspace group must stay untouched
    let norm_gid = store
        .toggle_group_for_session(&s1, DEFAULT_WORKSPACE_ID, None, "NormalGrp")
        .unwrap();

    assert!(store.toggle_favorite(&s1));
    assert!(store.toggle_favorite(&s2));
    let star_gid_1 = store
        .toggle_group_for_session(&s1, STARRED_WORKSPACE_ID, None, "StarSolo")
        .unwrap();
    let star_gid_2 = store
        .toggle_group_for_session(&s2, STARRED_WORKSPACE_ID, None, "StarKeep")
        .unwrap();

    // Unfavorite s1 -> clears starred_group_id and prunes StarSolo only
    assert!(!store.toggle_favorite(&s1));
    assert_eq!(store.session_meta[&s1].starred_group_id, None);
    assert!(!store.groups.iter().any(|g| g.id == star_gid_1));
    assert!(store.groups.iter().any(|g| g.id == star_gid_2));
    assert!(store.groups.iter().any(|g| g.id == norm_gid));
}

#[test]
fn sidebar_sections_use_message_activity_and_restore_unpinned_group_members() {
    for workspace_id in [DEFAULT_WORKSPACE_ID, STARRED_WORKSPACE_ID] {
        let mut store = WorkspaceStore::new();
        let sessions = [
            make_session(
                "chief",
                AgentKind::Claude,
                "Chief of Staff",
                100,
                false,
                false,
            ),
            make_session(
                "supervisor",
                AgentKind::Claude,
                "Supervisor",
                300,
                false,
                false,
            ),
            SessionSummary {
                last_assistant_ms: Some(500),
                ..make_session("new", AgentKind::Claude, "Newest reply", 200, false, false)
            },
        ];
        let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
        let keys: Vec<_> = inputs.iter().map(|s| s.key.clone()).collect();
        let group = store.create_group(workspace_id, "Marketing / Help / Docs", None);
        for key in &keys {
            store.favorites.insert(key.clone());
            store.toggle_group_for_session(key, workspace_id, Some(&group.id), "");
        }
        store.toggle_session_muted(&keys[2]);
        let pin_scope = PinScope::for_workspace_id(workspace_id);
        assert!(store.toggle_pin(&keys[0], pin_scope));
        let pinned = store.compute_sidebar_layout(workspace_id, &inputs, false, 1000);
        assert_eq!(
            pinned
                .pinned_tiles
                .iter()
                .map(|r| &r.session_key)
                .collect::<Vec<_>>(),
            vec![&keys[0]]
        );
        assert_eq!(pinned.groups[0].group.name, "Marketing / Help / Docs");
        assert_eq!(
            pinned.groups[0]
                .items
                .iter()
                .map(|r| &r.session_key)
                .collect::<Vec<_>>(),
            vec![&keys[2], &keys[1]]
        );
        assert_eq!(
            pinned.flat_display_order,
            vec![keys[0].clone(), keys[2].clone(), keys[1].clone()]
        );
        assert!(!store.toggle_pin(&keys[0], pin_scope));
        store.record_session_view(&keys[0], 9000);
        let store: WorkspaceStore =
            serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
        assert!(!store.is_pinned(&keys[0], pin_scope));
        let unpinned = store.compute_sidebar_layout(workspace_id, &inputs, false, 10000);
        assert!(unpinned.pinned_tiles.is_empty());
        assert_eq!(
            unpinned.groups[0]
                .items
                .iter()
                .map(|r| &r.session_key)
                .collect::<Vec<_>>(),
            vec![&keys[2], &keys[1], &keys[0]]
        );
    }
}

#[test]
fn ungrouped_pin_choices_and_activity_order_survive_save_and_reload() {
    let dir = unique_temp_dir("sidebar-pins");
    let path = dir.join("workspaces.json");
    let sessions = [
        make_session(
            "chief",
            AgentKind::Claude,
            "Chief of Staff",
            100,
            false,
            false,
        ),
        make_session("new", AgentKind::Claude, "Newest", 500, false, false),
        make_session(
            "supervisor",
            AgentKind::Claude,
            "Supervisor",
            300,
            false,
            false,
        ),
    ];
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    for workspace_id in [DEFAULT_WORKSPACE_ID, STARRED_WORKSPACE_ID] {
        let mut store = WorkspaceStore::new();
        for input in &inputs {
            store.favorites.insert(input.key.clone());
        }
        let pin_scope = PinScope::for_workspace_id(workspace_id);
        for index in [0, 2] {
            assert!(store.toggle_pin(&inputs[index].key, pin_scope));
            store.save_to(&path).unwrap();
            store = WorkspaceStore::load_from(&path).unwrap();
            let pinned = store.compute_sidebar_layout(workspace_id, &inputs, false, 1000);
            assert_eq!(pinned.pinned_tiles[0].session_key, inputs[index].key);
            assert!(!store.toggle_pin(&inputs[index].key, pin_scope));
            store.save_to(&path).unwrap();
            store = WorkspaceStore::load_from(&path).unwrap();
            let unpinned = store.compute_sidebar_layout(workspace_id, &inputs, false, 1000);
            assert!(unpinned.pinned_tiles.is_empty());
            assert_eq!(
                unpinned
                    .recents
                    .iter()
                    .map(|r| r.session_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["new", "supervisor", "chief"]
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sidebar_blank_group_names_have_a_visible_fallback() {
    let mut store = WorkspaceStore::new();
    let session = make_session("one", AgentKind::Claude, "One", 100, false, false);
    let inputs = [make_input("h", &session)];
    let group = store.create_group(DEFAULT_WORKSPACE_ID, "Group", None);
    store.toggle_group_for_session(&inputs[0].key, DEFAULT_WORKSPACE_ID, Some(&group.id), "");
    store.groups[0].name = "  \t ".into();
    let layout = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 1000);
    assert_eq!(layout.groups[0].group.name, "Group");
}

#[test]
fn reconciliation_cannot_restore_explicitly_unpinned_sessions() {
    let mut store = WorkspaceStore::new();
    let sid = "chief-of-staff-session";
    let imported = format!("legacy:claude:{sid}");
    let live = format!("local:claude:{sid}");
    store.session_meta.insert(
        imported,
        SessionMeta {
            pinned: true,
            starred_pinned: true,
            ..Default::default()
        },
    );
    store.reconcile_live_session_keys(std::slice::from_ref(&live));
    assert!(store.is_pinned(&live, PinScope::Workspace));
    assert!(store.is_pinned(&live, PinScope::Starred));
    assert!(!store.toggle_pin(&live, PinScope::Workspace));
    assert!(!store.toggle_pin(&live, PinScope::Starred));
    let mut store: WorkspaceStore =
        serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
    store.reconcile_live_session_keys(std::slice::from_ref(&live));
    assert!(!store.is_pinned(&live, PinScope::Workspace));
    assert!(!store.is_pinned(&live, PinScope::Starred));
}

#[test]
fn sidebar_pins_precede_groups_and_recents_follow_message_activity() {
    let mut store = WorkspaceStore::new();
    let s_grp_rec = make_session("grec", AgentKind::Claude, "G Recent", 500, false, false);
    let s_grp_pin = make_session("gpin", AgentKind::Claude, "G Pinned", 100, false, false);
    let s_pin_a = make_session("pina", AgentKind::Claude, "Pin A", 50, false, false);
    let s_pin_b = make_session("pinb", AgentKind::Claude, "Pin B", 900, false, false);
    let s_rec_muted = make_session("rmut", AgentKind::Claude, "Muted New", 999, false, false);
    let s_rec_old = make_session("rold", AgentKind::Claude, "Active Old", 200, false, false);
    let s_rec_new = make_session("rnew", AgentKind::Claude, "Active New", 400, false, false);

    let all = [
        s_grp_rec,
        s_grp_pin,
        s_pin_a,
        s_pin_b,
        s_rec_muted,
        s_rec_old,
        s_rec_new,
    ];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();

    let k = |idx: usize| inputs[idx].key.clone();
    let grp = store.create_group(DEFAULT_WORKSPACE_ID, "Core", None);
    store.toggle_group_for_session(&k(0), DEFAULT_WORKSPACE_ID, Some(&grp.id), "");
    store.toggle_group_for_session(&k(1), DEFAULT_WORKSPACE_ID, Some(&grp.id), "");
    store.toggle_pin(&k(1), PinScope::Workspace); // A grouped pin moves to the shared Pinned area.

    // Ungrouped pinned in manual order (pin_b=0, pin_a=1)
    store.toggle_pin(&k(2), PinScope::Workspace);
    store.toggle_pin(&k(3), PinScope::Workspace);
    store.session_meta.get_mut(&k(3)).unwrap().manual_order = Some(0);
    store.session_meta.get_mut(&k(2)).unwrap().manual_order = Some(1);

    // Muting does not override newest-message ordering.
    store.toggle_session_muted(&k(4));

    let layout = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 1000);
    assert_eq!(layout.groups.len(), 1);
    assert_eq!(
        layout.groups[0]
            .items
            .iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["grec"]
    );
    assert_eq!(
        layout
            .pinned_tiles
            .iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["pinb", "pina", "gpin"]
    );
    assert_eq!(
        layout
            .recents
            .iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["rmut", "rnew", "rold"]
    );
    assert_eq!(
        layout.flat_display_order,
        vec![k(3), k(2), k(1), k(0), k(4), k(6), k(5)]
    );

    // Starred workspace uses independent starred_pinned & starred_group_id
    store.toggle_favorite(&k(5));
    store.toggle_favorite(&k(6));
    store.toggle_pin(&k(5), PinScope::Starred); // pinned ONLY in Starred
    let star_layout = store.compute_sidebar_layout(STARRED_WORKSPACE_ID, &inputs, false, 1000);
    assert_eq!(star_layout.pinned_tiles.len(), 1);
    assert_eq!(star_layout.pinned_tiles[0].session_id, "rold");
    assert_eq!(star_layout.recents.len(), 1);
    assert_eq!(star_layout.recents[0].session_id, "rnew");
    // Normal workspace pin unchanged
    assert!(!store.is_pinned(&k(5), PinScope::Workspace));
}

#[test]
fn sidebar_manual_reorder_materializes_and_respects_boundaries() {
    let mut store = WorkspaceStore::new();
    let s1 = make_session("g1", AgentKind::Claude, "G1", 300, false, false);
    let s2 = make_session("g2", AgentKind::Claude, "G2", 200, false, false);
    let s3 = make_session("p1", AgentKind::Claude, "P1", 100, false, false);
    let s4 = make_session("r1", AgentKind::Claude, "R1", 500, false, false);
    let s5 = make_session("r2", AgentKind::Claude, "R2", 400, false, false);
    let all = [s1, s2, s3, s4, s5];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();

    let grp = store.create_group(DEFAULT_WORKSPACE_ID, "G", None);
    store.toggle_group_for_session(&k(0), DEFAULT_WORKSPACE_ID, Some(&grp.id), "");
    store.toggle_group_for_session(&k(1), DEFAULT_WORKSPACE_ID, Some(&grp.id), "");
    store.toggle_pin(&k(2), PinScope::Workspace);

    assert!(store.auto_sort);
    // Move g2 up inside group -> materializes order and disables auto_sort
    assert!(store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &k(1),
        ReorderDirection::Up,
        &inputs,
        true,
        1000
    ));
    assert!(!store.auto_sort);

    // Moving g2 up again clamps at top of group (cannot escape)
    assert!(!store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &k(1),
        ReorderDirection::Up,
        &inputs,
        true,
        1000
    ));
    // Moving g1 down clamps at bottom of group (cannot enter pinned/recents)
    assert!(!store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &k(0),
        ReorderDirection::Down,
        &inputs,
        true,
        1000
    ));
    // Moving solo pinned item neither up nor down crosses into groups or recents
    assert!(!store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &k(2),
        ReorderDirection::Up,
        &inputs,
        true,
        1000
    ));
    assert!(!store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &k(2),
        ReorderDirection::Down,
        &inputs,
        true,
        1000
    ));
    // Moving r2 up swaps with r1 inside recents only
    assert!(store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &k(4),
        ReorderDirection::Up,
        &inputs,
        true,
        1000
    ));
    assert!(!store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &k(4),
        ReorderDirection::Up,
        &inputs,
        true,
        1000
    ));

    let layout = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 1000);
    assert_eq!(layout.groups[0].items[0].session_id, "g2");
    assert_eq!(layout.groups[0].items[1].session_id, "g1");
    assert_eq!(layout.recents[0].session_id, "r2");
    assert_eq!(layout.recents[1].session_id, "r1");
}

#[test]
fn ctrl_digit_resolution_pinned_first_and_unread_only() {
    let mut store = WorkspaceStore::new();
    let s_grp = make_session("g1", AgentKind::Claude, "Grouped", 900, true, false);
    let s_pin = make_session("p1", AgentKind::Claude, "Pinned", 100, true, false);
    let s_rec_read = make_session("r1", AgentKind::Claude, "Rec Read", 800, false, false);
    let s_rec_unread = make_session("r2", AgentKind::Claude, "Rec Unread", 700, true, false);
    let all = [s_grp, s_pin, s_rec_read, s_rec_unread];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();

    let grp = store.create_group(DEFAULT_WORKSPACE_ID, "Grp", None);
    store.toggle_group_for_session(&k(0), DEFAULT_WORKSPACE_ID, Some(&grp.id), "");
    store.toggle_pin(&k(1), PinScope::Workspace);

    // Open group: pinned first (1), then group (2), then recents (3, 4)
    let layout = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 1000);
    assert_eq!(layout.resolve_ctrl_digit(1), Some(k(1).as_str()));
    assert_eq!(layout.resolve_ctrl_digit(2), Some(k(0).as_str()));
    assert_eq!(layout.resolve_ctrl_digit(3), Some(k(2).as_str()));
    assert_eq!(layout.resolve_ctrl_digit(4), Some(k(3).as_str()));

    // Collapsed group skipped in Ctrl+1..9
    store.toggle_group_collapsed(&grp.id);
    let collapsed = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 1000);
    assert_eq!(collapsed.resolve_ctrl_digit(1), Some(k(1).as_str()));
    assert_eq!(collapsed.resolve_ctrl_digit(2), Some(k(2).as_str()));
    assert_eq!(collapsed.resolve_ctrl_digit(3), Some(k(3).as_str()));

    // unread_only skips read sessions
    let unread_layout = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, true, 1000);
    assert_eq!(unread_layout.resolve_ctrl_digit(1), Some(k(1).as_str()));
    assert_eq!(unread_layout.resolve_ctrl_digit(2), Some(k(3).as_str()));
    assert_eq!(unread_layout.resolve_ctrl_digit(3), None);
}

#[test]
fn sidebar_order_ignores_views_and_dwell_but_tracks_message_input() {
    let sessions: Vec<_> = (0..12)
        .map(|i| {
            make_session(
                &format!("s{i}"),
                AgentKind::Claude,
                "Chat",
                100 - i,
                true,
                false,
            )
        })
        .collect();
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let keys: Vec<_> = inputs.iter().map(|s| s.key.clone()).collect();
    for workspace_id in [ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID] {
        for auto_sort in [true, false] {
            let mut store = WorkspaceStore::new();
            store.auto_sort = auto_sort;
            for (i, key) in keys.iter().enumerate() {
                store
                    .session_meta
                    .entry(key.clone())
                    .or_default()
                    .manual_order = Some(i);
            }
            for (i, key) in keys.iter().enumerate().rev() {
                store.record_session_view(key, 1000 + i as i64);
                store.record_frequent_visit(key, 2000 + i as i64);
                store.mark_session_read(key, &sessions[i]);
                let layout = store.compute_sidebar_layout(workspace_id, &inputs, false, 3000);
                assert_eq!(layout.flat_display_order, keys);
                assert_eq!(layout.ctrl_digit_order, keys);
                assert_eq!(store.recent_views[0].session_key, *key);
                assert!(!store.is_session_unread(key, &sessions[i]));
            }
            let frequent = store.compute_sidebar_layout_with_options(
                workspace_id,
                WorkspaceView::Frequent,
                &inputs,
                false,
                None,
                3000,
            );
            assert_eq!(
                frequent.flat_display_order,
                keys.iter().rev().cloned().collect::<Vec<_>>()
            );
            assert_eq!(
                store
                    .compute_sidebar_layout(workspace_id, &inputs, false, 3000)
                    .flat_display_order,
                keys
            );
            store.record_session_input(&keys[11], 4000);
            let layout = store.compute_sidebar_layout(workspace_id, &inputs, false, 4000);
            if workspace_id == ALL_WORKSPACES_ID || auto_sort {
                assert_eq!(layout.ctrl_digit_order[0], keys[11]);
            } else {
                assert_eq!(layout.ctrl_digit_order, keys);
            }
        }
    }
}

#[test]
fn record_recent_view_only_moves_recents_and_leaves_frequent_alone() {
    let mut store = WorkspaceStore::new();
    let key = "h:claude:pass-through";
    store.record_frequent_visit(key, 500);
    store.record_recent_view_only("h:claude:earlier", 1_000);
    store.record_recent_view_only(key, 2_000);

    let recents: Vec<_> = store
        .recent_views
        .iter()
        .map(|entry| (entry.session_key.as_str(), entry.viewed_at_ms))
        .collect();
    assert_eq!(recents, [(key, 2_000), ("h:claude:earlier", 1_000)]);
    assert_eq!(store.session_meta[key].frequent_visits_ms, vec![500]);
    assert_eq!(store.session_meta[key].last_used_ms, 500);
    assert!(!store.session_meta.contains_key("h:claude:earlier"));
}

#[test]
fn sidebar_frequent_decays_stale_visit_counts_below_fresh_work() {
    let now = 20 * 24 * 60 * 60 * 1000;
    let minute = 60_000_i64;
    let hour = 60 * minute;
    let day = 24 * hour;
    let sessions = [
        make_session("stale", AgentKind::Claude, "Stale", now - day, false, false),
        make_session("typed", AgentKind::Claude, "Typed", now - day, false, false),
        make_session("visits", AgentKind::Claude, "Visits", now - day, false, false),
        make_session("idle", AgentKind::Claude, "Idle", now, false, false),
    ];
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();
    for auto_sort in [true, false] {
        let mut store = WorkspaceStore::new();
        store.auto_sort = auto_sort;
        // Twenty opens, all five days ago.
        for index in 0..20_i64 {
            store.record_frequent_visit(&k(0), now - 5 * day - index * hour);
        }
        // One message an hour ago plus two opens today.
        store.record_session_input(&k(1), now - hour);
        store.record_frequent_visit(&k(1), now - 3 * minute);
        store.record_frequent_visit(&k(1), now - 2 * minute);
        // Three opens on separate minutes today.
        for index in 1..=3_i64 {
            store.record_frequent_visit(&k(2), now - index * minute);
        }
        store.toggle_pin(&k(0), PinScope::Workspace);
        store.toggle_group_for_session(&k(2), DEFAULT_WORKSPACE_ID, None, "Group");
        store.session_meta.get_mut(&k(0)).unwrap().manual_order = Some(0);
        store.recents_section_collapsed = true;
        for workspace_id in [ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID] {
            let layout = store.compute_sidebar_layout_with_options(
                workspace_id,
                WorkspaceView::Frequent,
                &inputs,
                false,
                None,
                now,
            );
            assert_eq!(layout.flat_display_order, vec![k(1), k(2), k(0)]);
            if workspace_id == ALL_WORKSPACES_ID {
                assert_eq!(layout.ctrl_digit_order, layout.flat_display_order);
            } else {
                assert!(layout.ctrl_digit_order.is_empty());
            }
            // Frequent ignores pins, groups and manual order.
            assert!(layout.groups.is_empty());
            assert!(layout.pinned_tiles.is_empty());
        }
    }
}

#[test]
fn sidebar_frequent_decays_visits_and_inputs_inside_the_rolling_window() {
    let now = 20 * 24 * 60 * 60 * 1000;
    let minute = 60_000_i64;
    let day = 24 * 60 * minute;
    let sessions: Vec<_> = (0..6)
        .map(|i| {
            make_session(
                &format!("s{i}"),
                AgentKind::Claude,
                "Chat",
                now - 30 * day,
                false,
                false,
            )
        })
        .collect();
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();
    let mut store = WorkspaceStore::new();
    store.record_frequent_visit(&k(0), now - minute);
    // Inside the 14-day window but far too decayed to rank.
    store.record_frequent_visit(&k(1), now - 13 * day);
    store.record_frequent_visit(&k(2), now - 15 * day);
    // Older stores recorded input without a visit; today's still counts.
    store.session_meta.entry(k(3)).or_default().last_input_ms = Some(now - minute);
    store.session_meta.entry(k(4)).or_default().last_input_ms = Some(now - 15 * day);
    // A clock-skewed visit from another device counts as fresh, not as an expiry.
    store.record_frequent_visit(&k(5), now + 1);

    let layout = store.compute_sidebar_layout_with_options(
        ALL_WORKSPACES_ID,
        WorkspaceView::Frequent,
        &inputs,
        false,
        None,
        now,
    );
    assert_eq!(layout.flat_display_order, vec![k(3), k(5), k(0)]);
    assert_eq!(
        frequent_score(&store.session_meta[&k(1)].frequent_visits_ms, None, now),
        0
    );
    assert_eq!(
        frequent_score(&store.session_meta[&k(2)].frequent_visits_ms, None, now),
        0
    );
}

#[test]
fn frequent_score_halves_every_day_and_stops_at_the_rolling_window() {
    let day = 24 * 60 * 60 * 1000_i64;
    let now = 100 * day;
    assert_eq!(frequent_score(&[], Some(now), now), 4_000);
    assert_eq!(frequent_score(&[], Some(now - day), now), 2_000);
    assert_eq!(frequent_score(&[], Some(now - 2 * day), now), 1_000);
    assert_eq!(frequent_score(&[now], None, now), 1_000);
    assert_eq!(frequent_score(&[now - day], None, now), 500);
    let expired = now - SIDEBAR_FREQUENT_WINDOW_MS - 1;
    assert_eq!(frequent_score(&[expired], None, now), 0);
    assert_eq!(frequent_score(&[], Some(expired), now), 0);
    assert_eq!(frequent_score(&[], None, now), 0);
}

#[test]
fn sidebar_frequent_history_survives_reload_and_prunes_expired_visits() {
    let now = 20 * 24 * 60 * 60 * 1000;
    let session = make_session("s1", AgentKind::Claude, "Chat", 100, false, false);
    let input = make_input("h", &session);
    let key = &input.key;
    let mut store = WorkspaceStore::new();
    store.record_session_view(key, now - 14 * 24 * 60 * 60 * 1000 - 1);
    store.record_session_view(key, now - 1);
    store.record_session_view(key, now - 1);
    store.record_session_input(key, now);
    assert_eq!(
        store.session_meta[key].frequent_visits_ms,
        vec![now - 1, now]
    );
    let loaded: WorkspaceStore =
        serde_json::from_slice(&serde_json::to_vec(&store).unwrap()).unwrap();
    let layout = loaded.compute_sidebar_layout_with_options(
        ALL_WORKSPACES_ID,
        WorkspaceView::Frequent,
        std::slice::from_ref(&input),
        false,
        None,
        now,
    );
    assert_eq!(layout.flat_display_order, vec![key.clone()]);
    assert_eq!(loaded, store);
}

#[test]
fn sidebar_frequent_excludes_inactive_and_respects_scope_and_unread() {
    let now = 2_000;
    let mut sessions: Vec<_> = (0..6)
        .map(|i| {
            make_session(
                &format!("s{i}"),
                AgentKind::Claude,
                "Chat",
                100,
                i == 0,
                false,
            )
        })
        .collect();
    sessions[1].archived = true;
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();
    let mut store = WorkspaceStore::new();
    let other = store.create_workspace("Other work", None).unwrap().id;
    let snoozed = store.create_workspace("Snoozed", None).unwrap().id;
    store.session_meta.entry(k(3)).or_default().workspace_id = Some(other);
    store.session_meta.entry(k(4)).or_default().workspace_id = Some(snoozed.clone());
    store.snooze_workspace(&snoozed, now + 1_000, now).unwrap();
    store.archive_to_waiting_session(&k(2), now, &sessions[2]);
    for input in &inputs {
        store.record_session_view(&input.key, now);
    }
    let layout = store.compute_sidebar_layout_with_options(
        ALL_WORKSPACES_ID,
        WorkspaceView::Frequent,
        &inputs,
        false,
        None,
        now,
    );
    assert_eq!(layout.flat_display_order, vec![k(0), k(3), k(5)]);
    let scoped = store.compute_sidebar_layout_with_options(
        DEFAULT_WORKSPACE_ID,
        WorkspaceView::Frequent,
        &inputs,
        true,
        Some(&k(5)),
        now,
    );
    assert_eq!(scoped.flat_display_order, vec![k(0), k(5)]);
}

#[test]
fn sidebar_navigation_order_includes_sessions_beyond_digit_shortcuts() {
    let store = WorkspaceStore::new();
    let sessions: Vec<_> = (0..12)
        .map(|i| {
            make_session(
                &format!("s{i}"),
                AgentKind::Claude,
                "Chat",
                100 - i,
                false,
                false,
            )
        })
        .collect();
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let expected: Vec<_> = inputs.iter().map(|s| s.key.clone()).collect();
    for workspace_id in [ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID] {
        let layout = store.compute_sidebar_layout(workspace_id, &inputs, false, 1000);
        assert_eq!(layout.ctrl_digit_order, expected);
        assert_eq!(layout.resolve_ctrl_digit(9), Some(expected[8].as_str()));
        assert_eq!(layout.resolve_ctrl_digit(10), None);
    }
}

#[test]
fn frequent_48h_input_12h_visit_and_3_visit_habit_boundaries() {
    let now = 100_000_000_i64;
    let hour = 60 * 60 * 1000_i64;
    // Input stays in Frequent for 48h.
    assert!(qualifies_for_frequent(
        &[],
        Some(now - FREQUENT_INPUT_WINDOW_MS),
        now
    ));
    assert!(!qualifies_for_frequent(
        &[],
        Some(now - FREQUENT_INPUT_WINDOW_MS - 1),
        now
    ));

    // FrontPeriodTracker dwell & focus-loss reset
    let mut tracker = FrontPeriodTracker::new();
    assert!(!tracker.select(Some("h:claude:s1"), false, true, now, 1000));
    assert!(!tracker.select(Some("h:claude:s1"), true, false, now, 1000));
    assert!(tracker.select(Some("h:claude:s1"), true, true, now, 1000));
    assert_eq!(tracker.poll_visit(10_999), None);
    // Focus loss resets timer
    assert!(!tracker.select(Some("h:claude:s1"), true, false, now + 5000, 10_500));
    assert!(tracker.select(Some("h:claude:s1"), true, true, now + 6000, 11_000));
    assert_eq!(tracker.poll_visit(20_999), None);
    assert_eq!(
        tracker.poll_visit(21_000),
        Some(("h:claude:s1".to_string(), now + 6000))
    );
    // Emits only once per period
    assert_eq!(tracker.poll_visit(30_000), None);

    // One open qualifies for 12h.
    assert!(qualifies_for_frequent(
        &[now - FREQUENT_VISIT_WINDOW_MS],
        None,
        now
    ));
    assert!(!qualifies_for_frequent(
        &[now - FREQUENT_VISIT_WINDOW_MS - 1],
        None,
        now
    ));

    // Three opens on separate minutes make a daily-driver habit that survives past 12h.
    let habit = vec![now - 3 * hour, now - 2 * hour, now - hour];
    assert!(qualifies_for_frequent(&habit, None, now));
    // Two opens, however recent, are not a habit on their own.
    assert!(!qualifies_for_frequent(
        &[now - 20 * hour, now - 19 * hour],
        None,
        now
    ));

    // History stays bounded, evicting oldest visits first.
    let mut store = WorkspaceStore::new();
    let total = FREQUENT_MAX_VISITS as i64 + 2;
    for i in 1..=total {
        store.record_frequent_visit("h:claude:s1", i * 100);
    }
    let visits = &store.session_meta["h:claude:s1"].frequent_visits_ms;
    assert_eq!(visits.len(), FREQUENT_MAX_VISITS);
    assert_eq!(visits[0], 300);
    assert_eq!(*visits.last().unwrap(), total * 100);

    // frequent_order_key is the latest interaction, typed or opened.
    let recent_input = now - 5_000;
    let newer_visit = now - 1_000;
    assert_eq!(
        frequent_order_key(&[newer_visit], Some(recent_input)),
        newer_visit
    );
    assert_eq!(
        frequent_order_key(&[recent_input], Some(newer_visit)),
        newer_visit
    );
    assert_eq!(frequent_order_key(&[], None), 0);
}

#[test]
fn frequent_ranks_by_latest_open_or_message_and_ignores_bot_replies() {
    let mut store = WorkspaceStore::new();
    let now = 100_000_000_i64;
    let minute = 60_000;
    let sessions = [
        make_session("a", AgentKind::Claude, "A", now - 20 * minute, false, false),
        make_session("b", AgentKind::Claude, "B", now - 3 * 60 * minute, false, false),
        make_session("c", AgentKind::Claude, "C", now - 30 * minute, false, false),
    ];
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();

    store.record_session_input(&k(0), now - 20 * minute);
    store.record_session_input(&k(1), now - 3 * 60 * minute);
    store.record_session_input(&k(2), now - 30 * minute);
    fn ids(store: &WorkspaceStore, split: &InboxSplit, inputs: &[SessionInput<'_>]) -> Vec<String> {
        store
            .query_inbox(split, inputs, false, "", 100_000_000)
            .into_iter()
            .map(|r| r.session_id)
            .collect()
    }
    assert_eq!(ids(&store, &InboxSplit::Frequent, &inputs), ["a", "c", "b"]);

    // A single open a minute ago lifts B to the top, above A's newer typing.
    store.record_session_view(&k(1), now - minute);
    assert_eq!(ids(&store, &InboxSplit::Frequent, &inputs), ["b", "a", "c"]);

    // A bot reply on C rises in All but never in Frequent.
    let mut replied = sessions.clone();
    replied[2].updated_at_ms = now;
    replied[2].last_assistant_ms = Some(now);
    let replied_inputs: Vec<_> = replied.iter().map(|s| make_input("h", s)).collect();
    assert_eq!(
        ids(&store, &InboxSplit::Frequent, &replied_inputs),
        ["b", "a", "c"]
    );
    assert_eq!(ids(&store, &InboxSplit::All, &replied_inputs)[0], "c");

    // A chat opened once within 6h qualifies with no typing at all.
    let fresh = make_session("d", AgentKind::Claude, "D", now - minute, false, false);
    let fresh_input = [make_input("h", &fresh)];
    assert!(store
        .query_inbox(&InboxSplit::Frequent, &fresh_input, false, "", now)
        .is_empty());
    store.record_session_view(&fresh_input[0].key, now - 5 * minute);
    assert_eq!(ids(&store, &InboxSplit::Frequent, &fresh_input), ["d"]);
}

#[test]
fn cross_device_human_message_lifts_a_chat_into_both_frequent_views() {
    let minute = 60_000_i64;
    let day = 24 * 60 * minute;
    let now = 100 * day;
    // Android messaged this chat 30 minutes ago; this laptop last touched it two days ago.
    let mut product = make_session("product", AgentKind::Claude, "HT Product", now - 3 * day, false, false);
    product.last_human_input_ms = Some(now - 30 * minute);
    let stale = make_session("stale", AgentKind::Claude, "Stale", now - 5 * day, false, false);
    let inputs = [make_input("h", &product), make_input("h", &stale)];
    let k = |i: usize| inputs[i].key.clone();

    let mut store = WorkspaceStore::new();
    store.session_meta.entry(k(0)).or_default().last_input_ms = Some(now - 2 * day);
    store.record_frequent_visit(&k(0), now - 2 * day);
    // The stale chat is a genuine daily driver from three days ago, so it still qualifies.
    for days in [4, 3, 2] {
        store.record_frequent_visit(&k(1), now - days * day);
    }

    let inbox = store.query_inbox(&InboxSplit::Frequent, &inputs, false, "", now);
    assert_eq!(
        inbox.iter().map(|r| r.session_id.as_str()).collect::<Vec<_>>(),
        ["product", "stale"],
        "a message from another device puts the chat on top immediately"
    );

    let layout = store.compute_sidebar_layout_with_options(
        ALL_WORKSPACES_ID,
        WorkspaceView::Frequent,
        &inputs,
        false,
        None,
        now,
    );
    assert_eq!(layout.flat_display_order, vec![k(0), k(1)]);

    // The other device's message is real activity everywhere, not only in Frequent.
    let all = store.query_inbox(&InboxSplit::All, &inputs, false, "", now);
    assert_eq!(all[0].session_id, "product");
    assert_eq!(all[0].sort_ms, now - 30 * minute);
}

#[test]
fn rapid_clicks_collapse_to_one_visit_and_never_outrank_real_work() {
    let minute = 60_000_i64;
    let now = 100 * 24 * 60 * minute;
    // Ten clicks inside ten seconds are one visit, not ten.
    let spam: Vec<i64> = (0..10_i64).map(|index| now - 10_000 + index * 1_000).collect();
    assert_eq!(frequent_score(&spam, None, now), 1_000);
    // Three opens on three separate minutes do count three times.
    let habit = vec![now - 3 * minute, now - 2 * minute, now - minute];
    let habit_score = frequent_score(&habit, None, now);
    assert!(habit_score > 2_900, "three separate opens all count: {habit_score}");
    // One message beats a burst of clicks.
    let typed = frequent_score(&[], Some(now - 30 * minute), now);
    assert!(typed > 3_800 && typed > habit_score);
    // A single visit an hour ago weighs about the same as the whole burst, because the
    // burst is one visit rather than ten.
    let single_visit = frequent_score(&[now - 60 * minute], None, now);
    assert!(single_visit > 900 && single_visit < 1_000, "{single_visit}");
}

#[test]
fn automated_noise_never_enters_frequent() {
    let hour = 60 * 60 * 1000_i64;
    let now = 100 * 24 * hour;
    for origin in [TurnOrigin::CrossSession, TurnOrigin::System, TurnOrigin::Background] {
        let mut bot = make_session("meeting", AgentKind::Claude, "Daily meeting", now, false, false);
        bot.updated_at_ms = now;
        bot.last_assistant_ms = Some(now);
        bot.last_turn_origin = origin;
        bot.last_human_input_ms = None;
        let inputs = [make_input("h", &bot)];
        let store = WorkspaceStore::new();
        assert!(
            store
                .query_inbox(&InboxSplit::Frequent, &inputs, false, "", now)
                .is_empty(),
            "{origin:?} chatter must never enter the Frequent split"
        );
        assert_eq!(
            store
                .compute_sidebar_layout_with_options(
                    ALL_WORKSPACES_ID,
                    WorkspaceView::Frequent,
                    &inputs,
                    false,
                    None,
                    now,
                )
                .total_visible_sessions(),
            0,
            "{origin:?} chatter must never enter the Frequent view"
        );
        // It is still listed, just not as frequent.
        assert_eq!(
            store
                .query_inbox(&InboxSplit::All, &inputs, false, "", now)
                .len(),
            1
        );
    }
    assert_eq!(frequent_score(&[], None, now), 0);
    assert!(!qualifies_for_frequent(&[], None, now));
}

#[test]
fn inbox_sort_recency_before_unread_and_tiebreakers() {
    let mut store = WorkspaceStore::new();
    let w2 = store.create_workspace("Zeta", None).unwrap();
    let now = 10_000_000_i64;

    let s_new_read = make_session(
        "s1",
        AgentKind::Claude,
        "Newest Read",
        now - 10,
        false,
        false,
    );
    let s_old_unread = make_session(
        "s2",
        AgentKind::Codex,
        "Older Unread Working",
        now - 500,
        true,
        true,
    );
    let s_tie_unread = make_session(
        "s3",
        AgentKind::Antigravity,
        "Tie Unread",
        now - 500,
        true,
        false,
    );
    let s_tie_read = make_session("s4", AgentKind::Claude, "Tie Read", now - 500, false, false);
    let s_muted = make_session("s5", AgentKind::Claude, "Muted", now, true, true);
    let s_excl = make_session("s6", AgentKind::Claude, "Excluded", now, true, true);

    let all = [
        s_new_read,
        s_old_unread,
        s_tie_unread,
        s_tie_read,
        s_muted,
        s_excl,
    ];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();

    store.assign_session_workspace(&k(1), &w2.id);
    store.toggle_session_muted(&k(4));
    store.toggle_inbox_excluded(&k(5));

    let rows = store.query_inbox(&InboxSplit::All, &inputs, false, "", now);
    let ids: Vec<&str> = rows.iter().map(|r| r.session_id.as_str()).collect();
    // Newest read beats older unread+working; at equal timestamp, unread+working > unread > read
    assert_eq!(ids, vec!["s1", "s2", "s3", "s4"]);

    // unread_only filter
    let unread_rows = store.query_inbox(&InboxSplit::All, &inputs, true, "", now);
    assert_eq!(
        unread_rows
            .iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["s2", "s3"]
    );

    // Live substring filter across title, cwd, preview, workspace name, agent label
    assert_eq!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "zeta", now)
            .len(),
        1
    );
    assert_eq!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "antigravity", now)
            .len(),
        1
    );
    assert_eq!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "/repo/s1", now)
            .len(),
        1
    );

    // Frequent split sorts by frequent_order_key desc
    store.record_session_input(&k(3), now - 50);
    store.record_session_input(&k(1), now - 200);
    let freq_rows = store.query_inbox(&InboxSplit::Frequent, &inputs, false, "", now);
    assert_eq!(
        freq_rows
            .iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["s4", "s2"]
    );
}

#[test]
fn inbox_filter_matches_every_whitespace_token_in_any_order() {
    let store = WorkspaceStore::new();
    let now = 10_000_000_i64;
    let one = make_session(
        "m1",
        AgentKind::Claude,
        "Multi Bot Rust",
        now - 10,
        false,
        false,
    );
    let two = make_session(
        "m2",
        AgentKind::Codex,
        "Multi Bot Rust 2",
        now - 20,
        false,
        false,
    );
    let other = make_session(
        "p1",
        AgentKind::Codex,
        "Multi Python Tool",
        now - 30,
        false,
        false,
    );
    let all = [one, two, other];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();

    let ids = |query: &str| {
        store
            .query_inbox(&InboxSplit::All, &inputs, false, query, now)
            .into_iter()
            .map(|r| r.session_id)
            .collect::<Vec<_>>()
    };

    assert_eq!(ids("multi rust"), vec!["m1", "m2"]);
    assert_eq!(ids("rust multi"), vec!["m1", "m2"]);
    assert_eq!(ids("MULTI RUST"), vec!["m1", "m2"]);
    assert_eq!(ids("  multi   rust  "), vec!["m1", "m2"]);
    let broad = ids("multi r");
    assert!(broad.contains(&"m1".to_string()) && broad.contains(&"m2".to_string()));
    assert_eq!(ids("multi python"), vec!["p1"]);
    assert!(ids("multi rust python").is_empty());
    assert!(ids("multi nomatch").is_empty());
}

#[test]
fn inbox_splits_with_sessions_hides_zero_count_splits_and_keeps_all() {
    let mut store = WorkspaceStore::new();
    let now = 10_000_000_i64;

    // No sessions at all: only `All` survives so the Inbox keeps a live tab
    assert_eq!(
        store.inbox_splits_with_sessions(&[], false, "", now),
        vec![InboxSplit::All]
    );

    let back = store.create_workspace("Backend", None).unwrap();
    let shelf = store.create_workspace("Empty Shelf", None).unwrap();

    let s1 = make_session("s1", AgentKind::Claude, "Favorite", now - 10, false, false);
    let s2 = make_session("s2", AgentKind::Codex, "Frequent", now - 20, false, false);
    let s3 = make_session("s3", AgentKind::Claude, "Backend", now - 30, false, false);
    let all = [s1, s2, s3];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();

    store.toggle_favorite(&k(0));
    store.record_session_input(&k(1), now);
    store.assign_session_workspace(&k(2), &back.id);

    let splits = store.inbox_splits_with_sessions(&inputs, false, "", now);
    assert_eq!(
        splits,
        vec![
            InboxSplit::Frequent,
            InboxSplit::All,
            InboxSplit::Favorites,
            InboxSplit::Workspace(back.id.clone()),
            // s1 and s2 never leave the default workspace, which sorts last by default
            InboxSplit::Workspace(DEFAULT_WORKSPACE_ID.to_string()),
        ],
        "only splits with >= 1 session stay in the Inbox split bar"
    );
    assert!(
        !splits.contains(&InboxSplit::Workspace(shelf.id.clone())),
        "an empty custom workspace must be hidden"
    );

    // The workspace lists behind the Sidebar switcher and Settings stay unfiltered
    assert!(
        store
            .visible_workspaces(now)
            .iter()
            .any(|w| w.id == shelf.id),
        "empty workspaces must stay manageable in the Sidebar and Settings"
    );

    // A filter that matches nothing leaves only `All`
    assert_eq!(
        store.inbox_splits_with_sessions(&inputs, false, "no-such-title", now),
        vec![InboxSplit::All]
    );

    // An unread-only filter with nothing unread leaves only `All`
    assert_eq!(
        store.inbox_splits_with_sessions(&inputs, true, "", now),
        vec![InboxSplit::All]
    );

    // Emptying a split hides it again
    store.toggle_favorite(&k(0));
    assert!(
        !store
            .inbox_splits_with_sessions(&inputs, false, "", now)
            .contains(&InboxSplit::Favorites),
        "Favorites 0 must drop out of the split bar"
    );
}

#[test]
fn inbox_waiting_undo_and_auto_unarchive_and_unread_badge() {
    let mut store = WorkspaceStore::new();
    let now = 50_000;
    let mut s1 = make_session("s1", AgentKind::Claude, "One", 1000, true, false);
    let s2 = make_session("s2", AgentKind::Claude, "Two", 1000, true, false);
    let s3 = make_session("s3", AgentKind::Claude, "Muted", 1000, true, false);
    let all = [s1.clone(), s2.clone(), s3.clone()];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    let k1 = inputs[0].key.clone();
    let k2 = inputs[1].key.clone();
    let k3 = inputs[2].key.clone();
    store.toggle_session_muted(&k3);

    // Unread badge excludes muted
    assert_eq!(store.inbox_unread_count(&inputs), 2);
    store.mark_session_read(&k1, &s1);
    assert_eq!(store.inbox_unread_count(&inputs), 1);

    // Archive to Waiting hides from Inbox and Sidebar
    store.archive_to_waiting(&k1, now, s1.updated_at_ms, s1.last_assistant_id.clone());
    store.archive_to_waiting(&k2, now + 1, s2.updated_at_ms, s2.last_assistant_id.clone());
    assert!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "", now + 2)
            .is_empty()
    );
    assert_eq!(
        store
            .compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, now + 2)
            .total_visible_sessions(),
        1 // only s3 (muted) remains in sidebar
    );

    // Undo LIFO restores s2 first
    assert_eq!(store.undo_last_waiting(), Some(k2.clone()));
    assert!(!store.waiting_sessions.contains_key(&k2));
    assert!(store.waiting_sessions.contains_key(&k1));

    // New assistant activity auto-unarchives s1
    s1.updated_at_ms = 2000;
    s1.last_assistant_id = Some("asst-s1-2000".into());
    s1.last_assistant_ms = Some(2000);
    assert!(store.auto_unarchive_waiting_if_active(&k1, &s1));
    assert!(!store.waiting_sessions.contains_key(&k1));
}

#[test]
fn palette_empty_query_recent5_most_used10_and_8_categories() {
    let mut store = WorkspaceStore::new();
    let snoozed_ws = store.create_workspace("SnoozedWS", None).unwrap();
    let now = 100_000_000_i64;
    store
        .snooze_workspace(&snoozed_ws.id, now + 10_000, now)
        .unwrap();

    let summaries: Vec<SessionSummary> = (0..9)
        .map(|i| {
            make_session(
                &format!("s{i}"),
                AgentKind::Claude,
                &format!("Session {i}"),
                now - (i as i64) * 100,
                false,
                false,
            )
        })
        .collect();
    let inputs: Vec<_> = summaries.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();

    // s0 = current (excluded), s1 = previous (must lead), s2 = snoozed ws (excluded), s3 = waiting (excluded)
    store.assign_session_workspace(&k(2), &snoozed_ws.id);
    store.archive_to_waiting(&k(3), now, 0, None);
    for i in 0..9 {
        store.record_session_view(&k(i), now - (9 - i as i64) * 10);
    }

    let mut stats = PaletteStats::default();
    let mut cmds = Vec::new();
    for i in 0..12 {
        let id = format!("cmd.{i}");
        cmds.push(PaletteCommandSpec {
            id: id.clone(),
            label: format!("Command {i}"),
            chord: String::new(),
            category: PaletteCategory::ALL[i % 8],
            destructive: i == 0 || i == 11,
            aliases: Vec::new(),
            tab_context: true,
            global: true,
        });
        for _ in 0..(12 - i) {
            stats.record_command_use(&id, now - 1000);
        }
    }
    // Add an unused safe & destructive command in Sessions
    cmds.push(PaletteCommandSpec {
        id: "unused.dest".into(),
        label: "AAA Destructive".into(),
        chord: String::new(),
        category: PaletteCategory::Sessions,
        destructive: true,
        aliases: Vec::new(),
        tab_context: false,
        global: true,
    });
    cmds.push(PaletteCommandSpec {
        id: "unused.safe".into(),
        label: "ZZZ Safe".into(),
        chord: String::new(),
        category: PaletteCategory::Sessions,
        destructive: false,
        aliases: Vec::new(),
        tab_context: false,
        global: true,
    });

    let rows = rank_palette(
        &store,
        &stats,
        &inputs,
        &cmds,
        "",
        &PaletteMode::Global,
        Some(&k(0)),
        Some(&k(1)),
        now,
    );

    // Verify Recent sessions: max 5, leads with s1, excludes s0, s2, s3
    assert_eq!(rows[0], PaletteRow::Header("Recent sessions".into()));
    let recent_sids: Vec<&str> = rows[1..]
        .iter()
        .take_while(|r| matches!(r, PaletteRow::Session { .. }))
        .map(|r| match r {
            PaletteRow::Session { session_key, .. } => session_key.as_str(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(recent_sids.len(), 5);
    assert_eq!(recent_sids[0], k(1));
    assert!(!recent_sids.contains(&k(0).as_str()));
    assert!(!recent_sids.contains(&k(2).as_str()));
    assert!(!recent_sids.contains(&k(3).as_str()));

    // Verify Most used has exactly 10 commands and safe precedes destructive
    let mu_idx = rows
        .iter()
        .position(|r| *r == PaletteRow::Header("Most used".into()))
        .unwrap();
    let mu_cmds: Vec<bool> = rows[mu_idx + 1..]
        .iter()
        .take_while(|r| matches!(r, PaletteRow::Command { .. }))
        .map(|r| match r {
            PaletteRow::Command { destructive, .. } => *destructive,
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(mu_cmds.len(), 10);
    // Destructive cmd.0 must appear AFTER all 9 safe commands
    assert!(mu_cmds[9]);
    assert!(mu_cmds[..9].iter().all(|&d| !d));

    // Verify Sessions category puts unused.safe before unused.dest
    let sess_hdr = rows
        .iter()
        .position(|r| *r == PaletteRow::Header("Sessions".into()))
        .unwrap();
    let sess_ids: Vec<&str> = rows[sess_hdr + 1..]
        .iter()
        .take_while(|r| matches!(r, PaletteRow::Command { .. }))
        .map(|r| match r {
            PaletteRow::Command { id, .. } => id.as_str(),
            _ => unreachable!(),
        })
        .collect();
    let safe_pos = sess_ids.iter().position(|&id| id == "unused.safe").unwrap();
    let dest_pos = sess_ids.iter().position(|&id| id == "unused.dest").unwrap();
    assert!(safe_pos < dest_pos);
}

#[test]
fn palette_workspaces_mode_lists_only_visible_workspaces_and_virtual_views() {
    let mut store = WorkspaceStore::new();
    let active = store.create_workspace("Product", None).unwrap();
    let archived = store.create_workspace("Archived", None).unwrap();
    let snoozed = store.create_workspace("Snoozed", None).unwrap();
    store
        .workspaces
        .iter_mut()
        .find(|w| w.id == archived.id)
        .unwrap()
        .archived = true;
    store
        .workspaces
        .iter_mut()
        .find(|w| w.id == snoozed.id)
        .unwrap()
        .snoozed_until_ms = Some(2_000);
    let session = make_session("s1", AgentKind::Claude, "Product", 1_000, false, false);
    let inputs = [make_input("h", &session)];
    let commands = [PaletteCommandSpec {
        id: "cmd".into(),
        label: "Product".into(),
        chord: String::new(),
        category: PaletteCategory::Sessions,
        destructive: false,
        aliases: vec![],
        tab_context: true,
        global: true,
    }];
    let stats = PaletteStats::default();
    let rank = |query| {
        rank_palette(
            &store,
            &stats,
            &inputs,
            &commands,
            query,
            &PaletteMode::Workspaces,
            None,
            None,
            1_000,
        )
    };
    let rows = rank("");
    let choices: Vec<_> = rows
        .iter()
        .map(|r| match r {
            PaletteRow::Workspace {
                workspace_id,
                view,
                name,
                archived,
                ..
            } => {
                assert!(!archived);
                (workspace_id.as_str(), *view, name.as_str())
            }
            other => panic!("unexpected workspace choice: {other:?}"),
        })
        .collect();
    assert_eq!(
        &choices[..4],
        &[
            (ALL_WORKSPACES_ID, WorkspaceView::Frequent, "Frequent"),
            (ALL_WORKSPACES_ID, WorkspaceView::All, "All"),
            (ALL_WORKSPACES_ID, WorkspaceView::Favorites, "Favorites"),
            (ALL_WORKSPACES_ID, WorkspaceView::Proactive, "Proactive"),
        ]
    );
    let ids: Vec<_> = choices[4..].iter().map(|c| c.0).collect();
    assert_eq!(ids, vec![active.id.as_str(), DEFAULT_WORKSPACE_ID]);
    assert!(
        matches!(&rank("pRoDuCt")[..], [PaletteRow::Workspace { workspace_id, view: WorkspaceView::All, .. }] if workspace_id == &active.id)
    );
    assert!(rank("Archived").is_empty());
    assert!(rank("Snoozed").is_empty());
    assert!(rank("no match").is_empty());
    assert!(matches!(
        &rank("frequent")[..],
        [PaletteRow::Workspace {
            view: WorkspaceView::Frequent,
            ..
        }]
    ));
}

#[test]
fn palette_search_includes_done_and_hibernated_but_not_dissolved_sessions() {
    let now = 1_000;
    for state in [
        "active",
        "waiting",
        "archived",
        "hibernated",
        "snoozed",
        "killed",
        "dissolved",
        "archived-workspace",
    ] {
        let mut store = WorkspaceStore::new();
        let workspace = store.create_workspace("Project", None).unwrap();
        let mut session = make_session("s1", AgentKind::Claude, "Find me", now, false, false);
        session.cwd = Some("/home/project-folder".into());
        session.archived = matches!(state, "archived" | "killed");
        session.archive_kill_process = state == "killed";
        let inputs = [make_input("h", &session)];
        let key = &inputs[0].key;
        store.assign_session_workspace(key, &workspace.id);
        match state {
            "waiting" => store.archive_to_waiting_session(key, now, &session),
            "hibernated" => store.hibernate_session(key, &session, Some(now + 60_000), None, false),
            "snoozed" => {
                store
                    .snooze_workspace(&workspace.id, now + 60_000, now)
                    .unwrap();
            }
            "dissolved" => store.dissolve_session(key, now),
            "archived-workspace" => {
                store
                    .workspaces
                    .iter_mut()
                    .find(|ws| ws.id == workspace.id)
                    .unwrap()
                    .archived = true;
            }
            _ => {}
        }
        store.record_session_view(key, now);
        let stats = PaletteStats::default();
        for query in ["Find me", "find", "folder", "claude", ""] {
            let rows = rank_palette(
                &store,
                &stats,
                &inputs,
                &[],
                query,
                &PaletteMode::Global,
                None,
                None,
                now,
            );
            let sessions: Vec<_> = rows
                .iter()
                .filter_map(|row| match row {
                    PaletteRow::Session {
                        session_key,
                        workspace_name,
                        ..
                    } => Some((session_key, workspace_name)),
                    _ => None,
                })
                .collect();
            let included = if query.is_empty() {
                state == "active"
            } else {
                !matches!(state, "killed" | "dissolved" | "archived-workspace")
            };
            assert_eq!(sessions.len(), usize::from(included), "{state}: {query:?}");
            if included {
                let label = match state {
                    "waiting" | "archived" => "Project · Done",
                    "hibernated" | "snoozed" => "Project · Hibernated",
                    _ => "Project",
                };
                assert_eq!(sessions[0], (key, &label.to_string()), "{state}: {query:?}");
            }
        }
    }
}

#[test]
fn palette_main_search_ranks_sessions_above_equal_matching_workspaces() {
    let mut store = WorkspaceStore::new();
    let workspace = store.create_workspace("Product", None).unwrap();
    let session = make_session("s1", AgentKind::Claude, "Product", 0, false, false);
    let inputs = [make_input("h", &session)];
    for query in ["Product", "PROD", "duct"] {
        let rows = rank_palette(
            &store,
            &PaletteStats::default(),
            &inputs,
            &[],
            query,
            &PaletteMode::Global,
            None,
            None,
            1_000,
        );
        assert!(
            matches!(&rows[0], PaletteRow::Session { session_key, .. } if session_key == &inputs[0].key)
        );
        assert!(
            matches!(&rows[1], PaletteRow::Workspace { workspace_id, .. } if workspace_id == &workspace.id)
        );
    }
}

#[test]
fn palette_typed_match_ranks_frecency_band_dominance_and_del_boost() {
    // 4 > 3 > 2 > 1 > 0 including Unicode
    assert_eq!(palette_text_match_rank("Kraków", "kraków"), 4);
    assert_eq!(palette_text_match_rank("Kraków Server", "kraków"), 3);
    assert_eq!(palette_text_match_rank("Open Kraków", "kraków"), 2);
    assert_eq!(palette_text_match_rank("MyKrakówApp", "kraków"), 1);
    assert_eq!(palette_text_match_rank("Warsaw", "kraków"), 0);

    // Recency band strictly dominates lifetime count (step 16 > max freq 15)
    let now = 200_i64 * 24 * 3_600_000;
    let six_days_once = palette_frecency_at(
        PaletteUsage {
            count: 1,
            last_used_ms: now - 6 * 24 * 3_600_000,
        },
        now,
    );
    let eight_days_max = palette_frecency_at(
        PaletteUsage {
            count: u32::MAX,
            last_used_ms: now - 8 * 24 * 3_600_000,
        },
        now,
    );
    assert_eq!(six_days_once, 64);
    assert_eq!(eight_days_max, 48 + 15);
    assert!(six_days_once > eight_days_max);

    // "del" prefix boosts Delete session over Delete workspace even if workspace used more
    let store = WorkspaceStore::new();
    let mut stats = PaletteStats::default();
    for _ in 0..50 {
        stats.record_command_use("workspace.delete", now - 1000);
    }
    let cmds = vec![
        PaletteCommandSpec {
            id: "workspace.delete".into(),
            label: "Delete workspace".into(),
            chord: String::new(),
            category: PaletteCategory::WorkspacesAndWindows,
            destructive: true,
            aliases: vec![],
            tab_context: false,
            global: true,
        },
        PaletteCommandSpec {
            id: "session.delete".into(),
            label: "Delete session".into(),
            chord: "Ctrl+Shift+W".into(),
            category: PaletteCategory::Sessions,
            destructive: true,
            aliases: vec![],
            tab_context: true,
            global: true,
        },
    ];

    let rows = rank_palette(
        &store,
        &stats,
        &[],
        &cmds,
        "del",
        &PaletteMode::Global,
        None,
        None,
        now,
    );
    assert_eq!(rows.len(), 2);
    match &rows[0] {
        PaletteRow::Command { id, .. } => assert_eq!(id, "session.delete"),
        other => panic!("expected session.delete first, got {other:?}"),
    }

    // TabContext excludes global-only commands & sessions
    let s1 = make_session("s1", AgentKind::Claude, "Delete me", now, false, false);
    let inputs = [make_input("h", &s1)];
    let tab_rows = rank_palette(
        &store,
        &stats,
        &inputs,
        &cmds,
        "del",
        &PaletteMode::TabContext {
            target_session_key: inputs[0].key.clone(),
        },
        None,
        None,
        now,
    );
    assert_eq!(tab_rows.len(), 1);
    match &tab_rows[0] {
        PaletteRow::Command { id, .. } => assert_eq!(id, "session.delete"),
        other => panic!("expected tab_context command only, got {other:?}"),
    }
}

#[test]
fn canonical_f2_rename_utf8_63_char_cap_and_blank_rejection() {
    let mut store = WorkspaceStore::new();
    let key = canonical_session_key("h", AgentKind::Claude, "s1");

    // Blank/whitespace rejected
    assert_eq!(canonicalize_session_title("   \t\r\n  "), None);
    assert_eq!(store.apply_session_rename(&key, "   "), None);
    assert!(!store.session_titles.contains_key(&key));

    // Trims surrounding whitespace and locks manual: true
    let renamed = store.apply_session_rename(&key, "  Deploy Fix  ").unwrap();
    assert_eq!(renamed, "Deploy Fix");
    assert!(store.session_titles[&key].manual);
    assert_eq!(store.effective_title(&key, "Original"), "Deploy Fix");

    // Blank rename preserves existing name
    assert_eq!(store.apply_session_rename(&key, "\t  \n"), None);
    assert_eq!(store.effective_title(&key, "Original"), "Deploy Fix");

    // 70-char multibyte UTF-8 truncates cleanly to exact 63 chars
    let utf8_70 = "🚀日Kraków🚀日Kraków🚀日Kraków🚀日Kraków🚀日Kraków🚀日Kraków🚀日Kraków🚀日Kraków🚀日Kraków";
    assert!(utf8_70.chars().count() > 63);
    let capped = store.apply_session_rename(&key, utf8_70).unwrap();
    assert_eq!(capped.chars().count(), 63);
    assert_eq!(store.effective_title(&key, "Original"), capped);
}

#[test]
fn toggle_session_group_collapsed_handles_normal_starred_and_ungrouped() {
    let mut store = WorkspaceStore::new();
    let key = canonical_session_key("h", AgentKind::Claude, "s1");

    // Ungrouped session is a no-op
    assert_eq!(
        store.toggle_session_group_collapsed(&key, DEFAULT_WORKSPACE_ID),
        None
    );
    assert!(store.groups.is_empty());

    // Normal scope group collapses and expands without ungrouping
    let gid = store
        .toggle_group_for_session(&key, DEFAULT_WORKSPACE_ID, None, "Backend")
        .unwrap();
    assert_eq!(
        store.toggle_session_group_collapsed(&key, DEFAULT_WORKSPACE_ID),
        Some(true)
    );
    assert!(store.groups.iter().find(|g| g.id == gid).unwrap().collapsed);
    assert_eq!(
        store.session_meta[&key].group_id.as_deref(),
        Some(gid.as_str())
    );
    assert_eq!(
        store.toggle_session_group_collapsed(&key, DEFAULT_WORKSPACE_ID),
        Some(false)
    );

    // Starred scope group collapses and expands independently
    store.toggle_favorite(&key);
    assert_eq!(
        store.toggle_session_group_collapsed(&key, STARRED_WORKSPACE_ID),
        None
    );
    let sgid = store
        .toggle_group_for_session(&key, STARRED_WORKSPACE_ID, None, "StarGrp")
        .unwrap();
    assert_eq!(
        store.toggle_session_group_collapsed(&key, STARRED_WORKSPACE_ID),
        Some(true)
    );
    assert!(
        store
            .groups
            .iter()
            .find(|g| g.id == sgid)
            .unwrap()
            .collapsed
    );
    assert!(!store.groups.iter().find(|g| g.id == gid).unwrap().collapsed);
}

#[test]
fn waiting_unread_session_does_not_immediately_unarchive_until_new_activity() {
    let mut store = WorkspaceStore::new();
    let mut s_unread = make_session("s1", AgentKind::Claude, "Unread", 1000, true, false);
    s_unread.last_assistant_id = Some("asst-1".into());
    s_unread.last_assistant_ms = Some(1000);
    let key = canonical_session_key("h", AgentKind::Claude, "s1");

    // Primary Inbox workflow: archive unread session without marking read first
    store.archive_to_waiting(&key, 2000, 1000, Some("asst-1".into()));
    assert!(store.waiting_sessions.contains_key(&key));

    // Polling identical SessionSummary MUST NOT unarchive
    assert!(!store.auto_unarchive_waiting_if_active(&key, &s_unread));
    assert!(store.waiting_sessions.contains_key(&key));

    // New assistant reply wakes it
    s_unread.updated_at_ms = 2500;
    s_unread.last_assistant_id = Some("asst-2".into());
    s_unread.last_assistant_ms = Some(2500);
    assert!(store.auto_unarchive_waiting_if_active(&key, &s_unread));
    assert!(!store.waiting_sessions.contains_key(&key));

    // Read session archived via archive_to_waiting_session wakes if needs_attention flips true
    let mut s_read = make_session("s2", AgentKind::Claude, "Read", 1000, false, false);
    let key2 = canonical_session_key("h", AgentKind::Claude, "s2");
    store.archive_to_waiting_session(&key2, 2000, &s_read);
    assert!(!store.auto_unarchive_waiting_if_active(&key2, &s_read));
    s_read.needs_attention = true;
    assert!(store.auto_unarchive_waiting_if_active(&key2, &s_read));
}

#[test]
fn read_chat_ignores_tool_activity_and_stays_done_until_a_new_reply() {
    for working in [true, false] {
        for new_id in [true, false] {
            let mut store = WorkspaceStore::new();
            let mut session = make_session("s1", AgentKind::Claude, "Chat", 1000, true, working);
            let key = canonical_session_key("h", session.agent, &session.id);
            session.last_assistant_ms = Some(900);
            store.mark_session_read(&key, &session);
            store.archive_to_waiting_session(&key, 1000, &session);
            assert!(!store.is_session_unread(&key, &session));

            session.updated_at_ms = 3000;
            assert!(!store.is_session_unread(&key, &session));
            assert!(!store.auto_unarchive_waiting_if_active(&key, &session));
            assert_eq!(
                store.session_lifecycle(&key, &session, 3000),
                SessionLifecycle::Done
            );

            if new_id {
                session.last_assistant_id = Some("new-reply".into());
            } else {
                session.last_assistant_ms = Some(3001);
            }
            assert!(store.is_session_unread(&key, &session));
            assert!(store.auto_unarchive_waiting_if_active(&key, &session));
            assert_eq!(
                store.session_lifecycle(&key, &session, 3001),
                SessionLifecycle::Active
            );
            store.mark_session_read(&key, &session);
            assert!(!store.is_session_unread(&key, &session));
        }
    }
}

#[test]
fn file_activity_is_not_a_reply_when_any_assistant_metadata_exists() {
    for (id, at) in [(Some("reply".into()), None), (None, Some(900))] {
        let mut store = WorkspaceStore::new();
        let mut session = make_session("s1", AgentKind::Claude, "Chat", 1000, true, false);
        session.last_assistant_id = id;
        session.last_assistant_ms = at;
        let key = canonical_session_key("h", session.agent, &session.id);
        store.mark_session_read(&key, &session);
        session.updated_at_ms = 3000;
        assert!(!store.is_session_unread(&key, &session));
    }
}

#[test]
fn shell_is_unread_only_for_manual_marks_or_permission_requests() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("btop", AgentKind::Shell, "BTOP", 1000, true, true);
    let key = canonical_session_key("h", session.agent, &session.id);
    assert!(!store.is_session_unread(&key, &session));
    store.mark_session_read(&key, &session);
    session.updated_at_ms = 3000;
    session.last_assistant_id = Some("shell-output".into());
    session.last_assistant_ms = Some(3000);
    assert!(!store.is_session_unread(&key, &session));
    store.mark_session_unread(&key);
    assert!(store.is_session_unread(&key, &session));
    store.mark_session_read(&key, &session);
    assert!(!store.is_session_unread(&key, &session));
    session.waiting_for_permission = true;
    assert!(store.is_session_unread(&key, &session));
}

#[test]
fn routine_cross_session_turns_respect_attention_and_manual_marks() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("s1", AgentKind::Claude, "Chat", 1000, false, true);
    session.last_turn_origin = multibot_proto::TurnOrigin::CrossSession;
    let key = canonical_session_key("h", session.agent, &session.id);
    assert!(!store.is_session_unread(&key, &session));
    store.mark_session_read(&key, &session);
    session.updated_at_ms = 3000;
    session.last_assistant_id = Some("cross-session-reply".into());
    session.last_assistant_ms = Some(3000);
    assert!(!store.is_session_unread(&key, &session));
    store.mark_session_unread(&key);
    assert!(store.is_session_unread(&key, &session));
    store.mark_session_read(&key, &session);
    session.waiting_for_permission = true;
    assert!(store.is_session_unread(&key, &session));
    session.waiting_for_permission = false;
    session.needs_attention = true;
    session.last_assistant_id = Some("attention-reply".into());
    assert!(!store.is_session_unread(&key, &session));
    session.escalation = Some(multibot_proto::EscalationSignal::Notify);
    assert!(store.is_session_unread(&key, &session));
}

#[test]
fn mark_session_read_covers_assistant_timestamps_ahead_of_file_time() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("s1", AgentKind::Claude, "Chat", 1000, true, true);
    session.last_assistant_ms = Some(2000);
    let key = canonical_session_key("h", session.agent, &session.id);
    store.mark_session_read(&key, &session);
    assert!(!store.is_session_unread(&key, &session));
    session.updated_at_ms = 3000;
    assert!(!store.is_session_unread(&key, &session));
    session.last_assistant_ms = Some(3001);
    assert!(store.is_session_unread(&key, &session));
}

#[test]
fn is_session_unread_recovers_when_assistant_id_and_ms_are_none() {
    let mut store = WorkspaceStore::new();
    let mut s = SessionSummary {
        id: "s_min".into(),
        agent: AgentKind::Claude,
        title: "Minimal".into(),
        source_path: "/tmp/s_min.jsonl".into(),
        updated_at_ms: 1000,
        needs_attention: true,
        last_assistant_id: None,
        last_assistant_ms: None,
        ..Default::default()
    };
    let key = canonical_session_key("h", AgentKind::Claude, "s_min");

    assert!(store.is_session_unread(&key, &s));
    store.mark_session_read(&key, &s);
    assert!(!store.is_session_unread(&key, &s));

    s.updated_at_ms = 2000;
    s.working = true;
    assert!(!store.is_session_unread(&key, &s));
    s.waiting_for_permission = true;
    assert!(store.is_session_unread(&key, &s));
    s.waiting_for_permission = false;
    s.working = false;
    assert!(store.is_session_unread(&key, &s));
}

#[test]
fn reorder_session_preserves_auto_sort_on_noop_and_materializes_all_workspaces() {
    let mut store = WorkspaceStore::new();
    let ws_b = store.create_workspace("WorkB", None).unwrap();

    let a1 = make_session("a1", AgentKind::Claude, "A1", 100, false, false);
    let a2 = make_session("a2", AgentKind::Claude, "A2", 500, false, false);
    let b_muted = make_session("b_muted", AgentKind::Claude, "BMuted", 900, false, false);
    let b_old = make_session("b_old", AgentKind::Claude, "BOld", 200, false, false);
    let b_new = make_session("b_new", AgentKind::Claude, "BNew", 400, false, false);
    let all = [a1, a2, b_muted, b_old, b_new];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();

    let ka1 = inputs[0].key.clone();
    let ka2 = inputs[1].key.clone();
    let kb_muted = inputs[2].key.clone();
    let kb_old = inputs[3].key.clone();
    let kb_new = inputs[4].key.clone();

    store.assign_session_workspace(&kb_muted, &ws_b.id);
    store.assign_session_workspace(&kb_old, &ws_b.id);
    store.assign_session_workspace(&kb_new, &ws_b.id);
    store.toggle_session_muted(&kb_muted);

    // No-op move at top boundary MUST NOT flip auto_sort to false
    assert!(store.auto_sort);
    assert!(!store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &ka2,
        ReorderDirection::Up,
        &inputs,
        true,
        1000
    ));
    assert!(store.auto_sort);

    // No-op move for missing session MUST NOT flip auto_sort
    assert!(!store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        "h:claude:missing",
        ReorderDirection::Down,
        &inputs,
        true,
        1000
    ));
    assert!(store.auto_sort);

    // Valid reorder in Workspace A disables auto_sort WITHOUT scrambling Workspace B
    assert!(store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &ka1,
        ReorderDirection::Up,
        &inputs,
        true,
        1000
    ));
    assert!(!store.auto_sort);

    let b_layout = store.compute_sidebar_layout(&ws_b.id, &inputs, false, 1000);
    let b_ids: Vec<&str> = b_layout
        .recents
        .iter()
        .map(|r| r.session_id.as_str())
        .collect();
    assert_eq!(b_ids, vec!["b_muted", "b_new", "b_old"]);
}

#[test]
fn overflow_safety_in_cycle_workspace_id_and_create_group() {
    let mut store = WorkspaceStore::new();
    let work = store.create_workspace("Work", None).unwrap();

    let _ = store.cycle_workspace_id(&work.id, isize::MAX, 1000);
    let _ = store.cycle_workspace_id(&work.id, isize::MIN, 1000);

    store.groups.push(SessionGroup {
        id: "grp-max".into(),
        name: "Max".into(),
        color: None,
        collapsed: false,
        workspace_id: DEFAULT_WORKSPACE_ID.into(),
        position: usize::MAX,
    });
    let created = store.create_group(DEFAULT_WORKSPACE_ID, "Next", None);
    assert_eq!(created.position, usize::MAX);
}

#[test]
fn inbox_unread_count_excludes_snoozed_and_archived_workspaces() {
    let mut store = WorkspaceStore::new();
    let ws_snz = store.create_workspace("Snoozed", None).unwrap();
    let ws_arch = store.create_workspace("Archived", None).unwrap();
    let now = 1_000;
    store.snooze_workspace(&ws_snz.id, 5_000, now).unwrap();
    store.archive_workspace(&ws_arch.id).unwrap();

    let s_snz = make_session("s_snz", AgentKind::Claude, "S", 100, true, false);
    let s_arch = make_session("s_arch", AgentKind::Claude, "A", 100, true, false);
    let s_ok = make_session("s_ok", AgentKind::Claude, "OK", 100, true, false);
    let all = [s_snz, s_arch, s_ok];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    store.assign_session_workspace(&inputs[0].key, &ws_snz.id);
    store.assign_session_workspace(&inputs[1].key, &ws_arch.id);

    assert_eq!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "", now)
            .len(),
        1
    );
    assert_eq!(store.inbox_unread_count(&inputs), 1);
    assert_eq!(store.inbox_unread_count_at(&inputs, now), 1);
    // Once snooze expires at now == 5_000, inbox_unread_count_at includes s_snz again
    assert_eq!(store.inbox_unread_count_at(&inputs, 5_000), 2);
}

#[test]
fn delete_or_archive_last_active_workspace_always_keeps_visible_workspace() {
    let mut store = WorkspaceStore::new();
    let active = store.create_workspace("Active", None).unwrap();
    store.delete_workspace(&active.id, None).unwrap();
    assert!(!store.visible_workspaces(1000).is_empty());
    assert_eq!(store.default_workspace_id(), DEFAULT_WORKSPACE_ID);

    // Archiving the last real workspace leaves the General bucket alive
    let other = store.create_workspace("Other plan", None).unwrap();
    store.archive_workspace(&other.id).unwrap();
    assert!(!store.visible_workspaces(1000).is_empty());
    assert!(
        !store
            .workspace_by_id(DEFAULT_WORKSPACE_ID)
            .unwrap()
            .archived
    );

    // General itself can never be archived or deleted
    assert!(store.archive_workspace(DEFAULT_WORKSPACE_ID).is_err());
    assert!(store.delete_workspace(DEFAULT_WORKSPACE_ID, None).is_err());
    assert!(!store.visible_workspaces(1000).is_empty());
}

#[test]
fn query_inbox_preserves_json_array_order_when_positions_default_zero() {
    let json =
        r#"{"workspaces":[{"id":"w_zebra","name":"Zebra"},{"id":"w_alpha","name":"Alpha"}]}"#;
    let mut store: WorkspaceStore = serde_json::from_str(json).unwrap();

    let s_z = make_session("z_sess", AgentKind::Claude, "Z", 1000, false, false);
    let s_a = make_session("a_sess", AgentKind::Claude, "A", 1000, false, false);
    let all = [s_a, s_z];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    store.assign_session_workspace(&inputs[0].key, "w_alpha");
    store.assign_session_workspace(&inputs[1].key, "w_zebra");

    let rows = store.query_inbox(&InboxSplit::All, &inputs, false, "", 2000);
    let ids: Vec<&str> = rows.iter().map(|r| r.session_id.as_str()).collect();
    assert_eq!(ids, vec!["z_sess", "a_sess"]);
}

#[test]
fn ctrl_digit_order_skips_collapsed_sections_and_palette_matches_non_alnum_word_boundary() {
    let mut store = WorkspaceStore::new();
    let s1 = make_session("s1", AgentKind::Claude, "Pinned", 100, false, false);
    let s2 = make_session("s2", AgentKind::Claude, "Recent", 200, false, false);
    let all = [s1, s2];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    store.toggle_pin(&inputs[0].key, PinScope::Workspace);

    store.pinned_section_collapsed = true;
    let layout1 = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 1000);
    assert_eq!(layout1.ctrl_digit_order, vec![inputs[1].key.clone()]);

    store.pinned_section_collapsed = false;
    store.recents_section_collapsed = true;
    let layout2 = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 1000);
    assert_eq!(layout2.ctrl_digit_order, vec![inputs[0].key.clone()]);

    store.pinned_section_collapsed = true;
    let hidden = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 1000);
    assert!(hidden.ctrl_digit_order.is_empty());
    let all = store.compute_sidebar_layout(ALL_WORKSPACES_ID, &inputs, false, 1000);
    assert_eq!(
        all.ctrl_digit_order,
        vec![inputs[1].key.clone(), inputs[0].key.clone()]
    );

    // Word-boundary match for non-alphanumeric prefixes after separator
    assert_eq!(palette_text_match_rank("Chat View: /rename", "/rename"), 2);
    assert_eq!(palette_text_match_rank("Inbox ★ Favorites", "★"), 2);
    assert_eq!(palette_text_match_rank("foo/bar", "/bar"), 1);
}

#[test]
fn waiting_unread_session_excluded_from_unread_counts_until_woken() {
    let mut store = WorkspaceStore::new();
    let mut s_wait = make_session("s_wait", AgentKind::Claude, "Waiting", 1_000, true, false);
    s_wait.last_assistant_id = Some("a1".into());
    s_wait.last_assistant_ms = Some(1_000);
    let key = canonical_session_key("h", AgentKind::Claude, "s_wait");

    let inputs = [make_input("h", &s_wait)];
    assert_eq!(store.inbox_unread_count(&inputs), 1);
    assert_eq!(store.inbox_unread_count_at(&inputs, 2_000), 1);

    // Archiving unread session to Waiting clears phantom unread badge while hidden
    store.archive_to_waiting_session(&key, 2_000, &s_wait);
    assert_eq!(
        store
            .query_inbox(&InboxSplit::All, &inputs, true, "", 2_000)
            .len(),
        0
    );
    assert_eq!(store.inbox_unread_count(&inputs), 0);
    assert_eq!(store.inbox_unread_count_at(&inputs, 2_000), 0);

    // Once woken by new activity, unread badge returns to 1
    s_wait.updated_at_ms = 3_000;
    s_wait.last_assistant_id = Some("a2".into());
    s_wait.last_assistant_ms = Some(3_000);
    assert!(store.auto_unarchive_waiting_if_active(&key, &s_wait));
    let inputs_woken = [make_input("h", &s_wait)];
    assert_eq!(store.inbox_unread_count(&inputs_woken), 1);
    assert_eq!(store.inbox_unread_count_at(&inputs_woken, 3_000), 1);
}

#[test]
fn archiving_or_deleting_general_while_other_workspace_snoozed_keeps_active_default() {
    // Case 1: Archive general while another workspace is snoozed
    let mut store = WorkspaceStore::new();
    let snz = store.create_workspace("Snoozed", None).unwrap();
    store.snooze_workspace(&snz.id, 100_000, 1_000).unwrap();

    let unassigned = make_session("u1", AgentKind::Claude, "Unassigned", 1_000, true, false);
    let inputs = [make_input("h", &unassigned)];

    // General is the catch-all bucket and refuses to be archived
    assert!(store.archive_workspace(DEFAULT_WORKSPACE_ID).is_err());
    assert!(!store.visible_workspaces(1_000).is_empty());
    let def_id = store.default_workspace_id();
    assert_eq!(def_id, DEFAULT_WORKSPACE_ID);
    let def_ws = store.workspace_by_id(&def_id).unwrap();
    assert!(!def_ws.archived && !def_ws.snoozed);
    assert_eq!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "", 1_000)
            .len(),
        1
    );

    // Case 2: Delete general while another workspace is snoozed
    let mut store2 = WorkspaceStore::new();
    let snz2 = store2.create_workspace("Snoozed", None).unwrap();
    store2.snooze_workspace(&snz2.id, 100_000, 1_000).unwrap();

    // ... and refuses to be deleted
    assert!(store2.delete_workspace(DEFAULT_WORKSPACE_ID, None).is_err());
    assert!(!store2.visible_workspaces(1_000).is_empty());
    let def_id2 = store2.default_workspace_id();
    assert_eq!(def_id2, DEFAULT_WORKSPACE_ID);
    let def_ws2 = store2.workspace_by_id(&def_id2).unwrap();
    assert!(!def_ws2.archived && !def_ws2.snoozed);
    assert_eq!(
        store2
            .query_inbox(&InboxSplit::All, &inputs, false, "", 1_000)
            .len(),
        1
    );
}

#[test]
fn undo_last_waiting_skips_stale_already_auto_unarchived_entries() {
    let mut store = WorkspaceStore::new();
    let s1 = make_session("s1", AgentKind::Claude, "First", 1_000, true, false);
    let mut s2 = make_session("s2", AgentKind::Claude, "Second", 1_000, true, false);
    let k1 = canonical_session_key("h", AgentKind::Claude, "s1");
    let k2 = canonical_session_key("h", AgentKind::Claude, "s2");

    store.archive_to_waiting_session(&k1, 2_000, &s1);
    store.archive_to_waiting_session(&k2, 2_001, &s2);

    // s2 wakes automatically via new activity, leaving a stale top entry on waiting_undo_stack
    s2.updated_at_ms = 3_000;
    s2.last_assistant_id = Some("asst-s2-new".into());
    s2.last_assistant_ms = Some(3_000);
    assert!(store.auto_unarchive_waiting_if_active(&k2, &s2));
    assert!(!store.waiting_sessions.contains_key(&k2));
    assert!(store.waiting_sessions.contains_key(&k1));

    // undo_last_waiting skips stale k2 and restores still-waiting k1
    assert_eq!(store.undo_last_waiting(), Some(k1.clone()));
    assert!(!store.waiting_sessions.contains_key(&k1));
    assert_eq!(store.undo_last_waiting(), None);
}

#[test]
fn all_keeps_open_non_dissolved_shell_visible_during_stale_snapshots() {
    let now = 10_000;
    for state in [
        "done",
        "hibernated",
        "archived",
        "snoozed",
        "dissolved",
        "killed",
    ] {
        let mut store = WorkspaceStore::new();
        let mut shell = make_session(
            "live-shell",
            AgentKind::Shell,
            "Live shell",
            100,
            false,
            false,
        );
        shell.shell_attached = Some(false);
        let key = canonical_session_key("h", shell.agent, &shell.id);
        match state {
            "done" => store.archive_to_waiting_session(&key, 100, &shell),
            "hibernated" => store.hibernate_session(&key, &shell, Some(now + 1_000), None, false),
            "archived" => shell.archived = true,
            "snoozed" => {
                store
                    .snooze_workspace(DEFAULT_WORKSPACE_ID, now + 1_000, now)
                    .unwrap();
            }
            "dissolved" => store.dissolve_session(&key, 100),
            "killed" => {
                shell.archived = true;
                shell.archive_kill_process = true;
            }
            _ => unreachable!(),
        }
        let inputs = [make_input("h", &shell)];
        assert!(
            store
                .compute_sidebar_layout(ALL_WORKSPACES_ID, &inputs, false, now)
                .flat_display_order
                .is_empty(),
            "{state}"
        );
        let layout = store.compute_sidebar_layout_with_options(
            ALL_WORKSPACES_ID,
            WorkspaceView::All,
            &inputs,
            true,
            Some(&key),
            now,
        );
        if matches!(state, "dissolved" | "killed") {
            assert!(layout.flat_display_order.is_empty(), "{state}");
        } else {
            assert_eq!(layout.flat_display_order, vec![key.clone()], "{state}");
            let scoped = store.compute_sidebar_layout_with_options(
                DEFAULT_WORKSPACE_ID,
                WorkspaceView::All,
                &inputs,
                false,
                Some(&key),
                now,
            );
            assert!(scoped.flat_display_order.is_empty(), "{state}");
        }
    }
}

#[test]
fn reactivated_shell_input_promotes_it_to_top_of_all_even_with_stale_archive_flag() {
    let now = 10_000;
    let mut store = WorkspaceStore::new();
    let recent = make_session("recent", AgentKind::Claude, "Recent", 9_000, false, false);
    let mut shell = make_session("quiet", AgentKind::Shell, "Quiet shell", 100, false, false);
    shell.archived = true;
    shell.shell_attached = Some(false);
    let inputs = [make_input("h", &recent), make_input("h", &shell)];
    let key = inputs[1].key.clone();
    store.hibernate_session(&key, &shell, Some(now + 1_000), None, false);
    store.move_to_inbox(&key);
    store.record_session_input(&key, now);
    let layout = store.compute_sidebar_layout_with_options(
        ALL_WORKSPACES_ID,
        WorkspaceView::All,
        &inputs,
        false,
        Some(&key),
        now,
    );
    assert_eq!(layout.flat_display_order, vec![key, inputs[0].key.clone()]);
    assert_eq!(layout.recents[0].used_ms, now);
}

#[test]
fn repo_favicon_import_normalizes_svg_png_ico_and_reuses_cached_files() {
    use crate::favicons::{import_favicon_to_dir, import_repo_favicon_to_dir};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = unique_temp_dir("repo-favicons");
    let cache = dir.join("cache");
    let mut sources = vec![("svg", br##"<svg xmlns="http://www.w3.org/2000/svg" width="256" height="128"><rect width="256" height="128" fill="#f00"/></svg>"##.to_vec())];
    for (ext, format) in [
        ("png", image::ImageFormat::Png),
        ("ico", image::ImageFormat::Ico),
    ] {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(16, 16)
            .write_to(&mut out, format)
            .unwrap();
        sources.push((ext, out.into_inner()));
    }
    for (ext, bytes) in sources {
        let hash = crate::cache::sha256_hex(&bytes);
        let name =
            import_repo_favicon_to_dir(&hash, ext, &STANDARD.encode(&bytes), &cache).unwrap();
        assert_eq!(name, format!("repo-{hash}.png"));
        let png = std::fs::read(cache.join(&name)).unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert!(decoded.width() <= 128);
        assert_eq!(decoded.width(), decoded.height());
        let source = dir.join(format!("source.{ext}"));
        std::fs::write(&source, bytes).unwrap();
        let manual = import_favicon_to_dir(&source, &cache).unwrap();
        assert_eq!(std::fs::read(cache.join(manual)).unwrap(), png);
        let count = std::fs::read_dir(&cache).unwrap().count();
        assert_eq!(
            import_repo_favicon_to_dir(
                &hash,
                ext,
                &STANDARD.encode(std::fs::read(&source).unwrap()),
                &cache
            )
            .unwrap(),
            name
        );
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), count);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repo_favicon_import_rejects_invalid_hash_data_extension_and_oversized_payloads() {
    use crate::favicons::{import_repo_favicon_to_dir, repo_favicon_filename};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = unique_temp_dir("repo-favicon-invalid");
    let cache = dir.join("cache");
    let hash = "a".repeat(64);
    for invalid in [
        "../escape".into(),
        "a".repeat(63),
        "A".repeat(64),
        "g".repeat(64),
    ] {
        assert!(repo_favicon_filename(&invalid).is_none());
        assert!(import_repo_favicon_to_dir(&invalid, "svg", "PHN2Zy8+", &cache).is_err());
    }
    assert!(import_repo_favicon_to_dir(&hash, "../svg", "PHN2Zy8+", &cache).is_err());
    assert!(import_repo_favicon_to_dir(&hash, "svg", "not base64!", &cache).is_err());
    assert!(import_repo_favicon_to_dir(&hash, "svg", "PHN2Zy8+", &cache).is_err());
    let oversized = vec![b'a'; 64 * 1024 + 1];
    let actual_hash = crate::cache::sha256_hex(&oversized);
    assert!(
        import_repo_favicon_to_dir(&actual_hash, "svg", &STANDARD.encode(oversized), &cache)
            .is_err()
    );
    let invalid_image = b"not an image";
    assert!(
        import_repo_favicon_to_dir(
            &crate::cache::sha256_hex(invalid_image),
            "png",
            &STANDARD.encode(invalid_image),
            &cache
        )
        .is_err()
    );
    assert!(!cache.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn workspace_favicon_import_is_bounded_content_addressed_and_basename_only() {
    use crate::favicons::{import_favicon_to_dir, resolve_cached_favicon_path};
    let dir = unique_temp_dir("favicons");
    let cache = dir.join("cache");
    let source = dir.join("misleading.txt");
    let image = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
    image
        .save_with_format(&source, image::ImageFormat::Png)
        .unwrap();
    let filename = import_favicon_to_dir(&source, &cache).unwrap();
    assert_eq!(filename.len(), 20);
    assert!(filename.ends_with(".png"));
    assert_eq!(
        std::fs::read(cache.join(&filename)).unwrap(),
        std::fs::read(&source).unwrap()
    );
    assert_eq!(import_favicon_to_dir(&source, &cache).unwrap(), filename);
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1);
    assert_eq!(
        resolve_cached_favicon_path(&cache, &filename),
        Some(cache.join(&filename))
    );
    for invalid in [
        "",
        "../escape.png",
        "..",
        "a/b.png",
        "a\\b.png",
        "C:icon.png",
        "/icon.png",
    ] {
        assert!(resolve_cached_favicon_path(&cache, invalid).is_none());
    }
    assert!(resolve_cached_favicon_path(&cache, "missing.png").is_none());
    std::fs::write(&source, b"not an image").unwrap();
    assert!(import_favicon_to_dir(&source, &cache).is_err());
    std::fs::write(&source, b"\x89PNG\r\n\x1a\ntruncated").unwrap();
    assert!(import_favicon_to_dir(&source, &cache).is_err());
    std::fs::write(&source, vec![0; 20 * 1024 * 1024 + 1]).unwrap();
    assert!(import_favicon_to_dir(&source, &cache).is_err());
    assert!(import_favicon_to_dir(&dir, &cache).is_err());
    assert!(import_favicon_to_dir(&dir.join("missing"), &cache).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn workspace_favicon_import_downsizes_large_photos_into_square_pngs() {
    use crate::favicons::import_favicon_to_dir;
    use image::GenericImageView as _;
    let dir = unique_temp_dir("favicons-large-photo");
    let cache = dir.join("cache");
    let source = dir.join("photo.bmp");
    let photo = image::RgbImage::from_fn(1024, 512, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
    });
    image::DynamicImage::ImageRgb8(photo)
        .save_with_format(&source, image::ImageFormat::Bmp)
        .unwrap();
    assert!(std::fs::metadata(&source).unwrap().len() > 512 * 1024);
    let filename = import_favicon_to_dir(&source, &cache).unwrap();
    assert_eq!(filename.len(), 20);
    assert!(filename.ends_with(".png"));
    let stored = std::fs::read(cache.join(&filename)).unwrap();
    assert!(stored.len() < 64 * 1024);
    let png = image::load_from_memory_with_format(&stored, image::ImageFormat::Png).unwrap();
    assert_eq!(png.dimensions(), (128, 128));
    let rgba = png.to_rgba8();
    assert_eq!(rgba.get_pixel(64, 0)[3], 0);
    assert_eq!(rgba.get_pixel(0, 0)[3], 0);
    assert_eq!(rgba.get_pixel(127, 127)[3], 0);
    assert_eq!(rgba.get_pixel(64, 64)[3], 255);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn workspace_favicon_import_never_upscales_small_wide_pngs() {
    use crate::favicons::import_favicon_to_dir;
    use image::GenericImageView as _;
    let dir = unique_temp_dir("favicons-small-wide");
    let cache = dir.join("cache");
    let source = dir.join("wide.png");
    image::RgbaImage::from_pixel(64, 32, image::Rgba([0, 128, 255, 255]))
        .save_with_format(&source, image::ImageFormat::Png)
        .unwrap();
    let filename = import_favicon_to_dir(&source, &cache).unwrap();
    let stored = std::fs::read(cache.join(&filename)).unwrap();
    let png = image::load_from_memory_with_format(&stored, image::ImageFormat::Png).unwrap();
    assert_eq!(png.dimensions(), (64, 64));
    let rgba = png.to_rgba8();
    assert_eq!(rgba.get_pixel(32, 0)[3], 0);
    assert_eq!(rgba.get_pixel(32, 63)[3], 0);
    let center = rgba.get_pixel(32, 32);
    assert_eq!(center[3], 255);
    assert_eq!(&center.0[..3], &[0, 128, 255]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn workspace_favicon_import_accepts_tiff_sources() {
    use crate::favicons::import_favicon_to_dir;
    use image::GenericImageView as _;
    let dir = unique_temp_dir("favicons-tiff");
    let cache = dir.join("cache");
    let source = dir.join("scan.tiff");
    image::RgbaImage::from_pixel(32, 24, image::Rgba([10, 200, 30, 255]))
        .save_with_format(&source, image::ImageFormat::Tiff)
        .unwrap();
    let filename = import_favicon_to_dir(&source, &cache).unwrap();
    assert!(filename.ends_with(".png"));
    let stored = std::fs::read(cache.join(&filename)).unwrap();
    let png = image::load_from_memory_with_format(&stored, image::ImageFormat::Png).unwrap();
    assert_eq!(png.dimensions(), (32, 32));
    let rgba = png.to_rgba8();
    assert_eq!(rgba.get_pixel(16, 0)[3], 0);
    let center = rgba.get_pixel(16, 16);
    assert_eq!(center[3], 255);
    assert_eq!(&center.0[..3], &[10, 200, 30]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn workspace_favicon_import_rasterizes_svg_sources() {
    use crate::favicons::import_favicon_to_dir;
    use image::GenericImageView as _;
    let dir = unique_temp_dir("favicons-svg");
    let cache = dir.join("cache");
    let source = dir.join("logo.svg");
    std::fs::write(
        &source,
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100"><rect width="200" height="100" fill="#ff0000"/></svg>"##,
    )
    .unwrap();
    let filename = import_favicon_to_dir(&source, &cache).unwrap();
    assert!(filename.ends_with(".png"));
    let stored = std::fs::read(cache.join(&filename)).unwrap();
    let png = image::load_from_memory_with_format(&stored, image::ImageFormat::Png).unwrap();
    assert_eq!(png.dimensions(), (128, 128));
    let rgba = png.to_rgba8();
    assert_eq!(rgba.get_pixel(64, 0)[3], 0);
    assert_eq!(rgba.get_pixel(64, 127)[3], 0);
    let center = rgba.get_pixel(64, 64);
    assert_eq!(center[3], 255);
    assert_eq!(&center.0[..3], &[255, 0, 0]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn workspace_favicon_defaults_overrides_and_harness_switch_survive_reload() {
    let dir = unique_temp_dir("favicon-persistence");
    let path = dir.join("workspaces.json");
    let mut store = WorkspaceStore::new();
    let ws = store.create_workspace("Icons", None).unwrap();
    store.assign_session_workspace("old", &ws.id);
    assert!(store.set_workspace_favicon(&ws.id, Some("workspace.png".into())));
    assert!(!store.set_workspace_favicon("missing", None));
    assert!(!store.set_workspace_favicon(DEFAULT_WORKSPACE_ID, Some("general.png".into())));
    assert_eq!(store.resolve_session_favicon("old"), Some("workspace.png"));
    store.set_session_favicon("old", Some("session.png".into()));
    assert_eq!(store.resolve_session_favicon("old"), Some("session.png"));
    store.replace_session_key("old", "new");
    store.save_to(&path).unwrap();
    let mut loaded = WorkspaceStore::load_from(&path).unwrap();
    assert_eq!(
        loaded.workspace_by_id(&ws.id).unwrap().favicon.as_deref(),
        Some("workspace.png")
    );
    assert_eq!(loaded.resolve_session_favicon("new"), Some("session.png"));
    loaded.set_session_favicon("new", None);
    assert_eq!(loaded.resolve_session_favicon("new"), Some("workspace.png"));
    loaded.set_workspace_favicon(&ws.id, None);
    assert_eq!(loaded.resolve_session_favicon("new"), None);
    loaded.set_session_favicon("new", Some("../escape.png".into()));
    assert_eq!(loaded.session_meta["new"].favicon, None);
    let meta: SessionMeta = serde_json::from_str(r#"{"favicon":"../escape.png"}"#).unwrap();
    assert_eq!(meta.favicon, None);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn session_favicons_keep_hosts_and_harnesses_distinct_and_inherit_workspace_defaults() {
    let mut store = WorkspaceStore::new();
    let workspace = store.create_workspace("Icons", None).unwrap();
    let first = canonical_session_key("host-a", AgentKind::Codex, "same-id");
    let second = canonical_session_key("host-b", AgentKind::Codex, "same-id");
    let other_agent = canonical_session_key("host-a", AgentKind::Claude, "same-id");
    store.assign_session_workspace(&first, &workspace.id);
    store.assign_session_workspace(&second, &workspace.id);
    assert_eq!(store.resolve_session_favicon(&first), None);
    store.set_workspace_favicon(&workspace.id, Some("workspace.png".into()));
    store.set_session_favicon(&first, Some("session.png".into()));
    assert_eq!(store.resolve_session_favicon(&first), Some("session.png"));
    assert_eq!(store.resolve_session_favicon(&second), Some("workspace.png"));
    assert_eq!(store.resolve_session_favicon(&other_agent), None);
    assert_eq!(store.resolve_session_favicon("unknown"), None);
    store.set_session_favicon(&first, None);
    assert_eq!(store.resolve_session_favicon(&first), Some("workspace.png"));
    store.set_workspace_favicon(&workspace.id, None);
    assert_eq!(store.resolve_session_favicon(&first), None);
    assert_eq!(store.resolve_session_favicon(&second), None);
}

#[test]
fn workspace_favicon_import_supports_all_approved_image_formats() {
    use crate::favicons::import_favicon_to_dir;
    let dir = unique_temp_dir("favicon-formats");
    use image::GenericImageView as _;
    let cache = dir.join("cache");
    for format in [
        image::ImageFormat::Png,
        image::ImageFormat::Jpeg,
        image::ImageFormat::WebP,
        image::ImageFormat::Gif,
        image::ImageFormat::Ico,
        image::ImageFormat::Bmp,
        image::ImageFormat::Tiff,
    ] {
        let source = dir.join("source");
        let image = if format == image::ImageFormat::Jpeg {
            image::DynamicImage::new_rgb8(16, 16)
        } else {
            image::DynamicImage::new_rgba8(16, 16)
        };
        image.save_with_format(&source, format).unwrap();
        let filename = import_favicon_to_dir(&source, &cache).unwrap();
        assert!(filename.ends_with(".png"), "{filename}");
        let stored = std::fs::read(cache.join(&filename)).unwrap();
        let png = image::load_from_memory_with_format(&stored, image::ImageFormat::Png).unwrap();
        assert_eq!(png.dimensions(), (16, 16), "{format:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn smart_filter_scopes_are_not_workspace_targets() {
    let mut store = WorkspaceStore::new();
    for id in [ALL_WORKSPACES_ID, STARRED_WORKSPACE_ID] {
        store.workspaces.push(Workspace {
            id: id.into(),
            ..Default::default()
        });
        assert!(WorkspaceStore::is_smart_filter_scope(
            id,
            WorkspaceView::All
        ));
        assert!(!store.is_real_workspace_id(id));
        assert!(!store.set_workspace_favicon(id, Some("icon.png".into())));
        assert!(store.dissolve_workspace(id, &[], 0).is_err());
        assert!(store.delete_workspace(id, None).is_err());
        assert!(store.add_workspace_folder(id, None, "/repo").is_err());
    }
    assert!(!store.set_workspace_favicon("missing", None));
    // General is the unassigned catch-all bucket, not a real workspace.
    assert!(!store.is_real_workspace_id(DEFAULT_WORKSPACE_ID));
    assert!(!store.set_workspace_favicon(DEFAULT_WORKSPACE_ID, Some("icon.png".into())));
    assert!(
        store
            .add_workspace_folder(DEFAULT_WORKSPACE_ID, None, "/repo")
            .is_err()
    );
    assert!(
        store
            .dissolve_workspace(DEFAULT_WORKSPACE_ID, &[], 0)
            .is_err()
    );
    assert!(store.delete_workspace(DEFAULT_WORKSPACE_ID, None).is_err());
    assert!(store.archive_workspace(DEFAULT_WORKSPACE_ID).is_err());
    assert!(
        store
            .rename_workspace(DEFAULT_WORKSPACE_ID, "Renamed")
            .is_err()
    );
    assert!(!WorkspaceStore::is_smart_filter_scope(
        DEFAULT_WORKSPACE_ID,
        WorkspaceView::All
    ));
    assert_eq!(store.real_workspaces().len(), 0);
    let real = store.create_workspace("Real", None).unwrap();
    assert_eq!(store.real_workspaces().len(), 1);
    assert!(store.is_real_workspace_id(&real.id));
    assert!(store.set_workspace_favicon(&real.id, Some("icon.png".into())));
}

#[test]
fn folder_rules_normalize_match_boundaries_and_choose_most_specific_workspace() {
    assert_eq!(normalize_folder_path(" "), None);
    assert_eq!(normalize_folder_path(" // "), Some("/".into()));
    assert_eq!(
        normalize_folder_path(" C:\\repo\\child\\ "),
        Some("C:/repo/child".into())
    );
    let mut store = WorkspaceStore::new();
    let parent = store.create_workspace("Projects", None).unwrap().id;
    let repo = store.create_workspace("Repo", None).unwrap().id;
    let scoped = store.create_workspace("Scoped", None).unwrap().id;
    assert!(
        store
            .add_workspace_folder(&parent, None, "/home/inne//projects/")
            .unwrap()
    );
    assert!(
        !store
            .add_workspace_folder(&parent, Some(" ".into()), "/home/inne/projects")
            .unwrap()
    );
    assert!(store.add_workspace_folder(&parent, None, " ").is_err());
    store
        .add_workspace_folder(&repo, None, "/home/inne/projects/inne-cro")
        .unwrap();
    store
        .add_workspace_folder(
            &scoped,
            Some(" VPS ".into()),
            "/home/inne/projects/inne-cro/",
        )
        .unwrap();
    assert_eq!(
        store.match_folder_workspace("other", "/home/inne/projects"),
        Some(parent.clone())
    );
    assert_eq!(
        store.match_folder_workspace("other", "/home/inne/projects/inne-cro"),
        Some(repo.clone())
    );
    assert_eq!(
        store.match_folder_workspace("other", "/home/inne/projects/inne-cro/.worktrees/fix"),
        Some(repo.clone())
    );
    assert_eq!(
        store.match_folder_workspace("VPS", "/home/inne/projects/inne-cro/src"),
        Some(scoped.clone())
    );
    assert_eq!(
        store.match_folder_workspace("other", "/home/inne/projects-extra"),
        None
    );
    store
        .add_workspace_folder(&scoped, None, "/home/inne/projects/inne-cro")
        .unwrap();
    assert_eq!(
        store.match_folder_workspace("other", "/home/inne/projects/inne-cro"),
        Some(repo.clone())
    );
    store
        .workspaces
        .iter_mut()
        .find(|w| w.id == repo)
        .unwrap()
        .archived = true;
    assert_eq!(
        store.match_folder_workspace("other", "/home/inne/projects/inne-cro"),
        Some(scoped)
    );
    store.add_workspace_folder(&parent, None, "/").unwrap();
    assert_eq!(
        store.match_folder_workspace("other", "/unrelated"),
        Some(parent)
    );
}

#[test]
fn folder_routing_reapplies_without_overriding_manual_moves_including_general() {
    let mut store = WorkspaceStore::new();
    let repo = store.create_workspace("Repo", None).unwrap().id;
    let mut session = SessionSummary {
        id: "folder-session".into(),
        cwd: Some("/repo/worktree".into()),
        ..Default::default()
    };
    let key = canonical_session_key("VPS", session.agent, &session.id);
    store.add_workspace_folder(&repo, None, "/repo").unwrap();
    assert_eq!(store.reconcile_live_sessions([("VPS", &session)]), 1);
    assert_eq!(store.effective_workspace_id(&key), repo);
    assert_eq!(
        store.session_meta[&key].workspace_source,
        WorkspaceAssignmentSource::Folder
    );
    assert!(store.remove_workspace_folder(&repo, None, "/repo/"));
    store.reapply_folder_routing([("VPS", &session)]);
    assert_eq!(store.session_meta[&key].workspace_id, None);
    assert_eq!(store.effective_workspace_id(&key), DEFAULT_WORKSPACE_ID);
    session.workspace = Some("Server project".into());
    store.create_workspace("Server project", None).unwrap();
    store.reconcile_session("VPS", &session);
    assert_eq!(
        store.session_meta[&key].workspace_source,
        WorkspaceAssignmentSource::ServerHint
    );
    store.add_workspace_folder(&repo, None, "/repo").unwrap();
    store.reconcile_session("VPS", &session);
    assert_eq!(store.effective_workspace_id(&key), repo);
    store.remove_workspace_folder(&repo, None, "/repo");
    store.reconcile_session("VPS", &session);
    assert_eq!(
        store.session_meta[&key].workspace_source,
        WorkspaceAssignmentSource::ServerHint
    );
    store.assign_session_workspace(&key, &repo);
    store.add_workspace_folder(&repo, None, "/repo").unwrap();
    store.reconcile_live_sessions([("VPS", &session)]);
    assert_eq!(store.effective_workspace_id(&key), repo);
    assert_eq!(
        store.session_meta[&key].workspace_source,
        WorkspaceAssignmentSource::Manual
    );
    store.remove_workspace_folder(&repo, None, "/repo");
    store.reconcile_session("VPS", &session);
    assert_eq!(store.effective_workspace_id(&key), repo);

    // A manual move back to the General bucket also sticks against folder rules.
    let plain = SessionSummary {
        id: "folder-session".into(),
        cwd: Some("/repo/worktree".into()),
        ..Default::default()
    };
    store.assign_session_workspace(&key, DEFAULT_WORKSPACE_ID);
    store.add_workspace_folder(&repo, None, "/repo").unwrap();
    store.reconcile_live_sessions([("VPS", &plain)]);
    assert_eq!(store.effective_workspace_id(&key), DEFAULT_WORKSPACE_ID);
    store.remove_workspace_folder(&repo, None, "/repo");
    store.reconcile_session("VPS", &plain);
    assert_eq!(store.effective_workspace_id(&key), DEFAULT_WORKSPACE_ID);
}

#[test]
fn workspace_folder_serialization_preserves_old_manual_assignments() {
    let mut store = WorkspaceStore::new();
    let repo = store.create_workspace("Repo", None).unwrap().id;
    store
        .add_workspace_folder(&repo, Some("VPS".into()), "/repo")
        .unwrap();
    let json = serde_json::to_value(&store).unwrap();
    assert_eq!(
        serde_json::from_value::<WorkspaceStore>(json.clone()).unwrap(),
        store
    );
    let mut old = json;
    let index = old["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .position(|w| w["id"] == repo.as_str())
        .unwrap();
    old["workspaces"][index]
        .as_object_mut()
        .unwrap()
        .remove("folders");
    let restored: WorkspaceStore = serde_json::from_value(old).unwrap();
    assert!(
        restored
            .workspace_by_id(&repo)
            .is_some_and(|w| w.folders.is_empty())
    );
    let meta: SessionMeta = serde_json::from_str(r#"{"workspace_id":"general"}"#).unwrap();
    assert_eq!(meta.workspace_source, WorkspaceAssignmentSource::Manual);
}

#[test]
fn general_bucket_never_owns_a_favicon_or_folder_rule_and_drops_stray_legacy_icons() {
    let dir = unique_temp_dir("general-catch-all");
    let path = dir.join("workspaces.json");
    let mut store = WorkspaceStore::new();

    // General refuses every mutating workspace action.
    assert!(!store.set_workspace_favicon(DEFAULT_WORKSPACE_ID, Some("general.png".into())));
    assert!(
        store
            .add_workspace_folder(DEFAULT_WORKSPACE_ID, None, "/repo")
            .is_err()
    );
    assert!(
        store
            .rename_workspace(DEFAULT_WORKSPACE_ID, "Renamed")
            .is_err()
    );
    assert!(store.archive_workspace(DEFAULT_WORKSPACE_ID).is_err());
    assert!(store.delete_workspace(DEFAULT_WORKSPACE_ID, None).is_err());
    assert!(!store.is_real_workspace_id(DEFAULT_WORKSPACE_ID));
    assert!(store.real_workspaces().is_empty());

    // A stray favicon already saved on General disappears on load.
    store
        .workspaces
        .iter_mut()
        .find(|w| w.id == DEFAULT_WORKSPACE_ID)
        .unwrap()
        .favicon = Some("legacy.png".into());
    store.save_to(&path).unwrap();
    let mut loaded = WorkspaceStore::load_from(&path).unwrap();
    assert!(
        loaded
            .workspace_by_id(DEFAULT_WORKSPACE_ID)
            .unwrap()
            .favicon
            .is_none()
    );

    // A session left in General inherits nothing from it, but its own icon renders.
    let general_session = canonical_session_key("h", AgentKind::Claude, "unassigned");
    assert_eq!(
        loaded.effective_workspace_id(&general_session),
        DEFAULT_WORKSPACE_ID
    );
    assert_eq!(loaded.resolve_session_favicon(&general_session), None);
    loaded.set_session_favicon(&general_session, Some("session.png".into()));
    assert_eq!(
        loaded.resolve_session_favicon(&general_session),
        Some("session.png")
    );

    // Clearing a legacy General favicon still succeeds.
    let mut cleared = loaded.clone();
    cleared
        .workspaces
        .iter_mut()
        .find(|w| w.id == DEFAULT_WORKSPACE_ID)
        .unwrap()
        .favicon = Some("legacy.png".into());
    assert!(cleared.set_workspace_favicon(DEFAULT_WORKSPACE_ID, None));
    assert!(
        cleared
            .workspace_by_id(DEFAULT_WORKSPACE_ID)
            .unwrap()
            .favicon
            .is_none()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn blocked_session_always_wakes_done_and_stays_in_needs_you_until_resumed() {
    use multibot_proto::{EscalationSignal, TurnOrigin};
    for server_done in [false, true] {
        let mut store = WorkspaceStore::new();
        let mut session =
            make_session("blocked", AgentKind::Claude, "Blocked", 1_000, false, false);
        let key = canonical_session_key("h", session.agent, &session.id);
        if server_done {
            session.archived = true;
        } else {
            store.archive_to_waiting_session(&key, 2_000, &session);
        }
        session.blocked_reason = Some("Paused after 2 auth/quota failures".into());
        session.last_turn_origin = TurnOrigin::Background;
        session.escalation = Some(EscalationSignal::Silent);
        session.needs_attention = false;
        store.mark_session_read(&key, &session);
        assert!(store.is_session_unread(&key, &session));
        assert!(session_needs_you(&session, false));
        assert!(store.auto_unarchive_waiting_if_active(&key, &session));
        assert!(!store.waiting_sessions.contains_key(&key));
        session.blocked_reason = None;
        assert!(!session_needs_you(&session, false));
        assert!(!store.is_session_unread(&key, &session));
    }
}

#[test]
fn pending_permission_keeps_read_sessions_in_attention() {
    let mut store = WorkspaceStore::new();
    let mut session = SessionSummary {
        id: "approval".into(),
        waiting_for_permission: true,
        ..Default::default()
    };
    let key = canonical_session_key("host", session.agent, &session.id);
    store.mark_session_read(&key, &session);
    assert!(store.is_session_unread(&key, &session));
    session.waiting_for_permission = false;
    assert!(!store.is_session_unread(&key, &session));
}

#[test]
fn done_on_unread_chat_still_wakes_when_approval_arrives() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("perm", AgentKind::Claude, "Perm", 1_000, true, false);
    let key = canonical_session_key("h", session.agent, &session.id);
    assert!(store.is_session_unread(&key, &session));

    store.archive_to_waiting_session(&key, 2_000, &session);
    assert!(store.waiting_sessions[&key].was_unread);
    assert!(!store.auto_unarchive_waiting_if_active(&key, &session));
    assert!(store.waiting_sessions.contains_key(&key));

    // Same assistant message, no new text: only an approval prompt appears.
    session.waiting_for_permission = true;
    assert!(store.auto_unarchive_waiting_if_active(&key, &session));
    assert!(!store.waiting_sessions.contains_key(&key));
    assert_eq!(
        store.session_lifecycle(&key, &session, 2_000),
        SessionLifecycle::Active
    );
}

#[test]
fn wake_on_reply_hibernate_wakes_when_approval_arrives() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("hperm", AgentKind::Claude, "Perm", 1_000, true, false);
    let key = canonical_session_key("h", session.agent, &session.id);
    let now = now_unix_ms();
    store.hibernate_session(&key, &session, Some(now + 60_000), None, true);
    assert!(!store.auto_unarchive_waiting_if_active(&key, &session));
    session.waiting_for_permission = true;
    assert!(store.auto_unarchive_waiting_if_active(&key, &session));
    assert_eq!(
        store.session_lifecycle(&key, &session, now),
        SessionLifecycle::Active
    );
}

#[test]
fn done_stamps_read_boundary_at_done_time_and_wake_keeps_it() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("bound", AgentKind::Claude, "Bound", 1_000, true, false);
    let key = canonical_session_key("h", session.agent, &session.id);
    let done_assistant = session.last_assistant_id.clone();
    assert!(!store.unread_boundaries.contains_key(&key));

    store.archive_to_waiting_session(&key, 2_000, &session);
    let boundary = store.unread_boundaries[&key].clone();
    assert_eq!(boundary.last_read_assistant_id, done_assistant);
    assert_eq!(boundary.last_read_ms, 1_000);
    assert_eq!(boundary.manual_unread, Some(false));

    // A new reply wakes it, and the boundary still points at the Done moment.
    session.updated_at_ms = 3_000;
    session.last_assistant_ms = Some(3_000);
    session.last_assistant_id = Some("asst-after-done".into());
    assert!(store.auto_unarchive_waiting_if_active(&key, &session));
    assert_eq!(store.unread_boundaries[&key], boundary);
    assert!(store.is_session_unread(&key, &session));
}

#[test]
fn undo_done_restores_the_previous_unread_state() {
    let mut store = WorkspaceStore::new();
    let session = make_session("undo", AgentKind::Claude, "Undo", 1_000, true, false);
    let key = canonical_session_key("h", session.agent, &session.id);
    assert!(store.is_session_unread(&key, &session));
    store.archive_to_waiting_session(&key, 2_000, &session);
    assert!(!store.is_session_unread(&key, &session));
    assert_eq!(store.undo_last_waiting(), Some(key.clone()));
    assert!(store.is_session_unread(&key, &session));
}

#[test]
fn approval_pending_at_done_always_wakes_even_without_a_new_reply() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("bounce", AgentKind::Claude, "Bounce", 1_000, true, false);
    session.waiting_for_permission = true;
    let key = canonical_session_key("h", session.agent, &session.id);
    store.archive_to_waiting_session(&key, 2_000, &session);
    assert!(store.auto_unarchive_waiting_if_active(&key, &session));
    assert!(!store.waiting_sessions.contains_key(&key));

    // A legacy server-side Done entry cannot hide a pending approval either.
    let mut legacy = make_session(
        "legacy-perm",
        AgentKind::Claude,
        "Legacy",
        1_000,
        true,
        false,
    );
    legacy.archived = true;
    legacy.waiting_for_permission = true;
    let legacy_key = canonical_session_key("h", legacy.agent, &legacy.id);
    assert!(store.auto_unarchive_waiting_if_active(&legacy_key, &legacy));
    assert!(!store.waiting_sessions.contains_key(&legacy_key));
}

#[test]
fn move_workspace_to_reinserts_in_real_order_and_keeps_general_and_archived_slots() {
    let mut store = WorkspaceStore::new();
    let ids: Vec<String> = ["Alpha", "Beta", "Gamma", "Delta"]
        .iter()
        .map(|name| store.create_workspace(name, None).unwrap().id)
        .collect();
    store.archive_workspace(&ids[1]).unwrap();
    let names = |store: &WorkspaceStore| {
        store
            .real_workspaces()
            .iter()
            .map(|w| w.name.clone())
            .collect::<Vec<_>>()
    };
    let slot = |store: &WorkspaceStore, id: &str| store.workspaces.iter().position(|w| w.id == id);
    let general_before = slot(&store, DEFAULT_WORKSPACE_ID);
    let archived_before = slot(&store, &ids[1]);
    assert_eq!(names(&store), vec!["Alpha", "Gamma", "Delta"]);

    // Dropping the first row on the last slot moves it there; it does not swap the two.
    assert_eq!(store.move_workspace_to(&ids[0], 2), Ok(true));
    assert_eq!(names(&store), vec!["Gamma", "Delta", "Alpha"]);
    assert_eq!(store.move_workspace_to(&ids[0], 0), Ok(true));
    assert_eq!(names(&store), vec!["Alpha", "Gamma", "Delta"]);

    // The same slot, or a slot past the end for the last row, changes nothing.
    assert_eq!(store.move_workspace_to(&ids[2], 1), Ok(false));
    assert_eq!(store.move_workspace_to(&ids[3], 9), Ok(false));

    // General, archived workspaces and the smart filters never move.
    assert_eq!(slot(&store, DEFAULT_WORKSPACE_ID), general_before);
    assert_eq!(slot(&store, &ids[1]), archived_before);
    for id in [
        DEFAULT_WORKSPACE_ID,
        ALL_WORKSPACES_ID,
        STARRED_WORKSPACE_ID,
        ids[1].as_str(),
    ] {
        assert!(store.move_workspace_to(id, 0).is_err(), "{id} moved");
    }
    let positions: Vec<usize> = store.workspaces.iter().map(|w| w.position).collect();
    assert_eq!(positions, (0..store.workspaces.len()).collect::<Vec<_>>());
}

#[test]
fn section_collapse_flags_default_open_and_round_trip() {
    let mut store: WorkspaceStore = serde_json::from_str("{}").unwrap();
    assert!(!store.pinned_section_collapsed);
    assert!(!store.recents_section_collapsed);
    assert!(!store.rooms_section_collapsed);
    store.pinned_section_collapsed = true;
    store.recents_section_collapsed = true;
    store.rooms_section_collapsed = true;
    let saved = serde_json::to_string(&store).unwrap();
    assert_eq!(serde_json::from_str::<WorkspaceStore>(&saved).unwrap(), store);
}

// =============================================================================
// MBRU-348: one order and on/off switches for every workspace and system view
// =============================================================================

fn order_ids(store: &WorkspaceStore, now: i64, include_disabled: bool) -> Vec<String> {
    store
        .ordered_workspace_entries(now, include_disabled)
        .into_iter()
        .map(|entry| entry.id)
        .collect()
}

fn switcher_ids(store: &WorkspaceStore, now: i64) -> Vec<String> {
    rank_palette(
        store,
        &PaletteStats::default(),
        &[],
        &[],
        "",
        &PaletteMode::Workspaces,
        None,
        None,
        now,
    )
    .into_iter()
    .map(|row| match row {
        PaletteRow::Workspace {
            workspace_id, view, ..
        } => match (workspace_id.as_str(), view) {
            (ALL_WORKSPACES_ID, WorkspaceView::Frequent) => FREQUENT_SPLIT_ID.to_string(),
            (ALL_WORKSPACES_ID, WorkspaceView::Favorites) => STARRED_WORKSPACE_ID.to_string(),
            (ALL_WORKSPACES_ID, WorkspaceView::Proactive) => PROACTIVE_WORKSPACE_ID.to_string(),
            _ => workspace_id.clone(),
        },
        other => panic!("unexpected switcher row {other:?}"),
    })
    .collect()
}

fn split_ids(store: &WorkspaceStore, now: i64) -> Vec<String> {
    store
        .visible_inbox_splits(now)
        .into_iter()
        .map(|split| match split {
            InboxSplit::Frequent => FREQUENT_SPLIT_ID.to_string(),
            InboxSplit::All => ALL_WORKSPACES_ID.to_string(),
            InboxSplit::Favorites => STARRED_WORKSPACE_ID.to_string(),
            InboxSplit::Proactive => PROACTIVE_WORKSPACE_ID.to_string(),
            InboxSplit::Workspace(id) => id,
        })
        .collect()
}

#[test]
fn unified_order_defaults_to_system_views_then_workspaces_then_general() {
    let now = 1_000;
    let mut store = WorkspaceStore::new();
    let alpha = store.create_workspace("Alpha", None).unwrap();
    let beta = store.create_workspace("Beta", None).unwrap();
    let expected = vec![
        FREQUENT_SPLIT_ID.to_string(),
        ALL_WORKSPACES_ID.to_string(),
        STARRED_WORKSPACE_ID.to_string(),
        PROACTIVE_WORKSPACE_ID.to_string(),
        alpha.id.clone(),
        beta.id.clone(),
        DEFAULT_WORKSPACE_ID.to_string(),
    ];
    assert_eq!(order_ids(&store, now, true), expected);
    assert_eq!(split_ids(&store, now), expected);
    assert_eq!(switcher_ids(&store, now), expected);
    let entries = store.ordered_workspace_entries(now, true);
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["Frequent", "All", "Favorites", "Proactive", "Alpha", "Beta", "General"]
    );
    let system: Vec<_> = entries.iter().map(|e| e.system).collect();
    assert_eq!(system, vec![true, true, true, true, false, false, true]);
    assert!(entries.iter().all(|e| e.enabled));

    store.inbox_settings.frequent_first = false;
    assert_eq!(
        order_ids(&store, now, true)[..4],
        [
            ALL_WORKSPACES_ID,
            FREQUENT_SPLIT_ID,
            STARRED_WORKSPACE_ID,
            PROACTIVE_WORKSPACE_ID
        ]
    );
}

#[test]
fn reordering_any_entry_drives_inbox_splits_switcher_and_alt_digits_alike() {
    let now = 1_000;
    let mut store = WorkspaceStore::new();
    let alpha = store.create_workspace("Alpha", None).unwrap();
    let beta = store.create_workspace("Beta", None).unwrap();

    // All first, General up between the workspaces, Favorites in the middle.
    assert!(store.move_ordered_workspace_to(ALL_WORKSPACES_ID, 0, now));
    assert!(store.move_ordered_workspace_to(DEFAULT_WORKSPACE_ID, 4, now));
    assert!(store.move_ordered_workspace_to(STARRED_WORKSPACE_ID, 5, now));
    let expected = vec![
        ALL_WORKSPACES_ID.to_string(),
        FREQUENT_SPLIT_ID.to_string(),
        PROACTIVE_WORKSPACE_ID.to_string(),
        DEFAULT_WORKSPACE_ID.to_string(),
        alpha.id.clone(),
        STARRED_WORKSPACE_ID.to_string(),
        beta.id.clone(),
    ];
    assert_eq!(order_ids(&store, now, true), expected);
    assert_eq!(split_ids(&store, now), expected);
    assert_eq!(switcher_ids(&store, now), expected);
    assert_eq!(store.inbox_settings.split_order, expected);
    assert!(!store.inbox_settings.frequent_first);

    // Workspace positions follow, so Alt+2.. walk the same order.
    assert_eq!(store.resolve_alt_digit(2, now).as_deref(), Some(DEFAULT_WORKSPACE_ID));
    assert_eq!(store.resolve_alt_digit(3, now).as_deref(), Some(alpha.id.as_str()));
    assert_eq!(store.resolve_alt_digit(4, now).as_deref(), Some(beta.id.as_str()));

    // Alt+Up / Alt+Down move one slot and stop at the edges.
    assert!(!store.move_ordered_workspace(ALL_WORKSPACES_ID, -1, now));
    assert!(!store.move_ordered_workspace(&beta.id, 1, now));
    assert!(store.move_ordered_workspace(&beta.id, -1, now));
    assert!(store.move_ordered_workspace(FREQUENT_SPLIT_ID, -1, now));
    assert_eq!(
        order_ids(&store, now, true),
        vec![
            FREQUENT_SPLIT_ID.to_string(),
            ALL_WORKSPACES_ID.to_string(),
            PROACTIVE_WORKSPACE_ID.to_string(),
            DEFAULT_WORKSPACE_ID.to_string(),
            alpha.id.clone(),
            beta.id.clone(),
            STARRED_WORKSPACE_ID.to_string(),
        ]
    );
    assert!(store.inbox_settings.frequent_first);
    assert!(!store.move_ordered_workspace_to("missing", 0, now));

    // A new workspace joins after the last workspace, a missing one drops out.
    let gamma = store.create_workspace("Gamma", None).unwrap();
    store.archive_workspace(&alpha.id).unwrap();
    assert_eq!(
        order_ids(&store, now, true),
        vec![
            FREQUENT_SPLIT_ID.to_string(),
            ALL_WORKSPACES_ID.to_string(),
            PROACTIVE_WORKSPACE_ID.to_string(),
            DEFAULT_WORKSPACE_ID.to_string(),
            beta.id.clone(),
            gamma.id.clone(),
            STARRED_WORKSPACE_ID.to_string(),
        ]
    );

    // The older real-workspace-only moves keep the saved order in step.
    assert_eq!(store.move_workspace(&gamma.id, -1), Ok(true));
    assert_eq!(
        order_ids(&store, now, true)[4..6],
        [gamma.id.clone(), beta.id.clone()]
    );
}

#[test]
fn new_workspace_lands_before_a_trailing_general() {
    let now = 1_000;
    let mut store = WorkspaceStore::new();
    let alpha = store.create_workspace("Alpha", None).unwrap();
    let beta = store.create_workspace("Beta", None).unwrap();
    assert!(store.move_ordered_workspace(&beta.id, -1, now));
    let gamma = store.create_workspace("Gamma", None).unwrap();
    assert_eq!(
        order_ids(&store, now, true)[4..],
        [
            beta.id.clone(),
            alpha.id.clone(),
            gamma.id.clone(),
            DEFAULT_WORKSPACE_ID.to_string()
        ]
    );
}

#[test]
fn unified_reorder_keeps_snoozed_and_archived_workspaces_in_their_slots() {
    let now = 1_000;
    let mut store = WorkspaceStore::new();
    let alpha = store.create_workspace("Alpha", None).unwrap();
    let snoozed = store.create_workspace("Snoozed", None).unwrap();
    let beta = store.create_workspace("Beta", None).unwrap();
    let archived = store.create_workspace("Archived", None).unwrap();
    let gamma = store.create_workspace("Gamma", None).unwrap();
    store.snooze_workspace(&snoozed.id, now + 60_000, now).unwrap();
    store.archive_workspace(&archived.id).unwrap();

    assert!(store.move_ordered_workspace_to(&gamma.id, 0, now));
    let stored: Vec<_> = store.workspaces.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(
        stored,
        vec![
            gamma.id.as_str(),
            alpha.id.as_str(),
            snoozed.id.as_str(),
            beta.id.as_str(),
            archived.id.as_str(),
            DEFAULT_WORKSPACE_ID,
        ],
        "every workspace survives exactly once and the hidden ones keep their slots"
    );
    let unique: std::collections::HashSet<_> = stored.iter().collect();
    assert_eq!(unique.len(), stored.len());
}

#[test]
fn turning_off_a_system_view_hides_it_from_splits_and_the_switcher() {
    let now = 10_000_000_i64;
    let mut store = WorkspaceStore::new();
    let back = store.create_workspace("Backend", None).unwrap();
    let s1 = make_session("s1", AgentKind::Claude, "Visited", now - 10, false, false);
    let s2 = make_session("s2", AgentKind::Codex, "Backend", now - 20, false, false);
    let all = [s1, s2];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    store.record_session_input(&inputs[0].key, now);
    store.assign_session_workspace(&inputs[1].key, &back.id);
    assert!(
        store
            .inbox_splits_with_sessions(&inputs, false, "", now)
            .contains(&InboxSplit::Frequent)
    );

    assert!(store.set_system_workspace_enabled(FREQUENT_SPLIT_ID, false, now));
    assert!(!store.set_system_workspace_enabled(FREQUENT_SPLIT_ID, false, now));
    assert!(!store.inbox_settings.frequent);
    assert!(!split_ids(&store, now).contains(&FREQUENT_SPLIT_ID.to_string()));
    assert!(!switcher_ids(&store, now).contains(&FREQUENT_SPLIT_ID.to_string()));
    assert!(
        !store
            .inbox_splits_with_sessions(&inputs, false, "", now)
            .contains(&InboxSplit::Frequent)
    );
    // Settings still lists it, marked off, in its slot.
    let entries = store.ordered_workspace_entries(now, true);
    assert_eq!(entries[0].id, FREQUENT_SPLIT_ID);
    assert!(!entries[0].enabled);

    // General turns off the same way.
    assert!(store.set_system_workspace_enabled(DEFAULT_WORKSPACE_ID, false, now));
    assert!(!split_ids(&store, now).contains(&DEFAULT_WORKSPACE_ID.to_string()));
    assert!(!switcher_ids(&store, now).contains(&DEFAULT_WORKSPACE_ID.to_string()));

    // With All off, an empty Inbox keeps the first split that is on.
    assert!(store.set_system_workspace_enabled(ALL_WORKSPACES_ID, false, now));
    assert_eq!(
        store.inbox_splits_with_sessions(&inputs, false, "no-such-title", now),
        vec![InboxSplit::Favorites]
    );

    // Back on, it returns to its old slot.
    assert!(store.set_system_workspace_enabled(FREQUENT_SPLIT_ID, true, now));
    assert_eq!(split_ids(&store, now)[0], FREQUENT_SPLIT_ID);
    assert!(!store.set_system_workspace_enabled(&back.id, false, now));
}

#[test]
fn proactive_view_lists_only_chats_with_proactive_mode_on() {
    let now = 10_000_000_i64;
    let mut store = WorkspaceStore::new();
    let work = store.create_workspace("Work", None).unwrap();
    let config = |enabled| ProactiveConfig {
        enabled,
        interval_mins: 60,
        goal: "Watch CI".into(),
        last_run_ms: None,
        next_run_ms: None,
    };
    let mut on = make_session("on", AgentKind::Claude, "On", now - 10, false, false);
    on.proactive = Some(config(true));
    let mut off = make_session("off", AgentKind::Claude, "Off", now - 20, false, false);
    off.proactive = Some(config(false));
    let never = make_session("never", AgentKind::Claude, "Never", now - 30, false, false);
    let all = [on, off, never];
    let inputs: Vec<_> = all.iter().map(|s| make_input("h", s)).collect();
    store.assign_session_workspace(&inputs[0].key, &work.id);

    let sidebar_ids = |scope: &str| -> Vec<String> {
        store
            .compute_sidebar_layout_with_options(
                scope,
                WorkspaceView::Proactive,
                &inputs,
                false,
                None,
                now,
            )
            .flat_display_order
    };
    assert_eq!(sidebar_ids(ALL_WORKSPACES_ID), vec![inputs[0].key.clone()]);
    assert_eq!(sidebar_ids(&work.id), vec![inputs[0].key.clone()]);
    assert!(sidebar_ids(DEFAULT_WORKSPACE_ID).is_empty());

    let rows = store.query_inbox(&InboxSplit::Proactive, &inputs, false, "", now);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session_id, "on");
    assert_eq!(rows[0].proactive, Some(config(true)));
    assert!(
        store
            .query_inbox(&InboxSplit::All, &inputs, false, "", now)
            .iter()
            .all(|row| row.proactive.is_some() == (row.session_id == "on"))
    );
    assert!(
        store
            .inbox_splits_with_sessions(&inputs, false, "", now)
            .contains(&InboxSplit::Proactive)
    );
    assert!(
        !store
            .inbox_splits_with_sessions(&inputs[1..], false, "", now)
            .contains(&InboxSplit::Proactive),
        "an empty Proactive split stays out of the Inbox bar, like Favorites"
    );

    // The view never takes an Alt+digit, on or off.
    let digits = |store: &WorkspaceStore| -> Vec<_> {
        (1..=9).map(|digit| store.resolve_alt_digit(digit, now)).collect()
    };
    let before = digits(&store);
    assert_eq!(before[0].as_deref(), Some(ALL_WORKSPACES_ID));
    assert!(!before.contains(&Some(PROACTIVE_WORKSPACE_ID.to_string())));
    assert!(store.set_system_workspace_enabled(PROACTIVE_WORKSPACE_ID, false, now));
    assert!(!store.inbox_settings.proactive);
    assert!(!split_ids(&store, now).contains(&PROACTIVE_WORKSPACE_ID.to_string()));
    assert!(!switcher_ids(&store, now).contains(&PROACTIVE_WORKSPACE_ID.to_string()));
    assert!(order_ids(&store, now, true).contains(&PROACTIVE_WORKSPACE_ID.to_string()));
    assert_eq!(digits(&store), before);
}

#[test]
fn the_last_view_that_is_on_cannot_be_turned_off() {
    let now = 1_000;
    let mut store = WorkspaceStore::new();
    for id in [
        FREQUENT_SPLIT_ID,
        STARRED_WORKSPACE_ID,
        PROACTIVE_WORKSPACE_ID,
        DEFAULT_WORKSPACE_ID,
    ] {
        assert!(store.set_system_workspace_enabled(id, false, now));
    }
    assert!(store.is_last_enabled_workspace_entry(ALL_WORKSPACES_ID, now));
    assert!(!store.set_system_workspace_enabled(ALL_WORKSPACES_ID, false, now));
    assert!(store.inbox_settings.all);
    assert_eq!(split_ids(&store, now), vec![ALL_WORKSPACES_ID.to_string()]);

    // A real workspace counts as an open view, so All may then go.
    store.create_workspace("Alpha", None).unwrap();
    assert!(!store.is_last_enabled_workspace_entry(ALL_WORKSPACES_ID, now));
    assert!(store.set_system_workspace_enabled(ALL_WORKSPACES_ID, false, now));
}

#[test]
fn system_views_stay_protected_from_rename_archive_and_delete() {
    let mut store = WorkspaceStore::new();
    for id in [
        FREQUENT_SPLIT_ID,
        ALL_WORKSPACES_ID,
        STARRED_WORKSPACE_ID,
        PROACTIVE_WORKSPACE_ID,
        DEFAULT_WORKSPACE_ID,
    ] {
        assert!(is_system_workspace_id(id));
        assert!(store.rename_workspace(id, "Renamed").is_err());
        assert!(store.archive_workspace(id).is_err());
    }
    assert!(!is_system_workspace_id("alpha"));
    assert_eq!(
        store.delete_workspace(DEFAULT_WORKSPACE_ID, None).map(|_| ()),
        Err(WorkspaceError::CannotDeleteStarred)
    );
}

#[test]
fn inbox_split_settings_round_trip_and_read_older_json() {
    let older: InboxSplitSettings = serde_json::from_str(
        r#"{"frequent":false,"favorites":true,"all":true,"frequent_first":false}"#,
    )
    .unwrap();
    assert!(!older.frequent);
    assert!(!older.frequent_first);
    assert!(older.general);
    assert!(older.proactive);
    assert!(older.split_order.is_empty());

    // Defaults stay off the wire so an older sync server still accepts the payload.
    let json = serde_json::to_value(InboxSplitSettings::default()).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"frequent":true,"favorites":true,"all":true,"frequent_first":true})
    );

    let custom = InboxSplitSettings {
        general: false,
        proactive: false,
        split_order: vec![ALL_WORKSPACES_ID.into(), DEFAULT_WORKSPACE_ID.into()],
        ..InboxSplitSettings::default()
    };
    let text = serde_json::to_string(&custom).unwrap();
    assert_eq!(
        serde_json::from_str::<InboxSplitSettings>(&text).unwrap(),
        custom
    );
}

/// MBRU-349: a whole workspace hibernates until woken; replies stay hidden by default.
#[test]
fn hibernate_workspace_until_woken_hides_its_chats_and_wake_returns_them() {
    for wake_on_reply in [false, true] {
        let mut store = WorkspaceStore::new();
        let workspace = store.create_workspace("Sleepy", None).unwrap().id;
        let other = store.create_workspace("Awake", None).unwrap().id;
        let mut sessions: Vec<_> = (0..4)
            .map(|i| make_session(&format!("ws-hib-{i}"), AgentKind::Claude, "Chat", 100, false, false))
            .collect();
        for session in &mut sessions {
            session.last_assistant_id = Some("a1".into());
        }
        let keys: Vec<_> = sessions
            .iter()
            .map(|s| canonical_session_key("h", s.agent, &s.id))
            .collect();
        let now = now_unix_ms();
        for key in &keys[..3] {
            store.assign_session_workspace(key, &workspace);
        }
        store.assign_session_workspace(&keys[3], &other);
        store.archive_to_waiting_session(&keys[1], now, &sessions[1]);
        store.dissolve_session(&keys[2], now);
        sessions[2].archived = true;
        sessions[2].archive_kill_process = true;
        let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();

        for system in [DEFAULT_WORKSPACE_ID, ALL_WORKSPACES_ID, STARRED_WORKSPACE_ID] {
            assert!(store.hibernate_workspace(system, &inputs, None, false, now).is_err());
        }
        let next = store
            .hibernate_workspace(&workspace, &inputs, None, wake_on_reply, now)
            .unwrap();
        let next = next.unwrap();
        assert_ne!(next, workspace);
        assert!(store.visible_workspaces(now).iter().any(|w| w.id == next));
        assert!(store.visible_workspaces(now).iter().any(|w| w.id == other));
        assert!(store.is_workspace_hibernated_indefinitely(&workspace));
        assert!(store.workspace_by_id(&workspace).unwrap().is_snoozed_at(now + 365 * 86_400_000));
        let lifecycle = |store: &WorkspaceStore, i: usize, at: i64| {
            store.session_lifecycle(&keys[i], &sessions[i], at)
        };
        let far = now + 365 * 86_400_000;
        assert_eq!(lifecycle(&store, 0, far), SessionLifecycle::Hibernated);
        assert_eq!(lifecycle(&store, 1, far), SessionLifecycle::Hibernated);
        assert_eq!(lifecycle(&store, 2, far), SessionLifecycle::Dissolved);
        assert_eq!(lifecycle(&store, 3, far), SessionLifecycle::Active);
        assert!(!store.wake_due_sessions(far));
        // View: Hibernated lists them although their workspace is hidden.
        let hibernated: Vec<_> = store
            .query_lifecycle(SessionLifecycle::Hibernated, &InboxSplit::All, &inputs, false, "", now)
            .into_iter()
            .map(|r| r.session_key)
            .collect();
        assert_eq!(hibernated.len(), 2);
        assert!(hibernated.contains(&keys[0]) && hibernated.contains(&keys[1]));

        // Survives a save and reload.
        let saved = serde_json::to_string(&store).unwrap();
        store = serde_json::from_str(&saved).unwrap();
        assert!(store.session_meta[&keys[0]].hibernated_indefinitely);

        let mut reply = sessions[0].clone();
        reply.last_assistant_id = Some("a2".into());
        reply.last_assistant_ms = Some(200);
        assert_eq!(store.auto_unarchive_waiting_if_active(&keys[0], &reply), wake_on_reply);
        assert_eq!(
            lifecycle(&store, 0, far),
            if wake_on_reply { SessionLifecycle::Active } else { SessionLifecycle::Hibernated }
        );
        // A reply that wakes a chat brings its workspace back so the chat is visible.
        assert_eq!(
            store.workspace_by_id(&workspace).unwrap().is_snoozed_at(now),
            !wake_on_reply
        );

        let woken = store.wake_hibernated_workspace(&workspace).unwrap();
        assert_eq!(woken, if wake_on_reply { 1 } else { 2 });
        assert!(!store.workspace_by_id(&workspace).unwrap().is_snoozed_at(now));
        assert_eq!(lifecycle(&store, 0, now), SessionLifecycle::Active);
        assert_eq!(lifecycle(&store, 1, now), SessionLifecycle::Active);
        assert_eq!(lifecycle(&store, 2, now), SessionLifecycle::Dissolved);
        assert!(!store.session_meta[&keys[1]].hibernated_indefinitely);
        assert!(!store.session_meta[&keys[1]].hibernate_wake_on_reply);
    }
}

#[test]
fn timed_workspace_hibernation_wakes_chats_with_the_workspace() {
    let mut store = WorkspaceStore::new();
    let workspace = store.create_workspace("Later", None).unwrap().id;
    store.create_workspace("Now", None).unwrap();
    let session = make_session("ws-timed", AgentKind::Claude, "Chat", 100, false, false);
    let key = canonical_session_key("h", session.agent, &session.id);
    store.assign_session_workspace(&key, &workspace);
    let now = 1_000;
    let inputs = [make_input("h", &session)];
    store
        .hibernate_workspace(&workspace, &inputs, Some(5_000), false, now)
        .unwrap();
    assert!(!store.is_workspace_hibernated_indefinitely(&workspace));
    assert_eq!(store.session_lifecycle(&key, &session, now), SessionLifecycle::Hibernated);
    assert_eq!(store.next_deadline_ms(now), Some(5_000));
    assert_eq!(store.wake_due_workspaces(5_000), vec![workspace.clone()]);
    assert!(!store.reminder_due(&key, 5_000));
    assert!(!store.wake_due_sessions(5_000));
    assert_eq!(store.session_lifecycle(&key, &session, 5_000), SessionLifecycle::Active);
}

#[test]
fn timed_workspace_wake_stamps_wake_time_and_keeps_future_reminders() {
    let mut store = WorkspaceStore::new();
    let workspace = store.create_workspace("Later", None).unwrap().id;
    store.create_workspace("Now", None).unwrap();
    let sessions: Vec<_> = (0..3)
        .map(|i| make_session(&format!("ws-{i}"), AgentKind::Claude, "Chat", 100, false, false))
        .collect();
    let other = make_session("elsewhere", AgentKind::Claude, "Other", 100, false, false);
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    for input in &inputs {
        store.assign_session_workspace(&input.key, &workspace);
    }
    let until = 5_000;
    store
        .hibernate_workspace(&workspace, &inputs, Some(until), false, 1_000)
        .unwrap();
    // A chat reminder set after the workspace hibernated, due after the wake, stays.
    store.set_reminder(&inputs[2].key, Some(until + 10_000), None);
    // A due reminder outside the woken workspace is not touched.
    let other_key = make_input("h", &other).key;
    store.set_reminder(&other_key, Some(until - 1), None);

    assert_eq!(store.wake_due_workspaces(until), vec![workspace.clone()]);
    for input in &inputs[..2] {
        assert!(!store.reminder_due(&input.key, until));
        assert_eq!(store.session_meta[&input.key].remind_at_ms, None);
    }
    assert_eq!(
        store.session_meta[&inputs[2].key].remind_at_ms,
        Some(until + 10_000)
    );
    assert!(store.reminder_due(&other_key, until));
    for input in &inputs[..2] {
        assert_eq!(store.session_meta[&input.key].woke_at_ms, Some(until));
    }
    let rows = store.query_inbox(&InboxSplit::All, &inputs, false, "", until + 1_000);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.sort_ms == until));
    for split in [InboxSplit::Frequent, InboxSplit::Favorites] {
        assert!(
            store.query_inbox(&split, &inputs, false, "", until).is_empty(),
            "{split:?} lists a chat only because it woke"
        );
    }
}

#[test]
fn due_reminders_never_enter_or_outrank_frequent_and_sort_by_wake_time_in_all() {
    let mut store = WorkspaceStore::new();
    let now = 100_000_000_i64;
    let minute = 60_000;
    let sessions = [
        make_session("stale", AgentKind::Claude, "Stale", now - 20 * 60 * minute, false, false),
        make_session("recent", AgentKind::Claude, "Recent", now - 40 * minute, false, false),
        make_session("typed", AgentKind::Claude, "Typed", now - 30 * minute, false, false),
    ];
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let k = |i: usize| inputs[i].key.clone();
    store.record_session_view(&k(1), now - minute);
    store.record_session_input(&k(2), now - 30 * minute);
    store.set_reminder(&k(0), Some(now - 2 * minute), None);
    store.set_reminder(&k(2), Some(now - 2 * minute), None);

    let frequent = store.query_inbox(&InboxSplit::Frequent, &inputs, false, "", now);
    let ids: Vec<_> = frequent.iter().map(|r| r.session_id.as_str()).collect();
    // One real message beats a single passive open, however recent the open was.
    assert_eq!(ids, ["typed", "recent"]);

    // Both reminders woke 2 minutes ago; the chat opened 1 minute ago stays above them.
    let all = store.query_inbox(&InboxSplit::All, &inputs, false, "", now);
    let ids: Vec<_> = all.iter().map(|r| r.session_id.as_str()).collect();
    assert_eq!(ids, ["recent", "typed", "stale"]);
}

#[test]
fn stale_workspace_wake_batches_clear_and_explicit_reminders_stay() {
    let mut store = WorkspaceStore::new();
    let inne = store.create_workspace("inne", None).unwrap().id;
    let asleep = store.create_workspace("Asleep", None).unwrap().id;
    let now = LEGACY_WORKSPACE_WAKE_CUTOFF_MS + 60_000;
    let legacy_wake = 5_000;
    let post_cutoff = LEGACY_WORKSPACE_WAKE_CUTOFF_MS + 1_000;
    let remind = |store: &mut WorkspaceStore, key: &str, ws: Option<&str>, at, note| {
        if let Some(ws) = ws {
            store.assign_session_workspace(key, ws);
        }
        store.set_reminder(key, Some(at), note);
    };
    // The legacy batch: two note-less chats in an awake workspace sharing one past wake.
    remind(&mut store, "batch-a", Some(inne.as_str()), legacy_wake, None);
    remind(&mut store, "batch-b", Some(inne.as_str()), legacy_wake, None);
    store.session_meta.get_mut("batch-a").unwrap().hibernate_wake_on_reply = true;
    // Kept: a lone chat reminder, a reminder with a note, future reminders, reminders
    // in a still-snoozed workspace or General, and batches due after the cutoff.
    remind(&mut store, "lone", Some(inne.as_str()), 4_000, None);
    remind(&mut store, "noted", Some(inne.as_str()), legacy_wake, Some("Ask again"));
    remind(&mut store, "future-a", Some(inne.as_str()), now + 60_000, None);
    remind(&mut store, "future-b", Some(inne.as_str()), now + 60_000, None);
    remind(&mut store, "general-a", None, legacy_wake, None);
    remind(&mut store, "general-b", None, legacy_wake, None);
    remind(&mut store, "preset-a", Some(inne.as_str()), post_cutoff, None);
    remind(&mut store, "preset-b", Some(inne.as_str()), post_cutoff, None);
    remind(&mut store, "asleep-a", Some(asleep.as_str()), legacy_wake, None);
    remind(&mut store, "asleep-b", Some(asleep.as_str()), legacy_wake, None);
    store.snooze_workspace(&asleep, now + 3_600_000, now).unwrap();

    assert_eq!(store.clear_stale_workspace_wake_reminders(now), 2);
    for key in ["batch-a", "batch-b"] {
        let meta = &store.session_meta[key];
        assert_eq!(meta.remind_at_ms, None);
        assert!(!meta.hibernated_indefinitely && !meta.hibernate_wake_on_reply);
    }
    for key in [
        "lone", "noted", "future-a", "future-b", "general-a", "general-b", "preset-a",
        "preset-b", "asleep-a", "asleep-b",
    ] {
        assert!(store.session_meta[key].remind_at_ms.is_some(), "{key} lost its reminder");
    }
    assert_eq!(store.clear_stale_workspace_wake_reminders(now), 0);
}

#[test]
fn indefinite_session_hibernation_stays_hidden_until_moved_back() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("solo-hib", AgentKind::Claude, "Chat", 100, false, false);
    session.last_assistant_id = Some("a1".into());
    let key = canonical_session_key("h", session.agent, &session.id);
    store.hibernate_session_indefinite(&key, &session, false);
    assert_eq!(store.session_lifecycle(&key, &session, i64::MAX), SessionLifecycle::Hibernated);
    let mut reply = session.clone();
    reply.last_assistant_id = Some("a2".into());
    reply.last_assistant_ms = Some(200);
    assert!(!store.auto_unarchive_waiting_if_active(&key, &reply));
    // Switching to a timed hibernation replaces the indefinite one.
    store.hibernate_session(&key, &session, Some(5_000), None, false);
    assert!(!store.session_meta[&key].hibernated_indefinitely);
    assert_eq!(store.session_lifecycle(&key, &session, 5_000), SessionLifecycle::Active);
    store.hibernate_session_indefinite(&key, &session, true);
    store.move_to_inbox(&key);
    assert_eq!(store.session_lifecycle(&key, &session, 0), SessionLifecycle::Active);
}

#[test]
fn move_session_group_to_reorders_sections_and_ctrl_digits_within_one_workspace() {
    let mut store = WorkspaceStore::new();
    let sessions: Vec<_> = (0..3)
        .map(|i| {
            make_session(
                &format!("sec-{i}"),
                AgentKind::Claude,
                "Chat",
                100,
                false,
                false,
            )
        })
        .collect();
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let keys: Vec<_> = inputs.iter().map(|i| i.key.clone()).collect();
    let ids: Vec<String> = ["Innovation", "Design", "Advisor"]
        .iter()
        .zip(&keys)
        .map(|(name, key)| {
            let id = store.create_group(DEFAULT_WORKSPACE_ID, name, None).id;
            store.toggle_group_for_session(key, DEFAULT_WORKSPACE_ID, Some(&id), "");
            id
        })
        .collect();
    let other = store.create_workspace("Research", None).unwrap();
    let other_group = store.create_group(&other.id, "Elsewhere", None);

    let order = |store: &WorkspaceStore| {
        let layout = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &inputs, false, 10_000);
        let names: Vec<String> = layout.groups.iter().map(|g| g.group.name.clone()).collect();
        (names, layout.ctrl_digit_order)
    };
    assert_eq!(
        order(&store),
        (
            vec!["Innovation".into(), "Design".into(), "Advisor".into()],
            keys.clone()
        )
    );

    // Last -> first (up): lands before the target.
    assert!(store.move_session_group_to(&ids[2], &ids[0]));
    assert_eq!(
        order(&store),
        (
            vec!["Advisor".into(), "Innovation".into(), "Design".into()],
            vec![keys[2].clone(), keys[0].clone(), keys[1].clone()]
        )
    );

    // First -> last (down): lands after the target.
    assert!(store.move_session_group_to(&ids[2], &ids[1]));
    assert_eq!(
        order(&store),
        (
            vec!["Innovation".into(), "Design".into(), "Advisor".into()],
            keys.clone()
        )
    );
    assert!(store.move_session_group_to(&ids[0], &ids[2]));
    let expected: (Vec<String>, Vec<String>) = (
        vec!["Design".into(), "Advisor".into(), "Innovation".into()],
        vec![keys[1].clone(), keys[2].clone(), keys[0].clone()],
    );
    assert_eq!(order(&store), expected);
    let mut positions: Vec<usize> = store
        .groups
        .iter()
        .filter(|g| g.workspace_id == DEFAULT_WORKSPACE_ID)
        .map(|g| g.position)
        .collect();
    positions.sort_unstable();
    assert_eq!(positions, [0, 1, 2]);

    // Other workspaces, self-drops, unknown ids and cross-workspace drops stay untouched.
    let before = store.clone();
    assert!(!store.move_session_group_to(&ids[0], &ids[0]));
    assert!(!store.move_session_group_to(&ids[0], "missing"));
    assert!(!store.move_session_group_to("missing", &ids[0]));
    assert!(!store.move_session_group_to(&ids[0], &other_group.id));
    assert_eq!(store, before);
    let elsewhere = store.groups.iter().find(|g| g.id == other_group.id).unwrap();
    assert_eq!(elsewhere.position, other_group.position);

    let dir = unique_temp_dir("move-session-group");
    let path = dir.join("workspaces.json");
    store.save_to(&path).unwrap();
    let loaded = WorkspaceStore::load_from(&path).unwrap();
    assert_eq!(order(&loaded), expected);
}

#[test]
fn room_session_keys_round_trip_and_never_match_bot_keys() {
    let key = room_session_key("Hypertask-VPS", "room-42");
    assert_eq!(key, "hypertask-vps:room:room-42");
    assert_eq!(
        parse_room_session_key(&key),
        Some(("hypertask-vps", "room-42"))
    );
    assert!(is_room_session_key(&key));
    assert_eq!(room_session_key("", "r1"), "local:room:r1");

    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
        AgentKind::Shell,
    ] {
        let bot = canonical_session_key("vps", agent, "room-42");
        assert!(!is_room_session_key(&bot), "{bot} is a bot key");
        assert_ne!(bot, room_session_key("vps", "room-42"));
    }
    // A session id that happens to contain `:room:` is still a bot key.
    assert!(!is_room_session_key("vps:claude:abc:room:def"));
    for bad in ["", "room", "vps:room", "vps:room:", ":room:r1"] {
        assert_eq!(parse_room_session_key(bad), None, "{bad:?}");
    }
}

#[test]
fn rooms_follow_their_members_workspace_until_moved_by_hand() {
    let mut store = WorkspaceStore::new();
    let hypertask = store.create_workspace("Hypertask", None).unwrap().id;
    let multibot = store.create_workspace("Multi Bot", None).unwrap().id;
    let bot = |id: &str| canonical_session_key("vps", AgentKind::Claude, id);
    let (a, b, c) = (bot("bot-a"), bot("bot-b"), bot("bot-c"));
    let room = room_session_key("vps", "ht-bugs");

    // Members not placed yet: the room stays unassigned and nothing is written.
    assert!(!store.reconcile_room_workspace(&room, &[a.clone(), b.clone()]));
    assert!(!store.session_meta.contains_key(&room));
    assert_eq!(store.effective_workspace_id(&room), DEFAULT_WORKSPACE_ID);

    // Members land in Hypertask later: the room follows them.
    store.assign_session_workspace(&a, &hypertask);
    store.assign_session_workspace(&b, &hypertask);
    assert!(store.reconcile_room_workspace(&room, &[a.clone(), b.clone()]));
    assert_eq!(store.effective_workspace_id(&room), hypertask);
    assert!(!store.reconcile_room_workspace(&room, &[a.clone(), b.clone()]));

    // Majority wins; a tie goes to the earlier member.
    store.assign_session_workspace(&c, &multibot);
    let members = [c.clone(), a.clone(), b.clone()];
    store.reconcile_room_workspace(&room, &members);
    assert_eq!(store.effective_workspace_id(&room), hypertask);
    store.assign_session_workspace(&b, &multibot);
    store.reconcile_room_workspace(&room, &members);
    assert_eq!(store.effective_workspace_id(&room), multibot);
    store.assign_session_workspace(&b, DEFAULT_WORKSPACE_ID);
    store.reconcile_room_workspace(&room, &members);
    assert_eq!(store.effective_workspace_id(&room), multibot);

    // A manual move sticks, even back to General.
    store.assign_session_workspace(&room, &hypertask);
    assert!(!store.reconcile_room_workspace(&room, &members));
    assert_eq!(store.effective_workspace_id(&room), hypertask);
    store.assign_session_workspace(&room, DEFAULT_WORKSPACE_ID);
    assert!(!store.reconcile_room_workspace(&room, &members));
    assert_eq!(store.effective_workspace_id(&room), DEFAULT_WORKSPACE_ID);
}

#[test]
fn rooms_never_inherit_the_workspace_favicon_but_keep_their_own() {
    let mut store = WorkspaceStore::new();
    let hypertask = store.create_workspace("Hypertask", None).unwrap().id;
    store.set_workspace_favicon(&hypertask, Some("workspace.png".into()));
    let bot = canonical_session_key("vps", AgentKind::Claude, "bot-a");
    let room = room_session_key("vps", "ht-bugs");
    store.assign_session_workspace(&bot, &hypertask);
    store.assign_session_workspace(&room, &hypertask);
    assert_eq!(store.effective_workspace_id(&room), hypertask);

    assert_eq!(store.resolve_session_favicon(&bot), Some("workspace.png"));
    assert_eq!(store.resolve_session_favicon(&room), None);
    store.set_session_favicon(&room, Some("room.png".into()));
    assert_eq!(store.resolve_session_favicon(&room), Some("room.png"));
    assert_eq!(store.resolve_session_favicon(&bot), Some("workspace.png"));
    store.set_session_favicon(&room, None);
    assert_eq!(store.resolve_session_favicon(&room), None);
}

#[test]
fn copying_a_workspace_files_the_new_chat_and_leaves_the_old_one_alone() {
    let mut store = WorkspaceStore::new();
    let workspace = store.create_workspace("Launch", None).unwrap().id;
    store.copy_session_workspace("unknown", "fork");
    assert!(!store.session_meta.contains_key("fork"));

    store.assign_session_workspace("source", &workspace);
    store.toggle_pin("source", PinScope::Workspace);
    let source = store.session_meta["source"].clone();
    store.copy_session_workspace("source", "fork");
    assert_eq!(store.effective_workspace_id("fork"), workspace);
    assert!(!store.is_pinned("fork", PinScope::Workspace));
    assert_eq!(store.session_meta["source"], source);
}

#[test]
fn hidden_groups_flatten_into_recents_and_come_back_untouched() {
    for scope in [DEFAULT_WORKSPACE_ID, STARRED_WORKSPACE_ID] {
        let mut store = WorkspaceStore::new();
        let sessions = [
            make_session("a", AgentKind::Claude, "A", 100, false, false),
            make_session("b", AgentKind::Claude, "B", 300, false, false),
            make_session("c", AgentKind::Claude, "C", 200, false, false),
        ];
        let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
        let key = |i: usize| inputs[i].key.clone();
        for input in &inputs {
            store.toggle_favorite(&input.key);
        }
        let group = store.create_group(scope, "Team", None);
        store.toggle_group_for_session(&key(0), scope, Some(&group.id), "");
        store.toggle_group_for_session(&key(1), scope, Some(&group.id), "");
        store.toggle_group_collapsed(&group.id);
        store.recents_section_collapsed = true;
        let before = store.clone();
        let layout = |store: &WorkspaceStore, show_groups| {
            store.compute_sidebar_layout_in_scope(
                scope,
                WorkspaceView::All,
                &inputs,
                false,
                None,
                None,
                show_groups,
                AllSidebarSmartSectionsConfig::default(),
                None,
                1_000,
            )
        };

        let flat = layout(&store, false);
        assert!(flat.groups.is_empty());
        assert!(!flat.has_recents_header);
        let expected = vec![key(1), key(2), key(0)];
        assert_eq!(flat.flat_display_order, expected);
        assert_eq!(
            flat.ctrl_digit_order, expected,
            "no header means nothing can be collapsed"
        );
        assert_eq!(store, before, "hiding groups must not change stored data");

        let grouped = layout(&store, true);
        assert!(grouped.has_recents_header);
        assert_eq!(grouped.groups.len(), 1);
        assert_eq!(grouped.groups[0].items.len(), 2);
        assert_eq!(grouped.recents.len(), 1);
        assert!(grouped.ctrl_digit_order.is_empty());

        // A pin brings the Recents header back, so its collapse applies again.
        store.toggle_pin(&key(2), PinScope::for_workspace_id(scope));
        let pinned = layout(&store, false);
        assert!(pinned.has_recents_header);
        assert_eq!(pinned.recents.len(), 2);
        assert_eq!(pinned.ctrl_digit_order, vec![key(2)]);
    }
}

#[test]
fn reorder_with_hidden_groups_moves_through_the_flat_list_and_keeps_groups() {
    let mut store = WorkspaceStore::new();
    let sessions = [
        make_session("a", AgentKind::Claude, "A", 100, false, false),
        make_session("b", AgentKind::Claude, "B", 300, false, false),
        make_session("c", AgentKind::Claude, "C", 200, false, false),
    ];
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let key = |i: usize| inputs[i].key.clone();
    let group = store.create_group(DEFAULT_WORKSPACE_ID, "Team", None);
    for i in [0, 1] {
        store.toggle_group_for_session(&key(i), DEFAULT_WORKSPACE_ID, Some(&group.id), "");
    }

    // Flat order is b, c, a. Moving `a` up passes the ungrouped `c`.
    assert!(store.reorder_session(
        DEFAULT_WORKSPACE_ID,
        &key(0),
        ReorderDirection::Up,
        &inputs,
        false,
        1000
    ));
    let flat = store.compute_sidebar_layout_in_scope(
        DEFAULT_WORKSPACE_ID,
        WorkspaceView::All,
        &inputs,
        false,
        None,
        None,
        false,
        AllSidebarSmartSectionsConfig::default(),
        None,
        1000,
    );
    assert_eq!(flat.flat_display_order, vec![key(1), key(0), key(2)]);
    for i in [0, 1] {
        assert_eq!(
            store.session_meta[&key(i)].group_id.as_deref(),
            Some(group.id.as_str())
        );
    }
}

#[test]
fn seeding_an_unseen_chat_keeps_boundaries_and_alerts_and_lights_up_on_a_new_reply() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("old", AgentKind::Claude, "Old", 1000, true, false);
    let key = canonical_session_key("h", session.agent, &session.id);
    assert!(store.is_session_unread(&key, &session));
    assert!(store.seed_unseen_session_read_if_missing(&key, &session));
    assert!(!store.is_session_unread(&key, &session));
    assert!(!store.seed_unseen_session_read_if_missing(&key, &session));

    session.last_assistant_id = Some("new-reply".into());
    session.last_assistant_ms = Some(2000);
    session.updated_at_ms = 2000;
    assert!(store.is_session_unread(&key, &session));
    let before = store.unread_boundaries[&key].clone();
    assert!(!store.seed_unseen_session_read_if_missing(&key, &session));
    assert_eq!(store.unread_boundaries[&key], before);
    assert!(store.is_session_unread(&key, &session));

    for blocked in [true, false] {
        let mut alert = make_session("alert", AgentKind::Claude, "Alert", 1000, true, false);
        alert.waiting_for_permission = !blocked;
        alert.blocked_reason = blocked.then(|| "Needs login".into());
        let key = canonical_session_key("h", alert.agent, &alert.id);
        assert!(!store.seed_unseen_session_read_if_missing(&key, &alert));
        assert!(!store.unread_boundaries.contains_key(&key));
        assert!(store.is_session_unread(&key, &alert));
    }
}

#[test]
fn only_a_hosts_first_session_list_is_seeded_even_after_a_relaunch() {
    let old = make_session("old", AgentKind::Claude, "Old", 1000, true, false);
    let busy = make_session("busy", AgentKind::Claude, "Busy", 1000, true, true);
    let mut visited = make_session("visited", AgentKind::Claude, "Visited", 900, true, false);
    let fresh = make_session("fresh", AgentKind::Claude, "Fresh", 2000, true, false);
    let key = |s: &SessionSummary| canonical_session_key("h", s.agent, &s.id);

    let mut store = WorkspaceStore::new();
    store.mark_session_read(&key(&visited), &visited);
    visited.last_assistant_id = Some("while-closed".into());
    visited.last_assistant_ms = Some(1000);

    store.seed_host_history_read("h", &[]);
    store.seed_host_history_read("h", &[old.clone(), busy.clone(), visited.clone()]);
    assert!(!store.is_session_unread(&key(&old), &old));
    assert!(store.is_session_unread(&key(&busy), &busy));
    assert!(store.is_session_unread(&key(&visited), &visited));

    let saved = serde_json::to_string(&store).unwrap();
    let mut relaunched: WorkspaceStore = serde_json::from_str(&saved).unwrap();
    relaunched.seed_host_history_read("h", &[old.clone(), fresh.clone()]);
    assert!(!relaunched.is_session_unread(&key(&old), &old));
    assert!(relaunched.is_session_unread(&key(&fresh), &fresh));
}

const SMART_NOW: i64 = 1_800_000_000_000;
const ALL_SMART: AllSidebarSmartSectionsConfig = AllSidebarSmartSectionsConfig {
    enabled: true,
    unread: true,
    proactive: true,
    idle: true,
};

/// Read chats touched an hour ago, except where the name says otherwise.
fn smart_sessions() -> Vec<SessionSummary> {
    let recent = SMART_NOW - 60 * 60 * 1_000;
    let old = SMART_NOW - IDLE_SESSION_CUTOFF_MS;
    let session = |id: &str, at: i64, unread: bool| {
        make_session(id, AgentKind::Claude, id, at, unread, false)
    };
    let proactive = |mut summary: SessionSummary, enabled: bool| {
        summary.proactive = Some(ProactiveConfig {
            enabled,
            interval_mins: 60,
            goal: String::new(),
            last_run_ms: None,
            next_run_ms: None,
        });
        summary
    };
    let mut old_working = session("old-working", old, false);
    old_working.working = true;
    let mut old_blocked = session("old-blocked", old, false);
    old_blocked.blocked_reason = Some("Needs login".into());
    vec![
        session("recent", recent, false),
        old_working,
        proactive(session("paused-proactive", recent - 1, false), false),
        proactive(session("proactive", recent, false), true),
        proactive(session("old-proactive", old, false), true),
        proactive(session("unread-proactive", recent, true), true),
        old_blocked,
        session("old", old, false),
    ]
}

fn smart_layout(
    store: &WorkspaceStore,
    sessions: &[SessionSummary],
    scope: &str,
    view: WorkspaceView,
    unread_only: bool,
    config: AllSidebarSmartSectionsConfig,
) -> SidebarLayout {
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    store.compute_sidebar_layout_in_scope(
        scope,
        view,
        &inputs,
        unread_only,
        None,
        None,
        false,
        config,
        None,
        SMART_NOW,
    )
}

fn all_smart_layout(
    store: &WorkspaceStore,
    sessions: &[SessionSummary],
    config: AllSidebarSmartSectionsConfig,
) -> SidebarLayout {
    smart_layout(
        store,
        sessions,
        ALL_WORKSPACES_ID,
        WorkspaceView::All,
        false,
        config,
    )
}

fn section_ids(layout: &SidebarLayout) -> Vec<(&str, Vec<&str>)> {
    layout
        .groups
        .iter()
        .map(|view| {
            let ids = view.items.iter().map(|r| r.session_id.as_str()).collect();
            (view.group.name.as_str(), ids)
        })
        .collect()
}

#[test]
fn smart_sections_put_each_chat_in_exactly_one_section() {
    let store = WorkspaceStore::new();
    let sessions = smart_sessions();
    let layout = all_smart_layout(&store, &sessions, ALL_SMART);
    assert_eq!(
        section_ids(&layout),
        vec![
            ("Unread", vec!["unread-proactive", "old-blocked"]),
            ("Active", vec!["recent", "paused-proactive", "old-working"]),
            ("Proactive", vec!["proactive", "old-proactive"]),
            ("Idle", vec!["old"]),
        ]
    );
    assert!(layout.recents.is_empty() && layout.pinned_tiles.is_empty());
    assert_eq!(layout.flat_display_order.len(), sessions.len());
    assert!(
        layout
            .groups
            .iter()
            .all(|view| is_smart_section_id(&view.group.id))
    );
    assert!(!is_smart_section_id(ALL_WORKSPACES_ID));

    let layout = all_smart_layout(&store, &sessions[..1], ALL_SMART);
    assert_eq!(section_ids(&layout), vec![("Active", vec!["recent"])]);
    assert!(all_smart_layout(&store, &[], ALL_SMART).groups.is_empty());
}

#[test]
fn turning_a_smart_section_off_moves_its_chats_to_the_remaining_ones() {
    let store = WorkspaceStore::new();
    let sessions = smart_sessions();
    let section_of = |config, id: &str| {
        let layout = all_smart_layout(&store, &sessions, config);
        assert_eq!(layout.total_visible_sessions(), sessions.len());
        layout
            .groups
            .iter()
            .find(|view| view.items.iter().any(|row| row.session_id == id))
            .map(|view| view.group.name.clone())
            .unwrap()
    };
    let no_unread = AllSidebarSmartSectionsConfig {
        unread: false,
        ..ALL_SMART
    };
    assert_eq!(section_of(no_unread, "unread-proactive"), "Proactive");
    assert_eq!(section_of(no_unread, "old-blocked"), "Active");
    let no_proactive = AllSidebarSmartSectionsConfig {
        proactive: false,
        ..ALL_SMART
    };
    assert_eq!(section_of(no_proactive, "proactive"), "Active");
    assert_eq!(section_of(no_proactive, "old-proactive"), "Idle");
    let no_idle = AllSidebarSmartSectionsConfig {
        idle: false,
        ..ALL_SMART
    };
    assert_eq!(section_of(no_idle, "old"), "Active");
}

#[test]
fn idle_starts_collapsed_and_ctrl_digits_follow_the_open_sections() {
    let mut store = WorkspaceStore::new();
    let sessions = smart_sessions();
    let layout = all_smart_layout(&store, &sessions, ALL_SMART);
    let collapsed = |layout: &SidebarLayout| -> Vec<bool> {
        layout.groups.iter().map(|v| v.group.collapsed).collect()
    };
    assert_eq!(collapsed(&layout), vec![false, false, false, true]);
    let total = layout.flat_display_order.len();
    assert_eq!(
        layout.ctrl_digit_order,
        layout.flat_display_order[..total - 1]
    );

    assert_eq!(
        store.toggle_smart_section_collapsed(SMART_SECTION_IDLE_ID),
        Some(false)
    );
    assert_eq!(
        store.toggle_smart_section_collapsed(SMART_SECTION_UNREAD_ID),
        Some(true)
    );
    assert_eq!(store.toggle_smart_section_collapsed("team"), None);
    let saved = serde_json::to_string(&store).unwrap();
    let store: WorkspaceStore = serde_json::from_str(&saved).unwrap();
    let layout = all_smart_layout(&store, &sessions, ALL_SMART);
    assert_eq!(collapsed(&layout), vec![true, false, false, false]);
    assert_eq!(layout.ctrl_digit_order, layout.flat_display_order[2..]);

    let legacy: WorkspaceStore = serde_json::from_str("{}").unwrap();
    assert!(legacy.is_smart_section_collapsed(SmartSection::Idle));
    assert!(!legacy.is_smart_section_collapsed(SmartSection::Active));
}

#[test]
fn a_chat_sleeps_after_24h_and_opening_or_a_reply_wakes_it() {
    let mut store = WorkspaceStore::new();
    let mut session = make_session("s", AgentKind::Claude, "S", 0, false, false);
    let key = canonical_session_key("h", session.agent, &session.id);
    let old = SMART_NOW - IDLE_SESSION_CUTOFF_MS;
    session.updated_at_ms = old;
    session.last_assistant_ms = Some(old);
    assert!(store.is_session_idle_sleeping(&key, &session, SMART_NOW));
    assert!(!store.is_session_idle_sleeping(&key, &session, SMART_NOW - 1));

    let awake: [fn(&mut SessionSummary); 7] = [
        |s| s.updated_at_ms += 1,
        |s| s.last_assistant_ms = s.last_assistant_ms.map(|at| at + 1),
        |s| s.last_human_input_ms = Some(s.updated_at_ms + 1),
        |s| s.working = true,
        |s| s.waiting_for_permission = true,
        |s| s.blocked_reason = Some("Needs login".into()),
        |s| s.needs_attention = true,
    ];
    for (case, change) in awake.into_iter().enumerate() {
        let mut changed = session.clone();
        change(&mut changed);
        assert!(
            !store.is_session_idle_sleeping(&key, &changed, SMART_NOW),
            "case {case}"
        );
    }

    let sessions = [session];
    let section = |store: &WorkspaceStore| {
        all_smart_layout(store, &sessions, ALL_SMART).groups[0]
            .group
            .id
            .clone()
    };
    assert_eq!(section(&store), SMART_SECTION_IDLE_ID);
    store.record_session_view(&key, SMART_NOW);
    assert_eq!(section(&store), SMART_SECTION_ACTIVE_ID);
}

#[test]
fn smart_sections_leave_every_other_list_and_manual_order_alone() {
    let mut store = WorkspaceStore::new();
    let sessions = smart_sessions();
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    for input in &inputs {
        store.toggle_favorite(&input.key);
        store.record_session_view(&input.key, SMART_NOW - 60_000);
    }
    let off = AllSidebarSmartSectionsConfig {
        enabled: false,
        ..ALL_SMART
    };
    for (scope, view, unread_only) in [
        (DEFAULT_WORKSPACE_ID, WorkspaceView::All, false),
        (STARRED_WORKSPACE_ID, WorkspaceView::All, false),
        (ALL_WORKSPACES_ID, WorkspaceView::Frequent, false),
        (ALL_WORKSPACES_ID, WorkspaceView::Favorites, false),
        (ALL_WORKSPACES_ID, WorkspaceView::Proactive, false),
        (ALL_WORKSPACES_ID, WorkspaceView::All, true),
    ] {
        let layout = |config| smart_layout(&store, &sessions, scope, view, unread_only, config);
        let plain = layout(off);
        assert!(plain.total_visible_sessions() > 0, "{scope} {view:?}");
        assert_eq!(layout(ALL_SMART), plain, "{scope} {view:?}");
    }
    let no_section_on = AllSidebarSmartSectionsConfig {
        enabled: true,
        ..AllSidebarSmartSectionsConfig::default()
    };
    for config in [off, no_section_on] {
        let flat = all_smart_layout(&store, &sessions, config);
        assert!(flat.groups.is_empty(), "{config:?}");
        assert_eq!(flat.recents.len(), sessions.len(), "{config:?}");
    }
}

#[test]
fn pins_in_all_stay_on_top_whatever_the_chat_is_doing() {
    let mut store = WorkspaceStore::new();
    let sessions = smart_sessions();
    let key = |id: &str| canonical_session_key("h", AgentKind::Claude, id);
    // One chat from each section, pinned in this order.
    let pins = ["old", "proactive", "unread-proactive", "recent"];
    for id in pins {
        assert!(store.toggle_pin(&key(id), PinScope::All));
    }

    let layout = all_smart_layout(&store, &sessions, ALL_SMART);
    let ids: Vec<_> = layout.pinned_tiles.iter().map(|r| &*r.session_id).collect();
    assert_eq!(ids, pins);
    assert!(
        layout
            .pinned_tiles
            .iter()
            .all(|r| r.pinned && !r.idle_sleeping)
    );
    assert_eq!(
        section_ids(&layout),
        vec![
            ("Unread", vec!["old-blocked"]),
            ("Active", vec!["paused-proactive", "old-working"]),
            ("Proactive", vec!["old-proactive"]),
        ]
    );
    assert!(!layout.has_recents_header);
    let expected: Vec<_> = pins
        .into_iter()
        .chain([
            "old-blocked",
            "paused-proactive",
            "old-working",
            "old-proactive",
        ])
        .map(key)
        .collect();
    assert_eq!(layout.flat_display_order, expected);
    assert_eq!(layout.ctrl_digit_order, expected);

    // Without Smart sections a Recents header divides the pins from the rest.
    let flat = all_smart_layout(&store, &sessions, AllSidebarSmartSectionsConfig::default());
    assert_eq!(flat.pinned_tiles, layout.pinned_tiles);
    assert_eq!(flat.recents.len(), sessions.len() - pins.len());
    assert!(flat.has_recents_header);

    assert!(!store.toggle_pin(&key("old"), PinScope::All));
    assert_eq!(store.session_meta[&key("old")].all_manual_order, None);
    let layout = all_smart_layout(&store, &sessions, ALL_SMART);
    assert_eq!(layout.pinned_tiles.len(), pins.len() - 1);
    assert_eq!(section_ids(&layout).last(), Some(&("Idle", vec!["old"])));
}

#[test]
fn pins_in_all_workspaces_and_starred_are_independent_and_survive_a_reload() {
    let sessions = smart_sessions();
    let key = canonical_session_key("h", AgentKind::Claude, "recent");
    let scopes = [
        DEFAULT_WORKSPACE_ID,
        STARRED_WORKSPACE_ID,
        ALL_WORKSPACES_ID,
    ];
    for pinned_in in scopes {
        let mut store = WorkspaceStore::new();
        store.toggle_favorite(&key);
        store.toggle_pin(&key, PinScope::for_workspace_id(pinned_in));
        let saved = serde_json::to_string(&store).unwrap();
        let store: WorkspaceStore = serde_json::from_str(&saved).unwrap();
        for scope in scopes {
            let layout = smart_layout(
                &store,
                &sessions,
                scope,
                WorkspaceView::All,
                false,
                ALL_SMART,
            );
            assert_eq!(
                layout.pinned_tiles.len(),
                usize::from(scope == pinned_in),
                "pinned in {pinned_in}, shown in {scope}"
            );
        }
    }
}

#[test]
fn reordering_pins_in_all_leaves_named_workspaces_alone() {
    let mut store = WorkspaceStore::new();
    let sessions = smart_sessions();
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    let key = |id: &str| canonical_session_key("h", AgentKind::Claude, id);
    for id in ["recent", "old", "proactive"] {
        store.toggle_pin(&key(id), PinScope::All);
    }
    let mut reorder = |id: &str, direction| {
        store.reorder_session(
            ALL_WORKSPACES_ID,
            &key(id),
            direction,
            &inputs,
            true,
            SMART_NOW,
        )
    };
    assert!(reorder("proactive", ReorderDirection::Up));
    assert!(!reorder("recent", ReorderDirection::Up));
    assert!(!reorder("old-working", ReorderDirection::Up));

    let layout = all_smart_layout(&store, &sessions, ALL_SMART);
    let ids: Vec<_> = layout.pinned_tiles.iter().map(|r| &*r.session_id).collect();
    assert_eq!(ids, ["recent", "proactive", "old"]);
    assert!(store.auto_sort);
    assert!(
        store
            .session_meta
            .values()
            .all(|m| m.manual_order.is_none())
    );
}

fn layout_with_open_chat(
    store: &WorkspaceStore,
    sessions: &[SessionSummary],
    open: &str,
    pin: Option<(&str, SmartSection)>,
    config: AllSidebarSmartSectionsConfig,
) -> SidebarLayout {
    let inputs: Vec<_> = sessions.iter().map(|s| make_input("h", s)).collect();
    store.compute_sidebar_layout_in_scope(
        ALL_WORKSPACES_ID,
        WorkspaceView::All,
        &inputs,
        false,
        Some(open),
        None,
        false,
        config,
        pin,
        SMART_NOW,
    )
}

#[test]
fn the_open_chat_stays_in_its_smart_section_until_another_one_opens() {
    let mut store = WorkspaceStore::new();
    let mut sessions = smart_sessions();
    let key = |id: &str| canonical_session_key("h", AgentKind::Claude, id);
    let find = |layout: &SidebarLayout, id: &str| {
        layout
            .groups
            .iter()
            .find_map(|view| {
                let row = view.items.iter().find(|row| row.session_id == id)?;
                Some((SmartSection::from_id(&view.group.id).unwrap(), row.unread))
            })
            .unwrap()
    };

    let other = key("recent");
    for (id, held, released) in [
        (
            "unread-proactive",
            SmartSection::Unread,
            SmartSection::Proactive,
        ),
        ("old", SmartSection::Idle, SmartSection::Active),
    ] {
        let open = key(id);
        let summary = sessions.iter().find(|s| s.id == id).unwrap().clone();
        let before = layout_with_open_chat(&store, &sessions, &other, None, ALL_SMART);
        assert_eq!(find(&before, id).0, held, "{id}");
        store.record_session_view(&open, SMART_NOW);
        store.mark_session_read(&open, &summary);

        let pin = Some((open.as_str(), held));
        let opened = layout_with_open_chat(&store, &sessions, &open, pin, ALL_SMART);
        assert_eq!(find(&opened, id), (held, false), "{id}");
        assert_eq!(
            opened.flat_display_order, before.flat_display_order,
            "{id}: opening a chat must not move any row"
        );
        let left = layout_with_open_chat(&store, &sessions, &other, pin, ALL_SMART);
        assert_eq!(find(&left, id), (released, false), "{id}");
    }

    // A section that was switched off cannot hold a chat.
    let old = key("old");
    let pin = Some((old.as_str(), SmartSection::Idle));
    let no_idle = AllSidebarSmartSectionsConfig {
        idle: false,
        ..ALL_SMART
    };
    let hidden = layout_with_open_chat(&store, &sessions, &old, pin, no_idle);
    assert_eq!(find(&hidden, "old").0, SmartSection::Active);

    // A fresh alert still wins over the hold.
    let reply = sessions.iter_mut().find(|s| s.id == "old").unwrap();
    reply.needs_attention = true;
    reply.last_assistant_id = Some("new-reply".into());
    reply.last_assistant_ms = Some(SMART_NOW);
    let alerted = layout_with_open_chat(&store, &sessions, &old, pin, ALL_SMART);
    assert_eq!(find(&alerted, "old"), (SmartSection::Unread, true));
}
