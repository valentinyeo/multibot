use super::*;
use gpui_kit::{AppContext, Entity, Focusable, TestAppContext, WindowOptions, test::TestWindowExt};
use multibot_core::workspaces::PinScope;
use multibot_proto::{AgentKind, SessionSummary};
use std::sync::Arc;

fn open_view(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, Entity<MultibotView>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    })
}

#[gpui_kit::test]
fn ctrl_k_renames_selected_group_prefilled_and_persists(cx: &mut TestAppContext) {
    use multibot_core::workspaces::DEFAULT_WORKSPACE_ID;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspaces.json");
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let group_id = view.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.into();
            v.connection.sessions = vec![SessionSummary {
                id: "grouped".into(),
                agent: AgentKind::Claude,
                title: "Chat".into(),
                ..Default::default()
            }];
            let session = v.connection.sessions[0].clone();
            let key = v.session_key_for(&session);
            v.selection.selected_session = Some(session);
            v.sidebar_state
                .workspace_store
                .create_group(DEFAULT_WORKSPACE_ID, "Other group", None);
            let id = v
                .sidebar_state
                .workspace_store
                .toggle_group_for_session(&key, DEFAULT_WORKSPACE_ID, None, "Backend")
                .unwrap();
            v.sidebar_state.persist_to_disk = true;
            v.sidebar_state.workspace_path_override = Some(path.clone());
            cx.notify();
            id
        });
        let before = view.read(cx).sidebar_state.workspace_store.clone();
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Rename group", cx);
        window.render_frame(cx);
        assert!(window.find("pal-cmd-group-rename").visible());
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameGroup {
                group_id: group_id.clone()
            }
        );
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            "Backend"
        );
        assert!(
            view.read(cx)
                .inputs
                .palette_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.input("  Platform  ", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        let saved =
            WorkspaceStore::load_from(&path).expect("Ctrl+K rename must persist immediately");
        let mut expected = before;
        expected
            .groups
            .iter_mut()
            .find(|g| g.id == group_id)
            .unwrap()
            .name = "Platform".into();
        assert_eq!(saved, expected);
        assert_eq!(view.read(cx).sidebar_state.workspace_store, saved);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_group_rename_picker_is_scoped_and_rejects_blank_names(cx: &mut TestAppContext) {
    use multibot_core::workspaces::DEFAULT_WORKSPACE_ID;
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = STARRED_WORKSPACE_ID.into();
            v.sidebar_state
                .workspace_store
                .create_group(STARRED_WORKSPACE_ID, "Backend", None);
            v.sidebar_state
                .workspace_store
                .create_group(STARRED_WORKSPACE_ID, "Frontend", None);
            v.sidebar_state.workspace_store.create_group(
                DEFAULT_WORKSPACE_ID,
                "Not in Starred",
                None,
            );
            cx.notify();
        });
        let before = view.read(cx).sidebar_state.workspace_store.clone();
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Rename group", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameGroupPicker {
                workspace_id: STARRED_WORKSPACE_ID.into()
            }
        );
        let rows = view.read(cx).build_palette_rows("", now_unix_ms());
        assert_eq!(
            rows.len(),
            2,
            "groups from other workspaces must not be offered"
        );
        window.input("Frontend", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            "Frontend"
        );
        window.input("   ", cx);
        window.render_frame(cx);
        assert!(window.find("pal-group-rename-hint").visible());
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert_eq!(view.read(cx).sidebar_state.workspace_store, before);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).sidebar_state.workspace_store, before);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_group_rename_single_group_is_prefilled_without_selection(cx: &mut TestAppContext) {
    use multibot_core::workspaces::DEFAULT_WORKSPACE_ID;
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.into();
            v.sidebar_state
                .workspace_store
                .create_group(DEFAULT_WORKSPACE_ID, "Backend", None);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Rename group", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameGroup { .. }
        ));
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            "Backend"
        );
        window.input("Cancelled", cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.workspace_store.groups[0].name,
            "Backend"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn google_signin_is_discoverable_in_ctrl_k(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Browser: Sign in to Google", cx);
        window.render_frame(cx);
        assert!(window.find("pal-browser-google-signin").visible());
        let rows = view
            .read(cx)
            .build_palette_rows("Browser: Sign in to Google", now_unix_ms());
        assert!(rows.iter().any(|row| matches!(row,
            PaletteRow::Command { id, label, .. }
                if id == "pal-browser-google-signin" && label == "Browser: Sign in to Google"
        )));
        #[cfg(not(windows))]
        {
            window.press("enter", cx);
            assert_eq!(
                view.read(cx).notice.as_deref(),
                Some("The docked Chrome sign-in flow requires Windows.")
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn dissolve_workspace_confirms_stops_agents_keeps_split_and_restores_on_reactivate(
    cx: &mut TestAppContext,
) {
    use multibot_core::workspaces::{InboxSplit, SessionLifecycle};
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let workspace_id = view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            let workspace = v.sidebar_state.workspace_store.create_workspace("Project", None).unwrap();
            v.sidebar_state.active_workspace_id = workspace.id.clone();
            v.connection.sessions = (0..5).map(|i| SessionSummary {
                id: format!("workspace-{i}"), title: format!("Chat {i}"),
                agent: AgentKind::Claude,
                archived: i == 3, archive_kill_process: i == 3,
                ..Default::default()
            }).collect();
            for session in &v.connection.sessions[..4] {
                let key = v.session_key_for(session);
                v.sidebar_state.workspace_store.assign_session_workspace(&key, &workspace.id);
            }
            let done = v.connection.sessions[1].clone();
            let hibernated = v.connection.sessions[2].clone();
            let key = v.session_key_for(&done);
            v.sidebar_state.workspace_store.archive_to_waiting_session(&key, now_unix_ms(), &done);
            let key = v.session_key_for(&hibernated);
            v.sidebar_state.workspace_store.hibernate_session(&key, &hibernated, Some(now_unix_ms() + 100000), None, true);
            workspace.id
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Dissolve workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(window.find("workspace.dissolve.confirm").visible());
        assert!(rx.try_recv().is_err(), "confirmation must not stop agents");
        assert!(!view.read(cx).sidebar_state.workspace_store.workspace_by_id(&workspace_id).unwrap().archived);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(rx.try_recv().is_err());
        window.press("ctrl-k", cx);
        window.input("Dissolve workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let mut stopped = Vec::new();
        while let Ok(request) = rx.try_recv() {
            match request {
                ClientRequest::ArchiveSession { session_id, kill_process: true, .. } => stopped.push(session_id),
                other => panic!("unexpected request: {other:?}"),
            }
        }
        stopped.sort();
        assert_eq!(stopped, ["workspace-0", "workspace-1", "workspace-2"]);
        view.read_with(cx, |v, _| {
            assert!(!v.sidebar_state.workspace_store.visible_workspaces(now_unix_ms()).iter().any(|w| w.id == workspace_id));
            assert!(v.connection.sessions[..4].iter().all(|s| s.archived && s.archive_kill_process));
            assert!(!v.connection.sessions[4].archived);
        });
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).inbox_visible_splits(now_unix_ms()).contains(&InboxSplit::Workspace(workspace_id.clone())));
        window.press("alt-shift-d", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_visible_splits(now_unix_ms()).contains(&InboxSplit::Workspace(workspace_id.clone())));
        assert!(window.find("inbox-split-ws-0").visible());
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ListLifecycleSessions { limit: Some(500) })));
        window.click("inbox-split-ws-0", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.inbox_state.active_split, InboxSplit::Workspace(workspace_id.clone()));
            assert_eq!(v.compute_inbox_rows(now_unix_ms()).len(), 4);
        });
        view.update(cx, |v, cx| {
            let key = v.session_key_for(&v.connection.sessions[0]);
            assert!(v.reactivate_session_key(&key, cx));
            assert!(v.sidebar_state.workspace_store.visible_workspaces(now_unix_ms()).iter().any(|w| w.id == workspace_id));
            assert_eq!(v.sidebar_state.workspace_store.effective_workspace_id(&key), workspace_id);
            assert_eq!(v.sidebar_state.workspace_store.session_lifecycle(&key, &v.connection.sessions[0], now_unix_ms()), SessionLifecycle::Active);
        });
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::UnarchiveSession { session_id }) if session_id == "workspace-0"));
    }).unwrap();
}

#[gpui_kit::test]
fn workspace_dissolve_requires_all_hosts_and_routes_stops_to_each_host(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel();
    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let workspace_id = view.update(cx, |v, _| {
            let workspace = v.sidebar_state.workspace_store.create_workspace("Two servers", None).unwrap();
            v.connection.host_sessions = ["a", "b"].into_iter().map(|host| (host.into(), SessionSummary {
                id: "same-id".into(), agent: AgentKind::Claude, ..Default::default()
            })).collect();
            v.connection.sessions = v.connection.host_sessions.iter().map(|(_, s)| s.clone()).collect();
            let keys: Vec<_> = v.session_inputs().into_iter().map(|input| input.key).collect();
            for key in keys {
                v.sidebar_state.workspace_store.assign_session_workspace(&key, &workspace.id);
            }
            v.connection.host_txs.insert("a".into(), tx_a);
            workspace.id
        });
        view.update(cx, |v, cx| v.dissolve_workspace(&workspace_id, cx));
        assert!(rx_a.try_recv().is_err(), "no partial stop when a server is disconnected");
        assert!(!view.read(cx).sidebar_state.workspace_store.workspace_by_id(&workspace_id).unwrap().archived);
        view.update(cx, |v, cx| {
            v.connection.host_txs.insert("b".into(), tx_b);
            v.dissolve_workspace(&workspace_id, cx);
        });
        for rx in [&mut rx_a, &mut rx_b] {
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::ArchiveSession { session_id, kill_process: true, .. }) if session_id == "same-id"));
            assert!(rx.try_recv().is_err());
        }
        assert!(view.read(cx).sidebar_state.workspace_store.workspace_by_id(&workspace_id).unwrap().archived);
        window.render_frame(cx);
    }).unwrap();
}

#[gpui_kit::test]
fn workspace_delete_is_safe_and_empty_dissolve_needs_no_confirmation(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            let other = v
                .sidebar_state
                .workspace_store
                .create_workspace("Other project", None)
                .unwrap();
            v.sidebar_state.workspace_store.workspaces[0].position = 10;
            assert_eq!(
                v.sidebar_state.workspace_store.default_workspace_id(),
                other.id
            );
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("Delete me", None)
                .unwrap();
            v.sidebar_state.active_workspace_id = workspace.id.clone();
            let session = SessionSummary {
                id: "live".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            let key = v.session_key_for(&session);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&key, &workspace.id);
            v.connection.sessions = vec![session];
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Delete workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        // Deleting a real workspace now asks for an explicit confirmation row.
        assert!(window.find("pal-ws-delete-confirm").visible());
        assert!(
            !std::iter::from_fn(|| rx.try_recv().ok())
                .any(|req| matches!(req, ClientRequest::ArchiveSession { .. })),
            "delete must not stop any agent"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(
            !std::iter::from_fn(|| rx.try_recv().ok())
                .any(|req| matches!(req, ClientRequest::ArchiveSession { .. })),
            "delete must not stop any agent"
        );
        view.read_with(cx, |v, _| {
            assert!(!v.connection.sessions[0].archived);
            let key = v.session_key_for(&v.connection.sessions[0]);
            let store = &v.sidebar_state.workspace_store;
            assert_eq!(
                store
                    .workspace_by_id(&store.effective_workspace_id(&key))
                    .unwrap()
                    .name,
                "General"
            );
            assert!(!store.workspaces.iter().any(|w| w.name == "Delete me"));
        });
        let empty_id = view.update(cx, |v, _| {
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("Empty", None)
                .unwrap();
            v.sidebar_state.active_workspace_id = workspace.id.clone();
            workspace.id
        });
        window.press("ctrl-k", cx);
        window.input("Dissolve workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&empty_id)
                .unwrap()
                .archived
        );
        assert!(rx.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn hibernate_autocomplete_enter_uses_resolved_timestamp_without_note(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_view(cx);
    let key = cx
        .update_window(handle, |_, window, cx| {
            let key = view.update(cx, |v, cx| {
                let session = SessionSummary {
                    id: "hibernate-autocomplete".into(),
                    agent: AgentKind::Claude,
                    ..Default::default()
                };
                let key = v.session_key_for(&session);
                v.connection.sessions = vec![session.clone()];
                v.selection.selected_session = Some(session);
                v.sync_sessions_to_shared(cx);
                key
            });
            window.render_frame(cx);
            window.press("alt-h", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("palette-search").placeholder(),
                Some("Try: 8 am, 3 days, aug 7")
            );
            window.press("down", cx);
            assert_eq!(view.read(cx).palette_state.selected_index, 1);
            window.input("15m", cx);
            key
        })
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.inputs.palette_input.read(cx).value().as_ref(), "15m");
            assert_eq!(v.palette_state.selected_index, 0);
            let now = now_unix_ms();
            let first = v.build_palette_rows("15m", now);
            let later = v.build_palette_rows("15m", now + 60_000);
            let PaletteRow::Command { id: first, .. } = &first[0] else {
                panic!("Expected duration")
            };
            let PaletteRow::Command { id: later, .. } = &later[0] else {
                panic!("Expected duration")
            };
            assert_eq!(
                first, later,
                "Enter must keep the displayed duration timestamp"
            );
        });
        window.press("down", cx);
        window.press("ctrl-a", cx);
        window.input("2 days", cx);
    })
    .unwrap();
    let timestamp = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let timestamp = view.read_with(cx, |v, _| {
                assert_eq!(v.palette_state.selected_index, 0);
                assert!(!v.palette_state.mode.wake_on_reply());
                let rows = v.build_palette_rows("2 days", now_unix_ms());
                let PaletteRow::Command {
                    id, label, chord, ..
                } = &rows[0]
                else {
                    panic!("Expected a resolved time as the first row");
                };
                assert_eq!(label, "in 2 days");
                assert!(!chord.is_empty());
                assert!(window.find(id.clone()).visible());
                id.strip_prefix("pal-reminder-custom:")
                    .unwrap()
                    .parse::<i64>()
                    .unwrap()
            });
            window.press("enter", cx);
            timestamp
        })
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.active_modal, ActiveModal::None);
            let store = &v.sidebar_state.workspace_store;
            let meta = &store.session_meta[&key];
            assert_eq!(meta.remind_at_ms, Some(timestamp));
            assert_eq!(meta.reminder_note, None);
            assert!(!meta.hibernate_wake_on_reply);
            assert_eq!(
                store.session_lifecycle(&key, &v.connection.sessions[0], now_unix_ms()),
                SessionLifecycle::Hibernated
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn hibernate_active_chat_hides_and_advances_or_clears(cx: &mut TestAppContext) {
    for count in [1, 2] {
        for query in ["", "15m"] {
            let (handle, view) = open_view(cx);
            let key = cx
                .update_window(handle, |_, window, cx| {
                    let key = view.update(cx, |v, cx| {
                        v.connection.sessions = (0..count)
                            .map(|i| SessionSummary {
                                id: format!("hibernate-{i}"),
                                agent: AgentKind::Claude,
                                ..Default::default()
                            })
                            .collect();
                        v.select_session(v.connection.sessions[0].clone(), cx);
                        v.sync_sessions_to_shared(cx);
                        assert_eq!(v.active_ctrl_digit_order().len(), count);
                        v.session_key_for(&v.connection.sessions[0])
                    });
                    window.render_frame(cx);
                    window.press("alt-h", cx);
                    window.render_frame(cx);
                    if query.is_empty() {
                        window.click("pal-reminder-0", cx);
                    } else {
                        window.input(query, cx);
                    }
                    // Autocomplete updates its rows on the next event-loop turn.
                    key
                })
                .unwrap();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                if !query.is_empty() {
                    window.press("enter", cx);
                    window.render_frame(cx);
                }
                view.read_with(cx, |v, _| {
                    assert_eq!(v.active_modal, ActiveModal::None);
                    assert_eq!(v.active_ctrl_digit_order().len(), count - 1);
                    assert!(!v.active_ctrl_digit_order().contains(&key));
                    assert_eq!(
                        v.selection.selected_session.as_ref().map(|s| s.id.as_str()),
                        (count == 2).then_some("hibernate-1")
                    );
                    let active_key = v
                        .selection
                        .selected_session
                        .as_ref()
                        .map(|s| v.session_key_for(s));
                    let layout = v
                        .sidebar_state
                        .workspace_store
                        .compute_sidebar_layout_with_options(
                            &v.sidebar_state.active_workspace_id,
                            v.sidebar_state.active_workspace_view,
                            &v.session_inputs(),
                            false,
                            active_key.as_deref(),
                            now_unix_ms(),
                        );
                    assert_eq!(layout.total_visible_sessions(), count - 1);
                });
                assert!(window.try_find("lifecycle-peek-banner").is_none());
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn hibernate_clear_reminder_keeps_active_chat(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "clear-reminder".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            let key = v.session_key_for(&session);
            v.connection.sessions = vec![session.clone()];
            v.sidebar_state.workspace_store.hibernate_session(
                &key,
                &session,
                Some(now_unix_ms() + 60_000),
                None,
                false,
            );
            v.select_session(session, cx);
            v.sync_sessions_to_shared(cx);
        });
        window.render_frame(cx);
        window.press("alt-h", cx);
        window.render_frame(cx);
        window.click("pal-reminder-4", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            let session = v.selection.selected_session.as_ref().unwrap();
            assert_eq!(session.id, "clear-reminder");
            assert_eq!(
                v.sidebar_state.workspace_store.session_meta[&v.session_key_for(session)]
                    .remind_at_ms,
                None
            );
            assert_eq!(v.active_ctrl_digit_order().len(), 1);
        });
        assert!(window.try_find("lifecycle-peek-banner").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn hibernate_workspace_hides_all_its_chats_and_advances_or_clears(cx: &mut TestAppContext) {
    for outside in [false, true] {
        let (handle, view) = open_view(cx);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                let workspace = v
                    .sidebar_state
                    .workspace_store
                    .create_workspace("Hibernate", None)
                    .unwrap()
                    .id;
                v.connection.sessions = (0..if outside { 3 } else { 2 })
                    .map(|i| SessionSummary {
                        id: format!("workspace-hibernate-{i}"),
                        agent: AgentKind::Claude,
                        ..Default::default()
                    })
                    .collect();
                for session in &v.connection.sessions[..2] {
                    let key = v.session_key_for(session);
                    v.sidebar_state
                        .workspace_store
                        .assign_session_workspace(&key, &workspace);
                }
                v.select_session(v.connection.sessions[0].clone(), cx);
                v.sync_sessions_to_shared(cx);
                v.open_reminder_picker(ReminderTarget::Workspace(workspace), window, cx);
            });
            window.render_frame(cx);
            window.click("pal-reminder-0", cx);
            window.render_frame(cx);
            view.read_with(cx, |v, _| {
                assert_eq!(
                    v.selection.selected_session.as_ref().map(|s| s.id.as_str()),
                    outside.then_some("workspace-hibernate-2")
                );
                assert_eq!(v.active_ctrl_digit_order().len(), usize::from(outside));
            });
            assert!(window.try_find("lifecycle-peek-banner").is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn hibernate_presets_preview_filter_fallback_and_next_week(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.open_reminder_picker(ReminderTarget::Sessions(vec!["test-session".into()]), window, cx);
            let now = now_unix_ms();
            let presets = v.build_palette_rows("", now);
            assert_eq!(presets.len(), 7);
            for row in &presets[..5] {
                assert!(matches!(row, PaletteRow::Command { chord, .. } if !chord.is_empty()));
            }
            // A chat keeps Enter on 15 minutes; Until I wake it sits after the timed presets.
            assert!(matches!(&presets[5], PaletteRow::Command { id, .. } if id == "pal-reminder-indefinite"));
            for query in ["inbox", "unsnooze"] {
                let rows = v.build_palette_rows(query, now);
                assert!(matches!(&rows[..], [PaletteRow::Command { id, .. }] if id == "pal-reminder-4"));
            }
            assert_eq!(v.build_palette_rows("Follow up with Alex", now).len(), 7);
            let rows = v.build_palette_rows("tom", now);
            assert!(matches!(&rows[0], PaletteRow::Command { id, .. } if id.starts_with("pal-reminder-custom:")));
            assert!(matches!(&rows[1], PaletteRow::Command { id, .. } if id == "pal-reminder-3"));
        });
        window.press("escape", cx);
        let (workspace, timestamp) = view.update(cx, |v, cx| {
            let workspace = v.sidebar_state.workspace_store.create_workspace("Snooze test", None).unwrap().id;
            v.open_reminder_picker(ReminderTarget::Workspace(workspace.clone()), window, cx);
            let timestamp = parse_hibernate_query("next week", chrono::Local::now()).unwrap().timestamp_ms;
            (workspace, timestamp)
        });
        window.render_frame(cx);
        window.click("pal-reminder-5", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.sidebar_state.workspace_store.workspace_by_id(&workspace).unwrap().snoozed_until_ms, Some(timestamp));
        });
    }).unwrap();
}

