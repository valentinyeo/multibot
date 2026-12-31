use super::*;
use crate::app::{
    board_pulse_is_warning, board_pulse_label, board_pulse_tooltip, proactive_tooltip,
};
// ------------------------------------------------------------------------
// Pure Unit Tests
// ------------------------------------------------------------------------

#[test]
fn extract_latest_code_block_strips_backtick_and_tilde_fences_and_preserves_blank_lines() {
    let msgs = vec![
        ChatMessage {
            id: "m1".into(),
            role: MessageRole::Assistant,
            text: "Here is rust:\n```rust\nfn a() {\n\n    println!(\"hi\");\n}\n```\n".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "m2".into(),
            role: MessageRole::Assistant,
            text:
                "And python:\n~~~python\ndef f():\n\n    return 1\n~~~\nAnd empty:\n```\n   \n```"
                    .into(),
            ..Default::default()
        },
    ];
    assert_eq!(
        extract_latest_code_block(&msgs).as_deref(),
        Some("def f():\n\n    return 1")
    );

    let no_code = vec![ChatMessage {
        id: "m3".into(),
        role: MessageRole::Assistant,
        text: "Plain prose only.".into(),
        ..Default::default()
    }];
    assert_eq!(extract_latest_code_block(&no_code), None);
}

#[test]
fn copy_latest_code_block_chord_rejects_altgr_ctrl_alt() {
    assert!(is_copy_latest_code_block_modifiers(
        true, true, false, false, "d"
    ));
    assert!(is_copy_latest_code_block_modifiers(
        true, true, false, false, "D"
    ));
    assert!(!is_copy_latest_code_block_modifiers(
        true, true, true, false, "d"
    ));
    assert!(!is_copy_latest_code_block_modifiers(
        true, false, true, false, "d"
    ));
    assert!(!is_copy_latest_code_block_modifiers(
        true, false, false, false, "d"
    ));
    assert!(!is_copy_latest_code_block_modifiers(
        true, true, false, true, "d"
    ));
}

#[test]
fn diff_classification_and_fold_expand_counts() {
    assert_eq!(classify_diff_line("+added"), DiffLineKind::Added);
    assert_eq!(classify_diff_line("+++ b/file"), DiffLineKind::Context);
    assert_eq!(classify_diff_line("-removed"), DiffLineKind::Removed);
    assert_eq!(classify_diff_line("--- a/file"), DiffLineKind::Context);
    assert_eq!(classify_diff_line(" context"), DiffLineKind::Context);

    let diff = DiffBlock {
        path: Some("src/lib.rs".into()),
        added: 25,
        removed: 25,
        lines: (0..50).map(|i| format!("+line {i}")).collect(),
        truncated_lines: 12,
    };
    let (folded, folded_rem) = visible_diff_slice(&diff, false);
    assert_eq!(folded.len(), DIFF_FOLDED_ROWS);
    assert_eq!(folded_rem, 50 - 6 + 12);

    let (expanded, expanded_rem) = visible_diff_slice(&diff, true);
    assert_eq!(expanded.len(), DIFF_EXPANDED_ROWS);
    assert_eq!(expanded_rem, 50 - 40 + 12);
}

#[test]
fn effective_todos_prefers_latest_message_todos_and_counts_done() {
    let msgs = vec![
        ChatMessage {
            id: "m1".into(),
            todos: vec![TodoItem {
                content: "old".into(),
                status: TodoStatus::Pending,
            }],
            ..Default::default()
        },
        ChatMessage {
            id: "m2".into(),
            todos: vec![
                TodoItem {
                    content: "a".into(),
                    status: TodoStatus::Completed,
                },
                TodoItem {
                    content: "b".into(),
                    status: TodoStatus::InProgress,
                },
                TodoItem {
                    content: "c".into(),
                    status: TodoStatus::Completed,
                },
            ],
            ..Default::default()
        },
    ];
    let (todos, done, total) = effective_todos(&msgs, None, None);
    assert_eq!(todos.len(), 3);
    assert_eq!(done, 2);
    assert_eq!(total, 3);
}

#[test]
fn font_zoom_clamps_10_to_28_and_resets_to_14() {
    let mut st = ChatViewState::default();
    assert_eq!(st.font_size_pt, 14);
    assert_eq!(st.zoom_font(100), 28);
    assert_eq!(st.zoom_font(-100), 10);
    assert_eq!(st.reset_font(), 14);
}

