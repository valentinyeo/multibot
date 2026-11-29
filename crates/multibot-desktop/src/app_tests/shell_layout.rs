use super::*;

#[gpui_kit::test]
fn full_width_roundtrip_restores_btop_in_a_fresh_view(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let btop = make_session("btop", AgentKind::Shell, "BTOP", false);
    let normal = make_session("normal-width", AgentKind::Claude, "Normal", false);
    let path = std::env::temp_dir().join(format!(
        "mbru-full-width-{}-{}.json",
        std::process::id(),
        APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![btop.clone(), normal.clone()];
            v.set_sidebar_mode_synced(SidebarMode::Collapsed, cx);
            v.select_session(btop.clone(), cx);
        });
        window.render_frame(cx);
        window.press("ctrl-shift-f", cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
        view.read(cx)
            .sidebar_state
            .workspace_store
            .save_to(&path)
            .unwrap();
        view.update(cx, |v, cx| v.select_session(normal.clone(), cx));
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
    })
    .unwrap();
    let loaded = multibot_core::workspaces::WorkspaceStore::load_from(&path).unwrap();
    let rt = cx.read(|cx| view.read(cx).runtime.clone());
    let (fresh_handle, fresh) = cx.update(|cx| {
        cx.global_mut::<SharedAppStore>().workspace_store = loaded;
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    });
    cx.update_window(fresh_handle, |_, window, cx| {
        fresh.update(cx, |v, cx| v.select_session(btop.clone(), cx));
        window.render_frame(cx);
        assert_eq!(fresh.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
        assert!(fresh.read(cx).settings.shell_fullscreen);
        fresh.update(cx, |v, cx| v.select_session(normal, cx));
        assert_eq!(fresh.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
        assert!(!fresh.read(cx).settings.shell_fullscreen);
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn full_width_session_keeps_sidebar_and_sidebar_shortcut_is_independent(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let btop = make_session("btop", AgentKind::Shell, "BTOP", false);
    let normal = make_session("normal-width", AgentKind::Claude, "Normal", false);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![btop.clone(), normal.clone()];
            v.set_sidebar_mode_synced(SidebarMode::Open, cx);
            let key = v.session_key_for(&btop);
            v.sidebar_state
                .workspace_store
                .session_meta
                .entry(key)
                .or_default()
                .full_width = true;
            v.select_session(normal.clone(), cx);
            v.select_session(btop.clone(), cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Open);
        assert!(view.read(cx).settings.shell_fullscreen);
        cx.global_mut::<SharedAppStore>().settings.chat_font_size_pt = 18;
        view.update(cx, |v, cx| v.sync_from_shared_store(cx));
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Open);
        assert!(view.read(cx).settings.shell_fullscreen);
        for mode in [
            SidebarMode::Collapsed,
            SidebarMode::Hidden,
            SidebarMode::Open,
        ] {
            window.press("ctrl-shift-b", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).sidebar_state.mode, mode);
            assert_eq!(view.read(cx).settings.sidebar_mode, mode);
            assert!(view.read(cx).settings.shell_fullscreen);
        }
        window.press("ctrl-shift-f", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).settings.shell_fullscreen);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Open);
        view.update(cx, |v, cx| {
            v.set_sidebar_mode_synced(SidebarMode::Hidden, cx)
        });
        window.press("ctrl-shift-f", cx);
        assert!(view.read(cx).settings.shell_fullscreen);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Hidden);
        view.update(cx, |v, cx| v.select_session(normal, cx));
        assert!(!view.read(cx).settings.shell_fullscreen);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Hidden);
    })
    .unwrap();
}

