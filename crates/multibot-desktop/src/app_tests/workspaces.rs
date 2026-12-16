use super::*;

#[gpui_kit::test]
fn workspace_header_palette_filters_all_favorites_and_named_workspace(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let mut first = make_session("first", AgentKind::Claude, "First", false);
            first.updated_at_ms = 10;
            let mut second = make_session("second", AgentKind::Codex, "Second", false);
            second.updated_at_ms = 20;
            v.connection.sessions = vec![first, second];
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("Work", None)
                .unwrap();
            let key = v.session_key_for(&v.connection.sessions[0]);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&key, &workspace.id);
            v.sidebar_state.workspace_store.toggle_favorite(&key);
            v.open_session_with_tracking(v.connection.sessions[0].clone(), false, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_id,
            multibot_core::workspaces::ALL_WORKSPACES_ID
        );
        assert!(window.try_find("session-0").is_some());
        assert!(window.try_find("session-1").is_some());
        assert!(window.try_find("workspace-menu").is_none());
        window.click("workspace-switcher", cx);
        window.render_frame(cx);
        assert!(window.try_find("workspace-menu").is_none());
        assert!(window.try_find("workspace-new").is_none());
        assert!(window.try_find("workspace-option-0").is_none());
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        let rows = view.read(cx).build_palette_rows("", now_unix_ms());
        let names: Vec<_> = rows
            .iter()
            .map(|row| match row {
                multibot_core::workspaces::PaletteRow::Workspace { name, .. } => name.as_str(),
                other => panic!("workspace submenu contains {other:?}"),
            })
            .collect();
        assert_eq!(&names[..3], &["Frequent", "All", "Favorites"]);
        window.click("pal-ws-0", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_view,
            WorkspaceView::Frequent
        );
        assert!(window.try_find("session-0").is_some());
        assert!(window.try_find("session-1").is_none());
        window.click("workspace-switcher", cx);
        window.render_frame(cx);
        window.click("pal-ws-2", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_view,
            WorkspaceView::Favorites
        );
        assert!(window.try_find("workspace-menu").is_none());
        assert!(window.try_find("session-0").is_some());
        assert!(window.try_find("session-1").is_none());
        window.click("workspace-switcher", cx);
        window.render_frame(cx);
        window.click("pal-ws-3", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&view.read(cx).sidebar_state.active_workspace_id)
                .unwrap()
                .name,
            "Work"
        );
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_view,
            WorkspaceView::All
        );
        assert!(window.try_find("session-0").is_some());
        assert!(window.try_find("session-1").is_none());
        let workspace_id = view.read(cx).sidebar_state.active_workspace_id.clone();
        window.press("alt-shift-2", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_id,
            workspace_id
        );
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_view,
            WorkspaceView::Frequent
        );
        assert!(window.try_find("session-0").is_some());
        assert!(window.try_find("session-1").is_none());
        window.click("workspace-switcher", cx);
        window.render_frame(cx);
        window.click("pal-ws-1", cx);
        window.render_frame(cx);
        assert!(window.try_find("session-1").is_some());
        window.click("workspace-switcher", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("workspace-menu").is_none());
    })
    .unwrap();
}

