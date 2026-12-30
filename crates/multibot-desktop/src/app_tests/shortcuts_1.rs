use super::*;

#[gpui_kit::test]
fn daily_driver_shortcuts_search_filters_and_never_changes_the_draft(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("search-shortcuts", AgentKind::Claude, "Shortcuts", false);
            v.select_session(session, cx);
            v.apply_pending_draft(window, cx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("unsent draft", window, cx));
        });
        window.render_frame(cx);
        for open_from_palette in [false, true] {
            if open_from_palette {
                window.press("ctrl-k", cx);
                window.input("Show Keyboard Shortcuts", cx);
                window.press("enter", cx);
            } else {
                window.press("f1", cx);
            }
            window.render_frame(cx);
            let input = view.read(cx).inputs.shortcuts_search_input.clone();
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(input.read(cx).value(), "");
            for spec in multibot_keys::SHORTCUTS {
                assert!(
                    window.try_find(format!("shortcut-{}", spec.id)).is_some(),
                    "{}",
                    spec.id
                );
            }
            for query in [
                "workspace",
                "CTRL+SHIFT+W",
                "ctrl-shift-w",
                "workspace switch",
                "no-such-shortcut",
            ] {
                window.press("ctrl-a", cx);
                window.input(query, cx);
                window.render_frame(cx);
                let tokens: Vec<_> = query
                    .to_lowercase()
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                for spec in multibot_keys::SHORTCUTS {
                    let searchable = format!(
                        "{} {} {} {}",
                        spec.description,
                        spec.category.label(),
                        spec.display,
                        spec.gpui_key
                    )
                    .to_lowercase();
                    let expected = tokens.iter().all(|t| searchable.contains(t));
                    assert_eq!(
                        window.try_find(format!("shortcut-{}", spec.id)).is_some(),
                        expected,
                        "{query}: {}",
                        spec.id
                    );
                }
            }
            assert!(window.find("shortcuts-empty").visible());
            window.press("ctrl-a", cx);
            window.press("backspace", cx);
            window.render_frame(cx);
            assert!(window.try_find("shortcuts-empty").is_none());
            for spec in multibot_keys::SHORTCUTS {
                assert!(window.try_find(format!("shortcut-{}", spec.id)).is_some());
            }
            window.input("workspace", cx);
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_modal, ActiveModal::None);
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value(),
                "unsent draft"
            );
            assert!(
                view.read(cx)
                    .inputs
                    .prompt_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        }
        window.press("f1", cx);
        window.input("workspace", cx);
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn wave1_clean_chrome_keeps_status_and_keyboard_entry_points(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for id in [
            "sidebar-hosts-header",
            "connect-local",
            "import-zigshel-sidebar",
            "open-palette-btn",
            "new-window",
            "sidebar-inbox-btn",
            "toggle-sidebar-btn",
            "toggle-settings",
            "toggle-shortcuts",
        ] {
            assert!(
                window.try_find(id).is_none(),
                "Removed chrome still visible: {id}"
            );
        }
        for id in [
            "workspace-switcher",
            "gpu-status-card",
            "header-title-pill",
            "toggle-inbox",
            "chat-menu",
            "attach-file-btn",
            "prompt-input",
            "composer-voice",
            "send-prompt",
        ] {
            assert!(
                window.try_find(id).is_some(),
                "Missing minimal control: {id}"
            );
        }
        window.click("gpu-status-card", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Changelog);
        assert!(window.try_find("changelog-modal").is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
    })
    .unwrap();
}

