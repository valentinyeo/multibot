use super::*;
use crate::terminal_pane::{SessionCliResume, TerminalMode};

const NATIVE_ID: &str = "6a127764-6968-4554-a487-4f3ddafe62bf";

/// Selects one chat whose native CLI id is known, with the PTY stubbed out.
fn select_resumable_chat(
    view: &Entity<MultibotView>,
    agent: AgentKind,
    working: bool,
    cx: &mut App,
) {
    view.update(cx, |v, cx| {
        let mut session = make_session("cli-chat", agent, "CLI chat", working);
        session.native_session_id = Some(NATIVE_ID.into());
        v.connection.sessions = vec![session.clone()];
        v.terminal.command_override = Some(stub_terminal_command());
        v.select_session(session, cx);
    });
}

#[gpui_kit::test]
fn terminal_pane_stays_closed_and_spawns_no_process_until_alt_c(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Hard Invariant #4: closed pane owns no PTY, no child and no layout node.
        assert_eq!(view.read(cx).terminal.live_process_count(), 0);
        assert!(view.read(cx).terminal.active_session().is_none());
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
        assert!(view.read(cx).terminal.active_session().is_none());
        assert!(view.read(cx).terminal.active_screen().is_none());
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

#[gpui_kit::test]
fn active_window_leaves_the_terminal_focused_and_returns_to_the_composer(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert!(window.is_window_active());
        select_resumable_chat(&view, AgentKind::Claude, false, cx);
        window.render_frame(cx);
        let composer = view.read(cx).inputs.prompt_input.read(cx).focus_handle(cx);
        assert!(composer.is_focused(window));

        window.press("alt-c", cx);
        window.render_frame(cx);
        let terminal = view.read(cx).terminal.focus_handle.clone().unwrap();
        assert!(terminal.is_focused(window), "the composer stole the focus");

        window.press("alt-c", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).terminal.is_open());
        assert!(composer.is_focused(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_docks_on_the_right_at_full_height(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.simulate_window_resize(handle, gpui_kit::size(px(1920.0), px(1080.0)));
    cx.update_window(handle, |_, window, cx| {
        select_resumable_chat(&view, AgentKind::Claude, false, cx);
        window.render_frame(cx);
        let alone = window.find("chat-column").bounds();
        window.press("alt-c", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let chat = window.find("chat-column").bounds();
        let pane = window.find("terminal-pane").bounds();
        let close = |a: gpui_kit::Pixels, b: gpui_kit::Pixels| f32::from(a - b).abs() <= 1.0;
        assert!(close(chat.right(), pane.left()), "{chat:?} {pane:?}");
        assert!(close(pane.right(), alone.right()), "{alone:?} {pane:?}");
        assert!(close(pane.top(), alone.top()), "{alone:?} {pane:?}");
        assert!(close(pane.size.height, alone.size.height), "{pane:?}");
        assert!(pane.size.width >= px(360.0));
        assert!(
            chat.size.width > pane.size.width,
            "the chat keeps the larger half"
        );
        assert!(view.read(cx).terminal.size.rows >= 40);

        // The Computer View takes its own column and never covers the terminal.
        view.update(cx, |v, cx| v.toggle_computer_view(window, cx));
        window.render_frame(cx);
        let pane = window.find("terminal-pane").bounds();
        assert!(pane.right() <= window.find("computer-pane").bounds().left() + px(1.0));
        view.update(cx, |v, cx| v.toggle_computer_view(window, cx));

        // A Shell chat docks its own terminal beside its column, and typing still reaches it.
        view.update(cx, |v, cx| {
            let shell = make_session("term-side", AgentKind::Shell, "Shell", false);
            v.connection.sessions.push(shell.clone());
            v.select_session(shell, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("terminal-pane").is_none());
        view.update(cx, |v, cx| v.toggle_terminal_pane(cx));
        window.render_frame(cx);
        let shell = window.find("server-shell-panel").bounds();
        assert!(shell.right() <= window.find("terminal-pane").bounds().left() + px(1.0));
        window.click("terminal-grid", cx);
        window.render_frame(cx);
        let terminal = view.read(cx).terminal.focus_handle.clone().unwrap();
        assert!(terminal.is_focused(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn open_in_cli_resumes_the_chat_and_plain_shell_switches_back(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, cx| {
        for agent in [AgentKind::Claude, AgentKind::Codex, AgentKind::Antigravity] {
            select_resumable_chat(&view, agent, false, cx);
            window.render_frame(cx);
            assert!(window.try_find("terminal-open-in-cli").is_none());
            let cli = TerminalMode::Cli(SessionCliResume::new(agent, NATIVE_ID).unwrap());

            // One press lands in the chat's own CLI, with the shell one click away.
            window.press("alt-c", cx);
            window.render_frame(cx);
            let terminal = &view.read(cx).terminal;
            assert_eq!(terminal.active_mode(), &cli);
            assert_eq!(terminal.live_process_count(), 1);
            assert!(terminal.focus_handle.as_ref().unwrap().is_focused(window));
            assert!(window.try_find("terminal-plain-shell").is_some());
            assert!(window.try_find("terminal-open-in-cli").is_none());

            window.click("terminal-plain-shell", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).terminal.active_mode(), &TerminalMode::Shell);
            assert!(window.try_find("terminal-open-in-cli").is_some());
            assert!(window.try_find("terminal-plain-shell").is_none());

            window.click("terminal-open-in-cli", cx);
            window.render_frame(cx);
            let terminal = &view.read(cx).terminal;
            assert_eq!(terminal.active_mode(), &cli);
            assert_eq!(terminal.live_process_count(), 1);
            assert!(terminal.focus_handle.as_ref().unwrap().is_focused(window));

            window.press("alt-c", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).terminal.live_process_count(), 0);
            assert_eq!(view.read(cx).terminal.active_mode(), &TerminalMode::Shell);

            // Reopening goes back to the CLI. The last press closes it for the next agent.
            window.press("alt-c", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).terminal.active_mode(), &cli);
            assert_eq!(view.read(cx).terminal.live_process_count(), 1);
            window.press("alt-c", cx);
            window.render_frame(cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn open_in_cli_waits_for_the_running_turn(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, cx| {
        select_resumable_chat(&view, AgentKind::Claude, true, cx);
        window.render_frame(cx);
        // From a closed pane the refusal opens nothing.
        view.update(cx, |v, cx| assert!(!v.open_active_session_in_cli(cx)));
        assert!(!view.read(cx).terminal.is_open());

        window.press("alt-c", cx);
        window.render_frame(cx);
        // Alt+C still gives a working pane, and says why it is not the CLI.
        assert_eq!(view.read(cx).terminal.active_mode(), &TerminalMode::Shell);
        assert_eq!(view.read(cx).terminal.live_process_count(), 1);
        assert_eq!(
            view.read(cx).notice.as_deref(),
            Some(
                "Turn is still running; opened a plain shell. Click Open in CLI once it finishes."
            )
        );
        window.click("terminal-open-in-cli", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).notice.as_deref(),
            Some("Wait for the active turn to finish before opening this session in the CLI.")
        );
        // The shell that was already open keeps running.
        assert_eq!(view.read(cx).terminal.active_mode(), &TerminalMode::Shell);
        assert_eq!(view.read(cx).terminal.live_process_count(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_chats_never_carries_the_old_cli_along(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, cx| {
        select_resumable_chat(&view, AgentKind::Claude, false, cx);
        view.update(cx, |v, cx| assert!(v.open_active_session_in_cli(cx)));
        window.render_frame(cx);
        assert!(window.try_find("terminal-plain-shell").is_some());

        let other = "0badc0de-249c-4f10-90d9-7ec49c2eeb53";
        view.update(cx, |v, cx| {
            let mut session = make_session("other-chat", AgentKind::Codex, "Other", false);
            session.native_session_id = Some(other.into());
            v.connection.sessions.push(session.clone());
            v.select_session(session, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("terminal-pane").is_none());

        // The other chat opens, and reconnects, its own CLI.
        let other_cli = TerminalMode::Cli(SessionCliResume::new(AgentKind::Codex, other).unwrap());
        view.update(cx, |v, cx| v.toggle_terminal_pane(cx));
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.active_mode(), &other_cli);
        window.click("terminal-reconnect", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.active_mode(), &other_cli);

        // A Shell chat has no CLI: no button, and Reconnect gives a plain shell.
        view.update(cx, |v, cx| {
            let shell = make_session("term-no-cli", AgentKind::Shell, "Shell", false);
            v.connection.sessions.push(shell.clone());
            v.select_session(shell, cx);
            assert!(!v.terminal.is_open());
            v.toggle_terminal_pane(cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("terminal-open-in-cli").is_none());
        assert!(window.try_find("terminal-plain-shell").is_none());
        window.click("terminal-reconnect", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.active_mode(), &TerminalMode::Shell);
    })
    .unwrap();
}

/// Loads two chats on a connected host and selects the first. Only the first has a CLI to
/// resume. Keep the receiver: dissolving needs a live connection.
fn select_first_of_two_chats(
    view: &Entity<MultibotView>,
    cx: &mut App,
) -> (
    SessionSummary,
    SessionSummary,
    mpsc::UnboundedReceiver<ClientRequest>,
) {
    let mut first = make_session("chat-a", AgentKind::Claude, "Chat A", false);
    first.native_session_id = Some(NATIVE_ID.into());
    let second = make_session("chat-b", AgentKind::Claude, "Chat B", false);
    let (tx, rx) = mpsc::unbounded_channel();
    view.update(cx, |v, cx| {
        v.connection.connected_host = Some("VPS".into());
        v.connection.daemon_tx = Some(tx);
        v.connection.sessions = vec![first.clone(), second.clone()];
        v.sync_sessions_to_shared(cx);
        v.terminal.command_override = Some(stub_terminal_command());
        v.select_session(first.clone(), cx);
    });
    (first, second, rx)
}

/// The stub shell, printing `marker` instead of its usual text.
fn stub_command_printing(marker: &str) -> crate::terminal_pane::TerminalCommand {
    let mut command = stub_terminal_command();
    for arg in &mut command.args {
        *arg = arg.replace("mbru-6-terminal-ready", marker);
    }
    command
}

#[gpui_kit::test]
fn each_chat_keeps_its_own_terminal(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, cx| {
        let (first, second, _rx) = select_first_of_two_chats(&view, cx);
        view.update(cx, |v, _| {
            v.terminal.command_override = Some(stub_command_printing("terminal-of-chat-a"));
        });
        window.render_frame(cx);
        window.press("alt-c", cx);
        window.render_frame(cx);
        let output = wait_for_terminal_output(window, cx, &view, "terminal-of-chat-a");
        assert!(output.contains("terminal-of-chat-a"), "{output:?}");
        let grid = view.read(cx).terminal.focus_handle.clone().unwrap();
        assert!(grid.is_focused(window));
        let first_mode = view.read(cx).terminal.active_mode().clone();
        assert!(matches!(first_mode, TerminalMode::Cli(_)));

        // Leaving the chat hides its terminal, keeps it running and frees the keyboard.
        view.update(cx, |v, cx| v.select_session(second.clone(), cx));
        window.render_frame(cx);
        assert!(!view.read(cx).terminal.is_open());
        assert!(window.try_find("terminal-pane").is_none());
        assert_eq!(view.read(cx).terminal.live_process_count(), 1);
        let composer = view.read(cx).inputs.prompt_input.read(cx).focus_handle(cx);
        assert!(composer.is_focused(window));

        // The second chat gets a terminal of its own.
        view.update(cx, |v, _| {
            v.terminal.command_override = Some(stub_command_printing("terminal-of-chat-b"));
        });
        window.press("alt-c", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.live_process_count(), 2);
        let output = wait_for_terminal_output(window, cx, &view, "terminal-of-chat-b");
        assert!(output.contains("terminal-of-chat-b"), "{output:?}");
        assert!(!output.contains("terminal-of-chat-a"), "{output:?}");
        assert_eq!(view.read(cx).terminal.active_mode(), &TerminalMode::Shell);

        // Going back shows the first one as it was, on the very next frame.
        view.update(cx, |v, cx| v.select_session(first.clone(), cx));
        window.render_frame(cx);
        let output = window
            .find("terminal-grid")
            .value()
            .map(str::to_string)
            .unwrap_or_default();
        assert!(output.contains("terminal-of-chat-a"), "{output:?}");
        assert!(!output.contains("terminal-of-chat-b"), "{output:?}");
        assert_eq!(view.read(cx).terminal.active_mode(), &first_mode);
        assert_eq!(view.read(cx).terminal.live_process_count(), 2);

        // Closing ends only the terminal on screen. The last one takes the wake task along.
        window.press("alt-c", cx);
        window.render_frame(cx);
        assert!(window.try_find("terminal-pane").is_none());
        assert_eq!(view.read(cx).terminal.live_process_count(), 1);
        assert!(view.read(cx).terminal.wake_task.is_some());
        view.update(cx, |v, cx| v.select_session(second.clone(), cx));
        window.render_frame(cx);
        assert!(window.try_find("terminal-pane").is_some());
        window.press("alt-c", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.live_process_count(), 0);
        assert!(view.read(cx).terminal.wake_task.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dissolving_a_chat_ends_its_hidden_or_visible_terminal(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, _, cx| {
        let (first, second, _rx) = select_first_of_two_chats(&view, cx);
        view.update(cx, |v, cx| {
            v.toggle_terminal_pane(cx);
            v.select_session(second.clone(), cx);
            v.toggle_terminal_pane(cx);
            assert_eq!(v.terminal.live_process_count(), 2);

            // Hidden: the chat on screen keeps its own terminal.
            let hidden = canonical_session_key("VPS", first.agent, &first.id);
            v.dissolve_session_key(&hidden, cx);
            assert_eq!(v.terminal.live_process_count(), 1);
            assert!(v.terminal.is_open());

            let visible = canonical_session_key("VPS", second.agent, &second.id);
            v.dissolve_session_key(&visible, cx);
            assert_eq!(v.terminal.live_process_count(), 0);
            assert!(!v.terminal.is_open());
            assert!(v.terminal.wake_task.is_none());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_draft_terminal_never_reaches_a_chat_or_the_next_draft(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, cx| {
        let (first, _second, _rx) = select_first_of_two_chats(&view, cx);
        view.update(cx, |v, cx| {
            v.open_blank_draft_chat(window, cx);
            v.toggle_terminal_pane(cx);
            assert_eq!(v.terminal.live_process_count(), 1);

            v.select_session(first.clone(), cx);
            assert!(!v.terminal.is_open());
            assert_eq!(v.terminal.live_process_count(), 0);

            v.open_blank_draft_chat(window, cx);
            assert!(!v.terminal.is_open());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_chat_that_continues_under_a_new_id_keeps_its_terminal(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, _, cx| {
        let (first, _second, _rx) = select_first_of_two_chats(&view, cx);
        view.update(cx, |v, cx| {
            v.toggle_terminal_pane(cx);
            let next = make_session("chat-a-codex", AgentKind::Codex, "Chat A", false);
            v.apply_harness_switch("VPS", first.clone(), next, cx);
            assert!(v.terminal.is_open());
            assert_eq!(v.terminal.live_process_count(), 1);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_chat_rewound_while_hidden_keeps_its_terminal(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, _, cx| {
        let (first, second, _rx) = select_first_of_two_chats(&view, cx);
        view.update(cx, |v, cx| {
            v.toggle_terminal_pane(cx);
            v.select_session(second, cx);
            let rewound = ServerEvent::SessionRewound {
                session_id: first.id.clone(),
                agent: first.agent,
                source_path: first.source_path.clone(),
                restored_text: "Try again".into(),
                new_session_id: Some("chat-a-rewound".into()),
                new_source_path: None,
            };
            v.on_session_rewound("VPS", rewound, cx);
            assert!(!v.terminal.is_open());

            let moved = make_session("chat-a-rewound", first.agent, "Chat A", false);
            v.select_session(moved, cx);
            assert!(v.terminal.is_open());
            assert_eq!(v.terminal.live_process_count(), 1);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn opening_the_inbox_ends_every_terminal(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, _, cx| {
        let (_first, second, _rx) = select_first_of_two_chats(&view, cx);
        view.update(cx, |v, cx| {
            v.toggle_terminal_pane(cx);
            v.select_session(second.clone(), cx);
            v.toggle_terminal_pane(cx);
            assert_eq!(v.terminal.live_process_count(), 2);
            v.set_main_surface(MainSurface::Inbox);
            assert_eq!(v.terminal.live_process_count(), 0);
            assert!(v.terminal.wake_task.is_none());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_opens_the_active_chat_in_its_cli(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cx.update_window(handle, |_, window, cx| {
        let offered = |view: &Entity<MultibotView>, cx: &App| {
            view.read(cx)
                .build_palette_command_catalog(now_unix_ms())
                .iter()
                .any(|command| command.id == "pal-cmd-terminal-open-cli")
        };
        assert!(!offered(&view, cx), "no chat, nothing to open");
        select_resumable_chat(&view, AgentKind::Claude, false, cx);
        window.render_frame(cx);
        assert!(offered(&view, cx));

        window.press("ctrl-k", cx);
        window.input("Terminal: Open session in CLI", cx);
        window.render_frame(cx);
        window.click("pal-cmd-terminal-open-cli", cx);
        window.render_frame(cx);
        let terminal = &view.read(cx).terminal;
        assert_eq!(
            terminal.active_mode(),
            &TerminalMode::Cli(SessionCliResume::new(AgentKind::Claude, NATIVE_ID).unwrap())
        );
        assert_eq!(terminal.live_process_count(), 1);
        assert!(terminal.focus_handle.as_ref().unwrap().is_focused(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn open_in_cli_appears_once_the_daemon_reports_the_native_id(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let _guard = crate::terminal_pane::test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    // The same route a live daemon event takes: shared store first, then the window.
    let report = |event: ServerEvent, cx: &mut TestAppContext| {
        cx.update(|cx| {
            let generation =
                cx.global::<SharedAppStore>().host_connections["host-a"].connection_gen;
            assert!(MultibotView::apply_host_bridge_event_to_app(
                "host-a",
                generation,
                UiBridgeEvent::Server(event),
                &rt,
                cx,
            ));
        });
        cx.run_until_parked();
    };
    let mut session = make_session("fresh-chat", AgentKind::Claude, "Fresh", false);
    let _host = cx.update(|cx| install_test_host(cx, "host-a"));
    report(
        ServerEvent::Sessions {
            sessions: vec![session.clone()],
        },
        cx,
    );
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            v.terminal.command_override = Some(stub_terminal_command());
            v.open_session_on_host("host-a".into(), session.clone(), false, cx);
        });
        window.render_frame(cx);
        window.press("alt-c", cx);
        window.render_frame(cx);
        assert!(window.try_find("terminal-pane").is_some());
        assert_eq!(view.read(cx).terminal.active_mode(), &TerminalMode::Shell);
        assert!(window.try_find("terminal-open-in-cli").is_none());
    })
    .unwrap();

    session.native_session_id = Some(NATIVE_ID.into());
    report(ServerEvent::SessionUpdated { session }, cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.sync_from_shared_store(cx));
        window.render_frame(cx);
        assert!(window.try_find("terminal-open-in-cli").is_some());
    })
    .unwrap();
}
