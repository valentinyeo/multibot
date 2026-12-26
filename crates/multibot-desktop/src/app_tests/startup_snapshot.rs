use super::*;
use multibot_core::startup_snapshot::{CachedHostSnapshot, StartupSnapshot, load_from_path};
use multibot_core::workspaces::room_session_key;
use multibot_proto::RoomSummary;

const HOST: &str = "startup-host";

fn settings() -> MultibotSettings {
    MultibotSettings {
        ssh_hosts: vec![multibot_core::SshHostConfig {
            name: HOST.into(),
            hostname: "unused.invalid".into(),
            user: "test".into(),
            port: 22,
            identity_file: None,
        }],
        ..Default::default()
    }
}

fn snapshot(surface: &str) -> StartupSnapshot {
    let session = make_session("cached", AgentKind::Claude, "Cached chat", true);
    StartupSnapshot {
        hosts: [(
            HOST.into(),
            CachedHostSnapshot {
                sessions: vec![session.clone()],
                rooms: vec![RoomSummary {
                    id: "room".into(),
                    name: "Cached room".into(),
                    members: vec![],
                    updated_at_ms: 42,
                    last_preview: None,
                    message_count: 0,
                }],
            },
        )]
        .into(),
        last_surface: surface.into(),
        last_session_key: Some(canonical_session_key(HOST, session.agent, &session.id)),
        ..Default::default()
    }
}

