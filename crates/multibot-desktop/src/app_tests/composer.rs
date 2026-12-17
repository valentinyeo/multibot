use super::*;

#[gpui_kit::test]
fn plain_composer_edits_do_not_notify_root_but_picker_transitions_do(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.main_surface = MainSurface::Chat;
            v.selection.selected_session = Some(make_session(
                "instant-typing",
                AgentKind::Claude,
                "Instant typing",
                false,
            ));
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let count = Arc::new(AtomicU64::new(0));
    let observed = count.clone();
    let _observer = cx.update(|cx| {
        cx.observe(&view, move |_, _| {
            observed.fetch_add(1, Ordering::SeqCst);
        })
    });

    for (text, redraw) in [
        ("h", false),
        ("hello", false),
        ("hello world", false),
        ("", false),
        ("/", true),
        ("/plan", true),
        ("ordinary", true),
        ("ordinary text", false),
        ("@", true),
        ("@bot", true),
        ("ordinary again", true),
        ("ordinary again!", false),
    ] {
        count.store(0, Ordering::SeqCst);
        cx.update_window(handle, |_, window, cx| {
            window.press("ctrl-a", cx);
            if text.is_empty() {
                window.press("backspace", cx);
            } else {
                window.input(text, cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(count.load(Ordering::SeqCst) > 0, redraw, "{text:?}");
        assert!(view.read_with(cx, |v, _| v.chat_state.last_composer_keystroke_at.is_some()));
        cx.update(|cx| assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value(), text));
    }
}

#[gpui_kit::test]
fn composer_follows_newest_only_when_scroll_state_changes(cx: &mut TestAppContext) {
    let (_, view) = open_test_view_with_entity(cx);
    cx.run_until_parked();
    let count = Arc::new(AtomicU64::new(0));
    let observed = count.clone();
    let _observer = cx.update(|cx| {
        cx.observe(&view, move |_, _| {
            observed.fetch_add(1, Ordering::SeqCst);
        })
    });
    cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.chat_state.scroll.sync_position(500.0);
            v.follow_chat_from_composer(cx);
            assert!(v.chat_state.scroll.follow_bottom);
            assert!(!v.chat_state.scroll.scrolled_up);
        })
    });
    assert!(count.load(Ordering::SeqCst) > 0);
    count.store(0, Ordering::SeqCst);
    cx.update(|cx| view.update(cx, |v, cx| v.follow_chat_from_composer(cx)));
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[gpui_kit::test]
fn daily_driver_session_switch_paths_focus_composer(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let alpha = make_session("focus-alpha", AgentKind::Claude, "Focus Alpha", false);
        let beta = make_session("focus-beta", AgentKind::Codex, "Focus Beta", false);
        let shell = make_session("focus-shell", AgentKind::Shell, "Focus Shell", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![alpha.clone(), beta.clone(), shell.clone()];
            v.set_sidebar_mode_synced(SidebarMode::Open, cx);
        });
        for path in [
            "sidebar",
            "next",
            "previous",
            "digit",
            "palette",
            "inbox-enter",
            "inbox-click",
            "shell-to-chat",
        ] {
            view.update(cx, |v, cx| {
                v.select_session(
                    match path {
                        "shell-to-chat" => shell.clone(),
                        "previous" => beta.clone(),
                        _ => alpha.clone(),
                    },
                    cx,
                );
                v.apply_pending_draft(window, cx);
                v.inputs
                    .prompt_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            });
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                window.focus(&v.focus.root_focus_handle, cx);
                cx.notify();
            });
            window.render_frame(cx);
            match path {
                "sidebar" => window.click("session-1", cx),
                "next" => window.press("ctrl-tab", cx),
                "previous" => window.press("ctrl-shift-tab", cx),
                "digit" => window.press("ctrl-2", cx),
                "palette" => {
                    window.press("ctrl-k", cx);
                    window.input("Focus Beta", cx);
                    window.press("enter", cx);
                }
                "inbox-enter" | "inbox-click" => {
                    window.press("alt-i", cx);
                    window.render_frame(cx);
                    if path == "inbox-enter" {
                        window.press("enter", cx);
                    } else {
                        // Alt+I lands on the first visible split, which may hold one row
                        window.click("inbox-row-0", cx);
                    }
                }
                "shell-to-chat" => window.press("ctrl-1", cx),
                _ => unreachable!(),
            }
            window.render_frame(cx);
            assert_eq!(view.read(cx).main_surface, MainSurface::Chat, "{path}");
            assert!(
                view.read(cx)
                    .inputs
                    .prompt_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "{path}"
            );
            let before = view
                .read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .to_string();
            window.input("ready", cx);
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value(),
                format!("{before}ready"),
                "{path}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_shift_enter_inserts_newline_without_sending(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("newline", AgentKind::Claude, "Newline", false);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session, cx);
        });
        window.render_frame(cx);
        while rx.try_recv().is_ok() {}
        window.input("first", cx);
        window.press("shift-enter", cx);
        window.input("second", cx);
        window.press("shift-enter", cx);
        window.input("third", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value(),
            "first\nsecond\nthird"
        );
        assert!(view.read(cx).history.messages.is_empty());
        assert!(rx.try_recv().is_err());
        window.press("left", cx);
        window.press("shift-enter", cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value(),
            "first\nsecond\nthir\nd"
        );
        assert!(rx.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_enter_sends_multiline_message(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("multiline", AgentKind::Claude, "Multiline", false);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session, cx);
        });
        window.render_frame(cx);
        while rx.try_recv().is_ok() {}
        window.input("first", cx);
        window.press("shift-enter", cx);
        window.input("second", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value(), "");
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "first\nsecond"));
        assert!(rx.try_recv().is_err());
        window.press("enter", cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value(), "");
        assert!(rx.try_recv().is_err(), "empty Enter must not send or insert a newline");
    }).unwrap();
}

