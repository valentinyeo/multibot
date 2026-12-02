//! MBRU-327: Settings -> Workspaces drag list and live inspector.
use super::*;
use crate::settings::SettingsTab;
use crate::state::MainSurface;
use multibot_core::workspaces::{DEFAULT_WORKSPACE_ID, WorkspaceAssignmentSource};

fn open_settings_workspaces(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    window.render_frame(cx);
    window.press("ctrl-,", cx);
    window.render_frame(cx);
    window.click("settings-tab-workspaces", cx);
    window.render_frame(cx);
}

fn real_names(view: &Entity<MultibotView>, cx: &gpui_kit::App) -> Vec<String> {
    view.read(cx)
        .sidebar_state
        .workspace_store
        .real_workspaces()
        .iter()
        .map(|w| w.name.clone())
        .collect()
}

fn create_workspaces<const N: usize>(
    view: &Entity<MultibotView>,
    names: [&str; N],
    cx: &mut gpui_kit::App,
) -> [String; N] {
    view.update(cx, |v, _| {
        names.map(|name| {
            v.sidebar_state
                .workspace_store
                .create_workspace(name, None)
                .unwrap()
                .id
        })
    })
}

/// Input events reach their subscribers only when the window update ends, so Enter
/// goes in its own update and the test waits for it to land.
fn submit_input(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
    pick: fn(&MultibotView) -> Entity<InputState>,
    text: &str,
) {
    cx.update_window(handle, |_, window, cx| {
        let input = pick(view.read(cx));
        input.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx);
            state.focus(window, cx);
        });
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn name_input(v: &MultibotView) -> Entity<InputState> {
    v.settings_workspaces.name_input.clone()
}

fn folder_input(v: &MultibotView) -> Entity<InputState> {
    v.settings_workspaces.folder_input.clone()
}

