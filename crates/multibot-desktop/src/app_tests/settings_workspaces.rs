//! MBRU-327: Settings -> Workspaces drag list and live inspector.
use super::*;
use crate::settings::SettingsTab;
use crate::settings::workspaces::{WORKSPACE_MENU_MAX_HEIGHT, should_open_workspace_menu_upward};
use crate::state::MainSurface;
use multibot_core::browser_pane::BrowserProfileSpec;
use multibot_core::workspaces::{
    ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, FREQUENT_SPLIT_ID, InboxSplit, PROACTIVE_WORKSPACE_ID,
    STARRED_WORKSPACE_ID,
    Workspace, WorkspaceAssignmentSource, WorkspaceView,
};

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

/// The ZigShell import pushes legacy workspaces as-is, including reserved names such as
/// `Other` that `create_workspace` rejects. A server hint then only routes a chat into a
/// workspace that already exists, so a test that needs one seeds it here.
fn push_imported_workspace(store: &mut WorkspaceStore, name: &str) -> String {
    let id = format!("ws-{}", name.to_ascii_lowercase());
    let position = store.workspaces.len();
    store.workspaces.push(Workspace {
        id: id.clone(),
        name: name.to_string(),
        position,
        ..Default::default()
    });
    id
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

/// The unified order Settings shows: every system view and workspace, off ones included.
fn order(view: &Entity<MultibotView>, cx: &gpui_kit::App) -> Vec<String> {
    view.read(cx)
        .sidebar_state
        .workspace_store
        .ordered_workspace_entries(now_unix_ms(), true)
        .into_iter()
        .map(|entry| entry.id)
        .collect()
}

/// The order ids behind the Inbox split bar, before empty splits drop out.
fn split_order(view: &Entity<MultibotView>, cx: &gpui_kit::App) -> Vec<String> {
    let v = view.read(cx);
    v.sidebar_state
        .workspace_store
        .lifecycle_inbox_splits(v.inbox_state.lifecycle, now_unix_ms())
        .into_iter()
        .map(|split| split_id(&split))
        .collect()
}

fn split_id(split: &InboxSplit) -> String {
    match split {
        InboxSplit::Frequent => FREQUENT_SPLIT_ID.to_string(),
        InboxSplit::All => ALL_WORKSPACES_ID.to_string(),
        InboxSplit::Favorites => STARRED_WORKSPACE_ID.to_string(),
        InboxSplit::Proactive => PROACTIVE_WORKSPACE_ID.to_string(),
        InboxSplit::Workspace(id) => id.clone(),
    }
}

/// The order ids behind the Sidebar workspace switcher rows.
fn switcher_order(
    view: &Entity<MultibotView>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> Vec<String> {
    view.update(cx, |v, cx| v.open_workspace_switcher(window, cx));
    window.render_frame(cx);
    let ids = view
        .read(cx)
        .build_palette_rows("", now_unix_ms())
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
            other => panic!("workspace switcher contains {other:?}"),
        })
        .collect();
    window.press("escape", cx);
    window.render_frame(cx);
    ids
}

fn row(id: &str) -> String {
    format!("settings-ws-row-{id}")
}

