use super::*;

#[gpui_kit::test]
fn dispatched_messages_survive_history_until_each_echo(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("optimistic", AgentKind::Claude, "Immediate", false);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            while rx.try_recv().is_ok() {}
            v.apply_pending_draft(window, cx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("ping", window, cx));
            v.send_current_prompt(window, cx);
            assert!(matches!(
                rx.try_recv(),
                Ok(ClientRequest::SendPrompt { .. })
            ));
            assert_eq!(v.history.messages.len(), 1);
            let first_id = v.history.messages[0].id.clone();
            v.apply_history_append_event(ServerEvent::HistoryAppend {
                session_id: session.id.clone(),
                messages: vec![],
                latest_offset: None,
                working: Some(true),
                todos: vec![],
                probe_sha256: None,
            });
            assert_eq!(
                v.history.messages.len(),
                1,
                "working event erased sent bubble"
            );
            let snapshot = |messages| ServerEvent::History {
                session_id: session.id.clone(),
                messages,
                oldest_offset: Some(0),
                latest_offset: Some(100),
                has_more: false,
                file_size: Some(100),
                file_mtime_ms: None,
                probe_sha256: None,
                todos: vec![],
            };
            v.apply_history_event(snapshot(vec![]), false);
            assert_eq!(
                v.history.messages.len(),
                1,
                "stale snapshot erased sent bubble"
            );
            let other = make_session("other", AgentKind::Claude, "Other", false);
            v.select_session(other, cx);
            assert!(v.history.messages.is_empty());
            v.select_session(session.clone(), cx);
            assert_eq!(v.history.messages.len(), 1, "switch erased pending message");
            // A completed turn without an echo must retain its local bubble.
            let key = v.session_key_for(&session);
            v.observe_turn_history(&key, &[], Some(false));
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
            // A second identical dispatch must not consume the first prompt's echo.
            v.selection.selected_session.as_mut().unwrap().working = false;
            v.outbox
                .shared_chat_outbox
                .lock()
                .unwrap()
                .outbox
                .dispatching
                .clear();
            while rx.try_recv().is_ok() {}
            v.apply_pending_draft(window, cx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("ping", window, cx));
            v.send_current_prompt(window, cx);
            assert!(matches!(
                rx.try_recv(),
                Ok(ClientRequest::SendPrompt { .. })
            ));
            assert_eq!(v.history.messages.len(), 2);
            assert_ne!(v.history.messages[1].id, first_id);
            let echo = |id: &str| ChatMessage {
                id: id.into(),
                role: MessageRole::User,
                text: " ping ".into(),
                ..Default::default()
            };
            for _ in 0..2 {
                v.apply_history_event(snapshot(vec![echo("server-1")]), false);
                assert_eq!(v.history.messages.len(), 2);
                assert!(v.history.messages[1].id.starts_with("local-msg-"));
            }
            v.apply_history_event(snapshot(vec![echo("server-1"), echo("server-2")]), false);
            assert_eq!(v.history.messages.len(), 2);
            assert!(
                v.history
                    .messages
                    .iter()
                    .all(|m| m.id.starts_with("server-"))
            );
        });
        window.render_frame(cx);
        assert!(window.find("msg-bubble-1").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn force_sent_message_survives_interrupt_notice_and_history(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("force-echo", AgentKind::Claude, "Force", false);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            while rx.try_recv().is_ok() {}
            v.apply_pending_draft(window, cx);
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("original turn", window, cx));
            v.send_current_prompt(window, cx);
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { .. })));
            v.apply_pending_draft(window, cx);
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("urgent", window, cx));
            v.send_current_prompt(window, cx);
            assert_eq!(v.history.messages.len(), 1, "queued prompt belongs only in tray");
            let id = v.outbox.chat_outbox.entries[0].id.clone();
            v.notice = Some("old notice".into());
            v.force_send_queued_entry(&id, cx);
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text == "urgent"));
            assert_eq!(v.history.messages.len(), 2);
            assert_eq!(v.history.messages[1].text, "urgent");
            assert!(v.notice.is_none());
            for (ok, detail) in [(true, "Stopped chat (press Stop again to stop 2 subworkers)"),
                (false, "no active hosted process for session"), (false, "process already exited")] {
                v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::SessionInterrupted {
                    session_id: session.id.clone(), ok, detail: detail.into(),
                }), cx);
                assert_eq!(v.notice.as_deref(), Some("Stopped chat (press Stop again to stop 2 subworkers)"));
                assert!(v.is_active_chat_working(), "an old interrupt acknowledgement must not end the newly sent prompt");
            }
            v.apply_history_append_event(ServerEvent::HistoryAppend {
                session_id: session.id.clone(), messages: vec![], latest_offset: None,
                working: Some(true), todos: vec![], probe_sha256: None,
            });
            assert_eq!(v.history.messages.len(), 2);
            v.apply_history_append_event(ServerEvent::HistoryAppend {
                session_id: session.id, messages: vec![ChatMessage {
                    id: "urgent-server".into(), role: MessageRole::User,
                    text: "urgent".into(), ..Default::default()
                }], latest_offset: None, working: Some(true), todos: vec![], probe_sha256: None,
            });
            assert_eq!(v.history.messages.len(), 2);
            assert_eq!(v.history.messages.iter().filter(|m| m.text == "urgent").count(), 1);
        });
        window.render_frame(cx);
        assert!(window.find("msg-bubble-1").visible());
    }).unwrap();
}

#[gpui_kit::test]
fn failed_send_retry_preserves_one_bubble_until_echo(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, _rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("retry-echo", AgentKind::Claude, "Retry", false);
            v.connection.daemon_tx = Some(tx);
            v.select_session(session.clone(), cx);
            v.apply_pending_draft(window, cx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("retry me", window, cx));
            v.send_current_prompt(window, cx);
            let id = v.history.messages[0].id.clone();
            v.record_send_failure(id.clone(), "retry me".into(), "offline".into(), cx);
            let snapshot = |messages| ServerEvent::History {
                session_id: session.id.clone(),
                messages,
                oldest_offset: None,
                latest_offset: None,
                has_more: false,
                file_size: None,
                file_mtime_ms: None,
                probe_sha256: None,
                todos: vec![],
            };
            v.apply_history_event(snapshot(vec![]), false);
            assert_eq!(v.history.messages.len(), 1);
            assert!(v.retry_failed_send(&id, cx));
            v.apply_history_event(snapshot(vec![]), false);
            assert_eq!(v.history.messages.len(), 1);
            assert!(v.chat_state.failed_sends.is_empty());
            v.apply_history_event(
                snapshot(vec![ChatMessage {
                    id: "retry-server".into(),
                    role: MessageRole::User,
                    text: "retry me".into(),
                    ..Default::default()
                }]),
                false,
            );
            assert_eq!(v.history.messages.len(), 1);
            assert_eq!(v.history.messages[0].id, "retry-server");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn busy_composer_queues_fifo_once_for_every_chat_client(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
    ] {
        let (tx, mut rx) = mpsc::unbounded_channel();
        cx.update_window(handle, |_, window, cx| {
            let mut session = make_session(agent.label(), agent, agent.label(), true);
            view.update(cx, |v, cx| {
                v.connection.daemon_tx = Some(tx);
                v.connection.sessions = vec![session.clone()];
                v.select_session(session.clone(), cx);
            });
            while rx.try_recv().is_ok() {}
            for text in ["first follow-up", "second follow-up"] {
                view.update(cx, |v, cx| {
                    v.apply_pending_draft(window, cx);
                    v.inputs.prompt_input.update(cx, |input, cx| {
                        input.set_value(text, window, cx);
                        input.focus(window, cx);
                    });
                });
                window.render_frame(cx);
                window.press("enter", cx);
                window.render_frame(cx);
                assert!(view.read(cx).inputs.prompt_input.read(cx).value().is_empty());
                assert!(window.find("stop-agent").visible());
                assert_eq!(window.find("send-prompt").label(), Some("Queue"));
                let tray = window.find("queued-messages-bar").bounds();
                assert!(tray.bottom() <= window.find("prompt-input").bounds().top());
            }
            assert!(rx.try_recv().is_err());
            assert!(view.read(cx).history.messages.is_empty());
            session.working = false;
            for _ in 0..3 {
                view.update(cx, |v, cx| v.handle_bridge_event(UiBridgeEvent::Server(
                    ServerEvent::SessionUpdated { session: session.clone() }), cx));
            }
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, agent: actual, .. })
                if text == "first follow-up" && actual == agent));
            assert_eq!(view.read(cx).history.messages.len(), 1);
            assert_eq!(view.read(cx).history.messages[0].text, "first follow-up");
            assert!(rx.try_recv().is_err(), "duplicate idle events must not drain the queue");
            view.update(cx, |v, cx| {
                v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::HistoryAppend {
                    session_id: session.id.clone(), messages: vec![], latest_offset: None,
                    working: Some(true), todos: vec![], probe_sha256: None,
                }), cx);
                for _ in 0..3 {
                    v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::HistoryAppend {
                        session_id: session.id.clone(), messages: vec![], latest_offset: None,
                        working: Some(false), todos: vec![], probe_sha256: None,
                    }), cx);
                }
            });
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "second follow-up"));
            assert!(rx.try_recv().is_err());
            assert_eq!(view.read(cx).history.messages.len(), 2);
            assert_eq!(view.read(cx).history.messages[1].text, "second follow-up");
            window.render_frame(cx);
            assert!(window.try_find("queued-messages-bar").is_none());
        }).unwrap();
    }
}