#[test]
fn startup_backfill_restores_workspaces_after_session_view_history() {
    let seq = APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("multibot-backfill-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = r#"{"workspaces":[{"id":"work","name":"Work"}],"tabs":[{"host":"vps0","csid":"legacy-session-id","workspace":0}]}"#;
    std::fs::write(root.join("session.json"), source).unwrap();
    let mut store = WorkspaceStore::new();
    store.record_session_view("vps0:claude:legacy-session-id", 123);
    assert!(
        store.session_meta["vps0:claude:legacy-session-id"]
            .workspace_id
            .is_none()
    );
    assert!(backfill_zigshel_workspaces(&mut store, &root));
    assert_eq!(
        store.session_meta["vps0:claude:legacy-session-id"]
            .workspace_id
            .as_deref(),
        Some("work")
    );
    assert_eq!(
        store.session_meta["vps0:claude:legacy-session-id"].last_used_ms,
        123
    );
    let before = store.clone();
    assert!(!backfill_zigshel_workspaces(&mut store, &root));
    assert_eq!(store, before);
    assert_eq!(
        std::fs::read_to_string(root.join("session.json")).unwrap(),
        source
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn startup_backfill_enables_legacy_browser_opt_ins_once() {
    let seq = APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "multibot-backfill-browser-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("session.json"),
        r#"{"workspaces":[{"wid":"work","name":"Work"}]}"#,
    )
    .unwrap();
    let mut store = WorkspaceStore::new();
    let work = store.create_workspace("Work", None).unwrap();
    store.assign_session_workspace("vps0:claude:existing", &work.id);
    assert!(!store.workspace_by_id(&work.id).unwrap().own_browser_profile);

    std::fs::write(
        root.join("browser-own-profile.txt"),
        format!("{}\n", work.id),
    )
    .unwrap();
    assert!(backfill_zigshel_workspaces(&mut store, &root));
    assert!(store.workspace_by_id(&work.id).unwrap().own_browser_profile);

    store
        .set_workspace_own_browser_profile(&work.id, false)
        .unwrap();
    assert!(!backfill_zigshel_workspaces(&mut store, &root));
    assert!(!store.workspace_by_id(&work.id).unwrap().own_browser_profile);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn startup_backfill_never_reimports_deleted_legacy_workspaces() {
    let seq = APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "multibot-backfill-deleted-ws-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("session.json"),
        r#"{"workspaces":[{"wid":"inne","name":"inne"},{"wid":"yeo-ux","name":"Yeo UX"},{"wid":"ht-product","name":"HT Product"},{"wid":"wazig","name":"Wazig"}]}"#,
    )
    .unwrap();
    std::fs::write(root.join("browser-own-profile.txt"), "inne\n").unwrap();

    // Already-imported install: the user kept `inne` and deleted the other legacy workspaces.
    let mut store = WorkspaceStore::new();
    let inne = store.create_workspace("inne", None).unwrap();
    store.assign_session_workspace("vps0:claude:existing", &inne.id);
    assert!(!store.workspace_by_id(&inne.id).unwrap().own_browser_profile);

    assert!(backfill_zigshel_workspaces(&mut store, &root));
    assert!(store.workspace_by_id(&inne.id).unwrap().own_browser_profile);
    let names: Vec<&str> = store.workspaces.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, vec!["General", "inne"]);

    let before = store.clone();
    assert!(!backfill_zigshel_workspaces(&mut store, &root));
    assert_eq!(store, before);
    assert_eq!(store.workspaces.len(), 2);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn startup_backfill_needs_a_fresh_install() {
    assert!(should_backfill_zigshel_workspaces(false, false));
}

#[test]
fn startup_backfill_skips_when_account_session_exists() {
    assert!(!should_backfill_zigshel_workspaces(true, false));
    assert!(!should_backfill_zigshel_workspaces(true, true));
}

#[test]
fn startup_backfill_skips_when_sync_baseline_exists() {
    assert!(!should_backfill_zigshel_workspaces(false, true));
}

#[gpui_kit::test]
fn session_lists_reconcile_imported_keys_in_app_and_view_paths(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |v, cx| {
            let sid = "c0a80101-1234-4567-89ab-0123456789ab";
            let live = format!("vps hetzner:codex:{sid}");
            for app_scoped in [false, true] {
                let mut store = WorkspaceStore::new();
                let ws = store.create_workspace("Work", None).unwrap();
                let imported = format!("vps0:claude:{sid}");
                store.assign_session_workspace(&imported, &ws.id);
                store.favorites.insert(imported);
                store.record_session_view(&live, 123);
                v.sidebar_state.workspace_store = store;
                v.connection.connected_host = Some("VPS Hetzner".into());
                v.sync_workspace_to_shared(cx);
                v.sync_sessions_to_shared(cx);
                let event = UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![make_session(sid, AgentKind::Codex, "Live", false)],
                });
                if app_scoped {
                    let connection_gen = cx.global::<SharedAppStore>().connection_gen;
                    assert!(MultibotView::apply_daemon_bridge_event_to_app(
                        connection_gen,
                        event,
                        &v.runtime,
                        cx
                    ));
                    v.sync_from_shared_store(cx);
                } else {
                    v.handle_bridge_event(event, cx);
                }
                assert_eq!(
                    v.sidebar_state.workspace_store.session_meta[&live]
                        .workspace_id
                        .as_deref(),
                    Some(ws.id.as_str())
                );
                assert!(v.sidebar_state.workspace_store.is_favorite(&live));
                let shared = &cx.global::<SharedAppStore>().workspace_store;
                assert_eq!(
                    shared.session_meta[&live].workspace_id.as_deref(),
                    Some(ws.id.as_str())
                );
                assert!(shared.is_favorite(&live));
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn server_workspace_hint_lands_in_app_and_view_paths_and_keeps_manual_moves(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |v, cx| {
            let sid = "e2f2f8d3-b2de-4c17-9727-d3beef065f6d";
            let mut summary = make_session(sid, AgentKind::Claude, "HT Product Lead", false);
            summary.workspace = Some("HT Product".into());
            v.connection.connected_host = Some("VPS Hetzner".into());
            for app_scoped in [false, true] {
                // Fresh store per path so the second iteration starts unassigned. The workspace
                // exists because the user has it: a hint only routes into an existing one.
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.sidebar_state
                    .workspace_store
                    .create_workspace("HT Product", None)
                    .unwrap();
                v.sync_workspace_to_shared(cx);
                let event = UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![summary.clone()],
                });
                if app_scoped {
                    let connection_gen = cx.global::<SharedAppStore>().connection_gen;
                    assert!(MultibotView::apply_daemon_bridge_event_to_app(
                        connection_gen,
                        event,
                        &v.runtime,
                        cx
                    ));
                    v.sync_from_shared_store(cx);
                } else {
                    v.handle_bridge_event(event, cx);
                }

                let key = canonical_session_key("VPS Hetzner", AgentKind::Claude, sid);
                let place = |store: &WorkspaceStore| {
                    let ws_id = store.session_meta[&key].workspace_id.clone().unwrap();
                    store.workspace_by_id(&ws_id).unwrap().name.clone()
                };
                assert_eq!(place(&v.sidebar_state.workspace_store), "HT Product");
                assert_eq!(
                    place(&cx.global::<SharedAppStore>().workspace_store),
                    "HT Product"
                );

                // The user moves the session somewhere else; the next refresh must
                // not drag it back to the server's workspace.
                let mine = v
                    .sidebar_state
                    .workspace_store
                    .create_workspace("Mine", None)
                    .unwrap();
                v.sidebar_state
                    .workspace_store
                    .assign_session_workspace(&key, &mine.id);
                v.sync_workspace_to_shared(cx);
                let event = UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![summary.clone()],
                });
                if app_scoped {
                    let connection_gen = cx.global::<SharedAppStore>().connection_gen;
                    assert!(MultibotView::apply_daemon_bridge_event_to_app(
                        connection_gen,
                        event,
                        &v.runtime,
                        cx
                    ));
                    v.sync_from_shared_store(cx);
                } else {
                    v.handle_bridge_event(event, cx);
                }
                assert_eq!(place(&v.sidebar_state.workspace_store), "Mine");
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn manual_import_reconciles_already_loaded_sessions(cx: &mut TestAppContext) {
    let seq = APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let root =
        std::env::temp_dir().join(format!("multibot-live-import-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = r#"{"workspaces":[{"id":"work","name":"Work"}],"tabs":[{"host":"remote-1","csid":"c0a80101-1234-4567-89ab-0123456789ab","workspace":0,"favorite":true,"pinned_top":true}]}"#;
    std::fs::write(root.join("session.json"), source).unwrap();
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |v, cx| {
            let sid = "c0a80101-1234-4567-89ab-0123456789ab";
            let live = format!("vps hetzner:codex:{sid}");
            v.connection.connected_host = Some("VPS Hetzner".into());
            v.connection.sessions = vec![make_session(sid, AgentKind::Codex, "Live", false)];
            v.sidebar_state
                .workspace_store
                .record_session_view(&live, 123);
            v.import_from_zigshel_dir(Some(&root), cx);
            let store = &v.sidebar_state.workspace_store;
            assert_eq!(
                store.session_meta[&live].workspace_id.as_deref(),
                Some("work")
            );
            assert!(store.session_meta[&live].pinned);
            assert!(store.is_favorite(&live));
            assert_eq!(cx.global::<SharedAppStore>().workspace_store, *store);
        });
    })
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("session.json")).unwrap(),
        source
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn settings_shows_build_version_and_imports_zigshel_bundle_readonly(cx: &mut TestAppContext) {
    let seq = APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "multibot-desktop-zigshel-test-{}-{seq}",
        std::process::id()
    ));
    let ssh_dir = root.join("ssh-key");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    std::fs::write(
        ssh_dir.join("config"),
        "Host vps1\n  HostName 10.9.0.1\n  User ubuntu\n  IdentityFile id_ed25519\n",
    )
    .unwrap();
    std::fs::write(
        root.join("session.json"),
        r#"{"workspaces":[{"id":"work","name":"Work"}],"tabs":[{"host":"vps1","csid":"s1","favorite":true},{"host":"vps1","csid":"s2","name":"Ordinary session"}]}"#,
    )
    .unwrap();

    let before_hosts = std::fs::read(ssh_dir.join("config")).unwrap();
    let before_workspaces = std::fs::read(root.join("session.json")).unwrap();
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.click("settings-tab-updates", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-version-label").is_some());
        assert!(window.try_find("settings-check-updates-btn").is_some());

        view.update(cx, |v, cx| {
            v.import_from_zigshel_dir(Some(&root), cx);
        });
        let v = view.read(cx);
        assert_eq!(v.settings.ssh_hosts.len(), 1);
        assert_eq!(
            v.settings.ssh_hosts[0].identity_file.as_deref(),
            Some(ssh_dir.join("id_ed25519").to_string_lossy().as_ref())
        );
        assert!(
            v.sidebar_state
                .workspace_store
                .workspaces
                .iter()
                .any(|w| w.name == "Work")
        );
        assert!(
            v.sidebar_state
                .workspace_store
                .is_favorite("vps1:claude:s1")
        );
        assert_eq!(
            v.sidebar_state.workspace_store.session_meta["vps1:claude:s2"]
                .workspace_id.as_deref(),
            Some("work")
        );
        assert_eq!(
            v.notice.as_deref(),
            Some("Imported 1 host(s), 1 workspace(s), 2 session assignment(s), and 1 favorite(s) from ZigShell (read-only).")
        );
    })
    .unwrap();

    assert_eq!(std::fs::read(ssh_dir.join("config")).unwrap(), before_hosts);
    assert_eq!(
        std::fs::read(root.join("session.json")).unwrap(),
        before_workspaces
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui_kit::test]
fn multi_window_workspace_create_waiting_and_unread_only_stay_synced(cx: &mut TestAppContext) {
    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);
    let mut sess = make_session("mw-ws-1", AgentKind::Claude, "MultiWin Session", false);
    sess.needs_attention = true;
    sess.last_assistant_id = Some("a-unread-1".into());
    sess.last_assistant_ms = Some(20_000);

    cx.update_window(handle1, |_, window, cx| {
        view1.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess.clone());
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);
        // Create Workspace 2 through the main palette in Window 1
        window.press("ctrl-k", cx);
        window.input("New workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view1
                .read(cx)
                .sidebar_state
                .workspace_store
                .workspaces
                .len(),
            2
        );
    })
    .unwrap();
    cx.run_until_parked();

    // Window 2 MUST see Workspace 2 immediately AND toggling favorite in Window 2 must NOT wipe it!
    let key = cx
        .update_window(handle2, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                view2
                    .read(cx)
                    .sidebar_state
                    .workspace_store
                    .workspaces
                    .len(),
                2,
                "Window 2 must receive Workspace 2 created via the palette in Window 1"
            );
            let key = view2.read(cx).session_key_for(&sess);
            view2.update(cx, |v, cx| {
                v.selection.selected_session = Some(sess.clone());
                v.toggle_active_favorite(cx);
            });
            window.render_frame(cx);
            key
        })
        .unwrap();
    cx.run_until_parked();

    // Window 1 retains Workspace 2 AND sees Window 2's favorite!
    cx.update_window(handle1, |_, window, cx| {
        window.render_frame(cx);
        let v1 = view1.read(cx);
        assert_eq!(
            v1.sidebar_state.workspace_store.workspaces.len(),
            2,
            "Window 2 favorite sync must NOT overwrite Window 1's Workspace 2"
        );
        assert!(v1.sidebar_state.workspace_store.is_favorite(&key));

        // Collapse Recents in Window 1 and propagate its saved state.
        window.click("sidebar-recents-header", cx);
        window.render_frame(cx);

        // Switch Window 1 to Inbox (All split), toggle unread_only via Ctrl+Shift+U (the pill is
        // gone in minimal Inbox), and mark the session Waiting via 'e'
        view1.update(cx, |v, cx| {
            v.main_surface = MainSurface::Inbox;
            v.inbox_state.select_all_split();
            v.focus_inbox(window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-shift-u", cx);
        window.render_frame(cx);
        assert!(view1.read(cx).sidebar_state.unread_only);
        view1.update(cx, |v, cx| {
            v.focus_inbox(window, cx);
        });
        window.render_frame(cx);
        window.press("e", cx);
        window.render_frame(cx);
        assert!(
            view1
                .read(cx)
                .sidebar_state
                .workspace_store
                .waiting_sessions
                .contains_key(&key)
        );
    })
    .unwrap();
    cx.run_until_parked();

    // Window 2 sees collapsed Recents, unread_only and waiting_sessions.
    cx.update_window(handle2, |_, window, cx| {
        window.render_frame(cx);
        let v2 = view2.read(cx);
        assert!(v2.sidebar_state.recents_collapsed);
        assert!(v2.sidebar_state.workspace_store.recents_section_collapsed);
        assert!(v2.sidebar_state.unread_only);
        assert!(
            v2.sidebar_state
                .workspace_store
                .waiting_sessions
                .contains_key(&key)
        );
    })
    .unwrap();
}

/// Clicking a workspace in the workspace dropdown must run on mouse-up and must
/// never leak the release through to a chat Markdown link underneath the
/// palette, which would open the external browser (MBRU-471).
#[gpui_kit::test]
fn workspace_dropdown_row_switches_on_mouse_up_without_click_through(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        crate::external_url::take_opened_urls();
        let beta_id = view.update(cx, |v, cx| {
            v.main_surface = crate::state::MainSurface::Chat;
            let alpha = v
                .sidebar_state
                .workspace_store
                .create_workspace("Alpha", None)
                .unwrap();
            let beta = v
                .sidebar_state
                .workspace_store
                .create_workspace("Beta", None)
                .unwrap();
            let session = make_session("workspace-link-chat", AgentKind::Claude, "Link chat", false);
            v.connection.sessions = vec![session.clone()];
            let key = v.session_key_for(&session);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&key, &alpha.id);
            v.selection.selected_session = Some(session);
            // 20 messages of 4 link lines each so every palette row has painted
            // chat links underneath. Keep each markdown message under 4096 bytes
            // so TextView parses it synchronously; larger text parses
            // asynchronously and paints nothing on the first frame.
            let link_label = "should-not-open ".repeat(4);
            let link_line = format!("[{link_label}](https://example.com/should-not-open)");
            let message_text = vec![link_line.as_str(); 4].join("\n\n");
            v.history.messages = (0..20)
                .map(|i| multibot_proto::ChatMessage {
                    id: format!("workspace-link-message-{i}"),
                    role: multibot_proto::MessageRole::Assistant,
                    text: message_text.clone(),
                    ..Default::default()
                })
                .collect();
            v.sidebar_state.active_workspace_id = alpha.id.clone();
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
            cx.notify();
            beta.id
        });
        window.render_frame(cx);
        let link_bounds: Vec<_> = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|text| text.visible() && text.text().contains("should-not-open"))
            .map(|text| text.bounds())
            .collect();
        assert!(!link_bounds.is_empty(), "the chat link text is painted");

        window.click("workspace-switcher", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        let beta_row_idx = view
            .read(cx)
            .build_palette_rows("", now_unix_ms())
            .iter()
            .filter(|row| matches!(row, PaletteRow::Workspace { .. }))
            .position(|row| {
                matches!(row, PaletteRow::Workspace { name, .. } if name.as_str() == "Beta")
            })
            .expect("Beta row exists");

        let row_bounds = window.find(format!("pal-ws-{beta_row_idx}")).bounds();
        let press_point = link_bounds
            .iter()
            .find_map(|link_bounds| {
                let intersection = row_bounds.intersect(link_bounds);
                (!intersection.is_empty()).then(|| intersection.center())
            })
            .expect("the workspace row must overlap a painted chat link");
        assert!(
            row_bounds.contains(&press_point),
            "the press point {press_point:?} must sit inside the workspace row {row_bounds:?}"
        );
        assert!(
            link_bounds.iter().any(|bounds| bounds.contains(&press_point)),
            "the workspace row press point {press_point:?} must sit over the chat link behind the palette {link_bounds:?}"
        );

        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: press_point,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "pressing a workspace row must not run it or close the palette"
        );
        assert_ne!(view.read(cx).sidebar_state.active_workspace_id, beta_id);

        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: press_point,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::None,
            "releasing on the workspace row closes the palette"
        );
        assert_eq!(view.read(cx).sidebar_state.active_workspace_id, beta_id);
        assert!(
            crate::external_url::take_opened_urls().is_empty(),
            "no chat link behind the palette opens the external browser"
        );
    })
    .unwrap();
}

