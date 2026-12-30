use super::*;

#[test]
fn hidden_tool_only_messages_do_not_offset_find_quotes_or_navigation() {
    let tool = ChatMessage {
        id: "tool-only".into(),
        role: MessageRole::Assistant,
        blocks: vec![MessageBlock::ToolUse {
            call_id: "call".into(),
            name: "exec".into(),
            summary: "Run".into(),
            detail: "details".into(),
            status: ToolStatus::Completed,
            diff: None,
            output: None,
        }],
        ..Default::default()
    };
    let messages = vec![
        tool,
        ChatMessage {
            id: "answer".into(),
            role: MessageRole::Assistant,
            text: "Visible answer".into(),
            ..Default::default()
        },
    ];
    let empty = HashMap::new();
    for (show, expected) in [(false, 0), (true, 1)] {
        let visible = project_visible_messages_with_overrides(&messages, &empty, &empty, show);
        assert_eq!(visible.len(), expected + 1);
        let mut state = ChatViewState::default();
        state.update_find_query("Visible answer", &messages, show);
        assert_eq!(state.find_matches, vec![expected]);
        assert_eq!(
            find_visible_quote_target(&messages, &empty, &empty, Some("answer"), "", show),
            Some(expected)
        );
        assert_eq!(
            state.handle_empty_composer_nav_key("up", true, visible.len(), false, false),
            MessageNavOutcome::FocusMoved(Some(expected))
        );
    }
}

#[gpui_kit::test]
fn busy_indicator_has_three_readable_dots_and_disappears_when_idle(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "busy-dots".into(),
                working: true,
                ..Default::default()
            });
            cx.notify();
        });
        for phase in 0..3 {
            view.update(cx, |v, cx| {
                v.sync_busy_dots_timer(cx);
                v.chat_state
                    .busy_dots
                    .as_ref()
                    .unwrap()
                    .update(cx, |dots, cx| {
                        dots.phase = phase;
                        cx.notify();
                    });
                cx.notify();
            });
            window.render_frame(cx);
            let indicator = window.find("chat-busy-dots");
            assert!(indicator.visible());
            assert_eq!(indicator.bounds().size.height, px(14.0));
            let mut previous = None;
            for index in 0..3 {
                let dot = window.find(format!("chat-busy-dot-{index}"));
                assert!(dot.visible());
                assert_eq!(dot.bounds().size, gpui_kit::size(px(5.0), px(5.0)));
                let peak = window.find(format!("chat-busy-dot-{phase}"));
                assert_eq!(
                    dot.bounds().top() - peak.bounds().top(),
                    px(if index == phase { 0.0 } else { 3.0 })
                );
                if let Some(right) = previous {
                    assert_eq!(dot.bounds().left() - right, px(6.0));
                }
                previous = Some(dot.bounds().right());
            }
            assert!(window.try_find("chat-busy-dot-3").is_none());
            assert!(
                !gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text
                        .path()
                        .contains(&gpui_kit::ElementId::from("chat-busy-dots")))
            );
        }
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = false;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-busy-dots").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn prompt_echo_does_not_leave_chat_without_reply_or_busy_dots(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "awaiting".into(),
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            v.record_pending_sent_message(&host, &session, "local".into(), "hello".into());
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::HistoryAppend {
                    session_id: session.id,
                    messages: vec![ChatMessage {
                        id: "echo".into(),
                        role: MessageRole::User,
                        text: "hello".into(),
                        ..Default::default()
                    }],
                    latest_offset: None,
                    working: Some(false),
                    todos: vec![],
                    probe_sha256: None,
                },
                cx,
            );
            assert!(v.history.pending_sent_messages.is_empty());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window.try_find("chat-busy-dots").is_some(),
            "the echo is not the assistant reply"
        );
    })
    .unwrap();
}

