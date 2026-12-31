use super::*;
use gpui_kit::{AppContext, Entity, Focusable, TestAppContext, WindowOptions, test::TestWindowExt};
use multibot_core::workspaces::canonicalize_session_title;
use multibot_core::workspaces::{DEFAULT_WORKSPACE_ID, PinScope};
use multibot_proto::AgentKind;
use std::sync::Arc;
use std::time::Duration;

fn sample_sessions() -> Vec<SessionSummary> {
    vec![
        SessionSummary {
            id: "s1".into(),
            agent: AgentKind::Claude,
            title: "Pinned Chat".into(),
            cwd: Some("/repo/app".into()),
            source_path: "/tmp/s1.jsonl".into(),
            updated_at_ms: 5_000,
            working: true,
            needs_attention: true,
            last_assistant_id: Some("a1".into()),
            last_assistant_ms: Some(5_000),
            ..Default::default()
        },
        SessionSummary {
            id: "s2".into(),
            agent: AgentKind::Codex,
            title: "Grouped Chat".into(),
            cwd: Some("/repo/api".into()),
            source_path: "/tmp/s2.jsonl".into(),
            updated_at_ms: 4_000,
            needs_attention: true,
            last_assistant_id: Some("a2".into()),
            last_assistant_ms: Some(4_000),
            ..Default::default()
        },
        SessionSummary {
            id: "s3".into(),
            agent: AgentKind::Antigravity,
            title: "Recent Read Chat".into(),
            cwd: Some("/repo/ui".into()),
            source_path: "/tmp/s3.jsonl".into(),
            updated_at_ms: 3_000,
            needs_attention: false,
            ..Default::default()
        },
    ]
}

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
            cx.new(|cx| {
                let mut view = MultibotView::new(rt, window, cx);
                view.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.to_string();
                view
            })
        })
        .unwrap()
    })
}