#[gpui_kit::test]
fn wave1_settings_console_tabs_hosts_and_canonical_shortcuts(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.settings.ssh_hosts.push(multibot_core::SshHostConfig {
                name: "Saved VPS".into(),
                hostname: "example.invalid".into(),
                user: "user".into(),
                port: 22,
                identity_file: None,
            });
        });
        window.render_frame(cx);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-console").is_some());
        assert!(window.try_find("settings-nav").is_some());
        assert!(window.try_find("settings-content").is_some());
        assert_eq!(
            view.read(cx).settings_tab,
            crate::settings::SettingsTab::General
        );
        assert!(window.try_find("composer-send-help").is_some());
        for (tab, control) in [
            ("settings-tab-hosts", "connect-local"),
            ("settings-tab-gpu", "gpu-mode-auto"),
            ("settings-tab-shortcuts", "settings-shortcut-0"),
            ("settings-tab-updates", "settings-version-label"),
            ("settings-tab-workspaces", "settings-new-workspace"),
        ] {
            window.click(tab, cx);
            window.render_frame(cx);
            assert!(window.try_find(control).is_some(), "Missing {control}");
            if tab == "settings-tab-hosts" {
                assert!(window.try_find("host-0").is_some());
                assert!(window.try_find("import-zigshel").is_none());
                assert!(window.try_find("add-host").is_some());
            }
        }
        window.click("settings-tab-shortcuts", cx);
        window.render_frame(cx);
        for index in 0..multibot_keys::SHORTCUTS.len() {
            // Scrolled-off rows still exist in this non-virtualized reference.
            assert!(
                window
                    .try_find(gpui_kit::SharedString::from(format!(
                        "settings-shortcut-{index}"
                    )))
                    .is_some()
            );
        }
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
    })
    .unwrap();
}