#[test]
fn activity_labels_are_short_plain_english_and_only_describe_current_turn() {
    for (name, summary, detail, expected) in [
        (
            "read_file",
            "",
            r#"{"file_path":"/home/project/src/main.rs"}"#,
            "Reading main.rs",
        ),
        ("Read", "Read C:\\project\\main.rs", "", "Reading main.rs"),
        ("view_file", "", "", "Reading files"),
        (
            "read_file",
            r#"{"path":"/tmp/source.rs"}"#,
            "",
            "Reading source.rs",
        ),
        (
            "run_command",
            "Checking dependencies",
            "",
            "Checking dependencies",
        ),
        ("MultiEdit", "", "/tmp/main.rs", "Editing main.rs"),
        (
            "run_command",
            "Running tests",
            "cargo test",
            "Running tests",
        ),
        ("Bash", r#"{"command":"cargo test"}"#, "", "Running command"),
        ("WebSearch", "", "", "Searching the web"),
        ("Grep", "", "", "Searching codebase"),
        ("Agent", "", "", "Running helper agent"),
        ("Thinking", "private reasoning", "", "Thinking"),
        ("System", "", "", "Updating context"),
        ("Checkpoint", "", "", "Updating context"),
    ] {
        assert_eq!(
            tool_activity_label(name, summary, detail),
            expected,
            "{name}"
        );
    }
    let mut messages = vec![
        ChatMessage {
            blocks: vec![activity_tool(
                "Read",
                "",
                "/tmp/old.rs",
                ToolStatus::Running,
            )],
            ..Default::default()
        },
        ChatMessage {
            role: MessageRole::User,
            text: "new turn".into(),
            ..Default::default()
        },
    ];
    assert_eq!(activity_label(&messages), "Thinking");
    messages.push(ChatMessage {
        blocks: vec![
            activity_tool("Read", "", "/tmp/new.rs", ToolStatus::Running),
            activity_tool("Bash", "Running tests", "", ToolStatus::Completed),
            activity_tool("Checkpoint", "", "", ToolStatus::Running),
        ],
        ..Default::default()
    });
    assert_eq!(activity_label(&messages), "Reading new.rs");
    if let MessageBlock::ToolUse { status, .. } = &mut messages[2].blocks[0] {
        *status = ToolStatus::Completed;
    }
    assert_eq!(activity_label(&messages), "Running tests");
}

#[gpui_kit::test]
fn live_activity_expands_only_current_turn_steps_with_tools_hidden(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "live-steps".into(),
                working: true,
                ..Default::default()
            });
            v.history.messages = vec![
                ChatMessage {
                    id: "old".into(),
                    role: MessageRole::Assistant,
                    blocks: vec![activity_tool(
                        "read_file",
                        "",
                        "old.rs",
                        ToolStatus::Completed,
                    )],
                    ..Default::default()
                },
                ChatMessage {
                    id: "prompt".into(),
                    role: MessageRole::User,
                    text: "Check the file".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "current".into(),
                    role: MessageRole::Assistant,
                    blocks: vec![
                        activity_tool("read_file", "", "current.rs", ToolStatus::Completed),
                        activity_tool("thinking", "", "Consider the result", ToolStatus::Completed),
                    ],
                    ..Default::default()
                },
                ChatMessage {
                    id: "system".into(),
                    role: MessageRole::System,
                    blocks: vec![activity_tool(
                        "system",
                        "",
                        "System activity",
                        ToolStatus::Running,
                    )],
                    ..Default::default()
                },
            ];
            assert!(!v.show_tool_calls());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-live-activity-steps").is_none());
        assert!(window.try_find("tool-row-2-0").is_none());
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.live_activity_expanded);
        assert!(!view.read(cx).show_tool_calls());
        assert!(window.try_find("tool-row-0-0").is_none());
        for id in ["tool-row-2-0", "tool-row-2-1", "tool-row-3-0"] {
            assert!(window.find(id).visible());
        }
        window.click("tool-row-2-0", cx);
        window.render_frame(cx);
        assert!(window.find("tool-detail-2-0").visible());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Full tool output")
        );
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.live_activity_expanded);
        assert!(window.try_find("chat-live-activity-steps").is_none());
        assert!(window.try_find("tool-row-2-0").is_none());

        view.update(cx, |v, cx| {
            assert!(v.toggle_all_tool_steps(cx));
        });
        window.render_frame(cx);
        for id in ["tool-cluster-0", "tool-cluster-2", "tool-cluster-3"] {
            window.click(id, cx);
            window.render_frame(cx);
        }
        for id in [
            "tool-row-0-0",
            "tool-row-2-0",
            "tool-row-2-1",
            "tool-row-3-0",
        ] {
            assert!(window.try_find(id).is_some());
        }
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        assert!(window.try_find("chat-live-activity-steps").is_some());
        view.update(cx, |v, cx| {
            let host = v.active_session_host().to_string();
            v.select_session_on_host(
                host,
                SessionSummary {
                    id: "next-chat".into(),
                    working: true,
                    ..Default::default()
                },
                cx,
            );
            assert!(!v.chat_state.live_activity_expanded);
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-live-activity-steps").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn plain_thinking_without_steps_is_not_clickable_and_renders_no_empty_panel(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "plain-thinking".into(),
                working: true,
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "prompt".into(),
                role: MessageRole::User,
                text: "Check the file".into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        let row = window.find("chat-live-activity");
        assert!(row.visible());
        assert!(row.role().is_none());
        assert!(row.expanded().is_none());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Thinking")
        );
        assert!(window.try_find("chat-live-activity-chevron").is_none());
        assert!(window.try_find("chat-live-activity-steps").is_none());
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.live_activity_expanded);
        assert!(window.try_find("chat-live-activity-steps").is_none());

        view.update(cx, |v, cx| {
            v.history.messages.push(ChatMessage {
                id: "step".into(),
                role: MessageRole::Assistant,
                blocks: vec![activity_tool(
                    "read_file",
                    "",
                    "current.rs",
                    ToolStatus::Running,
                )],
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("chat-live-activity-chevron").visible());
        assert!(window.find("chat-live-activity").role().is_some());
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.live_activity_expanded);
        assert_eq!(window.find("chat-live-activity").expanded(), Some(true));
        assert!(window.find("chat-live-activity-steps").visible());
        assert!(window.find("tool-row-1-0").visible());

        // An open panel must not stay behind, empty, when the next turn has no steps yet.
        view.update(cx, |v, cx| {
            v.history.messages.push(ChatMessage {
                id: "next-prompt".into(),
                role: MessageRole::User,
                text: "And the next one".into(),
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("chat-live-activity").role().is_none());
        assert!(window.try_find("chat-live-activity-chevron").is_none());
        assert!(window.try_find("chat-live-activity-steps").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn live_activity_and_busy_timer_follow_active_session_and_surface(cx: &mut TestAppContext) {
    use std::time::Duration;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "activity".into(),
                working: true,
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                role: MessageRole::Assistant,
                blocks: vec![activity_tool(
                    "read_file",
                    "",
                    "/tmp/chat.rs",
                    ToolStatus::Running,
                )],
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-activity-pill").is_none());
        assert!(window.find("chat-live-activity").visible());
        assert!(window.find("chat-activity-label").visible());
        assert!(window.find("chat-busy-dots").visible());
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        let footer_slot = scroll.bounds_for_item(scroll.children_count() - 1).unwrap();
        let activity_bounds = window.find("chat-live-activity-container").bounds();
        assert_eq!(
            activity_bounds.origin.y,
            footer_slot.origin.y + scroll.offset().y,
            "the uncached activity row must keep its vertical position in scroll content"
        );
        assert_eq!(
            activity_bounds.center().x,
            footer_slot.center().x + scroll.offset().x,
            "the activity row must retain its max-width centering"
        );
        assert!(
            !gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Agent is working")
        );
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Reading chat.rs"),
            "texts: {:?}",
            gpui_kit::base::test_support::texts(window)
                .iter()
                .map(|t| t.text())
                .collect::<Vec<_>>()
        );
        assert!(view.read(cx).chat_state.busy_dots.is_some());
        for id in ["stop-agent", "send-prompt"] {
            let button = window.find(id);
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|q| q.bounds == button.bounds().scale(window.scale_factor())
                        && q.background == gpui_kit::Background::from(rgb(0x262626)))
            );
        }
    })
    .unwrap();
    cx.run_until_parked();
    let initial_messages_renders = view.read_with(cx, |v, _| v.chat_state.messages_render_count);
    assert!(initial_messages_renders > 0);
    cx.executor().advance_clock(Duration::from_millis(320));
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.chat_state.messages_render_count),
        initial_messages_renders,
        "busy-dot animation must reuse the cached chat messages"
    );
    assert_eq!(
        view.read_with(cx, |v, cx| v
            .chat_state
            .busy_dots
            .as_ref()
            .unwrap()
            .read(cx)
            .phase),
        1
    );
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let host = v.active_session_host().to_string();
            let session = SessionSummary {
                id: "other-active-chat".into(),
                working: true,
                ..Default::default()
            };
            let key = canonical_session_key(&host, session.agent, &session.id);
            v.select_session_on_host(host, session, cx);
            assert_eq!(v.chat_state.busy_timer_key.as_ref(), Some(&key));
            assert_eq!(v.chat_state.busy_dots.as_ref().unwrap().read(cx).phase, 0);
            v.set_main_surface(MainSurface::Inbox);
            assert!(v.chat_state.busy_dots.is_none());
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.set_main_surface(MainSurface::Chat);
            v.selection.selected_session.as_mut().unwrap().working = false;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.busy_dots.is_none());
        assert!(window.try_find("chat-activity-pill").is_none());
        assert!(window.try_find("chat-busy-dots").is_none());
        assert!(window.try_find("stop-agent").is_none());
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.chat_state.busy_dots.is_none());
        assert!(v.chat_state.busy_timer_key.is_none());
    });
}