#[gpui_kit::test]
fn hibernate_displays_alt_h_and_accepts_ctrl_h_fallback(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            let session = SessionSummary {
                id: "hibernate".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            assert_eq!(
                v.build_palette_command_catalog(now_unix_ms())
                    .iter()
                    .find(|c| c.label == "Hibernate")
                    .unwrap()
                    .chord,
                "Alt+H"
            );
        });
        window.render_frame(cx);
        for chord in ["alt-h", "ctrl-h"] {
            window.press(chord, cx);
            window.render_frame(cx);
            assert!(window.find("pal-reminder-0").visible());
            assert!(!view.read(cx).palette_state.mode.wake_on_reply());
            let title = window.find("palette-title").bounds();
            let hint = window.find("palette-keyboard-hint").bounds();
            assert!(title.size.height > hint.size.height);
            assert!(hint.left() > window.find("hibernate-wake-mode").bounds().right());
            let text = gpui_kit::base::test_support::texts(window);
            assert!(text.iter().any(|t| t.text() == "Stay hidden"));
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(view.read(cx).palette_state.mode.wake_on_reply());
            window.click("hibernate-wake-mode", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).palette_state.mode.wake_on_reply());
            window.press("escape", cx);
            window.render_frame(cx);
        }
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        assert!(window.find("shortcuts-modal").visible());
        let spec = multibot_keys::by_id("session.remind_me").unwrap();
        assert_eq!(spec.display, "Alt+H");
        assert!(
            !multibot_keys::SHORTCUTS
                .iter()
                .any(|s| s.gpui_key == "alt-g")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn new_shell_session_from_palette_spawns_and_opens_live_shell(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            let existing = SessionSummary {
                id: "existing-chat".into(),
                agent: AgentKind::Claude,
                cwd: Some("/repo".into()),
                ..Default::default()
            };
            v.connection.sessions = vec![existing.clone()];
            v.selection.selected_session = Some(existing);
        });
        for query in ["new shell", "spawn shell", "tmux", "terminal"] {
            window.render_frame(cx);
            window.press("ctrl-k", cx);
            view.update(cx, |v, cx| {
                v.inputs
                    .palette_input
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                assert!(
                    v.build_palette_rows(query, now_unix_ms())
                        .iter()
                        .any(|row| {
                            matches!(row, PaletteRow::Command { id, label, .. }
                        if id == "pal-cmd-spawn-shell" && label == "Session: New Shell session")
                        })
                );
            });
            window.render_frame(cx);
            assert!(window.find("pal-cmd-spawn-shell").visible());
            if query != "terminal" {
                window.press("escape", cx);
            }
        }
        window.click("pal-cmd-spawn-shell", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession {
            agent: AgentKind::Shell, cwd, title: None, initial_prompt: None, options: None,
        }) if cwd == "/repo"));
        assert!(rx.try_recv().is_err());
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        view.update(cx, |v, cx| {
            let shell = SessionSummary {
                id: "term-new-shell".into(),
                title: "Shell".into(),
                agent: AgentKind::Shell,
                cwd: Some("/repo".into()),
                ..Default::default()
            };
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::SessionSpawned {
                    session: shell.clone(),
                },
                cx,
            );
            assert_eq!(v.selection.selected_session.as_ref().unwrap().id, shell.id);
            assert_eq!(
                v.selection.selected_session.as_ref().unwrap().agent,
                AgentKind::Shell
            );
        });
        window.render_frame(cx);
        assert!(window.find("server-shell-panel").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn new_agent_sessions_pick_directory_before_spawning(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = ["/repo/a", "/repo/b", "/repo/a"]
                .into_iter()
                .enumerate()
                .map(|(i, cwd)| SessionSummary {
                    id: format!("s{i}"),
                    cwd: Some(cwd.into()),
                    ..Default::default()
                })
                .collect();
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
        });
        for (slug, agent) in [
            ("claude", AgentKind::Claude),
            ("antigravity", AgentKind::Antigravity),
            ("pi", AgentKind::Pi),
            ("codex", AgentKind::Codex),
            ("shell", AgentKind::Shell),
        ] {
            window.render_frame(cx);
            window.press("ctrl-k", cx);
            view.update(cx, |v, cx| {
                v.inputs.palette_input.update(cx, |input, cx| {
                    input.set_value(format!("new {slug}"), window, cx)
                });
            });
            window.render_frame(cx);
            window.click(format!("pal-cmd-spawn-{slug}"), cx);
            window.render_frame(cx);
            assert!(
                rx.try_recv().is_err(),
                "{slug} spawned before choosing a directory"
            );
            assert!(window.find("palette-context-banner").visible());
            assert!(window.find("pal-spawn-directory-0").visible());
            assert!(window.find("pal-spawn-directory-1").visible());
            assert!(window.try_find("pal-spawn-directory-2").is_none());
            view.update(cx, |v, cx| {
                v.inputs
                    .palette_input
                    .update(cx, |input, cx| input.set_value("/repo/b", window, cx));
            });
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(
                matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession { agent: actual, cwd, .. })
                if actual == agent && cwd == "/repo/b")
            );
            assert!(rx.try_recv().is_err());
            assert_eq!(view.read_with(cx, |v, _| v.active_modal), ActiveModal::None);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn new_agent_sessions_launch_directly_with_zero_or_one_directory(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        for directories in [vec![], vec!["/repo/only"], vec!["/repo/only", "/repo/only"]] {
            view.update(cx, |v, _| {
                v.selection.selected_session = None;
                v.connection.sessions = directories.iter().enumerate().map(|(i, cwd)| SessionSummary {
                    id: format!("s{i}"),
                    cwd: Some((*cwd).into()),
                    ..Default::default()
                }).collect();
            });
            for (slug, agent) in [
                ("claude", AgentKind::Claude),
                ("antigravity", AgentKind::Antigravity),
                ("pi", AgentKind::Pi),
                ("codex", AgentKind::Codex),
                ("shell", AgentKind::Shell),
            ] {
                window.render_frame(cx);
                window.press("ctrl-k", cx);
                view.update(cx, |v, cx| {
                    v.inputs.palette_input.update(cx, |input, cx| input.set_value(format!("new {slug}"), window, cx));
                });
                window.render_frame(cx);
                window.click(format!("pal-cmd-spawn-{slug}"), cx);
                window.render_frame(cx);
                let expected_cwd = directories.first().copied().unwrap_or(".");
                assert!(matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession { agent: actual, cwd, .. })
                    if actual == agent && cwd == expected_cwd));
                assert_eq!(view.read_with(cx, |v, _| v.active_modal), ActiveModal::None);
                assert!(rx.try_recv().is_err());
            }
        }
    }).unwrap();
}

const VPS: &str = "hypertask-vps";
const HETZNER: &str = "valentin@hetzner";

fn host_session(host: &str, id: &str, cwd: &str) -> (String, SessionSummary) {
    (host.into(), SessionSummary { id: id.into(), cwd: Some(cwd.into()), ..Default::default() })
}

/// Every `SpawnSession` sent to one host as `(agent, cwd)`, ignoring unrelated requests.
fn spawns(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientRequest>) -> Vec<(AgentKind, String)> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|request| match request {
            ClientRequest::SpawnSession { agent, cwd, .. } => Some((agent, cwd)),
            _ => None,
        })
        .collect()
}

fn open_spawn_shell_from_palette(view: &Entity<MultibotView>, window: &mut Window, cx: &mut gpui_kit::App) {
    window.render_frame(cx);
    if view.read(cx).active_modal != ActiveModal::Palette {
        window.press("ctrl-k", cx);
    }
    view.update(cx, |v, cx| {
        v.inputs.palette_input.update(cx, |input, cx| input.set_value("new shell", window, cx));
    });
    window.render_frame(cx);
    window.click("pal-cmd-spawn-shell", cx);
    window.render_frame(cx);
}

#[gpui_kit::test]
fn new_session_asks_which_server_when_several_are_connected(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx_vps, mut rx_vps) = tokio::sync::mpsc::unbounded_channel();
    let (tx_alpha, mut rx_alpha) = tokio::sync::mpsc::unbounded_channel();
    let (tx_hetzner, mut rx_hetzner) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.host_txs.insert(VPS.into(), tx_vps);
            v.connection.host_txs.insert("alpha-box".into(), tx_alpha);
            v.connection.host_txs.insert(HETZNER.into(), tx_hetzner);
            v.connection.host_sessions = vec![host_session(VPS, "vps-chat", "/home/valentin/projects/multibot")];
            v.connection.sessions = vec![v.connection.host_sessions[0].1.clone()];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            v.selection.selected_session_host = Some(VPS.into());
        });
        open_spawn_shell_from_palette(&view, window, cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::HostPicker(SessionHostPicker {
                agent: AgentKind::Shell,
                hosts: vec![VPS.into(), "alpha-box".into(), HETZNER.into()],
            })
        );
        assert!(window.find("palette-context-banner").visible());
        assert!(window.find("pal-spawn-host-0").visible());
        assert!(window.find("pal-spawn-host-2").visible());
        let rows = view.read(cx).build_palette_rows("", now_unix_ms());
        assert!(matches!(&rows[0], PaletteRow::Command { label, chord, .. } if label == VPS && chord == "Current"));
        assert!(matches!(&rows[2], PaletteRow::Command { label, chord, .. } if label == HETZNER && chord.is_empty()));
        for rx in [&mut rx_vps, &mut rx_alpha, &mut rx_hetzner] {
            assert!(spawns(rx).is_empty(), "spawned before choosing a server");
        }

        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::Global);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);

        open_spawn_shell_from_palette(&view, window, cx);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |input, cx| input.set_value("hetzner", window, cx));
        });
        window.render_frame(cx);
        assert!(window.try_find("pal-spawn-host-0").is_none());
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(spawns(&mut rx_hetzner), vec![(AgentKind::Shell, ".".to_string())]);
        assert!(spawns(&mut rx_vps).is_empty());
        assert!(spawns(&mut rx_alpha).is_empty());
        assert_eq!(view.read(cx).selection.pending_spawn_host.as_deref(), Some(HETZNER));
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn chosen_server_with_several_directories_asks_for_one_of_its_own(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx_vps, mut rx_vps) = tokio::sync::mpsc::unbounded_channel();
    let (tx_hetzner, mut rx_hetzner) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.host_txs.insert(VPS.into(), tx_vps);
            v.connection.host_txs.insert(HETZNER.into(), tx_hetzner);
            v.connection.host_sessions = vec![
                host_session(VPS, "vps-chat", "/repo/vps"),
                host_session(HETZNER, "h1", "/srv/a"),
                host_session(HETZNER, "h2", "/srv/b"),
            ];
            v.connection.sessions = v.connection.host_sessions.iter().map(|(_, s)| s.clone()).collect();
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            v.selection.selected_session_host = Some(VPS.into());
        });
        open_spawn_shell_from_palette(&view, window, cx);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |input, cx| input.set_value("hetzner", window, cx));
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::DirectoryPicker(SessionDirectoryPicker {
                agent: AgentKind::Shell,
                host: HETZNER.into(),
                directories: vec!["/srv/a".into(), "/srv/b".into()],
            })
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert!(window.find("pal-spawn-directory-1").visible());
        assert!(window.try_find("pal-spawn-directory-2").is_none());
        assert!(spawns(&mut rx_vps).is_empty() && spawns(&mut rx_hetzner).is_empty());
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |input, cx| input.set_value("/srv/b", window, cx));
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(spawns(&mut rx_hetzner), vec![(AgentKind::Shell, "/srv/b".to_string())]);
        assert!(spawns(&mut rx_vps).is_empty());
        assert_eq!(view.read(cx).selection.pending_spawn_host.as_deref(), Some(HETZNER));
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn single_live_server_spawns_without_asking(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx_vps, mut rx_vps) = tokio::sync::mpsc::unbounded_channel();
    let (tx_dead, rx_dead) = tokio::sync::mpsc::unbounded_channel::<ClientRequest>();
    drop(rx_dead);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.host_txs.insert(VPS.into(), tx_vps);
            v.connection.host_txs.insert("dead-box".into(), tx_dead);
            v.connection.host_sessions = vec![host_session(VPS, "vps-chat", "/repo/vps")];
            v.connection.sessions = vec![v.connection.host_sessions[0].1.clone()];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            v.selection.selected_session_host = Some(VPS.into());
        });
        open_spawn_shell_from_palette(&view, window, cx);
        assert!(window.try_find("pal-spawn-host-0").is_none());
        assert_eq!(spawns(&mut rx_vps), vec![(AgentKind::Shell, "/repo/vps".to_string())]);
        assert_eq!(view.read(cx).selection.pending_spawn_host.as_deref(), Some(VPS));
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
}

fn open_antigravity_directory_picker(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<MultibotView>,
    ProjectRequests,
) {
    let (handle, view) = open_view(cx);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.connected_host = Some("host-a".into());
            v.connection.daemon_tx = Some(tx);
            v.connection.host_sessions.clear();
            v.connection.sessions = ["/repo/a", "/repo/b"]
                .into_iter()
                .enumerate()
                .map(|(i, cwd)| SessionSummary {
                    id: format!("s{i}"),
                    cwd: Some(cwd.into()),
                    ..Default::default()
                })
                .collect();
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |input, cx| {
                input.set_value("new antigravity", window, cx)
            });
        });
        window.render_frame(cx);
        window.click("pal-cmd-spawn-antigravity", cx);
        window.render_frame(cx);
    })
    .unwrap();
    (handle, view, rx)
}

