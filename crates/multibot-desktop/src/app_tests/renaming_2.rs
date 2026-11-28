use super::*;

#[gpui_kit::test]
fn f2_rename_selects_all_and_typing_replaces_name(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let session = make_session("rename-select-all", AgentKind::Claude, "Old 日 name", false);

    cx.update_window(handle, |_, window, cx| {
        for (surface, mode) in [
            (MainSurface::Chat, SidebarMode::Open),
            (MainSurface::Chat, SidebarMode::Collapsed),
            (MainSurface::Chat, SidebarMode::Hidden),
            (MainSurface::Inbox, SidebarMode::Open),
        ] {
            view.update(cx, |v, cx| {
                v.connection.sessions = vec![session.clone()];
                v.selection.selected_session = Some(session.clone());
                v.main_surface = surface;
                v.sidebar_state.mode = mode;
                v.settings.sidebar_mode = mode;
                v.sidebar_state.workspace_store = WorkspaceStore::new();
                v.inbox_state.active_split = multibot_core::workspaces::InboxSplit::All;
                v.inbox_state.selected_row = 0;
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("composer untouched", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
            window.render_frame(cx);
            window.press("f2", cx);
            window.render_frame(cx);

            let v = view.read(cx);
            let (rename, focused) = if surface == MainSurface::Inbox {
                (
                    v.inbox_state.rename.as_ref().unwrap(),
                    v.inbox_state
                        .focus_handle
                        .as_ref()
                        .unwrap()
                        .is_focused(window),
                )
            } else {
                (
                    v.sidebar_state.rename.as_ref().unwrap(),
                    if mode == SidebarMode::Open {
                        v.sidebar_state
                            .focus_handle
                            .as_ref()
                            .unwrap()
                            .is_focused(window)
                    } else {
                        v.focus.root_focus_handle.is_focused(window)
                    },
                )
            };
            assert!(focused, "F2 must focus the mounted rename editor");
            assert_eq!(rename.draft, session.title);
            assert!(rename.all_selected, "F2 must select the entire name");

            window.press("n", cx);
            window.press("e", cx);
            window.press("w", cx);
            window.press("enter", cx);
            window.render_frame(cx);
            let v = view.read(cx);
            let key = v.session_key_for(&session);
            assert_eq!(
                v.sidebar_state
                    .workspace_store
                    .effective_title(&key, &session.title),
                "new",
                "Typing after F2 must replace the entire name on {surface:?}/{mode:?}"
            );
            assert_eq!(
                v.inputs.prompt_input.read(cx).value().as_ref(),
                "composer untouched"
            );
            assert!(v.sidebar_state.rename.is_none());
            assert!(v.inbox_state.rename.is_none());
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round6b_focus_restored_to_sidebar_rename_after_modals_and_palette_expand(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let mut s1 = make_session("r6b-s1", AgentKind::Claude, "Alpha", false);
    s1.updated_at_ms = 20_000;
    let mut s2 = make_session("r6b-s2", AgentKind::Codex, "Beta", false);
    s2.updated_at_ms = 10_000;

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.sidebar_state.mode = SidebarMode::Open;
            v.settings.sidebar_mode = SidebarMode::Open;
            cx.notify();
        });
        window.render_frame(cx);
        let k1 = view.read(cx).session_key_for(&s1);
        let k2 = view.read(cx).session_key_for(&s2);

        // --- Scenario 1: Inbox is minimal (no sidebar), so F2 edits the Inbox row inline and
        //     Ctrl+K / F1 -> Esc restores #inbox-root focus so typing + Enter commits cleanly ---
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);

        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_inbox_rename_mounted());
        assert!(
            !view.read(cx).is_sidebar_rename_mounted(),
            "Open-sidebar rename must never mount in the minimal Inbox"
        );
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "#inbox-root must be focused when the Inbox rename starts"
        );

        // Ctrl+K -> Esc restores #inbox-root focus (no Inbox/sidebar double-deadlock)
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(view.read(cx).is_inbox_rename_mounted());
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Esc from Ctrl+K on Inbox must restore #inbox-root focus"
        );

        // F1 -> Esc also restores #inbox-root focus
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(view.read(cx).is_inbox_rename_mounted());
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Esc from F1 on Inbox must restore #inbox-root focus"
        );

        // Typing + Enter commits the Inbox rename cleanly
        window.press("x", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).inbox_state.rename.is_none(),
            "Enter must commit the restored Inbox rename"
        );
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k1, "Alpha"),
            "x",
            "Typing + Enter after Ctrl+K/F1 -> Esc on Inbox must commit renamed title"
        );
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Focus must return to #inbox-root after the Inbox rename commits"
        );

        // Inbox j/k works immediately after commit
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "Inbox j must work immediately after the Inbox rename commits"
        );
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            0,
            "Inbox k must work immediately after the Inbox rename commits"
        );

        // --- Scenario 2: Chat + Open-sidebar rename -> Ctrl+K / F1 -> Esc restores
        //     #sidebar-open focus so typing + Enter commits cleanly ---
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        view.update(cx, |v, cx| {
            v.select_session(s2.clone(), cx);
        });
        window.render_frame(cx);

        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_sidebar_rename_mounted());
        assert!(
            view.read(cx)
                .sidebar_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window))
        );

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(
            view.read(cx)
                .sidebar_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Esc from Ctrl+K on Chat must restore focus to #sidebar-open for active rename"
        );

        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(
            view.read(cx)
                .sidebar_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Esc from F1 on Chat must restore focus to #sidebar-open for active rename"
        );

        window.press("y", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_none());
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k2, "Beta"),
            "y",
            "Typing + Enter after Ctrl+K/F1 -> Esc on Chat must commit renamed title"
        );

        // --- Scenario 3: Collapsed-sidebar rename on Chat -> Ctrl+K -> Sidebar: Expand
        //     (pal-cmd-sidebar-open) focuses #sidebar-open so typing + Enter commits cleanly ---
        view.update(cx, |v, cx| {
            v.set_sidebar_mode_synced(SidebarMode::Collapsed, cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Collapsed);

        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_sidebar_rename_mounted());

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("Expand Sidebar", window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);

        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Open);
        assert!(
            view.read(cx).is_sidebar_rename_mounted(),
            "Collapsed-sidebar rename must remain mounted after Sidebar: Expand"
        );
        assert!(
            view.read(cx)
                .sidebar_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Ctrl+K -> Sidebar: Expand during rename must focus #sidebar-open"
        );

        window.press("z", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_none());
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k2, "Beta"),
            "z",
            "Typing + Enter after Ctrl+K -> Sidebar: Expand must commit renamed title"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round6b_chat_find_and_browse_commands_clear_sidebar_rename_cleanly(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let s1 = make_session("r6b-f1", AgentKind::Claude, "Alpha", false);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.history.messages = vec![ChatMessage {
                id: "m1".into(),
                role: MessageRole::Assistant,
                text: "Hello searchable chat message".into(),
                ..Default::default()
            }];
            v.sidebar_state.mode = SidebarMode::Open;
            v.settings.sidebar_mode = SidebarMode::Open;
            cx.notify();
        });
        window.render_frame(cx);
        let k1 = view.read(cx).session_key_for(&s1);

        // 1. Open-sidebar rename on Chat -> Ctrl+F (FindInChat) clears rename cleanly
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_sidebar_rename_mounted());

        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+F on Chat must clear Open-sidebar rename so it cannot be left stranded unfocused"
        );

        // Esc closes Find and leaves Chat interactive (F2 starts a fresh rename immediately)
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.find_open);
        assert!(view.read(cx).sidebar_state.rename.is_none());

        window.press("f2", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .rename
                .as_ref()
                .map(|r| r.session_key.as_str()),
            Some(k1.as_str()),
            "F2 must work immediately after Ctrl+F -> Esc"
        );
        assert!(
            view.read(cx)
                .sidebar_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window))
        );

        // 2. Open-sidebar rename on Chat -> Ctrl+/ (BrowseCommands) clears rename cleanly
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+/ on Chat must clear Open-sidebar rename so it cannot be left stranded unfocused"
        );

        // Esc closes slash picker and leaves Chat interactive (F2 starts a fresh rename immediately)
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).slash_picker_state.is_open());
        assert!(view.read(cx).sidebar_state.rename.is_none());

        window.press("f2", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .rename
                .as_ref()
                .map(|r| r.session_key.as_str()),
            Some(k1.as_str()),
            "F2 must work immediately after Ctrl+/ -> Esc"
        );

        // 3. Focusing prompt_input directly (e.g., clicking composer) also clears rename cleanly
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |inp, cx| {
                inp.focus(window, cx);
            });
        });
        window.render_frame(cx);
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Focusing prompt_input must clear Open-sidebar rename"
        );
    })
    .unwrap();
}