#[gpui_kit::test]
fn daily_driver_composer_grows_upward_caps_scrolls_and_sends(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("growing", AgentKind::Claude, "Growing", false);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session, cx);
        });
        window.render_frame(cx);
        let initial = window.find("prompt-input").bounds();
        window.input("first", cx);
        window.press("shift-enter", cx);
        window.input("second", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value(), "first\nsecond");
        let grown = window.find("prompt-input").bounds();
        assert!(grown.size.height > initial.size.height);
        assert!((grown.bottom() - initial.bottom()).abs() <= px(1.0));
        while let Ok(request) = rx.try_recv() {
            assert!(!matches!(request, ClientRequest::SendPrompt { .. }));
        }
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value(), "");
        let mut sent = false;
        while let Ok(request) = rx.try_recv() {
            sent |= matches!(request, ClientRequest::SendPrompt { text, .. } if text == "first\nsecond");
        }
        assert!(sent);
        assert_eq!(window.find("prompt-input").bounds().size.height, initial.size.height);

        window.input(&"dictated words ".repeat(50), cx);
        window.render_frame(cx);
        assert!(window.find("prompt-input").bounds().size.height > initial.size.height);
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| input.replace_all((1..=10).map(|n| n.to_string()).collect::<Vec<_>>().join("\n"), window, cx));
        });
        window.render_frame(cx);
        let capped = window.find("prompt-input").bounds().size.height;
        window.press("ctrl-end", cx);
        for _ in 0..8 {
            window.press("shift-enter", cx);
            window.input("more", cx);
        }
        window.render_frame(cx);
        assert_eq!(window.find("prompt-input").bounds().size.height, capped);
        let input = view.read(cx).inputs.prompt_input.read(cx);
        assert!(input.scroll_offset().y < px(0.0));
        let caret = input.cursor_layout().unwrap().0;
        assert!(caret.top() + input.scroll_offset().y >= input.input_bounds().top() - px(1.0));
        assert!(caret.bottom() + input.scroll_offset().y <= input.input_bounds().bottom() + px(1.0));
        view.update(cx, |v, cx| v.append_dictation_transcript(&"dictation continues ".repeat(80), window, cx));
        window.render_frame(cx);
        let input = view.read(cx).inputs.prompt_input.read(cx);
        assert_eq!(input.cursor(), input.value().len());
        assert_eq!(window.find("prompt-input").bounds().size.height, capped);
        let caret = input.cursor_layout().unwrap().0;
        assert!(caret.top() + input.scroll_offset().y >= input.input_bounds().top() - px(1.0));
        assert!(caret.bottom() + input.scroll_offset().y <= input.input_bounds().bottom() + px(1.0), "caret={caret:?} scroll={:?} bounds={:?}", input.scroll_offset(), input.input_bounds());
    }).unwrap();
}