#[gpui_kit::test]
fn settings_workspaces_reorder_every_entry_by_drag_and_alt_arrows(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let [alpha, beta, gamma] = create_workspaces(&view, ["Alpha", "Beta", "Gamma"], cx);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![
                make_session("first", AgentKind::Claude, "First", false),
                make_session("second", AgentKind::Codex, "Second", false),
            ];
            let first = v.session_key_for(&v.connection.sessions[0]);
            let second = v.session_key_for(&v.connection.sessions[1]);
            let store = &mut v.sidebar_state.workspace_store;
            store.assign_session_workspace(&first, &alpha);
            store.toggle_favorite(&second);
            cx.notify();
        });
        open_settings_workspaces(window, cx);
        for id in [FREQUENT_SPLIT_ID, ALL_WORKSPACES_ID, STARRED_WORKSPACE_ID, PROACTIVE_WORKSPACE_ID, DEFAULT_WORKSPACE_ID] {
            assert!(window.try_find(row(id)).is_some(), "{id} has a row");
            assert!(window.try_find(format!("settings-ws-more-{id}")).is_none());
        }
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(
            order(&view, cx),
            ids(&[FREQUENT_SPLIT_ID, ALL_WORKSPACES_ID, STARRED_WORKSPACE_ID, PROACTIVE_WORKSPACE_ID, alpha.as_str(), beta.as_str(), gamma.as_str(), DEFAULT_WORKSPACE_ID])
        );

        // Dropping a row on another takes that row's slot.
        window.drag_to(row(&alpha), row(&gamma), cx);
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

        // System views and General move the same way.
        window.drag_to(row(ALL_WORKSPACES_ID), row(FREQUENT_SPLIT_ID), cx);
        window.render_frame(cx);
        window.drag_to(row(DEFAULT_WORKSPACE_ID), row(&beta), cx);
        window.render_frame(cx);
        let dragged = ids(&[ALL_WORKSPACES_ID, FREQUENT_SPLIT_ID, STARRED_WORKSPACE_ID, PROACTIVE_WORKSPACE_ID, DEFAULT_WORKSPACE_ID, beta.as_str(), gamma.as_str(), alpha.as_str()]);
        assert_eq!(order(&view, cx), dragged);

        // Alt+Up / Alt+Down move the selected row and stop at the edges.
        window.click(row(STARRED_WORKSPACE_ID), cx);
        window.render_frame(cx);
        for _ in 0..3 {
            window.press("alt-up", cx);
            window.render_frame(cx);
        }
        let expected = ids(&[STARRED_WORKSPACE_ID, ALL_WORKSPACES_ID, FREQUENT_SPLIT_ID, PROACTIVE_WORKSPACE_ID, DEFAULT_WORKSPACE_ID, beta.as_str(), gamma.as_str(), alpha.as_str()]);
        assert_eq!(order(&view, cx), expected);
        window.click(row(&gamma), cx);
        window.render_frame(cx);
        window.press("alt-down", cx);
        window.render_frame(cx);
        window.press("alt-down", cx);
        window.render_frame(cx);
        let expected = ids(&[STARRED_WORKSPACE_ID, ALL_WORKSPACES_ID, FREQUENT_SPLIT_ID, PROACTIVE_WORKSPACE_ID, DEFAULT_WORKSPACE_ID, beta.as_str(), alpha.as_str(), gamma.as_str()]);
        assert_eq!(order(&view, cx), expected);

        // The Inbox split bar and the Sidebar workspace switcher follow the same order.
        assert_eq!(split_order(&view, cx), expected);
        let shown: Vec<String> = view
            .read(cx)
            .inbox_visible_splits(now_unix_ms())
            .iter()
            .map(split_id)
            .collect();
        assert!(shown.contains(&ALL_WORKSPACES_ID.to_string()));
        let mut in_order = expected.iter().filter(|id| shown.contains(id));
        assert!(shown.iter().all(|id| in_order.next() == Some(id)), "{shown:?}");
        assert_eq!(switcher_order(&view, window, cx), expected);

        // System views keep their protections.
        window.click(row(DEFAULT_WORKSPACE_ID), cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-ws-general-card").is_some());
        assert!(window.try_find("settings-ws-name").is_none());
        assert!(window.try_find("settings-ws-archive").is_none());
        assert!(window.try_find("settings-ws-delete").is_none());
        view.update(cx, |v, _| {
            let store = &mut v.sidebar_state.workspace_store;
            assert!(store.rename_workspace(DEFAULT_WORKSPACE_ID, "Mine").is_err());
            assert!(store.delete_workspace(DEFAULT_WORKSPACE_ID, None).is_err());
            assert!(store.delete_workspace(ALL_WORKSPACES_ID, None).is_err());
        });
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_turns_a_system_view_off_and_on_across_inbox_and_switcher(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.to_string();
            v.sidebar_state.active_workspace_view = WorkspaceView::Frequent;
            v.inbox_state.active_split = InboxSplit::Frequent;
        });
        open_settings_workspaces(window, cx);
        window.click(row(FREQUENT_SPLIT_ID), cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-ws-system-card").is_some());
        assert!(window.try_find("settings-ws-name").is_none());
        assert!(window.try_find("settings-ws-archive").is_none());
        assert!(window.try_find("settings-ws-delete").is_none());
        assert!(window.try_find(format!("settings-ws-tag-{FREQUENT_SPLIT_ID}")).is_none());

        window.click("settings-ws-system-toggle", cx);
        window.render_frame(cx);
        let frequent = FREQUENT_SPLIT_ID.to_string();
        {
            let v = view.read(cx);
            assert!(!v.sidebar_state.workspace_store.inbox_settings.frequent);
            assert!(!cx.global::<SharedAppStore>().workspace_store.inbox_settings.frequent);
            // The sidebar and the Inbox leave the view that just turned off.
            assert_eq!(v.sidebar_state.active_workspace_id, ALL_WORKSPACES_ID);
            assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::All);
            assert_ne!(v.inbox_state.active_split, InboxSplit::Frequent);
            assert_eq!(v.main_surface, MainSurface::Settings);
        }
        assert!(!split_order(&view, cx).contains(&frequent));
        assert!(window.try_find(format!("settings-ws-tag-{FREQUENT_SPLIT_ID}")).is_some());
        // Still listed in Settings, in its slot, so it is easy to turn back on.
        assert_eq!(order(&view, cx)[0], frequent);
        assert!(!switcher_order(&view, window, cx).contains(&frequent));

        window.click(row(FREQUENT_SPLIT_ID), cx);
        window.render_frame(cx);
        window.click("settings-ws-system-toggle", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.workspace_store.inbox_settings.frequent);
        assert_eq!(split_order(&view, cx)[0], frequent);
        assert_eq!(switcher_order(&view, window, cx)[0], frequent);
        assert!(window.try_find(format!("settings-ws-tag-{FREQUENT_SPLIT_ID}")).is_none());

        // Open shows the view in the sidebar and leaves Settings.
        window.click(row(STARRED_WORKSPACE_ID), cx);
        window.render_frame(cx);
        window.click("settings-ws-open", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.main_surface, MainSurface::Chat);
        assert_eq!(v.sidebar_state.active_workspace_id, ALL_WORKSPACES_ID);
        assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::Favorites);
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
                let imported = push_imported_workspace(&mut v.sidebar_state.workspace_store, name);
                v.sync_workspace_to_shared(cx);
                v.handle_bridge_event(
                    UiBridgeEvent::Server(ServerEvent::Sessions {
                        sessions: vec![session.clone()],
                    }),
                    cx,
                );
                let store = &mut v.sidebar_state.workspace_store;
                let id = store.effective_workspace_id(&key);
                assert_eq!(id, imported, "the server hint must reuse the imported workspace");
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