#[gpui_kit::test]
fn sidebar_drag_threshold_keeps_clicks_and_does_not_select_during_drag(cx: &mut TestAppContext) {
    use gpui_kit::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point};

    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state.workspace_store = WorkspaceStore::new();
            v.connection.sessions = sample_sessions();
            v.set_sidebar_mode_synced(SidebarMode::Open, cx);
            cx.notify();
        });
        window.render_frame(cx);
        for (row, distance, should_drag) in [("session-0", 2.0, false), ("session-1", 3.0, true)] {
            let start = window.find(row).bounds().center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: start,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            let before = view.read(cx).selection.selected_session.clone();
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: start,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            let end = start + point(px(distance), px(0.0));
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: end,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(cx.has_active_drag(), should_drag);
            assert_eq!(view.read(cx).selection.selected_session, before);
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: end,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(!cx.has_active_drag());
            assert_eq!(
                view.read(cx)
                    .selection
                    .selected_session
                    .as_ref()
                    .unwrap()
                    .id,
                "s1"
            );
            assert!(
                view.read(cx)
                    .sidebar_state
                    .workspace_store
                    .groups
                    .is_empty()
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_drag_adds_moves_and_ungroups_via_headers_and_member_rows(cx: &mut TestAppContext) {
    for scope in [DEFAULT_WORKSPACE_ID, STARRED_WORKSPACE_ID] {
        let (handle, view) = open_view(cx);
        cx.update_window(handle, |_, window, cx| {
            let (keys, first, second) = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.sessions = sample_sessions();
                v.connection.sessions.push(SessionSummary {
                    id: "s4".into(),
                    agent: AgentKind::Claude,
                    title: "Other recent".into(),
                    updated_at_ms: 2_000,
                    ..Default::default()
                });
                let keys = v
                    .session_inputs()
                    .iter()
                    .map(|s| s.key.clone())
                    .collect::<Vec<_>>();
                let store = &mut v.sidebar_state.workspace_store;
                if scope == STARRED_WORKSPACE_ID {
                    for key in &keys {
                        store.favorites.insert(key.clone());
                    }
                    store.toggle_group_for_session(&keys[0], DEFAULT_WORKSPACE_ID, None, "Normal");
                }
                let first = store.create_group(scope, "First", None).id;
                let second = store.create_group(scope, "Second", None).id;
                store.toggle_group_for_session(&keys[1], scope, Some(&first), "");
                store.toggle_group_for_session(&keys[2], scope, Some(&second), "");
                v.sidebar_state.active_workspace_id = scope.into();
                v.set_sidebar_mode_synced(SidebarMode::Open, cx);
                cx.notify();
                (keys, first, second)
            });
            window.render_frame(cx);
            let membership = |cx: &gpui_kit::App| {
                let meta = &view.read(cx).sidebar_state.workspace_store.session_meta[&keys[0]];
                if scope == STARRED_WORKSPACE_ID {
                    meta.starred_group_id.clone()
                } else {
                    meta.group_id.clone()
                }
            };

            window.drag_to("session-0", "sidebar-group-0", cx);
            assert_eq!(membership(cx), Some(first.clone()));
            assert!(window.find("sidebar-group-0-item-0").visible());
            assert_eq!(view.read(cx).selection.selected_session, None);

            // Dropping onto the same group must not toggle membership off.
            window.drag_to("sidebar-group-0-item-0", "sidebar-group-0-item-1", cx);
            assert_eq!(membership(cx), Some(first.clone()));

            window.drag_to("sidebar-group-0-item-0", "sidebar-group-1-item-0", cx);
            assert_eq!(membership(cx), Some(second.clone()));
            assert!(window.find("sidebar-group-1-item-0").visible());

            window.drag_to("sidebar-group-1-item-0", "sidebar-recents-header", cx);
            assert_eq!(membership(cx), None);
            assert!(window.find("session-0").visible());

            window.drag_to("session-0", "sidebar-group-0-item-0", cx);
            assert_eq!(membership(cx), Some(first.clone()));
            window.drag_to("sidebar-group-0-item-0", "session-0", cx);
            assert_eq!(membership(cx), None);
            assert!(window.find("session-0").visible());
            assert_eq!(view.read(cx).selection.selected_session, None);

            view.update(cx, |v, cx| {
                v.sidebar_state
                    .workspace_store
                    .toggle_pin(&keys[0], PinScope::for_workspace_id(scope));
                cx.notify();
            });
            window.render_frame(cx);
            window.drag_to("sidebar-pin-0", "sidebar-group-0", cx);
            assert_eq!(membership(cx), Some(first.clone()));
            assert!(
                !view
                    .read(cx)
                    .sidebar_state
                    .workspace_store
                    .is_pinned(&keys[0], PinScope::for_workspace_id(scope))
            );
            window.drag_to("sidebar-group-0-item-0", "sidebar-recents-header", cx);
            assert_eq!(membership(cx), None);

            // Moving a group's last member prunes only the emptied group.
            window.drag_to("sidebar-group-0-item-0", "sidebar-group-1", cx);
            let store = &view.read(cx).sidebar_state.workspace_store;
            assert!(!store.groups.iter().any(|g| g.id == first));
            assert!(store.groups.iter().any(|g| g.id == second));
            let meta = &store.session_meta[&keys[1]];
            assert_eq!(
                if scope == STARRED_WORKSPACE_ID {
                    &meta.starred_group_id
                } else {
                    &meta.group_id
                },
                &Some(second)
            );
            if scope == STARRED_WORKSPACE_ID {
                assert!(
                    view.read(cx).sidebar_state.workspace_store.session_meta[&keys[0]]
                        .group_id
                        .is_some()
                );
                assert!(
                    view.read(cx)
                        .sidebar_state
                        .workspace_store
                        .favorites
                        .contains(&keys[0])
                );
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn dragging_section_headers_reorders_sections_without_toggling_collapse(cx: &mut TestAppContext) {
    for scope in [DEFAULT_WORKSPACE_ID, STARRED_WORKSPACE_ID] {
        let (handle, view) = open_view(cx);
        cx.update_window(handle, |_, window, cx| {
            let (keys, ids) = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.sessions = sample_sessions();
                v.connection.sessions.push(SessionSummary {
                    id: "s4".into(),
                    agent: AgentKind::Claude,
                    title: "Other recent".into(),
                    updated_at_ms: 2_000,
                    ..Default::default()
                });
                let keys = v
                    .session_inputs()
                    .iter()
                    .map(|s| s.key.clone())
                    .collect::<Vec<_>>();
                let store = &mut v.sidebar_state.workspace_store;
                if scope == STARRED_WORKSPACE_ID {
                    for key in &keys {
                        store.favorites.insert(key.clone());
                    }
                }
                let ids = ["Innovation", "Design", "Advisor"]
                    .iter()
                    .zip(&keys)
                    .map(|(name, key)| {
                        let id = store.create_group(scope, name, None).id;
                        store.toggle_group_for_session(key, scope, Some(&id), "");
                        id
                    })
                    .collect::<Vec<_>>();
                v.sidebar_state.active_workspace_id = scope.into();
                v.set_sidebar_mode_synced(SidebarMode::Open, cx);
                cx.notify();
                (keys, ids)
            });
            window.render_frame(cx);
            let sections = |cx: &gpui_kit::App| {
                let v = view.read(cx);
                let layout = v.sidebar_layout(0);
                let names = layout
                    .groups
                    .iter()
                    .map(|g| g.group.name.clone())
                    .collect::<Vec<_>>();
                (names, v.active_ctrl_digit_order())
            };
            let collapsed = |cx: &gpui_kit::App| {
                view.read(cx)
                    .sidebar_state
                    .workspace_store
                    .groups
                    .iter()
                    .map(|g| g.collapsed)
                    .collect::<Vec<_>>()
            };
            let ctrl = |order: [usize; 4]| order.map(|i| keys[i].clone()).to_vec();
            assert_eq!(
                sections(cx),
                (
                    vec!["Innovation".into(), "Design".into(), "Advisor".into()],
                    ctrl([0, 1, 2, 3])
                )
            );

            window.drag_to("sidebar-group-2", "sidebar-group-0", cx);
            window.render_frame(cx);
            assert_eq!(
                sections(cx),
                (
                    vec!["Advisor".into(), "Innovation".into(), "Design".into()],
                    ctrl([2, 0, 1, 3])
                )
            );
            assert_eq!(collapsed(cx), [false, false, false]);
            assert!(!cx.has_active_drag());

            window.drag_to("sidebar-group-0", "sidebar-group-2", cx);
            window.render_frame(cx);
            assert_eq!(
                sections(cx),
                (
                    vec!["Innovation".into(), "Design".into(), "Advisor".into()],
                    ctrl([0, 1, 2, 3])
                )
            );
            assert_eq!(collapsed(cx), [false, false, false]);
            assert_eq!(view.read(cx).selection.selected_session, None);

            // Sessions still drop into sections through the same headers.
            window.drag_to("session-0", "sidebar-group-1", cx);
            let meta = &view.read(cx).sidebar_state.workspace_store.session_meta[&keys[3]];
            let group = if scope == STARRED_WORKSPACE_ID {
                &meta.starred_group_id
            } else {
                &meta.group_id
            };
            assert_eq!(group.as_deref(), Some(ids[1].as_str()));

            // A plain click still collapses; a double-click still renames without flipping it.
            window.click("sidebar-group-1", cx);
            window.render_frame(cx);
            assert_eq!(collapsed(cx), [false, true, false]);
            window.double_click("sidebar-group-0", cx);
            window.render_frame(cx);
            assert_eq!(collapsed(cx), [false, true, false]);
            let rename = view.read(cx).sidebar_state.group_rename.as_ref().unwrap();
            assert_eq!(rename.group_id, ids[0]);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn double_click_group_header_renames_and_persists_with_sync_clocks(cx: &mut TestAppContext) {
    use multibot_core::sync_store::export_sidebar_state;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspaces.json");
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let (group_id, before, baseline) = cx
        .update_window(handle, |_, window, cx| {
            assert!(window.is_window_active());
            let group_id = view.update(cx, |v, cx| {
                v.connection.sessions = sample_sessions();
                let key = v.session_key_for(&v.connection.sessions[1]);
                let group_id = v
                    .sidebar_state
                    .workspace_store
                    .toggle_group_for_session(&key, DEFAULT_WORKSPACE_ID, None, "Backend")
                    .unwrap();
                v.sidebar_state
                    .workspace_store
                    .toggle_group_collapsed(&group_id);
                v.sidebar_state.persist_to_disk = true;
                v.sidebar_state.workspace_path_override = Some(path.clone());
                cx.notify();
                group_id
            });
            let before = view.read(cx).sidebar_state.workspace_store.clone();
            let baseline = export_sidebar_state(&before, &[], dir.path(), &Default::default(), 100);
            window.render_frame(cx);
            window.double_click("sidebar-group-0", cx);
            window.render_frame(cx);
            let rename = view.read(cx).sidebar_state.group_rename.as_ref().unwrap();
            assert_eq!(rename.input.read(cx).value().as_ref(), "Backend");
            assert!(rename.input.read(cx).focus_handle(cx).is_focused(window));
            assert!(window.find("sidebar-group-rename-input").visible());
            (group_id, before, baseline)
        })
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.input("  Infrastructure  ", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.group_rename.is_none());
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.group_rename.is_none());
        let saved = WorkspaceStore::load_from(&path).expect("Enter must persist immediately");
        let mut expected = before;
        expected
            .groups
            .iter_mut()
            .find(|g| g.id == group_id)
            .unwrap()
            .name = "Infrastructure".into();
        assert_eq!(
            saved, expected,
            "rename must preserve IDs, members, collapse and workspace state"
        );
        assert_eq!(view.read(cx).sidebar_state.workspace_store, saved);
        let synced = export_sidebar_state(&saved, &[], dir.path(), &baseline, 200);
        assert_eq!(synced.groups[&group_id].updated_at_ms, 200);
        assert_eq!(synced.session_meta, baseline.session_meta);
        assert_eq!(synced.workspaces, baseline.workspaces);
        assert_eq!(synced.favorites, baseline.favorites);
    })
    .unwrap();
}

#[gpui_kit::test]
fn inline_group_rename_escape_cancels_and_blur_saves_only_nonblank(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspaces.json");
    let (handle, view) = open_view(cx);
    // GPUI emits focus/blur events only for an active platform window.
    cx.update_window(handle, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let before = cx
        .update_window(handle, |_, window, cx| {
            assert!(window.is_window_active());
            view.update(cx, |v, cx| {
                v.connection.sessions = sample_sessions();
                let key = v.session_key_for(&v.connection.sessions[1]);
                v.sidebar_state.workspace_store.toggle_group_for_session(
                    &key,
                    DEFAULT_WORKSPACE_ID,
                    None,
                    "Backend",
                );
                v.sidebar_state.persist_to_disk = true;
                v.sidebar_state.workspace_path_override = Some(path.clone());
                v.persist_workspace_store_if_enabled();
                cx.notify();
            });
            let before = WorkspaceStore::load_from(&path).unwrap();
            window.render_frame(cx);
            window.double_click("sidebar-group-0", cx);
            window.render_frame(cx);
            before
        })
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.input("Cancelled", cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.group_rename.is_none());
        assert_eq!(view.read(cx).sidebar_state.workspace_store, before);
        assert_eq!(WorkspaceStore::load_from(&path).unwrap(), before);
    })
    .unwrap();

    for draft in ["   ", "  Platform  "] {
        cx.update_window(handle, |_, window, cx| {
            window.double_click("sidebar-group-0", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.input(draft, cx);
            let root_focus = view.read(cx).focus.root_focus_handle.clone();
            window.focus(&root_focus, cx);
            window.render_frame(cx);
        })
        .unwrap();
        // InputEvent::Blur is delivered when the outer GPUI update finishes.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(view.read(cx).sidebar_state.group_rename.is_none());
            let saved = WorkspaceStore::load_from(&path).unwrap();
            assert_eq!(
                saved.groups[0].name,
                if draft.trim().is_empty() {
                    "Backend"
                } else {
                    "Platform"
                }
            );
            assert_eq!(saved.session_meta, before.session_meta);
        })
        .unwrap();
    }
    cx.update_window(handle, |_, window, cx| {
        window.double_click("sidebar-group-0", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.input("   ", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.group_rename.is_none());
        assert_eq!(
            view.read(cx).sidebar_state.workspace_store.groups[0].name,
            "Platform"
        );
        assert_eq!(
            WorkspaceStore::load_from(&path).unwrap().groups[0].name,
            "Platform"
        );
    })
    .unwrap();
}

#[test]
fn group_rename_rejects_blank_or_missing_group_without_mutation() {
    use multibot_core::workspaces::WorkspaceError;
    let mut store = WorkspaceStore::new();
    let group = store.create_group(DEFAULT_WORKSPACE_ID, "Backend", None);
    let before = store.clone();
    for draft in ["", " \t\n", "\u{2003}"] {
        assert_eq!(
            store.rename_session_group(&group.id, draft),
            Err(WorkspaceError::EmptyName)
        );
        assert_eq!(store, before);
    }
    assert_eq!(
        store.rename_session_group("missing", "Name"),
        Err(WorkspaceError::NotFound("missing".into()))
    );
    assert_eq!(store, before);
}

#[gpui_kit::test]
fn sidebar_sessions_are_single_line_with_bare_icons(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let keys = view.update(cx, |v, cx| {
            v.sidebar_state.workspace_store = WorkspaceStore::new();
            v.connection.sessions = sample_sessions();
            let keys = v
                .connection
                .sessions
                .iter()
                .map(|session| v.session_key_for(session))
                .collect::<Vec<_>>();
            v.sidebar_state
                .workspace_store
                .toggle_pin(&keys[0], PinScope::Workspace);
            // Persisted icon choices must not affect the new row geometry.
            let meta = v
                .sidebar_state
                .workspace_store
                .session_meta
                .get_mut(&keys[0])
                .unwrap();
            meta.face = Some(23);
            meta.color = Some("#ff0000".into());
            v.set_sidebar_mode_synced(SidebarMode::Open, cx);
            cx.notify();
            keys
        });
        window.render_frame(cx);
        let row = window.find("session-0").bounds();
        let pin = window.find("sidebar-pin-0").bounds();
        assert_eq!(pin.size, row.size);
        assert_eq!(pin.left(), row.left());
        for (id, key, title) in [
            ("sidebar-pin-0", &keys[0], "Pinned Chat"),
            ("session-0", &keys[1], "Grouped Chat"),
        ] {
            assert!(
                window
                    .try_find(gpui_kit::ElementId::Name(format!("{id}-verticon").into()))
                    .is_none()
            );
            let bounds = window.find(id).bounds();
            assert!(
                window
                    .try_find(gpui_kit::ElementId::Name(
                        format!("sidebar-subtitle-{key}").into()
                    ))
                    .is_none()
            );
            let icon = window
                .find(gpui_kit::ElementId::Name(
                    format!("sidebar-icon-{key}").into(),
                ))
                .bounds();
            assert_eq!(icon.size, gpui_kit::size(px(16.0), px(16.0)));
            assert_eq!(icon.left() - bounds.left(), px(12.0));
            assert_eq!(icon.center().y, bounds.center().y);
            let path = window.find(id).path().to_vec();
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| {
                        text.visible() && text.path().starts_with(&path) && text.text() == title
                    })
            );
        }
        view.update(cx, |v, cx| {
            v.sidebar_state
                .workspace_store
                .toggle_pin(&keys[1], PinScope::Workspace);
            v.start_sidebar_rename_with_window(keys[0].clone(), window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("sidebar-rename-input").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        let first_pin = window.find("sidebar-pin-0").bounds();
        let second_pin = window.find("sidebar-pin-1").bounds();
        assert_eq!(first_pin.size, row.size);
        assert_eq!(second_pin.size, row.size);
        assert_eq!(second_pin.top() - first_pin.bottom(), px(2.0));
        assert!(window.find("sidebar-pin-0-status-dot").visible());
        view.update(cx, |v, cx| {
            v.sidebar_state.show_jump_badges = false;
            v.set_sidebar_mode_synced(SidebarMode::Collapsed, cx);
            cx.notify();
        });
        window.render_frame(cx);
        let rail = window.find("sidebar-rail").bounds();
        for (idx, key) in keys.iter().enumerate() {
            let id = gpui_kit::ElementId::Name(format!("rail-session-{idx}").into());
            let tile = window.find(id.clone());
            assert_eq!(tile.bounds().size, gpui_kit::size(px(36.0), px(36.0)));
            assert!(f32::from(tile.bounds().center().x - rail.center().x).abs() <= 1.0);
            assert!(
                window
                    .try_find(gpui_kit::ElementId::Name(
                        format!("rail-session-{idx}-verticon").into()
                    ))
                    .is_none()
            );
            let icon = window
                .find(gpui_kit::ElementId::Name(format!("rail-icon-{key}").into()))
                .bounds();
            assert_eq!(icon.size, gpui_kit::size(px(16.0), px(16.0)));
            assert_eq!(icon.center(), tile.bounds().center());
            let bounds = tile.bounds().scale(window.scale_factor());
            assert!(window.painted_quads().iter().any(|quad| {
                quad.bounds == bounds
                    && quad.background == gpui_kit::Background::from(theme::bg_surface())
            }));
            assert!(window.painted_quads().iter().any(|quad| {
                quad.bounds == bounds && quad.border_color == theme::border_subtle()
            }));
        }
        assert!(window.find("rail-session-0-status").visible());
        window.click("rail-session-0", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "s1");
        });
        let bounds = window
            .find("rail-session-0")
            .bounds()
            .scale(window.scale_factor());
        assert!(window.painted_quads().iter().any(|quad| {
            quad.bounds == bounds
                && quad.background == gpui_kit::Background::from(theme::bg_active_row())
        }));
        assert!(
            window.painted_quads().iter().any(|quad| {
                quad.bounds == bounds && quad.border_color == theme::text_secondary()
            })
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_ctrl_jump_badges_use_white_text_in_dark_outlined_bubbles(cx: &mut TestAppContext) {
    assert_eq!(rows::jump_badge_text_color(), theme::text_primary());
    assert_ne!(rows::jump_badge_text_color(), theme::accent_blue());
    let assert_dark_bubble =
        |window: &gpui_kit::Window, id: &'static str, expected_bg: gpui_kit::Hsla| {
            let badge = window.find(id);
            let bounds = badge.bounds().scale(window.scale_factor());
            let quads = window.painted_quads();
            let has_fill = quads.iter().any(|quad| {
                quad.bounds == bounds && quad.background == gpui_kit::Background::from(expected_bg)
            });
            let has_outline = quads
                .iter()
                .any(|quad| quad.bounds == bounds && quad.border_color == theme::border_subtle());
            let has_no_blue = !quads.iter().any(|quad| {
                quad.bounds == bounds
                    && (quad.background == gpui_kit::Background::from(theme::accent_blue())
                        || quad.border_color == theme::accent_blue())
            });
            assert!(has_fill, "{id} must have a dark fill");
            assert!(has_outline, "{id} must have a subtle outline");
            assert!(has_no_blue, "{id} must not have blue fill or outline");
        };
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let k0 = view.update(cx, |v, cx| {
            v.sidebar_state.workspace_store = WorkspaceStore::new();
            v.connection.sessions = sample_sessions();
            v.sidebar_state.show_jump_badges = true;
            v.set_sidebar_mode_synced(SidebarMode::Open, cx);
            cx.notify();
            v.session_key_for(&v.connection.sessions[0])
        });
        window.render_frame(cx);
        assert_dark_bubble(window, "session-0-jump-badge", theme::bg_surface());

        view.update(cx, |v, cx| {
            v.sidebar_state
                .workspace_store
                .toggle_pin(&k0, PinScope::Workspace);
            cx.notify();
        });
        window.render_frame(cx);
        assert_dark_bubble(window, "sidebar-pin-0-jump-badge", theme::bg_surface());

        view.update(cx, |v, cx| {
            v.set_sidebar_mode_synced(SidebarMode::Collapsed, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert_dark_bubble(window, "rail-session-0-jump-badge", theme::bg_surface());

        view.update(cx, |v, cx| {
            v.sidebar_state.show_jump_badges = false;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("rail-session-0-jump-badge").is_none());

        view.update(cx, |v, cx| {
            v.set_sidebar_mode_synced(SidebarMode::Open, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("session-0-jump-badge").is_none());
        assert!(window.try_find("sidebar-pin-0-jump-badge").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_subworker_badges_only_show_for_live_workers(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let keys = view.update(cx, |v, cx| {
            v.sidebar_state.workspace_store = WorkspaceStore::new();
            v.connection.sessions = sample_sessions();
            v.connection.sessions[0].working = false;
            v.connection.sessions[0].subworkers = vec![multibot_proto::SubworkerInfo {
                pid: 101,
                label: "MBRU-117".into(),
                ..Default::default()
            }];
            let keys = v
                .connection
                .sessions
                .iter()
                .map(|s| v.session_key_for(s))
                .collect::<Vec<_>>();
            cx.notify();
            keys
        });
        window.render_frame(cx);
        for (index, key) in keys.iter().enumerate() {
            let id =
                gpui_kit::ElementId::from(SharedString::from(format!("sidebar-subworkers-{key}")));
            if index == 0 {
                assert!(window.find(id.clone()).visible());
                let texts = gpui_kit::base::test_support::texts(window);
                assert!(
                    texts
                        .iter()
                        .any(|text| text.text() == "1" && text.path().contains(&id))
                );
                assert!(
                    !texts
                        .iter()
                        .any(|text| text.text() == "1w" && text.path().contains(&id))
                );
                let bounds = window.find(id).bounds().scale(window.scale_factor());
                assert!(!window.painted_quads().iter().any(|quad| {
                    quad.bounds == bounds
                        && quad.background == gpui_kit::Background::from(theme::bg_surface())
                }));
            } else {
                assert!(window.try_find(id).is_none());
            }
        }
        view.update(cx, |v, cx| {
            v.sidebar_state
                .workspace_store
                .toggle_pin(&keys[0], PinScope::Workspace);
            cx.notify();
        });
        window.render_frame(cx);
        let pin_path = window.find("sidebar-pin-0").path().to_vec();
        let worker = window.find(gpui_kit::ElementId::Name(
            format!("sidebar-subworkers-{}", keys[0]).into(),
        ));
        assert!(worker.visible());
        assert!(worker.path().starts_with(&pin_path));
        view.update(cx, |v, cx| {
            v.connection.sessions[0].subworkers.clear();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window
                .try_find(gpui_kit::ElementId::from(SharedString::from(format!(
                    "sidebar-subworkers-{}",
                    keys[0]
                ))))
                .is_none()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn proactive_sidebar_rows_show_a_bare_clock_and_the_view_filters_to_them(cx: &mut TestAppContext) {
    use multibot_core::workspaces::PROACTIVE_WORKSPACE_ID;
    let (handle, view) = open_view(cx);
    let keys = cx
        .update_window(handle, |_, window, cx| {
            let keys = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.sessions = sample_sessions();
                for (index, enabled) in [(0, true), (1, false)] {
                    v.connection.sessions[index].proactive =
                        Some(multibot_proto::ProactiveConfig {
                            enabled,
                            interval_mins: 60,
                            goal: "Watch CI".into(),
                            last_run_ms: None,
                            next_run_ms: None,
                        });
                }
                let keys = v
                    .connection
                    .sessions
                    .iter()
                    .map(|s| v.session_key_for(s))
                    .collect::<Vec<_>>();
                cx.notify();
                keys
            });
            window.render_frame(cx);
            let clock = window.find(format!("sidebar-proactive-{}", keys[0]));
            assert!(clock.visible());
            assert!(clock.bounds().size.width < px(16.0), "only the clock, no label");
            let sidebar = gpui_kit::ElementId::from("sidebar-open");
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .filter(|text| text.path().contains(&sidebar))
                    .all(|text| text.text() != "1h"),
                "the cadence belongs in the chat header only"
            );
            for key in &keys[1..] {
                assert!(window.try_find(format!("sidebar-proactive-{key}")).is_none());
            }
            keys
        })
        .unwrap();

    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-k", cx);
        window.input("Switch to Proactive view", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.sidebar_state.active_workspace_id, ALL_WORKSPACES_ID);
        assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::Proactive);
        assert_eq!(v.active_ctrl_digit_order(), vec![keys[0].clone()]);
        assert_eq!(
            v.startup_view_target().workspace_id.as_deref(),
            Some(PROACTIVE_WORKSPACE_ID)
        );
        assert!(window.find("session-0").visible());
        assert!(window.try_find("session-1").is_none());

        // Opening a listed chat keeps the view; opening any other chat leaves it.
        view.update(cx, |v, _| {
            v.follow_session_workspace(&keys[0]);
            assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::Proactive);
            v.follow_session_workspace(&keys[1]);
            assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::All);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_blue_dot_marks_unread_only(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for mode in [SidebarMode::Open, SidebarMode::Collapsed] {
            let (dot_id, dot_size) = match mode {
                SidebarMode::Open => ("session-0-status-dot", px(7.0)),
                SidebarMode::Collapsed => ("rail-session-0-status", px(8.0)),
                SidebarMode::Hidden => unreachable!("the loop only renders Open and Collapsed"),
            };
            for (working, unread) in [(false, false), (true, false), (false, true), (true, true)] {
                view.update(cx, |v, cx| {
                    v.sidebar_state.workspace_store = WorkspaceStore::new();
                    v.connection.sessions = sample_sessions();
                    v.connection.sessions.truncate(1);
                    v.connection.sessions[0].working = working;
                    v.connection.sessions[0].needs_attention = unread;
                    v.connection.sessions[0].last_assistant_id = unread.then(|| "a1".into());
                    v.set_sidebar_mode_synced(mode, cx);
                    cx.notify();
                });
                window.render_frame(cx);
                let case = format!("{mode:?} working={working} unread={unread}");
                if !unread {
                    assert!(
                        window.try_find(dot_id).is_none(),
                        "{case} must show no status dot at all"
                    );
                    continue;
                }
                let dot = window.find(dot_id);
                assert_eq!(
                    dot.bounds().size,
                    gpui_kit::size(dot_size, dot_size),
                    "{case}"
                );
                let dot_bounds = dot.bounds().scale(window.scale_factor());
                let row_id = if mode == SidebarMode::Open {
                    "session-0"
                } else {
                    "rail-session-0"
                };
                let row_bounds = window
                    .find(row_id)
                    .bounds()
                    .scale(window.scale_factor());
                let scaled_size = gpui_kit::size(dot_size, dot_size).scale(window.scale_factor());
                let quads = window.painted_quads();
                assert!(
                    quads.iter().any(|quad| {
                        quad.bounds == dot_bounds
                            && quad.background == gpui_kit::Background::from(theme::accent_blue())
                    }),
                    "{case} must paint the unread dot blue"
                );
                assert!(
                    !quads.iter().any(|quad| {
                        quad.bounds.is_contained_within(&row_bounds)
                            && quad.bounds.size == scaled_size
                            && quad.background == gpui_kit::Background::from(theme::accent_green())
                    }),
                    "{case} must never paint a green dot"
                );
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_version_pill_is_monochrome_clickable_and_preserves_gpu_warning(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for warning in [false, true] {
            for mode in [SidebarMode::Open, SidebarMode::Collapsed] {
                view.update(cx, |v, cx| {
                    v.active_modal = ActiveModal::None;
                    v.sidebar_state.dev_stats_expanded = false;
                    v.gpu_report.active = Some(multibot_gpu::GpuAdapterInfo {
                        luid: "test".into(),
                        vendor_id: if warning {
                            multibot_gpu::VENDOR_NVIDIA
                        } else {
                            multibot_gpu::VENDOR_INTEL
                        },
                        device_id: 0,
                        dedicated_vram_mb: 0,
                        is_software: false,
                        name: "Test GPU".into(),
                    });
                    v.set_sidebar_mode_synced(mode, cx);
                    cx.notify();
                });
                window.render_frame(cx);
                let pill = window.find("gpu-status-card");
                let bounds = pill.bounds().scale(window.scale_factor());
                assert!(pill.visible());
                assert!(bounds.size.width > px(16.0).scale(window.scale_factor()));
                let text = gpui_kit::base::test_support::texts(window);
                let version_text: Vec<_> = text
                    .iter()
                    .filter(|text| text.visible() && text.path().starts_with(pill.path()))
                    .collect();
                if mode == SidebarMode::Open {
                    assert_eq!(version_text.len(), 1);
                    assert_eq!(
                        version_text[0].text(),
                        format!("v{}", multibot_proto::build_version())
                    );
                } else {
                    if warning {
                        assert!(version_text.is_empty());
                    } else {
                        assert_eq!(version_text.len(), 1);
                        assert_eq!(version_text[0].text(), "v");
                    }
                }
                assert!(!window.painted_quads().iter().any(|quad| {
                    quad.bounds.is_contained_within(&bounds)
                        && quad.background == gpui_kit::Background::from(theme::accent_green())
                }));
                assert_eq!(window.try_find("version-gpu-warning").is_some(), warning);
                if warning {
                    let dot = window
                        .find("version-gpu-warning")
                        .bounds()
                        .scale(window.scale_factor());
                    assert!(window.painted_quads().iter().any(|quad| {
                        quad.bounds == dot
                            && quad.background == gpui_kit::Background::from(theme::accent_amber())
                    }));
                }
                window.click("gpu-status-card", cx);
                window.render_frame(cx);
                if warning {
                    assert!(window.find("dev-stats-details").visible());
                } else {
                    assert_eq!(view.read(cx).active_modal, ActiveModal::Changelog);
                    assert!(window.find("changelog-modal").visible());
                }
            }
        }
    })
    .unwrap();
}

#[test]
fn shell_confirmation_is_single_use_session_scoped_and_expires() {
    let mut state = SidebarState::default();
    let now = std::time::Instant::now();
    assert!(!state.confirm_shell_dissolve("host-a:shell:same-id", now));
    assert!(!state.confirm_shell_dissolve("host-b:shell:same-id", now));
    assert!(state.confirm_shell_dissolve("host-b:shell:same-id", now));
    assert!(!state.confirm_shell_dissolve("host-b:shell:same-id", now));
    let expired = now + std::time::Duration::from_secs(8);
    assert!(!state.confirm_shell_dissolve("host-b:shell:same-id", expired));
    assert!(state.confirm_shell_dissolve("host-b:shell:same-id", expired));
}

#[test]
fn sidebar_3_state_cycle() {
    let mut state = SidebarState::default();
    assert_eq!(state.mode, SidebarMode::Open);
    assert!(state.is_shown());

    state.cycle();
    assert_eq!(state.mode, SidebarMode::Collapsed);
    assert!(state.is_shown());

    state.cycle();
    assert_eq!(state.mode, SidebarMode::Hidden);
    assert!(!state.is_shown());

    state.cycle();
    assert_eq!(state.mode, SidebarMode::Open);
    assert!(state.is_shown());
}

#[test]
fn jump_badges_are_altgr_safe() {
    assert!(should_show_jump_badges(Modifiers {
        control: true,
        ..Default::default()
    }));
    // AltGr = Ctrl+Alt -> MUST return false
    assert!(!should_show_jump_badges(Modifiers {
        control: true,
        alt: true,
        ..Default::default()
    }));
    assert!(!should_show_jump_badges(Modifiers {
        control: true,
        shift: true,
        ..Default::default()
    }));
    assert!(!should_show_jump_badges(Modifiers {
        control: true,
        platform: true,
        ..Default::default()
    }));
    assert!(!should_show_jump_badges(Modifiers::default()));
}

#[test]
fn inline_rename_handles_keys_and_canonical_rules() {
    let mut r = InlineRenameState::new("local:claude:s1".into(), "s1".into(), "Old".into());
    assert_eq!(
        r.handle_key("backspace", None, Modifiers::default()),
        RenameKeyOutcome::Consumed
    );
    assert_eq!(r.draft, "");
    assert_eq!(
        r.handle_key("k", Some("k"), Modifiers::default()),
        RenameKeyOutcome::Consumed
    );
    assert_eq!(r.draft, "k");
    assert_eq!(
        r.handle_key("enter", None, Modifiers::default()),
        RenameKeyOutcome::Commit
    );
    assert_eq!(
        r.handle_key("escape", None, Modifiers::default()),
        RenameKeyOutcome::Cancel
    );

    // Blank rejected, >63 Unicode chars capped
    assert_eq!(canonicalize_session_title("   "), None);
    let long = "日".repeat(80);
    assert_eq!(
        canonicalize_session_title(&long).unwrap().chars().count(),
        63
    );
}

#[gpui_kit::test]
fn renders_pinned_groups_recents_and_cycles_three_modes(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = sample_sessions();
            let k1 = v.session_key_for(&v.connection.sessions[0]);
            let k2 = v.session_key_for(&v.connection.sessions[1]);
            v.sidebar_state
                .workspace_store
                .toggle_pin(&k1, PinScope::Workspace);
            v.sidebar_state.workspace_store.toggle_favorite(&k1);
            v.sidebar_state.workspace_store.toggle_group_for_session(
                &k2,
                DEFAULT_WORKSPACE_ID,
                None,
                "Backend",
            );
            v.sidebar_state.unread_only = true;
            cx.notify();
        });
        window.render_frame(cx);

        // Pinned grid rendered, group rendered, unread-only pill rendered
        assert!(window.try_find("sidebar-pinned-grid").is_some());
        assert!(window.try_find("sidebar-group-0").is_some());
        assert!(window.try_find("sidebar-unread-only-pill").is_some());

        // Collapse the group, then turn off unread-only.
        window.click("sidebar-group-0", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.workspace_store.groups[0].collapsed);
        assert!(window.try_find("sidebar-group-0-item-0").is_none());
        window.click("sidebar-unread-only-pill", cx);
        window.render_frame(cx);
        assert!(window.try_find("sidebar-unread-only-pill").is_none());

        // Switch to Favorites and create a new workspace
        window.click("workspace-switcher", cx);
        window.render_frame(cx);
        window.click("pal-ws-2", cx);
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("New workspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);

        // Cycle Open -> Collapsed -> Hidden -> Open
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert!(window.try_find("sidebar-rail").is_some());
        assert!(window.try_find("gpu-status-card").is_some());

        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert!(window.try_find("sidebar-rail").is_none());
        assert!(window.try_find("sidebar-open").is_none());

        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert!(window.try_find("sidebar-open").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn section_headers_show_names_and_clicks_toggle_session_visibility(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for name in ["app.hypertask.ai", "Marketing / Help / Docs", "  "] {
            view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.sessions = sample_sessions();
                let pin = v.session_key_for(&v.connection.sessions[0]);
                let grouped = v.session_key_for(&v.connection.sessions[1]);
                v.sidebar_state
                    .workspace_store
                    .toggle_pin(&pin, PinScope::Workspace);
                let group =
                    v.sidebar_state
                        .workspace_store
                        .create_group(DEFAULT_WORKSPACE_ID, name, None);
                v.sidebar_state.workspace_store.toggle_group_for_session(
                    &grouped,
                    DEFAULT_WORKSPACE_ID,
                    Some(&group.id),
                    "",
                );
                // Simulate an older persisted group without a usable name.
                v.sidebar_state.workspace_store.groups[0].name = name.into();
                cx.notify();
            });
            window.render_frame(cx);
            for (id, expected, row) in [
                ("sidebar-pinned-header", "Pinned", "sidebar-pinned-grid"),
                (
                    "sidebar-group-0",
                    if name.trim().is_empty() {
                        "Group"
                    } else {
                        name
                    },
                    "sidebar-group-0-item-0",
                ),
                ("sidebar-recents-header", "Recents", "session-0"),
            ] {
                let path = window.find(id).path().to_vec();
                assert!(
                    gpui_kit::base::test_support::texts(window)
                        .iter()
                        .any(|text| {
                            text.visible()
                                && text.path().starts_with(&path)
                                && text.text() == expected
                        }),
                    "missing visible section name {expected}"
                );
                assert!(window.find(row).visible());
                window.click(id, cx);
                window.render_frame(cx);
                assert!(window.find(id).visible());
                assert!(window.try_find(row).is_none());
                window.click(id, cx);
                window.render_frame(cx);
                assert!(window.find("sidebar-pin-0").visible());
                assert!(window.find("sidebar-group-0-item-0").visible());
                assert!(window.find("session-0").visible());
                view.read_with(cx, |v, _| {
                    assert!(!v.sidebar_state.workspace_store.groups[0].collapsed)
                });
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn right_click_scopes_shared_commands_to_pinned_grouped_recent_and_rail_sessions(
    cx: &mut TestAppContext,
) {
    use multibot_core::workspaces::PaletteRow;
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let keys = view.update(cx, |v, cx| {
            v.connection.sessions = sample_sessions();
            let keys: Vec<_> = v.connection.sessions.iter().map(|s| v.session_key_for(s)).collect();
            v.sidebar_state
                .workspace_store
                .toggle_pin(&keys[0], PinScope::Workspace);
            v.sidebar_state.workspace_store.toggle_group_for_session(&keys[1], DEFAULT_WORKSPACE_ID, None, "Backend");
            v.select_session(v.connection.sessions[0].clone(), cx);
            cx.notify();
            keys
        });
        for (mode, ids) in [
            (SidebarMode::Open, ["sidebar-pin-0", "sidebar-group-0-item-0", "session-0"]),
            (SidebarMode::Collapsed, ["rail-session-0", "rail-session-1", "rail-session-2"]),
        ] {
            view.update(cx, |v, cx| { v.sidebar_state.mode = mode; cx.notify(); });
            for (id, key) in ids.into_iter().zip(&keys) {
                let before = view.read(cx).sidebar_state.workspace_store.favorites.clone();
                window.render_frame(cx);
                window.right_click(id, cx);
                window.render_frame(cx);
                assert!(window.find("palette-context-banner").visible());
                view.read_with(cx, |v, _| {
                    assert_eq!(v.active_modal, ActiveModal::Palette);
                    assert_eq!(v.palette_state.mode.target_session_key(), Some(key.as_str()));
                    assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "s1");
                    let commands = v.build_palette_command_catalog(10000);
                    let rows = v.build_palette_rows("", 10000);
                    for command in commands.iter().filter(|c| c.tab_context) {
                        assert!(rows.iter().any(|row| matches!(row, PaletteRow::Command { id, .. } if *id == command.id)), "missing shared command {}", command.id);
                    }
                });
                window.click("pal-cmd-favorite", cx);
                window.render_frame(cx);
                view.read_with(cx, |v, _| {
                    assert_eq!(v.sidebar_state.workspace_store.is_favorite(key), !before.contains(key));
                    for other in keys.iter().filter(|other| *other != key) {
                        assert_eq!(v.sidebar_state.workspace_store.is_favorite(other), before.contains(other));
                    }
                });
            }
        }
    }).unwrap();
}

#[gpui_kit::test]
fn sidebar_group_activity_order_survives_selection_and_palette_pin_round_trip(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for workspace_id in [DEFAULT_WORKSPACE_ID, STARRED_WORKSPACE_ID] {
            let keys = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.sidebar_state.active_workspace_id = workspace_id.into();
                v.connection.sessions = sample_sessions();
                v.connection.sessions[0].title = "Chief of Staff".into();
                v.connection.sessions[0].updated_at_ms = 100;
                v.connection.sessions[0].last_assistant_ms = Some(100);
                v.connection.sessions[1].title = "Supervisor".into();
                v.connection.sessions[2].last_assistant_ms = Some(6000);
                let keys: Vec<_> = v
                    .connection
                    .sessions
                    .iter()
                    .map(|s| v.session_key_for(s))
                    .collect();
                let group = v.sidebar_state.workspace_store.create_group(
                    workspace_id,
                    "app.hypertask.ai",
                    None,
                );
                for key in &keys {
                    v.sidebar_state
                        .workspace_store
                        .favorites
                        .insert(key.clone());
                    v.sidebar_state.workspace_store.toggle_group_for_session(
                        key,
                        workspace_id,
                        Some(&group.id),
                        "",
                    );
                }
                cx.notify();
                keys
            });
            let expected = vec![keys[2].clone(), keys[1].clone(), keys[0].clone()];
            window.render_frame(cx);
            for row in ["sidebar-group-0-item-2", "sidebar-group-0-item-1"] {
                window.click(row, cx);
                window.render_frame(cx);
                view.read_with(cx, |v, _| {
                    let layout = v.sidebar_state.workspace_store.compute_sidebar_layout(
                        workspace_id,
                        &v.session_inputs(),
                        false,
                        now_unix_ms(),
                    );
                    assert_eq!(layout.ctrl_digit_order, expected);
                });
            }
            window.press("ctrl-3", cx);
            window.render_frame(cx);
            view.read_with(cx, |v, _| {
                assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "s1")
            });
            window.right_click("sidebar-group-0-item-2", cx);
            window.render_frame(cx);
            window.input("pin", cx);
            window.render_frame(cx);
            window.click("pal-cmd-pin", cx);
            window.render_frame(cx);
            assert!(window.find("sidebar-pin-0").visible());
            view.read_with(cx, |v, _| {
                let layout = v.sidebar_state.workspace_store.compute_sidebar_layout(
                    workspace_id,
                    &v.session_inputs(),
                    false,
                    now_unix_ms(),
                );
                assert_eq!(layout.pinned_tiles[0].session_key, keys[0]);
                assert_eq!(layout.groups[0].items.len(), 2);
            });
            window.right_click("sidebar-pin-0", cx);
            window.render_frame(cx);
            window.input("pin", cx);
            window.render_frame(cx);
            window.click("pal-cmd-pin", cx);
            window.render_frame(cx);
            assert!(window.try_find("sidebar-pinned-grid").is_none());
            assert!(window.find("sidebar-group-0-item-2").visible());
            view.read_with(cx, |v, _| {
                let store = &v.sidebar_state.workspace_store;
                assert!(!store.is_pinned(&keys[0], PinScope::for_workspace_id(workspace_id)));
                let layout = store.compute_sidebar_layout(
                    workspace_id,
                    &v.session_inputs(),
                    false,
                    now_unix_ms(),
                );
                assert_eq!(layout.ctrl_digit_order, expected);
            });
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_clicks_and_ctrl_digits_select_in_place(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for workspace_id in [ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID] {
            for auto_sort in [true, false] {
                let keys = view.update(cx, |v, cx| {
                    v.sidebar_state.workspace_store = WorkspaceStore::new();
                    v.sidebar_state.workspace_store.auto_sort = auto_sort;
                    v.sidebar_state.active_workspace_id = workspace_id.to_string();
                    v.connection.sessions = (0..9)
                        .map(|i| SessionSummary {
                            id: format!("select-{i}"),
                            title: format!("Session {i}"),
                            agent: AgentKind::Claude,
                            updated_at_ms: 10_000 - i as i64,
                            needs_attention: true,
                            ..Default::default()
                        })
                        .collect();
                    let keys: Vec<_> = v
                        .connection
                        .sessions
                        .iter()
                        .map(|s| v.session_key_for(s))
                        .collect();
                    v.select_session(v.connection.sessions[0].clone(), cx);
                    keys
                });
                window.render_frame(cx);

                for click in [true, false] {
                    for index in (0..9).rev() {
                        if click {
                            window.click(format!("session-{index}"), cx);
                        } else {
                            window.press(&format!("ctrl-{}", index + 1), cx);
                        }
                        window.render_frame(cx);
                        view.read_with(cx, |v, _| {
                            let session = v.selection.selected_session.as_ref().unwrap();
                            let active = v.session_key_for(session);
                            assert_eq!(active, keys[index]);
                            let store = &v.sidebar_state.workspace_store;
                            let layout = store.compute_sidebar_layout(
                                workspace_id,
                                &v.session_inputs(),
                                false,
                                now_unix_ms(),
                            );
                            assert_eq!(layout.flat_display_order, keys);
                            assert_eq!(layout.ctrl_digit_order, keys);
                            assert_eq!(store.recent_views[0].session_key, active);
                            assert!(!store.session_meta[&active].frequent_visits_ms.is_empty());
                            assert!(!store.is_session_unread(&active, session));
                        });
                    }
                }
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn done_steps_down_visible_sidebar_without_reordering(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let keys = view.update(cx, |v, cx| {
            v.connection.sessions = (0..5)
                .map(|i| SessionSummary {
                    id: format!("done-{i}"),
                    agent: AgentKind::Claude,
                    title: format!("Chat {i}"),
                    updated_at_ms: 10_000 - i,
                    ..Default::default()
                })
                .collect();
            let keys: Vec<_> = v
                .connection
                .sessions
                .iter()
                .map(|s| v.session_key_for(s))
                .collect();
            v.select_session(v.connection.sessions[2].clone(), cx);
            v.focus_sidebar(window, cx);
            keys
        });
        window.render_frame(cx);
        for (removed, selected, remaining) in [
            (2, 3, vec![0, 1, 3, 4]),
            (3, 4, vec![0, 1, 4]),
            (4, 1, vec![0, 1]),
            (1, 0, vec![0]),
        ] {
            window.press("alt-e", cx);
            window.render_frame(cx);
            assert!(
                view.read(cx)
                    .inputs
                    .prompt_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            view.read_with(cx, |v, _| {
                assert_eq!(
                    v.session_key_for(v.selection.selected_session.as_ref().unwrap()),
                    keys[selected]
                );
                assert!(
                    v.sidebar_state
                        .workspace_store
                        .waiting_sessions
                        .contains_key(&keys[removed])
                );
                assert_eq!(
                    v.active_ctrl_digit_order(),
                    remaining
                        .iter()
                        .map(|&i| keys[i].clone())
                        .collect::<Vec<_>>()
                );
            });
        }
        window.press("alt-e", cx);
        window.render_frame(cx);
        assert!(view.read(cx).selection.selected_session.is_none());
        assert!(view.read(cx).active_ctrl_digit_order().is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dissolve_steps_up_visible_sidebar_and_top_falls_down(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let keys = view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            // Backing storage differs from the displayed order.
            v.connection.sessions = (0..5)
                .rev()
                .map(|i| SessionSummary {
                    id: format!("dissolve-{i}"),
                    agent: AgentKind::Antigravity,
                    title: format!("Chat {i}"),
                    updated_at_ms: 10_000 - i,
                    ..Default::default()
                })
                .collect();
            v.select_session(v.connection.sessions[1].clone(), cx);
            v.focus_sidebar(window, cx);
            v.active_ctrl_digit_order()
        });
        window.render_frame(cx);
        for (removed, selected, remaining) in [
            (3, 2, vec![0, 1, 2, 4]),
            (2, 1, vec![0, 1, 4]),
            (1, 0, vec![0, 4]),
            (0, 4, vec![4]),
        ] {
            window.press("ctrl-shift-w", cx);
            window.render_frame(cx);
            assert!(
                view.read(cx)
                    .inputs
                    .prompt_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            view.read_with(cx, |v, _| {
                assert_eq!(
                    v.session_key_for(v.selection.selected_session.as_ref().unwrap()),
                    keys[selected]
                );
                assert_eq!(
                    v.sidebar_state.workspace_store.session_lifecycle(
                        &keys[removed],
                        &v.find_session_by_key(&keys[removed]).unwrap(),
                        now_unix_ms()
                    ),
                    multibot_core::workspaces::SessionLifecycle::Dissolved
                );
                assert_eq!(
                    v.active_ctrl_digit_order(),
                    remaining
                        .iter()
                        .map(|&i| keys[i].clone())
                        .collect::<Vec<_>>()
                );
            });
        }
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        assert!(view.read(cx).selection.selected_session.is_none());
        let mut archived = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let ClientRequest::ArchiveSession {
                session_id,
                kill_process,
                ..
            } = request
            {
                assert!(kill_process);
                archived.push(session_id);
            }
        }
        assert_eq!(
            archived,
            [
                "dissolve-3",
                "dissolve-2",
                "dissolve-1",
                "dissolve-0",
                "dissolve-4"
            ]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn shell_dissolve_requires_one_confirmation_for_exact_session_within_eight_seconds(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = (0..2)
                .map(|i| SessionSummary {
                    id: format!("shell-{i}"),
                    agent: AgentKind::Shell,
                    title: format!("Server {i}"),
                    source_path: format!("tmux:shell-{i}"),
                    updated_at_ms: 10_000 - i,
                    ..Default::default()
                })
                .collect();
            v.select_session(v.connection.sessions[1].clone(), cx);
            v.focus_sidebar(window, cx);
        });
        window.render_frame(cx);
        while rx.try_recv().is_ok() {}
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).notice.as_deref(),
            Some("Press Ctrl+Shift+W again to kill live server shell \"Server 1\".")
        );
        assert_eq!(
            view.read(cx)
                .selection
                .selected_session
                .as_ref()
                .unwrap()
                .id,
            "shell-1"
        );
        assert!(window.find("shell-kill-confirmation").visible());
        assert!(window.find("shell-kill").visible());
        assert!(window.find("shell-kill-cancel").visible());
        assert!(rx.try_recv().is_err(), "first press must not archive");
        view.update(cx, |v, _| {
            v.sidebar_state.pending_shell_dissolve.as_mut().unwrap().1 =
                std::time::Instant::now() - std::time::Duration::from_secs(9);
        });
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        assert!(rx.try_recv().is_err(), "expired confirmation must rearm");
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ArchiveSession {
            session_id, agent: AgentKind::Shell, source_path, kill_process: true,
        }) if session_id == "shell-1" && source_path == "tmux:shell-1"));
        assert_eq!(
            view.read(cx)
                .selection
                .selected_session
                .as_ref()
                .unwrap()
                .id,
            "shell-0"
        );
        assert!(view.read(cx).notice.is_none());
        while rx.try_recv().is_ok() {}
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        assert!(
            rx.try_recv().is_err(),
            "confirmation must not transfer to next shell"
        );
        assert!(window.find("shell-kill-confirmation").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("shell-kill-confirmation").is_none());
        assert!(rx.try_recv().is_err());
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        window.click("shell-kill-cancel", cx);
        window.render_frame(cx);
        assert!(window.try_find("shell-kill-confirmation").is_none());
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        window.click("shell-kill", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ArchiveSession {
            session_id, agent: AgentKind::Shell, kill_process: true, ..
        }) if session_id == "shell-0"));
        assert!(view.read(cx).selection.selected_session.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn archive_acknowledgements_do_not_leak_into_live_chats(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = sample_sessions();
            v.select_session(v.connection.sessions[0].clone(), cx);
            v.notice = Some("A session-specific notice".into());
            v.select_session(v.connection.sessions[1].clone(), cx);
            assert!(v.notice.is_none());
            for archived in [true, false] {
                v.handle_bridge_event(
                    crate::state::UiBridgeEvent::Server(
                        multibot_proto::ServerEvent::SessionArchived {
                            session_id: "s1".into(),
                            archived,
                        },
                    ),
                    cx,
                );
                assert!(v.notice.is_none());
                assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "s2");
                assert!(!v.selection.selected_session.as_ref().unwrap().archived);
            }
        });
        window.render_frame(cx);
        assert!(
            !gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text().contains("Archived session")
                    || text.text().contains("Restored session"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn codex_exit_commands_dissolve_without_sending_a_prompt(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for command in ["ctrl-shift-w", "/exit", "/quit"] {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.daemon_tx = Some(tx);
                v.connection.sessions = vec![SessionSummary { id: "codex-close".into(), agent: AgentKind::Codex,
                    source_path: "/tmp/rollout-codex-close.jsonl".into(), ..Default::default() }];
                v.select_session(v.connection.sessions[0].clone(), cx);
                while rx.try_recv().is_ok() {}
                if command != "ctrl-shift-w" {
                    v.apply_pending_draft(window, cx);
                    v.inputs.prompt_input.update(cx, |input, cx| input.set_value(command, window, cx));
                    v.send_current_prompt(window, cx);
                }
            });
            if command == "ctrl-shift-w" {
                window.render_frame(cx);
                window.press(command, cx);
            }
            assert!(view.read(cx).selection.selected_session.is_none());
            let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            assert!(requests.iter().any(|request| matches!(request, ClientRequest::ArchiveSession {
                session_id, agent: AgentKind::Codex, kill_process: true, .. } if session_id == "codex-close")));
            assert!(!requests.iter().any(|request| matches!(request, ClientRequest::SendPrompt { .. } | ClientRequest::SpawnSession { .. })));
        }
    }).unwrap();
}

#[gpui_kit::test]
fn frequent_ctrl_tab_keeps_order_and_workspace_scope(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for workspace_id in [ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID] {
            let keys = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.sidebar_state.active_workspace_id = workspace_id.into();
                let other = v
                    .sidebar_state
                    .workspace_store
                    .create_workspace("Other project", None)
                    .unwrap();
                v.connection.sessions = (0..6)
                    .map(|i| SessionSummary {
                        id: format!("frequent-{i}"),
                        agent: AgentKind::Claude,
                        title: format!("Frequent {i}"),
                        updated_at_ms: 10_000 - i,
                        ..Default::default()
                    })
                    .collect();
                let keys: Vec<_> = v
                    .connection
                    .sessions
                    .iter()
                    .map(|s| v.session_key_for(s))
                    .collect();
                let now = now_unix_ms();
                for (i, key) in keys.iter().enumerate() {
                    if i >= 4 {
                        v.sidebar_state
                            .workspace_store
                            .assign_session_workspace(key, &other.id);
                    }
                    for visit in 0..(8 - i) {
                        v.sidebar_state
                            .workspace_store
                            .record_frequent_visit(key, now - 100 - visit as i64);
                    }
                }
                v.select_session(v.connection.sessions[0].clone(), cx);
                v.set_workspace_view(WorkspaceView::Frequent, cx);
                assert_eq!(v.sidebar_state.active_workspace_id, workspace_id);
                keys
            });
            window.render_frame(cx);
            let count = if workspace_id == ALL_WORKSPACES_ID {
                6
            } else {
                4
            };
            assert_eq!(view.read(cx).active_ctrl_digit_order(), keys[..count]);
            for _ in 0..2 {
                for (chord, indices) in [
                    ("ctrl-tab", (1..count).chain([0]).collect::<Vec<_>>()),
                    ("ctrl-shift-tab", (1..count).rev().chain([0]).collect()),
                ] {
                    for index in indices {
                        window.press(chord, cx);
                        window.render_frame(cx);
                        view.read_with(cx, |v, _| {
                            assert_eq!(
                                v.session_key_for(v.selection.selected_session.as_ref().unwrap()),
                                keys[index]
                            );
                            assert_eq!(v.active_ctrl_digit_order(), keys[..count]);
                        });
                    }
                }
            }
        }
    })
    .unwrap();
}

#[test]
fn session_subtitles_use_cli_and_directory_not_message_previews() {
    for (agent, cli) in [
        (AgentKind::Claude, "cld"),
        (AgentKind::Codex, "cdx"),
        (AgentKind::Antigravity, "agy"),
        (AgentKind::Pi, "pi"),
        (AgentKind::Cursor, "cur"),
    ] {
        for (cwd, suffix) in [
            (Some("/home/valentin/projects/multibot/"), " · multibot"),
            (Some("C:\\projects\\postbox-rs\\"), " · postbox-rs"),
            (Some("/"), " · /"),
            (Some("~"), " · ~"),
            (Some(""), ""),
            (None, ""),
        ] {
            assert_eq!(
                session_subtitle(agent, cwd, Some("old reply")),
                format!("{cli}{suffix}")
            );
        }
    }
    assert_eq!(
        session_subtitle(AgentKind::Shell, Some("/projects/"), Some("btop · old")),
        "btop · projects"
    );
    assert_eq!(session_subtitle(AgentKind::Shell, None, None), "shl");
}

#[gpui_kit::test]
fn every_sidebar_agent_reveals_cli_and_directory_only_on_hover(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for pinned in [false, true] {
            for (agent, expected) in [
                (AgentKind::Claude, "cld · repo"),
                (AgentKind::Codex, "cdx · repo"),
                (AgentKind::Antigravity, "agy · repo"),
                (AgentKind::Pi, "pi · repo"),
                (AgentKind::Cursor, "cur · repo"),
                (AgentKind::Shell, "shl · repo"),
            ] {
                let key = view.update(cx, |v, cx| {
                    v.sidebar_state.workspace_store = WorkspaceStore::new();
                    v.connection.sessions = vec![SessionSummary {
                        id: "subtitle".into(),
                        agent,
                        title: "Session title".into(),
                        cwd: Some("/home/valentin/repo/".into()),
                        last_assistant_preview: Some(
                            if agent == AgentKind::Shell {
                                "btop · old"
                            } else {
                                "Last reply must not appear"
                            }
                            .into(),
                        ),
                        ..Default::default()
                    }];
                    let key = v.session_key_for(&v.connection.sessions[0]);
                    if pinned {
                        v.sidebar_state
                            .workspace_store
                            .toggle_pin(&key, PinScope::Workspace);
                    }
                    cx.notify();
                    key
                });
                window.render_frame(cx);
                let id = gpui_kit::ElementId::from(SharedString::from(format!(
                    "sidebar-hover-meta-{key}"
                )));
                assert!(window.try_find(id.clone()).is_none());
                let row_id = if pinned { "sidebar-pin-0" } else { "session-0" };
                let before = window.find(row_id).bounds();
                window.simulate_mouse_move(before.center(), cx);
                window.render_frame(cx);
                assert!(window.find(id.clone()).visible());
                assert_eq!(window.find(row_id).bounds().size, before.size);
                let texts = gpui_kit::base::test_support::texts(window);
                assert!(
                    texts
                        .iter()
                        .any(|text| text.text() == expected && text.path().contains(&id)),
                    "{agent:?}, pinned={pinned}: {texts:?}"
                );
                window.simulate_mouse_move(gpui_kit::point(px(700.0), px(700.0)), cx);
                window.render_frame(cx);
                assert!(window.try_find(id).is_none());
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_tab_cycles_every_visible_session_without_reordering(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for count in [4, 12] {
            for workspace_id in [ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID] {
                for unread_only in [false, true] {
                    let (keys, before) = view.update(cx, |v, cx| {
                        v.sidebar_state.workspace_store = WorkspaceStore::new();
                        v.sidebar_state.active_workspace_id = workspace_id.to_string();
                        v.sidebar_state.unread_only = unread_only;
                        v.connection.sessions = (0..count)
                            .map(|i| SessionSummary {
                                id: format!("cycle-{i}"),
                                title: format!("Session {i}"),
                                agent: AgentKind::Claude,
                                updated_at_ms: 10_000 - i as i64,
                                needs_attention: true,
                                ..Default::default()
                            })
                            .collect();
                        let keys: Vec<_> = v
                            .connection
                            .sessions
                            .iter()
                            .map(|s| v.session_key_for(s))
                            .collect();
                        for (i, key) in keys.iter().enumerate() {
                            v.sidebar_state
                                .workspace_store
                                .record_session_view(key, 20_000 - i as i64);
                        }
                        v.select_session(v.connection.sessions[0].clone(), cx);
                        (keys, v.sidebar_state.workspace_store.clone())
                    });
                    window.render_frame(cx);

                    for (chord, indices) in [
                        ("ctrl-tab", (1..count).chain([0]).collect::<Vec<_>>()),
                        ("ctrl-shift-tab", (1..count).rev().chain([0]).collect()),
                    ] {
                        for index in indices {
                            window.press(chord, cx);
                            window.render_frame(cx);
                            view.read_with(cx, |v, _| {
                                let active = v.session_key_for(
                                    v.selection.selected_session.as_ref().unwrap(),
                                );
                                assert_eq!(active, keys[index], "{chord}, {workspace_id}");
                                let layout = v
                                    .sidebar_state
                                    .workspace_store
                                    .compute_sidebar_layout_with_options(
                                        workspace_id,
                                        v.sidebar_state.active_workspace_view,
                                        &v.session_inputs(),
                                        unread_only,
                                        Some(&active),
                                        now_unix_ms(),
                                    );
                                assert_eq!(layout.ctrl_digit_order, keys);
                                // Cycling only passes through rows: no visit, no reorder.
                                assert_eq!(v.sidebar_state.workspace_store, before);
                            });
                        }
                    }
                }
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_tab_passing_through_sessions_never_adds_them_to_frequent(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let keys = cx
        .update_window(handle, |_, window, cx| {
            let keys = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.sessions = (0..4)
                    .map(|i| SessionSummary {
                        id: format!("dwell-{i}"),
                        title: format!("Session {i}"),
                        agent: AgentKind::Claude,
                        updated_at_ms: 10_000 - i as i64,
                        ..Default::default()
                    })
                    .collect();
                let keys: Vec<_> = v
                    .connection
                    .sessions
                    .iter()
                    .map(|s| v.session_key_for(s))
                    .collect();
                v.select_session(v.connection.sessions[0].clone(), cx);
                keys
            });
            window.render_frame(cx);
            keys
        })
        .unwrap();
    // One second per tap: A -> B -> C -> D, each far below the 10s dwell.
    for _ in 0..3 {
        cx.update_window(handle, |_, window, cx| {
            window.press("ctrl-tab", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            for key in &keys {
                assert!(
                    v.sidebar_state
                        .workspace_store
                        .session_meta
                        .get(key)
                        .is_none_or(|meta| meta.frequent_visits_ms.is_empty()),
                    "{key} was ranked in Frequent while only passing through"
                );
            }
        });
    }
    view.read_with(cx, |v, _| {
        assert_eq!(v.active_sidebar_item_key().as_deref(), Some(keys[3].as_str()));
        assert!(v.sidebar_state.frequent_dwell_timer.is_some());
    });

    cx.executor().advance_clock(Duration::from_millis(
        multibot_core::workspaces::FREQUENT_DWELL_MS as u64,
    ));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let store = &v.sidebar_state.workspace_store;
        assert!(v.sidebar_state.frequent_dwell_timer.is_none());
        assert_eq!(store.session_meta[&keys[3]].frequent_visits_ms.len(), 1);
        for key in &keys[..3] {
            assert!(
                store
                    .session_meta
                    .get(key)
                    .is_none_or(|meta| meta.frequent_visits_ms.is_empty()),
                "{key} was ranked in Frequent while only passing through"
            );
        }
    });
}

#[gpui_kit::test]
fn ctrl_tab_dwell_cancelled_when_leaving_before_ten_seconds(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let keys = cx
        .update_window(handle, |_, window, cx| {
            let keys = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.sessions = (0..2)
                    .map(|i| SessionSummary {
                        id: format!("dwell-cancel-{i}"),
                        title: format!("Session {i}"),
                        agent: AgentKind::Claude,
                        updated_at_ms: 10_000 - i as i64,
                        ..Default::default()
                    })
                    .collect();
                let keys: Vec<_> = v
                    .connection
                    .sessions
                    .iter()
                    .map(|s| v.session_key_for(s))
                    .collect();
                v.select_session(v.connection.sessions[0].clone(), cx);
                keys
            });
            window.press("ctrl-tab", cx);
            window.render_frame(cx);
            keys
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.active_sidebar_item_key().as_deref(), Some(keys[1].as_str()));
        assert!(v.sidebar_state.frequent_dwell_timer.is_some());
    });

    // Leaving the chat before the dwell finishes throws the pending visit away.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.set_main_surface(crate::state::MainSurface::Inbox));
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.sidebar_state.frequent_dwell_timer.is_none());
        assert!(
            v.sidebar_state
                .workspace_store
                .session_meta
                .get(&keys[1])
                .is_none_or(|meta| meta.frequent_visits_ms.is_empty()),
            "a cancelled dwell must never reach Frequent"
        );
    });
}

