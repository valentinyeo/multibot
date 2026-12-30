use super::*;
use multibot_core::workspaces::{
    ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, ReorderDirection, STARRED_WORKSPACE_ID,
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
                v.sidebar_state.workspace_store.toggle_pin(key, false);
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
        assert!(!store.is_pinned(&grouped, false));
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