/// MBRU-347: row counts match the sidebar, so Done, Hibernated, Dissolved and
/// snoozed-workspace chats count as zero.
#[gpui_kit::test]
fn settings_workspace_counts_only_active_chats_like_the_sidebar(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let [alpha, empty_live, sleepy] =
            create_workspaces(&view, ["Alpha", "EmptyLive", "Sleepy"], cx);
        view.update(cx, |v, cx| {
            let now = now_unix_ms();
            let seeds = [
                (&alpha, "active"),
                (&alpha, "done"),
                (&alpha, "hibernated"),
                (&alpha, "dissolved"),
                (&empty_live, "done"),
                (&empty_live, "hibernated"),
                (&sleepy, "active"),
            ];
            for (i, (workspace_id, state)) in seeds.into_iter().enumerate() {
                let mut session =
                    make_session(&format!("count-{i}"), AgentKind::Claude, state, false);
                let key = v.session_key_for(&session);
                let store = &mut v.sidebar_state.workspace_store;
                store.assign_session_workspace(&key, workspace_id);
                match state {
                    "done" => store.archive_to_waiting_session(&key, now, &session),
                    "hibernated" => {
                        store.hibernate_session(&key, &session, Some(now + 60_000), None, true)
                    }
                    "dissolved" => {
                        store.dissolve_session(&key, now);
                        session.archived = true;
                        session.archive_kill_process = true;
                    }
                    _ => {}
                }
                v.connection.sessions.push(session);
            }
            v.sidebar_state
                .workspace_store
                .snooze_workspace(&sleepy, now + 3_600_000, now)
                .unwrap();
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
        });
        open_settings_workspaces(window, cx);

        let counts = view.read(cx).settings_workspace_session_counts();
        let count = |id: &str| counts.get(id).copied().unwrap_or(0);
        assert_eq!(count(alpha.as_str()), 1);
        assert_eq!(count(empty_live.as_str()), 0);
        assert_eq!(count(sleepy.as_str()), 0);
    })
    .unwrap();
}