#[gpui_kit::test]
fn queued_message_edit_remove_and_force_send_are_clickable(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("queue-actions", AgentKind::Claude, "Queue actions", true);
            v.connection.sessions = vec![session.clone()];
            v.connection.daemon_tx = Some(tx);
            v.select_session(session.clone(), cx);
            v.send_or_queue_prompt(&session, "edit".into(), "edit this".into());
            v.send_or_queue_prompt(&session, "remove".into(), "remove this".into());
            v.send_or_queue_prompt(&session, "force".into(), "urgent steering".into());
            v.send_or_queue_prompt(&session, "next".into(), "after forced turn".into());
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        for (id, label) in [
            ("queue-send-0", "Send now"),
            ("queue-edit-0", "Edit queued message"),
            ("queue-remove-0", "Remove queued message"),
        ] {
            assert_eq!(window.find(id).label(), Some(label));
            let bounds = window.find(id).bounds();
            assert_eq!(bounds.size.width, px(24.0));
            assert_eq!(bounds.size.height, px(24.0));
            let id = gpui_kit::ElementId::from(id);
            assert!(!gpui_kit::base::test_support::texts(window)
                .iter().any(|text| text.path().contains(&id)));
        }
        window.click("queue-edit-0", cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_ref(), "edit this");
        assert!(view.read(cx).inputs.prompt_input.read(cx).focus_handle(cx).is_focused(window));
        window.render_frame(cx);
        window.click("queue-remove-0", cx);
        window.render_frame(cx);
        let force_id = view.read(cx).outbox.chat_outbox.entries[0].id.clone();
        window.click("queue-send-0", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text == "urgent steering"));
        assert_eq!(view.read(cx).outbox.shared_chat_outbox.lock().unwrap().outbox.entries.len(), 1);
        view.update(cx, |v, cx| {
            v.force_send_queued_entry(&force_id, cx);
            assert_eq!(v.flush_outbox_for_current_host(), 0);
        });
        assert!(rx.try_recv().is_err());
        view.update(cx, |v, cx| {
            for working in [false, false, true, false, false] {
                let mut session = v.selection.selected_session.clone().unwrap();
                session.working = working;
                v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }), cx);
            }
        });
        view.update(cx, |v, cx| v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::HistoryAppend {
            session_id: "queue-actions".into(), messages: vec![], latest_offset: None,
            working: Some(false), todos: vec![], probe_sha256: None,
        }), cx));
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "after forced turn"));
        assert!(rx.try_recv().is_err());
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
        view.update(cx, |v, _| {
            let mut session = v.selection.selected_session.clone().unwrap();
            session.working = true;
            v.send_or_queue_prompt(&session, "edit-with-draft".into(), "queued edit".into());
        });
        window.render_frame(cx);
        window.click("queue-edit-0", cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_ref(), "queued edit");
        assert_eq!(view.read(cx).outbox.chat_outbox.entries[0].text, "edit this");
    }).unwrap();
}

#[gpui_kit::test]
fn wave1_queue_bar_tracks_daemon_acknowledgements_and_offline_outbox(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![make_session("queued", AgentKind::Claude, "Queue", true)];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::PromptStatus {
                    session_id: "queued".into(),
                    message_id: "q-1".into(),
                    status: "queued".into(),
                    detail: String::new(),
                    preview: None,
                },
                cx,
            )
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_some());
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::PromptStatus {
                    session_id: "queued".into(),
                    message_id: "q-1".into(),
                    status: "sent".into(),
                    detail: String::new(),
                    preview: None,
                },
                cx,
            )
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
        view.update(cx, |v, cx| {
            let session = v.selection.selected_session.clone().unwrap();
            v.send_or_queue_prompt(&session, "offline-1".into(), "Offline draft".into());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_some());
        view.update(cx, |v, cx| {
            v.cancel_outbox_message("offline-1");
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn offline_send_queues_in_outbox_and_flushes_fifo_on_hello_ack(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();

    cx.update_window(handle, |_, _window, cx| {
        let sess = make_session("off1", AgentKind::Claude, "Offline Session", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess.clone());
            v.connection.daemon_tx = None;

            v.send_or_queue_prompt(&sess, "local-0".into(), "First message".into());
            v.send_or_queue_prompt(&sess, "local-1".into(), "Second message".into());
            assert_eq!(v.outbox.chat_outbox.entries.len(), 2);

            // Reconnect + HelloAck flushes FIFO in exact order
            v.handle_bridge_event(
                UiBridgeEvent::Connected {
                    host_label: "local".into(),
                    req_tx,
                },
                cx,
            );
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::HelloAck {
                    protocol_version: 1,
                    hostname: "devbox".into(),
                    daemon_version: multibot_proto::build_version().into(),
                    binary_hash: "0123456789ab".into(),
                    pid: 1234,
                }),
                cx,
            );
            assert_eq!(v.outbox.chat_outbox.entries.len(), 1);
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::HistoryAppend {
                    session_id: sess.id.clone(),
                    messages: vec![],
                    latest_offset: None,
                    working: Some(false),
                    todos: vec![],
                    probe_sha256: None,
                }),
                cx,
            );
            for working in [true, false] {
                let mut session = sess.clone();
                session.working = working;
                v.handle_bridge_event(
                    UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }),
                    cx,
                );
            }
            assert!(v.outbox.chat_outbox.entries.is_empty());
        });
    })
    .unwrap();

    let mut sent_texts = Vec::new();
    while let Ok(req) = req_rx.try_recv() {
        if let ClientRequest::SendPrompt { text, .. } = req {
            sent_texts.push(text);
        }
    }
    assert_eq!(sent_texts, vec!["First message", "Second message"]);
}

#[test]
fn parse_outbox_session_key_handles_pipe_and_colon_delimiters() {
    let key = ChatOutbox::session_key("host:22|a", AgentKind::Codex, "sid|1:2");
    let parsed = parse_outbox_session_key(&key).expect("must parse lossless outbox key");
    assert_eq!(parsed, ("host:22|a", AgentKind::Codex, "sid|1:2"));
}

