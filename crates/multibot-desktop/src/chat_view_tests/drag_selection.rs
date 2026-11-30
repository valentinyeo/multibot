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

fn exercise_drag_scroll_cancel(cx: &mut TestAppContext, cancel: &str, upward: bool) {
    use gpui_kit::{MouseMoveEvent, PlatformInput, point};
    use std::time::Duration;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        window.activate_window();
        view.update(cx, |v, cx| {
            v.history.messages = (0..24).map(|index| ChatMessage {
                id: format!("selection-{index}"),
                role: MessageRole::Assistant,
                text: format!("Message {index:02} first paragraph for selection.\n\nMessage {index:02} second paragraph for selection."),
                ..Default::default()
            }).collect();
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
                "leave" => {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: point(px(-1.0), edge.y),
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
                            pressed_button: Some(MouseButton::Left),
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
fn drag_scroll_stops_on_center_leave_lost_button_escape_switch_and_window_exit(
    cx: &mut TestAppContext,
) {
    for cancel in [
        "center",
        "leave",
        "button-lost",
        "escape",
        "switch",
        "exit",
        "blur",
    ] {
        exercise_drag_scroll_cancel(cx, cancel, true);
    }
}