fn directory() -> PathBuf {
    std::env::temp_dir().join(format!(
        "multibot-startup-ui-{}-{}",
        std::process::id(),
        APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

fn prepare(
    cx: &mut TestAppContext,
    mut snapshot: StartupSnapshot,
    cache_dir: Option<PathBuf>,
) -> String {
    cx.update(|cx| {
        SharedAppStore::init(cx, settings());
        let store = cx.global_mut::<SharedAppStore>();
        let workspace = store
            .workspace_store
            .create_workspace("Startup workspace", None)
            .unwrap();
        let key = snapshot.last_session_key.clone().unwrap();
        store
            .workspace_store
            .assign_session_workspace(&key, &workspace.id);
        snapshot.last_workspace_id = Some(workspace.id.clone());
        store.startup_chat_cache_dir_override = cache_dir;
        store.hydrate_startup_snapshot(snapshot);
        workspace.id
    })
}

#[gpui_kit::test]
fn startup_snapshot_chat_and_rooms_are_ready_before_connection_and_reconcile(
    cx: &mut TestAppContext,
) {
    let dir = directory();
    let cache_key = CacheKey::new(HOST, AgentKind::Claude, "cached");
    let message = ChatMessage {
        id: "cached-message".into(),
        role: MessageRole::Assistant,
        text: "Already on disk".into(),
        ..Default::default()
    };
    let cached = CachedSession {
        source_path: "/tmp/cached.jsonl".into(),
        messages: vec![message.clone()],
        probe_sha256: Some("cached-probe".into()),
        ..Default::default()
    };
    ChatCache::new(dir.clone())
        .save_to_disk(&cache_key, &cached)
        .unwrap();
    let workspace = prepare(cx, snapshot("chat"), Some(dir.clone()));
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = view.read_with(cx, |v, cx| {
        let store = cx.global::<SharedAppStore>();
        assert!(!store.host_connections[HOST].connected);
        assert_eq!(store.host_sessions.len(), 1);
        assert_eq!(store.host_rooms[HOST].len(), 1);
        assert_eq!(v.connection.sessions.len(), 1);
        assert_eq!(v.rooms.sidebar_items.len(), 1);
        assert_eq!(v.sidebar_state.active_workspace_id, workspace);
        assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "cached");
        assert!(!v.selection.selected_session.as_ref().unwrap().working);
        assert_eq!(v.history.messages, vec![message.clone()]);
        v.runtime.clone()
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).history.messages, vec![message.clone()]);
        assert_eq!(view.read(cx).sidebar_state.active_workspace_id, workspace);
        assert!(!cx.global::<SharedAppStore>().host_connections[HOST].connected);
    })
    .unwrap();
    let generation = cx.update(|cx| {
        let generation = MultibotView::connect_host_on_app(
            rt.clone(),
            HOST.into(),
            DaemonTarget::local("/unused-in-headless-tests".into(), &MultibotSettings::default()),
            true,
            cx,
        );
        let store = cx.global::<SharedAppStore>();
        assert!(!store.host_connections[HOST].connected);
        assert_eq!(store.host_sessions.len(), 1);
        assert_eq!(store.host_rooms[HOST].len(), 1);
        generation
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update(|cx| {
        assert!(MultibotView::apply_host_bridge_event_to_app(
            HOST,
            generation,
            UiBridgeEvent::Connected {
                host_label: HOST.into(),
                req_tx: tx
            },
            &rt,
            cx
        ));
    });
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            assert_eq!(v.history.messages, vec![message.clone()]);
        })
    })
    .unwrap();
    let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(requests.iter().any(
        |r| matches!(r, ClientRequest::WatchSession { session_id, .. } if session_id == "cached")
    ));
    assert!(requests.iter().any(|r| matches!(r, ClientRequest::ReadHistory { session_id, known_probe: Some(probe), .. } if session_id == "cached" && probe == "cached-probe")));
    let fresh = make_session("cached", AgentKind::Claude, "Live title", false);
    let new = make_session("new-live", AgentKind::Codex, "New live chat", false);
    cx.update(|cx| {
        assert!(MultibotView::apply_host_bridge_event_to_app(
            HOST,
            generation,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![fresh.clone(), new.clone()]
            }),
            &rt,
            cx
        ));
        assert_eq!(
            cx.global::<SharedAppStore>().host_connections[HOST].sessions,
            vec![fresh, new]
        );
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.connection.sessions.len(), 2);
        assert_eq!(
            v.selection.selected_session.as_ref().unwrap().title,
            "Live title"
        );
        assert_eq!(v.history.messages, vec![message.clone()]);
        assert_eq!(v.sidebar_state.active_workspace_id, workspace);
    });
    let latest = ChatMessage {
        id: "live-message".into(),
        role: MessageRole::Assistant,
        text: "Arrived while closed".into(),
        ..Default::default()
    };
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            HOST,
            generation,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "cached".into(),
                messages: vec![message.clone(), latest.clone()],
                oldest_offset: Some(0),
                latest_offset: Some(100),
                has_more: false,
                file_size: Some(100),
                file_mtime_ms: Some(42),
                probe_sha256: Some("live-probe".into()),
                todos: vec![],
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.history.messages, vec![message, latest])
    });
    cx.update(|cx| MultibotView::disconnect_host_on_app(HOST, cx));
    cx.update(|cx| assert!(cx.global::<SharedAppStore>().host_sessions.is_empty()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn startup_snapshot_inbox_has_rows_on_frame_zero_and_stays_open(cx: &mut TestAppContext) {
    prepare(cx, snapshot("inbox"), None);
    let (handle, view) = open_test_view_with_entity(cx);
    view.read_with(cx, |v, cx| {
        assert_eq!(v.main_surface, MainSurface::Inbox);
        assert!(v.inbox_row_keys().contains(&canonical_session_key(
            HOST,
            AgentKind::Claude,
            "cached"
        )));
        assert!(
            v.room_sidebar_item(&room_session_key(HOST, "room"))
                .is_some()
        );
        assert!(!cx.global::<SharedAppStore>().host_connections[HOST].connected);
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("inbox-row-0").is_some());
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(!cx.global::<SharedAppStore>().host_connections[HOST].connected);
    })
    .unwrap();
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    cx.update(|cx| {
        let entry = cx
            .global_mut::<SharedAppStore>()
            .host_connections
            .get_mut(HOST)
            .unwrap();
        entry.connected = true;
        MultibotView::apply_host_bridge_event_to_app(
            HOST,
            0,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![make_session(
                    "cached",
                    AgentKind::Claude,
                    "Live chat",
                    false,
                )],
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.render_frame(cx);
        assert!(window.try_find("inbox-row-0").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn startup_snapshot_open_room_refreshes_when_its_host_connects(cx: &mut TestAppContext) {
    let mut saved = snapshot("chat");
    saved.last_room_host = Some(HOST.into());
    saved.last_room_id = Some("room".into());
    prepare(cx, saved, None);
    let (handle, view) = open_test_view_with_entity(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.rooms.open.as_ref().unwrap().room_id, "room");
        assert!(!v.rooms.loading);
        assert!(v.selection.selected_session.is_none());
    });
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            HOST,
            0,
            UiBridgeEvent::Connected {
                host_label: HOST.into(),
                req_tx: tx,
            },
            &rt,
            cx,
        );
    });
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| v.sync_from_shared_store(cx))
    })
    .unwrap();
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok()).any(
            |r| matches!(r, ClientRequest::GetRoomHistory { room_id, .. } if room_id == "room")
        )
    );
}

