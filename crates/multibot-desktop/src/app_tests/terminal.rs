use super::*;

#[gpui_kit::test]
fn terminal_pane_stays_closed_and_spawns_no_process_until_alt_c(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Hard Invariant #4: closed pane owns no PTY, no child and no layout node.
        assert_eq!(view.read(cx).terminal.live_process_count(), 0);
        assert!(view.read(cx).terminal.session.is_none());
        assert!(!view.read(cx).terminal.is_open());
        assert!(window.try_find("terminal-pane").is_none());
        assert!(window.try_find("terminal-grid").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn alt_c_opens_terminal_pane_and_renders_output_in_obsidian_theme(cx: &mut TestAppContext) {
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
        assert_eq!(view.read(cx).terminal.live_process_count(), 1);
        assert!(view.read(cx).terminal.is_open());
        assert!(window.try_find("terminal-pane").is_some());
        assert!(window.try_find("terminal-header").is_some());
        assert!(window.try_find("terminal-grid").is_some());
        for control in ["terminal-clear", "terminal-reconnect", "terminal-close"] {
            assert!(window.try_find(control).is_some(), "missing {control}");
        }
        // The grid advertises its text, proving real PTY output reached the emulator.
        let value = wait_for_terminal_output(window, cx, &view, "mbru-6-terminal-ready");
        assert!(
            value.contains("mbru-6-terminal-ready"),
            "terminal grid must render PTY output, got: {value:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn pressing_alt_c_again_closes_and_cleans_up_the_terminal_pane(cx: &mut TestAppContext) {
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
        assert_eq!(view.read(cx).terminal.live_process_count(), 1);

        window.press("alt-c", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.live_process_count(), 0);
        assert!(view.read(cx).terminal.session.is_none());
        assert!(view.read(cx).terminal.screen.is_none());
        assert!(view.read(cx).terminal.wake_task.is_none());
        assert!(window.try_find("terminal-pane").is_none());
        assert!(window.try_find("terminal-grid").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_palette_offers_toggle_terminal_with_alt_c(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);

        let catalog = view.read(cx).build_palette_command_catalog(now_unix_ms());
        let entry = catalog
            .iter()
            .find(|c| c.id == "pal-cmd-toggle-terminal")
            .expect("Ctrl+K must offer 'Toggle Terminal'");
        assert_eq!(entry.label, "Toggle Terminal");
        assert_eq!(entry.chord, "Alt+C");

        // Running the palette row toggles exactly like the chord does.
        view.update(cx, |v, _cx| {
            v.terminal.command_override = Some(stub_terminal_command());
        });
        view.update(cx, |v, cx| {
            v.execute_palette_row(
                PaletteRow::Command {
                    id: "pal-cmd-toggle-terminal".into(),
                    label: "Toggle Terminal".into(),
                    chord: "Alt+C".into(),
                    category: PaletteCategory::SidebarAndTabs,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                },
                now_unix_ms(),
                Some(window),
                cx,
            );
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.live_process_count(), 1);
        assert!(window.try_find("terminal-pane").is_some());

        // And closes it again through the same entry.
        view.update(cx, |v, cx| {
            v.execute_palette_row(
                PaletteRow::Command {
                    id: "pal-cmd-toggle-terminal".into(),
                    label: "Toggle Terminal".into(),
                    chord: "Alt+C".into(),
                    category: PaletteCategory::SidebarAndTabs,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                },
                now_unix_ms(),
                Some(window),
                cx,
            );
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.live_process_count(), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_keeps_focus_after_opening_and_takes_it_back_on_click(cx: &mut TestAppContext) {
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
        let terminal = view.read(cx).terminal.focus_handle.clone();
        let terminal = terminal.expect("terminal must own a focus handle");
        assert!(terminal.is_focused(window), "Alt+C must focus the terminal");

        // A new chat message changes the layout but must not take the keyboard away.
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "terminal-focus".into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        assert!(terminal.is_focused(window), "a message stole the focus");

        let composer = view.read(cx).inputs.prompt_input.clone();
        composer.update(cx, |input, cx| input.focus(window, cx));
        window.render_frame(cx);
        assert!(!terminal.is_focused(window));
        window.click("terminal-grid", cx);
        window.render_frame(cx);
        assert!(terminal.is_focused(window), "a click must focus the grid");
    })
    .unwrap();
}
