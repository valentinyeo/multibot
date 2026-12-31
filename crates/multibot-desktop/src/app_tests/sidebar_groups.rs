use super::*;
use multibot_core::workspaces::{
    ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, IDLE_SESSION_CUTOFF_MS, PinScope, ReorderDirection,
    SMART_SECTION_IDLE_ID, STARRED_WORKSPACE_ID, SmartSection,
};

/// General workspace with `grouped` in a "Team" section and `loose` outside it.
fn seed(view: &Entity<MultibotView>, cx: &mut App) -> (String, String, String) {
    view.update(cx, |v, cx| {
        v.sync_from_shared_store(cx);
        let mut grouped = make_session("grouped", AgentKind::Claude, "Grouped", false);
        grouped.updated_at_ms = 10;
        let mut loose = make_session("loose", AgentKind::Claude, "Loose", false);
        loose.updated_at_ms = 20;
        v.connection.sessions = vec![grouped, loose];
        let grouped = v.session_key_for(&v.connection.sessions[0]);
        let loose = v.session_key_for(&v.connection.sessions[1]);
        v.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.into();
        let store = &mut v.sidebar_state.workspace_store;
        let group = store.create_group(DEFAULT_WORKSPACE_ID, "Team", None).id;
        store.toggle_group_for_session(&grouped, DEFAULT_WORKSPACE_ID, Some(&group), "");
        v.open_session_with_tracking(v.connection.sessions[0].clone(), false, cx);
        v.sync_sessions_to_shared(cx);
        v.sync_workspace_to_shared(cx);
        cx.notify();
        (grouped, loose, group)
    })
}

fn stored_group(view: &Entity<MultibotView>, key: &str, cx: &App) -> Option<String> {
    view.read(cx).sidebar_state.workspace_store.session_meta[key]
        .group_id
        .clone()
}