#[gpui_kit::test]
fn workspace_cycle_auto_restore_waits_for_dwell_before_frequent(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    let (keys, workspaces) = cx
        .update_window(handle, |_, window, cx| {
            let setup = view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.sessions = (0..3)
                    .map(|i| SessionSummary {
                        id: format!("ws-dwell-{i}"),
                        title: format!("Workspace session {i}"),
                        agent: AgentKind::Claude,
                        updated_at_ms: 10_000 - i as i64,
                        ..Default::default()
                    })
                    .collect();
                let keys: Vec<_> = v
                    .connection
                    .sessions
                    .iter()
                    .map(|s| v.session_key_for(s))
                    .collect();
                let workspaces: Vec<String> = ["One", "Two", "Three"]
                    .iter()
                    .map(|name| {
                        v.sidebar_state
                            .workspace_store
                            .create_workspace(name, None)
                            .unwrap()
                            .id
                    })
                    .collect();
                for (key, workspace) in keys.iter().zip(&workspaces) {
                    v.sidebar_state
                        .workspace_store
                        .assign_session_workspace(key, workspace);
                }
                v.sidebar_state.active_workspace_id = workspaces[0].clone();
                v.select_session(v.connection.sessions[0].clone(), cx);
                (keys, workspaces)
            });
            window.render_frame(cx);
            setup
        })
        .unwrap();

    // Two quick workspace hops: the auto-restored chats are only passed through.
    for expected in [&workspaces[1], &workspaces[2]] {
        cx.update_window(handle, |_, window, cx| {
            window.press("alt-right", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(&v.sidebar_state.active_workspace_id, expected);
            for key in &keys {
                assert!(
                    v.sidebar_state
                        .workspace_store
                        .session_meta
                        .get(key)
                        .is_none_or(|meta| meta.frequent_visits_ms.is_empty()),
                    "{key} was ranked in Frequent while only passing through"
                );
            }
        });
    }
    view.read_with(cx, |v, _| {
        assert_eq!(v.active_sidebar_item_key().as_deref(), Some(keys[2].as_str()));
    });

    cx.executor().advance_clock(Duration::from_millis(
        multibot_core::workspaces::FREQUENT_DWELL_MS as u64,
    ));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let store = &v.sidebar_state.workspace_store;
        assert_eq!(store.session_meta[&keys[2]].frequent_visits_ms.len(), 1);
        for key in &keys[..2] {
            assert!(
                store
                    .session_meta
                    .get(key)
                    .is_none_or(|meta| meta.frequent_visits_ms.is_empty()),
                "{key} was ranked in Frequent while only passing through"
            );
        }
    });
}