#[test]
fn workspace_menu_opens_upward_only_when_it_does_not_fit_below() {
    // A top row in a tall window has room below.
    assert!(!should_open_workspace_menu_upward(120.0, 900.0));
    // Exactly enough room below still opens downward.
    assert!(!should_open_workspace_menu_upward(
        900.0 - 17.0 - WORKSPACE_MENU_MAX_HEIGHT,
        900.0
    ));
    // A bottom row whose menu, Cancel row included, would clip opens upward.
    assert!(should_open_workspace_menu_upward(860.0, 900.0));
    assert!(should_open_workspace_menu_upward(
        900.0 - 17.0 - WORKSPACE_MENU_MAX_HEIGHT + 1.0,
        900.0
    ));
    // When neither side fits, the side with more room wins.
    assert!(!should_open_workspace_menu_upward(80.0, 240.0));
    assert!(should_open_workspace_menu_upward(160.0, 240.0));
}

/// MBRU-345: rows near the bottom of a long list open their menu upward, so Delete
/// and its confirm and cancel items stay inside the window.
#[gpui_kit::test]
fn settings_workspace_row_menu_flips_up_near_the_window_bottom(cx: &mut TestAppContext) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            gpui_kit::point(px(0.0), px(0.0)),
            size(px(1200.0), px(680.0)),
        ))),
        ..Default::default()
    };
    let (handle, view) = open_test_view_with_settings(cx, MultibotSettings::default(), options);
    cx.update_window(handle, |_, window, cx| {
        let names: [String; 16] = std::array::from_fn(|i| format!("Workspace {i:02}"));
        let ids = create_workspaces(&view, names.each_ref().map(String::as_str), cx);
        open_settings_workspaces(window, cx);
        let viewport = window.viewport_size().height;
        let max_height = px(WORKSPACE_MENU_MAX_HEIGHT);
        let row = |window: &gpui_kit::Window, id: &str| {
            window.find(format!("settings-ws-row-{id}")).bounds()
        };
        let popover = |window: &gpui_kit::Window| window.find("settings-ws-menu-popover").bounds();
        let assert_in_window = |window: &gpui_kit::Window, target: &'static str| {
            let bounds = window.find(target).bounds();
            assert!(bounds.top() >= px(0.0), "{target} clips above: {bounds:?}");
            assert!(bounds.bottom() <= viewport, "{target} clips below: {bounds:?}");
        };

        // The top row has room below, so its menu opens downward as before.
        let top = &ids[0];
        let top_row = row(window, top.as_str());
        assert!(viewport - top_row.bottom() >= max_height);
        window.click(format!("settings-ws-more-{top}"), cx);
        window.render_frame(cx);
        assert!(!view.read(cx).settings_workspaces.menu_open_upward);
        assert!(popover(window).top() >= top_row.bottom() - px(2.0));
        assert_in_window(window, "settings-ws-menu-delete");
        window.click(format!("settings-ws-row-{top}"), cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-ws-menu-popover").is_none());

        // The lowest row the list shows in full sits too close to the bottom for the menu.
        let list_bottom = window.find("settings-ws-list").bounds().bottom();
        let low = ids
            .iter()
            .filter(|id| row(window, id.as_str()).bottom() <= list_bottom)
            .max_by(|a, b| {
                row(window, a.as_str())
                    .bottom()
                    .partial_cmp(&row(window, b.as_str()).bottom())
                    .unwrap()
            })
            .unwrap()
            .clone();
        for right_click in [false, true] {
            let low_row = row(window, low.as_str());
            assert!(viewport - low_row.bottom() < max_height, "{low_row:?} in {viewport:?}");
            if right_click {
                window.right_click(format!("settings-ws-row-{low}"), cx);
            } else {
                window.click(format!("settings-ws-more-{low}"), cx);
            }
            window.render_frame(cx);
            assert!(view.read(cx).settings_workspaces.menu_open_upward);
            assert!(popover(window).bottom() <= low_row.top() + px(2.0));
            assert_in_window(window, "settings-ws-menu-popover");
            assert_in_window(window, "settings-ws-menu-delete");

            window.click("settings-ws-menu-delete", cx);
            window.render_frame(cx);
            assert!(popover(window).bottom() <= low_row.top() + px(2.0));
            assert!(popover(window).size.height <= max_height);
            assert_in_window(window, "settings-ws-menu-delete-confirm");
            assert_in_window(window, "settings-ws-menu-delete-cancel");

            if !right_click {
                window.click("settings-ws-menu-delete-cancel", cx);
                window.render_frame(cx);
                window.click(format!("settings-ws-row-{top}"), cx);
                window.render_frame(cx);
                assert!(window.try_find("settings-ws-menu-popover").is_none());
            }
        }

        window.click("settings-ws-menu-delete-confirm", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&low)
                .is_none()
        );
    })
    .unwrap();
}

