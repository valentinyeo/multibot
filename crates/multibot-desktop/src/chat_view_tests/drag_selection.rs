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

fn exercise_drag_scroll_cancel(cx: &mut TestAppContext, cancel: &str) {
    use gpui_kit::{MouseMoveEvent, PlatformInput, point};
    use std::time::Duration;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "long-selection".into(),
                role: MessageRole::Assistant,
                text: (0..100)
                    .map(|index| {
                        format!("Selection paragraph {index} with enough text to highlight.")
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                ..Default::default()
            }];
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
                v.chat_state
                    .scroll_handle
                    .set_offset(point(px(0.0), px(0.0)));
                let distance = f32::from(v.chat_state.scroll_handle.max_offset().y);
                v.chat_state.scroll.sync_position(distance);
                cx.notify();
            });
            window.render_frame(cx);
            window.render_frame(cx);
            let bubble = window.find("msg-bubble-0").bounds();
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
            let edge = point(bubble.left() + px(80.0), viewport.bottom() - px(2.0));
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
    let (scroll, stopped_offset) = cx
        .update_window(handle, |_, window, cx| {
            let offset = view.read(cx).chat_state.scroll_handle.offset();
            assert!(
                offset.y < before_offset.y,
                "held edge drag must scroll downward"
            );
            let after_text = TextSelection::selected_text(window, cx);
            assert!(
                after_text.len() > before_text.len(),
                "scrolling must extend the selected text"
            );
            let scroll = view.read(cx).chat_state.scroll_handle.clone();
            match cancel {
                "release" => {
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Left,
                            position: edge,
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
            if cancel == "release" {
                assert!(window.find("selection-quote-pill").visible());
            }
            let offset = scroll.offset();
            (scroll, offset)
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
    })
    .unwrap();
}

#[gpui_kit::test]
fn held_drag_scrolls_and_extends_selection_then_release_stops_all_scrolling(
    cx: &mut TestAppContext,
) {
    exercise_drag_scroll_cancel(cx, "release");
}

#[gpui_kit::test]
fn drag_scroll_stops_on_center_leave_lost_button_escape_switch_and_window_exit(
    cx: &mut TestAppContext,
) {
    for cancel in ["center", "leave", "button-lost", "escape", "switch", "exit"] {
        exercise_drag_scroll_cancel(cx, cancel);
    }
}