#[gpui_kit::test]
fn startup_snapshot_ignores_deleted_hosts_and_invalid_targets(cx: &mut TestAppContext) {
    let mut saved = snapshot("chat");
    saved
        .hosts
        .insert("deleted-host".into(), saved.hosts[HOST].clone());
    saved.last_workspace_id = Some("deleted-workspace".into());
    saved.last_session_key = Some("deleted-host:claude:cached".into());
    cx.update(|cx| {
        SharedAppStore::init(cx, settings());
        cx.global_mut::<SharedAppStore>()
            .hydrate_startup_snapshot(saved);
    });
    let (_, view) = open_test_view_with_entity(cx);
    view.read_with(cx, |v, cx| {
        assert_eq!(cx.global::<SharedAppStore>().host_connections.len(), 1);
        assert_eq!(
            v.sidebar_state.active_workspace_id,
            multibot_core::workspaces::ALL_WORKSPACES_ID
        );
        assert!(v.selection.selected_session.is_none());
        assert!(v.history.chat_cache.dir.is_none());
        assert!(
            cx.global::<SharedAppStore>()
                .startup_snapshot_writer
                .is_none()
        );
    });
}

#[gpui_kit::test]
fn startup_snapshot_selection_made_offline_refreshes_and_close_flushes_exact_view(
    cx: &mut TestAppContext,
) {
    let dir = directory();
    prepare(cx, snapshot("inbox"), None);
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = v.connection.sessions[0].clone();
            v.select_session_on_host(HOST.into(), session, cx);
            assert!(!cx.global::<SharedAppStore>().host_connections[HOST].connected);
        })
    })
    .unwrap();
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            HOST,
            0,
            UiBridgeEvent::Connected {
                host_label: HOST.into(),
                req_tx: tx,
            },
            &rt,
            cx,
        );
    });
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| v.sync_from_shared_store(cx))
    })
    .unwrap();
    assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(
        |r| matches!(r, ClientRequest::ReadHistory { session_id, .. } if session_id == "cached")
    ));
    let output = dir.join("startup-snapshot.json");
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.startup_snapshot_path_override = Some(output.clone());
        store.persist_to_disk = true;
    });
    // No render or debounce wait between changing the surface and closing the window.
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, _| v.set_main_surface(MainSurface::Inbox))
    })
    .unwrap();
    drop(view);
    cx.update_window(handle, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let saved = load_from_path(&output).unwrap();
    assert_eq!(saved.last_surface, "inbox");
    assert_eq!(
        saved.last_session_key.as_deref(),
        Some("startup-host:claude:cached")
    );
    assert_eq!(saved.hosts[HOST].sessions.len(), 1);
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.startup_snapshot_writer = None;
        store.persist_to_disk = false;
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn startup_snapshot_survives_initial_connection_failure(cx: &mut TestAppContext) {
    prepare(cx, snapshot("chat"), None);
    let (_, view) = open_test_view_with_entity(cx);
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    cx.update(|cx| {
        let (shutdown_tx, _shutdown_rx) = oneshot::channel();
        cx.global_mut::<SharedAppStore>()
            .host_connections
            .get_mut(HOST)
            .unwrap()
            .shutdown_tx = Some(shutdown_tx);
        assert!(MultibotView::apply_host_bridge_event_to_app(
            HOST,
            0,
            UiBridgeEvent::Disconnected("Could not connect".into()),
            &rt,
            cx
        ));
        let store = cx.global::<SharedAppStore>();
        assert!(!store.host_connections[HOST].connected);
        assert_eq!(store.host_sessions.len(), 1);
        assert_eq!(store.host_rooms[HOST].len(), 1);
    });
}