#[gpui_kit::test]
fn ctrl_tab_does_not_open_sessions_in_collapsed_sections(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = sample_sessions();
            let group = v.sidebar_state.workspace_store.create_group(
                DEFAULT_WORKSPACE_ID,
                "Hidden with Ctrl+G",
                None,
            );
            for session in &v.connection.sessions {
                let key = v.session_key_for(session);
                v.sidebar_state.workspace_store.toggle_group_for_session(
                    &key,
                    DEFAULT_WORKSPACE_ID,
                    Some(&group.id),
                    "",
                );
            }
            v.sidebar_state
                .workspace_store
                .toggle_group_collapsed(&group.id);
            v.select_session(v.connection.sessions[0].clone(), cx);
        });
        window.render_frame(cx);
        for chord in ["ctrl-tab", "ctrl-shift-tab"] {
            window.press(chord, cx);
            window.render_frame(cx);
            view.read_with(cx, |v, _| {
                assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "s1");
                assert!(v.sidebar_state.workspace_store.recent_views.is_empty());
            });
        }
    })
    .unwrap();
}

#[test]
fn inline_rename_select_all_replacement_and_deletion() {
    for key_char in [Some("日"), None] {
        let mut r = InlineRenameState::new("k".into(), "s1".into(), "a".repeat(63));
        assert!(r.all_selected);
        assert_eq!(
            r.handle_key("shift", None, Modifiers::default()),
            RenameKeyOutcome::Ignored
        );
        r.handle_key("x", key_char, Modifiers::default());
        assert_eq!(r.draft, key_char.unwrap_or("x"));
        assert!(!r.all_selected);
        r.handle_key("y", Some("y"), Modifiers::default());
        assert_eq!(r.draft, format!("{}y", key_char.unwrap_or("x")));
    }
    for key in ["backspace", "delete"] {
        let mut r = InlineRenameState::new("k".into(), "s1".into(), "Old 日".into());
        assert_eq!(
            r.handle_key(key, None, Modifiers::default()),
            RenameKeyOutcome::Consumed
        );
        assert!(r.draft.is_empty());
        assert!(!r.all_selected);
    }
}