#[gpui_kit::test]
fn tool_calls_are_absent_until_ctrl_k_reveals_expandable_clusters(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "cluster-chat".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            let tool = |id: &str| MessageBlock::ToolUse {
                call_id: id.into(),
                name: "exec".into(),
                summary: "Run command".into(),
                detail: "secret tool details".into(),
                status: ToolStatus::Completed,
                diff: None,
                output: None,
            };
            v.history.messages = vec![
                ChatMessage {
                    id: "mixed".into(),
                    role: MessageRole::Assistant,
                    blocks: vec![
                        tool("c1"),
                        MessageBlock::Text {
                            text: "Answer stays visible".into(),
                        },
                    ],
                    ..Default::default()
                },
                ChatMessage {
                    id: "tool-only".into(),
                    role: MessageRole::Assistant,
                    blocks: vec![tool("c2"), MessageBlock::Text { text: "".into() }],
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("msg-bubble-0").is_some());
        assert!(window.try_find("msg-bubble-1").is_none());
        for i in 0..2 {
            assert!(window.try_find(format!("tool-cluster-{i}")).is_none());
            assert!(window.try_find(format!("tool-row-{i}-0")).is_none());
        }
        for show in [true, false, true] {
            window.press("ctrl-k", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                v.inputs
                    .palette_input
                    .update(cx, |input, cx| input.set_value("tool calls", window, cx));
            });
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_modal, ActiveModal::None);
            assert_eq!(window.try_find("tool-cluster-0").is_some(), show);
            assert_eq!(window.try_find("msg-bubble-1").is_some(), show);
            assert!(window.try_find("tool-row-0-0").is_none());
            if show {
                assert_eq!(window.find("tool-cluster-0").expanded(), Some(false));
                window.click("tool-cluster-0", cx);
                window.render_frame(cx);
                assert_eq!(window.find("tool-row-0-0").expanded(), Some(false));
                window.click("tool-row-0-0", cx);
                window.render_frame(cx);
                assert_eq!(window.find("tool-row-0-0").expanded(), Some(true));
            }
        }
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().id = "other-chat".into();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("tool-cluster-0").is_none());
        assert!(window.try_find("tool-row-0-0").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn chat_urls_open_on_regular_click_and_reject_unsafe_schemes(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        crate::external_url::take_opened_urls();
        for role in [MessageRole::Assistant, MessageRole::User] {
            for with_blocks in [false, true] {
                for (text, expected) in [
                    (
                        "[Browser](https://example.com/a?x=1&y=2)",
                        Some("https://example.com/a?x=1&y=2"),
                    ),
                    (
                        "https://example.com/a_(b)).,;",
                        Some("https://example.com/a_(b)"),
                    ),
                    ("http://example.com/path.", Some("http://example.com/path")),
                    ("[Unsafe](javascript:alert%281%29)", None),
                    ("[Local](file:///etc/passwd)", None),
                ] {
                    view.update(cx, |v, cx| {
                        v.history.messages = vec![ChatMessage {
                            id: format!("url-{role:?}-{with_blocks}-{text}"),
                            role,
                            text: text.into(),
                            blocks: if with_blocks {
                                vec![MessageBlock::Text { text: text.into() }]
                            } else {
                                vec![]
                            },
                            ..Default::default()
                        }];
                        cx.notify();
                    });
                    window.render_frame(cx);
                    if expected.is_some() {
                        window.click_with_options(
                            "msg-bubble-0",
                            gpui_kit::test::ClickOptions::new()
                                .with_offset(gpui_kit::point(px(24.0), px(20.0)))
                                .with_button(MouseButton::Right),
                            cx,
                        );
                        assert!(crate::external_url::take_opened_urls().is_empty());
                        window.press("escape", cx);
                        let bounds = window.find("msg-bubble-0").bounds();
                        let from = bounds.origin + gpui_kit::point(px(24.0), px(20.0));
                        window.drag(from, from + gpui_kit::point(px(30.0), px(0.0)), cx);
                        assert!(
                            crate::external_url::take_opened_urls().is_empty(),
                            "dragging selects without opening"
                        );
                        window.press("escape", cx);
                    }
                    window.click_at("msg-bubble-0", gpui_kit::point(px(24.0), px(20.0)), cx);
                    assert_eq!(
                        crate::external_url::take_opened_urls(),
                        expected.into_iter().collect::<Vec<_>>(),
                        "{role:?}, blocks={with_blocks}, {text}"
                    );
                }
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn renders_rich_chat_blocks_and_toggles_tools_diff_and_todo_drawer(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-rich".into(),
                agent: AgentKind::Claude,
                title: "Rich Chat Test".into(),
                working: true,
                todos_done: 1,
                todos_total: 2,
                ..Default::default()
            });
            let react_wire =
                format_reaction_message(ReactionEmoji::Heart, "a1", "Implementing rich chat")
                    .unwrap();
            v.history.messages = vec![
                ChatMessage {
                    id: "a1".into(),
                    role: MessageRole::Assistant,
                    text: "Implementing rich chat".into(),
                    blocks: vec![
                        MessageBlock::Text {
                            text: "Implementing rich chat\n```rust\nfn answer() -> u32 { 42 }\n```"
                                .into(),
                        },
                        MessageBlock::ToolUse {
                            call_id: "call-1".into(),
                            name: "Edit".into(),
                            summary: "Edited chat_view.rs".into(),
                            detail: "applied patch".into(),
                            status: ToolStatus::Completed,
                            diff: Some(DiffBlock {
                                path: Some("src/chat_view.rs".into()),
                                added: 8,
                                removed: 2,
                                lines: (0..10).map(|i| format!("+added line {i}")).collect(),
                                truncated_lines: 0,
                            }),
                            output: Some("done".into()),
                        },
                    ],
                    todos: vec![
                        TodoItem {
                            content: "Step 1".into(),
                            status: TodoStatus::Completed,
                        },
                        TodoItem {
                            content: "Step 2".into(),
                            status: TodoStatus::InProgress,
                        },
                    ],
                    ..Default::default()
                },
                ChatMessage {
                    id: "u_react".into(),
                    role: MessageRole::User,
                    text: react_wire,
                    ..Default::default()
                },
                ChatMessage {
                    id: "u_fail".into(),
                    role: MessageRole::User,
                    text: "Failed message".into(),
                    ..Default::default()
                },
            ];
            v.record_send_failure(
                "u_fail".into(),
                "Failed message".into(),
                "Offline".into(),
                cx,
            );
        });

        window.render_frame(cx);
        assert!(window.try_find("chat-busy-dots").is_some());
        assert!(window.try_find("chat-todo-pill").is_some());
        assert!(window.try_find("chat-todo-drawer").is_none());
        assert!(window.try_find("retry-send-2").is_some());

        // Open todo drawer
        window.click("chat-todo-pill", cx);
        window.render_frame(cx);
        assert!(window.try_find("chat-todo-drawer").is_some());

        assert!(window.try_find("tool-cluster-0").is_none());
        view.update(cx, |v, cx| {
            assert!(v.toggle_all_tool_steps(cx));
        });
        window.render_frame(cx);
        assert!(window.try_find("tool-cluster-0").is_some());
        assert!(window.try_find("tool-row-0-1").is_none());
        window.click("tool-cluster-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("tool-row-0-1").is_some());

        // Expand tool row -> diff toggle appears -> expand diff
        window.click("tool-row-0-1", cx);
        window.render_frame(cx);
        assert!(window.try_find("diff-toggle-0-1").is_some());
        window.click("diff-toggle-0-1", cx);
        window.render_frame(cx);

        // Fold all tool steps
        view.update(cx, |v, cx| {
            assert!(!v.toggle_all_tool_steps(cx));
        });
        window.render_frame(cx);
        assert!(window.try_find("diff-toggle-0-1").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn header_title_pill_centers_title_without_agent_glyph(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "centered-header".into(),
                title: "Postbox Rust 2".into(),
                agent: AgentKind::Antigravity,
                ..Default::default()
            };
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.set_sidebar_mode_synced(multibot_core::SidebarMode::Hidden, cx);
            cx.notify();
        });
        window.render_frame(cx);

        let pill = window.find("header-title-pill").bounds();
        let text = window.find("header-title-text").bounds();
        assert!((f32::from(text.center().x - pill.center().x)).abs() <= 1.0);
        assert!((f32::from(text.center().y - pill.center().y)).abs() <= 1.0);

        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|text| text.text() == "Postbox Rust 2"));
        assert!(
            !texts
                .iter()
                .any(|text| text.text().contains(AgentKind::Antigravity.glyph()))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn header_action_buttons_paint_matching_pill_outlines(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "header-outlines".into(),
                title: "Header outlines".into(),
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        let assert_pill = |window: &gpui_kit::Window, id: &'static str, background| {
            let bounds = window.find(id).bounds().scale(window.scale_factor());
            let border_width = px(1.0).scale(window.scale_factor());
            let quads = window.painted_quads();
            let has_fill = quads.iter().any(|q| {
                q.bounds == bounds && q.background == gpui_kit::Background::from(background)
            });
            let has_outline = quads.iter().any(|q| {
                q.bounds == bounds
                    && q.border_color == theme::border_subtle()
                    && q.border_widths.top == border_width
                    && q.border_widths.right == border_width
                    && q.border_widths.bottom == border_width
                    && q.border_widths.left == border_width
            });
            assert!(has_fill, "{id} must paint the pill fill");
            assert!(has_outline, "{id} must paint the 1px outline");
        };
        for id in ["header-title-pill", "toggle-inbox", "chat-menu"] {
            assert_pill(window, id, theme::bg_surface());
        }
        for id in ["toggle-inbox", "chat-menu"] {
            window.hover(id, cx);
            window.render_frame(cx);
            assert_pill(window, id, theme::bg_hover());
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: window.find(id).bounds().center(),
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert_pill(window, id, theme::bg_active_row());
            // Release outside the button so its click handler does not run.
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: gpui_kit::point(px(0.0), px(0.0)),
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn empty_chat_has_uniform_floating_chrome_without_welcome_or_inbox_dot(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "empty-chrome".into(),
                title: "Empty chat".into(),
                agent: AgentKind::Claude,
                last_assistant_id: Some("unread".into()),
                last_assistant_ms: Some(now_unix_ms()),
                ..Default::default()
            };
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.set_sidebar_mode_synced(multibot_core::SidebarMode::Open, cx);
            cx.notify();
        });
        window.render_frame(cx);
        for id in [
            "toggle-inbox",
            "chat-menu",
            "attach-file-btn",
            "composer-voice",
            "send-prompt",
        ] {
            assert_eq!(
                window.find(id).bounds().size,
                gpui_kit::size(px(32.0), px(32.0)),
                "{id}"
            );
        }
        let text = gpui_kit::base::test_support::texts(window);
        assert!(
            !text
                .iter()
                .any(|t| t.text().contains("Obsidian Dark GPUI Shell"))
        );
        assert!(!text.iter().any(|t| t.path().contains(&"welcome-md".into())));
        assert!(window.try_find("msg-bubble-0").is_none());
        assert!(window.try_find("chat-busy-dots").is_none());
        let inbox = window.find("toggle-inbox").bounds();
        let menu = window.find("chat-menu").bounds();
        assert_eq!(menu.left() - inbox.right(), px(6.0));
        assert!(!window.painted_quads().iter().any(|q| {
            q.bounds.size == gpui_kit::size(px(5.0), px(5.0)).scale(window.scale_factor())
                && q.background == gpui_kit::Background::from(theme::accent_blue())
        }));
        let panel = window.find("chat-panel-root").bounds();
        let scroll = view.read(cx).chat_state.scroll_handle.bounds();
        assert_eq!(scroll.top(), window.find("chat-top-overlay").bounds().top());
        assert_eq!(
            scroll.bottom(),
            window.find("chat-composer-overlay").bounds().bottom()
        );
        let title = window.find("header-title-pill").bounds();
        assert!((f32::from(title.center().x - panel.center().x)).abs() <= 1.0);
        for id in ["workspace-switcher", "toggle-inbox", "chat-menu"] {
            let bounds = window.find(id).bounds();
            assert!(
                (f32::from(bounds.center().y - title.center().y)).abs() <= 1.0,
                "{id}"
            );
        }
        let composer = window.find("chat-composer-pill").bounds();
        let attach = window.find("attach-file-btn").bounds();
        let send = window.find("send-prompt").bounds();
        assert_eq!(
            attach.left() - composer.left(),
            composer.right() - send.right()
        );
        for id in ["attach-file-btn", "composer-voice", "send-prompt"] {
            assert_eq!(
                window.find(id).bounds().center().y,
                composer.center().y,
                "{id}"
            );
        }
        for id in ["chat-top-overlay", "chat-composer-overlay"] {
            let bounds = window.find(id).bounds().scale(window.scale_factor());
            assert!(
                !window.painted_quads().iter().any(|q| q.bounds == bounds),
                "{id} must have no painted background"
            );
        }
        let sidebar = window.find("sidebar-open").bounds();
        let sessions = window.find("sessions-scroll").bounds();
        assert_eq!(sidebar.top(), sessions.top());
        assert_eq!(sidebar.bottom(), sessions.bottom());
        let version = window.find("gpu-status-card").bounds();
        assert_eq!(version.size.height, px(26.0));
        assert!(version.size.width < sidebar.size.width / 2.0);
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("chat-busy-dots").visible());
        assert_eq!(
            window.find("stop-agent").bounds().size,
            gpui_kit::size(px(32.0), px(32.0))
        );
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("First line\nSecond line\nThird line", window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        let composer = window.find("chat-composer-pill").bounds();
        for id in [
            "attach-file-btn",
            "composer-voice",
            "stop-agent",
            "send-prompt",
        ] {
            assert_eq!(
                window.find(id).bounds().center().y,
                composer.center().y,
                "{id}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn chat_history_scrolls_behind_transparent_top_header_without_clipping(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "transparent-top-header".into(),
                title: "Floating header".into(),
                ..Default::default()
            });
            v.history.messages = chat_scroll_messages();
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        let top_overlay = window.find("chat-top-overlay").bounds();
        let overlay_bounds = top_overlay.scale(window.scale_factor());
        assert!(top_overlay.size.height > px(0.0));
        assert!(
            !window
                .painted_quads()
                .iter()
                .any(|q| q.bounds == overlay_bounds),
            "the floating header overlay must have no painted background"
        );
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert!(scroll.max_offset().y > px(0.0));
        assert_eq!(scroll.bounds().top(), top_overlay.top());
        assert_eq!(
            top_overlay.top(),
            window.find("chat-panel-root").bounds().top()
        );

        view.update(cx, |v, cx| {
            scroll.set_offset(gpui_kit::point(px(0.0), px(0.0)));
            v.chat_state
                .scroll
                .sync_position(f32::from(scroll.max_offset().y));
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(scroll.offset().y, px(0.0));
        let first_bubble = window.find("msg-bubble-0").bounds();
        assert!(first_bubble.top() >= top_overlay.bottom() + px(12.0));

        // Put a bubble inside the header band rather than relying on a bottom-aligned gap.
        view.update(cx, |_, cx| {
            scroll.set_offset(gpui_kit::point(
                px(0.0),
                top_overlay.center().y - first_bubble.center().y,
            ));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(scroll.offset().y < px(0.0));
        assert!(
            (0..40).any(|index| {
                let bubble = window.find(format!("msg-bubble-{index}"));
                bubble.visible()
                    && bubble.bounds().top() < top_overlay.bottom()
                    && bubble.bounds().bottom() > top_overlay.top()
            }),
            "scrolled messages must remain visible behind the floating header"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn chat_companion_overlays_match_the_column_width(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    for (width, fullscreen) in [(1080.0, false), (1440.0, false), (1440.0, true)] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(900.0)));
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.settings.shell_fullscreen = fullscreen;
                v.set_sidebar_mode_synced(multibot_core::SidebarMode::Hidden, cx);
                let session = SessionSummary {
                    id: "gridlines-overlays".into(),
                    title: "Chat overlays".into(),
                    agent: AgentKind::Claude,
                    ..Default::default()
                };
                v.connection.sessions = vec![session.clone()];
                v.selection.selected_session = Some(session);
                cx.notify();
            });
            window.render_frame(cx);
            let composer = window.find("chat-composer-pill").bounds();
            let column_width = if fullscreen {
                window.find("chat-panel-root").bounds().size.width
            } else {
                assert_eq!(composer.size.width, px(960.0));
                px(960.0)
            };
            for (chord, id) in [
                ("/", "slash-picker"),
                ("@", "mention-picker"),
                ("ctrl-f", "chat-find-bar-container"),
            ] {
                view.update(cx, |v, cx| {
                    v.inputs.prompt_input.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                        input.focus(window, cx);
                    });
                    cx.notify();
                });
                window.render_frame(cx);
                window.press(chord, cx);
                window.render_frame(cx);
                let overlay = window.find(id);
                assert!(overlay.visible(), "{id}");
                let bounds = overlay.bounds();
                // Pickers float edge-to-edge with the composer pill; find spans the column.
                let pinned_to_pill = id != "chat-find-bar-container";
                let width = if pinned_to_pill { composer.size.width } else { column_width };
                assert_eq!(bounds.size.width, width, "{id}");
                assert_eq!(bounds.center().x, composer.center().x, "{id}");
                if fullscreen {
                    assert!(bounds.size.width > px(960.0), "{id}");
                }
                if pinned_to_pill || !fullscreen {
                    assert_eq!(bounds.left(), composer.left(), "{id}");
                    assert_eq!(bounds.right(), composer.right(), "{id}");
                }
                window.press("escape", cx);
                window.render_frame(cx);
            }
            view.update(cx, |v, cx| {
                v.selection.selected_session.as_mut().unwrap().agent = AgentKind::Shell;
                v.chat_state.find_open = true;
                cx.notify();
            });
            window.render_frame(cx);
            let shell = window.find("server-shell-panel").bounds();
            let find = window.find("chat-find-bar-container").bounds();
            assert_eq!(find.size.width, shell.size.width);
            assert_eq!(find.center().x, shell.center().x);
            if !fullscreen {
                assert_eq!(find.size.width, px(760.0));
            }
            view.update(cx, |v, cx| {
                v.chat_state.find_open = false;
                cx.notify();
            });
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn chat_column_and_bubbles_keep_their_approved_widths(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    for (width, fullscreen) in [
        (1440.0, false),
        (1440.0, true),
        (679.0, false),
        (559.0, false),
        (390.0, false),
        (390.0, true),
    ] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(900.0)));
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.settings.shell_fullscreen = fullscreen;
                v.set_sidebar_mode_synced(multibot_core::SidebarMode::Hidden, cx);
                let session = SessionSummary {
                    id: "gridlines-widths".into(),
                    title: "Chat widths".into(),
                    agent: AgentKind::Claude,
                    ..Default::default()
                };
                v.chat_state.queued_prompts.insert(
                    v.session_key_for(&session),
                    vec![QueuedTrayRow {
                        message_id: "queued".into(),
                        preview: "Queued message".into(),
                        full_text: "Queued message".into(),
                    }],
                );
                v.selection.selected_session = Some(session);
                v.history.messages = [
                    (MessageRole::User, "Hi".to_string()),
                    (MessageRole::Assistant, "Hello".to_string()),
                    (
                        MessageRole::User,
                        "Long message that should wrap. ".repeat(20),
                    ),
                    (
                        MessageRole::Assistant,
                        "- List item that should wrap. ".repeat(20),
                    ),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (role, text))| ChatMessage {
                    id: format!("width-{i}"),
                    role,
                    text,
                    ..Default::default()
                })
                .collect();
                cx.notify();
            });
            window.render_frame(cx);
            let composer = window.find("chat-composer-pill").bounds();
            let queue = window.find("queued-messages-bar").bounds();
            assert_eq!(composer.size.width, queue.size.width);
            assert_eq!(composer.center().x, queue.center().x);
            if fullscreen && width > 960.0 {
                assert!(composer.size.width > px(960.0));
            } else if width > 960.0 {
                assert_eq!(composer.size.width, px(960.0));
            } else {
                assert!(composer.size.width < px(width));
            }
            for (i, cap) in [(0, 560.0), (1, 680.0), (2, 560.0), (3, 680.0)] {
                let bubble = window.find(format!("msg-bubble-{i}")).bounds();
                assert!(bubble.size.width <= px(cap));
                assert!(
                    bubble.size.width <= composer.size.width + px(8.0),
                    "bubble {i} must fit the column at width {width}: {bubble:?}, composer: {composer:?}"
                );
                if i < 2 {
                    assert!(
                        bubble.size.width < px(200.0),
                        "short bubble must hug its text: {bubble:?}"
                    );
                }
                if !fullscreen && width > 960.0 {
                    if i % 2 == 0 {
                        assert_eq!(bubble.right(), composer.right());
                    } else {
                        assert_eq!(bubble.left(), composer.left());
                    }
                }
            }
        })
        .unwrap();
    }
}