#[gpui_kit::test]
fn groups_switch_flattens_and_restores_from_settings_and_ctrl_k(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = open_test_view_with_entity(cx);
    let (grouped, loose, group) = cx
        .update_window(handle, |_, window, cx| {
            let seeded = seed(&view, cx);
            window.render_frame(cx);
            assert!(window.find("sidebar-group-0").visible());
            assert!(window.find("sidebar-recents-header").visible());
            view.update(cx, |v, cx| {
                v.update_ui.settings_path_override = Some(path.clone());
                v.settings_tab = crate::settings::SettingsTab::General;
                v.set_main_surface(MainSurface::Settings);
                cx.notify();
            });
            window.render_frame(cx);
            window.click("show-sidebar-groups", cx);
            window.render_frame(cx);
            assert!(window.try_find("sidebar-group-0").is_none());
            assert!(window.try_find("sidebar-recents-header").is_none());
            assert!(window.find("session-0").visible());
            assert!(window.find("session-1").visible());
            seeded
        })
        .unwrap();
    assert!(
        !MultibotSettings::load_from(&path)
            .unwrap()
            .show_sidebar_groups
    );
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).active_ctrl_digit_order(),
            vec![loose, grouped.clone()]
        );
        assert_eq!(stored_group(&view, &grouped, cx), Some(group));
    });

    super::tray::run_command("pal-cmd-sidebar-groups", handle, &view, cx);
    assert!(
        MultibotSettings::load_from(&path)
            .unwrap()
            .show_sidebar_groups
    );
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(
            view.read(cx).notice.as_deref(),
            Some("Show sidebar groups is on.")
        );
        assert!(window.find("sidebar-group-0").visible());
        assert!(window.find("sidebar-recents-header").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn hidden_groups_are_never_changed_by_group_commands_drops_or_reorder(cx: &mut TestAppContext) {
    const OFF: &str = "Sidebar groups are turned off in Settings.";
    let (handle, view) = open_test_view_with_entity(cx);
    let (grouped, loose, group) = cx
        .update_window(handle, |_, window, cx| {
            let seeded = seed(&view, cx);
            view.update(cx, |v, cx| {
                v.set_show_sidebar_groups(false, cx);
            });
            window.render_frame(cx);
            window.press("ctrl-g", cx);
            assert_eq!(view.read(cx).notice.as_deref(), Some(OFF));
            seeded
        })
        .unwrap();

    for id in [
        "pal-cmd-group-toggle",
        "pal-cmd-group-assign",
        "pal-cmd-group-rename",
    ] {
        cx.update(|cx| view.update(cx, |v, _| v.notice = None));
        super::tray::run_command(id, handle, &view, cx);
        cx.update(|cx| {
            let v = view.read(cx);
            assert_eq!(v.notice.as_deref(), Some(OFF), "{id}");
            assert_eq!(v.active_modal, ActiveModal::None, "{id}");
            assert!(!v.sidebar_state.workspace_store.groups[0].collapsed);
        });
    }

    cx.update_window(handle, |_, window, cx| {
        let pin = |key: &str, cx: &mut App| {
            view.update(cx, |v, cx| {
                v.sidebar_state
                    .workspace_store
                    .toggle_pin(key, PinScope::Workspace);
                v.sync_workspace_to_shared(cx);
                cx.notify();
            });
        };
        // Dropping a pinned chat on Recents only unpins it.
        pin(&grouped, cx);
        window.render_frame(cx);
        window.drag_to("sidebar-pin-0", "sidebar-recents-header", cx);
        window.render_frame(cx);
        let store = &view.read(cx).sidebar_state.workspace_store;
        assert!(!store.is_pinned(&grouped, PinScope::Workspace));
        assert_eq!(stored_group(&view, &grouped, cx), Some(group.clone()));

        // Dropping a chat that is already in Recents changes nothing.
        pin(&loose, cx);
        window.render_frame(cx);
        window.drag_to("session-0", "sidebar-recents-header", cx);
        window.render_frame(cx);
        assert_eq!(stored_group(&view, &grouped, cx), Some(group.clone()));
        pin(&loose, cx);

        view.update(cx, |v, cx| {
            assert_eq!(
                v.active_ctrl_digit_order(),
                vec![loose.clone(), grouped.clone()]
            );
            assert!(v.reorder_active_session(ReorderDirection::Up, cx));
            assert_eq!(v.active_ctrl_digit_order(), vec![grouped.clone(), loose]);
        });
        assert_eq!(stored_group(&view, &grouped, cx), Some(group.clone()));
        assert_eq!(
            view.read(cx).sidebar_state.workspace_store.groups[0].id,
            group
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn switch_to_all_command_opens_the_all_list(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        seed(&view, cx);
        window.render_frame(cx);
    })
    .unwrap();
    super::tray::run_command("pal-cmd-ws-all", handle, &view, cx);
    cx.update_window(handle, |_, window, cx| {
        let v = view.read(cx);
        assert_eq!(v.sidebar_state.active_workspace_id, ALL_WORKSPACES_ID);
        assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::All);
        assert!(window.try_find("sidebar-group-0").is_none());
        assert!(window.find("session-0").visible());
        assert!(window.find("session-1").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn alt_1_opens_all_and_the_starred_command_still_opens_starred(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        seed(&view, cx);
        window.render_frame(cx);
        window.press("alt-shift-2", cx);
        window.render_frame(cx);
        let state = &view.read(cx).sidebar_state;
        assert_eq!(state.active_workspace_id, DEFAULT_WORKSPACE_ID);
        assert_eq!(state.active_workspace_view, WorkspaceView::Frequent);

        window.press("alt-1", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.sidebar_state.active_workspace_id, ALL_WORKSPACES_ID);
        assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::All);

        let catalog = v.build_palette_command_catalog(now_unix_ms());
        let chord = |id: &str| {
            let command = catalog.iter().find(|c| c.id == id).unwrap();
            command.chord.as_str()
        };
        assert_eq!(chord("pal-cmd-ws-all"), "Alt+1");
        assert_eq!(chord("pal-cmd-ws-starred"), "");
    })
    .unwrap();

    super::tray::run_command("pal-cmd-ws-starred", handle, &view, cx);
    cx.update(|cx| {
        let state = &view.read(cx).sidebar_state;
        assert_eq!(state.active_workspace_id, STARRED_WORKSPACE_ID);
        assert_eq!(state.active_workspace_view, WorkspaceView::All);
    });
}

#[gpui_kit::test]
fn hiding_groups_in_one_window_reorders_the_other_window(cx: &mut TestAppContext) {
    let (_handle_a, view_a) = open_test_view_with_entity(cx);
    let (_handle_b, view_b) = open_test_view_with_entity(cx);
    cx.update(|cx| {
        let (grouped, loose, _) = seed(&view_b, cx);
        // Window B is already holding the grouped order on screen.
        assert_eq!(
            view_b.read(cx).active_ctrl_digit_order(),
            vec![grouped.clone(), loose.clone()]
        );
        view_a.update(cx, |v, cx| v.set_show_sidebar_groups(false, cx));
        view_b.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            assert!(!v.settings.show_sidebar_groups);
            assert_eq!(v.active_ctrl_digit_order(), vec![loose, grouped]);
        });
    });
}

/// `All` with one recent chat and one chat untouched for more than a day. Returns their keys.
fn seed_all(view: &Entity<MultibotView>, cx: &mut App) -> (String, String) {
    view.update(cx, |v, cx| {
        v.sync_from_shared_store(cx);
        let now = now_unix_ms();
        let mut recent = make_session("recent", AgentKind::Claude, "Recent", false);
        recent.updated_at_ms = now;
        let mut old = make_session("old", AgentKind::Claude, "Old", false);
        old.updated_at_ms = now - IDLE_SESSION_CUTOFF_MS - 60_000;
        v.connection.sessions = vec![recent, old];
        let recent = v.session_key_for(&v.connection.sessions[0]);
        let old = v.session_key_for(&v.connection.sessions[1]);
        v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
        v.sidebar_state.active_workspace_view = WorkspaceView::All;
        v.sync_sessions_to_shared(cx);
        v.sync_workspace_to_shared(cx);
        cx.notify();
        (recent, old)
    })
}

#[gpui_kit::test]
fn smart_sections_switch_on_from_settings_and_sync_to_other_windows(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = open_test_view_with_entity(cx);
    let (_other_handle, other) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        seed_all(&view, cx);
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(path.clone());
            v.settings_tab = crate::settings::SettingsTab::General;
            v.set_main_surface(MainSurface::Settings);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("sidebar-group-0").is_none());
        assert!(window.try_find("all-sidebar-section-unread").is_some());
        assert!(window.try_find("all-sidebar-section-proactive").is_some());
        assert!(window.try_find("all-sidebar-section-idle").is_some());
        window.click("all-sidebar-smart-sections", cx);
        window.render_frame(cx);
        assert!(window.try_find("all-sidebar-section-unread").is_some());
        assert!(window.try_find("all-sidebar-section-proactive").is_some());
        assert!(window.try_find("all-sidebar-section-idle").is_some());
        assert!(window.find("sidebar-group-0").visible());
        assert!(window.find("sidebar-group-1").visible());
        assert!(window.find("sidebar-group-0-item-0").visible());
        assert!(window.try_find("sidebar-group-1-item-0").is_none());
        assert!(window.try_find("session-0").is_none());
    })
    .unwrap();
    let saved = MultibotSettings::load_from(&path).unwrap();
    assert!(saved.all_sidebar_smart_sections);
    cx.update(|cx| {
        other.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            assert_eq!(
                v.settings.all_sidebar_smart_sections_config(),
                saved.all_sidebar_smart_sections_config()
            );
        });
    });
}