fn lifecycle_of(
    view: &Entity<MultibotView>,
    index: usize,
    cx: &gpui_kit::App,
) -> multibot_core::workspaces::SessionLifecycle {
    let v = view.read(cx);
    let session = &v.connection.sessions[index];
    v.sidebar_state
        .workspace_store
        .session_lifecycle(&v.session_key_for(session), session, now_unix_ms())
}

/// MBRU-349: Settings -> Workspaces hibernates a whole workspace until woken with Stay
/// hidden by default. A reply keeps its chat hidden, and Wake returns every chat.
#[gpui_kit::test]
fn settings_hibernate_workspace_until_woken_and_wake_returns_all_chats(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let [sleepy, awake] = create_workspaces(&view, ["Sleepy", "Awake"], cx);
        view.update(cx, |v, cx| {
            v.connection.sessions = (0..3)
                .map(|i| {
                    let mut session =
                        make_session(&format!("ws-hib-{i}"), AgentKind::Claude, "Chat", false);
                    session.last_assistant_id = Some("a1".into());
                    session
                })
                .collect();
            let keys: Vec<String> = v
                .connection
                .sessions
                .iter()
                .map(|s| v.session_key_for(s))
                .collect();
            for (key, ws) in keys.iter().zip([&sleepy, &sleepy, &awake]) {
                v.sidebar_state.workspace_store.assign_session_workspace(key, ws);
            }
            v.sidebar_state.active_workspace_id = sleepy.clone();
            v.select_session(v.connection.sessions[0].clone(), cx);
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
        });
        let key0 = view.read(cx).session_key_for(&view.read(cx).connection.sessions[0]);
        open_settings_workspaces(window, cx);
        window.click(format!("settings-ws-more-{sleepy}"), cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-ws-menu-wake").is_none());
        window.click("settings-ws-menu-hibernate", cx);
        window.render_frame(cx);
        {
            let v = view.read(cx);
            assert_eq!(v.active_modal, ActiveModal::Palette);
            assert!(!v.palette_state.mode.wake_on_reply());
            let rows = v.build_palette_rows("", now_unix_ms());
            assert!(matches!(
                &rows[0],
                PaletteRow::Command { id, label, .. }
                    if id == "pal-reminder-indefinite" && label == "Until I wake it"
            ));
            assert!(matches!(
                rows.last(),
                Some(PaletteRow::Command { id, label, .. })
                    if id == "pal-reminder-4" && label == "Wake workspace"
            ));
        }
        let text = gpui_kit::base::test_support::texts(window);
        assert!(text.iter().any(|t| t.text() == "Stay hidden"));
        assert!(text.iter().any(|t| t.text() == "Hibernate workspace"));
        window.click("pal-reminder-indefinite", cx);
        window.render_frame(cx);

        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .is_workspace_hibernated_indefinitely(&sleepy)
        );
        assert_eq!(lifecycle_of(&view, 0, cx), SessionLifecycle::Hibernated);
        assert_eq!(lifecycle_of(&view, 1, cx), SessionLifecycle::Hibernated);
        assert_eq!(lifecycle_of(&view, 2, cx), SessionLifecycle::Active);
        assert!(!view.read(cx).sidebar_state.workspace_store.session_meta[&key0].hibernate_wake_on_reply);
        // Only a hibernated workspace's row carries a tag in the order list.
        assert!(window.try_find(format!("settings-ws-tag-{sleepy}")).is_some());

        // A new reply keeps a Stay hidden chat hibernated.
        view.update(cx, |v, cx| {
            let mut session = v.connection.sessions[0].clone();
            session.last_assistant_id = Some("a2".into());
            session.last_assistant_ms = Some(1_700_000_100_000);
            v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }), cx);
        });
        window.render_frame(cx);
        assert_eq!(lifecycle_of(&view, 0, cx), SessionLifecycle::Hibernated);

        // Wake in the inspector brings the workspace and both chats back.
        window.click(format!("settings-ws-row-{sleepy}"), cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-ws-hibernate").is_none());
        window.click("settings-ws-wake", cx);
        window.render_frame(cx);
        assert!(
            !view
                .read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&sleepy)
                .unwrap()
                .is_snoozed_at(now_unix_ms())
        );
        assert_eq!(lifecycle_of(&view, 0, cx), SessionLifecycle::Active);
        assert_eq!(lifecycle_of(&view, 1, cx), SessionLifecycle::Active);
        assert!(window.try_find(format!("settings-ws-tag-{sleepy}")).is_none());
        assert!(window.try_find("settings-ws-hibernate").is_some());
    })
    .unwrap();
}