#[test]
fn chat_code_theme_uses_slate_blue_and_preserves_syntax_theme() {
    let style = super::super::blocks::chat_markdown_style();
    assert_eq!(theme::code_inline_text(), rgb(0x93B8E8).into());
    assert_ne!(theme::code_inline_text(), rgb(0xE5E5E5).into());
    assert_ne!(theme::code_inline_text(), theme::accent_blue());
    assert_eq!(style.inline_code.color, Some(theme::code_inline_text()));
    assert_eq!(
        style.inline_code.background_color,
        Some(theme::code_inline_bg())
    );
    assert_eq!(theme::code_inline_bg(), rgb(0x242830).into());
    for background in [
        theme::bg_surface(),
        theme::bg_canvas(),
        theme::bg_user_bubble(),
    ] {
        assert_ne!(theme::code_inline_bg(), background);
    }
    assert_eq!(theme::code_block_text(), rgb(0xB4C6DF).into());
    assert_eq!(style.code_block.text.color, Some(theme::code_block_text()));
    assert_eq!(
        style.highlight_theme,
        gpui_kit::component::highlighter::HighlightTheme::default_dark()
    );
}

#[gpui_kit::test]
fn day_theme_paints_code_on_alabaster_paper_with_light_syntax(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_theme_preference(
            multibot_core::ThemePreference::Day,
            gpui_kit::WindowAppearance::Dark,
            cx,
        );
    });
    let style = super::super::blocks::chat_markdown_style();
    assert!(!style.is_dark);
    assert_eq!(
        style.highlight_theme,
        gpui_kit::component::highlighter::HighlightTheme::default_light()
    );
    assert_eq!(theme::code_inline_text(), rgb(0x1E40AF).into());
    assert_eq!(style.inline_code.color, Some(theme::code_inline_text()));
    assert_eq!(style.code_block.text.color, Some(theme::code_block_text()));
    assert_eq!(theme::code_block_text(), rgb(0x27272A).into());
    assert_eq!(theme::bg_canvas(), rgb(0xF7F6F3).into());
    cx.update(crate::theme::apply_multibot_dark_theme);
    let night = super::super::blocks::chat_markdown_style();
    assert!(night.is_dark);
    assert_eq!(theme::bg_canvas(), rgb(0x0D0D0D).into());
}