#[gpui_kit::test]
fn settings_new_workspace_is_created_selected_and_renamed_inline(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let id = cx
        .update_window(handle, |_, window, cx| {
            open_settings_workspaces(window, cx);
            assert!(window.try_find("settings-ws-list").is_some());
            assert!(window.try_find("settings-ws-inspector").is_some());

            window.click("settings-new-workspace", cx);
            window.render_frame(cx);
            let (id, name) = {
                let store = &view.read(cx).sidebar_state.workspace_store;
                let ws = store.real_workspaces().last().copied().unwrap().clone();
                assert_eq!(store.real_workspaces().len(), 1);
                (ws.id, ws.name)
            };
            let v = view.read(cx);
            assert_eq!(v.main_surface, MainSurface::Settings);
            assert_eq!(v.settings_tab, SettingsTab::Workspaces);
            assert_eq!(v.settings_workspaces.selected.as_deref(), Some(id.as_str()));
            let input = v.settings_workspaces.name_input.read(cx);
            assert_eq!(input.value().as_ref(), name);
            assert!(input.focus_handle(cx).is_focused(window));
            assert!(window.try_find(format!("settings-ws-row-{id}")).is_some());
            id
        })
        .unwrap();
    let saved = |cx: &mut TestAppContext| {
        view.read_with(cx, |v, _| {
            v.sidebar_state
                .workspace_store
                .workspace_by_id(&id)
                .unwrap()
                .name
                .clone()
        })
    };

    // Enter commits the new name to the workspace store.
    submit_input(cx, handle, &view, name_input, "Research");
    assert_eq!(saved(cx), "Research");

    // A blank name is refused and the field shows the saved name again.
    submit_input(cx, handle, &view, name_input, "   ");
    assert_eq!(saved(cx), "Research");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let v = view.read(cx);
        assert!(v.notice.is_some());
        assert_eq!(
            v.settings_workspaces.name_input.read(cx).value().as_ref(),
            "Research"
        );
        assert_eq!(v.main_surface, MainSurface::Settings);
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_workspaces_reorder_by_drag_and_alt_arrows_keeps_general_fixed(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let [alpha, beta, gamma] = create_workspaces(&view, ["Alpha", "Beta", "Gamma"], cx);
        let general_slot = |cx: &gpui_kit::App| {
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspaces
                .iter()
                .position(|w| w.id == DEFAULT_WORKSPACE_ID)
        };
        let general_before = general_slot(cx);
        open_settings_workspaces(window, cx);
        assert!(window.try_find("settings-ws-catch-all").is_some());
        assert!(window.try_find(format!("settings-ws-more-{DEFAULT_WORKSPACE_ID}")).is_none());

        // Dropping a row on another takes that row's slot.
        window.drag_to(
            format!("settings-ws-row-{alpha}"),
            format!("settings-ws-row-{gamma}"),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(real_names(&view, cx), vec!["Beta", "Gamma", "Alpha"]);
        // The shared store, which other windows and sync read, has the same order.
        let shared: Vec<String> = cx
            .global::<SharedAppStore>()
            .workspace_store
            .real_workspaces()
            .iter()
            .map(|w| w.name.clone())
            .collect();
        assert_eq!(shared, vec!["Beta", "Gamma", "Alpha"]);

        window.drag_to(
            format!("settings-ws-row-{alpha}"),
            format!("settings-ws-row-{beta}"),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(real_names(&view, cx), vec!["Alpha", "Beta", "Gamma"]);

        // Alt+Down / Alt+Up move the selected row and stop at the edges.
        window.click(format!("settings-ws-row-{beta}"), cx);
        window.render_frame(cx);
        window.press("alt-down", cx);
        window.render_frame(cx);
        assert_eq!(real_names(&view, cx), vec!["Alpha", "Gamma", "Beta"]);
        window.press("alt-down", cx);
        window.render_frame(cx);
        assert_eq!(real_names(&view, cx), vec!["Alpha", "Gamma", "Beta"]);
        window.press("alt-up", cx);
        window.render_frame(cx);
        assert_eq!(real_names(&view, cx), vec!["Alpha", "Beta", "Gamma"]);

        // General never moves and is never offered for reordering.
        assert_eq!(general_slot(cx), general_before);
        view.update(cx, |v, _| {
            assert!(
                v.sidebar_state
                    .workspace_store
                    .move_workspace_to(DEFAULT_WORKSPACE_ID, 0)
                    .is_err()
            );
        });
        window.click("settings-ws-catch-all", cx);
        window.render_frame(cx);
        window.press("alt-up", cx);
        window.render_frame(cx);
        assert_eq!(real_names(&view, cx), vec!["Alpha", "Beta", "Gamma"]);
        assert_eq!(general_slot(cx), general_before);
        assert!(window.try_find("settings-ws-general-card").is_some());
        assert!(window.try_find("settings-ws-name").is_none());
        assert!(window.try_find("settings-ws-archive").is_none());
        assert!(window.try_find("settings-ws-delete").is_none());
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_inspector_edits_folders_archives_restores_and_confirms_delete(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let folders_of = |view: &Entity<MultibotView>, id: &str, cx: &gpui_kit::App| {
        view.read(cx)
            .sidebar_state
            .workspace_store
            .workspace_by_id(id)
            .map(|w| w.folders.iter().map(|f| f.path.clone()).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let alpha = cx
        .update_window(handle, |_, window, cx| {
            let [alpha, _beta] = create_workspaces(&view, ["Alpha", "Beta"], cx);
            open_settings_workspaces(window, cx);
            window.click(format!("settings-ws-row-{alpha}"), cx);
            window.render_frame(cx);

            // Add a folder with the button.
            view.update(cx, |v, cx| {
                v.settings_workspaces
                    .folder_input
                    .update(cx, |state, cx| state.set_value("/srv/alpha", window, cx));
            });
            window.click("settings-ws-add-folder", cx);
            window.render_frame(cx);
            assert_eq!(folders_of(&view, &alpha, cx), vec!["/srv/alpha"]);
            assert!(window.try_find("settings-ws-folder-0").is_some());
            assert!(
                view.read(cx)
                    .settings_workspaces
                    .folder_input
                    .read(cx)
                    .value()
                    .is_empty()
            );
            alpha
        })
        .unwrap();

    // Add a folder with Enter.
    submit_input(cx, handle, &view, folder_input, "/srv/alpha-docs");
    cx.update_window(handle, |_, window, cx| {
        let folders = |cx: &gpui_kit::App| folders_of(&view, &alpha, cx);
        let archived = |cx: &gpui_kit::App| {
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&alpha)
                .map(|w| w.archived)
        };
        window.render_frame(cx);
        assert_eq!(folders(cx), vec!["/srv/alpha", "/srv/alpha-docs"]);
        window.click("settings-ws-folder-remove-0", cx);
        window.render_frame(cx);
        assert_eq!(folders(cx), vec!["/srv/alpha-docs"]);

        // Archive moves the row to Archived; Restore brings it back and selects it.
        window.click("settings-ws-archive", cx);
        window.render_frame(cx);
        assert_eq!(archived(cx), Some(true));
        assert!(window.try_find(format!("settings-ws-row-{alpha}")).is_none());
        assert!(window.try_find(format!("settings-ws-archived-{alpha}")).is_some());
        window.click(format!("settings-ws-restore-{alpha}"), cx);
        window.render_frame(cx);
        assert_eq!(archived(cx), Some(false));
        assert_eq!(
            view.read(cx).settings_workspaces.selected.as_deref(),
            Some(alpha.as_str())
        );
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);

        // Delete needs a second click; Cancel backs out.
        window.click("settings-ws-delete", cx);
        window.render_frame(cx);
        assert_eq!(archived(cx), Some(false));
        assert!(window.try_find("settings-ws-delete-confirm").is_some());
        window.click("settings-ws-delete-cancel", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-ws-delete-confirm").is_none());
        assert_eq!(archived(cx), Some(false));
        window.click("settings-ws-delete", cx);
        window.render_frame(cx);
        window.click("settings-ws-delete-confirm", cx);
        window.render_frame(cx);
        assert_eq!(archived(cx), None);
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(DEFAULT_WORKSPACE_ID)
                .is_some()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_confirm_delete_moves_imported_chats_to_general_and_keeps_them_on_refresh(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        for name in ["Other", "Project"] {
            let mut session = make_session(name, AgentKind::Claude, "Imported chat", false);
            session.workspace = Some(name.into());
            let key = canonical_session_key("vps", session.agent, &session.id);
            let workspace_id = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.connected_host = Some("vps".into());
                v.sync_workspace_to_shared(cx);
                v.handle_bridge_event(
                    UiBridgeEvent::Server(ServerEvent::Sessions {
                        sessions: vec![session.clone()],
                    }),
                    cx,
                );
                let store = &mut v.sidebar_state.workspace_store;
                let id = store.effective_workspace_id(&key);
                store.create_workspace("Keep", None).unwrap();
                if name == "Other" {
                    store.workspaces.retain(|w| w.id != DEFAULT_WORKSPACE_ID);
                } else {
                    store
                        .workspaces
                        .iter_mut()
                        .find(|w| w.id == DEFAULT_WORKSPACE_ID)
                        .unwrap()
                        .archived = true;
                }
                v.sidebar_state.active_workspace_id = id.clone();
                v.sync_workspace_to_shared(cx);
                id
            });
            window.render_frame(cx);
            if view.read(cx).main_surface != MainSurface::Settings {
                open_settings_workspaces(window, cx);
            }
            window.click(format!("settings-ws-row-{workspace_id}"), cx);
            window.render_frame(cx);
            window.click("settings-ws-delete", cx);
            window.render_frame(cx);
            assert!(
                view.read(cx)
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&workspace_id)
                    .is_some()
            );
            window.click("settings-ws-delete-confirm", cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find(format!("settings-ws-row-{workspace_id}"))
                    .is_none()
            );
            assert_eq!(
                view.read(cx)
                    .selection
                    .selected_session
                    .as_ref()
                    .map(|s| s.id.as_str()),
                Some(session.id.as_str())
            );
            assert_eq!(
                view.read(cx).sidebar_state.active_workspace_id,
                DEFAULT_WORKSPACE_ID
            );

            // Both desktop refresh paths still receive the stale server workspace.
            view.update(cx, |v, cx| {
                let assert_moved = |store: &WorkspaceStore| {
                    assert!(store.workspace_by_id(&workspace_id).is_none());
                    assert!(store.workspaces.iter().all(|w| w.name != name));
                    let general = store.workspace_by_id(DEFAULT_WORKSPACE_ID).unwrap();
                    assert!(!general.archived);
                    assert!(!general.snoozed);
                    assert_eq!(store.effective_workspace_id(&key), DEFAULT_WORKSPACE_ID);
                    assert_eq!(
                        store.session_meta[&key].workspace_source,
                        WorkspaceAssignmentSource::Manual
                    );
                };
                assert_moved(&v.sidebar_state.workspace_store);
                assert_moved(&cx.global::<SharedAppStore>().workspace_store);
                v.handle_bridge_event(
                    UiBridgeEvent::Server(ServerEvent::Sessions {
                        sessions: vec![session.clone()],
                    }),
                    cx,
                );
                assert_moved(&v.sidebar_state.workspace_store);
                let connection_gen = cx.global::<SharedAppStore>().connection_gen;
                assert!(MultibotView::apply_daemon_bridge_event_to_app(
                    connection_gen,
                    UiBridgeEvent::Server(ServerEvent::Sessions {
                        sessions: vec![session.clone()]
                    }),
                    &v.runtime,
                    cx,
                ));
                v.sync_from_shared_store(cx);
                assert_moved(&v.sidebar_state.workspace_store);
                assert_moved(&cx.global::<SharedAppStore>().workspace_store);
            });
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_workspace_row_menu_archives_deletes_renames_and_opens(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let [alpha, beta, gamma] = create_workspaces(&view, ["Alpha", "Beta", "Gamma"], cx);
        let store_has = |id: &str, cx: &gpui_kit::App| {
            view.read(cx)
                .sidebar_state
                .workspace_store
                .real_workspaces()
                .iter()
                .any(|w| w.id == id)
        };
        open_settings_workspaces(window, cx);

        window.click(format!("settings-ws-more-{beta}"), cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-ws-menu-popover").is_some());
        assert_eq!(
            view.read(cx).settings_workspaces.selected.as_deref(),
            Some(beta.as_str())
        );
        window.click("settings-ws-menu-archive", cx);
        window.render_frame(cx);
        assert!(!store_has(&beta, cx));
        assert!(window.try_find("settings-ws-menu-popover").is_none());

        // Right-click opens the same menu; Delete asks once more before deleting.
        window.right_click(format!("settings-ws-row-{gamma}"), cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-ws-menu-popover").is_some());
        window.click("settings-ws-menu-delete", cx);
        window.render_frame(cx);
        assert!(store_has(&gamma, cx));
        window.click("settings-ws-menu-delete-confirm", cx);
        window.render_frame(cx);
        assert!(!store_has(&gamma, cx));
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&gamma)
                .is_none()
        );

        // Rename selects the row and puts the cursor in the inspector's Name field.
        window.click(format!("settings-ws-more-{alpha}"), cx);
        window.render_frame(cx);
        window.click("settings-ws-menu-rename", cx);
        window.render_frame(cx);
        {
            let v = view.read(cx);
            assert_eq!(v.settings_workspaces.selected.as_deref(), Some(alpha.as_str()));
            let input = v.settings_workspaces.name_input.read(cx);
            assert!(input.focus_handle(cx).is_focused(window));
            assert_eq!(input.value().as_ref(), "Alpha");
        }

        // Open switches to the workspace and closes Settings.
        window.click(format!("settings-ws-more-{alpha}"), cx);
        window.render_frame(cx);
        window.click("settings-ws-menu-open", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.main_surface, MainSurface::Chat);
        assert_eq!(v.sidebar_state.active_workspace_id, alpha);
    })
    .unwrap();
}