#[gpui_kit::test]
fn awaiting_turn_ends_on_reply_error_stop_or_explicit_end_without_reply(cx: &mut TestAppContext) {
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "turn".into(),
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let old = ChatMessage {
                id: "old".into(),
                role: MessageRole::Assistant,
                text: "Previous answer".into(),
                ..Default::default()
            };
            v.history.messages = vec![old.clone()];
            v.record_pending_sent_message(&host, &session, "send".into(), "hello".into());
            v.observe_turn_history(&key, &[old], Some(false));
            assert!(
                v.is_active_chat_working(),
                "a stale history refresh is not a reply"
            );
            v.selection.selected_session.as_mut().unwrap().working = false;
            v.observe_turn_history(
                &key,
                &[ChatMessage {
                    role: MessageRole::Assistant,
                    blocks: vec![activity_tool("Thinking", "", "", ToolStatus::Completed)],
                    ..Default::default()
                }],
                None,
            );
            assert!(
                v.is_active_chat_working(),
                "tool-only activity is not a text reply"
            );
            v.observe_turn_history(
                &key,
                &[ChatMessage {
                    id: "reply".into(),
                    role: MessageRole::Assistant,
                    blocks: vec![MessageBlock::Text {
                        text: "Answer".into(),
                    }],
                    ..Default::default()
                }],
                None,
            );
            assert!(!v.is_active_chat_working());
            v.record_pending_sent_message(&host, &session, "send2".into(), "again".into());
            v.handle_daemon_server_event(
                ServerEvent::HistoryAppend {
                    session_id: session.id.clone(),
                    messages: vec![],
                    latest_offset: None,
                    working: Some(true),
                    todos: vec![],
                    probe_sha256: None,
                },
                cx,
            );
            v.handle_daemon_server_event(
                ServerEvent::HistoryAppend {
                    session_id: session.id.clone(),
                    messages: vec![],
                    latest_offset: None,
                    working: Some(false),
                    todos: vec![],
                    probe_sha256: None,
                },
                cx,
            );
            assert!(!v.is_active_chat_working());
            assert_eq!(v.chat_state.turn_notices.get(&key), None);
            assert!(!v.chat_state.awaiting_reply_sessions.contains_key(&key));
            assert!(!v.selection.selected_session.as_ref().unwrap().working);
            assert!(v.chat_state.busy_dots.is_none());
            assert!(v.chat_state.busy_timer_key.is_none());
            assert!(
                v.history.pending_sent_messages[&key]
                    .iter()
                    .all(|sent| !sent.awaiting_reply)
            );
            v.record_pending_sent_message(&host, &session, "send3".into(), "again".into());
            v.record_send_failure("send3".into(), "again".into(), "Agent exited".into(), cx);
            assert!(!v.is_active_chat_working());
            v.record_pending_sent_message(&host, &session, "send4".into(), "again".into());
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            v.connection.daemon_tx = Some(tx);
            assert!(v.interrupt_active_session(cx));
            assert!(!v.is_active_chat_working());
            assert_eq!(
                v.chat_state.turn_notices.get(&key).map(String::as_str),
                Some("Stopped")
            );
            v.record_pending_sent_message(&host, &session, "send5".into(), "try again".into());
            v.handle_daemon_server_event(
                ServerEvent::HistoryAppend {
                    session_id: session.id.clone(),
                    messages: vec![],
                    latest_offset: None,
                    working: Some(false),
                    todos: vec![],
                    probe_sha256: None,
                },
                cx,
            );
            assert!(
                !v.is_active_chat_working(),
                "an explicit process exit is terminal even without a start event"
            );
            assert_eq!(v.chat_state.turn_notices.get(&key), None);
            assert!(!v.chat_state.awaiting_reply_sessions.contains_key(&key));
            assert!(!v.selection.selected_session.as_ref().unwrap().working);
            assert!(v.chat_state.busy_dots.is_none());
            assert!(v.chat_state.busy_timer_key.is_none());
            assert!(
                v.history.pending_sent_messages[&key]
                    .iter()
                    .all(|sent| !sent.awaiting_reply)
            );
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-turn-notice").is_none());
        assert!(window.try_find("chat-busy-dots").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn hidden_native_activity_including_thinking_expands_with_detail_and_output(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "hidden-activity".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "tools".into(),
                role: MessageRole::Assistant,
                blocks: ["Thinking", "System", "Checkpoint", "read_file"]
                    .into_iter()
                    .map(|name| activity_tool(name, "", "Full tool detail", ToolStatus::Completed))
                    .collect(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("msg-bubble-0").is_none());
        view.update(cx, |v, cx| {
            v.toggle_all_tool_steps(cx);
        });
        window.render_frame(cx);
        window.click("tool-cluster-0", cx);
        window.render_frame(cx);
        for block in 0..4 {
            let id = format!("tool-row-0-{block}");
            assert_eq!(window.find(id.clone()).expanded(), Some(false));
            window.click(id.clone(), cx);
            window.render_frame(cx);
            assert_eq!(window.find(id).expanded(), Some(true));
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts.iter().any(|t| t.text() == "Full tool detail"),
                "texts: {:?}",
                texts.iter().map(|t| t.text()).collect::<Vec<_>>()
            );
            assert!(texts.iter().any(|t| t.text() == "Full tool output"));
        }
        view.update(cx, |v, cx| {
            v.toggle_all_tool_steps(cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("msg-bubble-0").is_none());
    })
    .unwrap();
}

#[test]
fn tool_only_messages_of_every_activity_role_follow_show_tools() {
    let messages: Vec<_> = [
        MessageRole::Assistant,
        MessageRole::System,
        MessageRole::Tool,
    ]
    .into_iter()
    .map(|role| ChatMessage {
        role,
        blocks: vec![activity_tool("Thinking", "", "", ToolStatus::Running)],
        ..Default::default()
    })
    .collect();
    let empty = HashMap::new();
    assert!(project_visible_messages_with_overrides(&messages, &empty, &empty, false).is_empty());
    assert_eq!(
        project_visible_messages_with_overrides(&messages, &empty, &empty, true).len(),
        3
    );
}

#[gpui_kit::test]
fn live_activity_flows_with_history_and_follows_above_transparent_composer(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "scrolling-activity".into(),
                working: false,
                ..Default::default()
            };
            let key = v.session_key_for(&session);
            v.chat_state.turn_notices.insert(key, "Stopped".into());
            v.selection.selected_session = Some(session);
            v.history.messages = chat_scroll_messages();
            v.history.messages.push(ChatMessage {
                id: "tool".into(),
                role: MessageRole::Assistant,
                blocks: vec![activity_tool(
                    "Bash",
                    "Run tests",
                    "cargo test",
                    ToolStatus::Running,
                )],
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("chat-live-activity").is_none());
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = true;
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.scroll_handle.offset().y,
            -view.read(cx).chat_state.scroll_handle.max_offset().y
        );
        assert!(window.try_find("chat-turn-notice").is_none());
        let row = window.find("chat-live-activity").bounds();
        let input = window.find("prompt-input").bounds();
        let overlay = window.find("chat-composer-overlay").bounds();
        let scroll = view.read(cx).chat_state.scroll_handle.bounds();
        assert_eq!(scroll.bottom(), overlay.bottom());
        assert!(row.bottom() <= overlay.top());
        assert!(window.find("msg-bubble-39").bounds().bottom() <= row.top());
        assert!(view.read(cx).chat_state.scroll.follow_bottom);
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.find("chat-live-activity-steps").visible());
        assert!(
            window.find("chat-live-activity-steps").bounds().bottom()
                <= window.find("chat-live-activity").bounds().top()
        );
        assert!(window.find("chat-live-activity").bounds().bottom() <= overlay.top());
        assert_eq!(window.find("prompt-input").bounds(), input);
        window.click("chat-live-activity", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("chat-live-activity-steps").is_none());
        view.update(cx, |v, cx| {
            v.chat_state
                .scroll_handle
                .set_offset(gpui_kit::point(px(0.0), px(0.0)));
            v.chat_state.scroll.sync_position(1000.0);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(!window.find("chat-live-activity").visible());
        assert!(window.find("chat-live-activity").bounds().top() > scroll.bottom());
        assert!(window.find("chat-jump-to-bottom-btn").bounds().bottom() <= overlay.top());
        window.click("chat-jump-to-bottom-btn", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.find("chat-live-activity").visible());
        assert!(window.find("chat-live-activity").bounds().bottom() <= overlay.top());
        window.click("prompt-input", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.scroll.follow_bottom);
    })
    .unwrap();
}

