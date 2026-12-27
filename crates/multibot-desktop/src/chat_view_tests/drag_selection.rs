use super::*;

#[test]
fn popover_clamps_to_panel_and_native_drag_scroll_has_a_dead_zone() {
    use gpui_kit::{Bounds, point, size};
    let bounds = Bounds::new(point(px(100.0), px(80.0)), size(px(400.0), px(300.0)));
    assert_eq!(
        interaction::clamp_chat_popover(point(px(490.0), px(370.0)), bounds, 224.0, 232.0),
        point(px(176.0), px(68.0))
    );
    assert_eq!(
        interaction::clamp_chat_popover(point(px(0.0), px(0.0)), bounds, 224.0, 232.0),
        point(px(0.0), px(0.0))
    );
    let compute = gpui_kit::base::AutoScroll::compute_delta;
    assert_eq!(compute(px(230.0), bounds), None);
    assert!(compute(px(82.0), bounds).unwrap() < px(0.0));
    assert!(compute(px(378.0), bounds).unwrap() > px(0.0));
    assert!(compute(px(420.0), bounds).unwrap() > compute(px(378.0), bounds).unwrap());
}

#[test]
fn overlay_drag_scroll_zones_ramp_smoothly_and_include_vertical_overshoot() {
    use gpui_kit::{Bounds, point, size};
    let visible = Bounds::new(point(px(100.0), px(152.0)), size(px(400.0), px(308.0)));
    let delta = |y| interaction::chat_drag_scroll_delta(px(y), visible);
    assert_eq!(delta(306.0), px(0.0));
    assert_eq!(delta(192.0), px(0.0));
    assert_eq!(delta(420.0), px(0.0));
    assert!(delta(191.0) < px(0.0));
    assert!(delta(191.0) > px(-1.0));
    assert!(delta(154.0) < delta(180.0));
    assert!(delta(80.0) < delta(154.0));
    assert_eq!(delta(-1000.0), px(-32.0));
    assert_eq!(delta(1000.0), px(32.0));
    assert_eq!(delta(154.0), -delta(458.0));
    let short = Bounds::new(point(px(0.0), px(100.0)), size(px(200.0), px(30.0)));
    assert_eq!(
        interaction::chat_drag_scroll_delta(px(115.0), short),
        px(0.0)
    );
}

fn selection_messages() -> Vec<ChatMessage> {
    (0..24)
        .map(|index| ChatMessage {
            id: format!("selection-{index}"),
            role: MessageRole::Assistant,
            text: format!(
                "Message {index:02} first paragraph for selection.\n\nMessage {index:02} second paragraph for selection."
            ),
            ..Default::default()
        })
        .collect()
}