#[gpui_kit::test]
fn directory_picker_creates_new_folder_and_spawns_antigravity(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_antigravity_directory_picker(cx);
    cx.update_window(handle, |_, window, cx| {
        assert!(matches!(
            view.read(cx).palette_state.mode,
            PaletteMode::DirectoryPicker(_)
        ));
        assert_eq!(
            window.find("palette-search").placeholder(),
            Some("Choose, create, or paste repo to clone…")
        );
        for query in ["las-ruinas", "las ruinas"] {
            let rows = draft_picker_rows(view.read(cx), query);
            assert!(
                rows.iter().any(|(id, label, chord)| {
                    id.starts_with("pal-dir-create-project:")
                        && label == "Create folder “las-ruinas” on host-a"
                        && chord == "host-a · ~/projects/las-ruinas"
                }),
                "{query}: {rows:?}"
            );
        }
        view.update(cx, |v, cx| {
            v.inputs
                .palette_input
                .update(cx, |input, cx| input.set_value("las ruinas", window, cx));
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            take_create_project_request(&mut rx),
            Some(("las-ruinas".into(), None))
        );
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event_with_hint(
                "host-a",
                project_dir_ready("/home/valentin/projects/las-ruinas", false),
                false,
                cx,
            );
        });
        assert_eq!(
            spawns(&mut rx),
            vec![(
                AgentKind::Antigravity,
                "/home/valentin/projects/las-ruinas".to_string()
            )]
        );
        assert_eq!(
            view.read(cx).selection.pending_spawn_host.as_deref(),
            Some("host-a")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn directory_picker_clones_a_pasted_repo(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_antigravity_directory_picker(cx);
    cx.update_window(handle, |_, window, cx| {
        let rows = draft_picker_rows(view.read(cx), "valentinyeo/demo");
        assert!(
            rows.iter().any(|(id, label, chord)| {
                id.starts_with("pal-dir-clone-project:")
                    && label == "Clone valentinyeo/demo onto host-a"
                    && chord == "host-a · ~/projects/demo"
            }),
            "{rows:?}"
        );
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |input, cx| {
                input.set_value("valentinyeo/demo", window, cx)
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            take_create_project_request(&mut rx),
            Some((
                "demo".into(),
                Some("https://github.com/valentinyeo/demo.git".into())
            ))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn directory_picker_does_not_offer_create_for_existing_folder(cx: &mut TestAppContext) {
    let (handle, view, _rx) = open_antigravity_directory_picker(cx);
    cx.update_window(handle, |_, _, cx| {
        let rows = draft_picker_rows(view.read(cx), "b");
        assert!(rows.iter().any(|(id, _, _)| id == "pal-spawn-directory-1"));
        assert!(
            !rows.iter().any(|(id, label, _)| {
                id.starts_with("pal-dir-create-project:")
                    || label == "Create folder “b” on host-a"
            }),
            "{rows:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn directory_picker_cancels_without_spawning_and_ctrl_t_opens_draft(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = ["/repo/a", "/repo/b"].into_iter().enumerate().map(|(i, cwd)| SessionSummary {
                id: format!("s{i}"),
                cwd: Some(cwd.into()),
                ..Default::default()
            }).collect();
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |input, cx| input.set_value("new codex", window, cx));
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(window.find("pal-spawn-directory-0").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(rx.try_recv().is_err());
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        // The new draft only asks for its harness's slash commands and project dirs.
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).all(|request| matches!(
            request,
            ClientRequest::ListCommands { .. } | ClientRequest::ListProjectDirs
        )));
        assert!(window.find("draft-harness-pill").visible());
        window.input("Start here", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession { cwd, initial_prompt: Some(prompt), .. }) if cwd == "/repo/a" && prompt == "Start here"));
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert!(window.try_find("pal-spawn-directory-0").is_none());
    }).unwrap();
}

#[gpui_kit::test]
fn changelog_opens_offline_from_palette_scrolls_and_closes(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).update_ui.state,
            multibot_updater::UpdateState::Idle
        );
        assert!(view.read(cx).update_ui.last_release.is_none());
        window.press("ctrl-k", cx);
        window.input("Changelog", cx);
        window.press("enter", cx);
        window.render_frame(cx);

        assert_eq!(view.read(cx).active_modal, ActiveModal::Changelog);
        assert!(window.find("changelog-modal").visible());
        assert!(window.find(("changelog-release", 0usize)).visible());
        let last = multibot_core::changelog::releases().len() - 1;
        assert!(
            window
                .try_find(("changelog-release", last))
                .is_none_or(|section| !section.visible())
        );
        window.scroll(
            "changelog-scroll",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.0), px(-10000.0))),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find(("changelog-release", last)).visible());

        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(window.try_find("changelog-modal").is_none());
        window.press("ctrl-k", cx);
        window.input("Changelog", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(window.find("changelog-modal").visible());
        window.click("close-changelog", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_shortcut_opens_only_workspaces_and_switches_with_enter(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("alt-shift-w", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        let rows = view.read(cx).build_palette_rows("", now_unix_ms());
        let names: Vec<_> = rows
            .iter()
            .map(|row| match row {
                PaletteRow::Workspace { name, .. } => name.as_str(),
                other => panic!("workspace switcher contains {other:?}"),
            })
            .collect();
        assert_eq!(&names[..4], &["Frequent", "All", "Favorites", "Proactive"]);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_view,
            multibot_core::workspaces::WorkspaceView::Frequent
        );
        assert!(
            !view
                .read(cx)
                .inputs
                .palette_input
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_main_palette_entry_and_search_prioritize_same_named_session(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let workspace_id = view.update(cx, |v, cx| {
            v.connection.sessions = vec![SessionSummary {
                id: "same-name".into(), title: "Shared name".into(),
                agent: AgentKind::Claude, ..Default::default()
            }];
            let ws = v.sidebar_state.workspace_store.create_workspace("Shared name", None).unwrap();
            cx.notify();
            ws.id
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert!(window.try_find("pal-cmd-workspaces").is_some());
        window.input("Shared name", cx);
        window.render_frame(cx);
        let rows = view.read(cx).build_palette_rows("Shared name", now_unix_ms());
        let session = rows.iter().position(|r| matches!(r, PaletteRow::Session { .. })).unwrap();
        let workspace = rows.iter().position(|r| matches!(r, PaletteRow::Workspace { workspace_id: id, .. } if id == &workspace_id)).unwrap();
        assert!(session < workspace);
        window.press("ctrl-k", cx);
        window.input("Workspaces", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).build_palette_rows("", now_unix_ms()).iter()
            .all(|r| matches!(r, PaletteRow::Workspace { .. })));
        assert_eq!(view.read(cx).inputs.palette_input.read(cx).value().as_ref(), "");
        window.input("Shared name", cx);
        window.render_frame(cx);
        window.click("pal-ws-0", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.active_workspace_id, workspace_id);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        window.press("alt-shift-w", cx);
        window.render_frame(cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert!(window.try_find("pal-cmd-workspaces").is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    }).unwrap();
}

#[gpui_kit::test]
fn palette_empty_query_keeps_pal_cmd_inbox_visible_and_supports_tab_context(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);

        // Backward-compat contract (`app.rs:639`): pal-cmd-inbox MUST be visible in 520px viewport
        assert!(window.find("pal-cmd-inbox").visible());

        // Seed sessions and verify recent-session hop-back + tab-context banner
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![
                SessionSummary {
                    id: "s1".into(),
                    agent: AgentKind::Claude,
                    title: "Current Session".into(),
                    source_path: "/tmp/s1.jsonl".into(),
                    updated_at_ms: 5_000,
                    ..Default::default()
                },
                SessionSummary {
                    id: "s2".into(),
                    agent: AgentKind::Codex,
                    title: "Previous Session".into(),
                    source_path: "/tmp/s2.jsonl".into(),
                    updated_at_ms: 4_000,
                    ..Default::default()
                },
            ];
            let k1 = v.session_key_for(&v.connection.sessions[0]);
            let k2 = v.session_key_for(&v.connection.sessions[1]);
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            v.sidebar_state.previous_session_key = Some(k2.clone());
            v.sidebar_state
                .workspace_store
                .record_session_view(&k2, 4_000);
            v.sidebar_state
                .workspace_store
                .record_session_view(&k1, 5_000);

            let rows = v.build_palette_rows("", 6_000);
            // First selectable row after "Recent sessions" header must be Previous Session
            assert_eq!(rows[0], PaletteRow::Header("Recent sessions".into()));
            match &rows[1] {
                PaletteRow::Session { session_key, .. } => assert_eq!(session_key, &k2),
                other => panic!("expected previous session first, got {other:?}"),
            }

            // Open tab-context mode for s2
            v.open_palette_tab_context(k2, window, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("palette-context-banner").is_some());

        // Click favorite action in tab-context mode
        window.click("pal-cmd-favorite", cx);
        window.render_frame(cx);

        let (modal, is_fav) = view.read_with(cx, |v, _| {
            let k2 = v.session_key_for(&v.connection.sessions[1]);
            (
                v.active_modal,
                v.sidebar_state.workspace_store.is_favorite(&k2),
            )
        });
        assert_eq!(modal, ActiveModal::None);
        assert!(is_fav);
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_typed_query_ranks_delete_session_and_records_frecency(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let now = 100_000_000_i64;
            // Record heavy usage on workspace.delete, then verify "del" still boosts session.delete
            for _ in 0..20 {
                v.palette_state
                    .stats
                    .record_command_use("workspace.delete", now - 1_000);
            }
            let rows = v.build_palette_rows("del", now);
            assert!(!rows.is_empty());
            match &rows[0] {
                PaletteRow::Command { id, .. } => assert_eq!(id, "session.delete"),
                other => panic!("expected session.delete first on 'del', got {other:?}"),
            }

            // Execute pal-cmd-sidebar -> records usage & cycles sidebar
            v.execute_palette_row(
                PaletteRow::Command {
                    id: "pal-cmd-sidebar".into(),
                    label: "Cycle Sidebar".into(),
                    chord: "Ctrl+Shift+B".into(),
                    category: PaletteCategory::SidebarAndTabs,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                },
                now,
                Some(window),
                cx,
            );
            assert_eq!(v.sidebar_state.mode, SidebarMode::Collapsed);
            assert_eq!(v.palette_state.stats.usage_for("pal-cmd-sidebar").count, 1);
        });
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_populated_scrolls_pal_cmd_inbox_into_view_and_supports_global_exclude_and_group_toggle(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let now = 200_000_000_i64;
            // Seed >5 recent sessions + >10 Most Used commands (excluding pal-cmd-inbox)
            for i in 0..7 {
                let s = SessionSummary {
                    id: format!("s{i}"),
                    agent: AgentKind::Claude,
                    title: format!("Populated Session {i}"),
                    source_path: format!("/tmp/s{i}.jsonl"),
                    updated_at_ms: now - (i as i64) * 100,
                    ..Default::default()
                };
                let key = v.session_key_for(&s);
                v.connection.sessions.push(s);
                v.sidebar_state
                    .workspace_store
                    .record_session_view(&key, now - (i as i64) * 50);
            }
            v.selection.selected_session = Some(v.connection.sessions[0].clone());

            let most_used_ids = [
                "pal-cmd-rename",
                "pal-cmd-favorite",
                "pal-cmd-pin",
                "pal-cmd-mark-unread",
                "pal-cmd-waiting",
                "pal-cmd-undo-waiting",
                "pal-cmd-ws-starred",
                "pal-cmd-ws-new",
                "pal-cmd-window",
                "pal-cmd-sidebar",
                "pal-cmd-settings",
            ];
            for (i, cid) in most_used_ids.iter().enumerate() {
                v.palette_state
                    .stats
                    .record_command_use(cid, now - (i as i64) * 10);
            }

            // Verify pal-cmd-inbox-exclude is globally reachable
            let exclude_rows = v.build_palette_rows("never show", now);
            assert!(exclude_rows.iter().any(|r| matches!(
                r,
                PaletteRow::Command { id, .. } if id == "pal-cmd-inbox-exclude"
            )));

            // Verify pal-cmd-group-toggle collapses group (no-op when ungrouped)
            let k0 = v.session_key_for(&v.connection.sessions[0]);
            let gid = v
                .sidebar_state
                .workspace_store
                .toggle_group_for_session(
                    &k0,
                    multibot_core::workspaces::DEFAULT_WORKSPACE_ID,
                    None,
                    "Backend",
                )
                .unwrap();
            v.execute_palette_row(
                PaletteRow::Command {
                    id: "pal-cmd-group-toggle".into(),
                    label: "Collapse / expand session group".into(),
                    chord: "Ctrl+G".into(),
                    category: PaletteCategory::SidebarAndTabs,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                },
                now,
                Some(window),
                cx,
            );
            assert!(
                v.sidebar_state
                    .workspace_store
                    .groups
                    .iter()
                    .find(|g| g.id == gid)
                    .unwrap()
                    .collapsed
            );

            // Open populated palette with empty query
            v.open_palette(window, cx);
        });
        window.render_frame(cx);

        // Compute selectable index of pal-cmd-inbox and scroll directly to it via Down navigation
        let target_selectable = view.read_with(cx, |v, _| {
            let rows = v.build_palette_rows("", now_unix_ms());
            rows.iter()
                .filter(|r| !matches!(r, PaletteRow::Header(_)))
                .position(|r| matches!(r, PaletteRow::Command { id, .. } if id == "pal-cmd-inbox"))
                .expect("pal-cmd-inbox must be present in empty-query palette")
        });
        assert!(target_selectable >= 15);

        // Simulate pressing Down until selected_index reaches pal-cmd-inbox
        view.update(cx, |v, cx| {
            let rows = v.build_palette_rows("", now_unix_ms());
            v.palette_state.selected_index = target_selectable;
            v.scroll_palette_to_selected(&rows);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("pal-cmd-inbox").visible());

        // Verify Up clamps stale out-of-range selected_index immediately on first press
        view.update(cx, |v, cx| {
            v.palette_state.selected_index = 999;
            let ev = KeyDownEvent {
                keystroke: gpui_kit::Keystroke::parse("up").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            v.handle_palette_capture_keydown(&ev, window, cx);
            let count = v
                .build_palette_rows("", now_unix_ms())
                .into_iter()
                .filter(|r| !matches!(r, PaletteRow::Header(_)))
                .count();
            assert_eq!(v.palette_state.selected_index, count - 2);
        });

        // Verify CloseOverlay clears tab context and closes palette
        view.update(cx, |v, cx| {
            let k0 = v.session_key_for(&v.connection.sessions[0]);
            v.open_palette_tab_context(k0, window, cx);
        });
        window.render_frame(cx);
        let input_fh = view.read_with(cx, |v, cx| v.inputs.palette_input.read(cx).focus_handle(cx));
        input_fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        let (modal, tab_ctx) = view.read_with(cx, |v, _| {
            (
                v.active_modal,
                v.palette_state
                    .mode
                    .target_session_key()
                    .map(str::to_string),
            )
        });
        assert_eq!(modal, ActiveModal::None);
        assert!(tab_ctx.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_real_keypress_arrows_backspace_enter_focus_and_copy_id(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let s1 = SessionSummary {
        id: "pal-key-1".into(),
        agent: AgentKind::Claude,
        title: "Alpha Chat".into(),
        updated_at_ms: 20_000,
        ..Default::default()
    };
    let s2 = SessionSummary {
        id: "pal-key-2".into(),
        agent: AgentKind::Codex,
        title: "Beta Chat".into(),
        updated_at_ms: 19_000,
        ..Default::default()
    };

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.history.messages = vec![multibot_proto::ChatMessage {
                id: "tbl-1".into(),
                role: multibot_proto::MessageRole::Assistant,
                text: "| Col A | Col B |\n| --- | --- |\n| r1a | r1b |\n| r2a | r2b |\n| r3a | r3b |\n| r4a | r4b |\n| r5a | r5b |\n| r6a | r6b |\n| r7a | r7b |\n| r8a | r8b |\n| r9a | r9b |\n| r10a | r10b |\n| r11a | r11b |\n| r12a | r12b |\n| r13a | r13b |\n| r14a | r14b |\n| r15a | r15b |\n| r16a | r16b |\n| r17a | r17b |\n| r18a | r18b |\n| r19a | r19b |\n| r20a | r20b |\n| r21a | r21b |\n| r22a | r22b |\n| r23a | r23b |\n| r24a | r24b |".into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Open Ctrl+K (focuses palette-search Input) and navigate with REAL down/up keypresses
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert_eq!(view.read(cx).palette_state.selected_index, 0);

        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.selected_index,
            1,
            "Real Down keypress while palette-search Input is focused must advance selection"
        );

        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.selected_index,
            0,
            "Real Up keypress while palette-search Input is focused must move selection up"
        );

        // 2. Tab-context Backspace: edits text when non-empty, exits tab-context when empty
        let k1 = view.read(cx).session_key_for(&s1);
        view.update(cx, |v, cx| {
            v.open_palette_tab_context(k1.clone(), window, cx);
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("a", window, cx);
            });
        });
        window.render_frame(cx);

        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inputs.palette_input.read(cx).value().as_ref(), "");
        assert_eq!(
            view.read(cx).palette_state.mode.target_session_key(),
            Some(k1.as_str()),
            "Backspace on non-empty query must delete text without exiting tab-context mode"
        );

        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::Global,
            "Backspace on empty query must exit tab-context mode"
        );

        // 3. Copy Chat ID via real Enter writes session key to clipboard
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("copy chat id", window, cx);
                inp.focus(window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        let clip_text = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(
            clip_text.as_deref(),
            Some(k1.as_str()),
            "pal-cmd-copy-id must copy the canonical session ID to the clipboard"
        );

        // 4. Expand Table via real Enter passes Some(window) and focuses TableModal for scrolling
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("expand table", window, cx);
                inp.focus(window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).table_modal_state.is_open());
        window.press("down", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).table_modal_state.scroll.y > 0,
            "Enter on Expand Table in Ctrl+K must focus table modal so Down scrolls it immediately"
        );

        // Close table modal
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).table_modal_state.is_open());

        // 5. Open Cross-workspace Inbox via real Enter focuses Inbox so vim `j` works immediately
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("open cross-workspace inbox", window, cx);
                inp.focus(window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "Enter on Open Cross-workspace Inbox in Ctrl+K must focus Inbox immediately"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn permission_picker_changes_only_active_session_and_defaults_to_full_access(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let session = SessionSummary {
            id: "permissions".into(),
            agent: AgentKind::Claude,
            ..Default::default()
        };
        view.update(cx, |v, _| {
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            let key = v.session_key_for(&session);
            v.chat_state.composer_options.entry(key).or_default().model = Some("opus".into());
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-permission-0").checked(), Some(true));
        assert_eq!(
            window.find("composer-permission-0").label(),
            Some("Full access")
        );
        window.click("attach-file-btn", cx);
        for (id, expected) in [
            ("pal-permission-auto", Some(PermissionLevel::Auto)),
            ("pal-permission-ask", Some(PermissionLevel::Ask)),
            ("pal-permission-full-access", None),
        ] {
            window.press("ctrl-k", cx);
            window.input("Change permission mode", cx);
            window.render_frame(cx);
            assert!(window.find("pal-cmd-permission-mode").visible());
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(matches!(
                view.read(cx).palette_state.mode,
                crate::palette::PaletteMode::PermissionPicker
            ));
            assert!(window.find(id).visible());
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_modal, ActiveModal::None);
            let options = view.read(cx).active_composer_options();
            assert_eq!(options.permission, expected);
            assert_eq!(options.model.as_deref(), Some("opus"));
            assert!(
                view.read(cx)
                    .notice
                    .as_ref()
                    .unwrap()
                    .contains("Permission mode:")
            );
        }
        window.press("ctrl-k", cx);
        window.input("yolo", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert!(!matches!(
            view.read(cx).palette_state.mode,
            crate::palette::PaletteMode::PermissionPicker
        ));
        assert!(window.find("pal-cmd-permission-mode").visible());
        window.press("escape", cx);
        view.update(cx, |v, cx| {
            let key = v.session_key_for(&session);
            v.chat_state
                .composer_options
                .get_mut(&key)
                .unwrap()
                .permission = Some(PermissionLevel::FullAccess);
            cx.notify();
        });
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-permission-0").checked(), Some(true));
        window.click("composer-permission-1", cx);
        assert_eq!(
            view.read(cx).active_composer_options().permission,
            Some(PermissionLevel::Ask)
        );
        window.click("composer-permission-0", cx);
        assert_eq!(view.read(cx).active_composer_options().permission, None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_attach_reactivates_shells_and_promotes_them_in_all(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, SessionLifecycle, WorkspaceView};
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        for server_shells in [false, true] {
            for lifecycle in ["quiet", "done", "hibernated", "archived", "dissolved"] {
                let before = now_unix_ms();
                let key = view.update(cx, |v, _| {
                    let shell = SessionSummary {
                        id: "recover-shell".into(), title: "Recover shell".into(),
                        agent: AgentKind::Shell, shell_attached: Some(false),
                        archived: lifecycle == "archived", updated_at_ms: 100,
                        ..Default::default()
                    };
                    let key = v.session_key_for(&shell);
                    v.connection.sessions = vec![shell.clone(), SessionSummary {
                        id: "recent-chat".into(), title: "Recent chat".into(),
                        updated_at_ms: 1_000, ..Default::default()
                    }];
                    let store = &mut v.sidebar_state.workspace_store;
                    store.move_to_inbox(&key);
                    match lifecycle {
                        "done" => store.archive_to_waiting_session(&key, 100, &shell),
                        "hibernated" => store.hibernate_session(&key, &shell, Some(before + 60_000), None, false),
                        "dissolved" => store.dissolve_session(&key, 100),
                        _ => {},
                    }
                    let workspace = store.effective_workspace_id(&key);
                    store.snooze_workspace(&workspace, before + 60_000, before).unwrap();
                    v.palette_state.mode = if server_shells { PaletteMode::ServerShells } else { PaletteMode::Global };
                    v.active_modal = ActiveModal::Palette;
                    key
                });
                view.update(cx, |v, cx| {
                    v.execute_palette_row(PaletteRow::Session {
                        session_key: key.clone(), title: "Recover shell".into(), agent: AgentKind::Shell,
                        cwd: None, workspace_name: "Server".into(), match_rank: 0, frecency: 0,
                    }, before, Some(window), cx);
                    let selected = v.selection.selected_session.as_ref().unwrap();
                    assert_eq!(selected.id, "recover-shell");
                    assert!(!selected.archived);
                    let store = &v.sidebar_state.workspace_store;
                    assert_eq!(store.session_lifecycle(&key, selected, before), SessionLifecycle::Active);
                    assert!(store.session_meta[&key].last_input_ms.unwrap() >= before);
                    assert!(!store.waiting_sessions.contains_key(&key));
                    let workspace = store.effective_workspace_id(&key);
                    assert!(!store.workspace_by_id(&workspace).unwrap().is_snoozed_at(before));
                    let layout = store.compute_sidebar_layout_with_options(
                        ALL_WORKSPACES_ID, WorkspaceView::All, &v.session_inputs(), false, Some(&key), before,
                    );
                    assert_eq!(layout.flat_display_order[0], key);
                    assert_eq!(layout.flat_display_order.len(), 2);
                });
                let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
                if matches!(lifecycle, "archived" | "dissolved") {
                    assert!(requests.iter().any(|r| matches!(r, ClientRequest::UnarchiveSession { session_id } if session_id == "recover-shell")));
                }
            }
        }
    }).unwrap();
}

#[gpui_kit::test]
fn server_shell_labels_distinguish_active_background_and_live(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = [Some(true), Some(false), None]
                .into_iter()
                .enumerate()
                .map(|(i, attached)| SessionSummary {
                    id: format!("shell-{i}"),
                    title: format!("Shell {i}"),
                    agent: AgentKind::Shell,
                    shell_attached: attached,
                    ..Default::default()
                })
                .collect();
            v.palette_state.mode = crate::palette::PaletteMode::ServerShells;
            let rows = v.build_palette_rows("", now_unix_ms());
            assert_eq!(rows.len(), 3);
            for (i, label) in ["Active", "Background", "Live"].into_iter().enumerate() {
                assert!(rows.iter().any(
                    |row| matches!(row, PaletteRow::Session { title, workspace_name, .. }
                    if title.contains(&format!("shell-{i}")) && workspace_name.ends_with(label))
                ));
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn global_palette_restores_inactive_chats_without_reordering_passive_active_visits(
    cx: &mut TestAppContext,
) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_view(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        for state in ["active", "done", "hibernated", "archived"] {
            view.update(cx, |v, cx| {
                let session = SessionSummary {
                    id: state.into(),
                    agent: AgentKind::Claude,
                    archived: state == "archived",
                    ..Default::default()
                };
                let key = v.session_key_for(&session);
                v.connection.sessions = vec![session.clone()];
                let now = now_unix_ms();
                match state {
                    "done" => v
                        .sidebar_state
                        .workspace_store
                        .archive_to_waiting_session(&key, now, &session),
                    "hibernated" => v.sidebar_state.workspace_store.hibernate_session(
                        &key,
                        &session,
                        Some(now + 60_000),
                        None,
                        false,
                    ),
                    _ => {}
                }
                v.execute_palette_row(
                    PaletteRow::Session {
                        session_key: key.clone(),
                        title: state.into(),
                        agent: session.agent,
                        cwd: None,
                        workspace_name: "General".into(),
                        match_rank: 0,
                        frecency: 0,
                    },
                    now,
                    Some(window),
                    cx,
                );
                let selected = v.selection.selected_session.as_ref().unwrap();
                let store = &v.sidebar_state.workspace_store;
                assert_eq!(
                    store.session_lifecycle(&key, selected, now),
                    SessionLifecycle::Active
                );
                assert_eq!(
                    store.session_meta[&key].last_input_ms.is_some(),
                    state != "active"
                );
            });
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn global_palette_search_and_enter_restore_done_and_hibernated_chats(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        for state in ["active", "done", "archived", "hibernated", "snoozed", "killed", "dissolved"] {
            let now = now_unix_ms();
            let (key, workspace_id) = view.update(cx, |v, _| {
                let session = SessionSummary {
                    id: state.into(),
                    title: "Find lifecycle chat".into(),
                    agent: AgentKind::Claude,
                    archived: matches!(state, "archived" | "killed"),
                    archive_kill_process: state == "killed",
                    ..Default::default()
                };
                let key = v.session_key_for(&session);
                v.connection.sessions = vec![session.clone()];
                v.selection.selected_session = None;
                let store = &mut v.sidebar_state.workspace_store;
                let workspace = store.create_workspace(state, None).unwrap();
                store.assign_session_workspace(&key, &workspace.id);
                match state {
                    "done" => store.archive_to_waiting_session(&key, now, &session),
                    "hibernated" => store.hibernate_session(&key, &session, Some(now + 60_000), None, false),
                    "dissolved" => store.dissolve_session(&key, now),
                    _ => {}
                }
                if matches!(state, "done" | "archived" | "hibernated" | "snoozed") {
                    store.snooze_workspace(&workspace.id, now + 60_000, now).unwrap();
                }
                store.record_session_view(&key, now);
                (key, workspace.id)
            });
            window.press("ctrl-k", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
            view.update(cx, |v, cx| {
                let recent = v.build_palette_rows("", now);
                assert_eq!(recent.iter().any(|row| matches!(row, PaletteRow::Session { session_key, .. } if session_key == &key)), state == "active");
                v.inputs.palette_input.update(cx, |input, cx| {
                    input.set_value("Find lifecycle chat", window, cx);
                    input.focus(window, cx);
                });
            });
            window.render_frame(cx);
            let rows = view.read_with(cx, |v, _| v.build_palette_rows("Find lifecycle chat", now));
            if matches!(state, "killed" | "dissolved") {
                assert!(!rows.iter().any(|row| matches!(row, PaletteRow::Session { .. })), "{state}");
                window.press("escape", cx);
                window.render_frame(cx);
                continue;
            }
            let label = match state {
                "done" | "archived" => format!("{state} · Done"),
                "hibernated" | "snoozed" => format!("{state} · Hibernated"),
                _ => state.to_string(),
            };
            assert!(matches!(&rows[..], [PaletteRow::Session { session_key, workspace_name, .. }] if session_key == &key && workspace_name == &label), "{state}: {rows:?}");
            window.press("enter", cx);
            window.render_frame(cx);
            view.read_with(cx, |v, _| {
                assert_eq!(v.active_modal, ActiveModal::None, "{state}");
                let selected = v.selection.selected_session.as_ref().unwrap();
                assert_eq!(selected.id, state);
                assert!(!selected.archived);
                let store = &v.sidebar_state.workspace_store;
                assert_eq!(store.session_lifecycle(&key, selected, now), SessionLifecycle::Active);
                assert!(!store.workspace_by_id(&workspace_id).unwrap().is_snoozed_at(now));
                assert_eq!(store.session_meta[&key].last_input_ms.is_some(), state != "active");
            });
            let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            if state == "archived" {
                assert!(requests.iter().any(|request| matches!(request, ClientRequest::UnarchiveSession { session_id } if session_id == state)));
            }
        }
    }).unwrap();
}

#[gpui_kit::test]
fn palette_copy_and_reply_use_focused_message_or_latest(cx: &mut TestAppContext) {
    use multibot_proto::{ChatMessage, MessageRole};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "palette-messages".into(),
                ..Default::default()
            });
            v.history.messages = ["First message", "Latest reply"]
                .into_iter()
                .enumerate()
                .map(|(i, text)| ChatMessage {
                    id: format!("message-{i}"),
                    role: MessageRole::Assistant,
                    text: text.into(),
                    ..Default::default()
                })
                .collect();
            v.chat_state.focused_message_idx = Some(0);
            cx.notify();
        });
        window.render_frame(cx);
        let (copy, reply) = view.read_with(cx, |v, _| {
            let catalog = v.build_palette_command_catalog(now_unix_ms());
            (
                catalog
                    .iter()
                    .find(|item| item.label == "Copy message")
                    .unwrap()
                    .id
                    .clone(),
                catalog
                    .iter()
                    .find(|item| item.label == "Reply to message")
                    .unwrap()
                    .id
                    .clone(),
            )
        });
        for (id, expected) in [
            (copy.as_str(), "First message"),
            (reply.as_str(), "First message"),
        ] {
            view.update(cx, |v, cx| {
                v.active_modal = ActiveModal::Palette;
                v.execute_palette_row(
                    PaletteRow::Command {
                        id: id.into(),
                        label: String::new(),
                        chord: String::new(),
                        category: PaletteCategory::ChatView,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    },
                    now_unix_ms(),
                    Some(window),
                    cx,
                );
            });
            if id == copy {
                assert_eq!(
                    cx.read_from_clipboard().unwrap().text().as_deref(),
                    Some(expected)
                );
            } else {
                assert_eq!(
                    view.read(cx)
                        .chat_state
                        .reply_quote
                        .as_ref()
                        .unwrap()
                        .full_text,
                    expected
                );
            }
        }
        view.update(cx, |v, cx| {
            v.chat_state.focused_message_idx = None;
            v.execute_palette_row(
                PaletteRow::Command {
                    id: reply,
                    label: String::new(),
                    chord: String::new(),
                    category: PaletteCategory::ChatView,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                },
                now_unix_ms(),
                Some(window),
                cx,
            );
        });
        assert_eq!(
            view.read(cx)
                .chat_state
                .reply_quote
                .as_ref()
                .unwrap()
                .full_text,
            "Latest reply"
        );
    })
    .unwrap();
}

/// Left edge of the Command Palette text that reads exactly `needle`.
fn palette_text_lead(window: &gpui_kit::Window, needle: &str) -> gpui_kit::Pixels {
    let modal = gpui_kit::ElementId::from("palette-modal");
    gpui_kit::base::test_support::texts(window)
        .into_iter()
        .find(|text| text.visible() && text.text() == needle && text.path().contains(&modal))
        .unwrap_or_else(|| panic!("missing palette text {needle:?}"))
        .bounds()
        .origin
        .x
}