#[gpui_kit::test]
fn wave1_composer_controls_preserve_drafts_and_stop_working_session(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![make_session("active", AgentKind::Claude, "Active", true)];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            v.connection.daemon_tx = Some(tx);
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("Unsent draft", window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        for id in ["composer-options", "composer-model-0", "composer-effort-2", "composer-permission-2"] {
            assert!(window.try_find(id).is_some(), "Missing {id}");
        }
        window.click("composer-effort-2", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-effort-2").checked(), Some(true));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions {
                session_id,
                options,
                ..
            }) if session_id == "active"
                && options.effort == Some(multibot_proto::EffortLevel::High)
        ));
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_str(), "Unsent draft");
        let stop = window.find("stop-agent");
        assert_eq!(stop.label(), Some("Stop response"));
        assert_eq!(stop.bounds().size, gpui_kit::size(px(32.0), px(32.0)));
        assert!(!gpui_kit::base::test_support::texts(window).iter().any(|text|
            text.path().contains(&gpui_kit::ElementId::from("stop-agent"))));
        window.click("stop-agent", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::InterruptSession { session_id, .. }) if session_id == "active"));
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_str(), "Unsent draft");
        view.update(cx, |v, cx| v.inputs.prompt_input.update(cx, |input, cx| input.set_value("", window, cx)));
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("composer-options").is_none());
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        window.click("composer-model-1", cx);
        window.render_frame(cx);
        window.click("composer-model-0", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-model-0").checked(), Some(true));
        assert_eq!(window.find("composer-effort-2").checked(), Some(true));
        assert!(view.read(cx).inputs.prompt_input.read(cx).value().is_empty());
        let v = view.read(cx);
        let options = v.composer_options_for(v.selection.selected_session.as_ref().unwrap()).unwrap();
        assert_eq!(options.model.as_deref(), Some("opus"));
        assert_eq!(options.effort, Some(multibot_proto::EffortLevel::High));
    }).unwrap();
}