#[gpui_kit::test]
fn slate_blue_inline_plain_and_rust_code_paint_together(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        for role in [MessageRole::User, MessageRole::Assistant] {
            view.update(cx, |v, cx| {
                v.history.messages = vec![ChatMessage {
                    id: format!("slate-code-{role:?}"),
                    role,
                    text: "Before `inline_code` after.\n\n```\nplain_code\n```\n\n```rust\nlet x = 1;\n```".into(),
                    ..Default::default()
                }];
                cx.notify();
            });
            window.render_frame(cx);
            let painted = gpui_kit::base::test_support::texts(window);
            for code in ["inline_code", "plain_code", "let x = 1;"] {
                assert!(painted.iter().any(|t| t.visible() && t.text().contains(code)), "missing visible {code}");
            }
            assert!(window.painted_quads().iter().any(|q| {
                q.background == gpui_kit::Background::from(theme::code_inline_bg())
                    && q.bounds.size.width > px(0.0).scale(window.scale_factor())
                    && q.bounds.size.height > px(0.0).scale(window.scale_factor())
            }));
            for code in ["plain_code", "let x = 1;"] {
                window.click(format!("copy-code-0-{:016x}", fnv1a_64(code.as_bytes())), cx);
                assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some(code));
            }
        }
    }).unwrap();
}