#[test]
fn inline_rename_consumes_printable_keys_at_63_char_cap() {
    let mut r = InlineRenameState::new("k".into(), "s1".into(), "Old".into());
    r.handle_key("a", Some(&"a".repeat(63)), Modifiers::default());
    assert_eq!(
        r.handle_key("q", Some("q"), Modifiers::default()),
        RenameKeyOutcome::Consumed
    );
    assert_eq!(r.draft.chars().count(), 63);
    assert_eq!(
        r.handle_key("j", None, Modifiers::default()),
        RenameKeyOutcome::Consumed
    );
    assert_eq!(
        r.handle_key("e", Some("日"), Modifiers::default()),
        RenameKeyOutcome::Consumed
    );
    // Ctrl chord is still Ignored so system shortcuts can work
    assert_eq!(
        r.handle_key(
            "k",
            None,
            Modifiers {
                control: true,
                ..Default::default()
            }
        ),
        RenameKeyOutcome::Ignored
    );
}

#[gpui_kit::test]
fn ctrl_g_collapses_group_without_ungrouping_and_collapsed_rail_matches_ctrl_digit_order(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = sample_sessions();
            let k1 = v.session_key_for(&v.connection.sessions[0]);
            let k2 = v.session_key_for(&v.connection.sessions[1]);
            let k3 = v.session_key_for(&v.connection.sessions[2]);
            v.selection.selected_session = Some(v.connection.sessions[2].clone());

            // Ungrouped session: toggle_active_group is a no-op
            v.toggle_active_group(cx);
            assert!(v.sidebar_state.workspace_store.groups.is_empty());

            // Group s1 & s2; select s1; Ctrl+G collapses group without removing membership
            let gid = v
                .sidebar_state
                .workspace_store
                .toggle_group_for_session(&k1, DEFAULT_WORKSPACE_ID, None, "Team")
                .unwrap();
            v.sidebar_state.workspace_store.toggle_group_for_session(
                &k2,
                DEFAULT_WORKSPACE_ID,
                Some(&gid),
                "Team",
            );
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            v.toggle_active_group(cx);
            assert!(
                v.sidebar_state
                    .workspace_store
                    .groups
                    .iter()
                    .find(|g| g.id == gid)
                    .unwrap()
                    .collapsed
            );
            assert_eq!(
                v.sidebar_state.workspace_store.session_meta[&k1]
                    .group_id
                    .as_deref(),
                Some(gid.as_str())
            );

            // In Collapsed rail with jump badges ON, only s3 is visible with badge "1"
            v.sidebar_state.set_mode(SidebarMode::Collapsed);
            v.sidebar_state.show_jump_badges = true;
            let _ = k3;
            cx.notify();
        });
        window.render_frame(cx);

        assert!(window.try_find("rail-session-0").is_some());
        assert!(window.try_find("rail-session-1").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_rename_focus_and_close_overlay_cancels_rename_without_closing_inbox(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = sample_sessions();
            v.main_surface = MainSurface::Inbox;
            let k1 = v.session_key_for(&v.connection.sessions[0]);
            v.start_sidebar_rename_with_window(k1, window, cx);
            v.focus_inbox(window, cx);
        });
        window.render_frame(cx);
        assert!(
            view.read_with(cx, |v, _| v.sidebar_state.rename.is_none()),
            "The minimal Inbox hides the sidebar, so no Open-sidebar rename may mount there"
        );

        // Dispatch CloseOverlay (Escape) while the Inbox owns focus
        let fh = view.read_with(cx, |v, _| v.inbox_state.focus_handle.clone().unwrap());
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        assert_eq!(view.read_with(cx, |v, _| v.main_surface), MainSurface::Chat);
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_recents_sync_pinned_collapse_and_modal_precedence(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = sample_sessions();
            let k1 = v.session_key_for(&v.connection.sessions[0]);
            v.sidebar_state
                .workspace_store
                .toggle_pin(&k1, PinScope::Workspace);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("sidebar-pinned-grid").visible());
        assert!(window.find("session-0").visible());

        window.click("sidebar-recents-header", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert!(v.sidebar_state.recents_collapsed);
            assert!(v.sidebar_state.workspace_store.recents_section_collapsed);
        });
        assert!(window.try_find("session-0").is_none());
        assert!(window.find("sidebar-recents-header").visible());
        window.click("sidebar-recents-header", cx);
        window.render_frame(cx);
        assert!(window.find("session-0").visible());
        assert!(!view.read(cx).sidebar_state.recents_collapsed);

        window.click("sidebar-pinned-header", cx);
        window.render_frame(cx);
        assert!(window.try_find("sidebar-pinned-grid").is_none());
        assert!(window.find("sidebar-pinned-header").visible());
        window.click("sidebar-pinned-header", cx);
        window.render_frame(cx);
        assert!(window.find("sidebar-pinned-grid").visible());

        // (c) Focused sidebar with active rename + ActiveModal::Shortcuts on top:
        // raw keydown must not mutate rename, and 1st CloseOverlay closes Shortcuts FIRST.
        view.update(cx, |v, cx| {
            let k2 = v.session_key_for(&v.connection.sessions[1]);
            v.start_sidebar_rename_with_window(k2, window, cx);
            v.active_modal = ActiveModal::Shortcuts;
            cx.notify();
        });
        window.render_frame(cx);

        let orig_draft = view.read_with(cx, |v, _| {
            v.sidebar_state.rename.as_ref().unwrap().draft.clone()
        });

        // Raw keydown while Shortcuts is open must not touch rename draft
        view.update(cx, |v, cx| {
            let mut x_ks = gpui_kit::Keystroke::parse("x").unwrap();
            x_ks.key_char = Some("x".into());
            let ev_x = KeyDownEvent {
                keystroke: x_ks,
                is_held: false,
                prefer_character_input: false,
            };
            v.handle_sidebar_keydown(&ev_x, cx);
            assert_eq!(v.sidebar_state.rename.as_ref().unwrap().draft, orig_draft);
        });

        let fh = view.read_with(cx, |v, _| v.sidebar_state.focus_handle.clone().unwrap());

        // 1st CloseOverlay closes Shortcuts modal while preserving sidebar rename
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.active_modal, ActiveModal::None);
            assert!(v.sidebar_state.rename.is_some());
        });

        // 2nd CloseOverlay cancels sidebar rename
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert!(v.sidebar_state.rename.is_none());
        });
    })
    .unwrap();
}