/// MBRU-369: an `inne` session in workspace `inne` and a `work` session in workspace
/// `work`, both with a docked browser open. Returns the workspace ids and session keys.
fn browser_profile_fixture(
    view: &Entity<MultibotView>,
    cx: &mut gpui_kit::App,
) -> (String, String, String, String) {
    use multibot_proto::{AgentKind, SessionSummary};
    view.update(cx, |v, cx| {
        let session = |id: &str| SessionSummary {
            id: id.into(),
            title: format!("{id} chat"),
            agent: AgentKind::Claude,
            ..Default::default()
        };
        let (inne, work) = (session("inne-chat"), session("work-chat"));
        v.connection.sessions = vec![inne.clone(), work.clone()];
        let store = &mut v.sidebar_state.workspace_store;
        let inne_id = store.create_workspace("inne", None).unwrap().id;
        let work_id = store.create_workspace("work", None).unwrap().id;
        let (inne_key, work_key) = (v.session_key_for(&inne), v.session_key_for(&work));
        let store = &mut v.sidebar_state.workspace_store;
        store.assign_session_workspace(&inne_key, &inne_id);
        store.assign_session_workspace(&work_key, &work_id);
        v.open_session_with_tracking(work, false, cx);
        v.browser.model.toggle(&inne_key);
        v.browser.model.toggle(&work_key);
        (inne_id, work_id, inne_key, work_key)
    })
}