#[gpui_kit::test]
fn multi_window_hello_ack_flushes_shared_chat_outbox_exactly_once(cx: &mut TestAppContext) {
    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle1, |_, _, cx| view1.read(cx).runtime.clone())
        .unwrap();
    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();

    let sess = make_session("off-mw", AgentKind::Claude, "Multi-Window Offline", false);

    // Start offline with both windows sharing SharedAppStore
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.connection_gen = 1;
        store.connected_host = Some("local".into());
        store.daemon_tx = None;
        store.sessions = vec![sess.clone()];
        store.bump_revision();
    });
    cx.run_until_parked();

    // Queue offline prompts from BOTH Window 1 and Window 2
    cx.update_window(handle1, |_, _window, cx| {
        view1.update(cx, |v, _| {
            v.selection.selected_session = Some(sess.clone());
            v.send_or_queue_prompt(&sess, "w1-local-0".into(), "Offline prompt 1".into());
        });
    })
    .unwrap();
    cx.update_window(handle2, |_, _window, cx| {
        view2.update(cx, |v, _| {
            v.selection.selected_session = Some(sess.clone());
            v.send_or_queue_prompt(&sess, "w2-local-0".into(), "Offline prompt 2".into());
            v.send_or_queue_prompt(&sess, "w2-local-1".into(), "Offline prompt 3".into());
        });
    })
    .unwrap();

    assert_eq!(
        cx.update(|cx| {
            cx.global::<SharedAppStore>()
                .shared_chat_outbox
                .lock()
                .unwrap()
                .outbox
                .entries
                .len()
        }),
        3,
        "both windows must enqueue into the single App-scoped SharedChatOutbox"
    );

    // Reconnect + HelloAck + Sessions broadcast to BOTH windows via App-scoped bridge
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Connected {
                host_label: "local".into(),
                req_tx,
            },
            &rt,
            cx,
        ));
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::HelloAck {
                protocol_version: 1,
                hostname: "devbox".into(),
                daemon_version: multibot_proto::build_version().into(),
                binary_hash: "0123456789ab".into(),
                pid: 4321,
            }),
            &rt,
            cx,
        ));
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![sess.clone()],
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    for remaining in [1, 0] {
        for working in [true, false] {
            cx.update(|cx| {
                let mut session = sess.clone();
                session.working = working;
                MultibotView::apply_daemon_bridge_event_to_app(
                    1,
                    UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }),
                    &rt,
                    cx,
                );
            });
        }
        cx.update(|cx| {
            MultibotView::apply_daemon_bridge_event_to_app(
                1,
                UiBridgeEvent::Server(ServerEvent::HistoryAppend {
                    session_id: sess.id.clone(),
                    messages: vec![],
                    latest_offset: None,
                    working: Some(false),
                    todos: vec![],
                    probe_sha256: None,
                }),
                &rt,
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| cx
                .global::<SharedAppStore>()
                .shared_chat_outbox
                .lock()
                .unwrap()
                .outbox
                .entries
                .len()),
            remaining
        );
    }

    // Each queued prompt MUST have been sent EXACTLY ONCE over daemon_tx (zero duplicates!)
    let mut sent_texts = Vec::new();
    while let Ok(req) = req_rx.try_recv() {
        if let ClientRequest::SendPrompt { text, .. } = req {
            sent_texts.push(text);
        }
    }
    assert_eq!(
        sent_texts,
        vec!["Offline prompt 1", "Offline prompt 2", "Offline prompt 3"],
        "multi-window HelloAck must flush each queued offline prompt exactly once in FIFO order"
    );

    // Shared outbox and both windows' local snapshots/maps are cleanly drained
    assert!(cx.update(|cx| {
        cx.global::<SharedAppStore>()
            .shared_chat_outbox
            .lock()
            .unwrap()
            .outbox
            .entries
            .is_empty()
    }));
    for (handle, view) in [(handle1, &view1), (handle2, &view2)] {
        cx.update_window(handle, |_, _window, cx| {
            let v = view.read(cx);
            assert!(v.outbox.chat_outbox.entries.is_empty());
            assert!(v.outbox.outbox_msg_map.is_empty());
        })
        .unwrap();
    }

    let _ = (handle1, view1, handle2, view2);
}

#[gpui_kit::test]
fn force_send_shortcut_prefers_composer_then_first_active_queue_in_both_focus_contexts(
    cx: &mut TestAppContext,
) {
    let spec = multibot_keys::by_id("chat.force_send").unwrap();
    assert!(spec.wired);
    assert_eq!(spec.display, "Ctrl+Enter");
    assert_eq!(spec.gpui_key, "ctrl-enter");
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let active = make_session("force-active", AgentKind::Claude, "Active", true);
            let other = make_session("force-other", AgentKind::Claude, "Other", true);
            v.connection.sessions = vec![active.clone(), other.clone()];
            v.connection.daemon_tx = Some(tx);
            v.select_session(active.clone(), cx);
            v.send_or_queue_prompt(&other, "other".into(), "leave queued".into());
            v.send_or_queue_prompt(&active, "first".into(), "first queued".into());
            v.send_or_queue_prompt(&active, "second".into(), "second queued".into());
            v.apply_pending_draft(window, cx);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("new urgent msg", window, cx);
                input.focus(window, cx);
            });
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        window.press("ctrl-enter", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text == "new urgent msg"));
        assert!(view.read(cx).inputs.prompt_input.read(cx).value().is_empty());
        assert_eq!(view.read(cx).outbox.chat_outbox.entries.len(), 3);
        assert_eq!(view.read(cx).history.messages.last().unwrap().text, "new urgent msg");
        view.update(cx, |v, cx| v.focus_chat_panel(window, cx));
        window.render_frame(cx);
        window.press("ctrl-enter", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text == "first queued"));
        assert_eq!(view.read(cx).outbox.chat_outbox.entries.len(), 2);
        window.press("ctrl-enter", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text == "second queued"));
        assert_eq!(view.read(cx).outbox.chat_outbox.entries.len(), 1);
        assert_eq!(view.read(cx).outbox.chat_outbox.entries[0].text, "leave queued");
        assert!(view.read(cx).inputs.prompt_input.read(cx).value().is_empty());
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("busy composer draft", window, cx);
                input.focus(window, cx);
            });
        });
        window.render_frame(cx);
        window.press("ctrl-enter", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text == "busy composer draft"));
        assert!(rx.try_recv().is_err(), "force sending must not duplicate");
        assert!(view.read(cx).inputs.prompt_input.read(cx).value().is_empty());
    }).unwrap();
}

#[gpui_kit::test]
fn force_send_shortcut_respects_surfaces_modals_and_shells(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("force-guard", AgentKind::Claude, "Guard", true);
            v.connection.sessions = vec![session.clone()];
            v.connection.daemon_tx = Some(tx);
            v.select_session(session.clone(), cx);
            v.send_or_queue_prompt(&session, "queued".into(), "stay queued".into());
        });
        while rx.try_recv().is_ok() {}
        view.update(cx, |v, cx| {
            v.main_surface = MainSurface::Inbox;
            v.force_send_next_queued(window, cx);
            v.main_surface = MainSurface::Chat;
            v.active_modal = ActiveModal::Shortcuts;
            v.force_send_next_queued(window, cx);
            v.active_modal = ActiveModal::None;
            v.selection.selected_session.as_mut().unwrap().agent = AgentKind::Shell;
            v.force_send_next_queued(window, cx);
        });
        assert!(rx.try_recv().is_err());
        assert_eq!(view.read(cx).outbox.chat_outbox.entries.len(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn force_send_idle_draft_and_palette_command_use_registered_shortcut(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("force-idle", AgentKind::Claude, "Idle", false);
            v.connection.sessions = vec![session.clone()];
            v.connection.daemon_tx = Some(tx);
            v.select_session(session, cx);
            let command = v.build_palette_command_catalog(now_unix_ms()).into_iter()
                .find(|command| command.id == "pal-cmd-force-send").unwrap();
            assert_eq!(command.label, "Force Send Queued Message");
            assert_eq!(command.chord, multibot_keys::by_id("chat.force_send").unwrap().display);
            v.apply_pending_draft(window, cx);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("idle draft", window, cx);
                input.focus(window, cx);
            });
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        window.press("ctrl-enter", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "idle draft"));
        assert!(rx.try_recv().is_err(), "idle sends must not interrupt or duplicate");
        window.press("ctrl-enter", cx);
        assert!(rx.try_recv().is_err(), "empty composer must not send");
    }).unwrap();
}

