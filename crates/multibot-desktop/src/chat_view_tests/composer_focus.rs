use super::*;
use gpui_kit::{App, point};
use multibot_core::workspaces::DEFAULT_WORKSPACE_ID;
use multibot_proto::{PermissionPrompt, ServerEvent};

type View = gpui_kit::Entity<MultibotView>;

const REPLY: &str = "Selectable reply text for the focus tests.";

fn activate(handle: gpui_kit::AnyWindowHandle, cx: &mut TestAppContext) {
    cx.update_window(handle, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
}

/// A normal agent chat in the active window. The invariant ignores background windows, which
/// is what test windows are until they are activated.
fn open_active_chat(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, View) {
    let (handle, view) = open_test_chat_window(cx);
    activate(handle, cx);
    cx.update_window(handle, |_, window, cx| {
        assert!(window.is_window_active());
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "focus-chat".into(),
                title: "Focus chat".into(),
                updated_at_ms: 5_000,
                ..Default::default()
            };
            v.connection.connected_host = Some("local".into());
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.selection.selected_session_host = Some("local".into());
            v.sync_sessions_to_shared(cx);
            v.history.messages = vec![ChatMessage {
                id: "focus-reply".into(),
                role: MessageRole::Assistant,
                text: REPLY.into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "opening a chat");
    })
    .unwrap();
    (handle, view)
}

fn composer_focused(view: &View, window: &Window, cx: &App) -> bool {
    let input = view.read(cx).inputs.prompt_input.read(cx);
    input.focus_handle(cx).is_focused(window)
}

fn assert_composer_focused(view: &View, window: &Window, cx: &App, context: &str) {
    assert!(composer_focused(view, window, cx), "{context}");
}

fn assert_composer_not_focused(view: &View, window: &Window, cx: &App, context: &str) {
    assert!(
        !composer_focused(view, window, cx),
        "{context} lost the keyboard"
    );
}

#[gpui_kit::test]
fn returning_to_the_window_always_focuses_the_composer(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    let (other, _) = open_test_chat_window(cx);
    for drift in ["root", "chat panel", "nothing", "composer"] {
        activate(other, cx);
        cx.update_window(handle, |_, window, cx| {
            assert!(!window.is_window_active());
            match drift {
                "root" => {
                    let root = view.read(cx).focus.root_focus_handle.clone();
                    window.focus(&root, cx);
                }
                "chat panel" => view.update(cx, |v, cx| v.focus_chat_panel(window, cx)),
                "nothing" => window.blur(cx),
                _ => {}
            }
            window.render_frame(cx);
            assert_eq!(
                composer_focused(&view, window, cx),
                drift == "composer",
                "a background window must not move focus: {drift}"
            );
        })
        .unwrap();
        activate(handle, cx);
        cx.update_window(handle, |_, window, cx| {
            assert_composer_focused(&view, window, cx, drift);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn clicks_and_stray_handles_give_the_focus_back(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        window.click("msg-bubble-0", cx);
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "message bubble");

        window.click_at("msg-bubble-0", point(px(3.0), px(3.0)), cx);
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "bubble padding");

        window.click("chat-column", cx);
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "empty chat space");

        window.click_at("chat-top-overlay", point(px(3.0), px(3.0)), cx);
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "chat header");

        // A click that opens something is decided before the focus is given back.
        window.click("header-title-pill", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::ChatInfo);
        assert_composer_not_focused(&view, window, cx, "chat info");
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_composer_focused(&view, window, cx, "chat info closed");

        // What a focused button holds: a handle the view knows nothing about.
        let stray = cx.focus_handle();
        window.focus(&stray, cx);
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "stray handle");

        window.input("typed right away", cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "typed right away"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_focused_composer_schedules_no_extra_frames(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    cx.update_window(handle, |_, window, cx| window.click("msg-bubble-0", cx))
        .unwrap();
    cx.run_until_parked();
    let renders = view.read_with(cx, |v, _| v.chat_state.render_count);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert_composer_focused(&view, window, cx, "after a click");
        view.update(cx, |v, cx| v.enforce_chat_composer_focus(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.chat_state.render_count),
        renders,
        "the invariant must be a no-op while it holds"
    );
}

#[gpui_kit::test]
fn overlays_keep_the_keyboard_and_closing_them_returns_it(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    for (open, name) in [
        ("ctrl-f", "find"),
        ("ctrl-k", "command palette"),
        ("f1", "shortcuts"),
        ("up", "message navigation"),
        ("f2", "session rename"),
    ] {
        cx.update_window(handle, |_, window, cx| {
            window.press(open, cx);
            window.render_frame(cx);
            assert_composer_not_focused(&view, window, cx, name);
        })
        .unwrap();
        // Blur listeners and their deferred work run between these updates.
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_composer_not_focused(&view, window, cx, name);
            window.press("escape", cx);
            window.render_frame(cx);
            assert_composer_focused(&view, window, cx, name);
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn inline_edits_and_computer_view_keep_the_keyboard(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state.new_workspace_draft = Some("Scratch".into());
            v.focus_sidebar(window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert_composer_not_focused(&view, window, cx, "workspace draft");
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.new_workspace_draft.is_none());
        assert_composer_focused(&view, window, cx, "workspace draft closed");

        view.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.to_string();
            let key = v.session_key_for(&v.connection.sessions[0]);
            v.sidebar_state.workspace_store.toggle_group_for_session(
                &key,
                DEFAULT_WORKSPACE_ID,
                None,
                "Backend",
            );
            cx.notify();
        });
        window.render_frame(cx);
        window.double_click("sidebar-group-0", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.group_rename.is_some());
        assert_composer_not_focused(&view, window, cx, "group rename");
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.group_rename.is_none());
        assert_composer_focused(&view, window, cx, "group rename closed");

        view.update(cx, |v, cx| v.open_computer_view(window, cx));
        window.render_frame(cx);
        assert_composer_not_focused(&view, window, cx, "Computer View");
        view.update(cx, |v, cx| v.close_computer_view(window, cx));
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "Computer View closed");
    })
    .unwrap();
}

