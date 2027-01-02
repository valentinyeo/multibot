use super::*;
use gpui_kit::{AnyWindowHandle, App};

type View = Entity<MultibotView>;

const CHAT: &str = "queued-nav";

/// A busy chat with two messages, `server` rows `s-0..` in the daemon's queue and `local` rows
/// in the outbox, in an active window with the composer focused.
fn open_queue(
    cx: &mut TestAppContext,
    server: &[&str],
    local: &[&str],
) -> (
    AnyWindowHandle,
    View,
    mpsc::UnboundedReceiver<ClientRequest>,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session(CHAT, AgentKind::Claude, "Queued nav", true);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            v.apply_pending_draft(window, cx);
            v.history.messages = (0..2)
                .map(|i| ChatMessage {
                    id: format!("nav-{i}"),
                    role: MessageRole::Assistant,
                    text: format!("Reply {i}"),
                    ..Default::default()
                })
                .collect();
            for (i, text) in server.iter().enumerate() {
                v.handle_daemon_server_event(status(&format!("s-{i}"), "queued", Some(*text)), cx);
            }
            for (i, text) in local.iter().enumerate() {
                v.send_or_queue_prompt(&session, format!("l-{i}"), (*text).into());
            }
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_queued_tray_items().len(),
            server.len() + local.len()
        );
    })
    .unwrap();
    while rx.try_recv().is_ok() {}
    (handle, view, rx)
}

fn status(id: &str, status: &str, preview: Option<&str>) -> ServerEvent {
    ServerEvent::PromptStatus {
        session_id: CHAT.into(),
        message_id: id.into(),
        status: status.into(),
        detail: String::new(),
        preview: preview.map(str::to_string),
    }
}

fn press(window: &mut Window, key: &str, cx: &mut App) {
    window.press(key, cx);
    window.render_frame(cx);
}

/// The selected (queued row, chat message).
fn selection(view: &View, cx: &App) -> (Option<usize>, Option<usize>) {
    let chat = &view.read(cx).chat_state;
    (chat.focused_queued_idx, chat.focused_message_idx)
}

fn composer_text(view: &View, cx: &App) -> String {
    let input = view.read(cx).inputs.prompt_input.read(cx);
    input.value().to_string()
}

fn composer_selected_range(view: &View, cx: &App) -> std::ops::Range<usize> {
    view.read(cx).inputs.prompt_input.read(cx).selected_range()
}

fn assert_in_composer(view: &View, window: &Window, cx: &App) {
    assert_eq!(selection(view, cx), (None, None));
    let input = view.read(cx).inputs.prompt_input.read(cx);
    assert!(input.focus_handle(cx).is_focused(window));
}

fn local_texts(view: &View, cx: &App) -> Vec<String> {
    let entries = &view.read(cx).outbox.chat_outbox.entries;
    entries.iter().map(|entry| entry.text.clone()).collect()
}