/// The palette has one leading edge. Search text, the sub-view breadcrumb,
/// section headers, and row labels all share it without a leading icon column.
#[gpui_kit::test]
fn palette_search_breadcrumb_headers_and_labels_share_one_leading_edge(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let now = 300_000_000_i64;
        view.update(cx, |v, cx| {
            // Include a session alongside commands to check their shared text edge.
            let session = SessionSummary {
                id: "s1".into(),
                agent: AgentKind::Claude,
                title: "Recent Session".into(),
                source_path: "/tmp/s1.jsonl".into(),
                updated_at_ms: now,
                ..Default::default()
            };
            let key = v.session_key_for(&session);
            v.connection.sessions = vec![session];
            v.sidebar_state
                .workspace_store
                .record_session_view(&key, now);
            // "Most used" rows are commands: they carry no glyph of their own.
            for cid in ["pal-cmd-sidebar", "pal-cmd-settings"] {
                v.palette_state.stats.record_command_use(cid, now);
            }
            v.sidebar_state
                .workspace_store
                .create_workspace("Alignment workspace", None)
                .unwrap();
            v.open_palette(window, cx);
        });
        window.render_frame(cx);

        let header = palette_text_lead(window, "Recent sessions");
        let session_label = palette_text_lead(window, "Recent Session");
        let command_label = palette_text_lead(window, "Cycle Sidebar");
        assert_eq!(
            session_label, command_label,
            "a Most used command label starts off the session label column"
        );
        assert!(
            (session_label.as_f32() - header.as_f32()).abs() <= 1.0,
            "session and command labels must start on the header's leading edge"
        );
        let session_row = gpui_kit::ElementId::from("pal-sess-0");
        let session_texts: Vec<_> = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|text| text.visible() && text.path().contains(&session_row))
            .collect();
        assert!(
            session_texts
                .iter()
                .any(|text| text.text() == "Recent Session")
        );
        assert!(
            session_texts
                .iter()
                .all(|text| text.text() != AgentKind::Claude.glyph()),
            "session rows must not render an agent icon"
        );

        // The search row owns the gutter, so the caret and placeholder start on
        // the lead line instead of 2px past it.
        let search = window.find("palette-search-row");
        assert_eq!(
            search.bounds().origin.x.as_f32() + PALETTE_LEAD_INSET,
            header.as_f32(),
            "search text must start on the palette lead line"
        );

        window.input("Alignment workspace", cx);
        window.render_frame(cx);
        assert!(
            (palette_text_lead(window, "Alignment workspace").as_f32() - header.as_f32()).abs()
                <= 1.0,
            "global workspace labels must start on the palette lead line"
        );

        // The Workspaces sub-view lists workspaces alone, so its breadcrumb and
        // its labels both start on the lead line, with no icon column.
        view.update(cx, |v, cx| {
            v.open_workspace_switcher(window, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            palette_text_lead(window, "Workspaces"),
            header,
            "the Workspaces breadcrumb title must start on the palette lead line"
        );
        assert_eq!(
            palette_text_lead(window, "All"),
            header,
            "a Workspaces row label must start on the palette lead line"
        );

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.open_palette(window, cx);
            v.palette_state.mode = crate::palette::PaletteMode::DraftProjectPicker {
                scope: DraftLauncherScope::All,
            };
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            (palette_text_lead(window, "No project").as_f32() - header.as_f32()).abs() <= 1.0,
            "project labels must start on the palette lead line"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_server_shells_escape_then_tab_context_does_not_leak(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let key = view.update(cx, |v, cx| {
            let chat = SessionSummary {
                id: "palette-leak-chat".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            let key = v.session_key_for(&chat);
            v.connection.sessions = vec![
                chat.clone(),
                SessionSummary {
                    id: "palette-leak-shell".into(),
                    agent: AgentKind::Shell,
                    ..Default::default()
                },
            ];
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(chat);
            v.open_palette(window, cx);
            key
        });
        window.render_frame(cx);
        window.input("Server shells", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::ServerShells);
        window.press("escape", cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::Global);
        view.update(cx, |v, cx| {
            v.open_palette_tab_context(key.clone(), window, cx)
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode.target_session_key(),
            Some(key.as_str())
        );
        let rows = view.read(cx).build_palette_rows("", now_unix_ms());
        assert!(
            rows.iter().any(
                |row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-copy-id")
            )
        );
        assert!(!rows.iter().any(|row| matches!(
            row,
            PaletteRow::Session {
                agent: AgentKind::Shell,
                ..
            }
        )));
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_escape_clears_every_submode_before_ctrl_k(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for mode in [
            PaletteMode::ProviderPicker, PaletteMode::PermissionPicker,
            PaletteMode::ProactivePicker { session_key: "chat".into() },
            PaletteMode::DraftProjectPicker { scope: DraftLauncherScope::All },
            PaletteMode::ServerShells,
            PaletteMode::ShellKillConfirm { target: "shell".into() },
            PaletteMode::Workspaces,
            PaletteMode::TabContext { target_session_key: "chat".into() },
            PaletteMode::DissolveWorkspace { workspace_id: "workspace".into() },
            PaletteMode::HostPicker(SessionHostPicker { agent: AgentKind::Claude, hosts: vec!["a".into(), "b".into()] }),
            PaletteMode::DirectoryPicker(SessionDirectoryPicker { agent: AgentKind::Claude, host: "a".into(), directories: vec!["/repo".into()] }),
            PaletteMode::Reminder { target: ReminderTarget::Sessions(vec!["chat".into()]), wake_on_reply: true, query_clock: Some(("tomorrow".into(), 1)) },
        ] {
            view.update(cx, |v, cx| {
                v.open_palette(window, cx);
                v.palette_state.mode = mode.clone();
                v.palette_state.selected_index = 7;
            });
            window.render_frame(cx);
            window.press("escape", cx);
            assert_eq!(view.read(cx).active_modal, ActiveModal::None, "{mode:?}");
            assert_eq!(view.read(cx).palette_state.mode, PaletteMode::Global, "{mode:?}");
            assert_eq!(view.read(cx).palette_state.selected_index, 0);
            window.press("ctrl-k", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
            assert_eq!(view.read(cx).palette_state.mode, PaletteMode::Global);
            assert!(view.read(cx).inputs.palette_input.read(cx).value().is_empty());
            assert!(view.read(cx).build_palette_rows("", now_unix_ms()).iter().any(|row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-server-shells")));
        }
    }).unwrap();
}

#[gpui_kit::test]
fn palette_backspace_exits_shell_confirmation_to_server_shells(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.open_palette(window, cx);
            v.palette_state.mode = PaletteMode::ShellKillConfirm {
                target: "shell".into(),
            };
        });
        window.render_frame(cx);
        window.press("backspace", cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::ServerShells);
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_draft_project_completion_closes_when_draft_disappears(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.open_palette(window, cx);
            v.palette_state.mode = PaletteMode::DraftProjectPicker {
                scope: DraftLauncherScope::All,
            };
            v.chat_state.draft_session = None;
            v.execute_palette_row(
                PaletteRow::Command {
                    id: "pal-draft-project:[\"host\",null]".into(),
                    label: "host".into(),
                    chord: String::new(),
                    category: PaletteCategory::Sessions,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                },
                now_unix_ms(),
                Some(window),
                cx,
            );
            assert_eq!(v.active_modal, ActiveModal::None);
            assert_eq!(v.palette_state.mode, PaletteMode::Global);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_server_shell_completion_closes_when_shell_is_unavailable(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.open_palette(window, cx);
            v.palette_state.mode = PaletteMode::ServerShells;
            v.execute_palette_row(
                PaletteRow::Session {
                    session_key: "missing-shell".into(),
                    title: "Shell".into(),
                    agent: AgentKind::Shell,
                    cwd: None,
                    workspace_name: "host".into(),
                    match_rank: 0,
                    frecency: 0,
                },
                now_unix_ms(),
                Some(window),
                cx,
            );
            assert_eq!(v.active_modal, ActiveModal::None);
            assert_eq!(v.palette_state.mode, PaletteMode::Global);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_favicon_upload_and_clear_commands_use_native_dialog(cx: &mut TestAppContext) {
    let icons_workspace_id = "icons".to_string();
    let dir =
        std::env::temp_dir().join(format!("multibot-palette-favicons-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("icon.png");
    std::fs::write(&source, include_bytes!("test_fixtures/favicon-red.png")).unwrap();
    let (handle, view) = open_view(cx);
    let key = cx
        .update_window(handle, |_, _, cx| {
            view.update(cx, |v, cx| {
                v.main_surface = MainSurface::Chat;
                let session = SessionSummary {
                    id: "favicon".into(),
                    agent: AgentKind::Claude,
                    title: "Favicon test".into(),
                    ..Default::default()
                };
                let key = v.session_key_for(&session);
                v.connection.sessions = vec![session.clone()];
                v.selection.selected_session = Some(session);
                let workspace = v
                    .sidebar_state
                    .workspace_store
                    .create_workspace("Icons", None)
                    .unwrap();
                v.sidebar_state
                    .workspace_store
                    .assign_session_workspace(&key, &workspace.id);
                v.sidebar_state.active_workspace_id = workspace.id;
                v.sidebar_state.favicon_dir_override = Some(dir.join("cache"));
                cx.notify();
                key
            })
        })
        .unwrap();
    for scope in ["workspace", "session"] {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("ctrl-k", cx);
            window.input(
                if scope == "workspace" {
                    "Set favicon for workspace"
                } else {
                    "Set session favicon"
                },
                cx,
            );
            window.render_frame(cx);
            window.click(
                gpui_kit::ElementId::Name(format!("pal-cmd-set-{scope}-favicon").into()),
                cx,
            );
        })
        .unwrap();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files);
            assert!(!options.directories);
            assert!(!options.multiple);
            assert_eq!(
                options.prompt.as_deref(),
                Some(format!("Choose {scope} favicon").as_str())
            );
            Some(vec![source.clone()])
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.sidebar_state.favicon_paths.len(), 1);
            assert!(
                v.sidebar_state
                    .workspace_store
                    .workspace_by_id(&icons_workspace_id)
                    .unwrap()
                    .favicon
                    .is_some()
            );
            if scope == "session" {
                assert!(
                    v.sidebar_state.workspace_store.session_meta[&key]
                        .favicon
                        .is_some()
                );
            }
        });
    }
    for scope in ["session", "workspace"] {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("ctrl-k", cx);
            window.input(
                if scope == "workspace" {
                    "Clear favicon for workspace"
                } else {
                    "Clear session favicon"
                },
                cx,
            );
            window.render_frame(cx);
            window.click(
                gpui_kit::ElementId::Name(format!("pal-cmd-clear-{scope}-favicon").into()),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        view.read_with(cx, |v, _| {
            if scope == "session" {
                assert!(v.sidebar_state.workspace_store.session_meta[&key].favicon.is_none());
                assert!(v.sidebar_state.workspace_store.resolve_session_favicon(&key).is_some());
            } else {
                assert!(v.sidebar_state.workspace_store.resolve_session_favicon(&key).is_none());
            }
            assert!(!v.build_palette_rows("favicon", now_unix_ms()).iter().any(|row| matches!(row, PaletteRow::Command { id, .. } if id == &format!("pal-cmd-clear-{scope}-favicon"))));
        });
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn palette_favicon_tab_context_targets_clicked_session_and_its_workspace(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let ws = v
                .sidebar_state
                .workspace_store
                .create_workspace("Target", None)
                .unwrap();
            v.sidebar_state
                .workspace_store
                .assign_session_workspace("target", &ws.id);
            v.sidebar_state
                .workspace_store
                .set_session_favicon("target", Some("session.png".into()));
            v.sidebar_state
                .workspace_store
                .set_workspace_favicon(&ws.id, Some("workspace.png".into()));
            v.open_palette_tab_context("target".into(), window, cx);
            assert_eq!(v.favicon_workspace_target(), Some(ws.id.clone()));
            for (id, scope) in [
                ("pal-cmd-clear-session-favicon", "session"),
                ("pal-cmd-clear-workspace-favicon", "workspace"),
            ] {
                v.open_palette_tab_context("target".into(), window, cx);
                let row = v
                    .build_palette_rows("favicon", now_unix_ms())
                    .into_iter()
                    .find(|row| matches!(row, PaletteRow::Command { id: found, .. } if found == id))
                    .unwrap();
                v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
                if scope == "session" {
                    assert!(
                        v.sidebar_state.workspace_store.session_meta["target"]
                            .favicon
                            .is_none()
                    );
                } else {
                    assert!(
                        v.sidebar_state
                            .workspace_store
                            .workspace_by_id(&ws.id)
                            .unwrap()
                            .favicon
                            .is_none()
                    );
                }
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_group_picker_scopes_to_target_workspace_not_active_filter(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, STARRED_WORKSPACE_ID};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![
                SessionSummary { id: "target".into(), agent: AgentKind::Claude, ..Default::default() },
                SessionSummary { id: "selected".into(), agent: AgentKind::Claude, ..Default::default() },
            ];
            v.selection.selected_session = Some(v.connection.sessions[1].clone());
            let target = v.session_key_for(&v.connection.sessions[0]);
            let selected = v.session_key_for(&v.connection.sessions[1]);
            let store = &mut v.sidebar_state.workspace_store;
            let workspace = store.create_workspace("Target workspace", None).unwrap();
            let other = store.create_workspace("Other workspace", None).unwrap();
            store.assign_session_workspace(&target, &workspace.id);
            store.assign_session_workspace(&selected, &other.id);
            let current = store.create_group(&workspace.id, "Current group", None);
            store.assign_session_group(&target, Some(&current.id));
            let available = store.create_group(&workspace.id, "Available group", None);
            let foreign = store.create_group(&other.id, "Foreign group", None);
            store.create_group(STARRED_WORKSPACE_ID, "Starred group", None);

            for active in [other.id.as_str(), ALL_WORKSPACES_ID, STARRED_WORKSPACE_ID] {
                v.sidebar_state.active_workspace_id = active.to_string();
                v.open_palette_tab_context(target.clone(), window, cx);
                let action = v.build_palette_rows("group", 100).into_iter().find(|row| {
                    matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-group-assign")
                }).unwrap();
                v.execute_palette_row(action, 100, Some(window), cx);
                assert_eq!(v.palette_state.mode, PaletteMode::AssignSessionGroup { session_key: target.clone() });
                let rows = v.build_palette_rows("", 100);
                let labels: Vec<_> = rows.iter().filter_map(|row| match row {
                    PaletteRow::Command { label, .. } => Some(label.as_str()),
                    _ => None,
                }).collect();
                assert_eq!(labels, vec!["Current group", "Available group", "Create new group...", "Remove from group"]);
                assert!(rows.iter().any(|row| matches!(row,
                    PaletteRow::Command { id, chord, .. } if id == &format!("pal-group-target:{}", current.id) && chord == "Current"
                )));
                assert!(v.build_palette_rows("available", 100).iter().any(|row| matches!(row,
                    PaletteRow::Command { id, .. } if id == &format!("pal-group-target:{}", available.id)
                )));
                // A stale or forged row from another workspace must also be rejected on execution.
                let mut invalid = rows[0].clone();
                if let PaletteRow::Command { id, .. } = &mut invalid {
                    *id = format!("pal-group-target:{}", foreign.id);
                }
                v.execute_palette_row(invalid, 100, Some(window), cx);
                assert_eq!(v.sidebar_state.workspace_store.session_meta[&target].group_id.as_deref(), Some(current.id.as_str()));
                assert!(v.sidebar_state.workspace_store.session_meta[&selected].group_id.is_none());
                assert_eq!(v.active_modal, ActiveModal::Palette);
            }
        });
    }).unwrap();
}

#[gpui_kit::test]
fn ctrl_k_group_picker_moves_between_groups_and_preserves_sync_clocks(cx: &mut TestAppContext) {
    use multibot_core::sync_store::export_sidebar_state;
    use multibot_core::workspaces::DEFAULT_WORKSPACE_ID;
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![SessionSummary {
                id: "move-group".into(), agent: AgentKind::Claude, ..Default::default()
            }];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            let key = v.session_key_for(&v.connection.sessions[0]);
            let store = &mut v.sidebar_state.workspace_store;
            let first = store.create_group(DEFAULT_WORKSPACE_ID, "First", None);
            let second = store.create_group(DEFAULT_WORKSPACE_ID, "Second", None);
            store.assign_session_group(&key, Some(&first.id));
            store.assign_session_group("other-member", Some(&first.id));
            store.toggle_pin(&key, PinScope::Workspace);
            let favicon_dir = std::env::temp_dir();
            let baseline = export_sidebar_state(store, &[], &favicon_dir, &Default::default(), 100);

            v.open_palette(window, cx);
            let action = v.build_palette_rows("group", 150).into_iter().find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-group-assign")
            }).unwrap();
            v.execute_palette_row(action, 150, Some(window), cx);
            let row = v.build_palette_rows("Second", 150).into_iter().find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == &format!("pal-group-target:{}", second.id))
            }).unwrap();
            v.execute_palette_row(row.clone(), 150, Some(window), cx);
            assert_eq!(v.active_modal, ActiveModal::None);
            let store = &v.sidebar_state.workspace_store;
            assert_eq!(store.session_meta[&key].group_id.as_deref(), Some(second.id.as_str()));
            assert!(!store.session_meta[&key].pinned);
            let layout = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &v.session_inputs(), false, 150);
            assert!(layout.groups.iter().any(|group| group.group.id == second.id && group.items.iter().any(|item| item.session_key == key)));
            let changed = export_sidebar_state(store, &[], &favicon_dir, &baseline, 150);
            assert_eq!(changed.groups, baseline.groups);
            assert_eq!(changed.workspaces, baseline.workspaces);
            assert_eq!(changed.session_meta["other-member"], baseline.session_meta["other-member"]);
            assert_eq!(changed.session_meta[&key].updated_at_ms, 150);

            // Selecting the current group again is idempotent, not an ungroup toggle.
            v.open_workspace_management_palette(PaletteMode::AssignSessionGroup { session_key: key.clone() }, Some(window), cx);
            v.execute_palette_row(row, 200, Some(window), cx);
            assert_eq!(v.sidebar_state.workspace_store.session_meta[&key].group_id.as_deref(), Some(second.id.as_str()));
            assert_eq!(export_sidebar_state(&v.sidebar_state.workspace_store, &[], &favicon_dir, &changed, 200), changed);
        });
    }).unwrap();
}

#[gpui_kit::test]
fn ctrl_k_group_picker_creates_named_group_and_rejects_blank(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let (key, workspace_id) = view.update(cx, |v, cx| {
            v.connection.sessions = vec![SessionSummary {
                id: "new-group".into(), agent: AgentKind::Claude, ..Default::default()
            }];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            let key = v.session_key_for(&v.connection.sessions[0]);
            let ws = v.sidebar_state.workspace_store.create_workspace("Project", None).unwrap();
            v.sidebar_state.workspace_store.assign_session_workspace(&key, &ws.id);
            v.open_palette(window, cx);
            let action = v.build_palette_rows("group", 100).into_iter().find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-group-assign")
            }).unwrap();
            v.execute_palette_row(action, 100, Some(window), cx);
            let row = v.build_palette_rows("", 100).into_iter().find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == "pal-group-create")
            }).unwrap();
            v.execute_palette_row(row, 100, Some(window), cx);
            (key, ws.id)
        });
        window.render_frame(cx);
        window.input("   ", cx);
        window.press("enter", cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::CreateSessionGroup { session_key: key.clone() });
        assert!(view.read(cx).sidebar_state.workspace_store.groups.is_empty());
        assert!(view.read(cx).sidebar_state.workspace_store.session_meta[&key].group_id.is_none());
        window.press("ctrl-a", cx);
        window.press("backspace", cx);
        window.press("backspace", cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::CreateSessionGroup {
                session_key: key.clone()
            },
            "empty Backspace must keep the new-group prompt open so the name can be retyped"
        );
        view.update(cx, |v, cx| {
            v.open_workspace_management_palette(
                PaletteMode::AssignSessionGroup {
                    session_key: key.clone(),
                },
                Some(window),
                cx,
            );
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::AssignSessionGroup {
                session_key: key.clone()
            }
        );
        view.update(cx, |v, cx| {
            let row = v.build_palette_rows("", 100).into_iter().find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == "pal-group-create")
            }).unwrap();
            v.execute_palette_row(row, 100, Some(window), cx);
        });
        window.input("  Backend  ", cx);
        window.press("enter", cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, ActiveModal::None);
        let store = &v.sidebar_state.workspace_store;
        assert_eq!(store.groups.len(), 1);
        assert_eq!(store.groups[0].name, "Backend");
        assert_eq!(store.groups[0].workspace_id, workspace_id);
        assert_eq!(store.session_meta[&key].group_id.as_deref(), Some(store.groups[0].id.as_str()));
    }).unwrap();
}

#[gpui_kit::test]
fn ctrl_k_group_picker_removes_session_to_recents_and_syncs_other_windows(cx: &mut TestAppContext) {
    use multibot_core::workspaces::DEFAULT_WORKSPACE_ID;
    use crate::state::SharedAppStore;
    cx.update(|cx| SharedAppStore::init(cx, multibot_core::MultibotSettings::default()));
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![SessionSummary {
                id: "remove-group".into(), agent: AgentKind::Claude, ..Default::default()
            }];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            let key = v.session_key_for(&v.connection.sessions[0]);
            let store = &mut v.sidebar_state.workspace_store;
            let group = store.create_group(DEFAULT_WORKSPACE_ID, "Team", None);
            store.assign_session_group(&key, Some(&group.id));
            store.toggle_pin(&key, PinScope::Workspace);
            v.open_palette(window, cx);
            let action = v.build_palette_rows("group", 100).into_iter().find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-group-assign")
            }).unwrap();
            v.execute_palette_row(action, 100, Some(window), cx);
            let row = v.build_palette_rows("", 100).into_iter().find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == "pal-group-remove")
            }).unwrap();
            v.execute_palette_row(row, 100, Some(window), cx);
            let store = &v.sidebar_state.workspace_store;
            assert_eq!(v.active_modal, ActiveModal::None);
            assert!(store.session_meta[&key].group_id.is_none());
            assert!(store.groups.iter().all(|g| g.id != group.id));
            let layout = store.compute_sidebar_layout(DEFAULT_WORKSPACE_ID, &v.session_inputs(), false, 100);
            assert!(layout.recents.iter().any(|row| row.session_key == key));
            assert!(layout.pinned_tiles.is_empty());
            assert_eq!(&cx.global::<SharedAppStore>().workspace_store, store);
            v.open_palette(window, cx);
            let action = v.build_palette_rows("group", 100).into_iter().find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-group-assign")
            }).unwrap();
            v.execute_palette_row(action, 100, Some(window), cx);
            let rows = v.build_palette_rows("", 100);
            assert!(!rows.iter().any(|row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-group-remove")));
            assert!(rows.iter().any(|row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-group-create")));
        });
    }).unwrap();
}