#[gpui_kit::test]
fn force_send_accepts_attachment_or_reply_without_typed_text(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("force-content", AgentKind::Claude, "Content", true);
            v.connection.sessions = vec![session.clone()];
            v.connection.daemon_tx = Some(tx);
            v.select_session(session, cx);
            v.apply_pending_draft(window, cx);
            v.chat_state.pending_attachments.push(crate::chat_view::StagedAttachment {
                path: std::path::PathBuf::from("/tmp/force-attachment.txt"),
                is_image: false,
                size_bytes: 3,
                inserted_token: "/tmp/force-attachment.txt".into(),
            });
        });
        while rx.try_recv().is_ok() {}
        view.update(cx, |v, cx| v.force_send_next_queued(window, cx));
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text.contains("/tmp/force-attachment.txt")));
        view.update(cx, |v, cx| {
            v.chat_state.reply_quote = Some(crate::chat_view::ReplyQuote {
                message_id: "quoted".into(), preview: "Quoted reply".into(), full_text: "Quoted reply".into(),
            });
            v.force_send_next_queued(window, cx);
        });
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text.contains("Quoted reply")));
        assert!(rx.try_recv().is_err());
    }).unwrap();
}

#[gpui_kit::test]
fn antigravity_background_worker_sends_directly_and_force_send_uses_steering(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let mut session = make_session("agy-delivery", AgentKind::Antigravity, "AGY", false);
            session.subworkers = vec![multibot_proto::SubworkerInfo { pid: 101, ..Default::default() }];
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            while rx.try_recv().is_ok() {}
            v.send_or_queue_prompt(&session, "direct".into(), "hello".into());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "hello"));
            assert!(v.outbox.chat_outbox.entries.is_empty());
            session.working = true;
            v.send_or_queue_prompt(&session, "queued".into(), "urgent".into());
            let id = v.outbox.chat_outbox.entries[0].id.clone();
            v.force_send_queued_entry(&id, cx);
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, agent: AgentKind::Antigravity, .. }) if text == "urgent"));
            assert!(rx.try_recv().is_err(), "steering must be one atomic daemon request");
        });
    }).unwrap();
}

#[gpui_kit::test]
fn outbox_send_failure_before_working_releases_next_send(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("failed-dispatch", AgentKind::Claude, "Failure", false);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            while rx.try_recv().is_ok() {}
            v.send_or_queue_prompt(&session, "failed".into(), "first".into());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { .. })));
            let host = v.active_session_host().to_string();
            v.handle_daemon_server_event_with_hint(&host, ServerEvent::Error {
                code: "send_failed".into(), message: "delivery failed".into(),
            }, false, cx);
            v.send_or_queue_prompt(&session, "next".into(), "next".into());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "next"));
            assert!(v.outbox.chat_outbox.entries.is_empty());
            assert!(rx.try_recv().is_err());
        });
    }).unwrap();
}

#[gpui_kit::test]
fn outbox_background_idle_flushes_while_blank_draft_is_open(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("draft-background", AgentKind::Claude, "Background", false);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            while rx.try_recv().is_ok() {}
            v.send_or_queue_prompt(&session, "first".into(), "first".into());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { .. })));
            v.send_or_queue_prompt(&session, "next".into(), "next".into());
            let host = v.active_session_host().to_string();
            v.selection.selected_session = None;
            for working in [true, false] {
                let event = ServerEvent::HistoryAppend {
                    session_id: session.id.clone(), messages: vec![], latest_offset: None,
                    working: Some(working), todos: vec![], probe_sha256: None,
                };
                v.outbox.shared_chat_outbox.lock().unwrap().outbox.observe_server_event(&host, &event);
                v.handle_daemon_server_event_with_hint(&host, event, false, cx);
            }
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "next"));
            assert!(v.selection.selected_session.is_none());
            assert!(v.outbox.chat_outbox.entries.is_empty());
        });
    }).unwrap();
}

#[gpui_kit::test]
fn outbox_evicted_awaiting_session_remains_busy(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, _| {
            let session = make_session("evicted", AgentKind::Claude, "Evicted", false);
            let host = v.active_session_host().to_string();
            v.record_pending_sent_message(&host, &session, "sent".into(), "first".into());
            let key = canonical_session_key(&host, session.agent, &session.id);
            v.history.pending_sent_messages.clear();
            v.selection.selected_session = None;
            assert!(v.is_session_turn_busy(&key, &session, &host));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn outbox_host_disconnect_before_working_allows_reconnected_queue_to_drain(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (mut rx, _shutdown) = cx.update(|cx| install_test_host(cx, "host-a"));
    let session = make_session("reconnect-dispatch", AgentKind::Claude, "Reconnect", false);
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![session.clone()],
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.select_session_on_host("host-a".into(), session.clone(), cx);
            while rx.try_recv().is_ok() {}
            v.send_or_queue_prompt_on_host("host-a", &session, "first".into(), "first".into());
            v.send_or_queue_prompt_on_host("host-a", &session, "next".into(), "next".into());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "first"));
            let key = ChatOutbox::session_key("host-a", session.agent, &session.id);
            assert!(!v.outbox.shared_chat_outbox.lock().unwrap().outbox.dispatching[&key].seen_working);
        });
    }).unwrap();
    cx.update(|cx| {
        assert!(MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Disconnected("lost connection".into()),
            &rt,
            cx
        ));
        let key = ChatOutbox::session_key("host-a", session.agent, &session.id);
        assert!(
            !cx.global::<SharedAppStore>()
                .shared_chat_outbox
                .lock()
                .unwrap()
                .outbox
                .dispatching
                .contains_key(&key)
        );
        let (tx, new_rx) = mpsc::unbounded_channel();
        rx = new_rx;
        MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Connected {
                host_label: "host-a".into(),
                req_tx: tx,
            },
            &rt,
            cx,
        );
        MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![session.clone()],
            }),
            &rt,
            cx,
        );
        // Reconcile the old awaiting turn from the reconnected daemon's idle history.
        MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::HistoryAppend {
                session_id: session.id.clone(),
                messages: vec![],
                latest_offset: None,
                working: Some(false),
                todos: vec![],
                probe_sha256: None,
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    let prompts: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|req| {
            if let ClientRequest::SendPrompt { text, .. } = req {
                Some(text)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(prompts, ["next"]);
    cx.update_window(handle, |_, _, cx| {
        assert!(
            view.read(cx)
                .outbox
                .shared_chat_outbox
                .lock()
                .unwrap()
                .outbox
                .entries
                .is_empty()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn outbox_retry_queues_behind_dispatch_and_provider_switch_waits(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("retry-busy", AgentKind::Claude, "Retry", false);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            while rx.try_recv().is_ok() {}
            v.send_or_queue_prompt(&session, "failed".into(), "retry me".into());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { .. })));
            v.record_send_failure("failed".into(), "retry me".into(), "failed".into(), cx);
            v.send_or_queue_prompt(&session, "active".into(), "active".into());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { .. })));
            assert!(v.retry_failed_send("failed", cx));
            assert!(rx.try_recv().is_err(), "retry must wait for the active turn");
            assert_eq!(v.outbox.chat_outbox.entries.len(), 1);
            assert_eq!(v.outbox.chat_outbox.entries[0].text, "retry me");
            let target = multibot_proto::HarnessChoice::defaults().into_iter()
                .find(|choice| choice.agent != session.agent).unwrap();
            v.request_harness_switch(target.clone(), cx);
            assert!(rx.try_recv().is_err());
            assert!(v.chat_state.pending_harness_switch.is_none());
            // Dispatch alone must block switching, even without a pending bubble.
            let key = v.session_key_for(&session);
            v.finish_turn_without_reply(&key, "Stopped");
            v.request_harness_switch(target, cx);
            assert!(rx.try_recv().is_err());
            assert!(v.chat_state.pending_harness_switch.is_none());
            for working in [true, false] {
                v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::HistoryAppend {
                    session_id: session.id.clone(), messages: vec![], latest_offset: None,
                    working: Some(working), todos: vec![], probe_sha256: None,
                }), cx);
            }
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "retry me"));
            assert!(rx.try_recv().is_err());
        });
    }).unwrap();
}

fn queued_tray_text(window: &Window, id: &str) -> Option<String> {
    let id = gpui_kit::ElementId::from(gpui_kit::SharedString::from(id.to_string()));
    gpui_kit::base::test_support::texts(window)
        .iter()
        .find(|t| t.path().contains(&id))
        .map(|t| t.text().to_string())
}