#[gpui_kit::test]
fn ctrl_k_turns_smart_sections_on_and_off(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        seed_all(&view, cx);
        window.render_frame(cx);
    })
    .unwrap();
    // (command, then master, unread, proactive, idle, notice)
    for (id, expected, notice) in [
        (
            "pal-cmd-all-smart-sections",
            [true, true, true, true],
            "Smart sections in All is on.",
        ),
        (
            "pal-cmd-smart-section-unread",
            [true, false, true, true],
            "Smart section Unread is off.",
        ),
        (
            "pal-cmd-smart-section-proactive",
            [true, false, false, true],
            "Smart section Proactive is off.",
        ),
        (
            "pal-cmd-all-smart-sections",
            [false, false, false, true],
            "Smart sections in All is off.",
        ),
        // Asking for one section while Smart sections is off turns on that section alone.
        (
            "pal-cmd-smart-section-idle",
            [true, false, false, true],
            "Smart section Idle is on.",
        ),
    ] {
        super::tray::run_command(id, handle, &view, cx);
        cx.update(|cx| {
            let v = view.read(cx);
            let config = v.settings.all_sidebar_smart_sections_config();
            assert_eq!(
                [config.enabled, config.unread, config.proactive, config.idle],
                expected,
                "{id}"
            );
            assert_eq!(v.notice.as_deref(), Some(notice), "{id}");
        });
    }
}