#[gpui_kit::test]
fn server_shell_manager_recovers_and_ends_on_the_owning_host(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (mut rx_a, _) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (mut rx_b, _) = cx.update(|cx| install_test_host(cx, "host-b"));
    let mut a = make_session("same-id", AgentKind::Shell, "Btop A", false);
    a.shell_attached = Some(true);
    a.source_path = "tmux:same-id".into();
    a.last_assistant_preview = Some("btop · projects".into());
    let mut b = a.clone();
    b.title = "Btop B".into();
    b.archived = true;
    b.shell_attached = Some(false);
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.host_connections.get_mut("host-a").unwrap().sessions = vec![a.clone()];
        store.host_connections.get_mut("host-b").unwrap().sessions = vec![b.clone()];
        store.host_sessions = vec![("host-a".into(), a.clone()), ("host-b".into(), b.clone())];
        store.sessions = vec![a.clone(), b.clone()];
        store.workspace_store.dissolve_session(
            &canonical_session_key("host-b", AgentKind::Shell, "same-id"),
            now_unix_ms(),
        );
        store.bump_revision();
    });
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.sync_from_shared_store(cx));
        window.press("ctrl-k", cx);
        window.input("server shells", cx);
        window.render_frame(cx);
        window.click("pal-cmd-server-shells", cx);
        window.render_frame(cx);
        let rows = view.read(cx).build_palette_rows("", now_unix_ms());
        assert_eq!(rows.len(), 2);
        for (host, attached) in [("host-a", "Active"), ("host-b", "Background")] {
            assert!(rows.iter().any(|row| matches!(row, PaletteRow::Session { title, workspace_name, cwd, .. }
                if title.contains("same-id") && workspace_name.contains(host) && workspace_name.contains(attached)
                    && cwd.as_deref() == Some("btop · projects"))));
        }
        window.input("Btop B", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        assert_eq!(view.read(cx).selection.selected_session_host.as_deref(), Some("host-b"));
        assert!(!view.read(cx).selection.selected_session.as_ref().unwrap().archived);
        while rx_a.try_recv().is_ok() {}
        while rx_b.try_recv().is_ok() {}
        window.press("ctrl-k", cx);
        window.input("server shells", cx);
        window.render_frame(cx);
        window.click("pal-cmd-server-shells", cx);
        window.input("Btop A", cx);
        window.render_frame(cx);
        assert_eq!(window.find("pal-shell-end-0").label(), Some("End shell"));
        assert!(!gpui_kit::base::test_support::texts(window).iter().any(|text|
            text.path().contains(&gpui_kit::ElementId::from("pal-shell-end-0"))));
        window.click("pal-shell-end-0", cx);
        window.render_frame(cx);
        assert!(window.find("pal-shell-kill-confirm").visible());
        assert!(!std::iter::from_fn(|| rx_a.try_recv().ok()).any(|req| matches!(req, ClientRequest::ArchiveSession { .. })));
        window.click("pal-shell-kill-confirm", cx);
        assert!(std::iter::from_fn(|| rx_a.try_recv().ok()).any(|req| matches!(req,
            ClientRequest::ArchiveSession { session_id, kill_process: true, agent: AgentKind::Shell, source_path }
                if session_id == "same-id" && source_path == "tmux:same-id")));
        assert!(!std::iter::from_fn(|| rx_b.try_recv().ok()).any(|req| matches!(req, ClientRequest::ArchiveSession { .. })));
    }).unwrap();
}

#[gpui_kit::test]
fn daily_driver_spawned_chat_and_shell_switches_focus_the_active_input(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let first = make_session("shell-one", AgentKind::Shell, "Shell One", false);
        let second = make_session("shell-two", AgentKind::Shell, "Shell Two", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![first.clone(), second.clone()];
            v.select_session(first.clone(), cx);
        });
        window.render_frame(cx);
        for session in [second, first] {
            view.update(cx, |v, cx| v.select_session(session.clone(), cx));
            window.render_frame(cx);
            assert!(
                view.read(cx)
                    .chat_state
                    .focus_handle
                    .as_ref()
                    .unwrap()
                    .is_focused(window)
            );
            assert!(!view.read(cx).focus.pending_focus_input);
        }
        let (tx, _rx) = mpsc::unbounded_channel();
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            assert!(v.spawn_new_session(AgentKind::Claude, "/srv/app".into(), None, None, cx));
            v.handle_daemon_server_event(
                ServerEvent::SessionSpawned {
                    session: make_session("spawned-chat", AgentKind::Claude, "Spawned", false),
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .selection
                .selected_session
                .as_ref()
                .unwrap()
                .id,
            "spawned-chat"
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.input("new chat ready", cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value(),
            "new chat ready"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn shell_fullscreen_restores_on_first_frame_and_shortcut_saves_both_choices(
    cx: &mut TestAppContext,
) {
    let settings: MultibotSettings = serde_json::from_str(r#"{"shell_fullscreen":true}"#).unwrap();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            gpui_kit::point(px(0.0), px(0.0)),
            size(px(1440.0), px(900.0)),
        ))),
        ..Default::default()
    };
    let (handle, view) = open_test_view_with_settings(cx, settings, options);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let shell = make_session(
                "term-56d16ef56ce668ab2d7235d20e7ecd75",
                AgentKind::Shell,
                "Multi Bot AGY Shell",
                false,
            );
            v.connection.sessions = vec![shell.clone()];
            let key = v.session_key_for(&shell);
            v.sidebar_state
                .workspace_store
                .session_meta
                .entry(key)
                .or_default()
                .full_width = true;
            v.select_session(shell, cx);
        });
        window.render_frame(cx);
        let wide = window.find("server-shell-panel").bounds().size.width;
        assert!(
            wide > px(760.0),
            "saved full-width must apply before the first frame: {wide:?}"
        );
        assert!(view.read(cx).settings.shell_fullscreen);
        window.press("ctrl-shift-f", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).settings.shell_fullscreen);
        assert!(
            !cx.global::<SharedAppStore>()
                .workspace_store
                .session_meta
                .values()
                .any(|meta| meta.full_width)
        );
        assert_eq!(
            window.find("server-shell-panel").bounds().size.width,
            px(760.0)
        );
        window.press("ctrl-shift-f", cx);
        window.render_frame(cx);
        assert_eq!(window.find("server-shell-panel").bounds().size.width, wide);
        assert!(
            cx.global::<SharedAppStore>()
                .workspace_store
                .session_meta
                .values()
                .any(|meta| meta.full_width)
        );
        window.press("ctrl-k", cx);
        window.input("Toggle Full-Width", cx);
        window.render_frame(cx);
        window.click("pal-cmd-fullwidth", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).settings.shell_fullscreen);
        assert_eq!(
            window.find("server-shell-panel").bounds().size.width,
            px(760.0)
        );
        view.update(cx, |v, cx| {
            v.select_session(make_session("chat", AgentKind::Claude, "Chat", false), cx)
        });
        window.render_frame(cx);
        window.press("ctrl-shift-f", cx);
        assert!(view.read(cx).settings.shell_fullscreen);
    })
    .unwrap();
}