#[test]
fn sidebar_focus_scroll_math() {
    let scroll = compute_sidebar_focus_scroll_y;
    assert_eq!(scroll(20.0, 40.0, 0.0, 100.0, 0.0, 0.0), None);
    assert_eq!(scroll(20.0, 40.0, 100.0, 100.0, 0.0, 500.0), None);
    assert_eq!(scroll(0.0, 100.0, 0.0, 100.0, 100.0, 500.0), None);
    assert_eq!(scroll(25.0, 50.0, 0.0, 100.0, 100.0, 500.0), None);
    assert_eq!(scroll(95.0, 115.0, 0.0, 100.0, 0.0, 500.0), Some(50.0));
    assert_eq!(scroll(-5.0, 15.0, 0.0, 100.0, 100.0, 500.0), Some(50.0));
    assert_eq!(scroll(100.0, 120.0, 0.0, 100.0, 0.0, 500.0), Some(55.0));
    assert_eq!(scroll(600.0, 620.0, 0.0, 100.0, 0.0, 500.0), Some(500.0));
    assert_eq!(scroll(-600.0, -580.0, 0.0, 100.0, 500.0, 500.0), Some(0.0));
    assert_eq!(scroll(-0.1, 20.0, 0.0, 100.0, 0.0, 500.0), None);
    assert_eq!(scroll(99.9, 120.0, 0.0, 100.0, 445.0, 445.2), None);
    // Overlay insets and nonzero window origins do not change the reveal distance.
    assert_eq!(scroll(195.0, 215.0, 100.0, 200.0, 50.0, 500.0), Some(100.0));
    let mut offset = 0.0;
    for _ in 0..10 {
        offset = scroll(95.0, 115.0, 0.0, 100.0, offset, 500.0).unwrap();
    }
    assert_eq!(offset, 500.0);
    assert_eq!(scroll(95.0, 115.0, 0.0, 100.0, offset, 500.0), None);
    for _ in 0..10 {
        offset = scroll(-5.0, 15.0, 0.0, 100.0, offset, 500.0).unwrap();
    }
    assert_eq!(offset, 0.0);
}

