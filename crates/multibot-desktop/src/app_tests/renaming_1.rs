use super::*;

#[gpui_kit::test]
fn daily_driver_pending_focus_yields_to_find_rename_and_computer(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let session = make_session("focus-guards", AgentKind::Claude, "Focus Guards", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
        });
        window.render_frame(cx);
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.focus.pending_focus_input = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        assert!(
            view.read(cx)
                .chat_state
                .focus_handle
                .as_ref()
                .unwrap()
                .is_focused(window)
        );
        window.press("escape", cx);
        window.press("f2", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.focus.pending_focus_input = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_some());
        assert!(
            !view
                .read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.press("escape", cx);
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
            v.select_session(session, cx);
        });
        window.render_frame(cx);
        let input = view.read(cx).computer.open().unwrap().url_input.clone();
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
        window.input("https://example.com", cx);
        assert_eq!(input.read(cx).value(), "https://example.com");
    })
    .unwrap();
}

#[gpui_kit::test]
fn esc_modal_precedence_table_modal_over_palette_and_find_over_sidebar_inbox_rename(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let s1 = make_session("esc1", AgentKind::Claude, "Alpha", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.history.messages = vec![ChatMessage {
                id: "m1".into(),
                role: MessageRole::Assistant,
                text: "| A | B |\n| --- | --- |\n| 1 | 2 |".into(),
                ..Default::default()
            }];
            // Stack Palette AND topmost table_modal simultaneously, with focus in palette_input
            v.open_palette(window, cx);
            v.expand_best_table(cx);
            v.inputs.palette_input.update(cx, |input, cx| {
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).table_modal_state.is_open());
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);

        // First Esc must close table_modal FIRST while keeping Palette open
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).table_modal_state.is_open(),
            "Esc must close topmost table_modal first"
        );
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Palette must remain open after closing topmost table_modal"
        );

        // Second Esc closes Palette
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        // Now open Chat Find (#4) AND sidebar rename (#8) with focus in sidebar-root
        let k1 = view.read(cx).session_key_for(&s1);
        view.update(cx, |v, cx| {
            v.chat_state.find_open = true;
            v.start_sidebar_rename_with_window(k1.clone(), window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        assert!(view.read(cx).sidebar_state.rename.is_some());

        // First Esc must close higher-priority Chat Find (#4), NOT sidebar rename (#8)
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).chat_state.find_open,
            "Esc must close Chat Find before sidebar rename"
        );
        assert!(
            view.read(cx).sidebar_state.rename.is_some(),
            "Sidebar rename must remain open until higher-priority Find closes"
        );

        // Second Esc cancels sidebar rename (#8)
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_none());

        // Also verify on Inbox that mounted Open-sidebar rename (#8) yields precedence over
        // Inbox rename (#10), while unmounted Chat reply_quote does NOT swallow Esc on Inbox.
        view.update(cx, |v, cx| {
            v.main_surface = MainSurface::Inbox;
            v.chat_state.reply_quote = Some(crate::chat_view::ReplyQuote {
                message_id: "m1".into(),
                preview: "q".into(),
                full_text: "q".into(),
            });
            v.sidebar_state.rename = Some(InlineRenameState::new(
                k1.clone(),
                "esc1".into(),
                "Alpha".into(),
            ));
            v.inbox_state.rename = Some(InlineRenameState::new(k1, "esc1".into(), "Alpha".into()));
            v.focus_inbox(window, cx);
            cx.notify();
        });
        window.render_frame(cx);

        // Minimal Inbox: a stale sidebar rename can never mount there, so the first Esc cancels
        // the Inbox rename (#10) and leaves the unmounted Chat reply_quote alone.
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.rename.is_none());
        assert!(
            !view.read(cx).is_sidebar_rename_mounted(),
            "A sidebar rename must never be mounted while the minimal Inbox hides the sidebar"
        );
        assert!(view.read(cx).chat_state.reply_quote.is_some());
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
    })
    .unwrap();
}