#[gpui_kit::test]
fn message_menu_returns_the_focus_when_the_mouse_leaves_it(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        for leave in ["outside", "message-action-0", "message-react-0"] {
            window.right_click("msg-bubble-0", cx);
            window.render_frame(cx);
            assert!(view.read(cx).chat_state.message_action_menu_open);
            assert_composer_not_focused(&view, window, cx, "message menu");
            if leave == "outside" {
                window.click_at("chat-top-overlay", point(px(3.0), px(3.0)), cx);
            } else {
                window.click(leave, cx);
            }
            window.render_frame(cx);
            assert!(!view.read(cx).chat_state.message_action_menu_open);
            assert_composer_focused(&view, window, cx, leave);
        }
        assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), REPLY);
        assert_eq!(
            view.read(cx).chat_state.local_reactions["focus-reply"],
            vec![ReactionEmoji::Like]
        );

        // Clicking the transcript also ends arrow-key navigation.
        window.press("up", cx);
        assert_composer_not_focused(&view, window, cx, "message navigation");
        window.click("msg-bubble-0", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, None);
        assert_composer_focused(&view, window, cx, "click after navigation");
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_shell_session_never_focuses_the_composer(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let shell = SessionSummary {
                id: "focus-shell".into(),
                agent: AgentKind::Shell,
                ..Default::default()
            };
            v.connection.sessions.push(shell.clone());
            v.select_session(shell, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).embedded_shell_visible());
        assert_composer_not_focused(&view, window, cx, "shell");
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_c_copies_selected_chat_text_over_an_older_draft_selection(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("old draft", window, cx);
                input.set_selected_range(0..3, cx);
            });
        });
        window.render_frame(cx);
        let selected = select_chat_line(window, cx, REPLY);
        assert_composer_focused(&view, window, cx, "after selecting chat text");
        window.press("ctrl-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            selected.trim()
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "old draft"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_deny_note_keeps_the_keyboard_until_the_request_is_resolved(cx: &mut TestAppContext) {
    let (handle, view) = open_active_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::PermissionRequest {
                    prompt: PermissionPrompt {
                        session_id: "focus-chat".into(),
                        request_id: "focus-request".into(),
                        agent: AgentKind::Claude,
                        tool_name: "Bash".into(),
                        summary: "ls".into(),
                        detail: None,
                        reason: None,
                        can_allow_for_session: false,
                        created_at_ms: 1,
                    },
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "a request must not move focus");

        window.click("permission-deny-note", cx);
        window.render_frame(cx);
        assert!(view.read(cx).deny_note_focused(window, cx));
        view.update(cx, |v, cx| {
            v.history.messages.push(ChatMessage {
                id: "late-message".into(),
                role: MessageRole::Assistant,
                text: "Arrived while typing a note".into(),
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            view.read(cx).deny_note_focused(window, cx),
            "a new message stole the focus from the deny note"
        );

        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::PermissionResolved {
                    session_id: "focus-chat".into(),
                    request_id: "focus-request".into(),
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert_composer_focused(&view, window, cx, "request resolved");
    })
    .unwrap();
}