#[gpui_kit::test]
fn sidebar_focus_scroll_follows_keyboard_and_leaves_manual_scroll_free(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.simulate_window_resize(handle, gpui_kit::size(px(1000.0), px(600.0)));
    cx.update_window(handle, |_, window, cx| {
        for mode in [SidebarMode::Open, SidebarMode::Collapsed] {
            for (forward, backward) in [("alt-j", "alt-k"), ("ctrl-tab", "ctrl-shift-tab")] {
                let keys = view.update(cx, |v, cx| {
                    v.sidebar_state.workspace_store = WorkspaceStore::new();
                    v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.to_string();
                    v.sidebar_state.active_workspace_view = WorkspaceView::Frequent;
                    v.sidebar_state.mode = mode;
                    v.sidebar_state.last_scrolled_key = None;
                    v.sidebar_state.scroll_handle.set_offset(Point::default());
                    v.sidebar_state
                        .rail_scroll_handle
                        .set_offset(Point::default());
                    v.connection.sessions = (0..40)
                        .map(|i| SessionSummary {
                            id: format!("scroll-{i}"),
                            agent: AgentKind::Claude,
                            title: format!("Scroll session {i}"),
                            updated_at_ms: 10_000 - i,
                            ..Default::default()
                        })
                        .collect();
                    let keys = v
                        .connection
                        .sessions
                        .iter()
                        .map(|s| v.session_key_for(s))
                        .collect::<Vec<_>>();
                    let now = now_unix_ms();
                    for (index, key) in keys.iter().enumerate() {
                        for visit in 0..(40 - index) * 3 {
                            v.sidebar_state
                                .workspace_store
                                .record_frequent_visit(key, now - 100 - visit as i64);
                        }
                    }
                    v.select_session(v.connection.sessions[0].clone(), cx);
                    if forward == "alt-j" {
                        v.inbox_state.step_order = keys.clone();
                        v.inbox_state.step_index = Some(0);
                    }
                    v.focus_active_surface_default(window, cx);
                    cx.notify();
                    keys
                });
                window.render_frame(cx);
                window.render_frame(cx);
                let scroll = view.read_with(cx, |v, _| {
                    if mode == SidebarMode::Open {
                        v.sidebar_state.scroll_handle.clone()
                    } else {
                        v.sidebar_state.rail_scroll_handle.clone()
                    }
                });
                assert!(scroll.max_offset().y > px(0.0));
                let mut reveals = 0;
                let mut previous_offset = scroll.offset().y;
                for (index, chord) in (1..40)
                    .map(|index| (index, forward))
                    .chain((0..39).rev().map(|index| (index, backward)))
                {
                    let viewport = scroll.bounds();
                    let item = scroll.bounds_for_item(index).unwrap();
                    let (top_inset, bottom_inset) = if mode == SidebarMode::Open {
                        (56.0, 52.0)
                    } else {
                        (0.0, 0.0)
                    };
                    let already_visible = item.top() + scroll.offset().y
                        >= viewport.top() + px(top_inset)
                        && item.bottom() + scroll.offset().y
                            <= viewport.bottom() - px(bottom_inset);
                    window.press(chord, cx);
                    window.render_frame(cx);
                    window.render_frame(cx);
                    view.read_with(cx, |v, _| {
                        assert_eq!(
                            v.session_key_for(v.selection.selected_session.as_ref().unwrap()),
                            keys[index]
                        );
                    });
                    let row_id = SharedString::from(if mode == SidebarMode::Open {
                        format!("session-{index}")
                    } else {
                        format!("rail-session-{index}")
                    });
                    let row = window.find(gpui_kit::ElementId::from(row_id)).bounds();
                    let viewport = scroll.bounds();
                    let (top_inset, bottom_inset) = if mode == SidebarMode::Open {
                        (56.0, 52.0)
                    } else {
                        (0.0, 0.0)
                    };
                    assert!(
                        row.top() >= viewport.top() + px(top_inset) - px(0.5),
                        "{mode:?} row {index} above viewport: {row:?} {viewport:?}"
                    );
                    assert!(
                        row.bottom() <= viewport.bottom() - px(bottom_inset) + px(0.5),
                        "{mode:?} {chord} row {index} below viewport: {row:?} {viewport:?}, offset {:?}, max {:?}, item {:?}, recorded {:?}", scroll.offset(), scroll.max_offset(), scroll.bounds_for_item(index), view.read(cx).sidebar_state.last_scrolled_key
                    );
                    if already_visible {
                        assert_eq!(
                            scroll.offset().y,
                            previous_offset,
                            "visible focus must not jitter"
                        );
                    }
                    if scroll.offset().y != previous_offset {
                        reveals += 1;
                    }
                    previous_offset = scroll.offset().y;
                }
                assert!(
                    reveals >= 4,
                    "expected repeated half-page reveals, got {reveals}"
                );
                assert_eq!(scroll.offset().y, px(0.0));
                let manual = Point {
                    x: px(0.0),
                    y: -scroll.max_offset().y,
                };
                scroll.set_offset(manual);
                view.update(cx, |_, cx| cx.notify());
                window.render_frame(cx);
                window.render_frame(cx);
                assert_eq!(
                    scroll.offset(),
                    manual,
                    "manual scroll snapped back in {mode:?}"
                );
                window.press(forward, cx);
                window.render_frame(cx);
                window.render_frame(cx);
                assert!(
                    scroll.offset().y > manual.y,
                    "selection change must reveal focus again"
                );
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_favicons_use_workspace_default_session_override_and_rail(cx: &mut TestAppContext) {
    let dir =
        std::env::temp_dir().join(format!("multibot-sidebar-favicons-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("red.png");
    std::fs::write(&source, include_bytes!("test_fixtures/favicon-red.png")).unwrap();
    let other = dir.join("blue.png");
    std::fs::write(&other, include_bytes!("test_fixtures/favicon-blue.png")).unwrap();
    let (handle, view) = open_view(cx);
    let icons_workspace_id = view.update(cx, |v, _| {
        v.connection.sessions = sample_sessions();
        let key = v.session_key_for(&v.connection.sessions[0]);
        let workspace = v
            .sidebar_state
            .workspace_store
            .create_workspace("Icons", None)
            .unwrap();
        v.sidebar_state
            .workspace_store
            .assign_session_workspace(&key, &workspace.id);
        v.sidebar_state.active_workspace_id = workspace.id.clone();
        workspace.id
    });
    cx.update_window(handle, |_, window, cx| {
        let key = view.update(cx, |v, cx| {
            v.sidebar_state.favicon_dir_override = Some(dir.join("cache"));
            let key = v.session_key_for(&v.connection.sessions[0]);
            v.apply_workspace_favicon_file(&icons_workspace_id, &source, cx)
                .unwrap();
            key
        });
        window.render_frame(cx);
        let image_id = gpui_kit::ElementId::Name(format!("sidebar-favicon-{key}").into());
        assert_eq!(
            window.find(image_id.clone()).bounds().size,
            gpui_kit::size(px(16.0), px(16.0))
        );
        let default_name = view
            .read(cx)
            .sidebar_state
            .workspace_store
            .resolve_session_favicon(&key)
            .unwrap()
            .to_string();
        view.update(cx, |v, cx| {
            v.apply_session_favicon_file(&key, &other, cx).unwrap()
        });
        assert_ne!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .resolve_session_favicon(&key),
            Some(default_name.as_str())
        );
        window.render_frame(cx);
        assert!(window.find(image_id.clone()).visible());
        view.update(cx, |v, cx| {
            v.set_sidebar_mode_synced(SidebarMode::Collapsed, cx)
        });
        window.render_frame(cx);
        let rail_id = gpui_kit::ElementId::Name(format!("rail-favicon-{key}").into());
        assert_eq!(
            window.find(rail_id.clone()).bounds().size,
            gpui_kit::size(px(16.0), px(16.0))
        );
        view.update(cx, |v, cx| {
            v.clear_session_favicon(&key, cx);
            assert_eq!(
                v.sidebar_state
                    .workspace_store
                    .resolve_session_favicon(&key),
                Some(default_name.as_str())
            );
            v.clear_workspace_favicon(&icons_workspace_id, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find(rail_id).is_none());
        assert!(
            window
                .find(gpui_kit::ElementId::Name(format!("rail-icon-{key}").into()))
                .visible()
        );
        view.update(cx, |v, cx| v.set_sidebar_mode_synced(SidebarMode::Open, cx));
        window.render_frame(cx);
        assert!(window.try_find(image_id).is_none());
    })
    .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn favicon_workspace_target_distinguishes_real_workspaces_from_smart_filters(
    cx: &mut TestAppContext,
) {
    use crate::palette::PaletteMode;
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, WorkspaceView};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, _| {
            let session = sample_sessions().remove(0);
            let key = v.session_key_for(&session);
            v.selection.selected_session = Some(session);
            let workspace = v.sidebar_state.workspace_store.create_workspace("Exact workspace", None).unwrap();
            for (id, filter) in [
                (ALL_WORKSPACES_ID, WorkspaceView::All),
                (ALL_WORKSPACES_ID, WorkspaceView::Frequent),
                (STARRED_WORKSPACE_ID, WorkspaceView::Favorites),
                (workspace.id.as_str(), WorkspaceView::Favorites),
            ] {
                v.sidebar_state.active_workspace_id = id.into();
                v.sidebar_state.active_workspace_view = filter;
                v.palette_state.mode = PaletteMode::Global;
                assert_eq!(v.favicon_workspace_target(), None);
            }
            v.sidebar_state.active_workspace_id = workspace.id.clone();
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
            assert_eq!(v.favicon_workspace_target(), Some(workspace.id.clone()));
            assert!(v.build_palette_rows("favicon", now_unix_ms()).iter().any(|row| matches!(row,
                multibot_core::workspaces::PaletteRow::Command { id, label, .. }
                if id == "pal-cmd-set-workspace-favicon" && label == "Set favicon for workspace: Exact workspace..."
            )));
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            v.sidebar_state.workspace_store.assign_session_workspace(&key, &workspace.id);
            v.palette_state.mode = PaletteMode::TabContext { target_session_key: key };
            assert_eq!(v.favicon_workspace_target(), Some(workspace.id));
        });
    }).unwrap();
}

#[gpui_kit::test]
fn switching_workspaces_restores_the_remembered_session_and_prefers_the_top_one_on_first_visit(
    cx: &mut TestAppContext,
) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, WorkspaceView};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, _, cx| {
        let (alpha_id, beta_id, alpha_digit, beta_digit, key1, key2, key3) =
            view.update(cx, |v, _| {
                v.connection.sessions = sample_sessions();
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
                let sessions = v.connection.sessions.clone();
                let keys = sessions
                    .iter()
                    .map(|session| v.session_key_for(session))
                    .collect::<Vec<_>>();
                v.sidebar_state
                    .workspace_store
                    .assign_session_workspace(&keys[0], &alpha.id);
                v.sidebar_state
                    .workspace_store
                    .assign_session_workspace(&keys[1], &alpha.id);
                v.sidebar_state
                    .workspace_store
                    .assign_session_workspace(&keys[2], &beta.id);
                v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
                v.sidebar_state.active_workspace_view = WorkspaceView::All;
                let now = now_unix_ms();
                let digit = |id: &str| {
                    (2..=9)
                        .find(|digit| {
                            v.sidebar_state
                                .workspace_store
                                .resolve_alt_digit(*digit, now)
                                .as_deref()
                                == Some(id)
                        })
                        .unwrap()
                };
                let alpha_digit = digit(&alpha.id);
                let beta_digit = digit(&beta.id);
                (
                    alpha.id,
                    beta.id,
                    alpha_digit,
                    beta_digit,
                    keys[0].clone(),
                    keys[1].clone(),
                    keys[2].clone(),
                )
            });

        // First visit: the top row of Alpha opens.
        view.update(cx, |v, cx| v.switch_workspace_digit(alpha_digit, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.sidebar_state.active_workspace_id, alpha_id);
            assert_eq!(
                v.selection
                    .selected_session
                    .as_ref()
                    .map(|s| v.session_key_for(s)),
                Some(key1.clone())
            );
        });

        // Open the second Alpha chat so it becomes the remembered one there.
        view.update(cx, |v, cx| {
            let session = v.connection.sessions[1].clone();
            v.open_session_on_host("local".into(), session, false, cx);
        });
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.sidebar_state
                    .last_selected_session_by_workspace
                    .get(&alpha_id),
                Some(&key2)
            );
        });

        // Beta opens its only chat; switching back to Alpha restores the second chat.
        view.update(cx, |v, cx| v.switch_workspace_digit(beta_digit, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.sidebar_state.active_workspace_id, beta_id);
            assert_eq!(
                v.selection
                    .selected_session
                    .as_ref()
                    .map(|s| v.session_key_for(s)),
                Some(key3.clone())
            );
        });
        view.update(cx, |v, cx| v.switch_workspace_digit(alpha_digit, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.sidebar_state.active_workspace_id, alpha_id);
            assert_eq!(
                v.selection
                    .selected_session
                    .as_ref()
                    .map(|s| v.session_key_for(s)),
                Some(key2.clone())
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn both_lists_hold_background_order_then_resort_automatically_at_thirty_seconds(
    cx: &mut TestAppContext,
) {
    use crate::state::UiBridgeEvent;
    use multibot_proto::ServerEvent;
    use std::time::Duration;

    let (handle, view) = open_view(cx);
    let keys = cx
        .update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.connection.sessions = sample_sessions();
                v.main_surface = crate::state::MainSurface::Inbox;
                v.inbox_state.active_split = multibot_core::workspaces::InboxSplit::All;
                v.reset_list_order(cx);
            });
            window.render_frame(cx);
            let keys = view.read(cx).active_ctrl_digit_order();
            assert_eq!(view.read(cx).inbox_row_keys(), keys);
            assert!(view.read(cx).list_order.timer.is_none());
            view.update(cx, |v, cx| {
                // Raw mid-turn transcript writes do not count as a new reply.
                let mut session = v.connection.sessions[1].clone();
                session.updated_at_ms = 90_000;
                session.working = true;
                v.handle_bridge_event(
                    UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }),
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_ctrl_digit_order(), keys);
            assert_eq!(view.read(cx).inbox_row_keys(), keys);
            assert!(view.read(cx).list_order.timer.is_none());
            assert!(view.read(cx).compute_inbox_rows(now_unix_ms())[1].working);
            view.update(cx, |v, cx| {
                let mut session = v.connection.sessions[1].clone();
                session.last_assistant_ms = Some(95_000);
                session.last_assistant_id = Some("new-reply".into());
                session.working = false;
                v.handle_bridge_event(
                    UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }),
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_ctrl_digit_order(), keys);
            assert_eq!(view.read(cx).inbox_row_keys(), keys);
            assert!(view.read(cx).list_order.pending_list_resort);
            assert!(view.read(cx).list_order.timer.is_some());
            assert!(window.try_find("inbox-refresh-pill").is_none());
            assert!(window.try_find("sidebar-refresh-pill").is_none());
            keys
        })
        .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(29));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_ctrl_digit_order(), keys);
        assert_eq!(view.read(cx).inbox_row_keys(), keys);
        view.update(cx, |v, cx| {
            let session = v.connection.sessions[1].clone();
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }), cx,
            );
        });
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let sorted = [keys[1].clone(), keys[0].clone(), keys[2].clone()];
        assert_eq!(view.read(cx).active_ctrl_digit_order(), sorted);
        assert_eq!(view.read(cx).inbox_row_keys(), sorted);
        assert!(!view.read(cx).list_order.pending_list_resort);
        assert!(view.read(cx).list_order.timer.is_none());
        view.update(cx, |v, _| v.main_surface = crate::state::MainSurface::Chat);
        window.render_frame(cx);
        for mode in [SidebarMode::Open, SidebarMode::Collapsed] {
            view.update(cx, |v, cx| v.set_sidebar_mode_synced(mode, cx));
            window.render_frame(cx);
            assert!(window.try_find("sidebar-refresh-pill").is_none());
            window.press("ctrl-1", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx)
                    .selection
                    .selected_session
                    .as_ref()
                    .unwrap()
                    .id,
                "s2"
            );
        }
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.list_order.timer.is_none()));
}