#[gpui_kit::test]
fn server_queued_rows_show_real_prompt_previews_and_clear_cleanly(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let queued = |id: &str, preview: Option<&str>| ServerEvent::PromptStatus {
        session_id: "queued".into(),
        message_id: id.into(),
        status: "queued".into(),
        detail: "queued behind active turn".into(),
        preview: preview.map(str::to_string),
    };
    let status = |id: &str, status: &str| ServerEvent::PromptStatus {
        session_id: "queued".into(),
        message_id: id.into(),
        status: status.into(),
        detail: String::new(),
        preview: None,
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![make_session("queued", AgentKind::Claude, "Queue", true)];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            v.handle_daemon_server_event(queued("q-1", Some("Fix the queued tray")), cx);
            v.handle_daemon_server_event(queued("q-2", Some("From Postbox: ping back")), cx);
            v.handle_daemon_server_event(queued("q-3", None), cx);
            // A reconnect replays the same queue; rows must not double up.
            v.handle_daemon_server_event(queued("q-1", Some("Fix the queued tray")), cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(
            queued_tray_text(window, "queue-preview-0-body").as_deref(),
            Some("Fix the queued tray")
        );
        assert_eq!(
            queued_tray_text(window, "queue-preview-1-body").as_deref(),
            Some("From Postbox: ping back")
        );
        assert_eq!(
            queued_tray_text(window, "queue-preview-2-body").as_deref(),
            Some("Queued message"),
            "an old daemon without previews gets a neutral label"
        );
        assert!(window.try_find("queue-preview-3-body").is_none());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .all(|t| !t.text().contains("Waiting for the agent to finish"))
        );

        while rx.try_recv().is_ok() {}
        for index in 0..3 {
            assert_eq!(window.find(format!("queue-preview-send-{index}")).label(), Some("Send now"));
        }
        window.click("queue-preview-send-1", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ForceSendQueuedPrompt { session_id, message_id })
            if session_id == "queued" && message_id == "q-2"));
        assert_eq!(view.read(cx).history.messages[0].text, "From Postbox: ping back");
        window.render_frame(cx);
        assert!(window.try_find("queue-preview-row-2").is_none(), "force-send removes the row immediately");
        window.press("ctrl-enter", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ForceSendQueuedPrompt { message_id, .. })
            if message_id == "q-1"));
        window.render_frame(cx);
        window.click("queue-preview-cancel-0", cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::CancelQueuedPrompt { session_id, message_id })
                if session_id == "queued" && message_id == "q-3"
        ));
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(status("q-2", "sent"), cx);
            v.handle_daemon_server_event(status("q-1", "sent"), cx);
            v.handle_daemon_server_event(queued("q-4", Some("Ship it now")), cx);
            v.clear_echoed_queued_prompts(
                "queued",
                &[
                    ChatMessage {
                        id: "echo-assistant".into(),
                        role: MessageRole::Assistant,
                        text: "Queued message".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "echo-user".into(),
                        role: MessageRole::User,
                        text: "Ship it\n now".into(),
                        ..Default::default()
                    },
                ],
            );
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(
            queued_tray_text(window, "queue-preview-0-body").as_deref(),
            Some("Queued message")
        );
        assert!(window.try_find("queue-preview-1-body").is_none());
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(status("q-3", "not_found"), cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
        assert!(view.read(cx).chat_state.queued_prompts.is_empty());
    })
    .unwrap();
}

fn queued_status(session_id: &str, id: &str, preview: Option<&str>) -> ServerEvent {
    ServerEvent::PromptStatus {
        session_id: session_id.into(),
        message_id: id.into(),
        status: "queued".into(),
        detail: "queued behind active turn".into(),
        preview: preview.map(str::to_string),
    }
}

#[gpui_kit::test]
fn queue_preview_edit_cancels_server_prompt_and_loads_full_text(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut full = "Edit this queued prompt with enough detail to exceed the preview limit. "
        .repeat(4);
    full.push_str("with the final instructions intact");
    let preview = multibot_proto::queued_prompt_preview(&full);
    assert!(preview.ends_with('…'));
    assert_ne!(preview, full);
    let snapshot = ServerEvent::PromptQueueSnapshot {
        session_id: "queue-edit".into(),
        items: vec![multibot_proto::QueuedPromptSummary {
            message_id: "q-edit".into(),
            preview,
            text: Some(full.clone()),
        }],
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("queue-edit", AgentKind::Claude, "Queue edit", true);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            v.handle_daemon_server_event(snapshot, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            window.find("queue-preview-edit-0").label(),
            Some("Edit queued message")
        );
        while rx.try_recv().is_ok() {}
        window.click("queue-preview-edit-0", cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::CancelQueuedPrompt { session_id, message_id })
                if session_id == "queue-edit" && message_id == "q-edit"
        ));
        {
            let v = view.read(cx);
            assert_eq!(
                v.inputs.prompt_input.read(cx).value().as_ref(),
                full.as_str()
            );
            assert!(
                v.inputs
                    .prompt_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert!(v.chat_state.queued_prompts.is_empty());
        }
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn local_and_server_queued_rows_share_one_layout_without_a_status_badge(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("unified", AgentKind::Claude, "Unified", true);
            v.connection.sessions = vec![session.clone()];
            v.connection.daemon_tx = Some(tx);
            v.select_session(session.clone(), cx);
            v.send_or_queue_prompt(&session, "local".into(), "Polish the tray".into());
            v.handle_daemon_server_event(queued_status("unified", "q-1", Some("Ship the fix")), cx);
            // The same prompt held locally and queued on the daemon shows once.
            v.handle_daemon_server_event(
                queued_status("unified", "q-2", Some("Polish the tray")),
                cx,
            );
            cx.notify();
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let tray: Vec<_> = texts
            .iter()
            .filter(|t| t.path().contains(&"queued-messages-bar".into()))
            .map(|t| t.text().to_string())
            .collect();
        assert_eq!(
            tray,
            ["Queued messages · 2", "Ship the fix", "Polish the tray"],
            "one header, then plain previews with no per-row status"
        );
        assert!(window.try_find("queue-badge-0").is_none());
        assert!(window.try_find("queue-preview-row-1").is_none());

        let server_row = window.find("queue-preview-row-0").bounds();
        let local_row = window.find("queue-row-0").bounds();
        assert_eq!(server_row.size, local_row.size);
        assert_eq!(server_row.left(), local_row.left());
        assert_eq!(
            window.find("queue-preview-0-body").bounds().left(),
            window.find("queue-entry-0-body").bounds().left()
        );
        let cancel = window.find("queue-preview-cancel-0");
        let remove = window.find("queue-remove-0");
        assert_eq!(cancel.label(), Some("Remove queued message"));
        assert_eq!(remove.label(), cancel.label());
        assert_eq!(cancel.bounds().size, remove.bounds().size);
        assert_eq!(cancel.bounds().size, gpui_kit::size(px(24.0), px(24.0)));
        assert_eq!(cancel.bounds().right(), remove.bounds().right());
    })
    .unwrap();
}