fn exercise_drag_scroll_cancel(cx: &mut TestAppContext, cancel: &str, upward: bool) {
    use gpui_kit::{MouseMoveEvent, PlatformInput, point};
    use std::time::Duration;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        window.activate_window();
        view.update(cx, |v, cx| {
            v.history.messages = selection_messages();
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let edge = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                let max = v.chat_state.scroll_handle.max_offset().y;
                v.chat_state
                    .scroll_handle
                    .set_offset(point(px(0.0), if upward { -max } else { px(0.0) }));
                let distance = if upward { 0.0 } else { f32::from(max) };
                v.chat_state.scroll.sync_position(distance);
                cx.notify();
            });
            window.render_frame(cx);
            window.render_frame(cx);
            let bubble = window
                .find(if upward {
                    "msg-bubble-23"
                } else {
                    "msg-bubble-0"
                })
                .bounds();
            let viewport = view.read(cx).chat_state.scroll_handle.bounds();
            let start = bubble.origin + point(px(20.0), px(20.0));
            assert!(
                viewport.contains(&start),
                "bubble {bubble:?}, viewport {viewport:?}, start {start:?}"
            );
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: start,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(
                TextSelection::is_selectable_at(start, window, cx),
                "start must hit text: {start:?}, bubble {bubble:?}"
            );
            let text_viewport = view.read(cx).chat_state.drag_selection_viewport().unwrap();
            let state = &view.read(cx).chat_state;
            assert_eq!(
                text_viewport.top(),
                viewport.top() + px(state.header_height.max(18.0))
            );
            assert_eq!(
                text_viewport.bottom(),
                viewport.bottom() - px(state.composer_height.max(18.0))
            );
            let edge = point(
                bubble.left() + px(80.0),
                if cancel == "overshoot" {
                    if upward {
                        viewport.top() - px(20.0)
                    } else {
                        viewport.bottom() + px(20.0)
                    }
                } else if upward {
                    // Below the floating header, well before the physical viewport edge.
                    text_viewport.top() + px(2.0)
                } else {
                    text_viewport.bottom() - px(2.0)
                },
            );
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: start,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: edge,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(view.read(cx).chat_state.drag_selecting);
            assert!(!TextSelection::selected_text(window, cx).is_empty());
            edge
        })
        .unwrap();
    cx.run_until_parked();
    let (before_offset, before_text) = cx
        .update_window(handle, |_, window, cx| {
            (
                view.read(cx).chat_state.scroll_handle.offset(),
                TextSelection::selected_text(window, cx),
            )
        })
        .unwrap();
    for _ in 0..8 {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    if cancel == "blur" {
        let (other, _) = open_test_chat_window(cx);
        cx.update_window(other, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
    }
    let (scroll, stopped_offset, stopped_pointer) = cx
        .update_window(handle, |_, window, cx| {
            let offset = view.read(cx).chat_state.scroll_handle.offset();
            assert!(
                if upward {
                    offset.y > before_offset.y
                } else {
                    offset.y < before_offset.y
                },
                "held edge drag must scroll in the requested direction"
            );
            let after_text = TextSelection::selected_text(window, cx);
            assert!(
                after_text.len() > before_text.len(),
                "scrolling must extend the selected text"
            );
            let scroll = view.read(cx).chat_state.scroll_handle.clone();
            match cancel {
                "release" | "overshoot" => {
                    // Queue an endpoint update, then release before deferred work runs.
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: window.mouse_position(),
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position: point(
                                edge.x,
                                view.read(cx).chat_state.panel_bounds.top() - px(20.0),
                            ),
                            click_count: 1,
                            ..Default::default()
                        }),
                        cx,
                    );
                }
                "center" => {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: scroll.bounds().center(),
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                }
                "button-lost" => {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: edge,
                            pressed_button: None,
                            ..Default::default()
                        }),
                        cx,
                    );
                }
                "blur" => {}
                "escape" => window.press("escape", cx),
                "switch" => view.update(cx, |v, cx| {
                    v.select_session(
                        SessionSummary {
                            id: "different-drag-chat".into(),
                            ..Default::default()
                        },
                        cx,
                    )
                }),
                "exit" => {
                    window.dispatch_event(
                        PlatformInput::MouseExited(gpui_kit::MouseExitEvent {
                            position: edge,
                            pressed_button: None,
                            ..Default::default()
                        }),
                        cx,
                    );
                }
                _ => panic!("unknown cancellation {cancel}"),
            }
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).chat_state.drag_selecting,
                cancel == "center",
                "{cancel}"
            );
            assert!(
                view.read(cx).chat_state.drag_scroll_task.is_none(),
                "{cancel}"
            );
            if matches!(cancel, "release" | "overshoot") {
                assert!(window.find("selection-quote-pill").visible());
                assert!(after_text.contains(if upward {
                    "Message 22 first paragraph for selection."
                } else {
                    "Message 01 first paragraph for selection."
                }));
                window.press("ctrl-c", cx);
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some(after_text.trim().to_string())
                );
            }
            let offset = scroll.offset();
            (scroll, offset, window.mouse_position())
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            scroll.offset(),
            stopped_offset,
            "no idle drag scrolling after {cancel}"
        );
        if matches!(cancel, "release" | "overshoot") {
            assert!(!view.read(cx).chat_state.drag_selecting);
            assert!(view.read(cx).chat_state.drag_scroll_task.is_none());
            assert_eq!(
                window.mouse_position(),
                stopped_pointer,
                "queued projection ran after release"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn held_drag_scrolls_and_extends_selection_then_release_stops_all_scrolling(
    cx: &mut TestAppContext,
) {
    exercise_drag_scroll_cancel(cx, "release", false);
}

#[gpui_kit::test]
fn upward_drag_below_header_extends_across_messages_and_release_outside_stops(
    cx: &mut TestAppContext,
) {
    exercise_drag_scroll_cancel(cx, "release", true);
}

#[gpui_kit::test]
fn drag_selection_scrolls_with_pointer_above_or_below_viewport(cx: &mut TestAppContext) {
    exercise_drag_scroll_cancel(cx, "overshoot", true);
    exercise_drag_scroll_cancel(cx, "overshoot", false);
}

#[gpui_kit::test]
fn drag_scroll_stops_on_center_lost_button_escape_switch_blur_and_released_window_exit(
    cx: &mut TestAppContext,
) {
    for cancel in ["center", "button-lost", "escape", "switch", "exit", "blur"] {
        exercise_drag_scroll_cancel(cx, cancel, true);
    }
}

fn move_pointer(
    position: Point<Pixels>,
    pressed_button: Option<MouseButton>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
            position,
            pressed_button,
            ..Default::default()
        }),
        cx,
    );
    window.render_frame(cx);
}