#[gpui_kit::test]
fn standalone_chat_skill_and_code_tokens_use_rich_text_without_a_url(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        for role in [MessageRole::User, MessageRole::Assistant] {
            for with_blocks in [false, true] {
                for text in ["/foo_bar", "`inline_code`", "```rust\nlet x = 1;\n```"] {
                    view.update(cx, |v, cx| {
                        v.history.messages = vec![ChatMessage {
                            id: format!("standalone-{role:?}-{with_blocks}-{text}"),
                            role,
                            text: text.into(),
                            blocks: if with_blocks {
                                vec![MessageBlock::Text { text: text.into() }]
                            } else {
                                vec![]
                            },
                            ..Default::default()
                        }];
                        cx.notify();
                    });
                    window.render_frame(cx);
                    if text.starts_with('/') {
                        assert!(window.find("chat-skill-0").visible());
                    } else if text.starts_with("```") {
                        window.click(format!("copy-code-0-{:016x}", fnv1a_64(b"let x = 1;")), cx);
                        assert_eq!(
                            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                            Some("let x = 1;")
                        );
                    } else {
                        let painted = gpui_kit::base::test_support::texts(window);
                        assert!(painted.iter().any(|t| t.text() == "inline_code"));
                        assert!(!painted.iter().any(|t| t.text().contains('`')));
                    }
                }
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn live_subworkers_expand_without_tools_and_stop_idle_animation(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let now = now_unix_ms();
            v.selection.selected_session = Some(SessionSummary {
                id: "owner-workers".into(),
                subworkers: vec![
                    multibot_proto::SubworkerInfo {
                        pid: 101,
                        label: "MBRU-117".into(),
                        ticket: Some("MBRU-117".into()),
                        cwd: Some("/repo/multibot-wt-w5-subworkers".into()),
                        runtime: Some("codex".into()),
                        model: Some("gpt-6.1-sol".into()),
                        started_at_ms: Some(now - 185_000),
                    },
                    multibot_proto::SubworkerInfo {
                        pid: 102,
                        label: "MBRU-116".into(),
                        started_at_ms: Some(now - 45_000),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            });
            assert!(!v.is_active_chat_working());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("chat-live-activity").visible());
        assert!(window.try_find("chat-busy-dots").is_none());
        assert!(window.find("stop-agent").visible());
        assert!(window.find("chat-live-activity-chevron").visible());
        assert!(window.try_find("chat-live-subworkers").is_none());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Ready to chat · 2 workers running")
        );
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        assert!(window.find("chat-live-subworkers").visible());
        assert!(
            window.find("chat-live-activity-steps").bounds().bottom()
                <= window.find("chat-live-activity").bounds().top()
        );
        let texts = gpui_kit::base::test_support::texts(window);
        for expected in [
            "Active workers",
            "MBRU-117 · multibot-wt-w5-subworkers",
            "codex · gpt-6.1-sol",
            "3m",
            "45s",
        ] {
            assert!(
                texts.iter().any(|text| text.text() == expected),
                "missing {expected}: {texts:?}"
            );
        }
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = true;
            v.history.messages = vec![ChatMessage {
                role: MessageRole::Assistant,
                blocks: vec![activity_tool(
                    "read_file",
                    "",
                    "/repo/chat_view.rs",
                    ToolStatus::Running,
                )],
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Reading chat_view.rs · 2 workers")
        );
        assert!(window.find("tool-row-0-0").visible());
        assert!(
            window.find("chat-live-subworkers").bounds().bottom()
                <= window.find("tool-row-0-0").bounds().top()
        );
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = false;
            v.selection
                .selected_session
                .as_mut()
                .unwrap()
                .subworkers
                .clear();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(!view.read(cx).is_active_chat_working());
        assert!(window.try_find("chat-live-activity").is_none());
        assert!(window.try_find("chat-live-subworkers").is_none());
        assert!(view.read(cx).chat_state.busy_dots.is_none());
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(5));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.chat_state.busy_dots.is_none());
        assert!(v.chat_state.busy_timer_key.is_none());
    });
}