#[gpui_kit::test]
fn prompt_queue_snapshot_replaces_and_clears_stuck_server_rows(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![make_session("snap", AgentKind::Claude, "Snap", true)];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            // A daemon that missed its `sent` left these behind.
            v.handle_daemon_server_event(
                queued_status("snap", "q-old", Some("Already answered")),
                cx,
            );
            v.handle_daemon_server_event(queued_status("snap", "q-1", Some("Still waiting")), cx);
            v.handle_daemon_server_event(
                ServerEvent::PromptQueueSnapshot {
                    session_id: "snap".into(),
                    items: vec![multibot_proto::QueuedPromptSummary {
                        message_id: "q-1".into(),
                        preview: "Still waiting".into(),
                        text: None,
                    }],
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert_eq!(
            queued_tray_text(window, "queue-preview-0-body").as_deref(),
            Some("Still waiting")
        );
        assert!(window.try_find("queue-preview-1-body").is_none());

        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::PromptQueueSnapshot {
                    session_id: "snap".into(),
                    items: Vec::new(),
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
        assert!(view.read(cx).chat_state.queued_prompts.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn old_daemon_never_shows_an_answered_prompt_as_queued(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let answered = "how would lauren tan do this? /poteto-mode";
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("old-hub", AgentKind::Claude, "Old hub", true);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            let key = v.session_key_for(&session);
            v.history.messages = vec![
                ChatMessage {
                    id: "server-user".into(),
                    role: MessageRole::User,
                    text: answered.into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "server-reply".into(),
                    role: MessageRole::Assistant,
                    text: "Here is how.".into(),
                    ..Default::default()
                },
            ];
            // The local send was never matched to its echo, so it still looks pending.
            v.history.pending_sent_messages.insert(
                key,
                vec![PendingSentMessage {
                    message: ChatMessage {
                        id: "local-user".into(),
                        role: MessageRole::User,
                        text: answered.into(),
                        ..Default::default()
                    },
                    awaiting_reply: false,
                    baseline_user_ids: HashSet::new(),
                }],
            );
            v.handle_daemon_server_event(queued_status("old-hub", "q-1", None), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            queued_tray_text(window, "queue-preview-0-body").as_deref(),
            Some("Queued message"),
            "the answered prompt is never borrowed as a preview"
        );

        view.update(cx, |v, cx| {
            v.chat_state.queued_prompts.clear();
            v.history.pending_sent_messages.clear();
            // An old daemon's own preview of a prompt whose `sent` never arrived.
            v.handle_daemon_server_event(queued_status("old-hub", "q-2", Some(answered)), cx);
            v.handle_daemon_server_event(queued_status("old-hub", "q-3", Some("Next task")), cx);
            let mut idle = v.connection.sessions[0].clone();
            idle.working = false;
            v.handle_daemon_server_event(ServerEvent::SessionUpdated { session: idle }, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.queued_prompts.values().flatten().cloned().collect::<Vec<_>>(),
            vec![crate::chat_view::QueuedTrayRow {
                message_id: "q-3".to_string(),
                preview: "Next task".to_string(),
                full_text: "Next task".to_string(),
            }],
            "the idle session drops the answered row and keeps the real one"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn force_sent_prompts_still_on_server_queue_never_duplicate_in_chat(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("force-dedup", AgentKind::Claude, "Force", true);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            while rx.try_recv().is_ok() {}
            for text in ["First urgent prompt", "Second urgent prompt"] {
                v.send_or_queue_prompt(&session, text.into(), text.into());
                let id = v.outbox.chat_outbox.entries[0].id.clone();
                v.force_send_queued_entry(&id, cx);
                assert!(matches!(
                    rx.try_recv(),
                    Ok(ClientRequest::SteerSession { .. })
                ));
            }
            assert_eq!(v.history.messages.len(), 2);
            // IDs differ between Desktop and daemon. Queue previews normalize whitespace.
            v.handle_daemon_server_event(
                queued_status("force-dedup", "q-first", Some(" First   urgent\nprompt ")),
                cx,
            );
            assert_eq!(v.history.messages.len(), 1);
            v.handle_daemon_server_event(
                ServerEvent::PromptQueueSnapshot {
                    session_id: session.id.clone(),
                    items: vec![
                        multibot_proto::QueuedPromptSummary {
                            message_id: "q-first".into(),
                            preview: "First urgent prompt".into(),
                            text: None,
                        },
                        multibot_proto::QueuedPromptSummary {
                            message_id: "q-second".into(),
                            preview: "Second urgent prompt".into(),
                            text: None,
                        },
                    ],
                },
                cx,
            );
            assert!(v.history.messages.is_empty());
            let key = v.session_key_for(&session);
            assert!(
                v.preserve_local_messages(&key, vec![]).is_empty(),
                "stale history must not restore queued bubbles"
            );
            let other = make_session("other", AgentKind::Claude, "Other", false);
            v.select_session(other, cx);
            v.select_session(session.clone(), cx);
            assert!(
                v.history.messages.is_empty(),
                "switching back must not restore queued bubbles"
            );
            v.handle_daemon_server_event(
                ServerEvent::PromptStatus {
                    session_id: session.id.clone(),
                    message_id: "q-first".into(),
                    status: "sent".into(),
                    detail: String::new(),
                    preview: None,
                },
                cx,
            );
            assert_eq!(v.history.messages.len(), 1);
            assert_eq!(v.history.messages[0].text, "First urgent prompt");
            v.handle_daemon_server_event(
                ServerEvent::PromptQueueSnapshot {
                    session_id: session.id.clone(),
                    items: vec![],
                },
                cx,
            );
            assert_eq!(
                v.history.messages.len(),
                2,
                "leaving the queue restores each pending send once"
            );
            v.apply_history_append_event(ServerEvent::HistoryAppend {
                session_id: session.id,
                messages: vec![
                    ChatMessage {
                        id: "echo-first".into(),
                        role: MessageRole::User,
                        text: "First urgent prompt".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "echo-second".into(),
                        role: MessageRole::User,
                        text: "Second urgent prompt".into(),
                        ..Default::default()
                    },
                ],
                latest_offset: None,
                working: Some(true),
                todos: vec![],
                probe_sha256: None,
            });
            assert_eq!(
                v.history.messages.len(),
                2,
                "transcript echoes must not duplicate optimistic sends"
            );
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn server_queue_matches_pending_message_id_even_without_matching_preview(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("queue-id", AgentKind::Claude, "Queue", false);
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            v.record_pending_sent_message(&host, &session, "same-id".into(), "Full prompt".into());
            v.handle_daemon_server_event(
                ServerEvent::PromptQueueSnapshot {
                    session_id: session.id.clone(),
                    items: vec![multibot_proto::QueuedPromptSummary {
                        message_id: "same-id".into(),
                        preview: "Different preview".into(),
                        text: None,
                    }],
                },
                cx,
            );
            assert!(v.history.messages.is_empty());
            assert_eq!(
                v.chat_state.queued_prompts[&v.session_key_for(&session)].len(),
                1
            );
            v.handle_daemon_server_event(ServerEvent::PromptStatus {
                session_id: session.id.clone(), message_id: "same-id".into(),
                status: "cancelled".into(), detail: String::new(), preview: None,
            }, cx);
            assert!(v.history.messages.is_empty(), "cancelling must not restore a sent bubble");
            let key = v.session_key_for(&session);
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert!(!v.chat_state.awaiting_reply_sessions.contains_key(&key));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn force_send_shortcut_submits_active_dictation_instead_of_queued_message(
    cx: &mut TestAppContext,
) {
    use multibot_core::voice::DictationPhase;
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("dictation-busy", AgentKind::Claude, "Busy", true);
            v.connection.sessions = vec![session.clone()];
            v.connection.daemon_tx = Some(tx);
            v.select_session(session.clone(), cx);
            v.send_or_queue_prompt(&session, "queued".into(), "already queued".into());
            v.apply_pending_draft(window, cx);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("dictated words", window, cx);
                input.focus(window, cx);
            });
            v.begin_listening(window, cx);
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        window.press("ctrl-enter", cx);
        assert!(rx.try_recv().is_err(), "listening Ctrl+Enter must not force-send");
        {
            let v = view.read(cx);
            assert_eq!(v.voice.phase, DictationPhase::Finishing);
            assert!(v.voice.submit_after_finish);
            assert_eq!(v.outbox.chat_outbox.entries.len(), 1);
            assert_eq!(v.outbox.chat_outbox.entries[0].text, "already queued");
        }

        view.update(cx, |v, _| v.voice.submit_after_finish = false);
        window.press("ctrl-enter", cx);
        assert!(rx.try_recv().is_err(), "finishing Ctrl+Enter must not force-send");
        {
            let v = view.read(cx);
            assert_eq!(v.voice.phase, DictationPhase::Finishing);
            assert!(v.voice.submit_after_finish);
            assert_eq!(v.outbox.chat_outbox.entries.len(), 1);
        }

        // Dictation finishing with submit_after_finish set sends the composer normally,
        // which queues the dictated text behind the existing entry on a busy session.
        view.update(cx, |v, cx| {
            v.voice.phase.finish();
            assert!(std::mem::take(&mut v.voice.submit_after_finish));
            v.send_current_prompt(window, cx);
        });
        assert!(rx.try_recv().is_err(), "busy session queues the dictated text");
        {
            let v = view.read(cx);
            let texts: Vec<_> = v.outbox.chat_outbox.entries.iter().map(|e| e.text.as_str()).collect();
            assert_eq!(texts, ["already queued", "dictated words"]);
        }

        window.press("ctrl-enter", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { text, .. }) if text == "already queued"));
        assert_eq!(view.read(cx).outbox.chat_outbox.entries.len(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn full_history_echo_removes_queued_row_before_showing_sent_bubble(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("snapshot-echo", AgentKind::Claude, "Echo", false);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            let host = v.active_session_host().to_string();
            v.record_pending_sent_message(&host, &session, "local".into(), "Urgent task".into());
            v.handle_daemon_server_event(ServerEvent::PromptQueueSnapshot {
                session_id: session.id.clone(), items: vec![multibot_proto::QueuedPromptSummary {
                    message_id: "q-urgent".into(), preview: "Urgent task".into(), text: None,
                }],
            }, cx);
            assert!(v.history.messages.is_empty());
            v.apply_history_event(ServerEvent::History {
                session_id: session.id.clone(), messages: vec![ChatMessage {
                    id: "server-echo".into(), role: MessageRole::User, text: "Urgent task".into(), ..Default::default()
                }], oldest_offset: Some(0), latest_offset: Some(100), has_more: false,
                file_size: Some(100), file_mtime_ms: None, probe_sha256: None, todos: vec![],
            }, false);
            assert_eq!(v.history.messages.len(), 1);
            assert_eq!(v.history.messages[0].id, "server-echo");
            assert!(!v.chat_state.queued_prompts.contains_key(&v.session_key_for(&session)));
        });
    }).unwrap();
}

#[gpui_kit::test]
fn empty_composer_force_send_promotes_server_row_instantly_and_ignores_late_queue_events(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("instant-force", AgentKind::Claude, "Force", true);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            v.apply_pending_draft(window, cx);
            v.handle_daemon_server_event(queued_status(&session.id, "urgent", Some("urgent queued text")), cx);
            v.inputs.prompt_input.update(cx, |input, cx| input.focus(window, cx));
            v.notice = Some("Stopped chat (press Stop again to stop 2 subworkers)".into());
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        window.press("ctrl-enter", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ForceSendQueuedPrompt { message_id, .. }) if message_id == "urgent"));
        view.update(cx, |v, cx| {
            let session = v.selection.selected_session.clone().unwrap();
            let key = v.session_key_for(&session);
            assert!(!v.chat_state.queued_prompts.contains_key(&key));
            assert_eq!(v.history.messages.len(), 1);
            assert_eq!(v.history.messages[0].text, "urgent queued text");
            assert!(v.notice.is_none());
            for status in ["queued", "forcing", "queued", "sent", "queued"] {
                v.handle_daemon_server_event(ServerEvent::PromptStatus {
                    session_id: session.id.clone(), message_id: "urgent".into(),
                    status: status.into(), detail: "interrupting active turn".into(),
                    preview: Some("urgent queued text".into()),
                }, cx);
            }
            v.handle_daemon_server_event(ServerEvent::PromptQueueSnapshot {
                session_id: session.id.clone(), items: vec![multibot_proto::QueuedPromptSummary {
                    message_id: "urgent".into(), preview: "urgent queued text".into(), text: None,
                }],
            }, cx);
            assert!(!v.chat_state.queued_prompts.contains_key(&key));
            assert_eq!(v.history.messages.len(), 1);
            v.apply_history_append_event(ServerEvent::HistoryAppend {
                session_id: session.id.clone(), messages: vec![ChatMessage {
                    id: "echo-urgent".into(), role: MessageRole::User, text: "urgent queued text".into(), ..Default::default()
                }], latest_offset: None, working: Some(true), todos: vec![], probe_sha256: None,
            });
            v.handle_daemon_server_event(ServerEvent::PromptStatus {
                session_id: session.id, message_id: "urgent".into(), status: "sent".into(),
                detail: String::new(), preview: None,
            }, cx);
            assert_eq!(v.history.messages.len(), 1, "transcript echo must not duplicate the bubble");
            assert!(v.chat_state.forcing_prompts.is_empty());
        });
        window.render_frame(cx);
        assert!(window.try_find("queued-messages-bar").is_none());
        assert!(window.find("msg-bubble-0").visible());
    }).unwrap();
}

#[gpui_kit::test]
fn server_force_send_failure_is_retryable_and_disconnected_send_keeps_row(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("force-errors", AgentKind::Claude, "Force", true);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            let key = v.session_key_for(&session);
            v.track_queued_prompt(&session.id, "offline", "queued", Some("keep this"));
            v.force_send_server_queued_prompt("offline");
            assert_eq!(v.chat_state.queued_prompts[&key].len(), 1);
            assert!(v.history.messages.is_empty());
            assert!(v.notice.as_ref().unwrap().contains("not connected"));
            v.connection.daemon_tx = Some(tx);
            while rx.try_recv().is_ok() {}
            for status in ["failed", "not_found"] {
                v.track_queued_prompt(&session.id, status, "queued", Some(status));
                v.force_send_server_queued_prompt(status);
                assert!(matches!(
                    rx.try_recv(),
                    Ok(ClientRequest::ForceSendQueuedPrompt { .. })
                ));
                v.handle_daemon_server_event(
                    ServerEvent::PromptStatus {
                        session_id: session.id.clone(),
                        message_id: status.into(),
                        status: status.into(),
                        detail: "Could not deliver".into(),
                        preview: None,
                    },
                    cx,
                );
                assert!(v.chat_state.failed_sends.contains_key(status));
                assert!(!v.chat_state.forcing_prompts.contains_key(&key));
                assert!(!v.chat_state.awaiting_reply_sessions.contains_key(&key));
                assert!(
                    !v.history
                        .pending_sent_messages
                        .get(&key)
                        .is_some_and(|pending| pending
                            .iter()
                            .any(|sent| sent.message.id == status))
                );
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn stopped_notice_clears_on_active_working_events_but_preserves_other_notices(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let mut session = make_session("resume-stopped", AgentKind::Claude, "Resume", false);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            let key = v.session_key_for(&session);
            session.working = true;
            let events = [
                ServerEvent::SessionUpdated {
                    session: session.clone(),
                },
                ServerEvent::Sessions {
                    sessions: vec![session.clone()],
                },
                ServerEvent::HistoryAppend {
                    session_id: session.id,
                    messages: vec![],
                    latest_offset: None,
                    working: Some(true),
                    todos: vec![],
                    probe_sha256: None,
                },
            ];
            for event in events {
                v.notice = Some("Stopped chat (press Stop again to stop 2 subworkers)".into());
                v.chat_state
                    .turn_notices
                    .insert(key.clone(), "Stopped".into());
                v.handle_daemon_server_event(event.clone(), cx);
                assert!(v.notice.is_none());
                assert!(!v.chat_state.turn_notices.contains_key(&key));
                v.notice = Some("Connection error".into());
                v.handle_daemon_server_event(event, cx);
                assert_eq!(v.notice.as_deref(), Some("Connection error"));
            }
            v.notice = Some("Stopped chat".into());
            v.handle_daemon_server_event(
                ServerEvent::SessionUpdated {
                    session: make_session("another-session", AgentKind::Claude, "Other", true),
                },
                cx,
            );
            assert_eq!(v.notice.as_deref(), Some("Stopped chat"));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn force_send_server_row_preserves_full_pending_text_without_duplicating_bubble(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("force-full", AgentKind::Claude, "Force", true);
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let text = "Long urgent prompt with all its original text. ".repeat(30);
            let preview = multibot_proto::queued_prompt_preview(&text);
            v.record_pending_sent_message(&host, &session, "local-full".into(), text.clone());
            v.track_queued_prompt(&session.id, "server-full", "queued", Some(&preview));
            assert!(v.history.messages.is_empty());
            while rx.try_recv().is_ok() {}
            v.force_send_server_queued_prompt("server-full");
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::ForceSendQueuedPrompt { .. })));
            assert_eq!(v.history.messages.len(), 1);
            assert_eq!(v.history.messages[0].text, text);
            assert_eq!(v.history.pending_sent_messages[&key].len(), 1);
        });
    }).unwrap();
}