fn press_left(position: Point<Pixels>, window: &mut Window, cx: &mut gpui_kit::App) {
    move_pointer(position, None, window, cx);
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
}

/// Scroll offset and selected text, once deferred selection work has settled.
fn drag_progress(
    handle: gpui_kit::AnyWindowHandle,
    view: &gpui_kit::Entity<MultibotView>,
    cx: &mut TestAppContext,
) -> (Pixels, String) {
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        (
            view.read(cx).chat_state.scroll_handle.offset().y,
            TextSelection::selected_text(window, cx),
        )
    })
    .unwrap()
}

fn run_drag_frames(handle: gpui_kit::AnyWindowHandle, frames: usize, cx: &mut TestAppContext) {
    for _ in 0..frames {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
}

/// Releases the button and proves nothing keeps scrolling afterwards.
fn release_and_assert_idle(
    position: Point<Pixels>,
    handle: gpui_kit::AnyWindowHandle,
    view: &gpui_kit::Entity<MultibotView>,
    cx: &mut TestAppContext,
) {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        let state = &view.read(cx).chat_state;
        assert!(!state.drag_armed);
        assert!(!state.drag_selecting);
        assert!(state.drag_scroll_task.is_none());
    })
    .unwrap();
    let (stopped, _) = drag_progress(handle, view, cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    let (later, _) = drag_progress(handle, view, cx);
    assert_eq!(later, stopped, "no idle drag scrolling after release");
}

/// Opens a chat scrolled to its bottom and presses the left button at `offset` inside the
/// last bubble. Returns the press position and a point in the top scroll zone.
fn press_in_last_bubble(
    offset: Point<Pixels>,
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<MultibotView>,
    Point<Pixels>,
    Point<Pixels>,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        window.activate_window();
        view.update(cx, |v, cx| {
            v.history.messages = selection_messages();
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (press, edge) = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                let max = v.chat_state.scroll_handle.max_offset().y;
                v.chat_state
                    .scroll_handle
                    .set_offset(gpui_kit::point(px(0.0), -max));
                v.chat_state.scroll.sync_position(0.0);
                cx.notify();
            });
            window.render_frame(cx);
            window.render_frame(cx);
            let bubble = window.find("msg-bubble-23").bounds();
            let viewport = view.read(cx).chat_state.drag_selection_viewport().unwrap();
            let press = bubble.origin + offset;
            press_left(press, window, cx);
            (
                press,
                gpui_kit::point(bubble.left() + px(80.0), viewport.top() + px(2.0)),
            )
        })
        .unwrap();
    (handle, view, press, edge)
}

#[gpui_kit::test]
fn drag_past_either_side_keeps_scrolling_and_extending_until_release(cx: &mut TestAppContext) {
    for past_right in [false, true] {
        let (handle, view, _, edge) = press_in_last_bubble(gpui_kit::point(px(20.0), px(20.0)), cx);
        let outside = cx
            .update_window(handle, |_, window, cx| {
                move_pointer(edge, Some(MouseButton::Left), window, cx);
                let panel = view.read(cx).chat_state.panel_bounds;
                let x = if past_right {
                    panel.right() + px(50.0)
                } else {
                    px(-1.0)
                };
                let outside = gpui_kit::point(x, edge.y);
                move_pointer(outside, Some(MouseButton::Left), window, cx);
                assert!(view.read(cx).chat_state.drag_selecting);
                outside
            })
            .unwrap();
        let (before_offset, before_text) = drag_progress(handle, &view, cx);
        run_drag_frames(handle, 16, cx);
        let (after_offset, after_text) = drag_progress(handle, &view, cx);
        assert!(after_offset > before_offset, "past_right: {past_right}");
        assert!(
            after_text.len() > before_text.len(),
            "past_right: {past_right}"
        );
        release_and_assert_idle(outside, handle, &view, cx);
    }
}