#[gpui_kit::test]
fn native_subagents_without_a_pid_each_get_their_own_row(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "native-subagents".into(),
                subworkers: ["Docs auditor", "Bug hunter"]
                    .into_iter()
                    .map(|label| multibot_proto::SubworkerInfo {
                        label: label.into(),
                        runtime: Some("claude".into()),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        let first = window.find("chat-subworker-native-0").bounds();
        let second = window.find("chat-subworker-native-1").bounds();
        assert!(first.bottom() <= second.top());
    })
    .unwrap();
}

#[gpui_kit::test]
fn live_activity_workers_and_many_tool_cards_keep_readable_height(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "worker-tool-layout".into(),
                subworkers: vec![multibot_proto::SubworkerInfo {
                    pid: 101,
                    label: "MBRU-183".into(),
                    runtime: Some("codex".into()),
                    model: Some("gpt-6.1-sol".into()),
                    ..Default::default()
                }],
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                role: MessageRole::Assistant,
                blocks: (0..16)
                    .map(|_| {
                        activity_tool("read_file", "", "/repo/chat_view.rs", ToolStatus::Completed)
                    })
                    .collect(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        assert!(window.find("chat-live-subworkers").bounds().size.height >= px(36.0));
        assert!(window.find("chat-subworker-101").bounds().size.height >= px(24.0));
        assert!(window.find("chat-live-activity-steps").bounds().size.height <= px(221.0));
        let mut visible_rows = 0;
        for block in 0..16 {
            let id = format!("tool-row-0-{block}");
            let card = window.find(format!("tool-card-0-{block}"));
            assert!(
                card.bounds().size.height >= px(24.0),
                "{id} card: {:?}",
                card.bounds()
            );
            let row = window.find(id.clone());
            assert!(
                row.bounds().size.height >= px(24.0),
                "{id}: {:?}",
                row.bounds()
            );
            if row.visible() {
                visible_rows += 1;
            }
        }
        assert!(visible_rows > 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn markdown_tables_and_mermaid_reuse_parses_across_redraws_and_zoom(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "cached-markdown".into(),
                role: MessageRole::Assistant,
                text: "[Plan](multibot-skill://plan)\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n```mermaid\nflowchart LR\nA --> B\n```".into(),
                ..Default::default()
            }];
            cx.notify();
        });
    }).unwrap();
    cx.run_until_parked();
    let (parses, misses) = view.read_with(cx, |v, _| {
        (
            v.chat_state.markdown_parse_count.load(Ordering::SeqCst),
            v.chat_state.markdown_cache.borrow().misses,
        )
    });
    assert!(parses > 0);
    assert!(misses > 0);
    for _ in 0..3 {
        cx.update(|cx| view.update(cx, |v, cx| v.zoom_chat_font(1, cx)));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.chat_state.markdown_parse_count.load(Ordering::SeqCst),
                parses
            );
            assert_eq!(v.chat_state.markdown_cache.borrow().misses, misses);
        });
    }
    cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.history.messages[0]
                .text
                .push_str("\n\nStreaming **new text** and [Next](multibot-skill://next).");
            cx.notify();
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.chat_state.markdown_parse_count.load(Ordering::SeqCst) > parses);
        assert!(v.chat_state.markdown_cache.borrow().misses > misses);
    });
}