/// Which of Unread, Proactive and Idle are on screen, after checking the Ctrl+K labels agree.
fn shown_sections(view: &Entity<MultibotView>, cx: &App) -> [bool; 3] {
    let v = view.read(cx);
    let config = v.settings.all_sidebar_smart_sections_config();
    let catalog = v.build_palette_command_catalog(now_unix_ms());
    [
        (
            "pal-cmd-smart-section-unread",
            "Unread",
            SmartSection::Unread,
        ),
        (
            "pal-cmd-smart-section-proactive",
            "Proactive",
            SmartSection::Proactive,
        ),
        (
            "pal-cmd-smart-section-idle",
            "Idle (24h+)",
            SmartSection::Idle,
        ),
    ]
    .map(|(id, name, section)| {
        let shown = config.shows(section);
        let state = if shown { "On" } else { "Off" };
        let command = catalog.iter().find(|command| command.id == id).unwrap();
        assert_eq!(command.label, format!("Smart section: {name}: {state}"));
        shown
    })
}

#[gpui_kit::test]
fn ctrl_k_toggles_each_smart_section_on_its_own(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        seed_all(&view, cx);
        window.render_frame(cx);
        assert_eq!(shown_sections(&view, cx), [false; 3]);
    })
    .unwrap();
    // (command, then Unread, Proactive, Idle, section headers on screen)
    for (id, expected, headers) in [
        ("pal-cmd-smart-section-idle", [false, false, true], 2),
        ("pal-cmd-smart-section-proactive", [false, true, true], 2),
        ("pal-cmd-smart-section-idle", [false, true, false], 1),
        ("pal-cmd-smart-section-proactive", [false; 3], 0),
        ("pal-cmd-all-smart-sections", [true; 3], 2),
    ] {
        super::tray::run_command(id, handle, &view, cx);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(shown_sections(&view, cx), expected, "{id}");
            assert_eq!(
                view.read(cx).settings.all_sidebar_smart_sections,
                headers > 0,
                "{id}"
            );
            for index in 0..3 {
                assert_eq!(
                    window.try_find(format!("sidebar-group-{index}")).is_some(),
                    index < headers,
                    "{id} header {index}"
                );
            }
            assert_eq!(window.try_find("session-0").is_some(), headers == 0, "{id}");
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn settings_turns_on_only_the_clicked_smart_section(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        seed_all(&view, cx);
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(path.clone());
            v.settings_tab = crate::settings::SettingsTab::General;
            v.set_main_surface(MainSurface::Settings);
            cx.notify();
        });
        window.render_frame(cx);
        window.scroll(
            "all-sidebar-smart-sections",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.0), px(-2000.0))),
            cx,
        );
        window.click("all-sidebar-section-idle", cx);
        window.render_frame(cx);
        assert_eq!(shown_sections(&view, cx), [false, false, true]);
        assert!(window.find("sidebar-group-1").visible());

        window.click("all-sidebar-section-idle", cx);
        window.render_frame(cx);
        assert_eq!(shown_sections(&view, cx), [false; 3]);
        assert!(window.try_find("sidebar-group-0").is_none());
    })
    .unwrap();
    let saved = MultibotSettings::load_from(&path).unwrap();
    assert!(!saved.all_sidebar_smart_sections);
}