#[gpui_kit::test]
fn window_exit_with_the_button_held_keeps_scrolling_until_release(cx: &mut TestAppContext) {
    let (handle, view, _, edge) = press_in_last_bubble(gpui_kit::point(px(20.0), px(20.0)), cx);
    cx.update_window(handle, |_, window, cx| {
        move_pointer(edge, Some(MouseButton::Left), window, cx);
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseExited(gpui_kit::MouseExitEvent {
                position: edge,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.drag_selecting);
    })
    .unwrap();
    // gpui-base ends its own selection on this event before the chat sees it, so only
    // scrolling can be asserted. Windows never sends it.
    let (before_offset, _) = drag_progress(handle, &view, cx);
    run_drag_frames(handle, 8, cx);
    let (after_offset, _) = drag_progress(handle, &view, cx);
    assert!(after_offset > before_offset);
    release_and_assert_idle(edge, handle, &view, cx);
}

#[gpui_kit::test]
fn drag_started_in_bubble_padding_scrolls_and_extends_across_messages(cx: &mut TestAppContext) {
    let (handle, view, press, edge) = press_in_last_bubble(gpui_kit::point(px(4.0), px(4.0)), cx);
    cx.update_window(handle, |_, window, cx| {
        assert!(
            !TextSelection::is_selectable_at(press, window, cx),
            "the press must land in padding"
        );
        assert!(!view.read(cx).chat_state.drag_selecting);
        let on_text = press + gpui_kit::point(px(76.0), px(16.0));
        move_pointer(on_text, Some(MouseButton::Left), window, cx);
        move_pointer(edge, Some(MouseButton::Left), window, cx);
        move_pointer(edge, Some(MouseButton::Left), window, cx);
        assert!(view.read(cx).chat_state.drag_selecting);
    })
    .unwrap();
    let (before_offset, before_text) = drag_progress(handle, &view, cx);
    run_drag_frames(handle, 16, cx);
    let (after_offset, after_text) = drag_progress(handle, &view, cx);
    assert!(after_offset > before_offset);
    assert!(after_text.len() > before_text.len());
    assert!(after_text.contains("Message 22 first paragraph for selection."));
    release_and_assert_idle(edge, handle, &view, cx);
}

#[gpui_kit::test]
fn drag_held_at_the_top_resumes_when_an_older_page_arrives(cx: &mut TestAppContext) {
    use multibot_core::cache::{CacheKey, CachedSession};
    use multibot_proto::{ClientRequest, ServerEvent};
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let edge = cx
        .update_window(handle, |_, window, cx| {
            window.activate_window();
            view.update(cx, |v, cx| {
                let session = SessionSummary {
                    id: "drag-pages".into(),
                    agent: AgentKind::Claude,
                    ..Default::default()
                };
                v.connection.daemon_tx = Some(tx);
                v.history.chat_cache.put(
                    CacheKey::new("local", session.agent, &session.id),
                    CachedSession {
                        messages: selection_messages(),
                        oldest_offset: 1000,
                        consumed_offset: 2000,
                        has_more: true,
                        ..Default::default()
                    },
                );
                v.select_session(session, cx);
            });
            window.render_frame(cx);
            while rx.try_recv().is_ok() {}
            view.update(cx, |v, cx| {
                let max = v.chat_state.scroll_handle.max_offset().y;
                v.chat_state
                    .scroll_handle
                    .set_offset(gpui_kit::point(px(0.0), px(0.0)));
                v.chat_state.scroll.sync_position(f32::from(max));
                cx.notify();
            });
            window.render_frame(cx);
            window.render_frame(cx);
            let bubble = window.find("msg-bubble-0").bounds();
            let viewport = view.read(cx).chat_state.drag_selection_viewport().unwrap();
            press_left(
                bubble.origin + gpui_kit::point(px(20.0), px(20.0)),
                window,
                cx,
            );
            let edge = gpui_kit::point(bubble.left() + px(80.0), viewport.top() + px(2.0));
            move_pointer(edge, Some(MouseButton::Left), window, cx);
            edge
        })
        .unwrap();
    run_drag_frames(handle, 4, cx);
    cx.update_window(handle, |_, window, cx| {
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::ReadHistory {
                before_offset: Some(1000),
                ..
            })
        ));
        let state = &view.read(cx).chat_state;
        assert_eq!(state.scroll_handle.offset().y, px(0.0));
        assert!(state.drag_selecting);
        assert!(
            state.drag_scroll_task.is_none(),
            "nothing left to scroll must not keep a timer alive"
        );
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: "drag-pages".into(),
                    messages: selection_messages()
                        .into_iter()
                        .map(|mut message| {
                            message.id = format!("older-{}", message.id);
                            message
                        })
                        .collect(),
                    oldest_offset: Some(0),
                    latest_offset: Some(1000),
                    has_more: false,
                    file_size: Some(2000),
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: vec![],
                },
                cx,
            );
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.drag_scroll_task.is_some());
    })
    .unwrap();
    let (anchored, _) = drag_progress(handle, &view, cx);
    assert!(anchored < px(0.0), "the reading position must be kept");
    run_drag_frames(handle, 8, cx);
    let (resumed, _) = drag_progress(handle, &view, cx);
    assert!(resumed > anchored, "the held drag must keep scrolling up");
    release_and_assert_idle(edge, handle, &view, cx);
}