// ------------------------------------------------------------------------
// Board-pulse header telemetry (MBRU-453)
// ------------------------------------------------------------------------

#[test]
fn board_pulse_label_warning_and_tooltip_read_the_pulse() {
    let on = multibot_proto::BoardPulse {
        board: "13556".into(),
        open: 2,
        todo: 1,
        doing: 1,
        review: 0,
        other: 0,
        done_1h: 0,
        done_3h: 0,
        done_12h: 2,
        loop_armed: true,
        loop_name: "vstack-board".into(),
        loop_every: "5m".into(),
        ..Default::default()
    };
    assert_eq!(board_pulse_label(&on), "Open 2 · Done 0/0/2 · Loop on");
    assert!(!board_pulse_is_warning(&on));
    assert_eq!(
        board_pulse_tooltip(&on),
        "Board 13556\nOpen: 2 (Todo 1, Doing 1, Review 0, Other 0)\n\
         Done (1h / 3h / 12h): 0 / 0 / 2\nLoop: vstack-board every 5m (armed)"
    );

    let stalled = multibot_proto::BoardPulse {
        loop_armed: false,
        open: 2,
        ..on.clone()
    };
    assert_eq!(board_pulse_label(&stalled), "Open 2 · Done 0/0/2 · Loop off");
    assert!(board_pulse_is_warning(&stalled));
    assert!(board_pulse_tooltip(&stalled).ends_with("Loop: off"));

    let idle = multibot_proto::BoardPulse {
        open: 0,
        ..stalled.clone()
    };
    assert!(!board_pulse_is_warning(&idle));

    let unnamed = multibot_proto::BoardPulse {
        loop_armed: true,
        ..Default::default()
    };
    assert_eq!(
        board_pulse_tooltip(&unnamed),
        "Board pulse\nOpen: 0 (Todo 0, Doing 0, Review 0, Other 0)\n\
         Done (1h / 3h / 12h): 0 / 0 / 0\nLoop: armed"
    );
    let every_only = multibot_proto::BoardPulse {
        loop_armed: true,
        loop_every: "5m".into(),
        ..Default::default()
    };
    assert!(board_pulse_tooltip(&every_only).ends_with("Loop: every 5m (armed)"));
    let named_only = multibot_proto::BoardPulse {
        loop_armed: true,
        loop_name: "vstack-board".into(),
        ..Default::default()
    };
    assert!(board_pulse_tooltip(&named_only).ends_with("Loop: vstack-board (armed)"));
}