#[gpui_kit::test]
fn snapshot_hosts_reconcile_delivered_cross_session_history_and_cancel_once(
    cx: &mut TestAppContext,
) {
    for append in [false, true] {
        for snapshot_first in [false, true] {
            let (handle, view) = open_test_view_with_entity(cx);
            let (tx, mut rx) = mpsc::unbounded_channel();
            cx.update_window(handle, |_, window, cx| {
                view.update(cx, |v, cx| {
                    let session = make_session("delivered-cross-session", AgentKind::Claude, "Delivered", true);
                    v.connection.sessions = vec![session.clone()];
                    v.connection.daemon_tx = Some(tx);
                    v.select_session(session.clone(), cx);
                    while rx.try_recv().is_ok() {}
                    let snapshot = ServerEvent::PromptQueueSnapshot {
                        session_id: session.id.clone(),
                        items: vec![multibot_proto::QueuedPromptSummary {
                            message_id: "q-1000-1".into(),
                            preview: "From AB Test Manager: hold on...".into(),
                            text: None,
                        }],
                    };
                    let messages = vec![ChatMessage {
                        id: "delivered".into(), role: MessageRole::User, timestamp_ms: Some(1005),
                        text: "[Message from AB Test Manager (uuid)]: hold on...\n[Multibot cross-session depth 1/4; do not auto-reply.]".into(),
                        ..Default::default()
                    }];
                    if snapshot_first {
                        v.handle_daemon_server_event(snapshot.clone(), cx);
                        assert_eq!(v.chat_state.queued_prompts[&v.session_key_for(&session)].len(), 1);
                    }
                    let event = if append {
                        ServerEvent::HistoryAppend {
                            session_id: session.id.clone(), messages, latest_offset: Some(100),
                            working: Some(true), todos: vec![], probe_sha256: None,
                        }
                    } else {
                        ServerEvent::History {
                            session_id: session.id.clone(), messages, oldest_offset: Some(0),
                            latest_offset: Some(100), has_more: false, file_size: Some(100),
                            file_mtime_ms: None, probe_sha256: None, todos: vec![],
                        }
                    };
                    v.handle_daemon_server_event(event, cx);
                    if !snapshot_first {
                        v.handle_daemon_server_event(snapshot.clone(), cx);
                    }
                    let host = v.active_session_host().to_string();
                    assert!(v.chat_state.queue_snapshot_hosts.contains(&host));
                    assert!(v.chat_state.queued_prompts.is_empty());
                    assert_eq!(v.history.messages[0].id, "delivered");
                    let cancellations: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                        .filter(|request| matches!(request, ClientRequest::CancelQueuedPrompt { session_id, message_id }
                            if session_id == &session.id && message_id == "q-1000-1"))
                        .collect();
                    assert_eq!(cancellations.len(), 1);
                    // Neither a stale snapshot nor an old status can resurrect the row.
                    v.handle_daemon_server_event(snapshot, cx);
                    v.handle_daemon_server_event(queued_status(&session.id, "q-1000-1", Some("From AB Test Manager: hold on...")), cx);
                    assert!(v.chat_state.queued_prompts.is_empty());
                    assert!(!std::iter::from_fn(|| rx.try_recv().ok()).any(|request|
                        matches!(request, ClientRequest::CancelQueuedPrompt { .. })));
                });
                window.render_frame(cx);
                assert!(window.try_find("queued-messages-bar").is_none());
                assert!(window.find("incoming-msg-toggle-0").visible());
            }).unwrap();
        }
    }
}