#[gpui_kit::test]
fn ctrl_k_moves_selected_session_to_workspace_directly_and_via_picker(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let (key, destination) = view.update(cx, |v, cx| {
            v.connection.sessions = vec![SessionSummary {
                id: "move-me".into(),
                title: "Move me".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            }];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            let ws = v
                .sidebar_state
                .workspace_store
                .create_workspace("Destination", None)
                .unwrap();
            cx.notify();
            (v.session_key_for(&v.connection.sessions[0]), ws.id)
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::Global);

        // Both the picker and the direct per-workspace command are reachable from Ctrl+K.
        let rows = view
            .read(cx)
            .build_palette_rows("move to workspace", now_unix_ms());
        assert!(rows.iter().any(
            |row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-move-ws-picker")
        ));
        let direct_id = format!("pal-cmd-move-ws:{destination}");
        assert!(rows.iter().any(
            |row| matches!(row, PaletteRow::Command { id, .. } if id == &direct_id)
        ));

        // The direct command moves the selected session while the palette is in Global mode.
        let direct = view
            .read(cx)
            .build_palette_rows("Destination", now_unix_ms())
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == &direct_id))
            .expect("direct move command must be listed");
        view.update(cx, |v, cx| {
            v.execute_palette_row(direct, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_workspace_id(&key),
            destination
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        // Move the chat back, then drive the picker mode end to end.
        view.update(cx, |v, _| {
            v.sidebar_state.workspace_store.assign_session_workspace(
                &key,
                multibot_core::workspaces::DEFAULT_WORKSPACE_ID,
            );
        });
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let picker = view
            .read(cx)
            .build_palette_rows("move to workspace", now_unix_ms())
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-move-ws-picker"))
            .expect("picker command must be listed");
        view.update(cx, |v, cx| {
            v.execute_palette_row(picker, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::MoveSessionToWorkspace {
                session_key: key.clone()
            }
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);

        let target_id = format!("pal-move-ws-target:{destination}");
        let target = view
            .read(cx)
            .build_palette_rows("Destination", now_unix_ms())
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == &target_id))
            .expect("picker must list the destination workspace");
        view.update(cx, |v, cx| {
            v.execute_palette_row(target, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_workspace_id(&key),
            destination
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_renames_active_workspace_prefilled(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let workspace_id = view.update(cx, |v, cx| {
            let ws = v
                .sidebar_state
                .workspace_store
                .create_workspace("Alpha", None)
                .unwrap();
            v.sidebar_state.active_workspace_id = ws.id.clone();
            cx.notify();
            ws.id
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let row = view
            .read(cx)
            .build_palette_rows("rename workspace", now_unix_ms())
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-ws-rename"))
            .expect("rename workspace must be listed in Ctrl+K");
        view.update(cx, |v, cx| {
            v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameWorkspace {
                workspace_id: workspace_id.clone()
            }
        );
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            "Alpha"
        );
        assert!(
            view.read(cx)
                .inputs
                .palette_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "rename mode must focus the prefilled palette input"
        );

        view.update(cx, |v, cx| {
            v.inputs
                .palette_input
                .update(cx, |input, cx| input.set_value("Beta", window, cx));
        });
        window.render_frame(cx);
        let confirm = view
            .read(cx)
            .build_palette_rows("Beta", now_unix_ms())
            .into_iter()
            .find(
                |row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-ws-rename-confirm"),
            )
            .expect("confirm row must be built from the typed name");
        view.update(cx, |v, cx| {
            v.execute_palette_row(confirm, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&workspace_id)
                .unwrap()
                .name,
            "Beta"
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn rename_workspace_stays_open_when_clearing_name_with_backspace(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let workspace_id = view.update(cx, |v, cx| {
            let ws = v
                .sidebar_state
                .workspace_store
                .create_workspace("Alpha", None)
                .unwrap();
            v.sidebar_state.active_workspace_id = ws.id.clone();
            cx.notify();
            ws.id
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let row = view
            .read(cx)
            .build_palette_rows("rename workspace", now_unix_ms())
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-ws-rename"))
            .expect("rename workspace must be listed in Ctrl+K");
        view.update(cx, |v, cx| {
            v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameWorkspace {
                workspace_id: workspace_id.clone()
            }
        );
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            "Alpha"
        );

        // The prefilled name is selected, so one Backspace clears it without leaving rename mode.
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            ""
        );
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameWorkspace {
                workspace_id: workspace_id.clone()
            }
        );

        // Holding Backspace on the empty input keeps the prompt open.
        for _ in 0..3 {
            window.press("backspace", cx);
            window.render_frame(cx);
        }
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameWorkspace {
                workspace_id: workspace_id.clone()
            }
        );

        window.input("Beta", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&workspace_id)
                .unwrap()
                .name,
            "Beta"
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        // Rename group, create group and reminder are free-text prompts too, so an empty
        // Backspace must not drop out of them, while Escape still closes the palette.
        let group_id = view.update(cx, |v, cx| {
            let group = v
                .sidebar_state
                .workspace_store
                .create_group(&workspace_id, "Backend", None);
            v.open_palette(window, cx);
            v.open_group_rename_prompt(group.id.clone(), window, cx);
            cx.notify();
            group.id
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameGroup {
                group_id: group_id.clone()
            }
        );
        window.press("backspace", cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameGroup {
                group_id: group_id.clone()
            }
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(
            view.read(cx).sidebar_state.workspace_store.groups[0].name,
            "Backend"
        );

        let session_key = view.update(cx, |v, cx| {
            v.connection.sessions = vec![SessionSummary {
                id: "rename-backspace".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            }];
            let key = v.session_key_for(&v.connection.sessions[0]);
            v.open_workspace_management_palette(
                PaletteMode::CreateSessionGroup {
                    session_key: key.clone(),
                },
                Some(window),
                cx,
            );
            key
        });
        window.render_frame(cx);
        window.press("backspace", cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::CreateSessionGroup {
                session_key: session_key.clone()
            }
        );
        assert_eq!(view.read(cx).sidebar_state.workspace_store.groups.len(), 1);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        view.update(cx, |v, cx| {
            v.open_reminder_picker(ReminderTarget::Sessions(vec!["test-session".into()]), window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(matches!(
            view.read(cx).palette_state.mode,
            PaletteMode::Reminder { .. }
        ));
        window.press("backspace", cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert!(matches!(
            view.read(cx).palette_state.mode,
            PaletteMode::Reminder { .. }
        ));
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_renames_workspace_from_starred_via_picker(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let workspace_id = view.update(cx, |v, cx| {
            let ws = v
                .sidebar_state
                .workspace_store
                .create_workspace("Gamma", None)
                .unwrap();
            v.sidebar_state.active_workspace_id = STARRED_WORKSPACE_ID.into();
            cx.notify();
            ws.id
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let row = view
            .read(cx)
            .build_palette_rows("rename workspace", now_unix_ms())
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-ws-rename"))
            .expect("rename workspace must be listed in Ctrl+K");
        view.update(cx, |v, cx| {
            v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameWorkspacePicker
        );

        let pick_id = format!("pal-rename-ws-pick:{workspace_id}");
        let choices = view.read(cx).build_palette_rows("", now_unix_ms());
        assert!(choices.iter().any(
            |row| matches!(row, PaletteRow::Command { id, .. } if id == &pick_id)
        ));
        assert!(
            !choices.iter().any(|row| matches!(
                row,
                PaletteRow::Command { id, .. }
                    if id == &format!("pal-rename-ws-pick:{STARRED_WORKSPACE_ID}")
            )),
            "Starred is a view and cannot be renamed"
        );
        let pick = choices
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == &pick_id))
            .expect("picker must list the real workspace");
        view.update(cx, |v, cx| {
            v.execute_palette_row(pick, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::RenameWorkspace {
                workspace_id: workspace_id.clone()
            }
        );
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            "Gamma"
        );

        view.update(cx, |v, cx| {
            v.inputs
                .palette_input
                .update(cx, |input, cx| input.set_value("Delta", window, cx));
        });
        window.render_frame(cx);
        let confirm = view
            .read(cx)
            .build_palette_rows("Delta", now_unix_ms())
            .into_iter()
            .find(
                |row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-ws-rename-confirm"),
            )
            .expect("confirm row must be built from the typed name");
        view.update(cx, |v, cx| {
            v.execute_palette_row(confirm, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .workspace_by_id(&workspace_id)
                .unwrap()
                .name,
            "Delta"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn rename_workspace_rejects_blank_and_other_without_corruption(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let workspace_id = view.update(cx, |v, cx| {
            let ws = v
                .sidebar_state
                .workspace_store
                .create_workspace("Alpha", None)
                .unwrap();
            v.sidebar_state.active_workspace_id = ws.id.clone();
            v.sidebar_state
                .workspace_store
                .workspaces
                .push(multibot_core::workspaces::Workspace {
                    id: "legacy-other".into(),
                    name: "Other".into(),
                    ..Default::default()
                });
            assert!(
                !v.sidebar_state
                    .workspace_store
                    .renamable_workspaces()
                    .iter()
                    .any(|ws| ws.name.eq_ignore_ascii_case("Other")),
                "the reserved Other workspace is not renamable"
            );
            cx.notify();
            ws.id
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let row = view
            .read(cx)
            .build_palette_rows("rename workspace", now_unix_ms())
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-ws-rename"))
            .expect("rename workspace must be listed in Ctrl+K");
        view.update(cx, |v, cx| {
            v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);

        for rejected in ["   ", "Other"] {
            view.update(cx, |v, cx| {
                v.inputs
                    .palette_input
                    .update(cx, |input, cx| input.set_value(rejected, window, cx));
            });
            window.render_frame(cx);
            let rows = view.read(cx).build_palette_rows(rejected, now_unix_ms());
            assert!(
                rows.iter().any(
                    |row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-ws-rename-hint")
                ),
                "invalid name must render a hint row instead of a confirm row"
            );
            assert!(
                !rows.iter().any(
                    |row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-ws-rename-confirm")
                ),
                "invalid name must not offer a confirm row"
            );
            let hint = rows
                .into_iter()
                .find(
                    |row| matches!(row, PaletteRow::Command { id, .. } if id == "pal-ws-rename-hint"),
                )
                .unwrap();
            view.update(cx, |v, cx| {
                v.execute_palette_row(hint, now_unix_ms(), Some(window), cx);
            });
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).active_modal,
                ActiveModal::Palette,
                "palette must stay open on rejected names"
            );
            assert_eq!(
                view.read(cx).palette_state.mode,
                PaletteMode::RenameWorkspace {
                    workspace_id: workspace_id.clone()
                }
            );
            assert_eq!(
                view.read(cx)
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&workspace_id)
                    .unwrap()
                    .name,
                "Alpha",
                "rejected names must not corrupt the workspace name"
            );
        }

        view.update(cx, |v, _| {
            let blank = v
                .sidebar_state
                .workspace_store
                .rename_workspace(&workspace_id, "   ")
                .unwrap_err();
            assert!(matches!(
                blank,
                multibot_core::workspaces::WorkspaceError::EmptyName
            ));
            let reserved = v
                .sidebar_state
                .workspace_store
                .rename_workspace(&workspace_id, "Other")
                .unwrap_err();
            assert!(matches!(
                reserved,
                multibot_core::workspaces::WorkspaceError::ReservedName
            ));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn smart_filters_pick_real_workspace_before_setting_or_clearing_favicon(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            let selected = SessionSummary { id: "general-selected".into(), ..Default::default() };
            v.connection.sessions = vec![selected.clone()];
            v.selection.selected_session = Some(selected);
            v.sidebar_state.workspace_store.create_workspace("Project", None).unwrap();
            let archived = v.sidebar_state.workspace_store.create_workspace("Archived", None).unwrap();
            v.sidebar_state.workspace_store.archive_workspace(&archived.id).unwrap();
            for id in [ALL_WORKSPACES_ID, STARRED_WORKSPACE_ID] {
                v.sidebar_state.workspace_store.workspaces.push(multibot_core::workspaces::Workspace {
                    id: id.into(), name: "Not real".into(), ..Default::default()
                });
            }
        });
        for (id, filter) in [
            (ALL_WORKSPACES_ID, WorkspaceView::All),
            (ALL_WORKSPACES_ID, WorkspaceView::Frequent),
            (STARRED_WORKSPACE_ID, WorkspaceView::Favorites),
            (DEFAULT_WORKSPACE_ID, WorkspaceView::Frequent),
        ] {
            view.update(cx, |v, _| {
                v.sidebar_state.active_workspace_id = id.into();
                v.sidebar_state.active_workspace_view = filter;
                // General can never take a workspace favicon, so it stays clear.
                assert!(!v.sidebar_state.workspace_store.set_workspace_favicon(
                    DEFAULT_WORKSPACE_ID,
                    Some("stray.png".into())
                ));
                assert_eq!(v.favicon_workspace_target(), None);
            });
            window.render_frame(cx);
            window.press("ctrl-k", cx);
            window.input("Set workspace favicon", cx);
            window.render_frame(cx);
            assert!(window.find("pal-cmd-set-workspace-favicon").visible());
            window.click("pal-cmd-set-workspace-favicon", cx);
            view.read_with(cx, |v, cx| {
                assert_eq!(v.palette_state.mode, PaletteMode::PickWorkspaceForFavicon { clear: false });
                assert!(v.inputs.palette_input.read(cx).value().is_empty());
                let rows = v.build_palette_rows("", now_unix_ms());
                let ids: Vec<_> = rows.iter().map(|row| match row { PaletteRow::Workspace { workspace_id, .. } => workspace_id.as_str(), _ => panic!("unexpected row") }).collect();
                assert_eq!(ids, vec!["project"]);
                assert_eq!(v.build_palette_rows("Project", now_unix_ms()).len(), 1);
            });
            // Choosing the real workspace stores the icon on it, never on General.
            view.update(cx, |v, _| {
                assert!(v.sidebar_state.workspace_store.set_workspace_favicon("project", Some("icon.png".into())));
            });
            window.press("escape", cx);
            window.press("ctrl-k", cx);
            window.input("Clear workspace favicon", cx);
            window.render_frame(cx);
            window.click("pal-cmd-clear-workspace-favicon", cx);
            view.read_with(cx, |v, _| {
                assert_eq!(v.palette_state.mode, PaletteMode::PickWorkspaceForFavicon { clear: true });
                assert!(matches!(&v.build_palette_rows("", now_unix_ms())[..], [PaletteRow::Workspace { workspace_id, .. }] if workspace_id == "project"));
            });
            window.render_frame(cx);
            window.press("enter", cx);
            view.read_with(cx, |v, _| {
                assert_eq!(v.active_modal, ActiveModal::None);
                assert!(v.sidebar_state.workspace_store.workspace_by_id("project").unwrap().favicon.is_none());
                assert!(v.sidebar_state.workspace_store.workspace_by_id(DEFAULT_WORKSPACE_ID).unwrap().favicon.is_none());
            });
        }
    }).unwrap();
    assert!(!cx.did_prompt_for_paths());
}

#[gpui_kit::test]
fn smart_filter_favicon_picker_uploads_to_chosen_workspace_not_general(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID};
    let dir = std::env::temp_dir().join(format!("multibot-picked-favicon-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("icon.png");
    std::fs::write(&source, include_bytes!("test_fixtures/favicon-red.png")).unwrap();
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.sidebar_state.favicon_dir_override = Some(dir.join("cache"));
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            v.sidebar_state
                .workspace_store
                .create_workspace("Project", None)
                .unwrap();
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Set workspace favicon", cx);
        window.render_frame(cx);
        window.click("pal-cmd-set-workspace-favicon", cx);
        window.input("Project", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![source.clone()]));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            v.sidebar_state
                .workspace_store
                .workspace_by_id("project")
                .unwrap()
                .favicon
                .is_some()
        );
        assert!(
            v.sidebar_state
                .workspace_store
                .workspace_by_id(DEFAULT_WORKSPACE_ID)
                .unwrap()
                .favicon
                .is_none()
        );
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn workspace_folders_palette_routes_live_sessions_on_add_and_remove(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{
        ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, canonical_session_key,
    };
    let (handle, view) = open_view(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.sidebar_state.workspace_store.create_workspace("Project", None).unwrap();
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            v.connection.host_sessions = vec![
                ("VPS".into(), SessionSummary { id: "discovered".into(), cwd: Some("/repo".into()), ..Default::default() }),
                ("VPS".into(), SessionSummary { id: "nested".into(), cwd: Some("/repo/worktree".into()), ..Default::default() }),
                ("VPS".into(), SessionSummary { id: "custom".into(), cwd: Some("/custom-repo/src".into()), ..Default::default() }),
                ("Other".into(), SessionSummary { id: "other-host".into(), cwd: Some("/repo".into()), ..Default::default() }),
            ];
            let summary = &v.connection.host_sessions[1].1;
            let manual = canonical_session_key("VPS", summary.agent, &summary.id);
            v.sidebar_state.workspace_store.assign_session_workspace(&manual, DEFAULT_WORKSPACE_ID);
            v.connection.host_txs.insert("VPS".into(), tx);
            v.connection.host_project_dirs.insert("VPS".into(), vec!["/cached/repo".into(), "/repo/".into()]);
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Manage workspace folders", cx);
        window.render_frame(cx);
        window.click("pal-cmd-ws-folders", cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::PickWorkspaceForFolders);
        window.input("Project", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::ManageWorkspaceFolders { workspace_id: "project".into() });
        view.read_with(cx, |v, _| {
            let rows = v.build_palette_rows("", now_unix_ms());
            assert!(rows.iter().any(|r| matches!(r, PaletteRow::Command { label, .. } if label == "/cached/repo · VPS")));
            assert_eq!(rows.iter().filter(|r| matches!(r, PaletteRow::Command { label, .. } if label == "/repo · VPS")).count(), 1);
        });
        let discovered_id = format!("pal-ws-folder-add-discovered:{}", serde_json::to_string(&("VPS", "/repo")).unwrap());
        window.render_frame(cx);
        window.click(gpui_kit::ElementId::Name(discovered_id.into()), cx);
        view.read_with(cx, |v, cx| {
            assert!(v.inputs.palette_input.read(cx).value().is_empty());
            for (host, summary) in &v.connection.host_sessions {
                let key = canonical_session_key(host, summary.agent, &summary.id);
                assert_eq!(v.sidebar_state.workspace_store.effective_workspace_id(&key), if summary.id == "discovered" { "project" } else { DEFAULT_WORKSPACE_ID });
            }
            assert!(!v.build_palette_rows("", now_unix_ms()).iter().any(|r| matches!(r, PaletteRow::Command { id, label, .. } if id.starts_with("pal-ws-folder-add-discovered:") && label == "/repo · VPS")));
        });
        window.input("/custom-repo", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        view.read_with(cx, |v, _| {
            let summary = &v.connection.host_sessions[2].1;
            assert_eq!(v.sidebar_state.workspace_store.effective_workspace_id(&canonical_session_key("VPS", summary.agent, &summary.id)), "project");
            assert!(v.sidebar_state.workspace_store.workspace_by_id("project").unwrap().folders.iter().any(|f| f.path == "/custom-repo" && f.host.is_none()));
        });
        window.render_frame(cx);
        window.click("pal-ws-folder-remove:0", cx);
        window.render_frame(cx);
        window.click("pal-ws-folder-remove:0", cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.active_modal, ActiveModal::Palette);
            assert!(v.sidebar_state.workspace_store.workspace_by_id("project").unwrap().folders.is_empty());
            for (host, summary) in &v.connection.host_sessions {
                assert_eq!(v.sidebar_state.workspace_store.effective_workspace_id(&canonical_session_key(host, summary.agent, &summary.id)), DEFAULT_WORKSPACE_ID);
            }
        });
        window.press("escape", cx);
        view.update(cx, |v, _| v.sidebar_state.active_workspace_id = "project".into());
        window.press("ctrl-k", cx);
        window.input("repo folders", cx);
        window.render_frame(cx);
        window.click("pal-cmd-ws-folders", cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::ManageWorkspaceFolders { workspace_id: "project".into() });
    }).unwrap();
}

#[gpui_kit::test]
fn workspace_folder_routing_updates_shared_store_and_sibling_window(cx: &mut TestAppContext) {
    use crate::state::SharedAppStore;
    use multibot_core::workspaces::{DEFAULT_WORKSPACE_ID, canonical_session_key};
    cx.update(|cx| SharedAppStore::init(cx, multibot_core::MultibotSettings::default()));
    let (handle, view) = open_view(cx);
    let (sibling_handle, sibling) = open_view(cx);
    let summary = SessionSummary {
        id: "shared-folder".into(),
        cwd: Some("/shared/project/src".into()),
        ..Default::default()
    };
    let key = canonical_session_key("VPS", summary.agent, &summary.id);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let shared = cx.global_mut::<SharedAppStore>();
            shared
                .workspace_store
                .create_workspace("Project", None)
                .unwrap();
            shared.host_sessions = vec![("VPS".into(), summary.clone())];
            shared.sessions = vec![summary.clone()];
            shared.bump_revision();
            v.sync_from_shared_store(cx);
            v.sidebar_state.active_workspace_id = "project".into();
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Manage workspace folders", cx);
        window.render_frame(cx);
        window.click("pal-cmd-ws-folders", cx);
        window.input("/shared/project", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        assert_eq!(
            cx.global::<SharedAppStore>()
                .workspace_store
                .effective_workspace_id(&key),
            "project"
        );
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_workspace_id(&key),
            "project"
        );
    })
    .unwrap();
    cx.update_window(sibling_handle, |_, _, cx| {
        sibling.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            assert_eq!(
                v.sidebar_state.workspace_store.effective_workspace_id(&key),
                "project"
            );
        });
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("pal-ws-folder-remove:0", cx);
        assert_eq!(
            cx.global::<SharedAppStore>()
                .workspace_store
                .effective_workspace_id(&key),
            DEFAULT_WORKSPACE_ID
        );
    })
    .unwrap();
    cx.update_window(sibling_handle, |_, _, cx| {
        sibling.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            assert_eq!(
                v.sidebar_state.workspace_store.effective_workspace_id(&key),
                DEFAULT_WORKSPACE_ID
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn smart_filter_workspace_commands_cannot_delete_or_dissolve_general(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            for (workspace_id, filter) in [
                (ALL_WORKSPACES_ID, WorkspaceView::All),
                (STARRED_WORKSPACE_ID, WorkspaceView::Favorites),
                (DEFAULT_WORKSPACE_ID, WorkspaceView::Frequent),
            ] {
                v.sidebar_state.active_workspace_id = workspace_id.into();
                v.sidebar_state.active_workspace_view = filter;
                for id in ["workspace.delete", "workspace.dissolve"] {
                    v.open_palette(window, cx);
                    assert!(
                        !v.build_palette_rows("workspace", now_unix_ms()).iter().any(
                            |r| matches!(r, PaletteRow::Command { id: found, .. } if found == id)
                        )
                    );
                    v.execute_palette_row(
                        PaletteRow::Command {
                            id: id.into(),
                            label: String::new(),
                            chord: String::new(),
                            category: PaletteCategory::WorkspacesAndWindows,
                            destructive: true,
                            match_rank: 0,
                            frecency: 0,
                        },
                        now_unix_ms(),
                        Some(window),
                        cx,
                    );
                    // General is the catch-all bucket and survives every attempt.
                    assert!(
                        !v.sidebar_state
                            .workspace_store
                            .is_real_workspace_id(DEFAULT_WORKSPACE_ID)
                    );
                    assert!(
                        v.sidebar_state
                            .workspace_store
                            .workspace_by_id(DEFAULT_WORKSPACE_ID)
                            .is_some_and(|ws| !ws.archived)
                    );
                    assert_eq!(v.active_modal, ActiveModal::None);
                }
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_folders_discover_direct_host_projects_when_directory_response_arrives(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("Folders", None)
                .unwrap();
            v.sidebar_state.active_workspace_id = workspace.id;
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Manage workspace folders", cx);
        window.render_frame(cx);
        window.click("pal-cmd-ws-folders", cx);
        view.update(cx, |v, cx| {
            let host = v.current_host_label().to_string();
            v.handle_daemon_server_event_with_hint(&host, multibot_proto::ServerEvent::ProjectDirs { directories: vec!["/arrived/project".into()], git_remotes: std::collections::BTreeMap::new(), github_repos: Vec::new() }, false, cx);
        });
        window.render_frame(cx);
        let rows = view.read(cx).build_palette_rows("/arrived/project", now_unix_ms());
        assert!(rows.iter().any(|r| matches!(r, PaletteRow::Command { id, .. } if id.starts_with("pal-ws-folder-add-discovered:"))));
        window.press("backspace", cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::PickWorkspaceForFolders);
    }).unwrap();
}

#[gpui_kit::test]
fn workspace_archive_and_restore_work_from_inside_and_from_all(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, WorkspaceView};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let (alpha, beta) = view.update(cx, |v, _| {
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
            (alpha.id, beta.id)
        });

        // From inside a real workspace, archiving acts on it immediately.
        view.update(cx, |v, _| {
            v.sidebar_state.active_workspace_id = alpha.clone();
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Archive workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert!(
                v.sidebar_state
                    .workspace_store
                    .workspace_by_id(&alpha)
                    .unwrap()
                    .archived
            );
            assert_ne!(v.sidebar_state.active_workspace_id, alpha);
            assert_eq!(v.notice.as_deref(), Some("Archived Alpha."));
            assert_eq!(v.active_modal, ActiveModal::None);
        });

        // Restore is filtered to archived workspaces and reopens the restored one.
        view.update(cx, |v, _| {
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Restore archived workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.palette_state.mode,
                PaletteMode::PickArchivedWorkspaceToRestore
            );
            let rows = v.build_palette_rows("", now_unix_ms());
            assert!(
                matches!(&rows[..], [PaletteRow::Command { id, .. }] if id == &format!("pal-ws-restore-pick:{alpha}"))
            );
        });
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert!(
                !v.sidebar_state
                    .workspace_store
                    .workspace_by_id(&alpha)
                    .unwrap()
                    .archived
            );
            assert_eq!(v.sidebar_state.active_workspace_id, alpha);
            assert_eq!(v.notice.as_deref(), Some("Restored Alpha."));
        });

        // From a smart filter, archiving asks which real workspace to archive.
        view.update(cx, |v, _| {
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Archive workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.palette_state.mode, PaletteMode::PickWorkspaceForArchive);
        });
        window.click(format!("pal-ws-archive-pick:{beta}"), cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert!(
                v.sidebar_state
                    .workspace_store
                    .workspace_by_id(&beta)
                    .unwrap()
                    .archived
            );
            assert_eq!(v.sidebar_state.active_workspace_id, ALL_WORKSPACES_ID);
            assert_eq!(v.notice.as_deref(), Some("Archived Beta."));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_delete_from_all_uses_picker_then_confirmation_and_keeps_chats_in_general(
    cx: &mut TestAppContext,
) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, WorkspaceView};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let (alpha, key) = view.update(cx, |v, _| {
            let alpha = v
                .sidebar_state
                .workspace_store
                .create_workspace("Alpha", None)
                .unwrap();
            let session = SessionSummary {
                id: "alpha-chat".into(),
                agent: AgentKind::Claude,
                title: "Alpha chat".into(),
                ..Default::default()
            };
            let key = v.session_key_for(&session);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&key, &alpha.id);
            v.connection.sessions = vec![session];
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
            (alpha.id, key)
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Delete workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.palette_state.mode, PaletteMode::PickWorkspaceForDelete);
        });
        window.click(format!("pal-ws-delete-pick:{alpha}"), cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.palette_state.mode,
                PaletteMode::ConfirmDeleteWorkspace {
                    workspace_id: alpha.clone()
                }
            );
            let rows = v.build_palette_rows("", now_unix_ms());
            assert!(matches!(&rows[..],
                [PaletteRow::Command { id: confirm, label: confirm_label, .. }, PaletteRow::Command { id: cancel, .. }]
                if confirm == "pal-ws-delete-confirm"
                    && confirm_label.contains("Confirm delete workspace: Alpha")
                    && confirm_label.contains("moves chats to General")
                    && cancel == "pal-ws-delete-cancel"
            ));
        });
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            let store = &v.sidebar_state.workspace_store;
            assert!(store.workspace_by_id(&alpha).is_none());
            assert_eq!(store.effective_workspace_id(&key), DEFAULT_WORKSPACE_ID);
            assert_eq!(v.sidebar_state.active_workspace_id, ALL_WORKSPACES_ID);
            assert_eq!(
                v.notice.as_deref(),
                Some("Deleted Alpha. Chats moved to General.")
            );
            assert_eq!(v.active_modal, ActiveModal::None);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_reorder_moves_slots_and_updates_alt_digit_order(cx: &mut TestAppContext) {
    use multibot_core::workspaces::WorkspaceView;
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            let store = &mut v.sidebar_state.workspace_store;
            let alpha = store.create_workspace("Alpha", None).unwrap();
            store.create_workspace("Beta", None).unwrap();
            store.create_workspace("Gamma", None).unwrap();
            v.sidebar_state.active_workspace_id = alpha.id;
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
        });
        let names = |v: &MultibotView| {
            v.sidebar_state
                .workspace_store
                .real_workspaces()
                .iter()
                .map(|w| w.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            view.read_with(cx, |v, _| names(v)),
            vec!["Alpha", "Beta", "Gamma"]
        );

        // Ctrl+K on a real workspace moves it one slot down.
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Move workspace down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(names(v), vec!["Beta", "Alpha", "Gamma"]);
            let now = now_unix_ms();
            assert_eq!(
                v.sidebar_state
                    .workspace_store
                    .resolve_alt_digit(3, now)
                    .as_deref(),
                Some("beta")
            );
            assert_eq!(
                v.sidebar_state
                    .workspace_store
                    .resolve_alt_digit(4, now)
                    .as_deref(),
                Some("alpha")
            );
        });

        // MBRU-327: "Reorder workspaces" opens Settings -> Workspaces, not a palette list.
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Reorder workspaces", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.main_surface, crate::state::MainSurface::Settings);
            assert_eq!(v.settings_tab, crate::settings::SettingsTab::Workspaces);
            assert_eq!(v.active_modal, ActiveModal::None);
        });
        assert!(
            view.read(cx)
                .focus
                .settings_focus_handle
                .contains_focused(window, cx)
        );
    })
    .unwrap();
}

/// MBRU-349: Ctrl+Shift+Y opens Hibernate workspace on Until I wake it and Stay hidden.
/// Enter hibernates every chat in it; a reply wakes one only after Tab picks Wake on reply;
/// Ctrl+K "Wake <name>" returns them all.
#[gpui_kit::test]
fn hibernate_workspace_until_woken_stays_hidden_unless_wake_on_reply(cx: &mut TestAppContext) {
    use crate::state::UiBridgeEvent;
    use multibot_core::workspaces::{InboxSplit, SessionLifecycle};
    use multibot_proto::ServerEvent;
    for wake_on_reply in [false, true] {
        let (handle, view) = open_view(cx);
        cx.update_window(handle, |_, window, cx| {
            let workspace = view.update(cx, |v, cx| {
                let workspace = v
                    .sidebar_state
                    .workspace_store
                    .create_workspace("Sleepy", None)
                    .unwrap()
                    .id;
                v.connection.sessions = (0..3)
                    .map(|i| SessionSummary {
                        id: format!("ws-sleep-{i}"),
                        agent: AgentKind::Claude,
                        last_assistant_id: Some("a1".into()),
                        ..Default::default()
                    })
                    .collect();
                for session in &v.connection.sessions[..2] {
                    let key = v.session_key_for(session);
                    v.sidebar_state
                        .workspace_store
                        .assign_session_workspace(&key, &workspace);
                }
                v.sidebar_state.active_workspace_id = workspace.clone();
                v.select_session(v.connection.sessions[0].clone(), cx);
                v.sync_sessions_to_shared(cx);
                let catalog = v.build_palette_command_catalog(now_unix_ms());
                let command = catalog.iter().find(|c| c.id == "pal-cmd-ws-snooze").unwrap();
                assert_eq!(command.label, "Hibernate workspace…");
                assert!(command.aliases.iter().any(|a| a == "hibernate workspace"));
                workspace
            });
            let lifecycle = |view: &Entity<MultibotView>, index: usize, cx: &mut gpui_kit::App| {
                view.read_with(cx, |v, _| {
                    let session = &v.connection.sessions[index];
                    v.sidebar_state.workspace_store.session_lifecycle(
                        &v.session_key_for(session),
                        session,
                        now_unix_ms(),
                    )
                })
            };
            window.render_frame(cx);
            window.press("ctrl-shift-y", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).palette_state.mode.wake_on_reply());
            assert!(window.find("pal-reminder-indefinite").visible());
            assert!(window.find("hibernate-wake-mode").visible());
            if wake_on_reply {
                window.press("tab", cx);
                window.render_frame(cx);
                assert!(view.read(cx).palette_state.mode.wake_on_reply());
            }
            window.press("enter", cx);
            window.render_frame(cx);

            view.read_with(cx, |v, _| {
                assert_eq!(v.active_modal, ActiveModal::None);
                let store = &v.sidebar_state.workspace_store;
                assert!(store.is_workspace_hibernated_indefinitely(&workspace));
                assert_ne!(v.sidebar_state.active_workspace_id, workspace);
                assert_eq!(
                    v.selection.selected_session.as_ref().map(|s| s.id.as_str()),
                    Some("ws-sleep-2")
                );
                assert_eq!(v.active_ctrl_digit_order().len(), 1);
                let hibernated = store.query_lifecycle(
                    SessionLifecycle::Hibernated,
                    &InboxSplit::All,
                    &v.session_inputs(),
                    false,
                    "",
                    now_unix_ms(),
                );
                assert_eq!(hibernated.len(), 2);
            });
            assert_eq!(lifecycle(&view, 0, cx), SessionLifecycle::Hibernated);
            assert_eq!(lifecycle(&view, 1, cx), SessionLifecycle::Hibernated);

            // View: Hibernated (Alt+Shift+H) lists both chats while the workspace sleeps.
            window.press("alt-shift-h", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).inbox_state.lifecycle, SessionLifecycle::Hibernated);

            view.update(cx, |v, cx| {
                let mut session = v.connection.sessions[0].clone();
                session.last_assistant_id = Some("a2".into());
                session.last_assistant_ms = Some(now_unix_ms());
                v.handle_bridge_event(
                    UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }),
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(
                lifecycle(&view, 0, cx),
                if wake_on_reply {
                    SessionLifecycle::Active
                } else {
                    SessionLifecycle::Hibernated
                }
            );
            assert_eq!(lifecycle(&view, 1, cx), SessionLifecycle::Hibernated);
            assert_eq!(
                view.read(cx)
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&workspace)
                    .unwrap()
                    .is_snoozed_at(now_unix_ms()),
                !wake_on_reply
            );

            // Ctrl+K "Wake <name>" returns every chat still hibernated in the workspace.
            view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store.hibernate_workspace(
                    &workspace,
                    &[],
                    None,
                    false,
                    now_unix_ms(),
                ).unwrap();
                let wake_id = format!("pal-cmd-wake:{workspace}");
                let catalog = v.build_palette_command_catalog(now_unix_ms());
                let wake = catalog.iter().find(|c| c.id == wake_id).unwrap();
                assert!(wake.aliases.iter().any(|a| a == "wake workspace"));
                v.execute_palette_row(
                    PaletteRow::Command {
                        id: wake_id,
                        label: wake.label.clone(),
                        chord: String::new(),
                        category: PaletteCategory::WorkspacesAndWindows,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    },
                    now_unix_ms(),
                    Some(window),
                    cx,
                );
                assert_eq!(v.sidebar_state.active_workspace_id, workspace);
            });
            window.render_frame(cx);
            assert_eq!(lifecycle(&view, 0, cx), SessionLifecycle::Active);
            assert_eq!(lifecycle(&view, 1, cx), SessionLifecycle::Active);
            assert!(
                !view
                    .read(cx)
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&workspace)
                    .unwrap()
                    .is_snoozed_at(now_unix_ms())
            );
        })
        .unwrap();
    }
}