/// Pressing the palette backdrop must keep the palette open; releasing closes
/// it without the release reaching a chat Markdown link underneath.
#[gpui_kit::test]
fn palette_backdrop_dismisses_on_mouse_up_without_opening_chat_link(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, px};

    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        crate::external_url::take_opened_urls();
        view.update(cx, |v, cx| {
            v.main_surface = crate::state::MainSurface::Chat;
            let session = make_session("backdrop-link-chat", AgentKind::Claude, "Backdrop link chat", false);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.history.messages = vec![multibot_proto::ChatMessage {
                id: "backdrop-link-message".into(),
                role: multibot_proto::MessageRole::Assistant,
                text: "[should-not-open](https://example.com/should-not-open)".into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);

        let link_bounds = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .find(|text| text.visible() && text.text().contains("should-not-open"))
            .expect("the chat link text is painted")
            .bounds();
        let press_point = gpui_kit::point(
            link_bounds.origin.x + px(16.),
            link_bounds.origin.y + px(10.),
        );
        assert!(link_bounds.contains(&press_point));

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        let modal_bounds = window.find("palette-modal").bounds();
        assert!(
            !modal_bounds.contains(&press_point),
            "backdrop press point {press_point:?} must stay outside the palette modal {modal_bounds:?}"
        );

        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: press_point,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "pressing the backdrop must keep the palette open"
        );
        assert!(crate::external_url::take_opened_urls().is_empty());

        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: press_point,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(
            crate::external_url::take_opened_urls().is_empty(),
            "no chat link behind the palette opens the external browser"
        );
    })
    .unwrap();
}