#[gpui_kit::test]
fn arrows_walk_composer_queue_and_chat_in_screen_order(cx: &mut TestAppContext) {
    let (handle, view, _rx) = open_queue(cx, &["server one"], &["local one"]);
    cx.update_window(handle, |_, window, cx| {
        assert!(window.try_find("queue-row-focus").is_none());
        let tray = window.find("queued-messages-bar").bounds();
        press(window, "up", cx);
        assert_eq!(selection(&view, cx), (Some(1), None));
        let ring = window.find("queue-row-focus").bounds();
        let row = window.find("queue-row-0").bounds();
        assert!(ring.top() < row.top() && ring.bottom() > row.bottom());
        assert_eq!(
            window.find("queued-messages-bar").bounds(),
            tray,
            "selecting a row must not move the tray"
        );
        press(window, "up", cx);
        assert_eq!(selection(&view, cx), (Some(0), None));
        press(window, "up", cx);
        assert_eq!(selection(&view, cx), (None, Some(1)));
        assert!(window.try_find("queue-row-focus").is_none());
        press(window, "up", cx);
        assert_eq!(selection(&view, cx), (None, Some(0)));
        for expected in [(None, Some(1)), (Some(0), None), (Some(1), None)] {
            press(window, "down", cx);
            assert_eq!(selection(&view, cx), expected);
        }
        press(window, "down", cx);
        assert_in_composer(&view, window, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn up_without_a_queue_still_selects_the_last_message(cx: &mut TestAppContext) {
    let (handle, view, _rx) = open_queue(cx, &[], &[]);
    cx.update_window(handle, |_, window, cx| {
        press(window, "up", cx);
        assert_eq!(selection(&view, cx), (None, Some(1)));
        press(window, "down", cx);
        assert_in_composer(&view, window, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn enter_moves_the_selected_row_into_the_composer(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_queue(cx, &["server — one"], &["local — one"]);
    cx.update_window(handle, |_, window, cx| {
        press(window, "up", cx);
        press(window, "enter", cx);
        assert_eq!(composer_text(&view, cx), "local — one");
        assert_eq!(
            composer_selected_range(&view, cx),
            "local — one".len().."local — one".len()
        );
        assert!(local_texts(&view, cx).is_empty());
        assert_in_composer(&view, window, cx);
        window.input(" more", cx);
        window.render_frame(cx);
        assert_eq!(composer_text(&view, cx), "local — one more");
        assert!(rx.try_recv().is_err(), "editing must not send");

        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        });
        press(window, "up", cx);
        assert_eq!(selection(&view, cx), (Some(0), None));
        press(window, "enter", cx);
        assert_eq!(composer_text(&view, cx), "server — one");
        assert_eq!(
            composer_selected_range(&view, cx),
            "server — one".len().."server — one".len()
        );
        assert!(matches!(rx.try_recv(),
            Ok(ClientRequest::CancelQueuedPrompt { message_id, .. }) if message_id == "s-0"));
        assert!(window.try_find("queued-messages-bar").is_none());
        assert_in_composer(&view, window, cx);
        window.input("!", cx);
        window.render_frame(cx);
        assert_eq!(composer_text(&view, cx), "server — one!");
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_enter_force_sends_the_selected_local_row_and_keeps_the_draft(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_queue(cx, &[], &["local one", "local two"]);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("keep this draft", window, cx);
                input.set_selected_range(0..0, cx);
            });
        });
        window.render_frame(cx);
        press(window, "up", cx);
        assert_eq!(selection(&view, cx), (Some(1), None));
        press(window, "ctrl-enter", cx);
        assert!(matches!(rx.try_recv(),
            Ok(ClientRequest::SteerSession { text, .. }) if text == "local two"));
        assert!(rx.try_recv().is_err(), "only the selected row is sent");
        assert_eq!(local_texts(&view, cx), ["local one"]);
        assert_eq!(composer_text(&view, cx), "keep this draft");
        assert_in_composer(&view, window, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_enter_force_sends_the_selected_server_row(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_queue(cx, &["server one", "server two"], &[]);
    cx.update_window(handle, |_, window, cx| {
        press(window, "up", cx);
        press(window, "ctrl-enter", cx);
        assert!(matches!(rx.try_recv(),
            Ok(ClientRequest::ForceSendQueuedPrompt { message_id, .. }) if message_id == "s-1"));
        assert!(rx.try_recv().is_err(), "only the selected row is sent");
        assert_eq!(view.read(cx).active_queued_tray_items().len(), 1);
        assert_in_composer(&view, window, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn delete_removes_local_rows_one_by_one(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_queue(cx, &[], &["local one", "local two"]);
    cx.update_window(handle, |_, window, cx| {
        press(window, "up", cx);
        press(window, "delete", cx);
        assert_eq!(local_texts(&view, cx), ["local one"]);
        assert_eq!(selection(&view, cx), (Some(0), None));
        press(window, "delete", cx);
        assert!(local_texts(&view, cx).is_empty());
        assert_in_composer(&view, window, cx);
        assert!(rx.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn delete_cancels_server_rows_and_moves_on_once_confirmed(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_queue(cx, &["server one", "server two"], &[]);
    cx.update_window(handle, |_, window, cx| {
        press(window, "up", cx);
        for (id, next) in [("s-1", Some(0)), ("s-0", None)] {
            press(window, "delete", cx);
            assert!(matches!(rx.try_recv(),
                Ok(ClientRequest::CancelQueuedPrompt { message_id, .. }) if message_id == id));
            view.update(cx, |v, cx| {
                v.handle_daemon_server_event(status(id, "cancelled", None), cx);
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(selection(&view, cx), (next, None));
        }
        window.render_frame(cx);
        assert_in_composer(&view, window, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_selection_follows_its_message_when_the_queue_drains(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_queue(cx, &["server one", "server two", "server three"], &[]);
    cx.update_window(handle, |_, window, cx| {
        press(window, "up", cx);
        press(window, "up", cx);
        assert_eq!(selection(&view, cx), (Some(1), None));
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(status("s-0", "sent", None), cx);
        });
        press(window, "delete", cx);
        assert!(matches!(rx.try_recv(),
            Ok(ClientRequest::CancelQueuedPrompt { message_id, .. }) if message_id == "s-1"));
        assert_eq!(selection(&view, cx), (Some(0), None));

        // The selected message itself is delivered: a force send that arrives before the
        // next frame must not hit its neighbour.
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(status("s-1", "sent", None), cx);
            v.force_send_next_queued(window, cx);
        });
        window.render_frame(cx);
        assert!(rx.try_recv().is_err());
        assert_eq!(selection(&view, cx), (Some(0), None));
    })
    .unwrap();
}

#[gpui_kit::test]
fn escape_typing_and_clicking_return_to_the_composer(cx: &mut TestAppContext) {
    let (handle, view, mut rx) = open_queue(cx, &["server one"], &["local one"]);
    cx.update_window(handle, |_, window, cx| {
        press(window, "up", cx);
        press(window, "escape", cx);
        assert_in_composer(&view, window, cx);

        press(window, "up", cx);
        window.click("queue-entry-0-body", cx);
        window.render_frame(cx);
        assert_in_composer(&view, window, cx);

        press(window, "up", cx);
        press(window, "h", cx);
        assert_eq!(composer_text(&view, cx), "h");
        assert_in_composer(&view, window, cx);
        assert_eq!(view.read(cx).active_queued_tray_items().len(), 2);
        assert!(
            rx.try_recv().is_err(),
            "nothing is sent, cancelled or interrupted"
        );
    })
    .unwrap();
}