#[gpui_kit::test]
fn smart_headers_toggle_but_never_rename_or_take_drops(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (recent, old) = seed_all(&view, cx);
        let group = view.update(cx, |v, cx| {
            let store = &mut v.sidebar_state.workspace_store;
            let group = store.create_group(DEFAULT_WORKSPACE_ID, "Team", None).id;
            store.toggle_group_for_session(&recent, DEFAULT_WORKSPACE_ID, Some(&group), "");
            v.sync_workspace_to_shared(cx);
            v.set_all_sidebar_smart_sections(true, cx);
            group
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_ctrl_digit_order(),
            vec![recent.clone()]
        );

        // Neither a header nor a row in another section changes the saved group.
        window.drag_to("sidebar-group-0-item-0", "sidebar-group-1", cx);
        window.render_frame(cx);
        assert_eq!(stored_group(&view, &recent, cx), Some(group.clone()));

        window.click("sidebar-group-1", cx);
        window.render_frame(cx);
        assert!(window.find("sidebar-group-1-item-0").visible());
        assert!(view.read(cx).sidebar_state.group_rename.is_none());
        assert_eq!(
            view.read(cx).active_ctrl_digit_order(),
            vec![recent.clone(), old.clone()]
        );
        window.drag_to("sidebar-group-0-item-0", "sidebar-group-1-item-0", cx);
        window.render_frame(cx);
        assert_eq!(stored_group(&view, &recent, cx), Some(group));

        // The sleeping chat stays in Idle while it is open, then wakes into Active.
        window.click("sidebar-group-1-item-0", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_sidebar_item_key(), Some(old.clone()));
        assert!(window.find("sidebar-group-1-item-0").visible());
        assert_eq!(shown_in(&view, &old, cx), ("Idle".into(), false));
        window.click("sidebar-group-0-item-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("sidebar-group-1").is_none());
        let mut order = view.read(cx).active_ctrl_digit_order();
        order.sort();
        let mut both = vec![recent, old];
        both.sort();
        assert_eq!(order, both);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_pin_in_all_stays_above_smart_sections_from_ctrl_k_and_right_click(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (recent, old) = cx
        .update_window(handle, |_, window, cx| {
            let keys = seed_all(&view, cx);
            view.update(cx, |v, cx| {
                v.set_all_sidebar_smart_sections(true, cx);
                v.selection.selected_session = Some(v.connection.sessions[1].clone());
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("sidebar-pinned-header").is_none());
            keys
        })
        .unwrap();

    super::tray::run_command("pal-cmd-pin", handle, &view, cx);
    cx.update_window(handle, |_, window, cx| {
        let assert_on_top = |window: &gpui_kit::Window, cx: &App| {
            let pin = window.find("sidebar-pin-0");
            assert!(pin.visible());
            assert!(pin.bounds().bottom() <= window.find("sidebar-group-0").bounds().top());
            assert!(window.try_find("sidebar-group-1").is_none());
            assert!(window.try_find("sidebar-recents-header").is_none());
            let v = view.read(cx);
            let layout = v.sidebar_layout(now_unix_ms());
            assert_eq!(layout.pinned_tiles.len(), 1);
            assert!(!layout.pinned_tiles[0].idle_sleeping);
            assert_eq!(layout.flat_display_order, vec![old.clone(), recent.clone()]);
            assert_eq!(layout.ctrl_digit_order, vec![old.clone(), recent.clone()]);
            let store = &v.sidebar_state.workspace_store;
            assert!(store.is_pinned(&old, PinScope::All));
            assert!(!store.is_pinned(&old, PinScope::Workspace));
        };
        assert_on_top(window, cx);

        // The same chat turning proactive does not move it.
        view.update(cx, |v, cx| {
            v.connection.sessions[1].proactive = Some(multibot_proto::ProactiveConfig {
                enabled: true,
                interval_mins: 60,
                goal: String::new(),
                last_run_ms: None,
                next_run_ms: None,
            });
            v.sync_sessions_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert_on_top(window, cx);

        let toggle = |row: &'static str, window: &mut gpui_kit::Window, cx: &mut App| {
            window.right_click(row, cx);
            window.render_frame(cx);
            window.input("pin", cx);
            window.render_frame(cx);
            window.click("pal-cmd-pin", cx);
            window.render_frame(cx);
        };
        toggle("sidebar-pin-0", window, cx);
        assert!(window.try_find("sidebar-pinned-header").is_none());
        assert!(window.find("sidebar-group-1").visible());

        toggle("sidebar-group-0-item-0", window, cx);
        assert!(window.find("sidebar-pin-0").visible());
        let store = &view.read(cx).sidebar_state.workspace_store;
        assert!(store.is_pinned(&recent, PinScope::All));
        assert!(!store.is_pinned(&old, PinScope::All));
    })
    .unwrap();
}

/// The section a chat's row is in, and whether the row shows its blue dot.
fn shown_in(view: &Entity<MultibotView>, key: &str, cx: &App) -> (String, bool) {
    view.read(cx)
        .sidebar_layout(now_unix_ms())
        .groups
        .iter()
        .find_map(|group| {
            let row = group.items.iter().find(|row| row.session_key == key)?;
            Some((group.group.name.clone(), row.unread))
        })
        .unwrap()
}

/// A new reply lands in session `index`, also when that chat is open.
fn receive_reply(view: &Entity<MultibotView>, index: usize, id: &str, cx: &mut App) {
    view.update(cx, |v, cx| {
        let session = &mut v.connection.sessions[index];
        session.needs_attention = true;
        session.last_assistant_id = Some(id.into());
        session.last_assistant_ms = Some(now_unix_ms());
        let session = session.clone();
        if let Some(open) = v.selection.selected_session.as_mut()
            && open.id == session.id
        {
            *open = session;
        }
        v.sync_sessions_to_shared(cx);
        cx.notify();
    });
}

fn open_chat(view: &Entity<MultibotView>, key: &str, cx: &mut App) {
    view.update(cx, |v, cx| v.open_session_key_with_tracking(key, false, cx));
}

#[gpui_kit::test]
fn an_opened_unread_chat_stays_in_unread_until_another_chat_opens(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (recent, old) = seed_all(&view, cx);
        view.update(cx, |v, cx| v.set_all_sidebar_smart_sections(true, cx));
        for way in ["click", "ctrl-1"] {
            open_chat(&view, &old, cx);
            receive_reply(&view, 0, way, cx);
            window.render_frame(cx);
            assert_eq!(shown_in(&view, &recent, cx), ("Unread".into(), true));

            if way == "click" {
                window.click("sidebar-group-0-item-0", cx);
            } else {
                window.press(way, cx);
            }
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).active_sidebar_item_key(),
                Some(recent.clone()),
                "{way}"
            );
            assert_eq!(
                shown_in(&view, &recent, cx),
                ("Unread".into(), false),
                "{way}"
            );

            open_chat(&view, &old, cx);
            assert_eq!(
                shown_in(&view, &recent, cx),
                ("Active".into(), false),
                "{way}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_a_pin_out_of_all_keeps_its_workspace_group_and_pin(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (recent, _) = seed_all(&view, cx);
        let group = view.update(cx, |v, cx| {
            let store = &mut v.sidebar_state.workspace_store;
            let group = store.create_group(DEFAULT_WORKSPACE_ID, "Team", None).id;
            store.toggle_group_for_session(&recent, DEFAULT_WORKSPACE_ID, Some(&group), "");
            store.toggle_pin(&recent, PinScope::Workspace);
            store.toggle_pin(&recent, PinScope::All);
            v.sync_workspace_to_shared(cx);
            cx.notify();
            group
        });
        window.render_frame(cx);
        window.drag_to("sidebar-pin-0", "sidebar-recents-header", cx);
        window.render_frame(cx);
        assert!(window.try_find("sidebar-pinned-header").is_none());
        let store = &view.read(cx).sidebar_state.workspace_store;
        assert!(!store.is_pinned(&recent, PinScope::All));
        assert!(store.is_pinned(&recent, PinScope::Workspace));
        assert_eq!(stored_group(&view, &recent, cx), Some(group));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_chat_opened_from_collapsed_idle_shows_up_in_active(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        let (_, old) = seed_all(&view, cx);
        view.update(cx, |v, cx| v.set_all_sidebar_smart_sections(true, cx));
        assert_eq!(shown_in(&view, &old, cx), ("Idle".into(), false));
        open_chat(&view, &old, cx);
        assert_eq!(shown_in(&view, &old, cx), ("Active".into(), false));
    })
    .unwrap();
}

#[gpui_kit::test]
fn focusing_the_window_reads_the_open_chat_without_moving_it(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        let (recent, old) = seed_all(&view, cx);
        view.update(cx, |v, cx| {
            v.set_all_sidebar_smart_sections(true, cx);
            v.sidebar_state
                .workspace_store
                .toggle_smart_section_collapsed(SMART_SECTION_IDLE_ID);
            v.sync_workspace_to_shared(cx);
        });
        for (index, open, other, section) in
            [(1, &old, &recent, "Idle"), (0, &recent, &old, "Active")]
        {
            open_chat(&view, open, cx);
            assert_eq!(shown_in(&view, open, cx), (section.into(), false));
            view.update(cx, |v, cx| v.window_activation_changed(false, cx));
            receive_reply(&view, index, "while-away", cx);
            assert_eq!(shown_in(&view, open, cx), ("Unread".into(), true));

            view.update(cx, |v, cx| v.window_activation_changed(true, cx));
            assert_eq!(shown_in(&view, open, cx), ("Unread".into(), false));
            open_chat(&view, other, cx);
            assert_eq!(shown_in(&view, open, cx), ("Active".into(), false));
        }
    })
    .unwrap();
}