#[gpui_kit::test]
fn every_hosts_initial_sessions_load_sorts_both_lists_immediately(cx: &mut TestAppContext) {
    use multibot_proto::ServerEvent;
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state.workspace_store = WorkspaceStore::new();
            v.main_surface = crate::state::MainSurface::Inbox;
            v.inbox_state.active_split = multibot_core::workspaces::InboxSplit::All;
            let first = sample_sessions()[1].clone();
            v.connection.host_sessions = vec![("alpha".into(), first.clone())];
            v.observe_list_event(
                "alpha",
                &ServerEvent::Sessions {
                    sessions: vec![first],
                },
                cx,
            );
        });
        window.render_frame(cx);
        let first = view.read(cx).inbox_row_keys();
        assert_eq!(first.len(), 1);
        assert_eq!(view.read(cx).active_ctrl_digit_order(), first);
        view.update(cx, |v, cx| {
            let second = sample_sessions()[0].clone();
            v.connection
                .host_sessions
                .push(("beta".into(), second.clone()));
            v.observe_list_event(
                "beta",
                &ServerEvent::Sessions {
                    sessions: vec![second],
                },
                cx,
            );
        });
        window.render_frame(cx);
        let sorted = view.read(cx).inbox_row_keys();
        assert_eq!(sorted.len(), 2);
        assert!(sorted[0].starts_with("beta:"));
        assert_eq!(sorted[1], first[0]);
        assert_eq!(view.read(cx).active_ctrl_digit_order(), sorted);
        assert_eq!(view.read(cx).list_order.hydrated_hosts.len(), 2);
        assert!(view.read(cx).list_order.timer.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn frequent_view_keeps_clicked_rows_in_place_until_it_is_reentered(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, WorkspaceView};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, _, cx| {
        let (keys, frozen) = view.update(cx, |v, cx| {
            v.connection.sessions = (0..12)
                .map(|i| SessionSummary {
                    id: format!("freq-{i}"),
                    agent: AgentKind::Claude,
                    title: format!("Frequent session {i}"),
                    source_path: format!("/tmp/freq-{i}.jsonl"),
                    updated_at_ms: 10_000 - i,
                    ..Default::default()
                })
                .collect();
            let keys = v
                .connection
                .sessions
                .iter()
                .map(|session| v.session_key_for(session))
                .collect::<Vec<_>>();
            let now = now_unix_ms();
            for (index, key) in keys.iter().enumerate() {
                for visit in 0..3 {
                    v.sidebar_state
                        .workspace_store
                        .record_frequent_visit(key, now - 100 - index as i64 - visit as i64);
                }
            }
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            v.set_workspace_view(WorkspaceView::Frequent, cx);
            (keys, v.active_ctrl_digit_order())
        });
        assert_eq!(frozen.first(), Some(&keys[0]));
        assert_eq!(frozen.last(), Some(&keys[11]));
        assert_eq!(
            view.read_with(cx, |v, _| v.sidebar_state.frozen_frequent_order.clone()),
            Some(frozen.clone())
        );

        // Opening the bottom row must not re-sort it under the cursor.
        view.update(cx, |v, cx| {
            let session = v.connection.sessions[11].clone();
            v.open_session_on_host("local".into(), session, false, cx);
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.active_ctrl_digit_order(), frozen);
            assert_eq!(
                v.selection
                    .selected_session
                    .as_ref()
                    .map(|s| v.session_key_for(s)),
                Some(keys[11].clone())
            );
        });

        // Leaving and re-entering Frequent re-ranks with the new visit count.
        view.update(cx, |v, cx| v.set_workspace_view(WorkspaceView::All, cx));
        assert_ne!(
            view.read_with(cx, |v, _| v.sidebar_state.frozen_frequent_order.clone()),
            Some(frozen.clone())
        );
        view.update(cx, |v, cx| {
            v.set_workspace_view(WorkspaceView::Frequent, cx)
        });
        view.read_with(cx, |v, _| {
            let ranked = v.active_ctrl_digit_order();
            assert_eq!(ranked.first(), Some(&keys[11]));
            assert_eq!(
                v.sidebar_state
                    .frozen_frequent_order
                    .as_ref()
                    .and_then(|o| o.first()),
                Some(&keys[11])
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn spawning_a_session_inside_a_real_workspace_assigns_and_shows_it_there(cx: &mut TestAppContext) {
    use multibot_core::workspaces::WorkspaceView;
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let workspace = view.update(cx, |v, _| {
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("inne", None)
                .unwrap();
            v.sidebar_state.active_workspace_id = workspace.id.clone();
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
            workspace
        });
        // A blank draft remembers the workspace it was started in.
        view.update(cx, |v, cx| {
            v.open_blank_draft_chat(window, cx);
            assert_eq!(
                v.chat_state
                    .draft_session
                    .as_ref()
                    .and_then(|draft| draft.workspace_id.clone()),
                Some(workspace.id.clone())
            );
        });
        let spawned = SessionSummary {
            id: "inne-new".into(),
            agent: AgentKind::Claude,
            title: "Fresh inne chat".into(),
            updated_at_ms: now_unix_ms(),
            ..Default::default()
        };
        view.update(cx, |v, cx| {
            v.chat_state.draft_session = None;
            // The daemon follows `SessionSpawned` with the refreshed session list.
            v.connection.sessions.push(spawned.clone());
            v.selection.pending_spawn_open = true;
            v.selection.pending_spawn_host = Some("local".into());
            v.selection.pending_spawn_workspace_id =
                v.pending_spawn_workspace_id_for_active_scope();
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::SessionSpawned {
                    session: spawned.clone(),
                },
                cx,
            );
        });
        view.read_with(cx, |v, _| {
            let key = v.session_key_for(&spawned);
            assert_eq!(
                v.sidebar_state.workspace_store.effective_workspace_id(&key),
                workspace.id
            );
            assert!(v.active_ctrl_digit_order().contains(&key));
            assert_eq!(
                v.selection
                    .selected_session
                    .as_ref()
                    .map(|s| v.session_key_for(s)),
                Some(key)
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn opening_a_session_outside_the_sidebar_scope_follows_its_workspace(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{DEFAULT_WORKSPACE_ID, WorkspaceView};
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let (inne, multi) = view.update(cx, |v, _| {
            let inne = v
                .sidebar_state
                .workspace_store
                .create_workspace("inne", None)
                .unwrap();
            let multi = v
                .sidebar_state
                .workspace_store
                .create_workspace("Multi Bot", None)
                .unwrap();
            v.connection.sessions = vec![
                SessionSummary {
                    id: "inne-chat".into(),
                    agent: AgentKind::Claude,
                    title: "Inne chat".into(),
                    updated_at_ms: 3_000,
                    ..Default::default()
                },
                SessionSummary {
                    id: "multi-chat".into(),
                    agent: AgentKind::Claude,
                    title: "Multi chat".into(),
                    updated_at_ms: 2_000,
                    ..Default::default()
                },
                SessionSummary {
                    id: "loose-chat".into(),
                    agent: AgentKind::Claude,
                    title: "Loose chat".into(),
                    updated_at_ms: 1_000,
                    ..Default::default()
                },
            ];
            let keys = v
                .connection
                .sessions
                .iter()
                .map(|session| v.session_key_for(session))
                .collect::<Vec<_>>();
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&keys[0], &inne.id);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&keys[1], &multi.id);
            v.sidebar_state.active_workspace_id = inne.id.clone();
            v.sidebar_state.active_workspace_view = WorkspaceView::All;
            (inne.id, multi.id)
        });

        // Ctrl+K opens a session that belongs to another real workspace.
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Multi chat", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.sidebar_state.active_workspace_id, multi);
            assert_eq!(
                v.selection.selected_session.as_ref().map(|s| s.id.as_str()),
                Some("multi-chat")
            );
            assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::All);
        });

        // An unassigned session lands the sidebar on the General bucket.
        window.press("ctrl-k", cx);
        window.input("Loose chat", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.sidebar_state.active_workspace_id, DEFAULT_WORKSPACE_ID);
            assert_eq!(
                v.selection.selected_session.as_ref().map(|s| s.id.as_str()),
                Some("loose-chat")
            );
            assert_eq!(v.sidebar_state.active_workspace_view, WorkspaceView::All);
        });
        assert!(view.read(cx).sidebar_state.active_workspace_id != inne);
    })
    .unwrap();
}

#[gpui_kit::test]
fn all_workspaces_shows_recents_even_when_sections_are_collapsed(cx: &mut TestAppContext) {
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = sample_sessions();
            v.sidebar_state.workspace_store.pinned_section_collapsed = true;
            v.sidebar_state.workspace_store.recents_section_collapsed = true;
            v.sidebar_state.recents_collapsed = true;
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("sidebar-recents-header").is_none());
        for row in ["session-0", "session-1", "session-2"] {
            assert!(window.find(row).visible());
        }
        assert_eq!(view.read(cx).active_ctrl_digit_order().len(), 3);
    })
    .unwrap();
}

#[test]
fn read_and_working_rows_recede_unless_open_unread_or_blocked() {
    for (selected, unread, working, blocked, recede) in [
        (false, false, false, false, true),
        (false, false, true, false, true),
        (true, false, false, false, false),
        (true, false, true, false, false),
        (false, true, false, false, false),
        (false, true, true, false, false),
        (false, false, false, true, false),
        (false, false, true, true, false),
    ] {
        assert_eq!(
            should_recede_sidebar_row(selected, unread, working, blocked),
            recede,
            "selected={selected} unread={unread} working={working} blocked={blocked}"
        );
    }
}

#[gpui_kit::test]
fn sleeping_rows_are_dimmer_than_read_rows_in_both_themes(cx: &mut TestAppContext) {
    use multibot_core::ThemePreference;
    let (handle, view) = open_view(cx);
    cx.update_window(handle, |_, window, cx| {
        let appearance = window.appearance();
        for preference in [ThemePreference::Night, ThemePreference::Day] {
            view.update(cx, |v, cx| {
                v.set_theme_preference(preference, appearance, cx)
            });
            let read = sidebar_row_tone(false, false, false, true);
            assert_eq!(read, (theme::text_secondary(), 1.0));
            let sleeping = sidebar_row_tone(false, true, false, true);
            assert_eq!(sleeping, (theme::text_muted(), SLEEPING_ROW_OPACITY));
            assert_ne!(sleeping.0, read.0);
            // The open chat never fades.
            assert_eq!(
                sidebar_row_tone(true, true, false, false),
                (theme::text_primary(), 1.0)
            );
        }
    })
    .unwrap();
}