#[gpui_kit::test]
fn shell_fullscreen_defaults_to_regular_width_on_initial_load(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let shell = make_session("term-deadbeef", AgentKind::Shell, "Shell", false);
            v.connection.sessions = vec![shell.clone()];
            v.select_session(shell, cx);
        });
        window.render_frame(cx);
        assert!(!view.read(cx).settings.shell_fullscreen);
        assert!(window.find("server-shell-panel").bounds().size.width <= px(760.0));
    })
    .unwrap();
}

#[gpui_kit::test]
fn renders_dark_shell_and_toggles_gpu_settings(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.gpu_report = multibot_gpu::parse_gpu_report("MODE\tauto_integrated\nACTIVE\t00000000:00012345\t10de\t2684\t128\t0\tNVIDIA Test GPU\n");
        });
        window.render_frame(cx);
        window.click("gpu-status-card", cx);
        window.render_frame(cx);
        window.click("dev-stats-gpu-settings", cx);
        window.render_frame(cx);
        window.click("gpu-mode-software", cx);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn dissolved_shell_stays_hidden_after_reload_and_fresh_session_lists(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_test_view_with_entity(cx);
    let dir = std::env::temp_dir().join(format!(
        "multibot-shell-reload-{}-{}",
        std::process::id(),
        APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("workspaces.json");
    cx.update_window(handle, |_, window, cx| {
        let dead = make_session("dead-shell", AgentKind::Shell, "Dissolved shell", false);
        let active = make_session("live-shell", AgentKind::Shell, "Active shell", false);
        let key = canonical_session_key("VPS", AgentKind::Shell, &dead.id);
        let active_key = canonical_session_key("VPS", AgentKind::Shell, &active.id);
        let (tx, _rx) = mpsc::unbounded_channel();
        view.update(cx, |v, cx| {
            v.connection.connected_host = Some("VPS".into());
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![dead.clone(), active.clone()];
            v.sync_sessions_to_shared(cx);
            v.dissolve_session_key(&key, cx);
            v.dissolve_session_key(&key, cx);
            v.sidebar_state.workspace_store.save_to(&path).unwrap();
        });
        for app_scoped in [false, true] {
            view.update(cx, |v, cx| {
                v.clear_active_session_view(cx);
                v.connection.sessions.clear();
                v.sidebar_state.workspace_store = WorkspaceStore::load_from(&path).unwrap();
                v.sync_workspace_to_shared(cx);
                v.sync_sessions_to_shared(cx);
                // A stale, unarchived discovery response must not undo a local dissolve.
                let event = UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![dead.clone(), active.clone()],
                });
                if app_scoped {
                    let generation = cx.global::<SharedAppStore>().connection_gen;
                    assert!(MultibotView::apply_daemon_bridge_event_to_app(
                        generation, event, &v.runtime, cx
                    ));
                    v.handle_daemon_server_event_with_hint(
                        "VPS",
                        ServerEvent::Sessions {
                            sessions: vec![dead.clone(), active.clone()],
                        },
                        false,
                        cx,
                    );
                } else {
                    v.handle_bridge_event(event, cx);
                }
                assert_eq!(v.selection.selected_session.as_ref().unwrap().id, active.id);
                assert_eq!(
                    v.sidebar_state
                        .workspace_store
                        .session_lifecycle(&key, &dead, now_unix_ms()),
                    SessionLifecycle::Dissolved
                );
                assert_eq!(
                    v.sidebar_state.workspace_store.session_lifecycle(
                        &active_key,
                        &active,
                        now_unix_ms()
                    ),
                    SessionLifecycle::Active
                );
                assert_eq!(v.active_ctrl_digit_order(), vec![active_key.clone()]);
            });
            window.render_frame(cx);
            assert!(window.try_find("session-0").is_some());
            assert!(window.try_find("session-1").is_none());
        }
    })
    .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