#[gpui_kit::test]
fn chat_header_renders_board_pulse_pill_beside_workers_and_hides_when_absent(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "board-pulse-header".into(),
                title: "Board pulse header".into(),
                ..Default::default()
            };
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("header-title-pill").is_some());
        assert!(window.try_find("header-subworkers").is_none());
        assert!(window.try_find("header-board-pulse").is_none());

        // Workers plus an armed loop: both pills appear and the board reads calm.
        view.update(cx, |v, cx| {
            let session = v.selection.selected_session.as_mut().unwrap();
            session.subworkers = vec![
                multibot_proto::SubworkerInfo {
                    pid: 101,
                    label: "MBRU-453".into(),
                    ..Default::default()
                },
                multibot_proto::SubworkerInfo {
                    pid: 102,
                    label: "MBRU-454".into(),
                    ..Default::default()
                },
            ];
            session.board_pulse = Some(multibot_proto::BoardPulse {
                board: "13556".into(),
                open: 2,
                done_12h: 2,
                loop_armed: true,
                loop_name: "vstack-board".into(),
                loop_every: "5m".into(),
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("header-subworkers").visible());
        let pulse = window.find("header-board-pulse");
        assert!(pulse.visible());
        assert_eq!(pulse.value(), Some("normal"));
        let title = window.find("header-title-pill").bounds();
        let workers = window.find("header-subworkers").bounds();
        assert!(workers.origin.x >= title.right());
        assert!(pulse.bounds().origin.x >= workers.right());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Open 2 · Done 0/0/2 · Loop on")
        );

        // A stalled board turns amber without moving the pill.
        view.update(cx, |v, cx| {
            v.selection
                .selected_session
                .as_mut()
                .unwrap()
                .board_pulse
                .as_mut()
                .unwrap()
                .loop_armed = false;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("header-board-pulse").value(), Some("warning"));
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Open 2 · Done 0/0/2 · Loop off")
        );

        // Nothing open means nothing is stalled, so the pill calms down again.
        view.update(cx, |v, cx| {
            v.selection
                .selected_session
                .as_mut()
                .unwrap()
                .board_pulse
                .as_mut()
                .unwrap()
                .open = 0;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("header-board-pulse").value(), Some("normal"));

        // Dropping the pulse removes the pill entirely.
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().board_pulse = None;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("header-board-pulse").is_none());
    })
    .unwrap();
}

fn proactive_every(interval_mins: u32, goal: &str) -> multibot_proto::ProactiveConfig {
    multibot_proto::ProactiveConfig {
        enabled: true,
        interval_mins,
        goal: goal.into(),
        last_run_ms: None,
        next_run_ms: None,
    }
}

#[test]
fn proactive_tooltip_names_the_cadence_and_the_goal_when_there_is_one() {
    for (config, expected) in [
        (proactive_every(60, ""), "Proactive · every 1h"),
        (proactive_every(1440, "  "), "Proactive · daily"),
        (
            proactive_every(30, " Watch CI "),
            "Proactive · every 30m\nGoal: Watch CI",
        ),
    ] {
        assert_eq!(proactive_tooltip(&config), expected);
    }
}

#[gpui_kit::test]
fn chat_header_shows_the_proactive_cadence_and_opens_the_picker(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let select = |proactive: Option<multibot_proto::ProactiveConfig>,
                      cx: &mut gpui_kit::App| {
            view.update(cx, |v, cx| {
                let session = SessionSummary {
                    id: "proactive-header".into(),
                    title: "Proactive header".into(),
                    agent: AgentKind::Claude,
                    source_path: "/tmp/proactive-header.jsonl".into(),
                    proactive,
                    ..Default::default()
                };
                v.connection.sessions = vec![session.clone()];
                v.selection.selected_session = Some(session);
                cx.notify();
            });
        };
        let off = multibot_proto::ProactiveConfig {
            enabled: false,
            ..proactive_every(60, "")
        };
        for hidden in [None, Some(off)] {
            select(hidden, cx);
            window.render_frame(cx);
            assert!(window.try_find("header-title-pill").is_some());
            assert!(window.try_find("header-proactive").is_none());
        }

        select(Some(proactive_every(60, "Watch CI")), cx);
        window.render_frame(cx);
        let pill = window.find("header-proactive");
        assert!(pill.visible());
        assert!(pill.bounds().left() >= window.find("header-title-pill").bounds().right());
        let pill_id = gpui_kit::ElementId::from("header-proactive");
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "1h" && text.path().contains(&pill_id))
        );

        window.click("header-proactive", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, crate::state::ActiveModal::Palette);
        assert!(matches!(
            v.palette_state.mode,
            crate::palette::PaletteMode::ProactivePicker { .. }
        ));
    })
    .unwrap();
}