#[gpui_kit::test]
fn alt_c_closes_the_pane_even_while_the_grid_has_focus(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, _cx| {
            v.terminal.command_override = Some(stub_terminal_command());
        });
        window.press("alt-c", cx);
        window.render_frame(cx);
        let focus_handle = view.read(cx).terminal.focus_handle.clone();
        let focus_handle = focus_handle.expect("terminal must own a focus handle");
        window.focus(&focus_handle, cx);
        window.render_frame(cx);
        assert!(focus_handle.is_focused(window));
        window.press("alt-c", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.live_process_count(), 0);
        assert!(window.try_find("terminal-pane").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn wave1_palette_keeps_removed_actions_discoverable(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let catalog = view.read(cx).build_palette_command_catalog(now_unix_ms());
        for id in [
            "pal-cmd-settings",
            "pal-cmd-hosts",
            "pal-cmd-sidebar",
            "pal-cmd-inbox",
            "pal-cmd-shortcuts",
            "pal-cmd-spawn-claude",
            "pal-cmd-spawn-antigravity",
            "pal-cmd-spawn-codex",
            "pal-cmd-window",
        ] {
            assert!(catalog.iter().any(|c| c.id == id), "Missing command: {id}");
        }
        assert!(!catalog.iter().any(|c| c.id == "pal-cmd-import"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn m6_keyboard_actions_and_palette_m5_commands_work_end_to_end(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let s1 = make_session("s1", AgentKind::Claude, "Alpha", false);
        let s2 = make_session("s2", AgentKind::Codex, "Beta", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.history.messages = vec![ChatMessage {
                id: "m1".into(),
                role: MessageRole::Assistant,
                text: "```rust\nfn main() {}\n```\n\n| ColA | ColB |\n| --- | --- |\n| 1 | 2 |"
                    .into(),
                blocks: vec![MessageBlock::ToolUse {
                    call_id: "c1".into(),
                    name: "Bash".into(),
                    summary: "cargo test".into(),
                    detail: "cargo test".into(),
                    status: ToolStatus::Completed,
                    diff: None,
                    output: Some("ok".into()),
                }],
                todos: vec![TodoItem {
                    content: "Ship M6".into(),
                    status: TodoStatus::InProgress,
                }],
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Ctrl+Shift+B cycles 3-state sidebar AND keeps settings.sidebar_mode in sync
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Open);
        assert_eq!(view.read(cx).settings.sidebar_mode, SidebarMode::Open);
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
        assert_eq!(view.read(cx).settings.sidebar_mode, SidebarMode::Collapsed);
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Hidden);
        assert_eq!(view.read(cx).settings.sidebar_mode, SidebarMode::Hidden);
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Open);
        assert_eq!(view.read(cx).settings.sidebar_mode, SidebarMode::Open);

        // 2. ToggleFavorite (Alt+S), JumpWorkspace1 (All), PrevWorkspace/NextWorkspace, WorkspaceView*
        window.press("alt-s", cx);
        window.render_frame(cx);
        let s1_key = view.read(cx).session_key_for(&s1);
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .is_favorite(&s1_key)
        );
        window.press("alt-1", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_id,
            multibot_core::workspaces::ALL_WORKSPACES_ID
        );
        window.press("alt-right", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_id,
            multibot_core::workspaces::STARRED_WORKSPACE_ID
        );
        window.press("alt-right", cx);
        window.press("alt-shift-2", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_view,
            WorkspaceView::Frequent
        );
        window.press("alt-shift-3", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_view,
            WorkspaceView::Favorites
        );
        window.press("alt-shift-1", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.active_workspace_view,
            WorkspaceView::All
        );

        // 3. ToggleUnreadOnly (Ctrl+Shift+U)
        window.press("ctrl-shift-u", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.unread_only);
        window.press("ctrl-shift-u", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).sidebar_state.unread_only);

        // 4. FontZoomIn / FontZoomOut / FontZoomReset clamped to 10..=28pt
        for _ in 0..20 {
            window.press("ctrl-=", cx);
        }
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.font_size_pt, MAX_CHAT_FONT_SIZE_PT);
        assert_eq!(
            view.read(cx).settings.chat_font_size_pt,
            MAX_CHAT_FONT_SIZE_PT
        );
        for _ in 0..30 {
            window.press("ctrl--", cx);
        }
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.font_size_pt, MIN_CHAT_FONT_SIZE_PT);
        assert_eq!(
            view.read(cx).settings.chat_font_size_pt,
            MIN_CHAT_FONT_SIZE_PT
        );
        window.press("ctrl-0", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.font_size_pt,
            multibot_core::settings::DEFAULT_CHAT_FONT_SIZE_PT
        );

        // 5. FindInChat (Ctrl+F) & BrowseCommands (Ctrl+/)
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.find_open);
        assert!(view.read(cx).slash_picker_state.is_open());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).slash_picker_state.is_open());

        // 6. Palette M5 commands: copy code, expand table, toggle tools, toggle todos
        let now = now_unix_ms();
        let mk_cmd = |id: &str, label: &str, chord: &str| PaletteRow::Command {
            id: id.into(),
            label: label.into(),
            chord: chord.into(),
            category: PaletteCategory::ChatView,
            destructive: false,
            match_rank: 0,
            frecency: 0,
        };
        view.update(cx, |v, cx| {
            v.execute_palette_row(
                mk_cmd("pal-cmd-expand-table", "Expand Table", ""),
                now,
                Some(window),
                cx,
            );
        });
        window.render_frame(cx);
        assert!(view.read(cx).table_modal_state.is_open());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).table_modal_state.is_open());

        view.update(cx, |v, cx| {
            v.execute_palette_row(
                mk_cmd("pal-cmd-toggle-todos", "Toggle Todo List", ""),
                now,
                Some(window),
                cx,
            );
            v.execute_palette_row(
                mk_cmd(
                    "pal-cmd-toggle-tools",
                    "Chat: Show / hide tool call details",
                    "",
                ),
                now,
                Some(window),
                cx,
            );
            v.execute_palette_row(
                mk_cmd(
                    "pal-cmd-copy-code",
                    "Copy Latest Code Block",
                    "Ctrl+Shift+D",
                ),
                now,
                Some(window),
                cx,
            );
        });
        assert!(
            view.read(cx)
                .chat_state
                .todo_drawer_open
                .get("s1")
                .copied()
                .unwrap_or(false)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn close_overlay_respects_exact_z_order_and_interrupts_working_agent(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();

    cx.update_window(handle, |_, window, cx| {
        let working_sess = make_session("w1", AgentKind::Claude, "Working", true);
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(req_tx);
            v.connection.sessions = vec![working_sess.clone()];
            v.selection.selected_session = Some(working_sess);
            v.history.messages = vec![ChatMessage {
                id: "m1".into(),
                role: MessageRole::Assistant,
                text: "| A | B |\n| --- | --- |\n| 1 | 2 |".into(),
                ..Default::default()
            }];
            v.main_surface = MainSurface::Inbox;
            v.chat_state.reply_quote = Some(crate::chat_view::ReplyQuote {
                message_id: "m1".into(),
                preview: "quote".into(),
                full_text: "quote".into(),
            });
            v.chat_state.find_open = true;
            v.slash_picker_state.open_browser(AgentKind::Claude, "", 0);
            v.active_modal = ActiveModal::Shortcuts;
            v.expand_best_table(cx);
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Table modal closes first
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).table_modal_state.is_open());
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);

        // 2. Active modal closes next while Inbox stays mounted
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        // Unmounted Chat overlays must NOT have been touched yet
        assert!(view.read(cx).slash_picker_state.is_open());

        // 3. On Inbox, Esc returns to Chat immediately instead of swallowing Esc on unmounted Chat overlays
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert!(view.read(cx).chat_state.find_open);
        assert!(view.read(cx).chat_state.reply_quote.is_some());

        // 4. Back on Chat, Slash picker closes before Find
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).slash_picker_state.is_open());
        assert!(view.read(cx).chat_state.find_open);

        // 5. Find closes before reply quote
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.find_open);
        assert!(view.read(cx).chat_state.reply_quote.is_some());

        // 6. Reply quote closes before interrupting working agent
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.reply_quote.is_none());
        assert!(req_rx.try_recv().is_err());

        // 7. Esc in Chat on working agent sends InterruptSession
        window.press("escape", cx);
        window.render_frame(cx);
        match req_rx.try_recv().expect("expected InterruptSession") {
            ClientRequest::InterruptSession { session_id, agent } => {
                assert_eq!(session_id, "w1");
                assert_eq!(agent, AgentKind::Claude);
            }
            other => panic!("unexpected request: {other:?}"),
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_slash_from_root_focuses_prompt_input_so_down_enter_and_tab_work(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let sess = SessionSummary {
        id: "slash-browse-1".into(),
        agent: AgentKind::Claude,
        title: "Slash Browse".into(),
        ..Default::default()
    };

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.select_session(sess.clone(), cx);
            window.focus(&v.focus.root_focus_handle, cx);
            cx.notify();
        });
        window.render_frame(cx);

        // Press Ctrl+/ while focus is on root_focus_handle (NOT prompt_input)
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).slash_picker_state.is_open(),
            "Ctrl+/ must open slash command browser"
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "Ctrl+/ must focus prompt_input so arrow/Enter/Tab keys work immediately"
        );
        assert_eq!(view.read(cx).slash_picker_state.selected, 0);

        // Press Down to select second command, then Enter to insert it
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).slash_picker_state.selected,
            1,
            "Down must advance slash browser selection immediately after Ctrl+/"
        );
        let expected_second = {
            let st = &view.read(cx).slash_picker_state;
            st.filtered
                .get(st.selected)
                .map(|item| item.name.clone())
                .expect("expected second slash command item")
        };

        window.press("enter", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).slash_picker_state.is_open());
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .contains(&expected_second),
            "Enter must insert the selected slash command ({expected_second:?}), got {:?}",
            view.read(cx).inputs.prompt_input.read(cx).value()
        );

        // Also verify Ctrl+F -> Ctrl+/ -> Tab inserts the first command cleanly
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        });
        window.render_frame(cx);
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);

        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.find_open);
        assert!(view.read(cx).slash_picker_state.is_open());
        let expected_first = {
            let st = &view.read(cx).slash_picker_state;
            st.filtered
                .get(st.selected)
                .map(|item| item.name.clone())
                .expect("expected first slash command item")
        };

        window.press("tab", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).slash_picker_state.is_open());
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .contains(&expected_first),
            "Tab after Ctrl+F -> Ctrl+/ must insert {expected_first:?}, got {:?}",
            view.read(cx).inputs.prompt_input.read(cx).value()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round4_find_bar_tab_focused_buttons_enter_and_space_no_double_fire(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let sess = make_session("s-find-btn", AgentKind::Claude, "Find Buttons", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess);
            v.history.messages = vec![
                ChatMessage {
                    id: "m0".into(),
                    role: MessageRole::Assistant,
                    text: "First needle hit".into(),
                    timestamp_ms: Some(1_700_000_001_000),
                    blocks: Vec::new(),
                    todos: Vec::new(),
                    source_byte_range: None,
                    quoted_message_id: None,
                },
                ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::Assistant,
                    text: "Second needle hit".into(),
                    timestamp_ms: Some(1_700_000_002_000),
                    blocks: Vec::new(),
                    todos: Vec::new(),
                    source_byte_range: None,
                    quoted_message_id: None,
                },
                ChatMessage {
                    id: "m2".into(),
                    role: MessageRole::Assistant,
                    text: "Third needle hit".into(),
                    timestamp_ms: Some(1_700_000_003_000),
                    blocks: Vec::new(),
                    todos: Vec::new(),
                    source_byte_range: None,
                    quoted_message_id: None,
                },
            ];
            window.focus(&v.focus.root_focus_handle, cx);
            cx.notify();
        });
        window.render_frame(cx);

        // Open Find with Ctrl+F and type "needle" via real keypresses
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        for key in ["n", "e", "e", "d", "l", "e"] {
            window.press(key, cx);
            window.render_frame(cx);
        }
        assert_eq!(view.read(cx).chat_state.find_query, "needle");
        assert_eq!(view.read(cx).chat_state.find_matches, vec![0, 1, 2]);
        assert_eq!(view.read(cx).chat_state.find_current, 0);

        // Focus #chat-panel-root, then Tab 3 times to land on `chat-find-prev`
        // (2 top-bar buttons precede the 3 find-bar buttons: prev, next, close).
        view.update(cx, |v, cx| {
            if let Some(fh) = v.chat_state.focus_handle.clone() {
                window.focus(&fh, cx);
            }
        });
        window.render_frame(cx);
        for _ in 0..3 {
            window.press("tab", cx);
            window.render_frame(cx);
        }
        assert!(
            !view.read_with(cx, |v, cx| v.is_focused_on_mounted_known_handle(window, cx)),
            "3rd Tab from chat-panel must focus chat-find-prev Button"
        );

        // Enter on `chat-find-prev` must step backward by exactly 1 (0 -> 2), NOT net 0!
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_current,
            2,
            "Enter on Tab-focused chat-find-prev must step -1 (0 -> 2)"
        );
        assert_eq!(view.read(cx).chat_state.find_query, "needle");

        // Space on `chat-find-prev` must step backward by exactly 1 (2 -> 1) WITHOUT appending " "!
        window.press("space", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_query,
            "needle",
            "Space on Tab-focused Find button must NOT corrupt find_query"
        );
        assert_eq!(
            view.read(cx).chat_state.find_current,
            1,
            "Space on Tab-focused chat-find-prev must step -1 (2 -> 1)"
        );

        // Tab 1 more time onto `chat-find-next`
        window.press("tab", cx);
        window.render_frame(cx);
        assert!(
            !view.read_with(cx, |v, cx| v.is_focused_on_mounted_known_handle(window, cx)),
            "6th Tab from chat-panel must focus chat-find-next Button"
        );

        // Enter on `chat-find-next` must step forward by exactly 1 (1 -> 2), NOT +2!
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_current,
            2,
            "Enter on Tab-focused chat-find-next must step +1 (1 -> 2), not +2"
        );
        assert_eq!(view.read(cx).chat_state.find_query, "needle");

        // Space on `chat-find-next` must step forward by exactly 1 (2 -> 0) WITHOUT appending " "!
        window.press("space", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_query,
            "needle",
            "Space on Tab-focused chat-find-next must NOT append space to find_query"
        );
        assert_eq!(
            view.read(cx).chat_state.find_current,
            0,
            "Space on Tab-focused chat-find-next must step +1 (2 -> 0)"
        );

        // Tab 1 more time onto `chat-find-close` -> Space closes Find cleanly
        window.press("tab", cx);
        window.render_frame(cx);
        window.press("space", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).chat_state.find_open,
            "Space on Tab-focused chat-find-close must close the Find bar"
        );
        assert!(
            view.read(cx).chat_state.find_query.is_empty(),
            "Closing Find via Space must not leave trailing query characters"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round4_gfm_markdown_pipe_table_expand_click_focuses_modal_and_scrolls(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    for (width, structured) in [(1280.0, false), (390.0, false), (390.0, true)] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(900.0)));
        cx.update_window(handle, |_, window, cx| {
            let mut md_lines = vec![
                "| Metric | Value | Notes |".to_string(),
                "| :-- | :-- | :-- |".to_string(),
            ];
            for i in 1..=25 {
                md_lines.push(format!("| Row {i:02} | {i}00ms | Detail line {i:02} |"));
            }
            let table_md = md_lines.join("\n");
            let expected_hash = crate::chat_view::fnv1a_64(table_md.as_bytes());
            let expand_btn_id = format!("expand-md-table-0-{expected_hash:016x}");

            let sess = make_session("s-gfm-table", AgentKind::Claude, "GFM Table", false);
            view.update(cx, |v, cx| {
                if width < 680.0 {
                    v.set_sidebar_mode_synced(multibot_core::SidebarMode::Hidden, cx);
                }
                v.connection.sessions = vec![sess.clone()];
                v.selection.selected_session = Some(sess);
                v.history.messages = vec![ChatMessage {
                    id: "m-table".into(),
                    role: MessageRole::Assistant,
                    text: table_md.clone(),
                    timestamp_ms: Some(1_700_000_005_000),
                    blocks: if structured {
                        vec![MessageBlock::Text {
                            text: table_md.clone(),
                        }]
                    } else {
                        Vec::new()
                    },
                    todos: Vec::new(),
                    source_byte_range: None,
                    quoted_message_id: None,
                }];
                window.focus(&v.focus.root_focus_handle, cx);
                cx.notify();
            });
            window.render_frame(cx);
            // Scroll chat-scroll to bottom so the below-table `Expand` action row is in view
            view.update(cx, |v, cx| {
                v.chat_state.scroll_handle.scroll_to_bottom();
                cx.notify();
            });
            window.render_frame(cx);

            assert!(
                window.try_find(expand_btn_id.clone()).is_some(),
                "GFM pipe table must render Expand button `{expand_btn_id}`"
            );

            let bubble = window.find("msg-bubble-0").bounds();
            let expand = window.find(expand_btn_id.clone());
            assert!(bubble.size.width <= px(680.0));
            assert!(expand.visible(), "Expand must remain visible at width {width}");
            assert!(expand.bounds().left() >= bubble.left());
            assert!(expand.bounds().right() <= bubble.right());

            // Click the GFM pipe table's Expand button
            window.click(expand_btn_id, cx);
            window.render_frame(cx);

            assert!(
                view.read(cx).table_modal_state.is_open(),
                "Clicking GFM pipe table Expand button must open table_modal_state"
            );
            assert!(
                view.read(cx)
                    .table_modal_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)),
                "Clicking GFM pipe table Expand button must focus table_modal_state.focus_handle"
            );

            // Verify keyboard scrolling works immediately without extra clicks
            let y_before = view.read(cx).table_modal_state.scroll.y;
            window.press("down", cx);
            window.render_frame(cx);
            assert!(
                view.read(cx).table_modal_state.scroll.y > y_before,
                "Pressing Down after clicking GFM pipe table Expand must scroll table_modal_state.scroll.y (before={y_before}, after={})",
                view.read(cx).table_modal_state.scroll.y
            );

            // Escape closes Table Modal cleanly
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).table_modal_state.is_open());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn test_round4_table_modal_dismissed_by_global_surface_and_modal_actions(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let s1 = make_session("s-tm-1", AgentKind::Claude, "Alpha Table", false);
        let s2 = make_session("s-tm-2", AgentKind::Codex, "Beta Table", false);
        let sample_md = (1..=15).fold(
            String::from("| Col A | Col B |\n| --- | --- |\n"),
            |mut acc, i| {
                acc.push_str(&format!("| A{i} | B{i} |\n"));
                acc
            },
        );
        let sample_table = crate::table_modal::parse_table(&sample_md).expect("valid sample table");

        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.selection.selected_session = Some(s1);
            window.focus(&v.focus.root_focus_handle, cx);
            cx.notify();
        });
        window.render_frame(cx);

        let open_and_focus_table = |window: &mut Window, cx: &mut gpui_kit::App| {
            view.update(cx, |v, cx| {
                v.open_table_modal(sample_table.clone(), "Sample Table", cx);
                v.focus_table_modal(window, cx);
            });
            window.render_frame(cx);
            assert!(view.read(cx).table_modal_state.is_open());
            assert!(
                view.read(cx)
                    .table_modal_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window))
            );
        };

        // 1. Alt+I (OpenInbox) closes Table Modal, opens Inbox, and leaves Inbox j-nav interactive
        open_and_focus_table(window, cx);
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).table_modal_state.is_open(),
            "Alt+I (OpenInbox) must close open Table Modal"
        );
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Alt+I must focus inbox-root"
        );
        view.update(cx, |v, cx| {
            v.inbox_state.selected_row = 0;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "Inbox j navigation must work immediately after Alt+I dismisses Table Modal"
        );

        // 2a. Ctrl+Shift+I (ToggleInbox) from Inbox with Table Modal open closes modal and returns to Chat
        open_and_focus_table(window, cx);
        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).table_modal_state.is_open(),
            "Ctrl+Shift+I (ToggleInbox) must close open Table Modal"
        );
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );

        // 2b. Ctrl+Shift+I (ToggleInbox) from Chat with Table Modal open closes modal and opens interactive Inbox
        open_and_focus_table(window, cx);
        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).table_modal_state.is_open(),
            "Ctrl+Shift+I from Chat must close open Table Modal"
        );
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window))
        );
        view.update(cx, |v, cx| {
            v.inbox_state.select_all_split();
            v.inbox_state.selected_row = 0;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "Inbox j navigation must work immediately after Ctrl+Shift+I dismisses Table Modal"
        );

        // 3. Ctrl+, (ToggleSettings) closes Table Modal, opens Settings, and keeps global shortcuts active
        open_and_focus_table(window, cx);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).table_modal_state.is_open(),
            "Ctrl+, (ToggleSettings) must close open Table Modal"
        );
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
        assert!(view.read(cx).focus.settings_focus_handle.is_focused(window));
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work immediately after Ctrl+, dismisses Table Modal"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        // 4. F1 (OpenShortcuts) closes Table Modal, opens Shortcuts on top, and Escape dismisses Shortcuts cleanly
        open_and_focus_table(window, cx);
        window.press("f1", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).table_modal_state.is_open(),
            "F1 (OpenShortcuts) must close open Table Modal"
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        assert!(
            view.read(cx)
                .inputs
                .shortcuts_search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(!view.read(cx).table_modal_state.is_open());
    })
    .unwrap();
}