type ProjectRequests = tokio::sync::mpsc::UnboundedReceiver<ClientRequest>;

/// Opens the draft project picker with `host-a` (draft host) and `host-b` connected.
/// `dirs` is `(host, path, git origin)` per discovered project folder.
fn open_draft_project_picker(
    cx: &mut TestAppContext,
    dirs: &[(&str, &str, Option<&str>)],
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<MultibotView>,
    ProjectRequests,
    ProjectRequests,
) {
    let (handle, view) = open_view(cx);
    let (tx_a, rx_a) = tokio::sync::mpsc::unbounded_channel();
    let (tx_b, rx_b) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.connected_host = Some("host-a".into());
            v.connection.host_txs.insert("host-a".into(), tx_a);
            v.connection.host_txs.insert("host-b".into(), tx_b);
            for host in ["host-a", "host-b"] {
                let mine = dirs.iter().filter(|(dir_host, _, _)| *dir_host == host);
                let directories = mine.clone().map(|(_, path, _)| path.to_string()).collect();
                let git_remotes = mine
                    .filter_map(|(_, path, url)| Some((path.to_string(), (*url)?.to_string())))
                    .collect();
                v.handle_daemon_server_event_with_hint(
                    host,
                    multibot_proto::ServerEvent::ProjectDirs {
                        directories,
                        git_remotes,
                        github_repos: Vec::new(),
                    },
                    false,
                    cx,
                );
            }
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| v.open_draft_project_palette(window, cx));
        window.render_frame(cx);
    })
    .unwrap();
    (handle, view, rx_a, rx_b)
}

/// `(id, label, chord)` of every picker row for `query`.
fn draft_picker_rows(view: &MultibotView, query: &str) -> Vec<(String, String, String)> {
    view.build_palette_rows(query, now_unix_ms())
        .into_iter()
        .filter_map(|row| match row {
            PaletteRow::Command {
                id, label, chord, ..
            } => Some((id, label, chord)),
            _ => None,
        })
        .collect()
}

fn draft_picker_row(view: &MultibotView, query: &str, label: &str) -> PaletteRow {
    view.build_palette_rows(query, now_unix_ms())
        .into_iter()
        .find(|row| matches!(row, PaletteRow::Command { label: l, .. } if l == label))
        .unwrap_or_else(|| panic!("no picker row {label:?} for {query:?}"))
}

fn take_create_project_request(rx: &mut ProjectRequests) -> Option<(String, Option<String>)> {
    std::iter::from_fn(|| rx.try_recv().ok()).find_map(|request| match request {
        ClientRequest::CreateProjectDir { name, clone_url } => Some((name, clone_url)),
        _ => None,
    })
}

fn project_dir_ready(path: &str, cloned: bool) -> multibot_proto::ServerEvent {
    multibot_proto::ServerEvent::ProjectDirReady {
        path: path.into(),
        created: true,
        cloned,
    }
}