#[gpui_kit::test]
fn turn_notices_ignore_mid_turn_idle_snapshots_and_clear_on_work_or_reply(cx: &mut TestAppContext) {
    use multibot_proto::ServerEvent;
    let (_, view) = open_test_chat_window(cx);
    view.update(cx, |v, _| {
        let session = SessionSummary {
            id: "notice".into(),
            ..Default::default()
        };
        let host = v.active_session_host().to_string();
        let key = v.session_key_for(&session);
        v.selection.selected_session = Some(session.clone());
        v.begin_awaiting_reply(&key, &host, &session, "send", "hello", &[]);
        v.observe_turn_history(&key, &[], Some(true));
        let tool = ChatMessage {
            role: MessageRole::Assistant,
            blocks: vec![activity_tool(
                "Bash",
                "Run tests",
                "",
                ToolStatus::Completed,
            )],
            ..Default::default()
        };
        v.observe_turn_history(&key, &[tool], Some(false));
        assert!(v.chat_state.awaiting_reply_sessions.contains_key(&key));
        assert!(!v.chat_state.turn_notices.contains_key(&key));
        v.finish_turn_without_reply(&key, "Stopped");
        v.observe_turn_event(
            &host,
            &ServerEvent::SessionUpdated {
                session: SessionSummary {
                    working: true,
                    ..session.clone()
                },
            },
        );
        assert!(!v.chat_state.turn_notices.contains_key(&key));
        v.chat_state
            .turn_notices
            .insert(key.clone(), "Stopped".into());
        v.observe_turn_event(
            &host,
            &ServerEvent::Sessions {
                sessions: vec![SessionSummary {
                    working: true,
                    ..session.clone()
                }],
            },
        );
        assert!(!v.chat_state.turn_notices.contains_key(&key));
        v.chat_state
            .turn_notices
            .insert(key.clone(), "Stopped".into());
        v.observe_turn_event(
            &host,
            &ServerEvent::HistoryAppend {
                session_id: session.id.clone(),
                messages: vec![ChatMessage {
                    role: MessageRole::Assistant,
                    text: "Answer".into(),
                    ..Default::default()
                }],
                working: Some(false),
                latest_offset: None,
                todos: vec![],
                probe_sha256: None,
            },
        );
        assert!(!v.chat_state.turn_notices.contains_key(&key));
        v.chat_state
            .turn_notices
            .insert(key.clone(), "Stopped".into());
        v.begin_awaiting_reply(&key, &host, &session, "send2", "hello", &[]);
        assert!(!v.chat_state.turn_notices.contains_key(&key));
    });
}