#[gpui_kit::test]
fn old_repeated_user_text_does_not_prune_a_new_snapshot_row(cx: &mut TestAppContext) {
    for timestamp in [Some(1000), None] {
        let (handle, view) = open_test_view_with_entity(cx);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                let session = make_session("new-yes", AgentKind::Claude, "Again", true);
                v.connection.sessions = vec![session.clone()];
                v.select_session(session.clone(), cx);
                let mut messages = vec![
                    ChatMessage {
                        id: "old-yes".into(),
                        role: MessageRole::User,
                        text: "yes".into(),
                        timestamp_ms: timestamp,
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "old-reply".into(),
                        text: "Done".into(),
                        ..Default::default()
                    },
                ];
                if timestamp.is_none() {
                    messages.push(ChatMessage {
                        id: "latest-user".into(),
                        role: MessageRole::User,
                        text: "a different task".into(),
                        ..Default::default()
                    });
                }
                v.handle_daemon_server_event(
                    ServerEvent::PromptQueueSnapshot {
                        session_id: session.id.clone(),
                        items: vec![multibot_proto::QueuedPromptSummary {
                            message_id: "q-90000-1".into(),
                            preview: "yes".into(),
                            text: None,
                        }],
                    },
                    cx,
                );
                v.handle_daemon_server_event(
                    ServerEvent::History {
                        session_id: session.id.clone(),
                        messages,
                        oldest_offset: Some(0),
                        latest_offset: Some(100),
                        has_more: false,
                        file_size: Some(100),
                        file_mtime_ms: None,
                        probe_sha256: None,
                        todos: vec![],
                    },
                    cx,
                );
                assert_eq!(
                    v.chat_state.queued_prompts[&v.session_key_for(&session)],
                    vec![crate::chat_view::QueuedTrayRow {
                        message_id: "q-90000-1".into(),
                        preview: "yes".into(),
                        full_text: "yes".into(),
                    }]
                );
                assert!(v.chat_state.pruned_queued_ids.is_empty());
            });
            window.render_frame(cx);
            assert_eq!(
                queued_tray_text(window, "queue-preview-0-body").as_deref(),
                Some("yes")
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn duplicate_history_echo_still_reports_a_removed_queue_row(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, _| {
            let session = make_session("quiet-echo", AgentKind::Claude, "Echo", true);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            let message = ChatMessage {
                id: "echo".into(),
                role: MessageRole::User,
                text: "already delivered".into(),
                timestamp_ms: Some(1005),
                ..Default::default()
            };
            v.history.messages = vec![message.clone()];
            v.track_queued_prompt(&session.id, "q-1000-1", "queued", Some("already delivered"));
            let (changed, _) = v.apply_history_append_event(ServerEvent::HistoryAppend {
                session_id: session.id,
                messages: vec![message],
                latest_offset: None,
                working: None,
                todos: vec![],
                probe_sha256: None,
            });
            assert!(
                changed,
                "removing a queue row needs a redraw even without a new bubble"
            );
            assert!(v.chat_state.queued_prompts.is_empty());
            assert_eq!(v.history.messages.len(), 1);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn one_transcript_echo_never_cancels_two_identical_queued_turns(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("repeat-delivery", AgentKind::Claude, "Repeated", true);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            let snapshot = ServerEvent::PromptQueueSnapshot {
                session_id: session.id.clone(), items: ["q-1000-1", "q-1001-2"].into_iter().map(|id|
                    multibot_proto::QueuedPromptSummary { message_id: id.into(), preview: "From Manager: go".into(), text: None }
                ).collect(),
            };
            v.handle_daemon_server_event(snapshot.clone(), cx);
            let echo = |id: &str, depth: u8| ServerEvent::HistoryAppend {
                session_id: session.id.clone(), messages: vec![ChatMessage {
                    id: id.into(), role: MessageRole::User, timestamp_ms: Some(1005),
                    text: format!("[Message from Manager (uuid)]: go\n[Multibot cross-session depth {depth}/4; no reply.]"),
                    ..Default::default()
                }], latest_offset: None, working: Some(true), todos: vec![], probe_sha256: None,
            };
            v.handle_daemon_server_event(echo("first", 1), cx);
            let key = v.session_key_for(&session);
            assert_eq!(
                v.chat_state.queued_prompts[&key],
                vec![crate::chat_view::QueuedTrayRow {
                    message_id: "q-1001-2".into(),
                    preview: "From Manager: go".into(),
                    full_text: "From Manager: go".into(),
                }]
            );
            v.handle_daemon_server_event(snapshot, cx);
            v.handle_daemon_server_event(echo("first", 1), cx);
            assert_eq!(v.chat_state.queued_prompts[&key].len(), 1, "a repeated echo is not another delivery");
            v.handle_daemon_server_event(echo("second", 3), cx);
            assert!(v.chat_state.queued_prompts.is_empty());
        });
    }).unwrap();
}