#[gpui_kit::test]
fn draft_project_picker_creates_a_folder_and_binds_the_draft(cx: &mut TestAppContext) {
    let (handle, view, mut rx_a, mut rx_b) =
        open_draft_project_picker(cx, &[("host-a", "/home/valentin/projects/existing", None)]);
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(
            draft_picker_rows(view.read(cx), "calorie-mcp")
                .into_iter()
                .map(|(_, label, chord)| (label, chord))
                .collect::<Vec<_>>(),
            [
                (
                    "Create folder “calorie-mcp” on host-a".to_string(),
                    "host-a · ~/projects/calorie-mcp".to_string()
                ),
                (
                    "Create folder “calorie-mcp” on host-b".to_string(),
                    "host-b · ~/projects/calorie-mcp".to_string()
                ),
            ]
        );
        window.input("calorie-mcp", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            take_create_project_request(&mut rx_a),
            Some(("calorie-mcp".into(), None))
        );
        assert_eq!(take_create_project_request(&mut rx_b), None);
        view.update(cx, |v, cx| {
            assert_eq!(v.active_modal, ActiveModal::None);
            assert_eq!(v.notice.as_deref(), Some("Creating calorie-mcp on host-a…"));
            let path = "/home/valentin/projects/calorie-mcp";
            // Another server's reply never binds this draft.
            v.handle_daemon_server_event_with_hint("host-b", project_dir_ready(path, false), false, cx);
            let draft = v.chat_state.draft_session.as_ref().unwrap();
            assert_eq!(draft.cwd, None);
            assert_eq!(draft.pending_project_dir_host.as_deref(), Some("host-a"));
            v.handle_daemon_server_event_with_hint("host-a", project_dir_ready(path, false), false, cx);
            let draft = v.chat_state.draft_session.as_ref().unwrap();
            assert_eq!(draft.host, "host-a");
            assert_eq!(draft.cwd.as_deref(), Some(path));
            assert_eq!(draft.pending_project_dir_host, None);
            assert_eq!(v.notice.as_deref(), Some("Created calorie-mcp on host-a"));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_project_picker_clones_a_pasted_repo(cx: &mut TestAppContext) {
    let (handle, view, mut rx_a, _rx_b) = open_draft_project_picker(cx, &[]);
    let url = "https://github.com/valentinyeo/calorie-mcp.git";
    cx.update_window(handle, |_, window, cx| {
        for query in ["valentinyeo/calorie-mcp", url] {
            view.update(cx, |v, cx| v.open_draft_project_palette(window, cx));
            window.render_frame(cx);
            assert_eq!(
                draft_picker_rows(view.read(cx), query)
                    .into_iter()
                    .map(|(_, label, chord)| (label, chord))
                    .collect::<Vec<_>>(),
                [
                    (
                        format!("Clone {query} onto host-a"),
                        "host-a · ~/projects/calorie-mcp".to_string()
                    ),
                    (
                        format!("Clone {query} onto host-b"),
                        "host-b · ~/projects/calorie-mcp".to_string()
                    ),
                ]
            );
            window.input(query, cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(
                take_create_project_request(&mut rx_a),
                Some(("calorie-mcp".into(), Some(url.into()))),
                "{query}"
            );
            assert_eq!(
                view.read(cx).notice.as_deref(),
                Some("Cloning calorie-mcp onto host-a…")
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_project_picker_clones_a_repo_from_another_server(cx: &mut TestAppContext) {
    let url = "https://github.com/valentinyeo/calorie-mcp.git";
    let (handle, view, mut rx_a, mut rx_b) = open_draft_project_picker(
        cx,
        &[
            ("host-a", "/home/valentin/projects/calorie-mcp", Some(url)),
            ("host-b", "/home/valentin/projects/other", None),
        ],
    );
    cx.update_window(handle, |_, window, cx| {
        let rows = draft_picker_rows(view.read(cx), "calorie-mcp");
        assert!(rows[0].0.starts_with("pal-draft-project:"));
        assert_eq!(rows[0].2, "host-a · /home/valentin/projects/calorie-mcp");
        assert_eq!(rows[1].1, "Clone calorie-mcp onto host-b");
        assert_eq!(rows[1].2, "host-b · ~/projects/calorie-mcp");
        // host-a already has the folder, so it is neither cloned nor created there.
        assert!(!rows.iter().any(|(_, label, _)| label.ends_with("on host-a")
            || label.ends_with("onto host-a")));
        view.update(cx, |v, cx| {
            let row = draft_picker_row(v, "calorie-mcp", "Clone calorie-mcp onto host-b");
            v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
        });
        assert_eq!(
            take_create_project_request(&mut rx_b),
            Some(("calorie-mcp".into(), Some(url.into())))
        );
        assert_eq!(take_create_project_request(&mut rx_a), None);
        view.update(cx, |v, cx| {
            let path = "/home/valentin/projects/calorie-mcp";
            v.handle_daemon_server_event_with_hint("host-b", project_dir_ready(path, true), false, cx);
            let draft = v.chat_state.draft_session.as_ref().unwrap();
            assert_eq!(draft.host, "host-b");
            assert_eq!(draft.cwd.as_deref(), Some(path));
            assert_eq!(v.selection.selected_session_host.as_deref(), Some("host-b"));
            assert_eq!(v.notice.as_deref(), Some("Cloned calorie-mcp on host-b"));
        });
    })
    .unwrap();
}

#[test]
fn new_project_names_normalize_whitespace() {
    use super::project::normalize_new_project_name;
    assert_eq!(
        normalize_new_project_name("my new app").as_deref(),
        Some("my-new-app")
    );
    assert_eq!(
        normalize_new_project_name("  Alpha   Beta ").as_deref(),
        Some("alpha-beta")
    );
    assert_eq!(normalize_new_project_name("foo/bar"), None);
    assert_eq!(normalize_new_project_name("-flag"), None);
    assert_eq!(normalize_new_project_name(".."), None);
    assert_eq!(
        normalize_new_project_name("existing-name").as_deref(),
        Some("existing-name")
    );
}

#[gpui_kit::test]
fn draft_project_picker_normalizes_spaces_in_new_folder_names(cx: &mut TestAppContext) {
    let (handle, view, mut rx_a, _rx_b) =
        open_draft_project_picker(cx, &[("host-a", "/home/valentin/projects/existing", None)]);
    cx.update_window(handle, |_, window, cx| {
        let rows = draft_picker_rows(view.read(cx), "my new app");
        assert!(
            rows.iter().any(|(id, label, chord)| {
                id.starts_with("pal-draft-create-project:")
                    && label == "Create folder “my-new-app” on host-a"
                    && chord == "host-a · ~/projects/my-new-app"
            }),
            "{rows:?}"
        );
        window.input("my new app", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            take_create_project_request(&mut rx_a),
            Some(("my-new-app".into(), None))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_project_picker_offers_nothing_for_invalid_names(cx: &mut TestAppContext) {
    let (handle, view, _rx_a, _rx_b) = open_draft_project_picker(cx, &[]);
    cx.update_window(handle, |_, _, cx| {
        for query in ["../evil", "-flag", "owner/../evil", ".hidden"] {
            let rows = draft_picker_rows(view.read(cx), query);
            assert!(
                !rows.iter().any(|(id, _, _)| id.starts_with("pal-draft-create-project:")
                    || id.starts_with("pal-draft-clone-project:")),
                "{query}: {rows:?}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_project_picker_create_failure_from_another_server_clears_pending(
    cx: &mut TestAppContext,
) {
    let (handle, view, _rx_a, mut rx_b) = open_draft_project_picker(cx, &[]);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let row = draft_picker_row(v, "calorie-mcp", "Create folder “calorie-mcp” on host-b");
            v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
        });
        assert_eq!(
            take_create_project_request(&mut rx_b),
            Some(("calorie-mcp".into(), None))
        );
        view.update(cx, |v, cx| {
            let failed = |message: &str| multibot_proto::ServerEvent::Error {
                code: "create_project_failed".into(),
                message: message.into(),
            };
            fn pending(v: &MultibotView) -> Option<String> {
                v.chat_state
                    .draft_session
                    .as_ref()
                    .unwrap()
                    .pending_project_dir_host
                    .clone()
            }
            assert_eq!(pending(v).as_deref(), Some("host-b"));
            v.handle_daemon_server_event_with_hint("host-a", failed("unrelated"), false, cx);
            assert_eq!(pending(v).as_deref(), Some("host-b"));
            let message = "Folder already exists: /home/valentin/projects/calorie-mcp";
            v.handle_daemon_server_event_with_hint("host-b", failed(message), false, cx);
            assert_eq!(pending(v), None);
            assert_eq!(v.notice.as_deref(), Some(message));
            assert_eq!(v.chat_state.draft_session.as_ref().unwrap().cwd, None);
        });
    })
    .unwrap();
}

#[test]
fn palette_left_dock_layout_centers_in_available_space_without_overlap() {
    let (wide_left, wide_width) = palette_left_dock_layout(Some(770.0));
    assert_eq!(wide_width, 560.0);
    assert_eq!(wide_left, 105.0);
    assert!(wide_left + wide_width <= 770.0);

    let (narrow_left, narrow_width) = palette_left_dock_layout(Some(520.0));
    assert!(narrow_width < 520.0);
    assert!(narrow_left + narrow_width <= 520.0);
    assert!(narrow_left >= 16.0);

    assert_eq!(palette_left_dock_layout(None), (24.0, 560.0));
}

#[gpui_kit::test]
fn palette_centers_without_computer_view_and_shifts_left_of_it(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);

        let centered = window.find("palette-modal").bounds();
        let viewport_width: f32 = window.viewport_size().width.into();
        let window_center = viewport_width * 0.5;
        let modal_center = (centered.left().as_f32() + centered.right().as_f32()) / 2.0;
        assert!(
            (modal_center - window_center).abs() <= 2.0,
            "closed Computer View must keep the palette centered: modal={centered:?} viewport_width={viewport_width}"
        );

        window.press("escape", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| v.open_computer_view(window, cx));
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(view.read(cx).computer.is_open());
        let divider = window.find("computer-split-divider").bounds();

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let modal = window.find("palette-modal").bounds();
        assert!(
            modal.right() <= divider.left(),
            "palette must not overlap Computer View: modal={modal:?} divider={divider:?}"
        );
        assert!(modal.left() >= px(8.0));
    })
    .unwrap();
}

fn launcher_gh_repo(
    name: &str,
    description: &str,
    is_private: bool,
    updated_at: Option<&str>,
) -> GitHubRepoSummary {
    GitHubRepoSummary {
        name_with_owner: name.into(),
        url: format!("https://github.com/{name}"),
        description: description.into(),
        is_private,
        updated_at: updated_at.map(str::to_string),
    }
}

fn setup_unified_launcher_hosts(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<MultibotView>,
    ProjectRequests,
    ProjectRequests,
    ProjectRequests,
) {
    let (handle, view) = open_view(cx);
    let (tx_local, rx_local) = tokio::sync::mpsc::unbounded_channel();
    let (tx_contabo, rx_contabo) = tokio::sync::mpsc::unbounded_channel();
    let (tx_hetzner, rx_hetzner) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.connected_host = Some("contabo".into());
            v.connection.host_txs.insert("localhost".into(), tx_local);
            v.connection.host_txs.insert("contabo".into(), tx_contabo);
            v.connection.host_txs.insert("hetzner".into(), tx_hetzner);
            let active = SessionSummary {
                id: "seed-chat".into(),
                agent: AgentKind::Claude,
                cwd: Some("/home/valentin/projects/multibot".into()),
                ..Default::default()
            };
            v.connection.sessions = vec![active.clone()];
            v.selection.selected_session = Some(active);
            v.selection.selected_session_host = Some("contabo".into());

            v.handle_daemon_server_event_with_hint(
                "localhost",
                multibot_proto::ServerEvent::ProjectDirs {
                    directories: vec![
                        "C:\\Users\\valen\\projects\\multibot".into(),
                        "C:\\Users\\valen\\projects\\local-scratch".into(),
                    ],
                    git_remotes: std::collections::BTreeMap::from([(
                        "C:\\Users\\valen\\projects\\multibot".into(),
                        "git@github.com:ValentinYeo/Multibot.git".into(),
                    )]),
                    github_repos: vec![
                        launcher_gh_repo(
                            "valentinyeo/multibot",
                            "Rust desktop & daemon",
                            false,
                            Some("2026-12-20T12:00:00Z"),
                        ),
                        launcher_gh_repo(
                            "valentinyeo/postbox",
                            "Unified inbox client",
                            false,
                            Some("2026-12-18T10:00:00Z"),
                        ),
                    ],
                },
                false,
                cx,
            );
            v.handle_daemon_server_event_with_hint(
                "contabo",
                multibot_proto::ServerEvent::ProjectDirs {
                    directories: vec![
                        "/home/valentin/projects/multibot".into(),
                        "/home/valentin/projects/hypertask".into(),
                    ],
                    git_remotes: std::collections::BTreeMap::from([
                        (
                            "/home/valentin/projects/multibot".into(),
                            "https://github.com/valentinyeo/multibot.git".into(),
                        ),
                        (
                            "/home/valentin/projects/hypertask".into(),
                            "https://github.com/hypertask-ai/hypertask.git".into(),
                        ),
                    ]),
                    github_repos: vec![
                        launcher_gh_repo(
                            "valentinyeo/multibot",
                            "Older copy",
                            false,
                            Some("2026-12-10T12:00:00Z"),
                        ),
                        launcher_gh_repo(
                            "hypertask-ai/hypertask",
                            "Product workspace",
                            true,
                            Some("2026-12-19T08:00:00Z"),
                        ),
                    ],
                },
                false,
                cx,
            );
            v.handle_daemon_server_event_with_hint(
                "hetzner",
                multibot_proto::ServerEvent::ProjectDirs {
                    directories: vec!["/srv/valentinyeo.com".into()],
                    git_remotes: std::collections::BTreeMap::new(),
                    github_repos: Vec::new(),
                },
                false,
                cx,
            );
        });
        window.render_frame(cx);
    })
    .unwrap();
    (handle, view, rx_local, rx_contabo, rx_hetzner)
}

#[gpui_kit::test]
fn ctrl_t_opens_unified_launcher_and_escape_focuses_draft_prompt(cx: &mut TestAppContext) {
    let (handle, view, _rx_local, _rx_contabo, _rx_hetzner) = setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        {
            let v = view.read(cx);
            assert_eq!(v.active_modal, ActiveModal::Palette);
            assert_eq!(
                v.palette_state.mode,
                PaletteMode::DraftProjectPicker {
                    scope: DraftLauncherScope::All,
                }
            );
            assert!(
                v.inputs
                    .palette_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert!(window.find("palette-scope-bar").visible());
            assert!(window.find("palette-launcher-footer").visible());
            let draft = v.chat_state.draft_session.as_ref().unwrap();
            assert_eq!(draft.host, "contabo");
            assert_eq!(draft.cwd.as_deref(), Some("/home/valentin/projects/multibot"));
            assert_eq!(draft.agent, AgentKind::Claude);
        }

        window.press("escape", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, ActiveModal::None);
        assert!(v.chat_state.draft_session.is_some());
        assert!(
            v.inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_tab_and_shift_tab_cycle_scopes_keeping_input_focused(cx: &mut TestAppContext) {
    let (handle, view, _rx_local, _rx_contabo, _rx_hetzner) = setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);

        // Connected hosts order: draft host ("contabo") first, then sorted ("hetzner", "localhost").
        let expected_forward = [
            DraftLauncherScope::Host("contabo".into()),
            DraftLauncherScope::Host("hetzner".into()),
            DraftLauncherScope::Host("localhost".into()),
            DraftLauncherScope::GitHub,
            DraftLauncherScope::All,
        ];
        for expected in &expected_forward {
            window.press("tab", cx);
            window.render_frame(cx);
            let v = view.read(cx);
            assert_eq!(
                v.palette_state.mode,
                PaletteMode::DraftProjectPicker {
                    scope: expected.clone(),
                }
            );
            assert_eq!(v.palette_state.selected_index, 0);
            assert!(
                v.inputs
                    .palette_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        }

        // Shift+Tab cycles backward from All -> GitHub -> localhost.
        window.press("shift-tab", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftProjectPicker {
                scope: DraftLauncherScope::GitHub,
            }
        );
        assert!(
            view.read(cx)
                .inputs
                .palette_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );

        window.press("shift-tab", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftProjectPicker {
                scope: DraftLauncherScope::Host("localhost".into()),
            }
        );

        // Clicking a scope pill sets scope and keeps palette_input focused.
        window.click("palette-scope-github", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftProjectPicker {
                scope: DraftLauncherScope::GitHub,
            }
        );
        assert!(
            view.read(cx)
                .inputs
                .palette_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_backspace_on_empty_query_keeps_launcher_and_scope(cx: &mut TestAppContext) {
    let (handle, view, _rx_local, _rx_contabo, _rx_hetzner) = setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        let assert_launcher = |scope: DraftLauncherScope, query: &str, cx: &gpui_kit::App| {
            let v = view.read(cx);
            assert_eq!(v.active_modal, ActiveModal::Palette);
            assert_eq!(
                v.palette_state.mode,
                PaletteMode::DraftProjectPicker { scope }
            );
            assert_eq!(v.inputs.palette_input.read(cx).value().as_ref(), query);
        };

        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_launcher(DraftLauncherScope::All, "", cx);

        // Type a folder query on a host scope, delete it, then keep holding Backspace.
        window.press("tab", cx);
        window.render_frame(cx);
        window.input("multibot", cx);
        window.render_frame(cx);
        assert_launcher(DraftLauncherScope::Host("contabo".into()), "multibot", cx);
        window.press("ctrl-a", cx);
        for _ in 0..4 {
            window.press("backspace", cx);
            window.render_frame(cx);
            assert_launcher(DraftLauncherScope::Host("contabo".into()), "", cx);
        }

        // The clone-target step still steps back to the launcher, which then stays put.
        window.click("palette-scope-github", cx);
        window.render_frame(cx);
        window.input("multibot", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftCloneTarget { .. }
        ));
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_launcher(DraftLauncherScope::GitHub, "multibot", cx);
        window.press("ctrl-a", cx);
        for _ in 0..2 {
            window.press("backspace", cx);
            window.render_frame(cx);
            assert_launcher(DraftLauncherScope::GitHub, "", cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_smart_token_narrowing_filters_github_hosts_and_this_pc(cx: &mut TestAppContext) {
    let (handle, view, _rx_local, _rx_contabo, _rx_hetzner) = setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);

        // "github" narrows to GitHub repos only.
        let gh_rows = draft_picker_rows(view.read(cx), "github");
        assert_eq!(gh_rows.len(), 3);
        assert!(
            gh_rows
                .iter()
                .all(|(id, _, _)| id.starts_with("pal-draft-github-repo:")),
            "{gh_rows:?}"
        );

        // "github postbox" filters GitHub repos by "postbox".
        let postbox_rows = draft_picker_rows(view.read(cx), "github postbox");
        assert_eq!(postbox_rows.len(), 1);
        assert_eq!(postbox_rows[0].1, "valentinyeo/postbox");
        assert_eq!(postbox_rows[0].2, "Clone… · Unified inbox client");

        // "hetzner" narrows to Hetzner folders only.
        let hz_rows = draft_picker_rows(view.read(cx), "hetzner");
        assert!(
            hz_rows.iter().all(|(id, _, _)| id.contains("\"hetzner\"")),
            "{hz_rows:?}"
        );
        assert!(hz_rows.iter().any(|(_, label, _)| label == "valentinyeo.com"));

        // "local" / "pc" / "this pc" narrow to localhost ("This PC") folders only.
        for token in ["local", "pc", "this pc"] {
            let local_rows = draft_picker_rows(view.read(cx), token);
            assert!(
                local_rows
                    .iter()
                    .all(|(id, _, _)| id.contains("\"localhost\"")),
                "{token}: {local_rows:?}"
            );
            assert!(
                local_rows
                    .iter()
                    .any(|(_, label, chord)| label == "local-scratch"
                        && chord == "This PC · C:\\Users\\valen\\projects\\local-scratch"),
                "{token}: {local_rows:?}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_deduplicates_github_repos_and_matches_https_and_ssh_remotes(
    cx: &mut TestAppContext,
) {
    let (handle, view, _rx_local, _rx_contabo, _rx_hetzner) = setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);

        let gh_rows = draft_picker_rows(view.read(cx), "github");
        let multibot_rows: Vec<_> = gh_rows
            .iter()
            .filter(|(_, label, _)| label == "valentinyeo/multibot")
            .collect();
        assert_eq!(multibot_rows.len(), 1, "repo must be deduplicated across hosts");
        assert_eq!(
            multibot_rows[0].2,
            "On contabo, This PC · Rust desktop & daemon"
        );

        let ht = gh_rows
            .iter()
            .find(|(_, label, _)| label == "hypertask-ai/hypertask")
            .expect("private repo missing");
        assert_eq!(ht.2, "Private · On contabo · Product workspace");
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_github_drilldown_opens_existing_clones_missing_and_esc_returns(
    cx: &mut TestAppContext,
) {
    let (handle, view, mut rx_local, mut rx_contabo, mut rx_hetzner) =
        setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);

        // Drain initial ListProjectDirs requests.
        while rx_local.try_recv().is_ok() {}
        while rx_contabo.try_recv().is_ok() {}
        while rx_hetzner.try_recv().is_ok() {}

        // Switch to GitHub scope and filter to "multibot".
        window.click("palette-scope-github", cx);
        window.render_frame(cx);
        window.input("multibot", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);

        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert!(matches!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftCloneTarget {
                ref repo,
                return_scope: DraftLauncherScope::GitHub,
                ref return_query,
            } if repo.name_with_owner == "valentinyeo/multibot" && return_query == "multibot"
        ));
        assert!(window.try_find("palette-scope-bar").is_none());
        assert!(window.find("palette-launcher-footer").visible());

        // Rows list Open existing on contabo & This PC BEFORE Clone to hetzner.
        let target_rows = draft_picker_rows(view.read(cx), "");
        assert_eq!(
            target_rows
                .iter()
                .map(|(_, label, chord)| (label.as_str(), chord.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("Open existing on contabo", "/home/valentin/projects/multibot"),
                ("Open existing on This PC", "C:\\Users\\valen\\projects\\multibot"),
                ("Clone to hetzner", "hetzner · ~/projects/multibot"),
            ]
        );

        // Esc returns to DraftProjectPicker restoring scope and query (does not close palette).
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftProjectPicker {
                scope: DraftLauncherScope::GitHub,
            }
        );
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            "multibot"
        );

        // Enter drill-down again, verify Backspace on empty query also returns, then enter and pick "Open existing on This PC" (row index 1).
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftCloneTarget { .. }
        ));
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftProjectPicker {
                scope: DraftLauncherScope::GitHub,
            }
        );
        assert_eq!(
            view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
            "multibot"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        window.press("down", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        {
            let v = view.read(cx);
            assert_eq!(v.active_modal, ActiveModal::None);
            let draft = v.chat_state.draft_session.as_ref().unwrap();
            assert_eq!(draft.host, "localhost");
            assert_eq!(
                draft.cwd.as_deref(),
                Some("C:\\Users\\valen\\projects\\multibot")
            );
            assert!(
                v.inputs
                    .prompt_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        }

        // Re-open launcher, pick uncloned "valentinyeo/postbox", and clone to hetzner.
        window.click("draft-project-pill", cx);
        window.render_frame(cx);
        window.input("github postbox", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftCloneTarget { ref repo, .. } if repo.name_with_owner == "valentinyeo/postbox"
        ));
        let clone_row = draft_picker_row(view.read(cx), "", "Clone to hetzner");
        view.update(cx, |v, cx| {
            v.execute_palette_row(clone_row, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(
            take_create_project_request(&mut rx_hetzner),
            Some((
                "postbox".into(),
                Some("https://github.com/valentinyeo/postbox.git".into()),
            ))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_footer_harness_pills_switch_agent_without_closing_launcher(
    cx: &mut TestAppContext,
) {
    let (handle, view, _rx_local, mut rx_contabo, _rx_hetzner) = setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        while rx_contabo.try_recv().is_ok() {}

        window.click("palette-harness-pi", cx);
        window.render_frame(cx);
        {
            let v = view.read(cx);
            assert_eq!(v.active_modal, ActiveModal::Palette);
            assert_eq!(v.chat_state.draft_session.as_ref().unwrap().agent, AgentKind::Pi);
            assert!(
                v.inputs
                    .palette_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        }
        assert!(
            std::iter::from_fn(|| rx_contabo.try_recv().ok())
                .any(|req| matches!(req, ClientRequest::ListCommands { agent: AgentKind::Pi, .. }))
        );

        // Selecting a project carries the chosen harness into the focused draft composer.
        window.input("hypertask", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, ActiveModal::None);
        let draft = v.chat_state.draft_session.as_ref().unwrap();
        assert_eq!(draft.agent, AgentKind::Pi);
        assert_eq!(draft.host, "contabo");
        assert_eq!(
            draft.cwd.as_deref(),
            Some("/home/valentin/projects/hypertask")
        );
        assert!(
            v.inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();
}

/// Every Shell sent to one host so far, as `(cwd, options)`.
fn shell_spawns(rx: &mut ProjectRequests) -> Vec<(String, Option<multibot_proto::SessionOptions>)> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|request| match request {
            ClientRequest::SpawnSession {
                agent: AgentKind::Shell,
                cwd,
                initial_prompt: None,
                options,
                ..
            } => Some((cwd, options)),
            _ => None,
        })
        .collect()
}

fn local_shell_options(id: &str) -> Option<multibot_proto::SessionOptions> {
    Some(multibot_proto::SessionOptions {
        model: Some(id.into()),
        ..Default::default()
    })
}

#[gpui_kit::test]
fn draft_launcher_shell_pill_opens_a_server_shell_without_a_first_prompt(cx: &mut TestAppContext) {
    let (handle, view, mut rx_local, mut rx_contabo, mut rx_hetzner) =
        setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        // A picked folder opens there; "No project" opens the server's home folder.
        for (label, cwd) in [
            ("valentinyeo.com", "/srv/valentinyeo.com"),
            ("No project", "~"),
        ] {
            window.press("ctrl-t", cx);
            window.render_frame(cx);
            assert_ne!(
                view.read(cx)
                    .chat_state
                    .draft_session
                    .as_ref()
                    .unwrap()
                    .agent,
                AgentKind::Shell,
                "a Shell must not become the default harness"
            );
            window.click("palette-harness-shell", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
            view.update(cx, |v, _| {
                let draft = v.chat_state.draft_session.as_mut().unwrap();
                assert_eq!(draft.agent, AgentKind::Shell);
                draft.workspace_id = Some("draft-workspace".into());
            });

            let row = draft_picker_row(view.read(cx), "hetzner", label);
            view.update(cx, |v, cx| {
                v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
            });
            window.render_frame(cx);
            assert_eq!(shell_spawns(&mut rx_hetzner), vec![(cwd.to_string(), None)]);
            assert!(shell_spawns(&mut rx_contabo).is_empty());
            assert!(shell_spawns(&mut rx_local).is_empty());
            let v = view.read(cx);
            assert_eq!(v.active_modal, ActiveModal::None);
            assert!(v.chat_state.draft_session.is_none());
            assert_eq!(v.chat_state.last_draft_agent, None);
            assert_eq!(v.selection.pending_spawn_host.as_deref(), Some("hetzner"));
            assert_eq!(
                v.selection.pending_spawn_workspace_id.as_deref(),
                Some("draft-workspace")
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_shell_on_this_pc_offers_powershell_and_cmd(cx: &mut TestAppContext) {
    let (handle, view, mut rx_local, _rx_contabo, _rx_hetzner) = setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        let folder = r"C:\Users\valen\projects\local-scratch";
        let detail = |view: &MultibotView| {
            draft_picker_rows(view, "this pc local-scratch")
                .into_iter()
                .find(|(_, label, _)| label == "local-scratch")
                .unwrap()
                .2
        };
        for (pill, id, name) in [
            (None, "pwsh", "PowerShell"),
            (Some("palette-windows-shell-cmd"), "cmd", "CMD"),
        ] {
            window.press("ctrl-t", cx);
            window.render_frame(cx);
            assert!(window.try_find("palette-windows-shell-pwsh").is_none());
            assert!(window.try_find("palette-windows-shell-cmd").is_none());
            assert_eq!(detail(view.read(cx)), format!("This PC · {folder}"));

            window.click("palette-harness-shell", cx);
            window.render_frame(cx);
            assert!(window.find("palette-windows-shell-pwsh").visible());
            assert!(window.find("palette-windows-shell-cmd").visible());
            if let Some(pill) = pill {
                window.click(pill, cx);
                window.render_frame(cx);
            }
            assert_eq!(
                detail(view.read(cx)),
                format!("This PC · {name} · {folder}")
            );

            let row = draft_picker_row(view.read(cx), "this pc", "local-scratch");
            view.update(cx, |v, cx| {
                v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
            });
            window.render_frame(cx);
            assert_eq!(
                shell_spawns(&mut rx_local),
                vec![(folder.to_string(), local_shell_options(id))]
            );
            assert!(view.read(cx).chat_state.draft_session.is_none());
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_shell_opens_in_existing_clones_and_newly_created_folders(
    cx: &mut TestAppContext,
) {
    let (handle, view, mut rx_local, mut rx_contabo, _rx_hetzner) =
        setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        // GitHub repo already cloned on This PC.
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.click("palette-harness-shell", cx);
        window.render_frame(cx);
        window.input("github multibot", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let row = draft_picker_row(view.read(cx), "", "Open existing on This PC");
        view.update(cx, |v, cx| {
            v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            shell_spawns(&mut rx_local),
            vec![(
                r"C:\Users\valen\projects\multibot".to_string(),
                local_shell_options("pwsh"),
            )]
        );

        // A folder the server still has to create: the Shell waits for its reply.
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.click("palette-harness-shell", cx);
        window.render_frame(cx);
        let row = draft_picker_row(
            view.read(cx),
            "contabo fresh-box",
            "Create folder “fresh-box” on contabo",
        );
        view.update(cx, |v, cx| {
            v.execute_palette_row(row, now_unix_ms(), Some(window), cx);
        });
        assert!(shell_spawns(&mut rx_contabo).is_empty());
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event_with_hint(
                "contabo",
                project_dir_ready("/home/valentin/projects/fresh-box", false),
                false,
                cx,
            );
        });
        assert_eq!(
            shell_spawns(&mut rx_contabo),
            vec![("/home/valentin/projects/fresh-box".to_string(), None)]
        );
        assert!(view.read(cx).chat_state.draft_session.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn new_shell_command_on_this_pc_opens_powershell(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.connected_host = Some("localhost".into());
            v.connection.host_txs.insert("localhost".into(), tx);
        });
        open_spawn_shell_from_palette(&view, window, cx);
        assert_eq!(
            shell_spawns(&mut rx),
            vec![(".".to_string(), local_shell_options("pwsh"))]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_launcher_displays_localhost_as_this_pc_in_scope_pills_and_rows(cx: &mut TestAppContext) {
    let (handle, view, _rx_local, _rx_contabo, _rx_hetzner) = setup_unified_launcher_hosts(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);

        let scope_bar_id = gpui_kit::ElementId::from("palette-scope-bar");
        let scope_texts: Vec<String> = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|t| t.visible() && t.path().contains(&scope_bar_id))
            .map(|t| t.text().to_string())
            .collect();
        assert!(
            scope_texts.iter().any(|t| t == "This PC"),
            "scope pill must display 'This PC' for localhost: {scope_texts:?}"
        );
        assert!(
            !scope_texts.iter().any(|t| t == "localhost"),
            "scope pill must not display raw 'localhost': {scope_texts:?}"
        );

        // Host-scoped localhost rows display "This PC".
        view.update(cx, |v, cx| {
            v.set_draft_launcher_scope(DraftLauncherScope::Host("localhost".into()), window, cx);
        });
        window.render_frame(cx);
        let rows = draft_picker_rows(view.read(cx), "");
        assert!(
            rows.iter()
                .all(|(_, _, chord)| chord == "This PC" || chord.starts_with("This PC · ")),
            "localhost rows must display 'This PC': {rows:?}"
        );
    })
    .unwrap();
}

const RANK_INNE: &str = "Inne CRO";
const RANK_CONTABO: &str = "VPS Contabo";

/// Opens the launcher from a draft on `Inne CRO`, the host that sorts first by name.
/// `chats` is `(host, cwd, in the Hypertask workspace, last activity)` and `rules` are the
/// folders attached to that workspace. The returned receivers keep both hosts connected.
fn open_ranked_launcher(
    cx: &mut TestAppContext,
    dirs: &[(&str, &str)],
    chats: &[(&str, &str, bool, i64)],
    rules: &[&str],
    inside_hypertask: bool,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<MultibotView>,
    Vec<ProjectRequests>,
) {
    let (handle, view) = open_view(cx);
    let mut receivers = Vec::new();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.connected_host = Some(RANK_INNE.into());
            for host in [RANK_INNE, RANK_CONTABO] {
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                v.connection.host_txs.insert(host.into(), tx);
                receivers.push(rx);
                v.handle_daemon_server_event_with_hint(
                    host,
                    multibot_proto::ServerEvent::ProjectDirs {
                        directories: dirs
                            .iter()
                            .filter(|(dir_host, _)| *dir_host == host)
                            .map(|(_, path)| path.to_string())
                            .collect(),
                        git_remotes: std::collections::BTreeMap::new(),
                        github_repos: Vec::new(),
                    },
                    false,
                    cx,
                );
            }
            let store = &mut v.sidebar_state.workspace_store;
            let workspace_id = store.create_workspace("Hypertask", None).unwrap().id;
            for path in rules {
                store
                    .add_workspace_folder(&workspace_id, Some(RANK_CONTABO.into()), path)
                    .unwrap();
            }
            v.connection.host_sessions = chats
                .iter()
                .enumerate()
                .map(|(idx, (host, cwd, in_hypertask, activity_ms))| {
                    let summary = ranked_chat(&format!("ranked-{idx}"), cwd, *activity_ms);
                    if *in_hypertask {
                        let key = multibot_core::workspaces::canonical_session_key(
                            host,
                            summary.agent,
                            &summary.id,
                        );
                        v.sidebar_state
                            .workspace_store
                            .assign_session_workspace(&key, &workspace_id);
                    }
                    (host.to_string(), summary)
                })
                .collect();
            if inside_hypertask {
                v.sidebar_state.active_workspace_id = workspace_id;
            }
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
    })
    .unwrap();
    (handle, view, receivers)
}

fn ranked_chat(id: &str, cwd: &str, activity_ms: i64) -> SessionSummary {
    SessionSummary {
        id: id.into(),
        agent: AgentKind::Claude,
        cwd: Some(cwd.into()),
        updated_at_ms: activity_ms,
        ..Default::default()
    }
}

/// `label @ host` of every folder and "No project" row, without create or clone rows.
fn ranked_rows(view: &MultibotView, query: &str) -> Vec<String> {
    draft_picker_rows(view, query)
        .into_iter()
        .filter(|(id, _, _)| id.starts_with("pal-draft-project:"))
        .map(|(_, label, chord)| {
            let host = chord.split(" · ").next().unwrap_or_default();
            format!("{label} @ {host}")
        })
        .collect()
}

#[gpui_kit::test]
fn ctrl_t_puts_the_active_workspace_folder_first(cx: &mut TestAppContext) {
    let hypertask = "/home/valentin/projects/hypertask";
    let (handle, view, _receivers) = open_ranked_launcher(
        cx,
        &[
            (RANK_INNE, "/home/inne"),
            (RANK_INNE, "/home/inne/.local/state/inne-ad-research/work"),
            (RANK_INNE, "/home/inne/projects"),
            (RANK_CONTABO, "/home/valentin/projects/alpha"),
            (RANK_CONTABO, "/home/valentin/projects/billing"),
            (RANK_CONTABO, hypertask),
        ],
        &[
            // Four chats under two spellings of one folder outnumber the three in billing.
            (RANK_CONTABO, hypertask, true, 10),
            (RANK_CONTABO, hypertask, true, 11),
            (RANK_CONTABO, "/home/valentin/projects/hypertask/", true, 12),
            (RANK_CONTABO, "/home/valentin/projects/hypertask/", true, 13),
            (RANK_CONTABO, "/home/valentin/projects/billing", true, 90),
            (RANK_CONTABO, "/home/valentin/projects/billing", true, 91),
            (RANK_CONTABO, "/home/valentin/projects/billing", true, 92),
            (RANK_INNE, "/home/inne/projects", false, 100),
            (RANK_INNE, "/home/inne/projects", false, 101),
            (RANK_INNE, "/home/inne/projects", false, 102),
            (RANK_INNE, "/home/inne/projects", false, 103),
            (RANK_INNE, "/home/inne/projects", false, 104),
        ],
        &[],
        true,
    );
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .host,
            RANK_INNE,
            "the draft host must not be what lifts the workspace folder"
        );
        assert_eq!(
            ranked_rows(view.read(cx), ""),
            [
                "hypertask @ VPS Contabo",
                "billing @ VPS Contabo",
                "alpha @ VPS Contabo",
                "projects @ Inne CRO",
                "inne @ Inne CRO",
                "work @ Inne CRO",
                "No project @ VPS Contabo",
                "No project @ Inne CRO",
            ]
        );
        window.press("enter", cx);
        window.render_frame(cx);
        let draft = view.read(cx).chat_state.draft_session.as_ref().unwrap();
        assert_eq!(draft.host, RANK_CONTABO);
        assert_eq!(draft.cwd.as_deref(), Some(hypertask));
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_t_orders_workspace_folders_by_chats_then_rules_then_name(cx: &mut TestAppContext) {
    let (handle, view, _receivers) = open_ranked_launcher(
        cx,
        &[
            (RANK_CONTABO, "/srv/api-docs"),
            (RANK_CONTABO, "/srv/hypertask"),
            (RANK_CONTABO, "/srv/hypertask-mobile"),
            (RANK_CONTABO, "/srv/hypertask-old"),
            (RANK_CONTABO, "/srv/infra"),
            (RANK_CONTABO, "/srv/infra/api"),
            (RANK_CONTABO, "/srv/zz-docs"),
            (RANK_CONTABO, "/srv/another"),
        ],
        &[
            (RANK_CONTABO, "/srv/hypertask", true, 10),
            (RANK_CONTABO, "/srv/hypertask", true, 11),
            (RANK_CONTABO, "/srv/hypertask-mobile", true, 90),
            (RANK_CONTABO, "/srv/zz-docs", true, 5),
            // Busy, but another workspace's chats.
            (RANK_CONTABO, "/srv/another", false, 95),
            (RANK_CONTABO, "/srv/another", false, 96),
            (RANK_CONTABO, "/srv/another", false, 97),
        ],
        &["/srv/zz-docs/", "/srv/infra"],
        true,
    );
    let contabo_order = [
        "hypertask @ VPS Contabo",
        "zz-docs @ VPS Contabo",
        "hypertask-mobile @ VPS Contabo",
        "infra @ VPS Contabo",
        "hypertask-old @ VPS Contabo",
        "api @ VPS Contabo",
        "another @ VPS Contabo",
        "api-docs @ VPS Contabo",
        "No project @ VPS Contabo",
    ];
    cx.update_window(handle, |_, window, cx| {
        let rows = ranked_rows(view.read(cx), "");
        assert_eq!(rows[..contabo_order.len()], contabo_order);
        assert_eq!(rows[contabo_order.len()..], ["No project @ Inne CRO"]);

        view.update(cx, |v, cx| {
            v.set_draft_launcher_scope(DraftLauncherScope::Host(RANK_CONTABO.into()), window, cx);
        });
        assert_eq!(ranked_rows(view.read(cx), ""), contabo_order);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_t_outside_a_workspace_ranks_folders_by_use(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID};
    let (handle, view, _receivers) = open_ranked_launcher(
        cx,
        &[
            (RANK_INNE, "/srv/alpha"),
            (RANK_INNE, "/srv/beta"),
            (RANK_INNE, "/srv/gamma"),
            (RANK_INNE, "/srv/zeta"),
            (RANK_CONTABO, "/srv/idle"),
            (RANK_CONTABO, "/srv/omega"),
        ],
        &[
            (RANK_INNE, "/srv/zeta", false, 10),
            (RANK_INNE, "/srv/zeta", false, 11),
            (RANK_INNE, "/srv/beta", false, 50),
            (RANK_INNE, "/srv/gamma", false, 90),
            (RANK_CONTABO, "/srv/omega", false, 99),
        ],
        &[],
        false,
    );
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, _| {
            // Archived chats are not live use.
            for idx in 0..3 {
                let mut chat = ranked_chat(&format!("archived-{idx}"), "/srv/alpha", 200);
                chat.archived = true;
                v.connection.host_sessions.push((RANK_INNE.into(), chat));
            }
        });
        for scope in [ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID] {
            view.update(cx, |v, _| {
                v.sidebar_state.active_workspace_id = scope.into();
            });
            assert_eq!(
                ranked_rows(view.read(cx), ""),
                [
                    "zeta @ Inne CRO",
                    "gamma @ Inne CRO",
                    "beta @ Inne CRO",
                    "alpha @ Inne CRO",
                    "omega @ VPS Contabo",
                    "idle @ VPS Contabo",
                    "No project @ Inne CRO",
                    "No project @ VPS Contabo",
                ],
                "{scope}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_t_search_prefers_folder_name_matches_then_use(cx: &mut TestAppContext) {
    let (handle, view, _receivers) = open_ranked_launcher(
        cx,
        &[
            (RANK_CONTABO, "/app/logs"),
            (RANK_CONTABO, "/project/site"),
            (RANK_CONTABO, "/srv/app"),
            (RANK_CONTABO, "/srv/app-mobile"),
            (RANK_CONTABO, "/srv/app-tools"),
            (RANK_CONTABO, "/srv/my-app"),
            (RANK_CONTABO, "/srv/notes-project"),
        ],
        &[
            (RANK_CONTABO, "/srv/app-tools", true, 10),
            (RANK_CONTABO, "/srv/app-tools", true, 11),
            (RANK_CONTABO, "/srv/my-app", true, 20),
            (RANK_CONTABO, "/srv/my-app", true, 21),
            (RANK_CONTABO, "/srv/my-app", true, 22),
            (RANK_CONTABO, "/app/logs", true, 30),
            (RANK_CONTABO, "/app/logs", true, 31),
            (RANK_CONTABO, "/app/logs", true, 32),
            (RANK_CONTABO, "/app/logs", true, 33),
        ],
        &[],
        true,
    );
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(
            ranked_rows(view.read(cx), "app"),
            [
                "app @ VPS Contabo",
                "app-tools @ VPS Contabo",
                "app-mobile @ VPS Contabo",
                "my-app @ VPS Contabo",
                "logs @ VPS Contabo",
            ]
        );
        // A whole typed path beats busier folders that merely start with it.
        assert_eq!(
            ranked_rows(view.read(cx), "/srv/app"),
            [
                "app @ VPS Contabo",
                "app-tools @ VPS Contabo",
                "app-mobile @ VPS Contabo",
            ]
        );
        // One word of "No project" never lifts it above the folders.
        assert_eq!(
            ranked_rows(view.read(cx), "project"),
            [
                "notes-project @ VPS Contabo",
                "site @ VPS Contabo",
                "No project @ VPS Contabo",
                "No project @ Inne CRO",
            ]
        );
        assert_eq!(
            ranked_rows(view.read(cx), "no project"),
            [
                "No project @ VPS Contabo",
                "No project @ Inne CRO",
                "notes-project @ VPS Contabo",
            ]
        );
        window.input("no project", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let draft = view.read(cx).chat_state.draft_session.as_ref().unwrap();
        assert_eq!(draft.host, RANK_CONTABO);
        assert_eq!(draft.cwd, None);
    })
    .unwrap();
}

#[test]
fn workspace_names_match_folder_names_at_word_ends() {
    use super::folder_rank::{NameMatch, name_match};
    for (workspace, leaf, expected) in [
        ("Hypertask", "hypertask", NameMatch::Exact),
        ("Multi Bot", "multibot", NameMatch::Exact),
        ("Multi Bot", "multi-bot", NameMatch::Exact),
        ("Hypertask", "hypertask-mobile", NameMatch::Prefix),
        ("Inne", "inner", NameMatch::None),
        ("Hypertask", "my-hypertask", NameMatch::None),
        ("🚀", "rocket", NameMatch::None),
    ] {
        assert_eq!(name_match(workspace, leaf), expected, "{workspace} / {leaf}");
    }
}

type ProactiveRequests = tokio::sync::mpsc::UnboundedReceiver<ClientRequest>;

/// Selects one chat on a connected daemon and returns the requests the desktop sends it.
fn select_proactive_chat(
    view: &Entity<MultibotView>,
    agent: AgentKind,
    proactive: Option<multibot_proto::ProactiveConfig>,
    cx: &mut gpui_kit::App,
) -> ProactiveRequests {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    view.update(cx, |v, cx| {
        let session = SessionSummary {
            id: "bot".into(),
            title: "Release chat".into(),
            agent,
            source_path: "/t/bot.jsonl".into(),
            proactive,
            ..Default::default()
        };
        v.connection.daemon_tx = Some(tx);
        v.connection.sessions = vec![session.clone()];
        v.selection.selected_session = Some(session);
        cx.notify();
    });
    rx
}

fn proactive_on(goal: &str) -> multibot_proto::ProactiveConfig {
    multibot_proto::ProactiveConfig {
        enabled: true,
        interval_mins: 60,
        goal: goal.into(),
        last_run_ms: Some(7),
        next_run_ms: Some(8),
    }
}

/// Every `SetSessionProactive` sent so far, as `(config, run_now)`.
fn sent_proactive(
    rx: &mut ProactiveRequests,
) -> Vec<(Option<multibot_proto::ProactiveConfig>, bool)> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|request| match request {
            ClientRequest::SetSessionProactive {
                session_id,
                source_path,
                proactive,
                run_now,
                ..
            } => {
                assert_eq!(session_id, "bot");
                assert_eq!(source_path.as_deref(), Some("/t/bot.jsonl"));
                Some((proactive, run_now))
            }
            _ => None,
        })
        .collect()
}

fn command_rows(view: &MultibotView, query: &str) -> Vec<(String, String, String)> {
    view.build_palette_rows(query, now_unix_ms())
        .into_iter()
        .filter_map(|row| match row {
            PaletteRow::Command {
                id, label, chord, ..
            } => Some((id, label, chord)),
            _ => None,
        })
        .collect()
}

#[gpui_kit::test]
fn proactive_mode_is_found_by_every_name_and_enter_starts_hourly_check_ins(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for agent in [AgentKind::Claude, AgentKind::Antigravity] {
            let mut rx = select_proactive_chat(&view, agent, None, cx);
            window.render_frame(cx);
            for name in ["proactive", "grokbot", "dots", "duet"] {
                assert!(
                    command_rows(view.read(cx), name)
                        .iter()
                        .any(|(id, _, chord)| id == "pal-cmd-proactive-mode" && chord.is_empty()),
                    "{name}"
                );
            }
            window.press("ctrl-k", cx);
            window.input("proactive", cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(matches!(
                view.read(cx).palette_state.mode,
                PaletteMode::ProactivePicker { .. }
            ));
            assert!(
                sent_proactive(&mut rx).is_empty(),
                "opening the picker must not change anything"
            );
            window.press("backspace", cx);
            window.render_frame(cx);
            assert!(matches!(
                view.read(cx).palette_state.mode,
                PaletteMode::ProactivePicker { .. }
            ));
            assert!(command_rows(view.read(cx), "off").is_empty());

            window.press("enter", cx);
            window.render_frame(cx);
            let sent = sent_proactive(&mut rx);
            assert_eq!(sent.len(), 1, "{sent:?}");
            let (config, run_now) = &sent[0];
            let config = config.as_ref().unwrap();
            assert!(config.enabled && *run_now);
            assert_eq!((config.interval_mins, config.goal.as_str()), (60, ""));
            assert_eq!(view.read(cx).active_modal, ActiveModal::None);
            assert_eq!(
                view.read(cx).notice.as_deref(),
                Some("Proactive mode on (every 1h). Starting first check-in.")
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn proactive_picker_sends_the_typed_goal_with_the_chosen_cadence(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut rx = select_proactive_chat(&view, AgentKind::Claude, None, cx);
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("proactive", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        window.input("Watch PRs and check failing CI", cx);
        window.render_frame(cx);
        let rows = command_rows(view.read(cx), "Watch PRs and check failing CI");
        assert_eq!(rows.len(), 4);
        assert!(
            rows.iter()
                .all(|(_, label, _)| label.ends_with("Goal: Watch PRs and check failing CI"))
        );
        window.click("pal-proactive-30", cx);
        window.render_frame(cx);
        let sent = sent_proactive(&mut rx);
        assert_eq!(sent.len(), 1, "{sent:?}");
        let config = sent[0].0.as_ref().unwrap();
        assert_eq!(config.goal, "Watch PRs and check failing CI");
        assert_eq!(config.interval_mins, 30);
        assert!(sent[0].1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn enabled_proactive_chat_shows_its_state_and_can_run_now_or_turn_off(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for goal in ["", "Watch CI"] {
            for (pick, expected) in [
                ("pal-proactive-run-now", Some(proactive_on(goal))),
                ("pal-proactive-off", None),
            ] {
                let mut rx = select_proactive_chat(
                    &view,
                    AgentKind::Claude,
                    Some(proactive_on(goal)),
                    cx,
                );
                window.render_frame(cx);
                assert!(
                    command_rows(view.read(cx), "proactive")
                        .iter()
                        .any(|(id, _, chord)| id == "pal-cmd-proactive-mode" && chord == "On · 1h")
                );
                window.press("ctrl-k", cx);
                window.input("proactive", cx);
                window.press("enter", cx);
                window.render_frame(cx);
                assert_eq!(
                    view.read(cx).inputs.palette_input.read(cx).value().as_ref(),
                    goal
                );
                // The saved goal is prefilled and must not hide the controls.
                let rows = command_rows(view.read(cx), goal);
                let active: Vec<_> = rows
                    .iter()
                    .filter(|(_, _, chord)| chord == "Active")
                    .map(|(id, _, _)| id.as_str())
                    .collect();
                assert_eq!(active, ["pal-proactive-60"]);
                assert_eq!(rows.len(), 6);
                window.click(pick, cx);
                window.render_frame(cx);
                let run_now = expected.is_some();
                assert_eq!(sent_proactive(&mut rx), vec![(expected, run_now)]);
                assert_eq!(view.read(cx).active_modal, ActiveModal::None);
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn proactive_mode_uses_the_tab_context_chat_and_refuses_shells(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for (agent, refused) in [(AgentKind::Shell, true), (AgentKind::Codex, false)] {
            let _rx = select_proactive_chat(&view, agent, None, cx);
            view.update(cx, |v, cx| {
                v.notice = None;
                let session = v.connection.sessions[0].clone();
                let key = v.session_key_for(&session);
                v.selection.selected_session = None;
                v.open_palette_tab_context(key.clone(), window, cx);
                let row = v
                    .build_palette_rows("proactive", now_unix_ms())
                    .into_iter()
                    .find(|row| {
                        matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-proactive-mode")
                    })
                    .unwrap();
                v.execute_palette_row(row, now_unix_ms(), Some(&mut *window), cx);
                if refused {
                    assert_eq!(
                        v.notice.as_deref(),
                        Some("Shell sessions cannot use proactive mode.")
                    );
                    assert_eq!(v.active_modal, ActiveModal::None);
                } else {
                    assert_eq!(
                        v.palette_state.mode,
                        PaletteMode::ProactivePicker { session_key: key }
                    );
                }
            });
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn proactive_notice_never_claims_a_check_in_started_on_a_busy_chat(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, _, cx| {
        for (current, pick, expected) in [
            (
                None,
                "pal-proactive-60",
                "Proactive mode on (every 1h). Chat is busy or paused, so the first check-in runs on schedule.",
            ),
            (
                Some(proactive_on("")),
                "pal-proactive-run-now",
                "Chat is busy or paused. The next check-in runs on schedule.",
            ),
        ] {
            let mut rx = select_proactive_chat(&view, AgentKind::Claude, current, cx);
            view.update(cx, |v, _| {
                v.connection.sessions[0].working = true;
                let key = v.session_key_for(&v.connection.sessions[0]);
                v.apply_proactive_choice(&key, pick, "");
                assert_eq!(v.notice.as_deref(), Some(expected));
            });
            assert_eq!(sent_proactive(&mut rx).len(), 1);
        }
    })
    .unwrap();
}