#[gpui_kit::test]
fn f2_and_palette_rename_in_collapsed_sidebar_with_focused_composer_and_overlays(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let sess = make_session("ren-col-1", AgentKind::Claude, "Original", false);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess.clone());
            v.sidebar_state.mode = SidebarMode::Collapsed;
            v.settings.sidebar_mode = SidebarMode::Collapsed;
            v.chat_state.find_open = true;
            v.chat_state.focused_message_idx = Some(0);
            v.chat_state.reply_quote = Some(crate::chat_view::ReplyQuote {
                message_id: "m0".into(),
                preview: "q".into(),
                full_text: "q".into(),
            });
            v.inputs.prompt_input.update(cx, |inp, cx| {
                inp.set_value("hello", window, cx);
                inp.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);

        // Press real F2 while sidebar is Collapsed, prompt-input is focused, and overlays are open
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_some());
        assert!(!view.read(cx).chat_state.find_open);
        assert!(view.read(cx).chat_state.reply_quote.is_none());
        assert_eq!(view.read(cx).chat_state.focused_message_idx, None);

        // Backspace clears the selected name, not the composer.
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "hello",
            "Backspace during Collapsed-sidebar F2 rename must NOT edit prompt-input"
        );
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .rename
                .as_ref()
                .map(|r| r.draft.as_str()),
            Some("")
        );

        // Real Enter must commit rename, NOT send "hello" as a chat message!
        window.press("x", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_none());
        assert!(
            view.read(cx).history.messages.is_empty(),
            "Enter during Collapsed-sidebar F2 rename must NOT send prompt-input"
        );
        let key = view.read(cx).session_key_for(&sess);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&key, "Original"),
            "x"
        );

        // Also verify Ctrl+K -> Rename session in Hidden sidebar mode with focused composer
        view.update(cx, |v, cx| {
            v.sidebar_state.mode = SidebarMode::Hidden;
            v.settings.sidebar_mode = SidebarMode::Hidden;
            v.inputs.prompt_input.update(cx, |inp, cx| {
                inp.set_value("keepme", window, cx);
                inp.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("rename session", window, cx);
                inp.focus(window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_some());

        window.press("backspace", cx);
        window.press("y", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "keepme"
        );
        assert!(view.read(cx).history.messages.is_empty());
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&key, "Original"),
            "y"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round5_inbox_rename_cleared_on_leaving_inbox_does_not_poison_chat_or_settings(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let s1 = make_session("r5-ir1", AgentKind::Claude, "Alpha", false);
    let s2 = make_session("r5-ir2", AgentKind::Codex, "Beta", false);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let _ = v
                .sidebar_state
                .workspace_store
                .create_workspace("Second WS", None);
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.selection.selected_session = Some(s1.clone());
            cx.notify();
        });
        window.render_frame(cx);
        let k1 = view.read(cx).session_key_for(&s1);

        // A. Leave Inbox via Ctrl+Shift+I (ToggleInbox) during F2 rename
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);

        window.press("f2", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).inbox_state.rename.is_some(),
            "F2 on Inbox must start inline Inbox rename"
        );

        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(
            view.read(cx).inbox_state.rename.is_none(),
            "Leaving Inbox via Ctrl+Shift+I must clear inbox_state.rename"
        );

        // Verify Alt+U (MarkSessionUnread) works immediately in Chat
        let unread_before = view
            .read(cx)
            .sidebar_state
            .workspace_store
            .is_session_unread(&k1, &s1);
        window.press("alt-u", cx);
        window.render_frame(cx);
        assert_ne!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .is_session_unread(&k1, &s1),
            unread_before,
            "Alt+U must work immediately in Chat after leaving Inbox during rename"
        );

        // Verify Alt+E (MoveSessionWaiting) and Alt+Z (UndoWaiting) work immediately in Chat
        window.press("alt-e", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .waiting_sessions
                .contains_key(&k1),
            "Alt+E must archive active session to Waiting in Chat"
        );
        window.press("alt-z", cx);
        window.render_frame(cx);
        assert!(
            !view
                .read(cx)
                .sidebar_state
                .workspace_store
                .waiting_sessions
                .contains_key(&k1),
            "Alt+Z must undo Waiting in Chat"
        );

        // Verify Alt+J / Alt+K work immediately in Chat (cycling workspaces when step_order is disarmed)
        let ws_before = view.read(cx).sidebar_state.active_workspace_id.clone();
        window.press("alt-j", cx);
        window.render_frame(cx);
        assert_ne!(
            view.read(cx).sidebar_state.active_workspace_id,
            ws_before,
            "Alt+J must work immediately in Chat after leaving Inbox during rename"
        );
        window.press("alt-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_id,
            ws_before,
            "Alt+K must step back immediately in Chat"
        );

        // Verify F2 starts sidebar rename immediately in Chat, and Esc cancels it
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).sidebar_state.rename.is_some(),
            "F2 must work immediately in Chat after leaving Inbox during rename"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_none());

        // B. Leave Inbox via Ctrl+, (ToggleSettings) during F2 rename -> Esc must return to Chat
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.rename.is_some());

        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
        assert!(
            view.read(cx).inbox_state.rename.is_none(),
            "Leaving Inbox via Ctrl+, must clear inbox_state.rename"
        );

        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).main_surface,
            MainSurface::Chat,
            "Esc in Settings must return cleanly to Chat"
        );

        // C. Leave Inbox via select_session during F2 rename -> inbox_state.rename cleared
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.rename.is_some());

        view.update(cx, |v, cx| {
            v.select_session(s2.clone(), cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(
            view.read(cx).inbox_state.rename.is_none(),
            "Leaving Inbox via select_session must clear inbox_state.rename"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round5_collapsed_sidebar_top_pill_rename_does_not_hijack_inbox_or_settings(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let s1 = make_session("r5-tp1", AgentKind::Claude, "Original Title", false);
    let s2 = make_session("r5-tp2", AgentKind::Codex, "Second Chat", false);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.sidebar_state.mode = SidebarMode::Collapsed;
            v.settings.sidebar_mode = SidebarMode::Collapsed;
            cx.notify();
        });
        window.render_frame(cx);
        let k1 = view.read(cx).session_key_for(&s1);

        // 1. Collapsed sidebar on Chat: press F2 -> top-pill rename active
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).sidebar_state.rename.is_some(),
            "F2 in Collapsed sidebar on Chat must start top-pill rename"
        );

        // 2. Press Alt+I to open Inbox -> sidebar_state.rename MUST be cleared
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Switching from Chat to Inbox with Collapsed sidebar must clear top-pill rename"
        );

        // 3. Typing j/k navigates Inbox immediately and Enter opens selected row rather than
        //    committing a blind rename to the Chat session
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must navigate Inbox immediately after leaving Collapsed-sidebar top-pill rename"
        );
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k1, "Original Title"),
            "Original Title",
            "Pressing keys + Enter on Inbox must NOT silently rename the Chat session"
        );

        // 4. Hidden sidebar on Chat: press F2, then press Ctrl+, (Settings) -> cleared and typing+Enter does not rename
        view.update(cx, |v, cx| {
            v.select_session(s1.clone(), cx);
            v.sidebar_state.mode = SidebarMode::Hidden;
            v.settings.sidebar_mode = SidebarMode::Hidden;
            cx.notify();
        });
        window.render_frame(cx);

        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_some());

        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Switching from Chat to Settings with Hidden sidebar must clear top-pill rename"
        );

        window.press("x", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k1, "Original Title"),
            "Original Title",
            "Typing + Enter on Settings must NOT silently rename the Chat session"
        );

        // 5. Open sidebar preference + Inbox: the minimal Inbox hides the sidebar, so a sidebar
        //    rename must NOT mount there; cycling the preference leaves Inbox untouched.
        view.update(cx, |v, cx| {
            v.set_sidebar_mode_synced(SidebarMode::Open, cx);
            v.set_main_surface(MainSurface::Inbox);
            v.start_sidebar_rename_with_window(k1.clone(), window, cx);
        });
        window.render_frame(cx);
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Open-sidebar rename must NOT mount while the sidebar is hidden in Inbox"
        );

        // Cycling the sidebar preference on Inbox must not resurrect an unmounted rename
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
        assert!(view.read(cx).sidebar_state.rename.is_none());
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round6_open_sidebar_rename_cleared_on_cross_surface_transitions(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let s1 = make_session("r6-cs1", AgentKind::Claude, "Alpha", false);
    let s2 = make_session("r6-cs2", AgentKind::Codex, "Beta", false);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            // Keep Favorites non-empty so the Inbox bar has a second visible split to cycle
            let k1 = v.session_key_for(&s1);
            v.sidebar_state.workspace_store.toggle_favorite(&k1);
            v.selection.selected_session = Some(s1.clone());
            v.sidebar_state.mode = SidebarMode::Open;
            v.settings.sidebar_mode = SidebarMode::Open;
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Chat (Open sidebar): F2 starts sidebar rename, then Alt+I switches to Inbox
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_some());
        assert!(view.read(cx).is_sidebar_rename_mounted());

        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Alt+I from Chat with Open sidebar must clear sidebar_state.rename"
        );

        // Inbox j/k/Tab/F2 must work immediately (not deadlocked!)
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must navigate Inbox immediately after Alt+I during Open-sidebar rename"
        );
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);

        let split_before = view.read(cx).inbox_state.active_split.clone();
        window.press("tab", cx);
        window.render_frame(cx);
        assert_ne!(
            view.read(cx).inbox_state.active_split,
            split_before,
            "Tab must cycle Inbox splits immediately after Alt+I"
        );
        window.press("shift-tab", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.active_split, split_before);

        window.press("f2", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).inbox_state.rename.is_some(),
            "F2 on Inbox must start Inbox rename immediately after Alt+I"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.rename.is_none());
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);

        // Return to Chat via Escape
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);

        // 2. Chat (Open sidebar): F2 + new_workspace_draft -> Ctrl+Shift+I switches to Inbox & clears both
        window.press("f2", cx);
        view.update(cx, |v, cx| {
            v.sidebar_state.new_workspace_draft = Some("ScratchWS".into());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_some());
        assert!(view.read(cx).sidebar_state.new_workspace_draft.is_some());

        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+Shift+I must clear sidebar_state.rename on cross-surface transition"
        );
        assert!(
            view.read(cx).sidebar_state.new_workspace_draft.is_none(),
            "Ctrl+Shift+I must clear sidebar_state.new_workspace_draft on cross-surface transition"
        );
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 1);

        // Return to Chat via Ctrl+Shift+I
        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);

        // 3. Chat (Open sidebar): F2 -> Ctrl+, switches to Settings & clears rename; single Esc returns to Chat
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_some());

        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+, must clear sidebar_state.rename on cross-surface transition"
        );

        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).main_surface,
            MainSurface::Chat,
            "Single Esc on Settings must return directly to Chat"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round6_sidebar_rename_cleared_on_session_switch_delete_and_visibility_changes(
    cx: &mut TestAppContext,
) {
    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);

    let mut s1 = make_session("r6-sb1", AgentKind::Claude, "Alpha", false);
    s1.updated_at_ms = 20_000;
    let mut s2 = make_session("r6-sb2", AgentKind::Codex, "Beta", false);
    s2.updated_at_ms = 10_000;

    cx.update_window(handle1, |_, window, cx| {
        let (tx, _rx) = mpsc::unbounded_channel();
        view1.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        view1.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.sidebar_state.mode = SidebarMode::Collapsed;
            v.settings.sidebar_mode = SidebarMode::Collapsed;
            v.sync_sessions_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);
        let k1 = view1.read(cx).session_key_for(&s1);
        let k2 = view1.read(cx).session_key_for(&s2);

        // --- Trace A1: Collapsed sidebar F2 -> Ctrl+2 switches to s2, clearing rename ---
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view1.read(cx).sidebar_state.rename.is_some());
        assert!(view1.read(cx).is_sidebar_rename_mounted());

        window.press("ctrl-2", cx);
        window.render_frame(cx);
        assert_eq!(
            view1
                .read(cx)
                .selection
                .selected_session
                .as_ref()
                .map(|s| s.id.as_str()),
            Some("r6-sb2")
        );
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+2 session switch must clear Collapsed-sidebar top-pill rename"
        );
        assert!(!view1.read(cx).is_sidebar_rename_mounted());

        // Typing + Enter after Ctrl+2 must NOT silently rename s1 or s2
        for ch in ["x", "y", "enter"] {
            window.press(ch, cx);
        }
        window.render_frame(cx);
        assert_eq!(
            view1
                .read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k1, "Alpha"),
            "Alpha",
            "Typing + Enter after Ctrl+2 must NOT silently rename s1"
        );
        assert_eq!(
            view1
                .read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k2, "Beta"),
            "Beta"
        );

        // --- Trace A2: Hidden sidebar F2 on sole session -> Ctrl+Shift+W deletes & clears rename ---
        view1.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.sidebar_state.mode = SidebarMode::Hidden;
            v.settings.sidebar_mode = SidebarMode::Hidden;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view1.read(cx).sidebar_state.rename.is_some());

        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        assert!(
            view1
                .read(cx)
                .connection
                .sessions
                .iter()
                .all(|s| s.archived)
        );
        assert!(view1.read(cx).selection.selected_session.is_none());
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "Deleting sole session via Ctrl+Shift+W must clear top-pill rename"
        );
        for ch in ["z", "enter"] {
            window.press(ch, cx);
        }
        window.render_frame(cx);
        assert_eq!(
            view1
                .read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k1, "Alpha"),
            "Alpha"
        );

        // --- Trace B: Open sidebar visibility mutations clear sidebar_state.rename ---
        view1.update(cx, |v, cx| {
            let _ = v
                .sidebar_state
                .workspace_store
                .create_workspace("Second WS", None);
            v.sidebar_state.workspace_store.move_to_inbox(&k1);
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.sidebar_state.mode = SidebarMode::Open;
            v.settings.sidebar_mode = SidebarMode::Open;
            v.sidebar_state.workspace_store.toggle_group_for_session(
                &k1,
                multibot_core::workspaces::DEFAULT_WORKSPACE_ID,
                None,
                "Group One",
            );
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);

        // B1. Ctrl+Shift+U (ToggleUnreadOnly) clears Open-sidebar rename & keeps F2/Alt+J alive
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view1.read(cx).sidebar_state.rename.is_some());
        window.press("ctrl-shift-u", cx);
        window.render_frame(cx);
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+Shift+U must clear Open-sidebar rename"
        );
        let ws_before = view1.read(cx).sidebar_state.active_workspace_id.clone();
        window.press("alt-j", cx);
        window.render_frame(cx);
        assert_ne!(
            view1.read(cx).sidebar_state.active_workspace_id,
            ws_before,
            "Alt+J must remain alive after Ctrl+Shift+U clears rename"
        );
        // Restore workspace + unread_only=false
        window.press("alt-k", cx);
        window.press("ctrl-shift-u", cx);
        window.render_frame(cx);

        // B2. Alt+1 (All workspace switch) clears Open-sidebar rename
        window.press("alt-2", cx);
        window.render_frame(cx);
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view1.read(cx).sidebar_state.rename.is_some());
        window.press("alt-1", cx);
        window.render_frame(cx);
        assert_eq!(
            view1.read(cx).sidebar_state.active_workspace_id,
            multibot_core::workspaces::ALL_WORKSPACES_ID
        );
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "Alt+1 workspace switch must clear Open-sidebar rename"
        );
        // Pressing F2 while s1 is hidden in Starred workspace must NOT start an unmounted rename
        view1.update(cx, |v, cx| {
            v.switch_to_workspace_and_select(
                multibot_core::workspaces::STARRED_WORKSPACE_ID.to_string(),
                WorkspaceView::All,
                cx,
            );
        });
        window.render_frame(cx);
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "F2 must NOT start an unmounted rename when active session is not in Starred"
        );
        // Return to default workspace via Alt+2
        window.press("alt-2", cx);
        window.render_frame(cx);

        // B3. Ctrl+G (collapse active group) clears Open-sidebar rename & keeps Alt+J alive
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view1.read(cx).sidebar_state.rename.is_some());
        window.press("ctrl-g", cx);
        window.render_frame(cx);
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+G group collapse must clear Open-sidebar rename"
        );
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "F2 must NOT start an unmounted rename while active session's group is collapsed"
        );
        // Expand group again
        window.press("ctrl-g", cx);
        window.render_frame(cx);

        // B4. DeleteSession (Ctrl+Shift+W) clears Open-sidebar rename & F2 on remaining s2 works
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view1.read(cx).sidebar_state.rename.is_some());
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+Shift+W must clear Open-sidebar rename"
        );
        assert_eq!(
            view1
                .read(cx)
                .selection
                .selected_session
                .as_ref()
                .map(|s| s.id.as_str()),
            Some("r6-sb2")
        );
        window.press("f2", cx);
        window.render_frame(cx);
        assert_eq!(
            view1
                .read(cx)
                .sidebar_state
                .rename
                .as_ref()
                .map(|r| r.session_key.as_str()),
            Some(k2.as_str()),
            "F2 on remaining session s2 must work immediately after DeleteSession"
        );
    })
    .unwrap();

    // B5. Multi-window sync: Window 2 deletes s2 -> Window 1's active rename for s2 is cleared
    cx.update_window(handle2, |_, window, cx| {
        view2.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            v.connection.sessions.clear();
            v.sync_sessions_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle1, |_, window, cx| {
        view1.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
        });
        window.render_frame(cx);
        assert!(
            view1.read(cx).sidebar_state.rename.is_none(),
            "Multi-window sync removing renamed session must clear sidebar_state.rename"
        );
        assert!(!view1.read(cx).is_sidebar_rename_mounted());
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round6_inbox_rename_cleared_on_filter_split_changes_and_palette_empty_inbox_safe(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let mut s1 = make_session("r6-in1", AgentKind::Claude, "Claude Alpha", false);
    s1.updated_at_ms = 30_000;
    let mut s2 = make_session("r6-in2", AgentKind::Codex, "Codex Beta", false);
    s2.updated_at_ms = 20_000;
    let mut s3 = make_session("r6-in3", AgentKind::Codex, "Codex Gamma", false);
    s3.updated_at_ms = 10_000;

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone(), s3.clone()];
            v.selection.selected_session = Some(s1.clone());
            cx.notify();
        });
        window.render_frame(cx);
        let k1 = view.read(cx).session_key_for(&s1);
        let k2 = view.read(cx).session_key_for(&s2);
        // Keep Favorites non-empty so its split pill is visible and clickable
        // (0-count splits are hidden from the Inbox split bar)
        view.update(cx, |v, cx| {
            v.sidebar_state.workspace_store.toggle_favorite(&k1);
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Enter Inbox, start F2 rename on Claude Alpha, then click a workspace split
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.press("f2", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .inbox_state
                .rename
                .as_ref()
                .map(|r| r.session_key.as_str()),
            Some(k1.as_str())
        );

        window.click("inbox-tab-all", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).inbox_state.rename.is_none(),
            "Clicking #inbox-tab-all must clear inbox_state.rename"
        );

        // j/k/Enter must navigate & open Inbox rows, NOT blindly rename the hidden session!
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must navigate Inbox rows immediately"
        );
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert_eq!(
            view.read(cx).selection.selected_session.as_ref().map(|s| s.id.as_str()),
            Some("r6-in1"),
            "Enter must open the selected Inbox row r6-in1"
        );
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .effective_title(&k1, "Claude Alpha"),
            "Claude Alpha",
            "Hidden sessions must NOT be silently renamed by j/k/Enter"
        );

        // 2. Inbox F2 -> Ctrl+Shift+U clears inbox_state.rename
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.rename.is_some());
        window.press("ctrl-shift-u", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).inbox_state.rename.is_none(),
            "Ctrl+Shift+U must clear inbox_state.rename"
        );
        window.press("ctrl-shift-u", cx);
        window.render_frame(cx);
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.rename.is_some());

        // 3. Inbox F2 -> click #inbox-split-favorites clears inbox_state.rename
        window.click("inbox-split-favorites", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).inbox_state.rename.is_none(),
            "Clicking #inbox-split-favorites must clear inbox_state.rename"
        );

        // 4. Empty/filtered Inbox (filter matches no session) + Collapsed sidebar:
        //    Ctrl+K -> Rename session must NOT open an unmounted inbox_state.rename or sidebar_state.rename!
        view.update(cx, |v, cx| {
            v.inbox_state.filter_query = "zzz-no-such-session".into();
            v.set_sidebar_mode_synced(SidebarMode::Collapsed, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).compute_inbox_rows(now_unix_ms()).is_empty());

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("rename session", window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(
            view.read(cx).inbox_state.rename.is_none(),
            "Ctrl+K -> Rename session on empty Inbox must NOT open an unmounted inbox_state.rename"
        );
        assert!(
            view.read(cx).sidebar_state.rename.is_none(),
            "Ctrl+K -> Rename session on empty Inbox with Collapsed sidebar must NOT open an unmounted sidebar_state.rename"
        );

        // 6. Explicit tab-context pal-cmd-rename for s2 while on empty Favorites Inbox (Collapsed sidebar):
        //    must NOT silently rename a wrong row or open unmounted Inbox rename; switches to Chat
        //    for s2 and visibly mounts top-pill rename for s2!
        view.update(cx, |v, cx| {
            v.open_palette_tab_context(k2.clone(), window, cx);
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("rename session", window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert_eq!(
            view.read(cx).selection.selected_session.as_ref().map(|s| s.id.as_str()),
            Some("r6-in2")
        );
        assert_eq!(
            view.read(cx)
                .sidebar_state
                .rename
                .as_ref()
                .map(|r| r.session_key.as_str()),
            Some(k2.as_str())
        );
        assert!(view.read(cx).is_sidebar_rename_mounted());
        assert!(view.read(cx).inbox_state.rename.is_none());

        // And on non-empty Inbox (All split, row 0 = s1), explicit tab-context rename for s2
        // renames s2 (NOT row 0 s1) inside Inbox with mounted & focused input!
        view.update(cx, |v, _| v.inbox_state.filter_query.clear());
        window.press("escape", cx);
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        view.update(cx, |v, cx| {
            v.open_palette_tab_context(k2.clone(), window, cx);
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("rename session", window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert_eq!(
            view.read(cx)
                .inbox_state
                .rename
                .as_ref()
                .map(|r| r.session_key.as_str()),
            Some(k2.as_str()),
            "Tab-context pal-cmd-rename for s2 on Inbox must rename s2, not row 0 s1"
        );
        assert!(view.read(cx).is_inbox_rename_mounted());
    })
    .unwrap();
}