fn write_profile_email(root: &std::path::Path, spec: &BrowserProfileSpec, email: &str) {
    let default = spec.profile_path(root).join("Default");
    std::fs::create_dir_all(&default).unwrap();
    std::fs::write(
        default.join("Preferences"),
        format!(r#"{{"account_info":[{{"email":"{email}","full_name":"Valentin"}}]}}"#),
    )
    .unwrap();
}

/// The Browser profile card's status line for `workspace_id`, as last rendered.
fn browser_profile_status(view: &Entity<MultibotView>, workspace_id: &str, cx: &gpui_kit::App) -> String {
    let v = view.read(cx);
    let ws = v.sidebar_state.workspace_store.workspace_by_id(workspace_id).unwrap();
    v.settings_browser_profile_status(ws)
}

#[gpui_kit::test]
fn settings_browser_profile_card_toggles_dedicated_profile_and_shows_account(
    cx: &mut TestAppContext,
) {
    use multibot_core::workspaces::WorkspaceStore;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("browser-profile");
    write_profile_email(&root, &BrowserProfileSpec::Shared, "valentin.yeo@gmail.com");
    write_profile_email(
        &root,
        &BrowserProfileSpec::Workspace("inne".into()),
        "valentin@inne.io",
    );
    let path = dir.path().join("workspaces.json");
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (inne_id, _, inne_key, work_key) = browser_profile_fixture(&view, cx);
        view.update(cx, |v, _| {
            v.sidebar_state.persist_to_disk = true;
            v.sidebar_state.workspace_path_override = Some(path.clone());
            v.settings_workspaces.browser_profile_root_override = Some(root.clone());
        });
        open_settings_workspaces(window, cx);
        window.click(row(&inne_id), cx);
        window.render_frame(cx);
        assert!(window.find("settings-ws-browser-profile").visible());
        assert!(window.find("settings-ws-browser-profile-status").visible());
        assert_eq!(browser_profile_status(&view, &inne_id, cx), "Shared profile · Signed in as valentin.yeo@gmail.com");

        // The flag must agree in the view, the shared store and workspaces.json.
        let own = |cx: &gpui_kit::App| {
            let own = |store: &WorkspaceStore| {
                store.workspace_by_id(&inne_id).unwrap().own_browser_profile
            };
            let local = own(&view.read(cx).sidebar_state.workspace_store);
            assert_eq!(local, own(&cx.global::<SharedAppStore>().workspace_store));
            assert_eq!(local, own(&WorkspaceStore::load_from(&path).unwrap()));
            local
        };

        window.click("settings-ws-browser-profile-toggle", cx);
        window.render_frame(cx);
        assert!(own(&*cx));
        {
            let v = view.read(cx);
            assert!(!v.browser.model.is_open(&inne_key));
            assert!(v.browser.model.is_open(&work_key));
            assert_eq!(
                v.browser_profile_for_session(&inne_key),
                BrowserProfileSpec::Workspace("inne".into())
            );
        }
        assert_eq!(browser_profile_status(&view, &inne_id, cx), "Dedicated profile · Signed in as valentin@inne.io");

        window.click("settings-ws-browser-profile-toggle", cx);
        window.render_frame(cx);
        assert!(!own(&*cx));
        assert_eq!(
            view.read(cx).browser_profile_for_session(&inne_key),
            BrowserProfileSpec::Shared
        );
        assert_eq!(browser_profile_status(&view, &inne_id, cx), "Shared profile · Signed in as valentin.yeo@gmail.com");

        // System views keep their own cards.
        for system in [DEFAULT_WORKSPACE_ID, ALL_WORKSPACES_ID] {
            window.click(row(system), cx);
            window.render_frame(cx);
            assert!(window.try_find("settings-ws-browser-profile").is_none());
        }
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_browser_signin_targets_the_inspected_workspace_not_the_open_chat(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (inne_id, work_id, _, work_key) = browser_profile_fixture(&view, cx);
        view.update(cx, |v, _| {
            v.sidebar_state
                .workspace_store
                .set_workspace_own_browser_profile(&work_id, true);
            // The open chat belongs to `work`, which has its own profile.
            assert_eq!(
                v.browser_profile_for_session(&work_key),
                BrowserProfileSpec::Workspace("work".into())
            );
        });
        open_settings_workspaces(window, cx);
        window.click(row(&inne_id), cx);
        window.render_frame(cx);
        assert_eq!(browser_profile_status(&view, &inne_id, cx), "Shared profile · Uses your default Multibot browser");

        window.click("settings-ws-browser-signin", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).settings_workspaces.last_browser_signin_spec,
            Some(BrowserProfileSpec::Shared)
        );
        #[cfg(not(windows))]
        assert_eq!(
            view.read(cx).notice.as_deref(),
            Some("Browser profile sign-in is available on Windows.")
        );

        window.click("settings-ws-browser-profile-toggle", cx);
        window.render_frame(cx);
        assert_eq!(browser_profile_status(&view, &inne_id, cx), "Dedicated profile · Not signed in yet");
        window.click("settings-ws-browser-signin", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).settings_workspaces.last_browser_signin_spec,
            Some(BrowserProfileSpec::Workspace("inne".into()))
        );
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
    })
    .unwrap();
}