#[test]
fn command_activity_strips_repeated_verbs_case_insensitively() {
    for summary in [
        "Run tests",
        "Ran tests",
        "Running tests",
        "Ran Run tests",
        "RUNNING run tests",
        "rAn rUnNiNg RUN tests",
    ] {
        assert_eq!(
            tool_activity_label("Bash", summary, ""),
            "Running tests",
            "{summary}"
        );
    }
}

#[gpui_kit::test]
fn parent_reply_remains_visible_alongside_one_worker(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "one-worker".into(),
                subworkers: vec![multibot_proto::SubworkerInfo {
                    pid: 101,
                    ..Default::default()
                }],
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|t| t.text() == "Ready to chat · 1 worker running")
        );
        assert!(window.try_find("chat-busy-dots").is_none());
        assert!(window.find("stop-agent").visible());
        assert!(view.read(cx).chat_state.busy_dots.is_none());
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|t| t.text() == "Thinking · 1 worker")
        );
        assert!(window.find("chat-busy-dots").visible());
        assert!(window.find("stop-agent").visible());
        view.update(cx, |v, cx| {
            let session = v.selection.selected_session.as_mut().unwrap();
            session.working = false;
            session.subworkers.clear();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-busy-dots").is_none());
        assert!(window.try_find("stop-agent").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pending_delivery_followup_waits_without_hiding_confirmed_activity(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "busy-delivery".into(),
                agent: AgentKind::Antigravity,
                working: true,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            v.history.messages = vec![
                ChatMessage {
                    id: "confirmed".into(),
                    role: MessageRole::User,
                    text: "First prompt".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "tool".into(),
                    role: MessageRole::Assistant,
                    blocks: vec![activity_tool(
                        "read_file",
                        "",
                        "/repo/main.rs",
                        ToolStatus::Running,
                    )],
                    ..Default::default()
                },
            ];
            let host = v.active_session_host().to_string();
            v.record_pending_sent_message(
                &host,
                &session,
                "followup".into(),
                "Second prompt".into(),
            );
            v.chat_state.live_activity_expanded = true;
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == "Reading main.rs"));
        assert!(!texts.iter().any(|t| matches!(
            t.text(),
            "Not received yet · Resend" | "Sending to agent…" | "Waiting for agent to receive…"
        )));
        assert!(window.try_find("pending-delivery-2").is_none());
        assert!(window.find("msg-bubble-2").visible());
        assert!(window.find("tool-row-1-0").visible());
        view.update(cx, |v, cx| {
            v.history.messages[1].blocks = vec![activity_tool(
                "thinking",
                "",
                "Still reasoning",
                ToolStatus::Running,
            )];
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == "Thinking"));
        assert!(!texts.iter().any(|t| matches!(
            t.text(),
            "Sending…" | "Waiting for current turn…" | "Not received yet · Resend"
        )));

        view.update(cx, |v, cx| {
            v.history.messages[1].blocks.clear();
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == "Thinking"));
        assert!(!texts.iter().any(|t| matches!(
            t.text(),
            "Sending…" | "Waiting for current turn…" | "Not received yet · Resend"
        )));

        assert!(window.find("msg-bubble-2").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn activity_failure_after_acceptance_preserves_credit_error(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "credit-error".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            v.begin_awaiting_reply(&key, &host, &session, "prompt", "Hello", &[]);
            v.selection.last_dispatched_prompt = Some(("prompt".into(), "Hello".into()));
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::SendAccepted {
                    session_id: session.id.clone(),
                    queue_id: None,
                    client_request_id: None,
                    detail: String::new(),
                },
                cx,
            );
            assert!(v.selection.last_dispatched_prompt.is_none());
            let detail = "Agent exited with exit status: 1: Credit balance is too low";
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::PromptStatus {
                    session_id: session.id,
                    message_id: String::new(),
                    status: "failed".into(),
                    detail: detail.into(),
                    preview: None,
                },
                cx,
            );
            assert_eq!(
                v.chat_state.turn_notices.get(&key).map(String::as_str),
                Some(detail)
            );
            assert_eq!(v.notice.as_deref(), Some(detail));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn stop_stays_visible_and_sends_interrupt_when_only_subworkers_run(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "worker-only".into(),
                working: false,
                subworkers: vec![multibot_proto::SubworkerInfo {
                    pid: 12345,
                    ..Default::default()
                }],
                ..Default::default()
            });
            v.connection.daemon_tx = Some(tx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("stop-agent").visible());
        for _ in 0..2 {
            window.click("stop-agent", cx);
            assert!(matches!(rx.try_recv().unwrap(), ClientRequest::InterruptSession { session_id, .. } if session_id == "worker-only"));
            window.render_frame(cx);
            assert!(window.find("stop-agent").visible());
        }
    }).unwrap();
}