#[gpui_kit::test]
fn new_antigravity_empty_history_can_send_and_render_first_reply(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = make_session("new-agy", AgentKind::Antigravity, "New AGY", false);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            assert!(v.spawn_new_session(AgentKind::Antigravity, "/repo".into(), None, None, cx));
            assert!(matches!(
                rx.try_recv(),
                Ok(ClientRequest::SpawnSession {
                    agent: AgentKind::Antigravity,
                    initial_prompt: None,
                    ..
                })
            ));
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::SessionSpawned {
                    session: session.clone(),
                }),
                cx,
            );
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::History {
                    session_id: session.id.clone(),
                    messages: Vec::new(),
                    oldest_offset: Some(0),
                    latest_offset: Some(0),
                    has_more: false,
                    file_size: Some(0),
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: Vec::new(),
                }),
                cx,
            );
            assert_eq!(
                v.selection.selected_session.as_ref().unwrap().id,
                session.id
            );
            assert!(v.history.messages.is_empty());
            v.apply_pending_draft(window, cx);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Hello new AGY", window, cx);
                input.focus(window, cx);
            });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let mut sent = false;
        while let Ok(request) = rx.try_recv() {
            if let ClientRequest::SendPrompt {
                agent,
                session_id,
                text,
                ..
            } = request
            {
                assert_eq!(agent, AgentKind::Antigravity);
                assert_eq!(session_id, session.id);
                assert_eq!(text, "Hello new AGY");
                sent = true;
            }
        }
        assert!(sent, "first prompt must reach the new AGY session");
        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::HistoryAppend {
                    session_id: session.id.clone(),
                    messages: vec![ChatMessage {
                        id: "first-reply".into(),
                        role: MessageRole::Assistant,
                        text: "First AGY reply".into(),
                        ..Default::default()
                    }],
                    latest_offset: Some(300),
                    working: Some(false),
                    probe_sha256: None,
                    todos: Vec::new(),
                }),
                cx,
            );
            assert!(
                v.history
                    .messages
                    .iter()
                    .any(|m| m.text == "First AGY reply")
            );
            assert!(
                !v.notice
                    .as_deref()
                    .unwrap_or("")
                    .contains("read_history_failed")
            );
        });
        window.render_frame(cx);
        let reply_index = view
            .read(cx)
            .history
            .messages
            .iter()
            .position(|m| m.id == "first-reply")
            .unwrap();
        assert!(window.find(format!("msg-bubble-{reply_index}")).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pending_attachments_cleared_on_select_session_and_clear_active_session_view(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let tmp_dir =
        std::env::temp_dir().join(format!("multibot-app-att-clear-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let secret_png = tmp_dir.join("secret.png");
    std::fs::write(&secret_png, b"\x89PNG\r\n\x1a\nsecret").unwrap();

    let sess_a = SessionSummary {
        id: "sess-a".into(),
        agent: AgentKind::Claude,
        title: "Session A".into(),
        ..Default::default()
    };
    let sess_b = SessionSummary {
        id: "sess-b".into(),
        agent: AgentKind::Codex,
        title: "Session B".into(),
        ..Default::default()
    };

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess_a.clone(), sess_b.clone()];
            v.select_session(sess_a.clone(), cx);
            v.stage_dropped_paths(std::slice::from_ref(&secret_png), window, cx);
            assert_eq!(v.chat_state.pending_attachments.len(), 1);

            // Switching sessions must clear pending_attachments so Session A files never leak into Session B.
            v.select_session(sess_b.clone(), cx);
            assert!(
                v.chat_state.pending_attachments.is_empty(),
                "select_session must clear staged pending_attachments"
            );

            // Switching/disconnecting hosts calls clear_active_session_view, which must also clear pending_attachments.
            v.stage_dropped_paths(std::slice::from_ref(&secret_png), window, cx);
            assert_eq!(v.chat_state.pending_attachments.len(), 1);
            v.clear_active_session_view(cx);
            assert!(
                v.chat_state.pending_attachments.is_empty(),
                "clear_active_session_view must clear staged pending_attachments"
            );
        });
    })
    .unwrap();

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[gpui_kit::test]
fn actual_composer_keystrokes_do_not_render_chat_messages(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.main_surface = MainSurface::Chat;
            v.selection.selected_session =
                Some(make_session("typing", AgentKind::Claude, "Typing", false));
            v.history.messages = vec![ChatMessage {
                id: "cached-reply".into(),
                role: MessageRole::Assistant,
                text: "# Cached reply\n\n**Markdown** stays cached while typing.".into(),
                ..Default::default()
            }];
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
    })
    .unwrap();
    cx.run_until_parked();
    // GPUI globally refreshes focus/hover styling on the mouse-to-keyboard transition.
    // Enter keyboard mode before measuring text entry, without changing the draft.
    cx.simulate_keystrokes(handle, "left");
    cx.run_until_parked();
    let initial_messages_renders = view.read_with(cx, |v, _| v.chat_state.messages_render_count);
    assert!(initial_messages_renders > 0);
    // The fluent window.input helper forces refreshes; dispatch real input instead.
    cx.simulate_keystrokes(handle, "h e l l o");
    view.read_with(cx, |v, cx| {
        assert_eq!(v.inputs.prompt_input.read(cx).value(), "hello");
        assert_eq!(v.chat_state.messages_render_count, initial_messages_renders);
    });

    // Notify the parent without the test helper's forced window refresh.
    view.update(cx, |v, cx| {
        v.history.messages.push(ChatMessage {
            id: "new-reply".into(),
            role: MessageRole::Assistant,
            text: "A new reply must invalidate the cached messages.".into(),
            ..Default::default()
        });
        cx.notify();
    });
    cx.run_until_parked();
    let updated_messages_renders = view.read_with(cx, |v, _| v.chat_state.messages_render_count);
    assert!(updated_messages_renders > initial_messages_renders);
    cx.update_window(handle, |_, window, _| {
        assert!(window.find("msg-bubble-1").bounds().size.height > gpui_kit::px(0.0));
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "space w o r l d");
    view.read_with(cx, |v, cx| {
        assert_eq!(v.inputs.prompt_input.read(cx).value(), "hello world");
        assert_eq!(v.chat_state.messages_render_count, updated_messages_renders);
    });
}
